//! The manifest, `romm-sync/manifest.json`: the record of every file the plugin put on the Pocket,
//! so it only ever replaces, renames or deletes its own. See Architecture.md, sections 7.1 and 13.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::card::{self, Card, FileError, Recovered, Unreadable};
use crate::hash::Fingerprint;

/// The manifest's file in the plugin's folder.
const FILE: &str = "manifest.json";

/// `romm-sync/manifest.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default = "card::schema")]
    schema: u32,
    /// Goes up on every write, so a computer can tell whether a cached copy is current.
    #[serde(default)]
    revision: u64,
    /// RomM's ID for the Pocket's device when the games were recorded: it says which server their
    /// IDs belong to (Architecture §13, rule 8).
    romm_device_id: String,
    /// The games the plugin put on the Pocket, by RomM game ID. Every lookup is by ID.
    #[serde(default)]
    games: BTreeMap<u64, GameRecord>,
    /// The BIOS files the plugin put on the Pocket, by their path on the card, since two cores can
    /// share one.
    #[serde(default)]
    bios_files: BTreeMap<String, BiosRecord>,
}

/// A game the plugin put on the Pocket.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GameRecord {
    /// RomM's name for it, for logs, renames and recovery.
    pub name: String,
    /// The Pocket platform it was copied for, such as `gba`.
    pub platform: String,
    pub files: Vec<FileRecord>,
    /// When it was first copied or adopted, as RFC 3339.
    pub added_at: String,
}

impl GameRecord {
    /// Its file. The plugin records one for each game, so `None` comes only from a manifest edited
    /// by hand.
    pub fn file(&self) -> Option<&FileRecord> {
        match self.files.as_slice() {
            [file] => Some(file),
            _ => None,
        }
    }

    /// Its file, to change, as `file` gives it.
    pub fn file_mut(&mut self) -> Option<&mut FileRecord> {
        match self.files.as_mut_slice() {
            [file] => Some(file),
            _ => None,
        }
    }

    /// Whether all its files are on the card, as `on_card` says of each path.
    pub fn is_on_card(&self, on_card: impl Fn(&str) -> bool) -> bool {
        self.files.iter().all(|file| on_card(&file.path))
    }
}

/// A file the plugin put on the Pocket, and RomM's file it came from. The two differ when the game
/// was unzipped.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileRecord {
    /// Where it is on the card, from the card's root: `Assets/gba/common/Metroid Fusion (USA).gba`.
    pub path: String,
    /// Its size as written to the card.
    pub size: u64,
    /// Its MD5 as written to the card.
    pub md5: String,
    pub romm_file_id: u64,
    /// RomM's name for its file, which spots a rename in RomM.
    pub romm_file_name: String,
    pub romm_file_size: u64,
    /// `None` when RomM has no hash for its file.
    pub romm_file_md5: Option<String>,
    pub source: Source,
}

impl FileRecord {
    /// The size and MD5 of the file as the plugin wrote it.
    pub fn fingerprint(&self) -> Fingerprint {
        let md5 = self.md5.clone();
        Fingerprint {
            size: self.size,
            md5,
        }
    }
}

/// A BIOS file the plugin put on the Pocket, and RomM's firmware file it was copied from as it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BiosRecord {
    /// Its size as written to the card.
    pub size: u64,
    /// Its MD5 as written to the card.
    pub md5: String,
    pub romm_firmware_id: u64,
    /// RomM's name for its firmware file, which is often not the core's name for it.
    pub romm_file_name: String,
    /// `None` when RomM has no hash for its firmware file.
    pub romm_file_md5: Option<String>,
}

impl BiosRecord {
    /// The size and MD5 of the file as the plugin wrote it.
    pub fn fingerprint(&self) -> Fingerprint {
        let md5 = self.md5.clone();
        Fingerprint {
            size: self.size,
            md5,
        }
    }
}

/// How a file on the Pocket was made from RomM's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// RomM's file, copied as it is.
    File,
    /// A file unpacked from RomM's zip.
    ZipMember,
}

/// Which RomM device a manifest's games were recorded with, compared with the one the Pocket syncs
/// with now.
#[derive(Debug, PartialEq)]
pub enum DeviceMatch {
    Same,
    /// Another, but the manifest has no games, so it moved to the current device.
    Moved,
    /// Another device's games, whose IDs may be another server's (Architecture §13, rule 8).
    Other,
}

