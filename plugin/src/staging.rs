//! RomM Sync's folder for downloads on the computer, `host/tmp/`: each game or BIOS file is
//! downloaded, checked and unzipped there before it's copied to the card (Architecture §7.2, §9.4).
//! Nothing in it is needed to sync, and on Windows it's in the roaming profile, so it's kept empty:
//! each file's folder is deleted once the file is copied or fails, and the whole folder is emptied
//! when a run starts, which catches what a stopped run left, and when a sync finishes.

use std::fs;
use std::io;
use std::path::PathBuf;

/// `host/tmp/`, where downloads wait to be checked and copied to the card.
pub struct Staging {
    folder: PathBuf,
}

impl Staging {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Staging {
            folder: folder.into(),
        }
    }

    /// Deletes everything in it. Best effort: what can't be deleted stays until the next run
    /// empties it. Links aren't followed, so nothing outside it is touched.
    pub fn empty(&self) {
        let _ = fs::remove_dir_all(&self.folder);
    }

    /// A new, empty folder in it, named `name`, for one game's or BIOS file's download. It's
    /// deleted, with everything in it, when it's dropped. The error says why it can't be made.
    pub fn folder(&self, name: &str) -> io::Result<Staged> {
        let folder = self.folder.join(name);
        // Left by a run that was stopped, if emptying it when the run started failed. Files in it
        // are written afresh anyway.
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder)?;
        Ok(Staged { folder })
    }
}

/// A folder in `host/tmp/` holding one file's download and the file unzipped from it. Dropping it
/// deletes it, so it goes whether the file was copied or not.
pub struct Staged {
    folder: PathBuf,
}

impl Staged {
    /// The path of the file named `name` in it.
    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }
}

impl Drop for Staged {
    /// Best effort, as `Staging::empty` is.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_staged_folder_is_deleted_with_its_files_when_its_dropped() {
        let host = tempfile::tempdir().unwrap();
        let staging = Staging::new(host.path().join("tmp"));
        let staged = staging.folder("12").unwrap();
        fs::write(staged.path("download"), "a Game Boy game").unwrap();
        assert!(host.path().join("tmp/12/download").is_file());
        drop(staged);
        assert!(!host.path().join("tmp/12").exists());
    }

    #[test]
    fn a_folder_a_stopped_run_left_is_emptied_when_its_staged_again() {
        let host = tempfile::tempdir().unwrap();
        fs::create_dir_all(host.path().join("tmp/12")).unwrap();
        fs::write(host.path().join("tmp/12/unzipped"), "half a game").unwrap();
        let staging = Staging::new(host.path().join("tmp"));
        let _staged = staging.folder("12").unwrap();
        assert!(host.path().join("tmp/12").is_dir());
        assert!(!host.path().join("tmp/12/unzipped").exists());
    }

    #[test]
    fn emptying_deletes_everything_in_it_and_minds_nothing_being_there() {
        let host = tempfile::tempdir().unwrap();
        let staging = Staging::new(host.path().join("tmp"));
        staging.empty();
        fs::create_dir_all(host.path().join("tmp/12")).unwrap();
        fs::write(host.path().join("tmp/12/download"), "a game").unwrap();
        fs::write(host.path().join("tmp/notes.txt"), "notes").unwrap();
        staging.empty();
        assert!(!host.path().join("tmp").exists());
        assert!(host.path().is_dir());
        // A folder is made again when it's next needed.
        let staged = staging.folder("bios-9").unwrap();
        assert!(staged.path("download").parent().unwrap().is_dir());
    }
}
