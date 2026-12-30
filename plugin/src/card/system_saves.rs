//! The system saves on the card, which the plugin only reads. See Architecture.md, section 10.9.

use std::fs;
use std::io::ErrorKind;

use super::{Card, FileError, SAVES};
use crate::romm::memory_cards::SaveFile;
use crate::system_saves::SharingCore;

/// A system save that can't be read.
#[derive(Debug, PartialEq)]
pub struct UnreadableSave {
    /// Where it is, from the card's root.
    pub path: String,
    pub error: FileError,
}

impl Card {
    /// `core`'s system saves, whole: those of its files that are on the card, blank ones too. The
    /// error is the first that can't be read, since the rest without it would look like it had
    /// been deleted.
    pub fn system_saves(&self, core: &SharingCore) -> Result<Vec<SaveFile>, UnreadableSave> {
        let mut saves = Vec::new();
        for name in core.files {
            if let Some(contents) = self.system_save(core, name)? {
                saves.push(SaveFile { name, contents });
            }
        }
        Ok(saves)
    }

    /// What's in `core`'s system save `name`, or `None` when it isn't on the card. It's the one in
    /// the platform's folder, or else the one in the core's own: Neo Geo's may be in either
    /// (docs/research/system-saves.md, "Where the files are").
    fn system_save(
        &self,
        core: &SharingCore,
        name: &str,
    ) -> Result<Option<Vec<u8>>, UnreadableSave> {
        for folder in ["common", core.folder] {
            let path = format!("{SAVES}/{}/{folder}/{name}", core.platform);
            match fs::read(self.root.join(&path)) {
                Ok(contents) => return Ok(Some(contents)),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => {
                    let error = error.into();
                    return Err(UnreadableSave { path, error });
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{test_card, test_json};
    use crate::system_saves::test_sharing_core;

    /// The system saves of the core in the folder `core`, on a card with `files`, each at a path in
    /// `Saves/`.
    fn system_saves(core: &str, files: &[(&str, &str)]) -> Vec<(&'static str, Vec<u8>)> {
        let root = test_card();
        for (path, contents) in files {
            test_json::write_text(&root.path().join("Saves").join(path), contents);
        }
        let saves = Card::new(root.path()).system_saves(test_sharing_core(core));
        let saves = saves.unwrap().into_iter();
        saves.map(|save| (save.name, save.contents)).collect()
    }

    #[test]
    fn a_cores_system_saves_are_read_from_its_platforms_folder() {
        let files = [
            ("7800/common/savekey.sav", "\u{0}\u{0}"),
            ("7800/common/hsc.sav", "scores"),
            ("7800/common/Food Fight.sav", "another save"),
        ];
        let expected = [
            ("hsc.sav", b"scores".to_vec()),
            // Blank, but a save all the same.
            ("savekey.sav", vec![0, 0]),
        ];
        assert_eq!(system_saves("Miasmark.7800", &files), expected);
    }

    #[test]
    fn only_the_files_on_the_card_are_read() {
        let files = [("2600/common/fa2.sav", "")];
        let expected = [("fa2.sav", Vec::new())];
        assert_eq!(system_saves("Miasmark.2600", &files), expected);
        assert_eq!(system_saves("jakesjews.GameCom", &files), []);
    }

    #[test]
    fn a_system_save_may_be_in_the_cores_own_folder() {
        let own = ("ng/Mazamars312.NeoGeo/backup.bak", "own");
        let common = ("ng/common/backup.bak", "common");
        let read = |files: &[_]| system_saves("Mazamars312.NeoGeo", files);
        assert_eq!(read(&[own]), [("backup.bak", b"own".to_vec())]);
        let from_common = [("backup.bak", b"common".to_vec())];
        assert_eq!(read(&[own, common]), from_common);
    }

    #[test]
    fn a_system_save_that_cant_be_read_says_which() {
        let root = test_card();
        // A folder has nothing to read.
        let path = "Saves/7800/common/savekey.sav";
        fs::create_dir_all(root.path().join(path)).unwrap();
        test_json::write_text(&root.path().join("Saves/7800/common/hsc.sav"), "scores");
        let read = Card::new(root.path()).system_saves(test_sharing_core("Miasmark.7800"));
        assert_eq!(read.unwrap_err().path, path);
    }
}