impl Manifest {
    /// A manifest with no games, for RomM device `romm_device_id`.
    pub fn new(romm_device_id: &str) -> Self {
        Manifest {
            schema: card::SCHEMA,
            revision: 0,
            romm_device_id: romm_device_id.into(),
            games: BTreeMap::new(),
            bios_files: BTreeMap::new(),
        }
    }

    /// The record of game `game_id`, when the plugin put it on the Pocket.
    pub fn game(&self, game_id: u64) -> Option<&GameRecord> {
        self.games.get(&game_id)
    }

    /// Every game the plugin put on the Pocket.
    pub fn games(&self) -> impl Iterator<Item = &GameRecord> {
        self.games.values()
    }

    /// Every game the plugin put on the Pocket, with its RomM game ID.
    pub fn games_by_id(&self) -> impl Iterator<Item = (u64, &GameRecord)> {
        self.games.iter().map(|(&id, record)| (id, record))
    }

    /// The games with a file recorded at `path`, with their IDs, compared as the card compares
    /// names (`card::same_path`). A manifest from before the plugin stopped writing over files can
    /// record two games at one path.
    pub fn games_at<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (u64, &'a GameRecord)> {
        self.games_by_id().filter(move |(_, record)| {
            record
                .files
                .iter()
                .any(|file| card::same_path(&file.path, path))
        })
    }

    /// The record of game `game_id`, to refresh what RomM changed about it.
    pub fn game_mut(&mut self, game_id: u64) -> Option<&mut GameRecord> {
        self.games.get_mut(&game_id)
    }

    /// Records game `game_id` as `record`, replacing any record of it.
    pub fn record(&mut self, game_id: u64, record: GameRecord) {
        self.games.insert(game_id, record);
    }

    /// Forgets game `game_id`, once its files are removed from the Pocket.
    pub fn forget(&mut self, game_id: u64) {
        self.games.remove(&game_id);
    }

    /// The record of the BIOS file at `path` on the card, when the plugin put it there.
    pub fn bios_file(&self, path: &str) -> Option<&BiosRecord> {
        self.bios_files.get(path)
    }

    /// Every BIOS file the plugin put on the Pocket, with its path on the card.
    pub fn bios_files(&self) -> impl Iterator<Item = (&str, &BiosRecord)> {
        self.bios_files
            .iter()
            .map(|(path, record)| (path.as_str(), record))
    }

    /// Records the BIOS file at `path` on the card as `record`, replacing any record of it.
    pub fn record_bios_file(&mut self, path: &str, record: BiosRecord) {
        self.bios_files.insert(path.into(), record);
    }

    /// Forgets the BIOS file at `path`: Repair, dropping a record whose path can't be one of the
    /// plugin's files.
    pub fn forget_bios_file(&mut self, path: &str) {
        self.bios_files.remove(path);
    }

    /// Whether it records no games and no BIOS files.
    pub fn is_empty(&self) -> bool {
        self.games.is_empty() && self.bios_files.is_empty()
    }

    /// Forgets every game and BIOS file, whose files stay on the Pocket, no longer managed, and
    /// moves the manifest to RomM device `romm_device_id`: Pair as new device, whose RomM IDs may
    /// be another server's (Architecture §13, rule 8).
    pub fn clear(&mut self, romm_device_id: &str) {
        self.games.clear();
        self.bios_files.clear();
        self.romm_device_id = romm_device_id.into();
    }

    /// Matches the manifest to RomM device `romm_device_id`, the one the Pocket syncs with now. A
    /// manifest without games or BIOS files has nothing to mix up, so it moves to that device.
    pub fn match_device(&mut self, romm_device_id: &str) -> DeviceMatch {
        if self.romm_device_id == romm_device_id {
            DeviceMatch::Same
        } else if self.is_empty() {
            self.romm_device_id = romm_device_id.into();
            DeviceMatch::Moved
        } else {
            DeviceMatch::Other
        }
    }
}

/// The manifest on the card, or its backup when it's missing or can't be read. `None` when there's
/// neither.
pub fn load(card: &Card) -> Result<Option<Recovered<Manifest>>, Unreadable> {
    card.read_with_backup(FILE)
}

/// The manifest on the card, without falling back to its backup: Unpair, which deletes both,
/// removes only what the manifest itself records. `None` when there's no such file. The error says
/// why it can't be read.
pub fn load_without_backup(card: &Card) -> Result<Option<Manifest>, FileError> {
    card.read(FILE)
}

