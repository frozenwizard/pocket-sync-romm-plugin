//! Save backups on the computer, in `host/backups/saves/`: a copy of every Pocket save the plugin
//! replaces or deletes on the card, or that loses a save conflict, so no save is ever lost
//! (Architecture §7.2, §13 rule 6). Nothing in it is needed to sync.

use std::fs;
use std::path::{Path, PathBuf};

use crate::card::{AssetPath, IoProblem, PocketId, SAVE_EXTENSION};

/// How many backups are kept of each game's save: the newest.
const KEPT: usize = 10;

/// What's added to a backup's name while it's being written, so a cut-off write never leaves half
/// a save under a backup's name.
const PART: &str = "part";

/// `host/backups/saves/`, where the Pocket saves the plugin replaced, deleted or kept from a save
/// conflict are backed up.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "save sync (M4 step 5) backs up the saves it replaces"
    )
)]
pub struct Backups {
    folder: PathBuf,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "save sync (M4 step 5) backs up the saves it replaces"
    )
)]
impl Backups {
    /// The backups in `folder`, the plugin's `host/backups/` on the computer.
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Backups {
            folder: folder.into().join("saves"),
        }
    }

    /// Backs up `save`, the Pocket save of the game at `game` on Pocket `pocket`, as it was at
    /// `time`, the time now as `clock::now` writes it. It goes in
    /// `<pocket>/<platform>/<save name>/<time>.sav`, named after the save on the card, whose name
    /// any computer can hold. Only the newest backups of a game's save are kept. Returns where the
    /// backup is. The error says why it can't be written, and the save on the card mustn't then be
    /// replaced or deleted.
    pub fn back_up(
        &self,
        pocket: PocketId,
        game: &AssetPath,
        save: &[u8],
        time: &str,
    ) -> Result<PathBuf, IoProblem> {
        let folder = self.folder_of(pocket, game);
        fs::create_dir_all(&folder)?;
        remove_parts(&folder);
        // Windows can't hold `:` in a name, so `2026-12-05T09:30:15Z` becomes `20261205T093015Z`,
        // which still sorts by time.
        let stem = time.replace(['-', ':'], "");
        let path = free_path(&folder, &stem);
        let part = path.with_extension(format!("{SAVE_EXTENSION}.{PART}"));
        fs::write(&part, save)?;
        // `free_path` found nothing there, and nothing else writes in the folder meanwhile.
        fs::rename(&part, &path)?;
        prune(&folder);
        Ok(path)
    }

    /// The folder of the backups of the save of the game at `game` on Pocket `pocket`:
    /// `<pocket>/<platform>/<save name>`, with the platform and name taken from the game's path,
    /// which can't climb out of `Assets/`. A manifest edited by hand can't then put a backup
    /// anywhere else, as its game names could.
    fn folder_of(&self, pocket: PocketId, game: &AssetPath) -> PathBuf {
        let save = game.save(SAVE_EXTENSION);
        let parts: Vec<&str> = save.split('/').collect();
        // `Saves/<platform>/…/<name>.sav`.
        let platform = if parts.len() > 2 { parts[1] } else { "" };
        let name = parts.last().copied().unwrap_or_default();
        let stem = name
            .strip_suffix(&format!(".{SAVE_EXTENSION}"))
            .unwrap_or(name);
        self.folder
            .join(pocket.to_string())
            .join(platform)
            .join(stem)
    }
}

/// A path in `folder` for a backup made at `stem`, a time, where nothing is: `<stem>.sav`, or
/// `<stem>-2.sav` and on when a backup was made in the same second. A backup is never replaced.
fn free_path(folder: &Path, stem: &str) -> PathBuf {
    let mut path = folder.join(format!("{stem}.{SAVE_EXTENSION}"));
    let mut number = 1;
    while path.symlink_metadata().is_ok() {
        number += 1;
        path = folder.join(format!("{stem}-{number}.{SAVE_EXTENSION}"));
    }
    path
}

/// Deletes the backups in `folder` beyond the newest `KEPT`, by name, which starts with the time
/// each was made. Best effort: one that can't be deleted stays until the next backup tries again.
fn prune(folder: &Path) {
    let mut backups = backups_in(folder);
    if backups.len() <= KEPT {
        return;
    }
    backups.sort_by_cached_key(|backup| backup_order(backup));
    let old = backups.len() - KEPT;
    for backup in &backups[..old] {
        let _ = fs::remove_file(backup);
    }
}

/// The backups in `folder`: its `.sav` files.
fn backups_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == SAVE_EXTENSION)
                && path
                    .symlink_metadata()
                    .is_ok_and(|metadata| metadata.is_file())
        })
        .collect()
}

