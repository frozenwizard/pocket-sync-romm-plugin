mod bios;
mod card;
mod choose;
mod clock;
mod flow;
mod hash;
mod manifest;
mod memories;
mod plan;
mod platforms;
mod pocket_sync;
mod removal;
mod repair;
mod romm;
mod saves;
mod staging;
mod store;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "SYS step 4, syncing system saves, backs them up")
)]
mod system_saves;
mod transfer;
mod ui;

use std::cell::RefCell;
use std::time::Duration;

use card::Card;
use extism_pdk::*;
use flow::Run;
use pocket_sync::{PocketSync, Request, Response};
use staging::Staging;
use store::Backups;
use ui::{HostMessage, Key, PluginMessage, Strings};

/// The card's root, as Pocket Sync gives it to the plugin.
const POCKET: &str = "pocket";

/// Where downloads are kept until they're copied to the card: `tmp/` in the plugin's private
/// folder on the computer, `host/`, as Pocket Sync gives it to the plugin (Architecture §7.2).
const STAGING: &str = "host/tmp";

/// Where save sync backs up the saves it replaces or deletes: `backups/` in the plugin's private
/// folder on the computer (Architecture §7.2).
const BACKUPS: &str = "host/backups";

/// The language the plugin shows. Pocket Sync's `locale` config key is the system's language, even when
/// its "Always use English (US)" box is ticked, so this stays fixed until Pocket Sync passes the
/// language the user chose.
const LOCALE: &str = "en-US";

#[host_fn]
unsafe extern "ExtismHost" {
    fn open_url(url: &str) -> ();
    fn print_msg(message: &str) -> ();
}

/// Pocket Sync, reached through Extism.
struct Extism;

impl PocketSync for Extism {
    /// Ignores errors. That doesn't cover a failure inside Pocket Sync's own `print_msg`, which ends
    /// the call.
    fn write(&mut self, text: &str) {
        unsafe {
            let _ = print_msg(text);
        }
    }

    fn send(&mut self, request: &Request) -> Option<Response> {
        let mut http_request = HttpRequest::new(&request.url).with_method(request.method);
        for (name, value) in &request.headers {
            http_request = http_request.with_header(*name, value);
        }
        // Extism doesn't free memory when it's dropped, so the request body and the response are
        // freed here. Otherwise each stays in memory until the call ends, which matters while
        // pairing polls for minutes. extism-pdk's own copy of the URL and headers isn't freed, but
        // that's a few hundred bytes a request.
        let body = (request.body.as_ref())
            .map(Memory::from_bytes)
            .transpose()
            .ok()?;
        let response = http::request(&http_request, body.as_ref());
        if let Some(body) = body {
            body.free();
        }
        let response = response.ok()?;
        let status = response.status_code();
        let memory = response.into_memory();
        let body = memory.to_vec();
        memory.free();
        Some(Response { status, body })
    }

    /// Ignores errors, as `log` does. That doesn't cover Pocket Sync failing to open the browser,
    /// which ends the call.
    fn open_url(&mut self, url: &str) {
        unsafe {
            let _ = open_url(url);
        }
    }

    fn wait(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

thread_local! {
    /// The current run, from `start` until the plugin returns `Exit`. Pocket Sync keeps one plugin
    /// instance per run, and Extism keeps its memory between calls. Wasm has one thread, so this is
    /// the plugin's only copy.
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
}

#[plugin_fn]
pub fn start() -> FnResult<PluginMessage> {
    let card = Card::new(POCKET);
    let staging = Staging::new(STAGING);
    let (run, question) = flow::start(LOCALE, card, staging, Backups::new(BACKUPS), &mut Extism);
    // Replaces any earlier run.
    RUN.set(run);
    Ok(question)
}

#[plugin_fn]
pub fn handle_response(message: HostMessage) -> FnResult<PluginMessage> {
    Ok(RUN.with_borrow_mut(|run| continue_run(run, message, &mut Extism))?)
}

/// Passes `message` to the current run and returns the next question, ending the run on `Exit`.
/// Pocket Sync calls `start` first, so an answer with no run means something went wrong, and is an
/// error rather than a new run.
fn continue_run(
    current: &mut Option<Run>,
    message: HostMessage,
    pocket_sync: &mut impl PocketSync,
) -> Result<PluginMessage, Error> {
    let Some(run) = current else {
        let strings = Strings::new(LOCALE);
        return Err(Error::msg(strings.get(Key::NoRun).to_string()));
    };
    let question = flow::handle(message, run, pocket_sync);
    if matches!(question, PluginMessage::Exit) {
        *current = None;
    }
    Ok(question)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_sync::FakePocketSync;

    /// A run on a new Pocket card, waiting for the server's address.
    fn started(root: &tempfile::TempDir) -> Option<Run> {
        let card = Card::new(root.path());
        let staging = Staging::new(root.path().join("host/tmp"));
        let backups = Backups::new(root.path().join("host/backups"));
        flow::start(
            "en-US",
            card,
            staging,
            backups,
            &mut FakePocketSync::default(),
        )
        .0
    }

    #[test]
    fn the_run_is_kept_between_answers() {
        let root = card::test_card();
        let mut current = started(&root);
        let answer = HostMessage::Answer {
            name: ui::SERVER.into(),
            value: "not an address".into(),
        };
        continue_run(&mut current, answer, &mut FakePocketSync::default()).unwrap();
        assert!(current.is_some());
    }

    #[test]
    fn the_run_ends_when_the_plugin_exits() {
        let root = card::test_card();
        let mut current = started(&root);
        let kill = HostMessage::Kill;
        let question = continue_run(&mut current, kill, &mut FakePocketSync::default()).unwrap();
        assert_eq!(question, PluginMessage::Exit);
        assert!(current.is_none());
    }

    #[test]
    fn an_answer_with_no_run_is_an_error() {
        let kill = HostMessage::Kill;
        let error = continue_run(&mut None, kill, &mut FakePocketSync::default()).unwrap_err();
        let english = Strings::new("en");
        assert_eq!(error.to_string(), english.get(Key::NoRun));
    }
}