/// Writes `manifest` to the card with its revision raised, keeping the one it replaces as the
/// backup. The error says why it can't be written.
pub fn save(card: &Card, manifest: &mut Manifest) -> Result<(), FileError> {
    manifest.revision += 1;
    card.write_with_backup(FILE, manifest)
}

/// Writes `manifest`, whose records were just cleared, as `save` does, then deletes the backup,
/// which holds the records it replaced: kept, `load` would bring them back whenever the manifest
/// can't be read (Architecture §13, rule 8). The error says why either can't be done.
pub fn save_cleared(card: &Card, manifest: &mut Manifest) -> Result<(), FileError> {
    save(card, manifest)?;
    card.delete_backup(FILE)
}

/// Deletes the manifest and its backup from the card: Unpair, once the files it records are
/// removed (Architecture §5.5). The error says why one can't be deleted.
pub fn delete(card: &Card) -> Result<(), FileError> {
    card.delete_with_backup(FILE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::test_json;
    use extism_pdk::json::json;
    use std::fs;

    /// Device `c1a2`'s manifest, with Metroid Fusion unzipped from RomM's zip, and the Neo Geo
    /// Pocket's BIOS file.
    fn metroid_fusion() -> Manifest {
        let mut manifest = Manifest::new("c1a2");
        let file = FileRecord {
            path: "Assets/gba/common/Metroid Fusion (USA).gba".into(),
            size: 8388608,
            md5: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".into(),
            romm_file_id: 5678,
            romm_file_name: "Metroid Fusion (USA).zip".into(),
            romm_file_size: 4891234,
            romm_file_md5: None,
            source: Source::ZipMember,
        };
        let game = GameRecord {
            name: "Metroid Fusion (USA)".into(),
            platform: "gba".into(),
            files: vec![file],
            added_at: "2026-11-18T09:05:00Z".into(),
        };
        manifest.games.insert(1234, game);
        let bios = BiosRecord {
            size: 65536,
            md5: "d87d876c4391935c9d48ef352a3ff02d".into(),
            romm_firmware_id: 231,
            romm_file_name: "ngp_bios.ngp".into(),
            romm_file_md5: Some("d87d876c4391935c9d48ef352a3ff02d".into()),
        };
        manifest.record_bios_file("Assets/jtngp/common/ngp.rom", bios);
        manifest
    }

    #[test]
    fn games_are_found_by_their_files_path_whatever_its_capitals() {
        let mut manifest = metroid_fusion();
        let ids_at = |manifest: &Manifest, path| -> Vec<u64> {
            manifest.games_at(path).map(|(id, _)| id).collect()
        };
        let path = "assets/GBA/common/metroid fusion (usa).GBA";
        assert_eq!(ids_at(&manifest, path), [1234]);
        assert!(ids_at(&manifest, "Assets/jtngp/common/ngp.rom").is_empty());
        // RomM keeps file names as they are on its disk, so they can be in any script.
        let mut odyssey = metroid_fusion();
        let file = &mut odyssey.games.get_mut(&1234).unwrap().files[0];
        file.path = "Assets/gba/common/ΟΔΥΣΣΕΥΣ.gba".into();
        assert_eq!(ids_at(&odyssey, "Assets/gba/common/ΟΔΥΣΣΕΥΣ.gba"), [1234]);
        assert_eq!(ids_at(&odyssey, "assets/gba/common/οδυσσευς.gba"), [1234]);
        manifest.forget(1234);
        assert_eq!(manifest.game(1234), None);
        assert!(ids_at(&manifest, path).is_empty());
    }

    #[test]
    fn a_manifest_is_saved_as_architecture_shows_and_read_back() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let mut manifest = metroid_fusion();
        save(&card, &mut manifest).unwrap();
        assert_eq!(
            test_json::read(&test_json::file(&root, FILE)),
            json!({
                "schema": 1,
                "revision": 1,
                "romm_device_id": "c1a2",
                "games": {
                    "1234": {
                        "name": "Metroid Fusion (USA)",
                        "platform": "gba",
                        "files": [{
                            "path": "Assets/gba/common/Metroid Fusion (USA).gba",
                            "size": 8388608,
                            "md5": "1f2e3d4c5b6a79881f2e3d4c5b6a7988",
                            "romm_file_id": 5678,
                            "romm_file_name": "Metroid Fusion (USA).zip",
                            "romm_file_size": 4891234,
                            "romm_file_md5": null,
                            "source": "zip-member"
                        }],
                        "added_at": "2026-11-18T09:05:00Z"
                    }
                },
                "bios_files": {
                    "Assets/jtngp/common/ngp.rom": {
                        "size": 65536,
                        "md5": "d87d876c4391935c9d48ef352a3ff02d",
                        "romm_firmware_id": 231,
                        "romm_file_name": "ngp_bios.ngp",
                        "romm_file_md5": "d87d876c4391935c9d48ef352a3ff02d"
                    }
                }
            })
        );
        assert_eq!(load(&card), Ok(Some(Recovered::File(manifest))));
    }

    #[test]
    fn each_save_raises_the_revision_and_keeps_the_last_one_as_the_backup() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let mut manifest = Manifest::new("c1a2");
        save(&card, &mut manifest).unwrap();
        save(&card, &mut manifest).unwrap();
        assert_eq!(manifest.revision, 2);
        let backup = test_json::read(&test_json::file(&root, "manifest.json.bak"));
        assert_eq!(backup["revision"], 1);
    }

    #[test]
    fn a_manifest_needs_only_its_device() {
        let root = card::test_card();
        test_json::write(
            &test_json::file(&root, FILE),
            &json!({"romm_device_id": "c1a2"}),
        );
        let loaded = load(&Card::new(root.path()));
        assert_eq!(loaded, Ok(Some(Recovered::File(Manifest::new("c1a2")))));
    }

    #[test]
    fn a_manifest_without_games_moves_to_a_new_device() {
        let mut manifest = Manifest::new("b7e9");
        assert_eq!(manifest.match_device("b7e9"), DeviceMatch::Same);
        assert_eq!(manifest.match_device("c1a2"), DeviceMatch::Moved);
        assert_eq!(manifest, Manifest::new("c1a2"));
    }

    #[test]
    fn another_devices_games_are_left_as_they_are() {
        let mut manifest = metroid_fusion();
        assert_eq!(manifest.match_device("b7e9"), DeviceMatch::Other);
        assert_eq!(manifest, metroid_fusion());
    }

    #[test]
    fn clearing_forgets_every_game_and_bios_file_for_the_new_device() {
        let mut manifest = metroid_fusion();
        manifest.revision = 41;
        assert!(!manifest.is_empty());
        manifest.clear("b7e9");
        let mut cleared = Manifest::new("b7e9");
        cleared.revision = 41;
        assert_eq!(manifest, cleared);
        assert!(manifest.is_empty());
    }

    #[test]
    fn a_cleared_manifest_keeps_no_backup_of_the_records_it_replaced() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let mut manifest = metroid_fusion();
        save(&card, &mut manifest).unwrap();
        manifest.clear("b7e9");
        save_cleared(&card, &mut manifest).unwrap();
        assert!(!test_json::file(&root, "manifest.json.bak").exists());
        assert_eq!(load(&card), Ok(Some(Recovered::File(manifest))));
    }

    #[test]
    fn loading_without_the_backup_never_falls_back_to_it() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let mut manifest = metroid_fusion();
        save(&card, &mut manifest).unwrap();
        save(&card, &mut manifest).unwrap();
        test_json::write_text(&test_json::file(&root, FILE), "{");
        assert!(load_without_backup(&card).is_err());
        fs::remove_file(test_json::file(&root, FILE)).unwrap();
        assert_eq!(load_without_backup(&card), Ok(None));
    }

    #[test]
    fn deleting_takes_the_manifest_its_backup_and_a_leftover_temporary_file() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let mut manifest = metroid_fusion();
        save(&card, &mut manifest).unwrap();
        save(&card, &mut manifest).unwrap();
        let temporary = test_json::file(&root, "manifest.json.tmp");
        test_json::write_text(&temporary, "{");
        delete(&card).unwrap();
        assert_eq!(load(&card), Ok(None));
        assert!(!test_json::file(&root, "manifest.json.bak").exists());
        assert!(!temporary.exists());
        // Already gone counts as deleted.
        assert_eq!(delete(&card), Ok(()));
    }

    #[test]
    fn another_devices_bios_files_are_left_as_they_are_too() {
        let mut manifest = metroid_fusion();
        manifest.games.clear();
        assert_eq!(manifest.match_device("b7e9"), DeviceMatch::Other);
        assert_eq!(manifest.romm_device_id, "c1a2");
    }
}
