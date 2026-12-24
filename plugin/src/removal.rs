//! Removing the games and BIOS files the plugin put on the Pocket: every one, as Unpair does
//! (Architecture §5.5), or the games taken out of the collection, as Sync now does (§5.3). Only
//! managed files go: those the manifest records, at the paths it records, in `Assets/` (§7.3, §13
//! rule 1).

use crate::card::{self, Card, Deletion, FileError};
use crate::manifest::{GameRecord, Manifest};

/// How many of the games and BIOS files a manifest records have a file on the Pocket.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OnPocket {
    pub games: usize,
    pub bios_files: usize,
}

/// What removing a manifest's files did.
#[derive(Debug, Default, PartialEq)]
pub struct Removed {
    /// Games removed: for Unpair, those with a file deleted; for Sync now, those whose files are
    /// all gone from the Pocket, and whose records went too.
    pub games: usize,
    pub bios_files: usize,
    /// Files left on the Pocket since they couldn't be deleted: their paths, and why.
    pub failed: Vec<(String, FileError)>,
    /// Paths the manifest records outside `Assets/`, left alone since the plugin never puts a file
    /// there (`card::in_assets`).
    pub not_in_assets: Vec<String>,
}

/// How many of the games and BIOS files `manifest` records are on the Pocket: a game counts when
/// any of its files is there. Counted without reading the files, so it's quick enough to ask with.
/// A path outside `Assets/` isn't counted, since it's never removed.
pub fn on_pocket(card: &Card, manifest: &Manifest) -> OnPocket {
    let there = |path: &str| card::in_assets(path) && card.has(path);
    let games = manifest
        .games()
        .filter(|game| game.files.iter().any(|file| there(&file.path)))
        .count();
    let bios_files = manifest
        .bios_files()
        .filter(|(path, _)| there(path))
        .count();
    OnPocket { games, bios_files }
}

/// Removes game `game_id` from the Pocket, deleting each of its files by the path `manifest`
/// records, and forgets it once they're all gone. A game with a file that can't be deleted, or is
/// outside `Assets/`, keeps its record, so the next sync tries again. Its save, which the Pocket's
/// core wrote, stays on the card (Architecture §5.3).
pub fn remove_game(card: &Card, manifest: &mut Manifest, game_id: u64) -> Removed {
    let mut removed = Removed::default();
    let Some(game) = manifest.game(game_id) else {
        return removed;
    };
    let mut all_gone = true;
    for file in &game.files {
        all_gone &= removed.delete(card, &file.path).is_some();
    }
    delete_empty_folders(card, game);
    if all_gone {
        manifest.forget(game_id);
        removed.games = 1;
    }
    removed
}

/// Removes every game and BIOS file `manifest` records, by the path it records. A file that can't
/// be deleted doesn't stop the rest.
pub fn remove_all(card: &Card, manifest: &Manifest) -> Removed {
    let mut removed = Removed::default();
    for game in manifest.games() {
        let mut a_file_deleted = false;
        for file in &game.files {
            a_file_deleted |= removed.delete(card, &file.path) == Some(Deletion::Deleted);
        }
        delete_empty_folders(card, game);
        removed.games += usize::from(a_file_deleted);
    }
    for (path, _) in manifest.bios_files() {
        if removed.delete(card, path) == Some(Deletion::Deleted) {
            removed.bios_files += 1;
        }
    }
    removed
}

/// Deletes the folder of `game`, when it's a Neo Geo game's own and its files' going left it empty.
fn delete_empty_folders(card: &Card, game: &GameRecord) {
    for file in &game.files {
        card.delete_empty_set_folder(&file.path);
    }
}

