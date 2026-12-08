//! Removing the games and BIOS files the plugin put on the Pocket, as Unpair does (Architecture
//! §5.5). Only managed files go: those the manifest records, at the paths it records (§7.3, §13
//! rule 1).

use crate::card::{Card, Deletion, FileError};
use crate::manifest::Manifest;

/// How many of the games and BIOS files a manifest records have a file on the Pocket.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OnPocket {
    pub games: usize,
    pub bios_files: usize,
}

/// What removing a manifest's files did.
#[derive(Debug, Default, PartialEq)]
pub struct Removed {
    /// Games with a file removed.
    pub games: usize,
    pub bios_files: usize,
    /// Files left on the Pocket since they couldn't be checked or deleted: their paths, and why.
    pub failed: Vec<(String, FileError)>,
}

/// How many of the games and BIOS files `manifest` records are on the Pocket: a game counts when
/// any of its files is there. Counted without reading the files, so it's quick enough to ask with.
pub fn on_pocket(card: &Card, manifest: &Manifest) -> OnPocket {
    let games = manifest
        .games()
        .filter(|game| game.files.iter().any(|file| card.has(&file.path)))
        .count();
    let bios_files = manifest
        .bios_files()
        .filter(|(path, _)| card.has(path))
        .count();
    OnPocket { games, bios_files }
}

/// Removes every game and BIOS file `manifest` records, by the path it records. A file that can't
/// be deleted doesn't stop the rest.
pub fn remove_all(card: &Card, manifest: &Manifest) -> Removed {
    let mut removed = Removed::default();
    for game in manifest.games() {
        let mut a_file_deleted = false;
        for file in &game.files {
            a_file_deleted |= removed.delete(card, &file.path);
        }
        removed.games += usize::from(a_file_deleted);
    }
    for (path, _) in manifest.bios_files() {
        if removed.delete(card, path) {
            removed.bios_files += 1;
        }
    }
    removed
}

impl Removed {
    /// Deletes the managed file at `path`, noting it when it can't be deleted. Whether it was
    /// deleted.
    fn delete(&mut self, card: &Card, path: &str) -> bool {
        match card.delete_managed(path) {
            Ok(Deletion::Deleted) => true,
            Ok(Deletion::Gone) => false,
            Err(error) => {
                self.failed.push((path.into(), error));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{self, IoProblem};
    use crate::hash::md5;
    use crate::manifest::{BiosRecord, FileRecord, GameRecord, Source};
    use std::fs;
    use tempfile::TempDir;

    const TETRIS: &str = "Assets/gb/common/Tetris (World).gb";
    const DMG_BIOS: &str = "Assets/gb/common/dmg_bios.bin";

    /// Writes `bytes` to `path` on the card at `root`, and returns the manifest's record of it.
    fn put(root: &TempDir, path: &str, bytes: &[u8]) -> FileRecord {
        Card::new(root.path()).write_game(path, bytes).unwrap();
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
        let game = GameRecord {
            name: "Tetris".into(),
            platform: "gb".into(),
            files,
            added_at: "2026-11-18T09:05:00Z".into(),
        };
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
            failed: Vec::new(),
        };
        assert_eq!(remove_all(&card, &manifest), both);
        assert!(!card.has(TETRIS));
        assert!(!card.has(DMG_BIOS));
        // Files already gone are nothing to report.
        assert_eq!(remove_all(&card, &manifest), Removed::default());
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
