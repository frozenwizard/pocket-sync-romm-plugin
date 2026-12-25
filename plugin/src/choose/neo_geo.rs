//! Choosing the files of Neo Geo games: Darksoft sets, which the Neo Geo core loads from a folder
//! through its instance JSONs. See Architecture.md, section 9.6.

use std::collections::HashMap;

use super::{Choice, RommFile, Skip, Unpack};
use crate::card::{InstanceJsons, NEO_GEO_PLATFORM, SETS_FOLDER, file_name, same_path};
use crate::romm::Game;

/// A Darksoft set's files, chosen to go on the Pocket.
#[derive(Debug, PartialEq)]
pub struct SetChoice {
    /// Where the game's folder is, from the card's root: `Assets/ng/common/mslug2`.
    pub folder_path: String,
    /// The files the core loads, each going into the folder.
    pub files: Vec<Choice>,
}

impl SetChoice {
    /// The file that goes into its folder as `name`, if one does.
    pub fn file_named(&self, name: &str) -> Option<&Choice> {
        let mut files = self.files.iter();
        files.find(|file| same_path(file_name(&file.path), name))
    }
}

/// Why there are no instance JSONs to choose Neo Geo games' files by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoInstanceJsons {
    /// The Neo Geo core isn't installed.
    NoCore,
    /// The card can't be checked for the core, or the core's folder can't be listed, so which games
    /// it plays isn't known.
    Unread,
}

impl From<NoInstanceJsons> for Skip {
    fn from(why: NoInstanceJsons) -> Self {
        match why {
            NoInstanceJsons::NoCore => Skip::NoNeoGeoCore,
            NoInstanceJsons::Unread => Skip::NeoGeoCoreUnread,
        }
    }
}

/// Each of `games`' files and where they go on the Pocket, or why it's skipped, in the order of
/// `games`, which are all Neo Geo games. `instance_jsons` are the Neo Geo core's, or why there are
/// none. Of two games with the same folder, as the card compares names, the first keeps it.
pub fn choose_sets<'a>(
    games: impl IntoIterator<Item = &'a Game>,
    instance_jsons: Result<&InstanceJsons, NoInstanceJsons>,
) -> Vec<Result<SetChoice, Skip>> {
    let mut claimed = HashMap::<String, String>::new();
    let mut chosen = Vec::new();
    for game in games {
        let choice = choose_set(game, instance_jsons).and_then(|choice| {
            let claim = choice.folder_path.to_lowercase();
            if let Some(first) = claimed.get(&claim) {
                return Err(Skip::SamePath(first.clone()));
            }
            claimed.insert(claim, game.log_name());
            Ok(choice)
        });
        chosen.push(choice);
    }
    chosen
}

