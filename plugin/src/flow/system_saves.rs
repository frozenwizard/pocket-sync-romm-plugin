//! Backing up system saves in a sync: which ones RomM doesn't have, and uploading them to RomM
//! memory cards. See Architecture.md, section 10.9.

use super::summary::SystemSavesCount;
use super::{Copying, end_line, list_failed, log_file_error, log_section, names, request_error};
use crate::card::{Card, SystemSavesSetting, UnreadableSave};
use crate::clock;
use crate::pocket_sync::PocketSync;
use crate::romm::ListError;
use crate::romm::memory_cards::{self, MemoryCard, SaveFile, Version};
use crate::romm::pairing::Permission;
use crate::system_saves::{CoreToBackUp, Destination};
use crate::ui::{self, Key, PluginMessage, Strings};

/// The permissions backing up system saves needs (Architecture §8).
const PERMISSIONS: &[Permission] = &[Permission::AssetsRead, Permission::AssetsWrite];

/// What became of a core's system saves.
enum BackedUp {
    /// RomM had them already.
    InRomm,
    Uploaded,
}

/// A sync's backup of system saves, under way.
struct Backup<'a> {
    strings: &'a Strings,
    copying: &'a Copying<'a>,
    /// The emulator of the Pocket's RomM memory cards: its channels' label.
    label: &'a str,
    /// Whether a changed system save gets a new RomM memory card.
    create_new: bool,
}

/// Backs up the system saves on `card` of `cores` that RomM at `copying` doesn't have, as `setting`
/// says, to the RomM memory cards labelled `label` (Architecture §10.9). Nothing on the card
/// changes, and what can't be backed up is logged and left for the next sync. Returns how many
/// cores' RomM has now, or `None` when they aren't backed up. The error is the question the sync
/// ends with, when RomM rejects the sign-in.
pub fn back_up(
    strings: &Strings,
    card: &Card,
    copying: &Copying,
    label: &str,
    setting: SystemSavesSetting,
    cores: &[CoreToBackUp],
    pocket_sync: &mut impl PocketSync,
) -> Result<Option<SystemSavesCount>, PluginMessage> {
    if setting == SystemSavesSetting::Off {
        return Ok(None);
    }
    let mut counted = SystemSavesCount::default();
    let mut saves = Vec::new();
    let mut unreadable = Vec::new();
    for to_back_up in cores {
        match card.system_saves(to_back_up.core) {
            Ok(files) if files.is_empty() => {}
            Ok(files) => saves.push((to_back_up, files)),
            Err(save) => unreadable.push((strings.get(to_back_up.core.system_name), save)),
        }
    }
    if saves.is_empty() && unreadable.is_empty() {
        return Ok(Some(counted));
    }
    log_section(strings, Key::SectionBackingUpSystemSaves, pocket_sync);
    for (system, UnreadableSave { path, error }) in &unreadable {
        let values = [("system", *system), ("path", path)];
        log_file_error(strings, Key::SystemSaveUnread, &values, error, pocket_sync);
    }
    // Every one not known to be in RomM, until it is.
    counted.not_backed_up = saves.len() + unreadable.len();
    if saves.is_empty() {
        return Ok(Some(counted));
    }
    let host = copying.host;
    let count = saves.len().to_string();
    let values = [("count", count.as_str()), ("host", host)];
    // Logged first: when the server can't be reached, Extism ends the call before anything else is.
    pocket_sync.log(&strings.fill(Key::ReadingRommMemoryCards, &values));
    let listed = memory_cards::memory_cards(pocket_sync, copying.base, copying.sign_in, label);
    let memory_cards = match listed {
        Ok(memory_cards) => memory_cards,
        Err(ListError::Request(error)) => {
            let reason = request_error(strings, host, error);
            let line = ui::with_reason(strings, Key::RommMemoryCardsUnread, &[], &reason);
            pocket_sync.log(&line);
            return Ok(Some(counted));
        }
        Err(ListError::NotAllowed) => {
            log_not_allowed(strings, pocket_sync);
            return Ok(Some(counted));
        }
        Err(ListError::Rejected) => {
            return Err(list_failed(strings, host, ListError::Rejected, pocket_sync));
        }
    };
    let backup = Backup {
        strings,
        copying,
        label,
        create_new: setting == SystemSavesSetting::CreateNew,
    };
    for (to_back_up, files) in &saves {
        match backup.back_up_core(to_back_up, files, &memory_cards, pocket_sync) {
            Ok(BackedUp::InRomm) => counted.in_romm += 1,
            Ok(BackedUp::Uploaded) => counted.uploaded += 1,
            Err(ListError::Request(error)) => {
                let reason = request_error(strings, host, error);
                let system = [("system", strings.get(to_back_up.core.system_name))];
                let key = Key::SystemSaveNotBackedUp;
                pocket_sync.log(&ui::with_reason(strings, key, &system, &reason));
                continue;
            }
            Err(ListError::NotAllowed) => {
                log_not_allowed(strings, pocket_sync);
                break;
            }
            Err(ListError::Rejected) => {
                return Err(list_failed(strings, host, ListError::Rejected, pocket_sync));
            }
        }
        counted.not_backed_up -= 1;
    }
    if counted.in_romm > 0 {
        let count = counted.in_romm.to_string();
        pocket_sync.log(&strings.fill(Key::SystemSavesInRomm, &[("count", &count)]));
    }
    Ok(Some(counted))
}

