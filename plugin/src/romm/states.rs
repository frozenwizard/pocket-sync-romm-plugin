//! RomM's save states, where Memories are backed up. See Architecture.md, sections 8 and 10.8, and
//! docs/developer/research/romm-api.md, "Save states".

use serde::Deserialize;

use super::{BaseUrl, EMULATOR, ListError, SignIn, get_list, non_empty, parse, refused, send};
use crate::card::without_extension;
use crate::pocket_sync::{FormPart, PocketSync, Request};

/// The label a backed-up Memory gets in RomM, so it stands out from other emulators' states.
pub const LABEL: &str = "Analogue Pocket";

/// One of the user's save states in RomM. Keeps only what the plugin reads.
#[derive(Debug, Deserialize, PartialEq)]
pub struct State {
    pub id: u64,
    pub file_name: String,
    /// Its MD5, or `None` when RomM has no hash for it.
    #[serde(default, deserialize_with = "non_empty")]
    pub content_hash: Option<String>,
    /// RomM noted that its file is gone. Uploading it again doesn't clear this (RomM 5.5.2,
    /// `store_state_file`), so `is_stored` tells whether it still is.
    #[serde(default)]
    pub missing_from_fs: bool,
    #[serde(default)]
    pub labels: Option<Vec<String>>,
}

/// A Memory to upload to its game's states.
pub struct Upload<'a> {
    pub game_id: u64,
    /// Its file's name on the card, which RomM keeps it under.
    pub file_name: &'a str,
    pub contents: &'a [u8],
    /// Its picture, as a PNG.
    pub picture: Option<&'a [u8]>,
    /// The core that made it, and its version then.
    pub core: &'a str,
    pub core_version: &'a str,
    /// Whether to say it came from the Pocket's device, which needs `devices.write`.
    pub names_device: bool,
}

/// All the user's states, on every game.
pub fn states(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
) -> Result<Vec<State>, ListError> {
    let request = Request::get(base.api(&["states"])).with_bearer(sign_in.api_key());
    get_list(pocket_sync, &request)
}

/// Uploads `upload` and returns its state, or `None` when RomM no longer has its game. RomM updates
/// the game's state of that file name when there is one.
pub fn upload(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    upload: &Upload,
) -> Result<Option<State>, ListError> {
    let game_id = upload.game_id.to_string();
    let mut query = vec![
        ("rom_id", game_id.as_str()),
        ("emulator", EMULATOR),
        ("core", upload.core),
        ("core_version", upload.core_version),
    ];
    if upload.names_device {
        query.push(("device_id", sign_in.device_id()));
    }
    // RomM shows the picture with the state whose file has the same name but for the extension.
    let picture_name = format!("{}.png", without_extension(upload.file_name));
    let mut parts = vec![FormPart {
        name: "stateFile",
        file_name: Some(upload.file_name),
        content_type: Some("application/octet-stream"),
        contents: upload.contents,
    }];
    parts.extend(upload.picture.map(|picture| FormPart {
        name: "screenshotFile",
        file_name: Some(&picture_name),
        content_type: Some("image/png"),
        contents: picture,
    }));
    let url = base.api_with_query(&["states"], &query);
    let request = Request::post_multipart(url, &parts).with_bearer(sign_in.api_key());
    let response = send(pocket_sync, &request)?;
    match response.status {
        200 | 201 => Ok(Some(parse(&response)?)),
        404 => Ok(None),
        status => Err(refused(status)),
    }
}

/// Whether RomM has the file of state `state_id`.
pub fn is_stored(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    state_id: u64,
) -> Result<bool, ListError> {
    let state_id = state_id.to_string();
    let url = base.api(&["states", &state_id, "content"]);
    let request = Request::get(url).with_bearer(sign_in.api_key());
    match send(pocket_sync, &request)?.status {
        200 => Ok(true),
        404 => Ok(false),
        status => Err(refused(status)),
    }
}

/// Gives state `state_id` the label `LABEL`, in place of any it has.
pub fn label(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    state_id: u64,
) -> Result<(), ListError> {
    let state_id = state_id.to_string();
    let url = base.api(&["states", &state_id, "labels"]);
    let body = extism_pdk::json::json!({ "labels": [LABEL] });
    let request = Request::put_json(url, &body).with_bearer(sign_in.api_key());
    // Only the status says whether it's labelled; the state RomM sends back isn't needed.
    match send(pocket_sync, &request)?.status {
        200 => Ok(()),
        status => Err(refused(status)),
    }
}

/// RomM's `StateSchema` for state `id`, named `file_name`, with what the plugin reads as given and
/// the rest as RomM 5.5.2 returns it for a Memory it just took.
#[cfg(test)]
pub fn test_state_json(id: u64, file_name: &str, md5: &str) -> extism_pdk::json::Value {
    extism_pdk::json::json!({
        "id": id, "rom_id": 101, "user_id": 1, "file_name": file_name, "file_size_bytes": 1,
        "content_hash": md5, "missing_from_fs": false, "labels": [], "emulator": EMULATOR,
        "core": "Spiritualized.GBA", "core_version": "1.3.0", "origin_device_id": "c1a2",
        "is_public": false, "created_at": "2026-12-25T21:40:00+00:00", "screenshot": null
    })
}

