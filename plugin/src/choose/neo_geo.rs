//! Choosing the files of Neo Geo games: Darksoft sets, which the Neo Geo core loads from a folder
//! through its instance JSONs. See Architecture.md, section 9.6.

use std::collections::HashMap;

use super::{Choice, RommFile, Skip, Unpack, base_name, is_zip};
use crate::card::{
    InstanceJsons, NEO_GEO_CORE, NEO_GEO_PLATFORM, SETS_FOLDER, file_name, same_path,
    without_extension,
};
use crate::romm::{Game, GameFile};

/// A Darksoft set's files, chosen to go on the Pocket.
#[derive(Clone, Debug, PartialEq)]
pub struct SetChoice {
    /// Where the game's folder is, from the card's root: `Assets/ng/common/mslug2`.
    pub folder_path: String,
    /// Where the instance JSON the core loads it with is, from the card's root.
    pub instance_json: String,
    /// The files the core loads, each going into the folder.
    pub files: Vec<Choice>,
}

impl SetChoice {
    /// Whether it's in a zip RomM didn't list the contents of, so it may not be a Darksoft set.
    fn is_unlisted(&self) -> bool {
        let mut files = self.files.iter();
        files.any(|file| matches!(file.unpack, Unpack::UnlistedNamed(_)))
    }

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
/// none. With `unzip_unlisted`, a zip RomM didn't list the contents of is chosen too, to look inside
/// once downloaded. Of two games with the same folder, as the card compares names, the first keeps
/// it, except that such a zip, which may not be a Darksoft set, gives way to a game that's known to be
/// one.
pub fn choose_sets<'a>(
    games: impl IntoIterator<Item = &'a Game>,
    instance_jsons: Result<&InstanceJsons, NoInstanceJsons>,
    unzip_unlisted: bool,
) -> Vec<Result<SetChoice, Skip>> {
    let mut chosen = Vec::new();
    for game in games {
        chosen.push((game, choose_set(game, instance_jsons, unzip_unlisted)));
    }
    let mut claimed = HashMap::<String, String>::new();
    for unlisted in [false, true] {
        for (game, chosen) in &mut chosen {
            let Ok(choice) = chosen else { continue };
            if choice.is_unlisted() != unlisted {
                continue;
            }
            let claim = choice.folder_path.to_lowercase();
            if let Some(first) = claimed.get(&claim) {
                *chosen = Err(Skip::SamePath(first.clone()));
            } else {
                claimed.insert(claim, game.log_name());
            }
        }
    }
    chosen.into_iter().map(|(_, chosen)| chosen).collect()
}

/// The files of `game` the core loads and where they go, or why it's skipped.
fn choose_set(
    game: &Game,
    instance_jsons: Result<&InstanceJsons, NoInstanceJsons>,
    unzip_unlisted: bool,
) -> Result<SetChoice, Skip> {
    if game.is_physical {
        return Err(Skip::Physical);
    }
    if game.missing_from_fs {
        return Err(Skip::Missing);
    }
    let instance_jsons = instance_jsons?;
    let set = match game.has_multiple_files {
        true => Set::Folder(game),
        false => zipped_set(game, unzip_unlisted)?,
    };
    let folder = match &set {
        Set::Folder(game) => game.fs_name.as_deref().ok_or(Skip::NotDarksoft)?,
        Set::Zip(zip) => without_extension(&zip.file_name),
    };
    // An instance JSON only holds names the card can hold, so a folder or file matching one's is
    // safe to write.
    let instance_json = instance_jsons
        .for_folder(folder)
        .ok_or_else(|| Skip::NoInstanceJson(folder.into()))?;
    let folder_path = format!("{SETS_FOLDER}{folder}");
    let mut files = Vec::new();
    let mut lacking = Vec::new();
    for needed in &instance_json.files {
        match set.file(needed) {
            Some((name, file, unpack)) => files.push(Choice {
                platform: NEO_GEO_PLATFORM,
                path: format!("{folder_path}/{name}"),
                file: RommFile::from(file),
                unpack,
            }),
            None => lacking.push(needed.clone()),
        }
    }
    // A MAME zip can have the name of a folder the core loads.
    if files.is_empty() && matches!(set, Set::Zip(_)) {
        return Err(Skip::NotDarksoft);
    }
    if !lacking.is_empty() {
        return Err(Skip::SetLacksFiles(lacking));
    }
    let name = &instance_json.name;
    Ok(SetChoice {
        folder_path,
        instance_json: format!("Assets/{NEO_GEO_PLATFORM}/{NEO_GEO_CORE}/{name}.json"),
        files,
    })
}

