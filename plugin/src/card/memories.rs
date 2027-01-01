//! The Memories on the card: the save states the Pocket's cores made, which the plugin only reads.
//! See Architecture.md, sections 3.1 and 10.8, and docs/developer/research/memories.md.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};

use super::{Card, FileError};
use crate::memories::HEADER_SIZE;

/// The Pocket's folder of Memories. A core's are in a folder of its own in it, and those of
/// cartridges are directly in it.
const MEMORIES: &str = "Memories/Save States";

/// The extension of Memories.
const MEMORY_EXTENSION: &str = "sta";

/// A Memory a core made, by where it is on the card.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MemoryFile {
    /// The core whose folder it's in, named as in `Cores/`: `Spiritualized.GBA`.
    pub core: String,
    /// Its file's name: `20230818_235949_USR_00000000_Metroid Fusion (USA).sta`.
    pub name: String,
}

impl MemoryFile {
    /// Where it is, from the card's root.
    pub fn path(&self) -> String {
        format!("{MEMORIES}/{}/{}", self.core, self.name)
    }
}

/// Memories that can't be listed, so they're left out.
#[derive(Debug, PartialEq)]
pub enum UnlistedMemories {
    /// What's at this path, or some of it: a folder of them, or one.
    Path { path: String, error: FileError },
    /// One, or a core's folder of them, whose name isn't text, shown with the parts that aren't
    /// replaced.
    Name(String),
}

/// The Memories the Pocket's cores made.
#[derive(Debug, Default, PartialEq)]
pub struct CoreMemories {
    /// Those found, by core and then by name, which starts with when each was made.
    pub files: Vec<MemoryFile>,
    /// Those left out, and why, for the log.
    pub unlisted: Vec<UnlistedMemories>,
}

impl Card {
    /// The Memories the Pocket's cores made. Those of cartridges are left out: they don't say which
    /// game they're of (Architecture §10.8).
    pub fn memories(&self) -> CoreMemories {
        let mut memories = CoreMemories::default();
        for (core, is_folder) in self.names_in(MEMORIES, &mut memories.unlisted) {
            if !is_folder {
                continue;
            }
            let folder = format!("{MEMORIES}/{core}");
            for (name, is_folder) in self.names_in(&folder, &mut memories.unlisted) {
                if !is_folder && is_memory(&name) {
                    let core = core.clone();
                    memories.files.push(MemoryFile { core, name });
                }
            }
        }
        memories.files.sort();
        memories
    }

    /// The start of `memory`, which says what it's of (`memories::Header`). Shorter than a header
    /// when the file is.
    pub fn memory_header(&self, memory: &MemoryFile) -> Result<Vec<u8>, FileError> {
        let mut header = Vec::with_capacity(HEADER_SIZE);
        File::open(self.root.join(memory.path()))?
            .take(HEADER_SIZE as u64)
            .read_to_end(&mut header)?;
        Ok(header)
    }

    /// All of `memory`, which is up to a few MB.
    pub fn memory_contents(&self, memory: &MemoryFile) -> Result<Vec<u8>, FileError> {
        Ok(fs::read(self.root.join(memory.path()))?)
    }

    /// The names in the folder at `path`, each with whether it's a folder, or none when there's no
    /// such folder. Names starting with `.` are left out, such as the `._` files a Mac adds. What
    /// can't be listed goes to `unlisted`.
    fn names_in(&self, path: &str, unlisted: &mut Vec<UnlistedMemories>) -> Vec<(String, bool)> {
        let failed = |error: std::io::Error| UnlistedMemories::Path {
            path: path.into(),
            error: error.into(),
        };
        let entries = match fs::read_dir(self.root.join(path)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Vec::new(),
            Err(error) => {
                unlisted.push(failed(error));
                return Vec::new();
            }
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    unlisted.push(failed(error));
                    continue;
                }
            };
            let name = match entry.file_name().into_string() {
                Ok(name) if name.starts_with('.') => continue,
                Ok(name) => name,
                Err(name) => {
                    unlisted.push(not_text(name));
                    continue;
                }
            };
            match fs::metadata(entry.path()) {
                Ok(metadata) => names.push((name, metadata.is_dir())),
                Err(error) => unlisted.push(UnlistedMemories::Path {
                    path: format!("{path}/{name}"),
                    error: error.into(),
                }),
            }
        }
        names
    }
}