/// Says no more system saves are backed up, since pairing didn't grant what that needs.
fn log_not_allowed(strings: &Strings, pocket_sync: &mut impl PocketSync) {
    let needs = names(PERMISSIONS);
    pocket_sync.log(&strings.fill(Key::SystemSavesNotAllowed, &[("permissions", &needs)]));
}

impl Backup<'_> {
    /// Uploads `files`, the system saves of `to_back_up`'s core, unless the newest version among
    /// its RomM memory cards holds them. `memory_cards` are the Pocket's. The log has a line open
    /// only while they're uploaded, and says where to download them; the caller says why they
    /// weren't.
    fn back_up_core(
        &self,
        to_back_up: &CoreToBackUp,
        files: &[SaveFile],
        memory_cards: &[MemoryCard],
        pocket_sync: &mut impl PocketSync,
    ) -> Result<BackedUp, ListError> {
        let core = to_back_up.core;
        let own = core.memory_cards(memory_cards);
        let mut newest = match own.undated {
            Some(memory_card) => self.newest_version(memory_card, pocket_sync)?,
            None => None,
        };
        let mut last_dated_is_empty = false;
        for memory_card in &own.dated {
            let Some(version) = self.newest_version(memory_card, pocket_sync)? else {
                last_dated_is_empty = true;
                continue;
            };
            if newest.as_ref().is_none_or(|newest| newest.id < version.id) {
                newest = Some(version);
            }
            break;
        }
        if newest.is_some_and(|version| version.holds(files)) {
            return Ok(BackedUp::InRomm);
        }
        let destination = match self.create_new {
            true => core.creating_new(&own, last_dated_is_empty, &clock::now()),
            false => core.overwriting(&own),
        };
        let system = [("system", self.strings.get(core.system_name))];
        pocket_sync.write(&self.strings.fill(Key::BackingUpSystemSave, &system));
        let uploaded = self.upload(to_back_up, files, destination, pocket_sync);
        end_line(self.strings, uploaded.is_ok(), pocket_sync);
        let url = memory_cards::download_url(self.copying.base, uploaded?);
        pocket_sync.log(&self.strings.fill(Key::SystemSaveDownload, &[("url", &url)]));
        Ok(BackedUp::Uploaded)
    }

    /// The newest version of `memory_card`, or `None` when nothing was uploaded to it.
    fn newest_version(
        &self,
        memory_card: &MemoryCard,
        pocket_sync: &mut impl PocketSync,
    ) -> Result<Option<Version>, ListError> {
        let Copying { base, sign_in, .. } = self.copying;
        let versions = memory_cards::versions(pocket_sync, base, sign_in, memory_card.id)?;
        Ok(versions.into_iter().next())
    }

    /// Uploads `files` to `destination`, made first when it's new, and returns the RomM memory
    /// card's ID.
    fn upload(
        &self,
        to_back_up: &CoreToBackUp,
        files: &[SaveFile],
        destination: Destination,
        pocket_sync: &mut impl PocketSync,
    ) -> Result<u64, ListError> {
        let Copying { base, sign_in, .. } = self.copying;
        let id = match destination {
            Destination::Existing(id) => id,
            Destination::New(name) => {
                let system_id = to_back_up.system_id;
                memory_cards::create(pocket_sync, base, sign_in, &name, self.label, system_id)?.id
            }
        };
        memory_cards::upload(pocket_sync, base, sign_in, id, files)?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use extism_pdk::json::{Value, json};
    use std::fs;
    use tempfile::TempDir;

    use super::super::BLANK_LINE;
    use super::*;
    use crate::card::{test_card, test_json};
    use crate::pocket_sync::FakePocketSync;
    use crate::romm::memory_cards::{test_memory_card_json, test_version_json};
    use crate::romm::{RequestError, base_url, test_sign_in};
    use crate::system_saves::test_sharing_core;

    const HOST: &str = "https://romm.example.com";
    const LABEL: &str = "analogue-pocket-6f1c5d0e";
    const GAMECOM: &str = "jakesjews.GameCom";
    const DATED: &str = "jakesjews.GameCom 2026-12-29 09:00 UTC";
    const LISTED: &str = "GET /api/memory-cards";
    const OVERWRITE: SystemSavesSetting = SystemSavesSetting::Overwrite;
    const CREATE_NEW: SystemSavesSetting = SystemSavesSetting::CreateNew;

    fn url(path: &str) -> String {
        format!("{HOST}/api/memory-cards{path}")
    }

    /// A card with Game.com's system save, holding `contents`.
    fn card_with(contents: &str) -> TempDir {
        let root = test_card();
        let path = root.path().join("Saves/gamecom/common/gamecom.sav");
        test_json::write_text(&path, contents);
        root
    }

    /// RomM's version `id`, holding Game.com's system save `contents`.
    fn version(id: u64, contents: &str) -> Value {
        let contents = contents.into();
        let name = "gamecom.sav";
        test_version_json(id, &[SaveFile { name, contents }])
    }

    /// RomM with the Pocket's RomM memory cards `memory_cards`, in the order RomM lists them,
    /// each with its ID, name and versions. It takes a new one as 50, and uploads to all of them.
    fn romm(memory_cards: &[(u64, &str, &[Value])]) -> FakePocketSync {
        let mut romm = FakePocketSync::default();
        let listed: Vec<_> = memory_cards
            .iter()
            .map(|(id, name, _)| test_memory_card_json(*id, name))
            .collect();
        let list = url(&format!("?emulator={LABEL}"));
        romm.respond("GET", &list, 200, Value::from(listed).to_string());
        for (id, _, versions) in memory_cards {
            let versions_url = url(&format!("/{id}/versions"));
            let versions = Value::from(*versions).to_string();
            romm.respond("GET", &versions_url, 200, versions);
            romm.respond("POST", &versions_url, 200, "{}");
        }
        let made = test_memory_card_json(50, "new").to_string();
        romm.respond("POST", &url(""), 200, made);
        romm.respond("POST", &url("/50/versions"), 200, "{}");
        romm
    }

    /// Backs up the system saves of the cores in the folders `cores` on the card at `root` to
    /// `romm`, on its system 40.
    fn back_up_cores(
        root: &TempDir,
        cores: &[&str],
        setting: SystemSavesSetting,
        romm: &mut FakePocketSync,
    ) -> Result<Option<SystemSavesCount>, PluginMessage> {
        let copying = Copying {
            host: HOST,
            base: &base_url(HOST).unwrap(),
            sign_in: &test_sign_in("rmm_x"),
        };
        let to_back_up = |folder: &&str| CoreToBackUp {
            core: test_sharing_core(folder),
            system_id: Some(40),
        };
        let cores: Vec<_> = cores.iter().map(to_back_up).collect();
        let (strings, card) = (Strings::new("en-US"), Card::new(root.path()));
        back_up(&strings, &card, &copying, LABEL, setting, &cores, romm)
    }

    /// `back_up_cores` for Game.com, which goes on with the sync.
    fn back_up_gamecom(
        root: &TempDir,
        setting: SystemSavesSetting,
        romm: &mut FakePocketSync,
    ) -> SystemSavesCount {
        let counted = back_up_cores(root, &[GAMECOM], setting, romm);
        counted.unwrap().unwrap()
    }

    /// What was sent to RomM, as each request's method and path, without its query.
    fn sent(romm: &FakePocketSync) -> Vec<String> {
        let path = |url: &str| {
            let path = url.strip_prefix(HOST).unwrap().split('?').next();
            path.unwrap().to_string()
        };
        let requests = romm.sent.iter();
        requests
            .map(|request| format!("{} {}", request.method, path(&request.url)))
            .collect()
    }

    fn counted(uploaded: usize, in_romm: usize, not_backed_up: usize) -> SystemSavesCount {
        SystemSavesCount {
            uploaded,
            in_romm,
            not_backed_up,
        }
    }

    #[test]
    fn a_first_backup_makes_a_romm_memory_card_named_after_the_core() {
        let root = card_with("saves");
        let mut romm = romm(&[]);
        assert_eq!(
            back_up_gamecom(&root, OVERWRITE, &mut romm),
            counted(1, 0, 0)
        );

        let made = json!({"name": GAMECOM, "emulator": LABEL, "platform_id": 40,
            "is_public": false});
        assert_eq!(romm.sent[1].json(), made);
        let requests = [
            LISTED,
            "POST /api/memory-cards",
            "POST /api/memory-cards/50/versions",
        ];
        assert_eq!(sent(&romm), requests);
        let log = [
            BLANK_LINE,
            "──── Backing up system saves ────",
            "Checking https://romm.example.com for system saves already backed up (on this \
             Pocket: 1)…",
            "Backing up Game.com's system save to RomM… ✅",
            "    Download: https://romm.example.com/api/memory-cards/50/content",
        ];
        assert_eq!(romm.lines, log);
        // The Pocket's is only read.
        let on_pocket = root.path().join("Saves/gamecom/common/gamecom.sav");
        assert_eq!(fs::read_to_string(on_pocket).unwrap(), "saves");
    }

    #[test]
    fn a_system_save_romm_has_isnt_uploaded_whichever_way_it_was_backed_up() {
        let root = card_with("saves");
        for (undated, dated) in [(9, 8), (8, 9)] {
            // The newest version is the one with the Pocket's saves.
            let contents = |id| if id == 9 { "saves" } else { "older" };
            for setting in [OVERWRITE, CREATE_NEW] {
                let mut romm = romm(&[
                    (6, GAMECOM, &[version(undated, contents(undated))]),
                    (7, DATED, &[version(dated, contents(dated))]),
                ]);
                let count = back_up_gamecom(&root, setting, &mut romm);
                assert_eq!(count, counted(0, 1, 0));
                let requests = [
                    LISTED,
                    "GET /api/memory-cards/6/versions",
                    "GET /api/memory-cards/7/versions",
                ];
                assert_eq!(sent(&romm), requests);
                let last = romm.lines.last().unwrap();
                assert_eq!(last, "System saves unchanged since their last backup: 1");
            }
        }
    }

    #[test]
    fn an_older_backup_made_public_isnt_taken_for_the_newest() {
        // Changed last, so RomM lists it first.
        let older = (7, DATED, &[version(8, "older")] as &[_]);
        let newest_name = "jakesjews.GameCom 2026-12-30 09:00 UTC";
        let newest = (8, newest_name, &[version(9, "saves")] as &[_]);

        let mut unchanged = romm(&[older, newest]);
        let count = back_up_gamecom(&card_with("saves"), CREATE_NEW, &mut unchanged);
        assert_eq!(count, counted(0, 1, 0));

        // Put back by hand, the older save is what the newest backup has to hold.
        let mut put_back = romm(&[older, newest]);
        let count = back_up_gamecom(&card_with("older"), CREATE_NEW, &mut put_back);
        assert_eq!(count, counted(1, 0, 0));
    }

    #[test]
    fn overwriting_adds_a_version_to_the_cores_romm_memory_card() {
        let root = card_with("new saves");
        // One that went back to what an older version holds is new too.
        for older in ["older", "new saves"] {
            let mut romm = romm(&[(7, GAMECOM, &[version(9, "saves"), version(8, older)])]);
            let count = back_up_gamecom(&root, OVERWRITE, &mut romm);
            assert_eq!(count, counted(1, 0, 0));
            let requests = [
                LISTED,
                "GET /api/memory-cards/7/versions",
                "POST /api/memory-cards/7/versions",
            ];
            assert_eq!(sent(&romm), requests);
        }
    }

    #[test]
    fn creating_new_makes_another_romm_memory_card_when_a_save_changed() {
        let root = card_with("new saves");
        let mut romm = romm(&[
            (8, DATED, &[version(9, "saves")]),
            (7, GAMECOM, &[version(8, "saves")]),
        ]);
        let count = back_up_gamecom(&root, CREATE_NEW, &mut romm);
        assert_eq!(count, counted(1, 0, 0));
        let requests = [
            LISTED,
            "GET /api/memory-cards/7/versions",
            "GET /api/memory-cards/8/versions",
            "POST /api/memory-cards",
            "POST /api/memory-cards/50/versions",
        ];
        assert_eq!(sent(&romm), requests);
        let name = romm.sent[3].json()["name"].as_str().unwrap().to_string();
        assert!(name.starts_with("jakesjews.GameCom 20"), "{name}");
        assert!(name.ends_with(" UTC"), "{name}");
    }

    #[test]
    fn creating_new_goes_on_with_a_romm_memory_card_whose_upload_failed() {
        let root = card_with("new saves");
        let before = "jakesjews.GameCom 2026-12-28 09:00 UTC";
        let mut romm = romm(&[(8, DATED, &[]), (7, before, &[version(8, "saves")])]);
        back_up_gamecom(&root, CREATE_NEW, &mut romm);
        let requests = [
            LISTED,
            "GET /api/memory-cards/8/versions",
            "GET /api/memory-cards/7/versions",
            "POST /api/memory-cards/8/versions",
        ];
        assert_eq!(sent(&romm), requests);
    }

    #[test]
    fn a_blank_system_save_is_backed_up_like_any_other() {
        let root = card_with("\0\0\0\0");
        let mut romm = romm(&[]);
        assert_eq!(
            back_up_gamecom(&root, OVERWRITE, &mut romm),
            counted(1, 0, 0)
        );
    }

    #[test]
    fn a_core_that_cant_be_backed_up_doesnt_stop_the_others() {
        let root = card_with("saves");
        // A folder has nothing to read.
        fs::create_dir_all(root.path().join("Saves/2600/common/fa2.sav")).unwrap();
        let scores = root.path().join("Saves/7800/common/hsc.sav");
        test_json::write_text(&scores, "scores");
        let mut romm = romm(&[(7, GAMECOM, &[])]);
        romm.respond_instead("POST", &url("/7/versions"), 500, "");

        let cores = ["Miasmark.2600", GAMECOM, "Miasmark.7800"];
        let count = back_up_cores(&root, &cores, OVERWRITE, &mut romm);

        assert_eq!(count, Ok(Some(counted(1, 0, 2))));
        let unread = "❌ Couldn't read Saves/2600/common/fa2.sav on the card: ";
        let line = romm.lines.iter().find(|line| line.starts_with(unread));
        let line = line.unwrap_or_else(|| panic!("{:#?}", romm.lines));
        assert!(
            line.ends_with("Atari 2600's system save wasn't backed up."),
            "{line}"
        );
        let failed = "Backing up Game.com's system save to RomM… ❌";
        let at = romm.lines.iter().position(|line| line == failed).unwrap();
        let why = &romm.lines[at + 1];
        assert!(
            why.starts_with("❌ Couldn't back up Game.com's system save. "),
            "{why}"
        );
        let backed_up = "Backing up Atari 7800's system save to RomM… ✅";
        assert_eq!(romm.lines[at + 2], backed_up);
    }

    #[test]
    fn nothing_is_uploaded_when_the_romm_memory_cards_cant_be_read() {
        let root = card_with("saves");
        let strings = Strings::new("en-US");
        let list = url(&format!("?emulator={LABEL}"));
        let reason = request_error(&strings, HOST, RequestError::Unexpected(500));
        let unread = ui::with_reason(&strings, Key::RommMemoryCardsUnread, &[], &reason);
        let off = "⏭️ Backing up system saves is off: it needs assets.read, assets.write.";
        for (status, line) in [(500, unread.as_str()), (403, off)] {
            let mut romm = romm(&[]);
            romm.respond_instead("GET", &list, status, "");
            let count = back_up_gamecom(&root, OVERWRITE, &mut romm);
            assert_eq!(count, counted(0, 0, 1));
            assert_eq!(sent(&romm), [LISTED]);
            assert_eq!(romm.lines.last().unwrap(), line);
        }
    }

    #[test]
    fn without_permission_to_upload_the_rest_are_left() {
        let root = card_with("saves");
        let scores = root.path().join("Saves/7800/common/hsc.sav");
        test_json::write_text(&scores, "scores");
        let mut romm = romm(&[]);
        romm.respond_instead("POST", &url(""), 403, "");
        let count = back_up_cores(&root, &[GAMECOM, "Miasmark.7800"], OVERWRITE, &mut romm);
        assert_eq!(count, Ok(Some(counted(0, 0, 2))));
        assert_eq!(sent(&romm), [LISTED, "POST /api/memory-cards"]);
    }

    #[test]
    fn a_rejected_sign_in_ends_the_sync() {
        let root = card_with("saves");
        let connect = ui::connect(&Strings::new("en-US"), HOST);
        for (method, path) in [("GET", format!("?emulator={LABEL}")), ("POST", "".into())] {
            let mut romm = romm(&[]);
            romm.respond_instead(method, &url(&path), 401, "");
            let end = back_up_cores(&root, &[GAMECOM], OVERWRITE, &mut romm);
            assert_eq!(end, Err(connect.clone()), "{method}");
        }
    }

    #[test]
    fn with_nothing_to_back_up_or_turned_off_romm_isnt_asked() {
        let mut romm = FakePocketSync::default();
        let nothing = back_up_gamecom(&test_card(), OVERWRITE, &mut romm);
        assert_eq!(nothing, counted(0, 0, 0));
        let root = card_with("saves");
        let off = back_up_cores(&root, &[GAMECOM], SystemSavesSetting::Off, &mut romm);
        assert_eq!(off, Ok(None));
        // A system without a game the plugin copied isn't in the list of cores.
        let none = back_up_cores(&root, &[], OVERWRITE, &mut romm);
        assert_eq!(none, Ok(Some(counted(0, 0, 0))));
        assert_eq!(romm.lines, Vec::<String>::new());
    }
}
