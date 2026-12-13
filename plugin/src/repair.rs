//! What Repair corrects in the manifest before it plans, as Sync now does, with the card's files read
//! back (Architecture §5.5): records whose path can't be one of the plugin's files are dropped, and
//! of several games recorded at one path, one is kept.

use crate::card;
use crate::hash::Fingerprint;
use crate::manifest::Manifest;
use crate::plan::OnCard;

/// A record Repair dropped from the manifest. The file it recorded stays on the Pocket, no longer
/// managed.
#[derive(Debug, PartialEq)]
pub enum Dropped {
    /// Game `game`'s, recorded at `path`, which isn't in `Assets/` or climbs out of it, so it can't
    /// be a file the plugin put on the Pocket (`card::in_assets`).
    NotInAssets { game: String, path: String },
    /// A BIOS file's, recorded at this path, which can't be a file the plugin put on the Pocket.
    BiosNotInAssets(String),
    /// Game `game`'s, recorded at `path` as game `kept`'s is, whose record was kept.
    SamePath {
        game: String,
        path: String,
        kept: String,
    },
}

/// Drops the records in `manifest` whose path can't be one of the plugin's files, which only a
/// damaged or hand-edited manifest has. Sync now leaves them, and Repair plans their games afresh.
pub fn drop_bad_records(manifest: &mut Manifest) -> Vec<Dropped> {
    let mut dropped = Vec::new();
    let bad_games: Vec<(u64, Dropped)> = manifest
        .games_by_id()
        .filter_map(|(id, record)| {
            let file = record
                .files
                .iter()
                .find(|file| !card::in_assets(&file.path))?;
            let game = record.name.clone();
            let path = file.path.clone();
            Some((id, Dropped::NotInAssets { game, path }))
        })
        .collect();
    for (id, bad_game) in bad_games {
        manifest.forget(id);
        dropped.push(bad_game);
    }
    let bad_bios_files: Vec<String> = manifest
        .bios_files()
        .map(|(path, _)| path)
        .filter(|path| !card::in_assets(path))
        .map(String::from)
        .collect();
    for path in bad_bios_files {
        manifest.forget_bios_file(&path);
        dropped.push(Dropped::BiosNotInAssets(path));
    }
    dropped
}

