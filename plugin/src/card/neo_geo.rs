//! The Neo Geo core's instance JSONs, which say which Neo Geo games it plays and which files each
//! needs. See Architecture.md, section 9.6, and docs/developer/research/neo-geo.md.

use std::fs;
use std::io::ErrorKind;

use serde::Deserialize;

use super::{
    ASSETS, AssetPath, CORES, Card, FileError, IoProblem, in_assets, plain_name, read_json,
    same_path,
};

/// The one Neo Geo core the plugin supports, by its folder in `Cores/`.
pub const NEO_GEO_CORE: &str = "Mazamars312.NeoGeo";

/// The file of a Neo Geo game that holds its program, which every instance JSON of the core's lists.
pub const NEO_GEO_PROGRAM: &str = "prom";

/// The Pocket's platform for Neo Geo games.
pub const NEO_GEO_PLATFORM: &str = "ng";

/// One of the Neo Geo core's instance JSONs: which files it loads a game from. Its names are plain
/// ones the card can hold, so it can't send a game's files anywhere else on the card.
#[derive(Debug, PartialEq)]
pub struct InstanceJson {
    /// Its file's name without `.json`: `Metal Slug 2`. The core names the game's save after it.
    pub name: String,
    /// The game's folder in `Assets/ng/common/`: `mslug2`.
    pub folder: String,
    /// The files the core loads from the folder, in the order of its data slots.
    pub files: Vec<String>,
}

/// An instance JSON that's rejected, so it's left out.
#[derive(Debug, PartialEq)]
pub enum RejectedInstanceJson {
    /// An entry in the core's folder that can't be read.
    Entry(FileError),
    /// One whose file's name isn't text, shown with the parts that aren't replaced.
    Name(String),
    /// The one in `file`, with what's wrong with it.
    File {
        file: String,
        problem: InstanceJsonProblem,
    },
}

/// What's wrong with an instance JSON.
#[derive(Debug, PartialEq)]
pub enum InstanceJsonProblem {
    /// It can't be read, or isn't an instance JSON.
    Unreadable(FileError),
    /// It names this folder or file, which isn't a plain name the card can hold.
    NotPlain(String),
    /// It names no files to load.
    NoFiles,
}

/// The Neo Geo core's instance JSONs, by file name.
#[derive(Debug, Default, PartialEq)]
pub struct InstanceJsons {
    usable: Vec<InstanceJson>,
    /// Those left out, and why, for the log.
    pub rejected: Vec<RejectedInstanceJson>,
}

impl InstanceJsons {
    /// The instance JSON of the game in `folder`, compared as the card compares names.
    pub fn for_folder(&self, folder: &str) -> Option<&InstanceJson> {
        self.usable
            .iter()
            .find(|instance| same_path(&instance.folder, folder))
    }
}

/// An instance JSON, as far as the plugin reads it.
#[derive(Deserialize)]
struct InstanceFile {
    instance: InstanceSection,
}

#[derive(Deserialize)]
struct InstanceSection {
    data_path: String,
    data_slots: Vec<InstanceSlot>,
}

#[derive(Deserialize)]
struct InstanceSlot {
    filename: String,
}

impl InstanceSection {
    /// The instance JSON called `name`, or why it's rejected.
    fn checked(self, name: &str) -> Result<InstanceJson, InstanceJsonProblem> {
        let folder = self.data_path.strip_suffix('/').unwrap_or(&self.data_path);
        let slots = self.data_slots.into_iter();
        let files: Vec<_> = slots.map(|slot| slot.filename).collect();
        for listed in files.iter().map(String::as_str).chain([folder]) {
            if !plain_name(listed) {
                return Err(InstanceJsonProblem::NotPlain(listed.into()));
            }
        }
        if files.is_empty() {
            return Err(InstanceJsonProblem::NoFiles);
        }
        Ok(InstanceJson {
            name: name.into(),
            folder: folder.into(),
            files,
        })
    }
}

/// The name of the instance JSON in `file`, without `.json`, or `None` when `file` isn't one:
/// another kind of file, or one whose name starts with `.`, such as the ones a Mac adds.
fn instance_json_name(file: &str) -> Option<&str> {
    let (name, extension) = file.rsplit_once('.')?;
    (!file.starts_with('.') && extension.eq_ignore_ascii_case("json")).then_some(name)
}