/// Whether the file called `name` is a Memory, by its extension.
fn is_memory(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(MEMORY_EXTENSION))
}

/// Why something called `name`, which isn't text, is left out.
fn not_text(name: OsString) -> UnlistedMemories {
    UnlistedMemories::Name(name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::test_card;
    use crate::memories::test_header;

    const CORE: &str = "Spiritualized.GBA";
    const FUSION: &str = "20230818_235949_USR_00000000_Metroid Fusion (USA).sta";

    fn put(root: &tempfile::TempDir, path: &str, contents: &[u8]) {
        let path = root.path().join(MEMORIES).join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn memory(core: &str, name: &str) -> MemoryFile {
        MemoryFile {
            core: core.into(),
            name: name.into(),
        }
    }

    #[test]
    fn memories_are_listed_by_core_and_name() {
        let root = test_card();
        let later = "20230819_000102_USR_00000000_Metroid Fusion (USA).sta";
        put(&root, &format!("Spiritualized.GBC/{FUSION}"), b"");
        put(&root, &format!("{CORE}/{later}"), b"");
        put(&root, &format!("{CORE}/{FUSION}"), b"");

        let memories = Card::new(root.path()).memories();

        let expected = vec![
            memory(CORE, FUSION),
            memory(CORE, later),
            memory("Spiritualized.GBC", FUSION),
        ];
        assert_eq!(memories.files, expected);
        assert_eq!(memories.unlisted, []);
    }

    #[test]
    fn a_cartridges_memories_and_other_files_arent_listed() {
        let root = test_card();
        put(&root, "20200112_151814_GBA_20FC2FDF_.sta", b"");
        put(&root, "20200112_151814_GBA_20FC2FDF_.sav", b"");
        put(&root, &format!("{CORE}/._{FUSION}"), b"");
        put(&root, &format!("{CORE}/notes.txt"), b"");
        put(&root, &format!("{CORE}/folder.sta/{FUSION}"), b"");
        put(&root, &format!(".Trash/{FUSION}"), b"");

        assert_eq!(Card::new(root.path()).memories(), CoreMemories::default());
    }

    #[test]
    fn a_card_without_memories_has_none() {
        let root = test_card();
        assert_eq!(Card::new(root.path()).memories(), CoreMemories::default());
    }

    #[test]
    fn a_memories_folder_that_cant_be_listed_is_reported() {
        let root = test_card();
        fs::create_dir_all(root.path().join("Memories")).unwrap();
        fs::write(root.path().join(MEMORIES), b"a file").unwrap();

        let memories = Card::new(root.path()).memories();

        assert_eq!(memories.files, []);
        assert!(matches!(
            memories.unlisted.as_slice(),
            [UnlistedMemories::Path { path, .. }] if path == MEMORIES
        ));
    }

    #[test]
    fn a_memorys_header_is_read_without_the_rest() {
        let root = test_card();
        let header = test_header(CORE, "1.0.0", b"Metroid Fusion (USA).gba");
        let contents = [header.as_slice(), &[7; 5000]].concat();
        put(&root, &format!("{CORE}/{FUSION}"), &contents);
        put(&root, &format!("{CORE}/short.sta"), b"short");
        let card = Card::new(root.path());

        assert_eq!(card.memory_header(&memory(CORE, FUSION)), Ok(header));
        let short = card.memory_header(&memory(CORE, "short.sta"));
        assert_eq!(short, Ok(b"short".to_vec()));
        assert!(card.memory_header(&memory(CORE, "gone.sta")).is_err());
        assert_eq!(card.memory_contents(&memory(CORE, FUSION)), Ok(contents));
    }
}
