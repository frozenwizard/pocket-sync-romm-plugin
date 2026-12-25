//! The manifest, `romm-sync/manifest.json`: the record of every file the plugin put on the Pocket,
//! so it only ever replaces, renames or deletes its own. See Architecture.md, sections 7.1 and 13.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::card::{self, AssetPath, Card, FileError, FileMove, Recovered, Unreadable};
use crate::choose::RommFile;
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
    /// Of a Neo Geo game, where the instance JSON its core loads it with is, from the card's root,
    /// which its save is named after (Architecture §10.1). Kept here so its save is still found when
    /// the core or the instance JSON is gone. `None` for any other game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instance_json: Option<String>,
    /// Its save's last-synced state, read through `save`, which checks its path. `None` until it
    /// has a synced save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    save: Option<SaveRecord>,
    /// When it was first copied or adopted, as RFC 3339.
    pub added_at: String,
}

/// What became of a game's save when the game got a new name on the Pocket (`Card::move_save`),
/// which says what its save record does (`GameRecord::follow_save`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SaveMoved {
    /// It's at the game's new name, or there's none at either name.
    WithGame,
    /// It didn't follow the game: something else was already at the new name, or moving it failed.
    NotFollowed,
}

impl GameRecord {
    /// The record of game `name`, copied or adopted for Pocket platform `platform` as `files`,
    /// first put on the Pocket at `added_at`. It has no save record: a game recorded again keeps
    /// its old one (`Manifest::record_keeping_save`).
    pub fn new(name: String, platform: String, files: Vec<FileRecord>, added_at: String) -> Self {
        GameRecord {
            name,
            platform,
            files,
            instance_json: None,
            save: None,
            added_at,
        }
    }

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

    /// Whether it's a Neo Geo game, which has several files and is loaded with an instance JSON.
    pub fn is_neo_geo(&self) -> bool {
        self.platform == card::NEO_GEO_PLATFORM
    }

    /// The file on the card its save is named after: its own, or a Neo Geo game's instance JSON
    /// (Architecture §10.1). `None` when that isn't in `Assets/`, which only a damaged or
    /// hand-edited manifest records, or isn't known, so it has no save the plugin touches.
    pub fn save_named_after(&self) -> Option<AssetPath> {
        match self.is_neo_geo() {
            true => AssetPath::new(self.instance_json.as_deref()?),
            false => AssetPath::new(&self.file()?.path),
        }
    }

    /// Its file whose RomM file holds its Pocket channel: its own, or a Neo Geo game's program,
    /// since clones can share their other files, and RomM knows a channel's file by its contents
    /// (Architecture §10.1). A zipped one's program came from the zip, which then holds the
    /// channel.
    pub fn channel_file(&self) -> Option<&FileRecord> {
        if !self.is_neo_geo() {
            return self.file();
        }
        let mut files = self.files.iter();
        files.find(|file| card::same_path(card::file_name(&file.path), card::NEO_GEO_PROGRAM))
    }

    /// Records that its core loads it with the instance JSON at `path`, now that its save moved as
    /// `save` says. Its save record follows (`follow_save`).
    pub fn record_instance_json(&mut self, path: &AssetPath, save: SaveMoved) {
        self.save = self.save().cloned();
        self.instance_json = Some(path.as_str().into());
        self.follow_save(save);
    }

    /// Its save record, when the record's path is where its save is (`save_path`), the only save
    /// the plugin acts on (Architecture §7.3). A record naming any other file comes from a damaged
    /// or hand-edited manifest, and counts as missing.
    pub fn save(&self) -> Option<&SaveRecord> {
        let save = self.save.as_ref()?;
        let path = self.save_path()?;
        card::same_path(&save.path, &path).then_some(save)
    }

    /// Where its save is on the card: the name of the file it's named after in `Saves/`, with
    /// `.sav`, where the cores of its platform keep it (Architecture §10.1).
    fn save_path(&self) -> Option<String> {
        Some(self.save_named_after()?.save(card::SAVE_EXTENSION))
    }

    /// Records its file as renamed on the Pocket to `to`, after RomM's file's new name
    /// `romm_file_name`, and its save as moved as `save` says. Its save record follows
    /// (`follow_save`).
    pub fn record_rename(&mut self, to: &AssetPath, romm_file_name: &str, save: SaveMoved) {
        // Checked against the old name, so a damaged record isn't carried to the new one.
        let kept = self.save().cloned();
        if let Some(file) = self.file_mut() {
            file.path = to.as_str().into();
            file.romm_file_name = romm_file_name.into();
        }
        self.save = kept;
        self.follow_save(save);
    }