/// Of the games `manifest` records at one path, as only a manifest from before the plugin stopped
/// writing over files can, keeps the one whose record matches the file there, read back from
/// `card`, or else the first by RomM game ID, and drops the others. The game kept is then checked as
/// any other, so a file that matches neither is copied again.
pub fn keep_one_per_path(manifest: &mut Manifest, card: &impl OnCard) -> Vec<Dropped> {
    let mut dropped = Vec::new();
    let paths: Vec<String> = manifest
        .games()
        .flat_map(|record| record.files.iter().map(|file| file.path.clone()))
        .collect();
    for path in paths {
        // Each game recorded at `path`, with the file it recorded there.
        let sharing: Vec<(u64, Fingerprint)> = manifest
            .games_at(&path)
            .filter_map(|(id, record)| {
                let file = record
                    .files
                    .iter()
                    .find(|file| card::same_path(&file.path, &path))?;
                Some((id, file.fingerprint()))
            })
            .collect();
        if sharing.len() < 2 {
            continue;
        }
        let matches =
            |(_, written): &&(u64, Fingerprint)| card.holds(&path, written).unwrap_or(false);
        let kept = sharing.iter().find(matches).unwrap_or(&sharing[0]).0;
        let name = |manifest: &Manifest, id| manifest.game(id).map(|game| game.name.clone());
        let kept_name = name(manifest, kept).unwrap_or_default();
        for (id, ..) in sharing.iter().filter(|(id, ..)| *id != kept) {
            let game = name(manifest, *id).unwrap_or_default();
            manifest.forget(*id);
            dropped.push(Dropped::SamePath {
                game,
                path: path.clone(),
                kept: kept_name.clone(),
            });
        }
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::md5;
    use crate::manifest::{BiosRecord, FileRecord, GameRecord, Source};
    use crate::plan::FakeCard;

    const TETRIS: &str = "Assets/gb/common/Tetris (World).gb";

    /// Records game `id`, named `name`, at `path` in `manifest`, as the file holding `bytes`.
    fn record(manifest: &mut Manifest, id: u64, name: &str, path: &str, bytes: &[u8]) {
        let file = FileRecord {
            path: path.into(),
            size: bytes.len() as u64,
            md5: md5(bytes),
            romm_file_id: id + 100,
            romm_file_name: format!("{name}.gb"),
            romm_file_size: bytes.len() as u64,
            romm_file_md5: None,
            source: Source::File,
        };
        let game = GameRecord {
            name: name.into(),
            platform: "gb".into(),
            files: vec![file],
            added_at: "2026-12-05T09:00:00Z".into(),
        };
        manifest.record(id, game);
    }

    #[test]
    fn records_outside_assets_are_dropped_and_the_rest_kept() {
        let mut manifest = Manifest::new("c1a2");
        record(&mut manifest, 12, "Tetris", TETRIS, b"Tetris");
        record(&mut manifest, 13, "Device", "romm-sync/device.json", b"x");
        record(&mut manifest, 14, "Climber", "Assets/../server.json", b"x");
        let bios = BiosRecord {
            size: 1,
            md5: md5(b"x"),
            romm_firmware_id: 6,
            romm_file_name: "bios.bin".into(),
            romm_file_md5: None,
        };
        manifest.record_bios_file("/etc/bios.bin", bios.clone());
        manifest.record_bios_file("Assets/gb/common/dmg_bios.bin", bios);
        let dropped = drop_bad_records(&mut manifest);
        assert_eq!(
            dropped,
            [
                Dropped::NotInAssets {
                    game: "Device".into(),
                    path: "romm-sync/device.json".into()
                },
                Dropped::NotInAssets {
                    game: "Climber".into(),
                    path: "Assets/../server.json".into()
                },
                Dropped::BiosNotInAssets("/etc/bios.bin".into()),
            ]
        );
        assert!(manifest.game(12).is_some());
        assert_eq!(manifest.games().count(), 1);
        assert_eq!(manifest.bios_files().count(), 1);
    }

    #[test]
    fn of_two_games_at_one_path_the_one_matching_the_file_there_is_kept() {
        let mut manifest = Manifest::new("c1a2");
        record(&mut manifest, 12, "Tetris", TETRIS, b"Tetris");
        record(&mut manifest, 40, "Tetris DX", TETRIS, b"Tetris DX");
        let dropped = keep_one_per_path(&mut manifest, &FakeCard::with(&[(TETRIS, b"Tetris DX")]));
        assert_eq!(
            dropped,
            [Dropped::SamePath {
                game: "Tetris".into(),
                path: TETRIS.into(),
                kept: "Tetris DX".into()
            }]
        );
        assert!(manifest.game(12).is_none() && manifest.game(40).is_some());
    }

    #[test]
    fn of_two_games_at_one_path_neither_matching_the_first_is_kept() {
        let mut manifest = Manifest::new("c1a2");
        record(&mut manifest, 12, "Tetris", TETRIS, b"Tetris");
        record(
            &mut manifest,
            40,
            "Tetris DX",
            "Assets/gb/common/TETRIS (WORLD).GB",
            b"DX",
        );
        keep_one_per_path(
            &mut manifest,
            &FakeCard::with(&[(TETRIS, b"something else")]),
        );
        assert!(manifest.game(12).is_some() && manifest.game(40).is_none());
        // One game alone at its path is never dropped.
        let mut alone = Manifest::new("c1a2");
        record(&mut alone, 12, "Tetris", TETRIS, b"Tetris");
        assert_eq!(
            keep_one_per_path(&mut alone, &FakeCard::with(&[(TETRIS, b"other")])),
            []
        );
    }
}
