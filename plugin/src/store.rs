//! Save backups on the computer, in `host/backups/saves/`: a copy of every Pocket save the plugin
//! replaces or deletes on the card, or that loses a save conflict, so no save is ever lost
//! (Architecture §7.2, §13 rule 6). Nothing in it is needed to sync.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::card::{AssetPath, IoProblem, PocketId, SAVE_EXTENSION};

/// How many backups are kept of each game's save: the newest. Only copies aren't counted.
const KEPT: usize = 10;

/// What's added to a backup's name while it's being written, so a cut-off write never leaves half
/// a save under a backup's name.
const PART: &str = "part";

/// What ends the name of a backup that's a save's only copy, which is never pruned.
const ONLY_COPY: &str = "only";

/// Names Windows keeps for devices, which no file or folder there can have, whatever its
/// extension or capitals.
const WINDOWS_DEVICES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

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

/// What a backup is to its save.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "save sync (M4 steps 5 and 6) backs up the saves it replaces"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Backup {
    /// One of its copies: the save is kept in RomM too. Only the newest of these are kept.
    Copy,
    /// Its only copy, as when a save conflict's Pocket channel was deleted in RomM, so there's no
    /// branch to keep it in (Architecture §10.5). Never pruned.
    OnlyCopy,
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
    /// `<pocket>/<platform>/<save name>/<time>.sav`, named after the save on the card, made safe
    /// for any computer. Only the newest copies of a game's save are kept, never the one just
    /// written, and never an only copy. Returns where the backup is, once it's on the computer's
    /// disk. The error says why it can't be written, and the save on the card mustn't then be
    /// replaced or deleted.
    pub fn back_up(
        &self,
        pocket: PocketId,
        game: &AssetPath,
        save: &[u8],
        time: &str,
        backup: Backup,
    ) -> Result<PathBuf, IoProblem> {
        let folder = self.folder_of(pocket, game);
        fs::create_dir_all(&folder)?;
        remove_parts(&folder);
        // Windows can't hold `:` in a name, so `2026-12-05T09:30:15Z` becomes `20261205T093015Z`,
        // which still sorts by time.
        let time = time.replace(['-', ':'], "");
        let stem = match backup {
            Backup::Copy => time,
            Backup::OnlyCopy => format!("{time}-{ONLY_COPY}"),
        };
        let path = unused_path(&folder, &stem);
        let part = path.with_extension(format!("{SAVE_EXTENSION}.{PART}"));
        let written = write_synced(&part, save).and_then(|()| fs::rename(&part, &path));
        if let Err(error) = written {
            // Best effort; the next backup of this save deletes it otherwise.
            let _ = fs::remove_file(&part);
            return Err(error.into());
        }
        prune(&folder, &path);
        Ok(path)
    }

    /// The folder of the backups of the save of the game at `game` on Pocket `pocket`:
    /// `<pocket>/<platform>/<save name>`, with the platform folder and the save's name taken from
    /// the game's path, which can't climb out of `Assets/`, and made safe as folder names. A
    /// manifest edited by hand can't then put a backup anywhere else, as its game names could.
    fn folder_of(&self, pocket: PocketId, game: &AssetPath) -> PathBuf {
        let parts: Vec<&str> = game.as_str().split('/').collect();
        // `Assets/<platform>/…/<name>`.
        let platform = if parts.len() > 2 { parts[1] } else { "" };
        let name = parts.last().copied().unwrap_or_default();
        // The save takes the game's name without its extension.
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        self.folder
            .join(pocket.to_string())
            .join(folder_name(platform))
            .join(folder_name(stem))
    }
}

/// `name`, from the card, as a folder name every computer can hold that stays in its folder: an
/// empty one is `_`; trailing dots and spaces, which Windows drops, so `.` and `..` too, become
/// `_`; and a name Windows keeps for a device, such as `CON`, starts with `_`.
fn folder_name(name: &str) -> String {
    let kept = name.trim_end_matches(['.', ' ']);
    let trailing = name.len() - kept.len();
    let name = format!("{kept}{}", "_".repeat(trailing));
    let device = name.split('.').next().unwrap_or_default();
    let is_device = WINDOWS_DEVICES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(device));
    match name.as_str() {
        "" => "_".into(),
        _ if is_device => format!("_{name}"),
        _ => name,
    }
}