impl Card {
    /// The Neo Geo core's instance JSONs, in `Assets/ng/Mazamars312.NeoGeo/`, or `None` when the
    /// core isn't installed. The core can be uninstalled and leave them behind, so they don't show
    /// it's there. The error says why the card can't be checked for the core, or the folder can't
    /// be listed.
    pub fn instance_jsons(&self) -> Result<Option<InstanceJsons>, FileError> {
        // A card that can't be read mustn't pass for one without the core.
        match fs::metadata(self.root.join(CORES).join(NEO_GEO_CORE)) {
            Ok(core) if core.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let folder = self
            .root
            .join(ASSETS)
            .join(NEO_GEO_PLATFORM)
            .join(NEO_GEO_CORE);
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(Some(InstanceJsons::default()));
            }
            Err(error) => return Err(error.into()),
        };
        let mut found = InstanceJsons::default();
        let mut files = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    let rejected = RejectedInstanceJson::Entry(error.into());
                    found.rejected.push(rejected);
                    continue;
                }
            };
            match entry.file_name().into_string() {
                Ok(file) => files.push(file),
                Err(file) => {
                    let file = file.to_string_lossy().into_owned();
                    if instance_json_name(&file).is_some() {
                        found.rejected.push(RejectedInstanceJson::Name(file));
                    }
                }
            }
        }
        files.sort();
        for file in files {
            let Some(name) = instance_json_name(&file) else {
                continue;
            };
            let instance = read_json(&folder.join(&file))
                // Listed a moment ago, so one that's gone is a problem with the card.
                .and_then(|read| read.ok_or(FileError::Io(IoProblem::NotFound)))
                .map_err(InstanceJsonProblem::Unreadable)
                .and_then(|read: InstanceFile| read.instance.checked(name));
            match instance {
                Ok(instance) => found.usable.push(instance),
                Err(problem) => {
                    let rejected = RejectedInstanceJson::File { file, problem };
                    found.rejected.push(rejected);
                }
            }
        }
        Ok(Some(found))
    }
}

/// `usable` as the Neo Geo core's instance JSONs.
#[cfg(test)]
pub fn test_instance_jsons(usable: Vec<InstanceJson>) -> InstanceJsons {
    InstanceJsons {
        usable,
        rejected: Vec::new(),
    }
}

/// Where a managed file is, and where it's moved to.
#[derive(Clone, Debug, PartialEq)]
pub struct FileMove {
    pub from: AssetPath,
    pub to: AssetPath,
}

/// The folder holding the Neo Geo games' own folders, from the card's root.
pub const SETS_FOLDER: &str = "Assets/ng/common/";

impl Card {
    /// Moves the managed files of a Neo Geo game, whose folder RomM renamed, as `moves` says,
    /// never replacing anything there: that's `IoProblem::Exists`.
    /// When one can't be moved, those moved before it are moved back, and the error says at which
    /// new path, and why. The folder left goes when that empties it, as it does when a stopped sync
    /// moved the last files in it, which are among `already_moved`.
    pub fn rename_set(
        &self,
        moves: &[FileMove],
        already_moved: &[FileMove],
    ) -> Result<(), (String, FileError)> {
        for (index, FileMove { from, to }) in moves.iter().enumerate() {
            let moved = fs::create_dir_all(self.root.join(to.folder()))
                .map_err(FileError::from)
                .and_then(|()| self.rename_managed(from, to));
            if let Err(error) = moved {
                for FileMove { from, to } in &moves[..index] {
                    // One that can't be moved back is gone from its recorded path, so the next sync
                    // copies it again.
                    let _ = self.rename_managed(to, from);
                }
                self.delete_empty_set_folder(to.as_str());
                return Err((to.as_str().into(), error));
            }
        }
        for FileMove { from, .. } in moves.iter().chain(already_moved) {
            self.delete_empty_set_folder(from.as_str());
        }
        Ok(())
    }