impl Removed {
    /// Deletes the managed file at `path`, noting it when it can't be deleted or is outside
    /// `Assets/`. `Deletion::Deleted` or `Deletion::Gone` once nothing is left at `path`; `None`
    /// when the file stays.
    fn delete(&mut self, card: &Card, path: &str) -> Option<Deletion> {
        match card.delete_managed(path) {
            Ok(Deletion::NotInAssets) => {
                self.not_in_assets.push(path.into());
                None
            }
            Ok(deletion) => Some(deletion),
            Err(error) => {
                self.failed.push((path.into(), error));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{self, IoProblem};
    use crate::hash::md5;
    use crate::manifest::{BiosRecord, FileRecord, Source};
    use std::fs;
    use tempfile::TempDir;

    const TETRIS: &str = "Assets/gb/common/Tetris (World).gb";
    const DMG_BIOS: &str = "Assets/gb/common/dmg_bios.bin";

    /// Writes `bytes` to `path` on the card at `root`, and returns the manifest's record of it.
    fn put(root: &TempDir, path: &str, bytes: &[u8]) -> FileRecord {
        let size = bytes.len() as u64;
        Card::new(root.path())
            .write_game(path, bytes, size)
            .unwrap();
        FileRecord {
            path: path.into(),
            size: bytes.len() as u64,
            md5: md5(bytes),
            romm_file_id: 31,
            romm_file_name: "Tetris (World).gb".into(),
            romm_file_size: bytes.len() as u64,
            romm_file_md5: None,
            source: Source::File,
        }
    }

    /// A manifest recording game 12 as `files`, and the BIOS file `bios`.
    fn manifest_of(files: Vec<FileRecord>, bios: FileRecord) -> Manifest {
        let mut manifest = Manifest::new("c1a2");
        let game = GameRecord::new(
            "Tetris".into(),
            "gb".into(),
            files,
            "2026-11-18T09:05:00Z".into(),
        );
        manifest.record(12, game);
        let record = BiosRecord {
            size: bios.size,
            md5: bios.md5,
            romm_firmware_id: 231,
            romm_file_name: "gb_bios.bin".into(),
            romm_file_md5: None,
        };
        manifest.record_bios_file(&bios.path, record);
        manifest
    }

    #[test]
    fn the_games_and_bios_files_with_a_file_on_the_pocket_are_counted() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let manifest = manifest_of(
            vec![put(&root, TETRIS, b"a game")],
            put(&root, DMG_BIOS, b"x"),
        );
        let both = OnPocket {
            games: 1,
            bios_files: 1,
        };
        assert_eq!(on_pocket(&card, &manifest), both);
        fs::remove_file(root.path().join(DMG_BIOS)).unwrap();
        fs::remove_file(root.path().join(TETRIS)).unwrap();
        assert_eq!(on_pocket(&card, &manifest), OnPocket::default());
    }

    #[test]
    fn every_file_the_manifest_records_is_removed_even_one_that_changed() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let tetris = put(&root, TETRIS, b"a game");
        let manifest = manifest_of(vec![tetris], put(&root, DMG_BIOS, b"x"));
        // The user patched the BIOS file since: it's still the one the manifest records.
        fs::write(root.path().join(DMG_BIOS), b"y").unwrap();
        let both = Removed {
            games: 1,
            bios_files: 1,
            ..Removed::default()
        };
        assert_eq!(remove_all(&card, &manifest), both);
        assert!(!card.has(TETRIS));
        assert!(!card.has(DMG_BIOS));
        // Files already gone are nothing to report.
        assert_eq!(remove_all(&card, &manifest), Removed::default());
    }

    #[test]
    fn a_path_outside_assets_is_never_counted_or_removed() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let device = "romm-sync/device.json";
        let mut outside = put(&root, TETRIS, b"a game");
        fs::create_dir_all(root.path().join("romm-sync")).unwrap();
        fs::write(root.path().join(device), b"the Pocket's ID").unwrap();
        outside.path = device.into();
        let bios = put(&root, DMG_BIOS, b"x");
        let mut manifest = manifest_of(vec![outside], bios);
        let only_the_bios_file = OnPocket {
            games: 0,
            bios_files: 1,
        };
        assert_eq!(on_pocket(&card, &manifest), only_the_bios_file);
        let removed = remove_all(&card, &manifest);
        assert_eq!(removed.not_in_assets, [device]);
        assert!(root.path().join(device).is_file());
        // Sync now keeps the record too.
        let removed = remove_game(&card, &mut manifest, 12);
        assert_eq!(removed.not_in_assets, [device]);
        assert!(manifest.game(12).is_some());
    }

    #[test]
    fn games_taken_out_of_the_collection_are_removed_and_forgotten() {
        let root = card::test_card();
        let card = Card::new(root.path());
        let tetris = put(&root, TETRIS, b"a game");
        let mut manifest = manifest_of(vec![tetris], put(&root, DMG_BIOS, b"x"));
        let gone = FileRecord {
            path: "Assets/gb/common/Pong.gb".into(),
            ..put(&root, "Assets/gb/common/Qix.gb", b"another game")
        };
        manifest.record(
            40,
            GameRecord::new(
                "Pong".into(),
                "gb".into(),
                vec![gone],
                "2026-11-18T09:05:00Z".into(),
            ),
        );
        assert_eq!(remove_game(&card, &mut manifest, 12).games, 1);
        // Pong's file was already gone from the Pocket: it's removed all the same.
        assert_eq!(remove_game(&card, &mut manifest, 40).games, 1);
        assert_eq!(remove_game(&card, &mut manifest, 99), Removed::default());
        assert!(!card.has(TETRIS));
        assert!(manifest.game(12).is_none() && manifest.game(40).is_none());
        // BIOS files are never removed by a sync, and nor is anything the manifest doesn't record.
        assert!(card.has(DMG_BIOS) && card.has("Assets/gb/common/Qix.gb"));
        assert!(manifest.bios_file(DMG_BIOS).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_game_whose_file_cant_be_removed_keeps_its_record() {
        use std::os::unix::fs::PermissionsExt;
        let root = card::test_card();
        let card = Card::new(root.path());
        let tetris = put(&root, TETRIS, b"a game");
        let mut manifest = manifest_of(vec![tetris], put(&root, DMG_BIOS, b"x"));
        let folder = root.path().join("Assets/gb/common");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let removed = remove_game(&card, &mut manifest, 12);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        let not_allowed = card::FileError::Io(IoProblem::NotAllowed);
        assert_eq!(removed.failed, [(TETRIS.to_string(), not_allowed)]);
        assert_eq!(removed.games, 0);
        assert!(manifest.game(12).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cant_be_deleted_is_reported_and_the_rest_are_removed() {
        use std::os::unix::fs::PermissionsExt;
        let root = card::test_card();
        let card = Card::new(root.path());
        let tetris = put(&root, TETRIS, b"a game");
        let bios = put(&root, "Assets/gba/common/gba_bios.bin", b"x");
        let manifest = manifest_of(vec![tetris], bios);
        let folder = root.path().join("Assets/gb/common");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let removed = remove_all(&card, &manifest);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        let not_allowed = card::FileError::Io(IoProblem::NotAllowed);
        assert_eq!(removed.failed, [(TETRIS.to_string(), not_allowed)]);
        assert_eq!((removed.games, removed.bios_files), (0, 1));
        assert!(card.has(TETRIS));
    }
}