/// Where RomM has a game's files.
enum Set<'a> {
    /// In the game's folder.
    Folder(&'a Game),
    /// In this zip, named after the folder.
    Zip(&'a GameFile),
}

impl<'a> Set<'a> {
    /// Its file `needed`, as the card compares names: its name, RomM's file to download, and how
    /// that becomes it. One in a zip RomM didn't list is taken to be there.
    fn file(&self, needed: &'a str) -> Option<(&'a str, &'a GameFile, Unpack)> {
        match self {
            // A file in a folder inside the set's isn't one the core loads.
            Set::Folder(game) => {
                let mut files = game.files.iter();
                let file = files.find(|file| {
                    file.is_top_level && file.is_game() && same_path(&file.file_name, needed)
                })?;
                Some((&file.file_name, file, Unpack::No))
            }
            Set::Zip(zip) => {
                let Some(members) = &zip.archive_members else {
                    return Some((needed, zip, Unpack::UnlistedNamed(needed.into())));
                };
                let mut members = members.iter();
                let member = members.find(|member| same_path(base_name(&member.name), needed))?;
                Some((base_name(&member.name), zip, Unpack::Listed(member.clone())))
            }
        }
    }
}

/// The zip that `game`, which is one file, is in, or why it's skipped.
fn zipped_set(game: &Game, unzip_unlisted: bool) -> Result<Set<'_>, Skip> {
    let mut files = game.files.iter();
    let zip = files
        .find(|file| file.is_game() && is_zip(&file.file_name))
        .ok_or(Skip::NotDarksoft)?;
    match zip.archive_members.is_some() || unzip_unlisted {
        true => Ok(Set::Zip(zip)),
        false => Err(Skip::ZipNotListed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{InstanceJson, test_instance_jsons};
    use crate::romm::ArchiveMember;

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
        choose_sets([game], Ok(&instance_jsons()), false).remove(0)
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
        zip.files[0].archive_members = Some(vec![member("241-p1.p1"), member("241-c1.c1")]);
        assert_eq!(choose_one(&zip), Err(Skip::NotDarksoft));
        // Nor is another kind of file.
        let mut other = set("Metal Slug 2", "mslug2.neo", &["mslug2.neo"]);
        other.has_multiple_files = false;
        assert_eq!(choose_one(&other), Err(Skip::NotDarksoft));
    }

    fn member(name: &str) -> ArchiveMember {
        ArchiveMember {
            name: name.into(),
            size: 4096,
            md5_hash: Some("0123456789abcdef0123456789abcdef".into()),
        }
    }

    #[test]
    fn a_zipped_sets_files_go_to_the_folder_named_after_the_zip() {
        let mut zip = set("Metal Slug 2", "mslug2.zip", &["mslug2.zip"]);
        zip.has_multiple_files = false;
        let members = FILES.map(|name| member(&format!("mslug2/{name}")));
        zip.files[0].archive_members = Some(members.to_vec());
        let chosen = choose_one(&zip).unwrap();
        assert_eq!(chosen.folder_path, "Assets/ng/common/mslug2");
        assert_eq!(chosen.files.len(), FILES.len());
        assert_eq!(chosen.files[1].path, "Assets/ng/common/mslug2/prom");
        assert_eq!(chosen.files[1].file.name, "mslug2.zip");
        assert_eq!(chosen.files[1].unpack, Unpack::Listed(members[1].clone()));
        // One lacking a file the core loads is skipped, naming it.
        zip.files[0].archive_members = Some(members[1..].to_vec());
        let lacks_srom = Err(Skip::SetLacksFiles(vec!["srom".into()]));
        assert_eq!(choose_one(&zip), lacks_srom);
    }

    #[test]
    fn a_zip_romm_didnt_list_is_chosen_only_when_theyre_looked_inside() {
        let mut zip = set("Metal Slug 2", "mslug2.zip", &["mslug2.zip"]);
        zip.has_multiple_files = false;
        assert_eq!(choose_one(&zip), Err(Skip::ZipNotListed));
        let chosen = choose_sets([&zip], Ok(&instance_jsons()), true).remove(0);
        let chosen = chosen.unwrap();
        assert_eq!(chosen.files[1].path, "Assets/ng/common/mslug2/prom");
        assert_eq!(chosen.files[1].unpack, Unpack::UnlistedNamed("prom".into()));
        // It may be a MAME zip, so it never takes the folder from a Darksoft set, even one after it.
        let folder = set("Metal Slug 2", "mslug2", &FILES);
        let chosen = choose_sets([&zip, &folder], Ok(&instance_jsons()), true);
        assert_eq!(
            chosen[0],
            Err(Skip::SamePath("Metal Slug 2 (mslug2)".into()))
        );
        assert!(chosen[1].is_ok());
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
        let chosen = choose_sets([&mslug2], Err(NoInstanceJsons::NoCore), false);
        assert_eq!(chosen, [Err(Skip::NoNeoGeoCore)]);
    }

    #[test]
    fn a_core_that_cant_be_read_isnt_said_to_lack_a_sets_instance_json() {
        let mslug2 = set("Metal Slug 2", "mslug2", &FILES);
        let chosen = choose_sets([&mslug2], Err(NoInstanceJsons::Unread), false);
        assert_eq!(chosen, [Err(Skip::NeoGeoCoreUnread)]);
    }

    #[test]
    fn physical_and_missing_games_are_skipped_first() {
        let mut physical = set("Metal Slug 2", "mslug2", &[]);
        physical.is_physical = true;
        let mut missing = set("Metal Slug 2", "mslug2", &FILES);
        missing.missing_from_fs = true;
        assert_eq!(
            choose_sets([&physical, &missing], Err(NoInstanceJsons::NoCore), false),
            [Err(Skip::Physical), Err(Skip::Missing)]
        );
    }

    #[test]
    fn of_two_sets_with_the_same_folder_the_first_keeps_it() {
        let first = set("Metal Slug 2", "mslug2", &FILES);
        let second = set("Metal Slug 2 (again)", "MSLUG2", &FILES);
        let lacking = set("Metal Slug 2 (bad)", "mslug2", &[]);
        let chosen = choose_sets([&lacking, &first, &second], Ok(&instance_jsons()), false);
        // A set that's skipped doesn't take the folder.
        assert!(matches!(chosen[0], Err(Skip::SetLacksFiles(_))));
        assert!(chosen[1].is_ok());
        let same_path = Skip::SamePath("Metal Slug 2 (mslug2)".into());
        assert_eq!(chosen[2], Err(same_path));
    }
}