    /// Deletes the folder of the Neo Geo game one of whose managed files was at `path`, when that
    /// file's going left it empty (Architecture §9.6, step 5). A folder holding anything else
    /// stays, as does any that isn't a game's own in `Assets/ng/common/`. One that can't be deleted
    /// stays too: an empty folder does no harm.
    pub fn delete_empty_set_folder(&self, path: &str) {
        let folder = path.rsplit_once('/').map(|(folder, _)| folder);
        let set = folder.and_then(|folder| folder.strip_prefix(SETS_FOLDER));
        if let (Some(folder), Some(set)) = (folder, set)
            && in_assets(path)
            && !set.contains('/')
        {
            // Never deletes a folder that isn't empty.
            let _ = fs::remove_dir(self.root.join(folder));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{FormatProblem, test_card, test_json};
    use extism_pdk::json::{Value, json};
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    /// Where the instance JSON `file` is on the test card at `root`.
    fn path(root: &TempDir, file: &str) -> PathBuf {
        let folder = root.path().join("Assets/ng/Mazamars312.NeoGeo");
        folder.join(file)
    }

    /// A test card with the Neo Geo core and `instance_jsons`, by file name.
    fn neo_geo_card(instance_jsons: &[(&str, Value)]) -> TempDir {
        let root = test_card();
        fs::create_dir(root.path().join("Cores/Mazamars312.NeoGeo")).unwrap();
        for (file, value) in instance_jsons {
            test_json::write(&path(&root, file), value);
        }
        root
    }

    /// An instance JSON as the core writes them, loading `files` from `folder`.
    fn instance_json(folder: &str, files: &[&str]) -> Value {
        let slots: Vec<_> = (3..)
            .zip(files)
            .map(|(id, file)| json!({"id": id, "filename": file}))
            .collect();
        json!({"instance": {
            "magic": "APF_VER_1",
            "variant_select": {"id": 777, "select": false},
            "data_path": folder,
            "data_slots": slots,
            "memory_writes": [{"address": "0xf0000024", "data": "0x00000000"}],
        }})
    }

    fn read(root: &Path) -> InstanceJsons {
        Card::new(root).instance_jsons().unwrap().unwrap()
    }

    /// Why the one instance JSON on a card, `value`, is left out.
    fn problem(value: Value) -> InstanceJsonProblem {
        let root = neo_geo_card(&[("Game.json", value)]);
        let mut found = read(root.path());
        assert_eq!(found.usable, []);
        match found.rejected.pop().unwrap() {
            RejectedInstanceJson::File { file, problem } if file == "Game.json" => problem,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_instance_json_gives_its_games_name_folder_and_files() {
        let files = ["srom", "prom", "crom0", "m1rom", "vroma0", "prom1"];
        let garou = "Garou - Mark of the Wolves";
        let root = neo_geo_card(&[(&format!("{garou}.json"), instance_json("garou", &files))]);
        let found = read(root.path());
        let expected = InstanceJson {
            name: garou.into(),
            folder: "garou".into(),
            files: files.map(String::from).into(),
        };
        assert_eq!(found.for_folder("garou"), Some(&expected));
        assert_eq!(found.for_folder("mslug2"), None);
        assert_eq!(found.rejected, []);
    }

    #[test]
    fn a_games_folder_matches_whatever_its_capitals_or_a_slash_at_its_end() {
        let root = neo_geo_card(&[("Metal Slug 2.json", instance_json("mslug2/", &["prom"]))]);
        let found = read(root.path());
        assert_eq!(found.for_folder("MSLUG2").unwrap().folder, "mslug2");
    }

    #[test]
    fn a_broken_instance_json_is_left_out_and_the_others_read() {
        let root = neo_geo_card(&[("Metal Slug 2.json", instance_json("mslug2", &["prom"]))]);
        test_json::write_text(&path(&root, "Broken.json"), "{");
        let found = read(root.path());
        assert!(found.for_folder("mslug2").is_some());
        let ends_early = FileError::Format {
            problem: FormatProblem::EndsEarly,
            line: 1,
            column: 1,
        };
        assert_eq!(
            found.rejected,
            [RejectedInstanceJson::File {
                file: "Broken.json".into(),
                problem: InstanceJsonProblem::Unreadable(ends_early),
            }]
        );
    }

    #[test]
    fn json_that_isnt_an_instance_json_is_left_out() {
        let missing = |value: Value| match problem(value) {
            InstanceJsonProblem::Unreadable(FileError::Format { problem, .. }) => problem,
            other => panic!("{other:?}"),
        };
        let field = |name: &str| FormatProblem::Missing(name.into());
        assert_eq!(missing(json!({"data": {}})), field("instance"));
        assert_eq!(
            missing(json!({"instance": {"data_slots": []}})),
            field("instance.data_path")
        );
        assert_eq!(
            missing(json!({"instance": {"data_path": "mslug2"}})),
            field("instance.data_slots")
        );
        let no_file = json!({"instance": {"data_path": "mslug2", "data_slots": [{"id": 3}]}});
        assert_eq!(missing(no_file), field("instance.data_slots[0].filename"));
    }

    #[test]
    fn names_that_arent_plain_ones_the_card_can_hold_leave_an_instance_json_out() {
        for name in ["", ".", "..", "../common", "a/b", "a\\b", "/a", "a:b"] {
            let not_plain = InstanceJsonProblem::NotPlain(name.into());
            assert_eq!(problem(instance_json(name, &["prom"])), not_plain, "{name}");
            let file = instance_json("mslug2", &["prom", name]);
            assert_eq!(problem(file), not_plain, "{name}");
        }
    }

    #[test]
    fn an_instance_json_naming_no_files_is_left_out() {
        let none = problem(instance_json("mslug2", &[]));
        assert_eq!(none, InstanceJsonProblem::NoFiles);
    }

    #[test]
    fn only_json_files_directly_in_the_cores_folder_are_read() {
        let root = neo_geo_card(&[
            ("Metal Slug 2.JSON", instance_json("mslug2", &["prom"])),
            ("more/Metal Slug 3.json", instance_json("mslug3", &["prom"])),
        ]);
        for file in ["._Metal Slug 2.json", "readme.txt", "json"] {
            test_json::write_text(&path(&root, file), "not JSON");
        }
        let found = read(root.path());
        assert_eq!(found.for_folder("mslug2").unwrap().name, "Metal Slug 2");
        assert_eq!(found.for_folder("mslug3"), None);
        assert_eq!(found.rejected, []);
    }

    #[test]
    fn without_the_core_there_are_none_even_when_its_instance_jsons_are_left() {
        let root = neo_geo_card(&[("Metal Slug 2.json", instance_json("mslug2", &["prom"]))]);
        let cores = root.path().join(CORES);
        let other = cores.join("uniplexed.NeoMillie");
        fs::rename(cores.join(NEO_GEO_CORE), other).unwrap();
        assert_eq!(Card::new(root.path()).instance_jsons(), Ok(None));
    }

    #[test]
    fn a_core_without_its_assets_folder_has_no_instance_jsons() {
        let root = neo_geo_card(&[]);
        assert_eq!(read(root.path()), InstanceJsons::default());
    }

    #[test]
    fn an_instance_json_folder_that_cant_be_listed_is_reported() {
        let root = neo_geo_card(&[]);
        test_json::write_text(&path(&root, "").with_file_name(NEO_GEO_CORE), "a file");
        let listed = Card::new(root.path()).instance_jsons();
        assert!(matches!(listed, Err(FileError::Io(_))), "{listed:?}");
    }

    #[test]
    fn a_card_that_cant_be_checked_for_the_core_doesnt_pass_for_one_without_it() {
        let root = test_card();
        let cores = root.path().join(CORES);
        fs::remove_dir(&cores).unwrap();
        fs::write(&cores, "a file").unwrap();
        let read = Card::new(root.path()).instance_jsons();
        assert!(matches!(read, Err(FileError::Io(_))), "{read:?}");
    }

    #[test]
    fn a_file_in_place_of_the_cores_folder_isnt_the_core() {
        let root = test_card();
        fs::write(root.path().join(CORES).join(NEO_GEO_CORE), "a file").unwrap();
        assert_eq!(Card::new(root.path()).instance_jsons(), Ok(None));
    }

    #[test]
    fn a_set_that_cant_all_be_moved_goes_back_to_its_folder() {
        let root = crate::card::test_card();
        let card = Card::new(root.path());
        let path = |folder: &str, name: &str| {
            AssetPath::new(&format!("{SETS_FOLDER}{folder}/{name}")).unwrap()
        };
        for file in [
            path("old", "prom"),
            path("old", "crom0"),
            path("new", "crom0"),
        ] {
            card.write_game(file.as_str(), &b"x"[..], 1).unwrap();
        }
        let moves = ["prom", "crom0"].map(|name| FileMove {
            from: path("old", name),
            to: path("new", name),
        });
        let exists = FileError::Io(IoProblem::Exists);
        let blocked = path("new", "crom0").as_str().to_string();
        assert_eq!(card.rename_set(&moves, &[]), Err((blocked, exists)));
        assert!(card.has(path("old", "prom").as_str()));
        assert!(!card.has(path("new", "prom").as_str()));
    }
}