    /// Records a Neo Geo game's files as moved on the Pocket by `moves`. A file that wasn't moved,
    /// since it was gone from the card, is forgotten: whatever has its name in the new folder isn't
    /// the plugin's.
    pub fn record_moves(&mut self, moves: &[FileMove]) {
        self.files.retain_mut(|file| {
            let mut moves = moves.iter();
            let moved = moves.find(|moved| card::same_path(moved.from.as_str(), &file.path));
            if let Some(moved) = moved {
                file.path = moved.to.as_str().into();
            }
            moved.is_some()
        });
    }

    /// Points its save record at where its save is now (`save_path`), after what it's named after
    /// got a new name, or a Neo Geo game another instance JSON, and its save moved as `save` says
    /// (Architecture §7.1). When the save didn't follow, the record is dropped: what's at the new
    /// name isn't the save it describes. Save sync then treats that save as never synced (§10.3),
    /// rather than as this game's save changed or deleted: a file there is asked about when RomM
    /// has a save for the game and uploaded when it has none, and RomM's copy comes down to an
    /// empty name.
    fn follow_save(&mut self, save: SaveMoved) {
        let path = match save {
            SaveMoved::WithGame => self.save_path(),
            SaveMoved::NotFollowed => None,
        };
        match (self.save.as_mut(), path) {
            (Some(record), Some(path)) => record.path = path,
            _ => self.save = None,
        }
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
    /// Records that it's identical to RomM's `file`, or came out of it, as `source` says: RomM can
    /// give the contents another file ID, or have them in another zip, than when it was copied.
    pub fn follow_romm_file(&mut self, file: &RommFile, source: Source) {
        self.romm_file_id = file.id;
        self.romm_file_name = file.name.clone();
        self.romm_file_size = file.size;
        self.romm_file_md5 = file.md5.clone();
        self.source = source;
    }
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

/// A game's save as it was when it was last synced, on the Pocket and in RomM (Architecture §10.2).
/// Each sync compares both sides with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SaveRecord {
    /// Where the save is on the card, from the card's root: in `Saves/`, with the name of its
    /// game's file, or of a Neo Geo game's instance JSON, and `.sav`, such as
    /// `Saves/gba/common/Metroid Fusion (USA).sav`.
    pub path: String,
    /// The card file's MD5 when it was last synced.
    pub base_md5: String,
    /// RomM's ID for the game's Pocket channel, a UUID.
    pub romm_channel_id: String,
    /// The RomM file the Pocket channel is on. When the game's file is another, its save goes to a
    /// new Pocket channel (Architecture §10.1).
    pub romm_file_id: u64,
    /// The snapshot of the Pocket channel that the Pocket holds.
    pub romm_snapshot_id: u64,
    /// The MD5 of that snapshot's save.
    pub romm_content_hash: String,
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

    /// Records game `game_id` as `record`, replacing any record of it: tests set up a manifest
    /// with it.
    #[cfg(test)]
    pub fn record(&mut self, game_id: u64, record: GameRecord) {
        self.games.insert(game_id, record);
    }

    /// Records game `game_id` as `record`, a copy or adoption, keeping the save record the manifest
    /// had for it, and a Neo Geo game's instance JSON. When the game has a new name, its save moved
    /// as `save` says, and the record follows (`GameRecord::follow_save`); at the same name, `save`
    /// is `SaveMoved::WithGame`. Beyond that, the record goes only when the game is removed, or when
    /// Repair drops a record it can't use (Architecture §7.1).
    pub fn record_keeping_save(&mut self, game_id: u64, mut record: GameRecord, save: SaveMoved) {
        if let Some(old) = self.game(game_id) {
            record.save = old.save().cloned();
            record.instance_json = old.instance_json.clone();
        }
        record.follow_save(save);
        self.games.insert(game_id, record);
    }

    /// Forgets game `game_id`, once its files are removed from the Pocket.
    pub fn forget(&mut self, game_id: u64) {
        self.games.remove(&game_id);
    }

    /// Records `save` as game `game_id`'s save record once save sync synced it, or drops the record
    /// when `save` is `None` (Architecture §10.3). Nothing changes when the manifest doesn't record
    /// the game.
    pub fn set_save(&mut self, game_id: u64, save: Option<SaveRecord>) {
        if let Some(record) = self.games.get_mut(&game_id) {
            record.save = save;
        }
    }

    /// Takes `written`'s revision: the manifest as the card holds it, just written with a save
    /// change while a sync goes on (Architecture §7.1), so the write when the sync finishes counts
    /// on from it rather than back.
    pub fn take_revision(&mut self, written: &Manifest) {
        self.revision = written.revision;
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

    /// Device `c1a2`'s manifest, with Metroid Fusion unzipped from RomM's zip and its synced save,
    /// and the Neo Geo Pocket's BIOS file.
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
        let mut game = GameRecord::new(
            "Metroid Fusion (USA)".into(),
            "gba".into(),
            vec![file],
            "2026-11-18T09:05:00Z".into(),
        );
        game.save = Some(metroid_fusion_save());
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

    /// Metroid Fusion's save, synced in its Pocket channel on RomM's file 5678.
    fn metroid_fusion_save() -> SaveRecord {
        SaveRecord {
            path: "Saves/gba/common/Metroid Fusion (USA).sav".into(),
            base_md5: "9a8b7c6d5e4f30219a8b7c6d5e4f3021".into(),
            romm_channel_id: "0193b8e2-7c4a-7d10-9f3e-5a2b8c1d4e6f".into(),
            romm_file_id: 5678,
            romm_snapshot_id: 991,
            romm_content_hash: "9a8b7c6d5e4f30219a8b7c6d5e4f3021".into(),
        }
    }

    /// Metroid Fusion's record in `manifest`.
    fn metroid_fusion_record(manifest: &Manifest) -> &GameRecord {
        manifest.game(1234).unwrap()
    }

    /// Where Metroid Fusion is copied when RomM's file for it is `Metroid Fusion (Europe).zip`.
    const EUROPE_PATH: &str = "Assets/gba/common/Metroid Fusion (Europe).gba";

    /// Metroid Fusion's save record once its save is at `EUROPE_PATH`'s save.
    fn europe_save() -> SaveRecord {
        SaveRecord {
            path: "Saves/gba/common/Metroid Fusion (Europe).sav".into(),
            ..metroid_fusion_save()
        }
    }

    /// A new record of Metroid Fusion, as a copy or adoption makes it, at `path` on the card, from
    /// RomM's file `romm_file_id`.
    fn metroid_fusion_copied(manifest: &Manifest, path: &str, romm_file_id: u64) -> GameRecord {
        let recorded = metroid_fusion_record(manifest);
        let mut file = recorded.file().unwrap().clone();
        file.path = path.into();
        file.romm_file_id = romm_file_id;
        let (name, platform) = (recorded.name.clone(), recorded.platform.clone());
        GameRecord::new(name, platform, vec![file], recorded.added_at.clone())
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
                        "save": {
                            "path": "Saves/gba/common/Metroid Fusion (USA).sav",
                            "base_md5": "9a8b7c6d5e4f30219a8b7c6d5e4f3021",
                            "romm_channel_id": "0193b8e2-7c4a-7d10-9f3e-5a2b8c1d4e6f",
                            "romm_file_id": 5678,
                            "romm_snapshot_id": 991,
                            "romm_content_hash": "9a8b7c6d5e4f30219a8b7c6d5e4f3021"
                        },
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
    fn a_game_without_a_synced_save_has_no_save_in_the_file() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let mut manifest = metroid_fusion();
        manifest.game_mut(1234).unwrap().save = None;
        save(&card, &mut manifest).unwrap();
        let game = &test_json::read(&test_json::file(&root, FILE))["games"]["1234"];
        assert_eq!(game.get("save"), None);
        assert_eq!(load(&card), Ok(Some(Recovered::File(manifest))));
    }

    #[test]
    fn save_sync_records_or_drops_a_games_save_record() {
        let mut manifest = metroid_fusion();
        let mut synced = metroid_fusion_save();
        synced.romm_snapshot_id = 1004;
        manifest.set_save(1234, Some(synced.clone()));
        assert_eq!(metroid_fusion_record(&manifest).save(), Some(&synced));
        manifest.set_save(1234, None);
        assert_eq!(metroid_fusion_record(&manifest).save(), None);
        // A game the manifest doesn't record gets no record.
        manifest.set_save(99, Some(synced));
        assert_eq!(manifest.game(99), None);
    }

    #[test]
    fn a_manifest_takes_the_revision_of_the_one_written_while_a_sync_goes_on() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let mut on_card = metroid_fusion();
        let mut planned = on_card.clone();
        save(&card, &mut on_card).unwrap();
        save(&card, &mut on_card).unwrap();
        planned.take_revision(&on_card);
        save(&card, &mut planned).unwrap();
        assert_eq!(planned.revision, 3);
    }

    #[test]
    fn a_renamed_games_save_record_follows_it_to_its_new_save() {
        let mut manifest = metroid_fusion();
        let to = AssetPath::new(EUROPE_PATH).unwrap();
        let record = manifest.game_mut(1234).unwrap();
        record.record_rename(&to, "Metroid Fusion (Europe).zip", SaveMoved::WithGame);
        let file = record.file().unwrap();
        assert_eq!(file.path, EUROPE_PATH);
        assert_eq!(file.romm_file_name, "Metroid Fusion (Europe).zip");
        assert_eq!(record.save(), Some(&europe_save()));
    }

    #[test]
    fn a_renamed_games_save_record_is_dropped_when_its_save_couldnt_follow() {
        let to = AssetPath::new(EUROPE_PATH).unwrap();
        let mut manifest = metroid_fusion();
        let record = manifest.game_mut(1234).unwrap();
        record.record_rename(&to, "Metroid Fusion (Europe).zip", SaveMoved::NotFollowed);
        assert_eq!(record.file().unwrap().path, EUROPE_PATH);
        assert_eq!(record.save, None);
    }

    #[test]
    fn a_game_recorded_again_keeps_its_save_record_at_its_files_save() {
        let mut manifest = metroid_fusion();
        // At its own name: an Update, a Re-add, or Repair.
        let copy = metroid_fusion_copied(
            &manifest,
            "Assets/gba/common/Metroid Fusion (USA).gba",
            5678,
        );
        manifest.record_keeping_save(1234, copy, SaveMoved::WithGame);
        let save = metroid_fusion_record(&manifest).save();
        assert_eq!(save, Some(&metroid_fusion_save()));
        // From another of RomM's files, under another name. The record still names the file its
        // Pocket channel is on.
        let copy = metroid_fusion_copied(&manifest, EUROPE_PATH, 5679);
        manifest.record_keeping_save(1234, copy, SaveMoved::WithGame);
        assert_eq!(
            metroid_fusion_record(&manifest).save(),
            Some(&europe_save())
        );
        // A game recorded for the first time has no save record to keep.
        let new_game = metroid_fusion_copied(&manifest, EUROPE_PATH, 5679);
        manifest.record_keeping_save(1235, new_game, SaveMoved::WithGame);
        assert_eq!(manifest.game(1235).unwrap().save, None);
    }

    #[test]
    fn a_game_recorded_again_drops_its_save_record_when_its_save_couldnt_follow() {
        let mut manifest = metroid_fusion();
        let copy = metroid_fusion_copied(&manifest, EUROPE_PATH, 5679);
        manifest.record_keeping_save(1234, copy, SaveMoved::NotFollowed);
        assert_eq!(metroid_fusion_record(&manifest).save, None);
        // Only a damaged or hand-edited manifest records a game outside `Assets/`, which has no
        // save to follow.
        let mut manifest = metroid_fusion();
        let copy = metroid_fusion_copied(&manifest, "romm-sync/Metroid Fusion (USA).gba", 5678);
        manifest.record_keeping_save(1234, copy, SaveMoved::WithGame);
        assert_eq!(metroid_fusion_record(&manifest).save, None);
    }

    #[test]
    fn a_games_save_is_its_files_name_in_saves() {
        let mut manifest = metroid_fusion();
        let save_path = |manifest: &Manifest| metroid_fusion_record(manifest).save_path();
        let path = "Saves/gba/common/Metroid Fusion (USA).sav";
        assert_eq!(save_path(&manifest), Some(path.into()));
        manifest.game_mut(1234).unwrap().files[0].path = "romm-sync/Metroid Fusion.gba".into();
        assert_eq!(save_path(&manifest), None);
    }

    #[test]
    fn a_save_record_naming_another_file_than_its_games_save_counts_as_missing() {
        let mut manifest = metroid_fusion();
        let with_path = |manifest: &mut Manifest, path: &str| {
            let record = manifest.game_mut(1234).unwrap();
            record.save.as_mut().unwrap().path = path.into();
            record.save().is_some()
        };
        assert!(with_path(
            &mut manifest,
            "saves/GBA/common/metroid fusion (usa).SAV"
        ));
        for damaged in [
            "Saves/gba/common/Metroid Fusion (Europe).sav",
            "romm-sync/device.json",
            "Saves/gba/common/Metroid Fusion (USA).rtc",
        ] {
            assert!(!with_path(&mut manifest, damaged), "{damaged}");
        }
        // Nor is it carried to the game's new name.
        let copy = metroid_fusion_copied(&manifest, EUROPE_PATH, 5678);
        manifest.record_keeping_save(1234, copy, SaveMoved::WithGame);
        assert_eq!(metroid_fusion_record(&manifest).save, None);
        let mut manifest = metroid_fusion();
        with_path(&mut manifest, "romm-sync/device.json");
        let to = AssetPath::new(EUROPE_PATH).unwrap();
        let record = manifest.game_mut(1234).unwrap();
        record.record_rename(&to, "Metroid Fusion (Europe).zip", SaveMoved::WithGame);
        assert_eq!(record.save, None);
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