/// The files of `game` the core loads and where they go, or why it's skipped.
fn choose_set(
    game: &Game,
    instance_jsons: Result<&InstanceJsons, NoInstanceJsons>,
) -> Result<SetChoice, Skip> {
    if game.is_physical {
        return Err(Skip::Physical);
    }
    if game.missing_from_fs {
        return Err(Skip::Missing);
    }
    let instance_jsons = instance_jsons?;
    // A game that's one file, such as a MAME zip, isn't a folder of files.
    let folder = game
        .fs_name
        .as_deref()
        .filter(|_| game.has_multiple_files)
        .ok_or(Skip::NotDarksoft)?;
    // An instance JSON only holds names the card can hold, so a folder or file matching one's is
    // safe to write.
    let instance_json = instance_jsons
        .for_folder(folder)
        .ok_or_else(|| Skip::NoInstanceJson(folder.into()))?;
    let folder_path = format!("{SETS_FOLDER}{folder}");
    let mut files = Vec::new();
    let mut lacking = Vec::new();
    for needed in &instance_json.files {
        // A file in a folder inside the set's isn't one the core loads.
        let file = game
            .files
            .iter()
            .find(|file| file.is_top_level && file.is_game() && same_path(&file.file_name, needed));
        match file {
            Some(file) => files.push(Choice {
                platform: NEO_GEO_PLATFORM,
                path: format!("{folder_path}/{}", file.file_name),
                file: RommFile::from(file),
                unpack: Unpack::No,
            }),
            None => lacking.push(needed.clone()),
        }
    }
    if !lacking.is_empty() {
        return Err(Skip::SetLacksFiles(lacking));
    }
    Ok(SetChoice { folder_path, files })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{InstanceJson, test_instance_jsons};
    use crate::romm::GameFile;

    const FILES: [&str; 5] = ["srom", "prom", "crom0", "m1rom", "vroma0"];

    fn instance_json(name: &str, folder: &str, files: &[&str]) -> InstanceJson {
        InstanceJson {
            name: name.into(),
            folder: folder.into(),
            files: files.iter().map(ToString::to_string).collect(),
        }
    }

    /// The core's instance JSONs for `mslug2`, and for `garou`, which needs `prom1` too.
    fn instance_jsons() -> InstanceJsons {
        let garou = [&FILES[..], &["prom1"]].concat();
        test_instance_jsons(vec![
            instance_json("Metal Slug 2", "mslug2", &FILES),
            instance_json("Garou - Mark of the Wolves", "garou", &garou),
        ])
    }

    fn file(id: u64, name: &str) -> GameFile {
        GameFile {
            id,
            file_name: name.into(),
            file_size_bytes: 1024 * id,
            md5_hash: Some(format!("{id:032x}")),
            category: Some("game".into()),
            is_top_level: true,
            archive_members: None,
        }
    }

    /// A Neo Geo game RomM holds as folder `fs_name`, with a file for each of `files`.
    fn set(name: &str, fs_name: &str, files: &[&str]) -> Game {
        Game {
            id: 1,
            name: Some(name.into()),
            system: "neogeoaes".into(),
            is_physical: false,
            missing_from_fs: false,
            platform_id: None,
            platform_fs_slug: None,
            fs_name: Some(fs_name.into()),
            has_multiple_files: true,
            files: (1..).zip(files).map(|(id, name)| file(id, name)).collect(),
        }
    }

    fn choose_one(game: &Game) -> Result<SetChoice, Skip> {
        choose_sets([game], Ok(&instance_jsons())).remove(0)
    }

    #[test]
    fn a_darksoft_sets_files_go_to_its_folder_and_the_rest_stay_behind() {
        let all = ["crom0", "fpga", "m1rom", "prom", "srom", "vroma0"];
        let chosen = choose_one(&set("Metal Slug 2", "mslug2", &all)).unwrap();
        assert_eq!(chosen.folder_path, "Assets/ng/common/mslug2");
        let paths: Vec<_> = chosen.files.iter().map(|file| &file.path[..]).collect();
        assert_eq!(
            paths,
            FILES.map(|name| format!("Assets/ng/common/mslug2/{name}"))
        );
        let prom = &chosen.files[1];
        assert_eq!(
            *prom,
            Choice {
                platform: "ng",
                path: "Assets/ng/common/mslug2/prom".into(),
                file: RommFile {
                    id: 4,
                    name: "prom".into(),
                    size: 4096,
                    md5: Some(format!("{:032x}", 4)),
                },
                unpack: Unpack::No,
            }
        );
    }

    #[test]
    fn names_match_whatever_their_capitals_and_stay_as_romm_has_them() {
        let files = FILES.map(str::to_uppercase);
        let files: Vec<_> = files.iter().map(String::as_str).collect();
        let chosen = choose_one(&set("Metal Slug 2", "MSlug2", &files)).unwrap();
        assert_eq!(chosen.files[0].path, "Assets/ng/common/MSlug2/SROM");
    }

    #[test]
    fn a_set_lacking_files_the_core_loads_is_skipped_naming_them() {
        let garou = set("Garou", "garou", &["srom", "prom", "crom0", "vroma0"]);
        let lacking = vec!["m1rom".to_string(), "prom1".into()];
        assert_eq!(choose_one(&garou), Err(Skip::SetLacksFiles(lacking)));
    }

    #[test]
    fn a_file_in_a_folder_inside_the_set_or_that_isnt_the_games_doesnt_count() {
        let lacks_prom = Err(Skip::SetLacksFiles(vec!["prom".into()]));
        let mut nested = set("Metal Slug 2", "mslug2", &FILES);
        nested.files[1].is_top_level = false;
        assert_eq!(choose_one(&nested), lacks_prom);
        let mut patch = set("Metal Slug 2", "mslug2", &FILES);
        patch.files[1].category = Some("patch".into());
        assert_eq!(choose_one(&patch), lacks_prom);
    }

    #[test]
    fn a_mame_zip_isnt_a_darksoft_set() {
        let mut zip = set("Metal Slug 2", "mslug2.zip", &["mslug2.zip"]);
        zip.has_multiple_files = false;
        assert_eq!(choose_one(&zip), Err(Skip::NotDarksoft));
    }

    #[test]
    fn a_set_the_core_has_no_instance_json_for_is_skipped() {
        let xevious = set("Xevious", "xevious", &FILES);
        let skip = Skip::NoInstanceJson("xevious".into());
        assert_eq!(choose_one(&xevious), Err(skip));
    }

    #[test]
    fn without_the_core_a_set_is_skipped() {
        let mslug2 = set("Metal Slug 2", "mslug2", &FILES);
        let chosen = choose_sets([&mslug2], Err(NoInstanceJsons::NoCore));
        assert_eq!(chosen, [Err(Skip::NoNeoGeoCore)]);
    }

    #[test]
    fn a_core_that_cant_be_read_isnt_said_to_lack_a_sets_instance_json() {
        let mslug2 = set("Metal Slug 2", "mslug2", &FILES);
        let chosen = choose_sets([&mslug2], Err(NoInstanceJsons::Unread));
        assert_eq!(chosen, [Err(Skip::NeoGeoCoreUnread)]);
    }

    #[test]
    fn physical_and_missing_games_are_skipped_first() {
        let mut physical = set("Metal Slug 2", "mslug2", &[]);
        physical.is_physical = true;
        let mut missing = set("Metal Slug 2", "mslug2", &FILES);
        missing.missing_from_fs = true;
        assert_eq!(
            choose_sets([&physical, &missing], Err(NoInstanceJsons::NoCore)),
            [Err(Skip::Physical), Err(Skip::Missing)]
        );
    }

    #[test]
    fn of_two_sets_with_the_same_folder_the_first_keeps_it() {
        let first = set("Metal Slug 2", "mslug2", &FILES);
        let second = set("Metal Slug 2 (again)", "MSLUG2", &FILES);
        let lacking = set("Metal Slug 2 (bad)", "mslug2", &[]);
        let chosen = choose_sets([&lacking, &first, &second], Ok(&instance_jsons()));
        // A set that's skipped doesn't take the folder.
        assert!(matches!(chosen[0], Err(Skip::SetLacksFiles(_))));
        assert!(chosen[1].is_ok());
        let same_path = Skip::SamePath("Metal Slug 2 (mslug2)".into());
        assert_eq!(chosen[2], Err(same_path));
    }
}
