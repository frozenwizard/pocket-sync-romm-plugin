//! The cores installed on the Pocket, from `Cores/<author>.<core>/core.json` and `data.json`. See
//! Architecture.md, sections 3.1 and 9.2, and docs/research/pocket-cores.md.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use extism_pdk::json::Value;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{CORES, Card, FileError, read_json};

/// A data slot whose file belongs to this core only, in `Assets/<platform>/<core>/`, not to its
/// platform (bit 1 of `parameters`).
const CORE_SPECIFIC: u64 = 1 << 1;

/// A data slot holding an instance JSON, which names other slots' files (bit 4 of `parameters`).
const INSTANCE_JSON: u64 = 1 << 4;

/// Where the index into `platform_ids` of a data slot's platform starts in `parameters` (bits 24
/// and 25).
const PLATFORM_INDEX: u64 = 24;

/// A core installed on the Pocket, as far as syncing games needs.
#[derive(Debug, PartialEq)]
pub struct Core {
    /// The platforms it plays, from `core.json`.
    pub platforms: Vec<String>,
    /// The file extensions its game slots take, by platform, as `data.json` writes them.
    pub extensions: Extensions,
}

/// File extensions by platform, each listed once, in the order first seen. A platform can be
/// listed with none, as ColecoVision's game slot lists none.
#[derive(Debug, Default, PartialEq)]
pub struct Extensions(BTreeMap<String, Vec<String>>);

impl Extensions {
    /// Adds `extensions` to `platform`'s, leaving out any it already has.
    pub fn add(&mut self, platform: &str, extensions: impl IntoIterator<Item = String>) {
        let listed = self.0.entry(platform.into()).or_default();
        for extension in extensions {
            if !listed.contains(&extension) {
                listed.push(extension);
            }
        }
    }

    /// `platform`'s extensions, or `None` when it isn't listed.
    pub fn get(&self, platform: &str) -> Option<&[String]> {
        self.0.get(platform).map(Vec::as_slice)
    }
}

/// A core in `Cores/` that can't be read, so it's skipped.
#[derive(Debug, PartialEq)]
pub enum UnreadableCore {
    /// An entry in `Cores/` that can't be read.
    Entry(FileError),
    /// A folder whose name isn't text, shown with the parts that aren't replaced.
    Name(String),
    /// A core's `core.json` or `data.json`, which is missing or can't be read.
    File {
        folder: String,
        file: &'static str,
        /// `None` when the file is missing.
        error: Option<FileError>,
    },
}

/// `core.json`, as far as the plugin reads it.
#[derive(Deserialize)]
struct CoreFile {
    core: CoreSection,
}

#[derive(Deserialize)]
struct CoreSection {
    metadata: Metadata,
}

#[derive(Deserialize)]
struct Metadata {
    platform_ids: Option<Vec<String>>,
}

/// `data.json`, as far as the plugin reads it. Cores write it loosely, so every field the plugin
/// doesn't read is ignored, and those it reads may be `null`.
#[derive(Deserialize)]
struct DataFile {
    data: DataSection,
}

#[derive(Deserialize)]
struct DataSection {
    data_slots: Option<Vec<DataSlot>>,
}

#[derive(Deserialize)]
struct DataSlot {
    filename: Option<String>,
    nonvolatile: Option<bool>,
    /// A bitmap, written as a number (`129`) or as text (`"0x109"`).
    parameters: Option<Value>,
    extensions: Option<Vec<String>>,
}

impl DataSlot {
    /// The platform of the games this slot takes, or `None` when it isn't a game's slot: one with
    /// a fixed `filename` (a BIOS), a `nonvolatile` one (a save), a core-specific file or an
    /// instance JSON. A game is common to its platform, in `Assets/<platform>/common/`.
    fn game_platform<'a>(&self, platforms: &'a [String]) -> Option<&'a String> {
        let parameters = self.parameters.as_ref().map_or(0, number);
        let fixed_file = self
            .filename
            .as_deref()
            .is_some_and(|name| !name.is_empty());
        if fixed_file
            || self.nonvolatile == Some(true)
            || parameters & (CORE_SPECIFIC | INSTANCE_JSON) != 0
        {
            return None;
        }
        platforms.get(((parameters >> PLATFORM_INDEX) & 0b11) as usize)
    }
}

/// A number as cores write them: `129`, `"129"` or `"0x81"`. Anything else counts as 0.
fn number(value: &Value) -> u64 {
    if let Some(number) = value.as_u64() {
        return number;
    }
    let text = value.as_str().unwrap_or_default().trim();
    let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => text.parse(),
    };
    parsed.unwrap_or(0)
}