#[cfg(test)]
mod tests {
    use extism_pdk::json::{Value, json};

    use super::*;
    use crate::pocket_sync::FakePocketSync;
    use crate::romm::{RequestError, base_url, test_error_response, test_sign_in};

    const STATES: &str = "https://romm.example.com/api/states";
    const NAME: &str = "20230818_235949_USR_00000000_Metroid Fusion (USA).sta";

    fn base() -> BaseUrl {
        base_url("https://romm.example.com").unwrap()
    }

    fn memory(picture: Option<&[u8]>, names_device: bool) -> Upload<'_> {
        Upload {
            game_id: 101,
            file_name: NAME,
            contents: b"memory",
            picture,
            core: "Spiritualized.GBA",
            core_version: "1.3.0",
            names_device,
        }
    }

    /// Uploads `memory` to a RomM that answers `status` and `body`.
    fn uploaded(
        memory: &Upload,
        status: u16,
        body: &str,
    ) -> (Result<Option<State>, ListError>, FakePocketSync) {
        let query = "rom_id=101&emulator=analogue-pocket&core=Spiritualized.GBA&core_version=1.3.0";
        let device = if memory.names_device {
            "&device_id=c1a2"
        } else {
            ""
        };
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("POST", &format!("{STATES}?{query}{device}"), status, body);
        let sent = upload(&mut pocket_sync, &base(), &test_sign_in("rmm_x"), memory);
        (sent, pocket_sync)
    }

    #[test]
    fn every_state_is_read_with_the_sign_in() {
        let mut lost = test_state_json(8, "lost.sta", "");
        lost["missing_from_fs"] = json!(true);
        lost["labels"] = Value::Null;
        let body = json!([test_state_json(7, NAME, "abc"), lost]).to_string();
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", STATES, 200, &body);

        let states = states(&mut pocket_sync, &base(), &test_sign_in("rmm_x")).unwrap();

        let expected = [
            State {
                id: 7,
                file_name: NAME.into(),
                content_hash: Some("abc".into()),
                missing_from_fs: false,
                labels: Some(Vec::new()),
            },
            State {
                id: 8,
                file_name: "lost.sta".into(),
                content_hash: None,
                missing_from_fs: true,
                labels: None,
            },
        ];
        assert_eq!(states, expected);
        let sign_in = ("Authorization", "Bearer rmm_x".to_string());
        assert_eq!(pocket_sync.sent[0].headers, [sign_in]);
    }

    #[test]
    fn a_memory_is_uploaded_with_its_picture() {
        let body = test_state_json(7, NAME, "abc").to_string();
        let (state, pocket_sync) = uploaded(&memory(Some(b"picture"), true), 200, &body);

        assert_eq!(state.unwrap().unwrap().id, 7);
        let sent = &pocket_sync.sent[0];
        assert_eq!(sent.form_part("stateFile"), b"memory");
        assert!(sent.form_part_head("stateFile").contains(NAME));
        assert_eq!(sent.form_part("screenshotFile"), b"picture");
        let picture = "20230818_235949_USR_00000000_Metroid Fusion (USA).png";
        assert!(sent.form_part_head("screenshotFile").contains(picture));
    }

    #[test]
    fn a_memory_without_a_picture_or_device_is_uploaded_without_them() {
        let body = test_state_json(7, NAME, "abc").to_string();
        let (state, pocket_sync) = uploaded(&memory(None, false), 200, &body);

        assert!(state.unwrap().is_some());
        let sent = String::from_utf8(pocket_sync.sent[0].body.clone().unwrap()).unwrap();
        assert!(!sent.contains("screenshotFile"));
    }

    #[test]
    fn romm_may_no_longer_have_the_game_or_may_refuse_a_memory() {
        let refusal = |status| uploaded(&memory(None, true), status, &test_error_response("no")).0;
        assert_eq!(refusal(404), Ok(None));
        assert_eq!(refusal(401), Err(ListError::Rejected));
        assert_eq!(refusal(403), Err(ListError::NotAllowed));
        assert_eq!(refusal(413), Err(RequestError::Unexpected(413).into()));
    }

    #[test]
    fn a_state_is_stored_while_romm_can_send_its_file() {
        let stored = |status| {
            let mut pocket_sync = FakePocketSync::default();
            pocket_sync.respond("GET", &format!("{STATES}/7/content"), status, "");
            is_stored(&mut pocket_sync, &base(), &test_sign_in("rmm_x"), 7)
        };
        assert_eq!(stored(200), Ok(true));
        assert_eq!(stored(404), Ok(false));
        assert_eq!(stored(401), Err(ListError::Rejected));
    }

    #[test]
    fn a_state_is_labelled() {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("PUT", &format!("{STATES}/7/labels"), 200, "{}");
        let labelled = label(&mut pocket_sync, &base(), &test_sign_in("rmm_x"), 7);
        assert_eq!(labelled, Ok(()));
        let expected = json!({"labels": ["Analogue Pocket"]});
        assert_eq!(pocket_sync.sent[0].json(), expected);
    }
}
