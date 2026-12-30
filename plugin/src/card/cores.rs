//! The cores installed on the Pocket, from `Cores/<author>.<core>/core.json` and `data.json`. See
//! Architecture.md, sections 3.1, 9.2 and 9.5, and docs/research/pocket-cores.md.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use extism_pdk::json::Value;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{CORES, Card, FileError, plain_name, read_json};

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
    /// The BIOS files its `data.json` names, in the order of its slots.
    pub bios_files: Vec<BiosFile>,
}

/// A BIOS file a core needs: a data slot with a fixed `filename` that isn't a save or an instance
/// JSON.
#[derive(Clone, Debug, PartialEq)]
pub struct BiosFile {
    /// The Pocket platform whose folder it's in.
    pub platform: String,
    /// Its file name, as the core spells it: `ngp.rom`.
    pub name: String,
    /// Where it goes, from the card's root: `Assets/<platform>/common/<name>`, or
    /// `Assets/<platform>/<author>.<core>/<name>` when it's the core's alone.
    pub path: String,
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

    /// The BIOS file this slot names, for core `folder` playing `platforms`, or `None` when it
    /// isn't a BIOS file's slot: one with no fixed `filename`, a `nonvolatile` one (a save), or an
    /// instance JSON. A name that isn't a plain file name the card can hold isn't one either, so a
    /// core's `data.json` can't send a file anywhere else on the card.
    fn bios_file(&self, platforms: &[String], folder: &str) -> Option<BiosFile> {
        let name = self.filename.as_deref()?;
        let parameters = self.parameters.as_ref().map_or(0, number);
        if self.nonvolatile == Some(true) || parameters & INSTANCE_JSON != 0 || !plain_name(name) {
            return None;
        }
        let platform = platforms.get(((parameters >> PLATFORM_INDEX) & 0b11) as usize)?;
        let owner = match parameters & CORE_SPECIFIC {
            0 => "common",
            _ => folder,
        };
        Some(BiosFile {
            platform: platform.clone(),
            name: name.into(),
            path: format!("Assets/{platform}/{owner}/{name}"),
        })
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

    /// The platforms core `folder` plays, or `None` when it isn't installed.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "backing up Memories (MEM step 2) uses it")
    )]
    pub fn core_platforms(&self, folder: &str) -> Result<Option<Vec<String>>, FileError> {
        let path = self.root.join(CORES).join(folder).join("core.json");
        let core: Option<CoreFile> = read_json(&path)?;
        Ok(core.map(|core| core.core.metadata.platform_ids.unwrap_or_default()))
    }

    /// The core in `Cores/<folder>`.
    fn core(&self, folder: String) -> Result<Core, UnreadableCore> {
        let path = self.root.join(CORES).join(&folder);
        let core: CoreFile = core_file(&path, &folder, "core.json")?;
        let data: DataFile = core_file(&path, &folder, "data.json")?;
        let platforms = core.core.metadata.platform_ids.unwrap_or_default();
        let mut extensions = Extensions::default();
        let mut bios_files = Vec::new();
        for slot in data.data.data_slots.unwrap_or_default() {
            if let Some(bios_file) = slot.bios_file(&platforms, &folder) {
                bios_files.push(bios_file);
            } else if let Some(platform) = slot.game_platform(&platforms) {
                extensions.add(platform, slot.extensions.unwrap_or_default());
            }
        }
        Ok(Core {
            platforms,
            extensions,
            bios_files,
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
            bios_files: Vec::new(),
        }
    }

    /// `core`, needing BIOS files at `paths`, each `Assets/<platform>/<folder>/<name>`.
    fn with_bios(core: Core, paths: &[&str]) -> Core {
        let bios_files = paths
            .iter()
            .map(|path| {
                let mut parts = path.split('/').skip(1);
                let platform = parts.next().unwrap().to_string();
                let name = parts.nth(1).unwrap().to_string();
                BiosFile {
                    platform,
                    name,
                    path: path.to_string(),
                }
            })
            .collect();
        Core { bios_files, ..core }
    }

    #[test]
    fn a_cores_platforms_are_known_only_while_its_installed() {
        let root = super::super::test_card();
        let card = Card::new(root.path());
        assert_eq!(card.core_platforms("Fixture.Core"), Ok(None));

        let file = root.path().join("Cores/Fixture.Core/core.json");
        let core = json!({"core": {"metadata": {"platform_ids": ["gbc", "gb"]}}});
        crate::card::test_json::write(&file, &core);
        let platforms = Some(vec!["gbc".into(), "gb".into()]);
        assert_eq!(card.core_platforms("Fixture.Core"), Ok(platforms));

        std::fs::write(&file, "{").unwrap();
        assert!(card.core_platforms("Fixture.Core").is_err());
    }

    /// The BIOS files a core with `platforms` names in its one data slot, `slot`.
    fn bios_files_of(platforms: &[&str], slot: Value) -> Vec<BiosFile> {
        let root = super::super::test_card();
        let folder = root.path().join("Cores/Fixture.Core");
        let core = json!({"core": {"metadata": {"platform_ids": platforms}}});
        crate::card::test_json::write(&folder.join("core.json"), &core);
        let data = json!({"data": {"data_slots": [slot]}});
        crate::card::test_json::write(&folder.join("data.json"), &data);
        let mut cores = Card::new(root.path()).cores().unwrap();
        cores.pop().unwrap().unwrap().bios_files
    }

    #[test]
    fn each_cores_game_slots_and_bios_files_are_read_and_its_save_slots_left_out() {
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
                Ok(with_bios(
                    core(&["coleco"], &[("coleco", &[])]),
                    &["Assets/coleco/Spiritualized.Coleco/coleco.bin"],
                )),
                Ok(with_bios(
                    core(&["gb"], &[("gb", &["gb"])]),
                    &["Assets/gb/common/dmg_bios.bin"],
                )),
                // Its CRT setting is for its second platform, so no game's platform needs it.
                Ok(with_bios(
                    core(&["jtngpc", "jtpatreon"], &[("jtngpc", &["ngp", "ngc"])]),
                    &[
                        "Assets/jtngpc/common/ngpc.rom",
                        "Assets/jtpatreon/common/crtcfg.bin",
                    ],
                )),
                Ok(with_bios(
                    core(&["gba"], &[("gba", &["gba"])]),
                    &["Assets/gba/common/gba_bios.bin"],
                )),
            ]
        );
    }

    #[test]
    fn a_bios_file_is_the_cores_own_or_its_platforms_as_its_slot_says() {
        let own = json!({"filename": "boot0.rom", "parameters": "0x2"});
        assert_eq!(
            bios_files_of(&["ngpc"], own),
            [BiosFile {
                platform: "ngpc".into(),
                name: "boot0.rom".into(),
                path: "Assets/ngpc/Fixture.Core/boot0.rom".into(),
            }]
        );
        let second_platform = json!({"filename": "gbc_bios.bin", "parameters": "0x1000000"});
        let platforms = &["gb", "gbc"];
        let found = bios_files_of(platforms, second_platform);
        assert_eq!(found[0].path, "Assets/gbc/common/gbc_bios.bin");
    }

    #[test]
    fn saves_instance_files_and_names_that_arent_plain_file_names_arent_bios_files() {
        for slot in [
            json!({"filename": "x.sav", "nonvolatile": true}),
            json!({"filename": "x.json", "parameters": "0x10"}),
            json!({"filename": "", "parameters": 0}),
            json!({"filename": null}),
            json!({"filename": "../../romm-sync/server.json"}),
            json!({"filename": "bios/x.bin"}),
            json!({"filename": "..\\x.bin"}),
            json!({"filename": ".."}),
            json!({"filename": "a:b.bin"}),
            json!({"filename": "a\u{7}.bin"}),
            // Its platform index is past the core's one platform.
            json!({"filename": "x.bin", "parameters": "0x1000000"}),
        ] {
            assert_eq!(bios_files_of(&["gb"], slot.clone()), [], "{slot}");
        }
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