/// Writes `contents` to a new file at `path` and waits until it's on the disk, so a backup the card
/// relies on survives the computer losing power. A link already at `path` is never followed.
fn write_synced(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// A path in `folder` for a backup named `stem`, a time, where nothing is: `<stem>.sav`, or, when
/// backups of that second are there, `<stem>-<n>.sav` with `n` past the highest of theirs, so it
/// sorts after them even once older ones are pruned. A backup is never replaced.
fn unused_path(folder: &Path, stem: &str) -> PathBuf {
    let highest = backups_in(folder)
        .iter()
        .filter_map(|path| {
            let (time, number) = backup_order(path);
            (time == stem).then_some(number)
        })
        .max();
    match highest {
        None => folder.join(format!("{stem}.{SAVE_EXTENSION}")),
        Some(highest) => folder.join(format!("{stem}-{}.{SAVE_EXTENSION}", highest + 1)),
    }
}

/// Deletes the copies in `folder` beyond the newest `KEPT`, by name, which starts with the time
/// each was made, never `written`, the backup just written, even when the computer's clock is
/// behind older backups' names. Only copies aren't counted or deleted. Best effort: one that can't
/// be deleted stays until the next backup tries again.
fn prune(folder: &Path, written: &Path) {
    let mut copies: Vec<PathBuf> = backups_in(folder)
        .into_iter()
        .filter(|path| !backup_order(path).0.ends_with(ONLY_COPY))
        .collect();
    if copies.len() <= KEPT {
        return;
    }
    copies.sort_by_cached_key(|backup| backup_order(backup));
    let old = copies.len() - KEPT;
    for backup in copies[..old].iter().filter(|backup| *backup != written) {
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

/// Where a backup comes in time: the time in its name, with `-only` for an only copy, then its
/// number within that second, so `…Z-10.sav` comes after `…Z-9.sav`.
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

/// Deletes what cut-off backups left in `folder`: anything named `.part` that isn't a folder,
/// links included, which are deleted rather than followed. Best effort.
fn remove_parts(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_part = path.extension().is_some_and(|extension| extension == PART);
        let is_folder = path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir());
        if is_part && !is_folder {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POCKET: &str = "6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71";
    const TIME: &str = "2026-12-05T09:30:15Z";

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

    /// Backs up Metroid Fusion's save `save`, made at `time`, as one of its copies.
    fn back_up(backups: &Backups, save: &[u8], time: &str) -> Result<PathBuf, IoProblem> {
        backups.back_up(pocket(), &metroid_fusion(), save, time, Backup::Copy)
    }

    #[test]
    fn a_save_is_backed_up_under_its_pocket_platform_and_name_at_the_time() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        let path = back_up(&backups, b"the save", TIME);
        let expected = folder(host.path()).join("20261205T093015Z.sav");
        assert_eq!(path, Ok(expected.clone()));
        assert_eq!(fs::read(expected).unwrap(), b"the save");
    }

    #[test]
    fn a_backup_is_never_replaced_by_another_made_in_the_same_second() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        back_up(&backups, b"first", TIME).unwrap();
        let second = back_up(&backups, b"second", TIME).unwrap();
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
            back_up(&backups, b"x", &time).unwrap();
        }
        // Twelve made in the last second, numbered up to 12, which comes after 9.
        for _ in 0..12 {
            back_up(&backups, b"x", "2026-12-05T09:30:20Z").unwrap();
        }
        let names = names_in(&folder(host.path()));
        assert_eq!(names.len(), KEPT);
        assert!(!names.contains(&"20261205T093020Z.sav".to_string()));
        assert!(names.contains(&"20261205T093020Z-3.sav".to_string()));
        assert!(names.contains(&"20261205T093020Z-12.sav".to_string()));
    }

    #[test]
    fn the_backup_just_written_is_kept_even_with_the_clock_behind() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        for second in 10..20 {
            let time = format!("2030-12-05T09:30:{second}Z");
            back_up(&backups, b"x", &time).unwrap();
        }
        let path = back_up(&backups, b"the save", TIME).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"the save");
    }

    #[test]
    fn an_only_copy_is_never_pruned() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        let only = backups.back_up(pocket(), &metroid_fusion(), b"only", TIME, Backup::OnlyCopy);
        let only = only.unwrap();
        assert_eq!(only, folder(host.path()).join("20261205T093015Z-only.sav"));
        for second in 20..40 {
            let time = format!("2026-12-05T09:30:{second}Z");
            back_up(&backups, b"x", &time).unwrap();
        }
        assert_eq!(fs::read(only).unwrap(), b"only");
        assert_eq!(names_in(&folder(host.path())).len(), KEPT + 1);
    }

    #[test]
    fn each_games_backups_are_kept_apart() {
        let host = tempfile::tempdir().unwrap();
        let backups = Backups::new(host.path().join("backups"));
        let tetris = AssetPath::new("Assets/gb/common/Tetris (World).gb").unwrap();
        back_up(&backups, b"metroid", TIME).unwrap();
        let path = backups.back_up(pocket(), &tetris, b"tetris", TIME, Backup::Copy);
        let tetris_folder = format!("backups/saves/{POCKET}/gb/Tetris (World)");
        let expected = host.path().join(tetris_folder).join("20261205T093015Z.sav");
        assert_eq!(path, Ok(expected));
    }

    #[test]
    fn a_game_name_never_puts_backups_outside_the_games_folder() {
        for (game, folder) in [
            ("Assets/gba/common/...gba", "gba/__"),
            ("Assets/gba/common/..gba", "gba/_"),
            ("Assets/gba/common/.gba", "gba/_"),
            ("Assets/gba.gba", "_/gba"),
            ("Assets/gb/common/Foo..gb", "gb/Foo_"),
            ("Assets/gb/common/Foo .gb", "gb/Foo_"),
            ("Assets/gb/common/con.gb", "gb/_con"),
            ("Assets/gb/common/Nul.Thing.gb", "gb/_Nul.Thing"),
            ("Assets/gb/common/Console.gb", "gb/Console"),
        ] {
            let host = tempfile::tempdir().unwrap();
            let backups = Backups::new(host.path().join("backups"));
            let game = AssetPath::new(game).unwrap();
            let path = backups.back_up(pocket(), &game, b"x", TIME, Backup::Copy);
            let expected = host.path().join(format!(
                "backups/saves/{POCKET}/{folder}/20261205T093015Z.sav"
            ));
            assert_eq!(path, Ok(expected), "{game:?}");
        }
    }

    #[test]
    fn what_a_cut_off_backup_left_is_deleted_by_the_next() {
        let host = tempfile::tempdir().unwrap();
        let folder = folder(host.path());
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("20261205T093000Z.sav.part"), "half a save").unwrap();
        let backups = Backups::new(host.path().join("backups"));
        back_up(&backups, b"the save", TIME).unwrap();
        assert_eq!(names_in(&folder), ["20261205T093015Z.sav"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_where_a_backup_is_written_is_deleted_not_followed() {
        let host = tempfile::tempdir().unwrap();
        let folder = folder(host.path());
        fs::create_dir_all(&folder).unwrap();
        let older = folder.join("20261205T093000Z.sav");
        fs::write(&older, "older").unwrap();
        std::os::unix::fs::symlink(&older, folder.join("20261205T093015Z.sav.part")).unwrap();
        let backups = Backups::new(host.path().join("backups"));
        back_up(&backups, b"the save", TIME).unwrap();
        assert_eq!(fs::read(older).unwrap(), b"older");
        let written = fs::read(folder.join("20261205T093015Z.sav")).unwrap();
        assert_eq!(written, b"the save");
    }

    #[test]
    fn a_backup_that_cant_be_written_is_an_error() {
        let host = tempfile::tempdir().unwrap();
        // A file where the backups' folder should be.
        fs::write(host.path().join("backups"), "not a folder").unwrap();
        let backups = Backups::new(host.path().join("backups"));
        assert!(back_up(&backups, b"the save", TIME).is_err());
    }
}