/// Where a backup comes in time: the time in its name, then its number within that second, so
/// `…Z-10.sav` comes after `…Z-9.sav`.
fn backup_order(path: &Path) -> (String, u32) {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some((time, number)) = stem.rsplit_once('-')
        && let Ok(number) = number.parse()
    {
        return (time.into(), number);
    }
    (stem, 1)
}

/// Deletes the `.part` files a cut-off backup left in `folder`. Best effort.
fn remove_parts(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_part = path.extension().is_some_and(|extension| extension == PART);
        if is_part && path.is_file() {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POCKET: &str = "6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71";

    fn pocket() -> PocketId {
        PocketId::parse(POCKET).unwrap()
    }

    fn metroid_fusion() -> AssetPath {
        AssetPath::new("Assets/gba/common/Metroid Fusion (USA).gba").unwrap()
    }

    /// Where Metroid Fusion's backups go in `host`.
    fn folder(host: &Path) -> PathBuf {
        host.join(format!("backups/saves/{POCKET}/gba/Metroid Fusion (USA)"))
    }

    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_save_is_backed_up_under_its_pocket_platform_and_name_at_the_time() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        let time = "2026-12-05T09:30:15Z";
        let path = backups.back_up(pocket(), &metroid_fusion(), b"the save", time);
        let expected = folder(host.path()).join("20261205T093015Z.sav");
        assert_eq!(path, Ok(expected.clone()));
        assert_eq!(fs::read(expected).unwrap(), b"the save");
    }

    #[test]
    fn a_backup_is_never_replaced_by_another_made_in_the_same_second() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        let time = "2026-12-05T09:30:15Z";
        backups
            .back_up(pocket(), &metroid_fusion(), b"first", time)
            .unwrap();
        let second = backups
            .back_up(pocket(), &metroid_fusion(), b"second", time)
            .unwrap();
        assert_eq!(second, folder(host.path()).join("20261205T093015Z-2.sav"));
        let first = fs::read(folder(host.path()).join("20261205T093015Z.sav")).unwrap();
        assert_eq!(first, b"first");
    }

    #[test]
    fn only_the_newest_backups_of_a_games_save_are_kept() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        for second in 10..20 {
            let time = format!("2026-12-05T09:30:{second}Z");
            backups
                .back_up(pocket(), &metroid_fusion(), b"x", &time)
                .unwrap();
        }
        // Eleven made in the last second, numbered up to 11, which comes after 9.
        for _ in 0..11 {
            let time = "2026-12-05T09:30:20Z";
            backups
                .back_up(pocket(), &metroid_fusion(), b"x", time)
                .unwrap();
        }
        let names = names_in(&folder(host.path()));
        assert_eq!(names.len(), KEPT);
        assert!(!names.contains(&"20261205T093020Z.sav".to_string()));
        assert!(names.contains(&"20261205T093020Z-2.sav".to_string()));
        assert!(names.contains(&"20261205T093020Z-11.sav".to_string()));
    }

    #[test]
    fn each_games_backups_are_kept_apart() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        let tetris = AssetPath::new("Assets/gb/common/Tetris (World).gb").unwrap();
        let time = "2026-12-05T09:30:15Z";
        backups
            .back_up(pocket(), &metroid_fusion(), b"metroid", time)
            .unwrap();
        let path = backups.back_up(pocket(), &tetris, b"tetris", time).unwrap();
        let tetris_folder = format!("backups/saves/{POCKET}/gb/Tetris (World)");
        assert_eq!(
            path,
            host.path().join(tetris_folder).join("20261205T093015Z.sav")
        );
    }

    #[test]
    fn what_a_cut_off_backup_left_is_deleted_by_the_next() {
        let host = tempfile::tempdir().unwrap();
        let folder = folder(host.path());
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("20261205T093000Z.sav.part"), "half a save").unwrap();
        let backups = Backups::new(host.path().join("backups"));
        let time = "2026-12-05T09:30:15Z";
        backups
            .back_up(pocket(), &metroid_fusion(), b"the save", time)
            .unwrap();
        assert_eq!(names_in(&folder), ["20261205T093015Z.sav"]);
    }

    #[test]
    fn a_backup_that_cant_be_written_says_why() {
        let host = tempfile::tempdir().unwrap();
        // A file where the backups' folder should be.
        fs::write(host.path().join("backups"), "not a folder").unwrap();
        let backups = Backups::new(host.path().join("backups"));
        let time = "2026-12-05T09:30:15Z";
        let backup = backups.back_up(pocket(), &metroid_fusion(), b"the save", time);
        assert!(backup.is_err());
    }
}