impl Card {
    /// The cores in `Cores/`, each read or with why it's skipped: first the entries that can't be
    /// read, then the cores by folder name. Folders whose names start with `.` aren't cores. The
    /// error says why `Cores/` can't be listed.
    pub fn cores(&self) -> Result<Vec<Result<Core, UnreadableCore>>, FileError> {
        let entries = match fs::read_dir(self.root.join(CORES)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut cores = Vec::new();
        let mut folders = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    cores.push(Err(UnreadableCore::Entry(error.into())));
                    continue;
                }
            };
            if !entry.path().is_dir() {
                continue;
            }
            match entry.file_name().into_string() {
                Ok(name) if name.starts_with('.') => {}
                Ok(name) => folders.push(name),
                Err(name) => {
                    let name = name.to_string_lossy().into_owned();
                    cores.push(Err(UnreadableCore::Name(name)));
                }
            }
        }
        folders.sort();
        cores.extend(folders.into_iter().map(|folder| self.core(folder)));
        Ok(cores)
    }

    /// The core in `Cores/<folder>`.
    fn core(&self, folder: String) -> Result<Core, UnreadableCore> {
        let path = self.root.join(CORES).join(&folder);
        let core: CoreFile = core_file(&path, &folder, "core.json")?;
        let data: DataFile = core_file(&path, &folder, "data.json")?;
        let platforms = core.core.metadata.platform_ids.unwrap_or_default();
        let mut extensions = Extensions::default();
        for slot in data.data.data_slots.unwrap_or_default() {
            if let Some(platform) = slot.game_platform(&platforms) {
                extensions.add(platform, slot.extensions.unwrap_or_default());
            }
        }
        Ok(Core {
            platforms,
            extensions,
        })
    }
}

/// The JSON file `file` in core `folder`, at `path`, or why the core is skipped: it's missing, or
/// can't be read.
fn core_file<T: DeserializeOwned>(
    path: &Path,
    folder: &str,
    file: &'static str,
) -> Result<T, UnreadableCore> {
    read_json(&path.join(file))
        .map_err(Some)
        .and_then(|value| value.ok_or(None))
        .map_err(|error| UnreadableCore::File {
            folder: folder.into(),
            file,
            error,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::FormatProblem;
    use extism_pdk::json::json;

    /// The sample card in `tests/fixtures/card`.
    fn fixture_card() -> Card {
        Card::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/card"))
    }

    fn core(platforms: &[&str], extensions: &[(&str, &[&str])]) -> Core {
        let mut listed = Extensions::default();
        for (platform, taken) in extensions {
            listed.add(
                platform,
                taken.iter().map(|extension| extension.to_string()),
            );
        }
        Core {
            platforms: platforms
                .iter()
                .map(|platform| platform.to_string())
                .collect(),
            extensions: listed,
        }
    }

    #[test]
    fn each_cores_game_slots_are_read_and_its_bios_and_save_slots_left_out() {
        let cores = fixture_card().cores().unwrap();
        let broken = FileError::Format {
            problem: FormatProblem::NotJson,
            line: 1,
            column: 21,
        };
        assert_eq!(
            cores,
            [
                Err(UnreadableCore::File {
                    folder: "Broken.Core".into(),
                    file: "core.json",
                    error: Some(broken),
                }),
                Err(UnreadableCore::File {
                    folder: "Fixture.NoData".into(),
                    file: "data.json",
                    error: None,
                }),
                Ok(core(&["gbc", "gb"], &[("gbc", &["gbc"]), ("gb", &["gb"])])),
                Ok(core(&["coleco"], &[("coleco", &[])])),
                Ok(core(&["gb"], &[("gb", &["gb"])])),
                Ok(core(&["jtngpc"], &[("jtngpc", &["ngp", "ngc"])])),
                Ok(core(&["gba"], &[("gba", &["gba"])])),
            ]
        );
    }

    #[test]
    fn a_folder_without_core_json_is_reported_as_missing_it() {
        let root = super::super::test_card();
        fs::create_dir(root.path().join("Cores/Empty.Core")).unwrap();
        let cores = Card::new(root.path()).cores().unwrap();
        let missing = UnreadableCore::File {
            folder: "Empty.Core".into(),
            file: "core.json",
            error: None,
        };
        assert_eq!(cores, [Err(missing)]);
    }

    #[test]
    fn a_pocket_without_cores_has_none() {
        let root = super::super::test_card();
        fs::remove_dir(root.path().join(CORES)).unwrap();
        assert_eq!(Card::new(root.path()).cores(), Ok(Vec::new()));
    }

    #[test]
    fn a_cores_folder_that_cant_be_listed_is_reported() {
        let root = super::super::test_card();
        let cores = root.path().join(CORES);
        fs::remove_dir(&cores).unwrap();
        fs::write(&cores, "").unwrap();
        assert!(matches!(
            Card::new(root.path()).cores(),
            Err(FileError::Io(_))
        ));
    }

    #[test]
    fn extensions_are_listed_once_in_the_order_first_seen() {
        let mut extensions = Extensions::default();
        extensions.add("gba", ["gba".to_string(), "rom".into()]);
        extensions.add("gba", ["bin".to_string(), "gba".into()]);
        extensions.add("coleco", []);
        assert_eq!(
            extensions.get("gba"),
            Some(&["gba".to_string(), "rom".into(), "bin".into()][..])
        );
        assert_eq!(extensions.get("coleco"), Some(&[][..]));
        assert_eq!(extensions.get("gb"), None);
    }

    #[test]
    fn parameters_are_read_as_cores_write_them() {
        for (value, expected) in [
            (json!(129), 129),
            (json!("129"), 129),
            (json!("0x109"), 0x109),
            (json!(" 0X2 "), 2),
            (json!("nope"), 0),
            (json!(null), 0),
            (json!(-1), 0),
        ] {
            assert_eq!(number(&value), expected, "{value}");
        }
    }
}
