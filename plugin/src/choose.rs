//! Choosing each game's file, and where it goes on the Pocket. See Architecture.md, section 9.2.

use std::collections::HashMap;

use crate::card::{self, NOT_ON_CARD};
use crate::hash::Fingerprint;
use crate::manifest::{FileRecord, Source};
use crate::platforms::{NoTarget, Platforms};
use crate::romm::{ArchiveMember, Game, GameFile};

pub mod neo_geo;

/// RomM's own region order, used when its config can't be read.
pub const ROMM_REGION_ORDER: [&str; 5] = ["us", "wor", "ss", "eu", "jp"];

/// A region RomM reads from file names: its short code in a file name (`(U)`), its name (`(USA)`),
/// and its code in RomM's region order (`us`).
struct Region {
    short: &'static str,
    name: &'static str,
    code: &'static str,
}

const fn region(short: &'static str, name: &'static str, code: &'static str) -> Region {
    Region { short, name, code }
}

/// RomM's regions, from its `REGIONS` and `REGION_NAME_TO_PROVIDER_SHORTCODE`, leaving out those
/// with no code in its region order (Public Domain, Unknown, Unlicensed).
const REGIONS: &[Region] = &[
    region("A", "Australia", "au"),
    region("AS", "Asia", "asi"),
    region("B", "Brazil", "br"),
    region("C", "Canada", "ca"),
    region("CH", "China", "cn"),
    region("E", "Europe", "eu"),
    region("F", "France", "fr"),
    region("FN", "Finland", "fi"),
    region("G", "Germany", "de"),
    region("GR", "Greece", "gr"),
    region("H", "Holland", "nl"),
    region("HK", "Hong Kong", "hk"),
    region("I", "Italy", "it"),
    region("J", "Japan", "jp"),
    region("K", "Korea", "kr"),
    region("NL", "Netherlands", "nl"),
    region("NO", "Norway", "no"),
    region("R", "Russia", "ru"),
    region("S", "Spain", "sp"),
    region("SW", "Sweden", "se"),
    region("T", "Taiwan", "tw"),
    region("U", "USA", "us"),
    region("UK", "England", "uk"),
    region("W", "World", "wor"),
];

/// RomM's language codes (`LANGUAGES`). RomM reads a tag that is one, with its exact capitals, as a
/// language before trying it as a region: `(Nl)` is Dutch, where `(NL)` and `(nl)` are the
/// Netherlands.
const LANGUAGE_CODES: &[&str] = &[
    "Ar", "Da", "De", "El", "En", "Es", "Fi", "Fr", "It", "Ja", "Ko", "Nl", "No", "Pl", "Pt",
    "Pt-BR", "Ru", "Sr", "Sv", "Zh", "nolang",
];

/// A game's file, chosen to go on the Pocket.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The Pocket platform it's copied for.
    pub platform: &'static str,
    /// Where it goes, from the card's root: `Assets/<platform>/common/<name>`.
    pub path: String,
    /// RomM's file to download.
    pub file: RommFile,
    /// How RomM's file becomes the one on the Pocket.
    pub unpack: Unpack,
}

/// How RomM's file becomes the one on the Pocket.
#[derive(Clone, Debug, PartialEq)]
pub enum Unpack {
    /// It's copied as it is.
    No,
    /// The file RomM listed inside its zip is taken out, when the core doesn't take zips.
    Listed(ArchiveMember),
    /// RomM didn't list what's in its zip, so once the zip is downloaded, the file with this name,
    /// in any folder inside it, is taken out: a Neo Geo game's, whose names are known.
    UnlistedNamed(String),
    /// RomM didn't list what's in its zip, so once the zip is downloaded, the one file in it with
    /// one of `extensions` is taken out, RomM's `region_order` picking between several. It's named
    /// after the zip: `stem` is its path without the extension, which comes from the file. The
    /// choice's path, used until then, has the first of `extensions`.
    UnlistedByExtension {
        extensions: Vec<String>,
        stem: String,
        region_order: Vec<String>,
    },
}

/// RomM's file a game's copy comes from: what the download asks for and checks.
#[derive(Clone, Debug, PartialEq)]
pub struct RommFile {
    pub id: u64,
    pub name: String,
    pub size: u64,
    /// `None` when RomM has no hash for it. For a zip, RomM's hash is over the files inside, or
    /// only the biggest, not the zip itself, so it can't check a downloaded zip: only its size can.
    pub md5: Option<String>,
}

impl Choice {
    /// The size and MD5 of the file it puts on the card, when RomM gives them: RomM's file's own,
    /// or those of the file RomM listed inside its zip. A zip copied as it is has none, since
    /// RomM's hash for a zip isn't the zip's own, nor does one RomM didn't list, whose hash may be
    /// another file's inside.
    pub fn fingerprint(&self) -> Option<Fingerprint> {
        match &self.unpack {
            Unpack::No => self.file.fingerprint(),
            Unpack::Listed(member) => member.fingerprint(),
            _ => None,
        }
    }

    /// Whether RomM's file can change without its hash changing: RomM's hash for a zip in a game's
    /// own folder covers only the biggest file inside. For a zip it listed, it covers them all.
    pub fn hash_may_miss_a_change(&self) -> bool {
        self.file.is_zip() && !matches!(self.unpack, Unpack::Listed(_))
    }

    /// The name it goes on the card with. A Neo Geo game's files may all come out of one RomM file.
    pub fn name(&self) -> &str {
        card::file_name(&self.path)
    }

    /// What the file it puts on the card is, for the manifest.
    pub fn source(&self) -> Source {
        match self.unpack {
            Unpack::No => Source::File,
            _ => Source::ZipMember,
        }
    }

    /// The same choice, going to `folder` instead: the folder a game already on the Pocket is in.
    /// A game stays there even when a core that comes first for its system was installed since,
    /// which would put it in another platform's folder now (Architecture §9.5, step 1).
    pub fn in_folder(mut self, folder: &str) -> Choice {
        let moved = |path: &str| format!("{folder}/{}", card::file_name(path));
        self.path = moved(&self.path);
        if let Unpack::UnlistedByExtension { stem, .. } = &mut self.unpack {
            *stem = moved(stem);
        }
        self
    }
}

impl From<&GameFile> for RommFile {
    fn from(file: &GameFile) -> Self {
        RommFile {
            id: file.id,
            name: file.file_name.clone(),
            size: file.file_size_bytes,
            md5: file.md5_hash.clone(),
        }
    }
}

impl RommFile {
    /// Its size and MD5, when RomM gives them. `None` for a zip, whose hash in RomM isn't the zip's
    /// own.
    fn fingerprint(&self) -> Option<Fingerprint> {
        let md5 = self.md5.clone().filter(|_| !self.is_zip())?;
        Some(Fingerprint {
            size: self.size,
            md5,
        })
    }

    /// Whether it's a zip, whose hash in RomM isn't the zip's own.
    pub fn is_zip(&self) -> bool {
        is_zip(&self.name)
    }
}

/// Why a game doesn't go on the Pocket.
#[derive(Debug, PartialEq)]
pub enum Skip {
    /// It's a physical game, with no file in RomM.
    Physical,
    /// RomM's last scan couldn't find its file.
    Missing,
    /// The plugin doesn't sync its RomM system.
    NotSynced,
    /// No core on the Pocket plays its platform, which this holds.
    NoCore(&'static str),
    /// None of its files has an extension the platform's games take, which this holds.
    NoFile(Vec<String>),
    /// Its file is a zip RomM didn't list the contents of (Architecture §9.2, step 4, says when).
    ZipNotListed,
    /// Several of its files could be the game, and RomM's region order doesn't pick one. Holds
    /// their names.
    SeveralFiles(Vec<String>),
    /// Its file's name has nothing left once the characters the card can't hold are replaced.
    UnusableName,
    /// An earlier game, whose name this holds, already goes to the same path.
    SamePath(String),
    /// It's a Neo Geo game, and the one Neo Geo core the plugin supports isn't on the Pocket.
    NoNeoGeoCore,
    /// It's a Neo Geo game, and the Neo Geo core's files can't be read, so whether the core plays it
    /// isn't known.
    NeoGeoCoreUnread,
    /// It's a Neo Geo game that isn't in Darksoft's format, such as a MAME zip.
    NotDarksoft,
    /// The Neo Geo core has no instance JSON for its folder, which this holds.
    NoInstanceJson(String),
    /// It's a Neo Geo game without these files, which the core loads.
    SetLacksFiles(Vec<String>),
}

/// A file that could be a game's.
struct Candidate<'a> {
    file: &'a GameFile,
    origin: Origin<'a>,
    /// Its name, without any folder inside the zip.
    name: &'a str,
    /// Its extension, as the platform's cores write it.
    extension: &'a str,
}

impl Candidate<'_> {
    /// The size and MD5 of the file it would put on the card, when RomM gives them.
    fn fingerprint(&self) -> Option<Fingerprint> {
        match self.origin {
            Origin::File => RommFile::from(self.file).fingerprint(),
            Origin::Listed(member) => member.fingerprint(),
            Origin::UnlistedZip => None,
        }
    }
}

/// Where a candidate comes from.
enum Origin<'a> {
    /// RomM's file itself.
    File,
    /// A file RomM listed inside its zip.
    Listed(&'a ArchiveMember),
    /// A zip RomM didn't list, to look inside once downloaded.
    UnlistedZip,
}

/// Each game's file and where it goes on the Pocket, or why it's skipped, in the order of `games`.
/// `region_order` is RomM's, most wanted first. With `unzip_unlisted`, a zip RomM didn't list the
/// contents of can be chosen too, to look inside once downloaded. `recorded` gives the file the
/// manifest records for a game already on the Pocket: while RomM still has it, by its ID or its
/// contents, and the game could use it, it's kept, so a better region added to RomM doesn't
/// replace it (Architecture §9.2, step 5). Of two games that would go to the same path, the first
/// keeps it: the card doesn't tell capitals from small letters, so neither does the check.
pub fn choose<'a>(
    games: &[Game],
    platforms: &Platforms,
    region_order: &[String],
    unzip_unlisted: bool,
    recorded: impl Fn(u64) -> Option<&'a FileRecord>,
) -> Vec<Result<Choice, Skip>> {
    let mut claimed = HashMap::<String, String>::new();
    let mut chosen = Vec::new();
    for game in games {
        let recorded = recorded(game.id);
        let chosen_one = choose_one(game, platforms, region_order, unzip_unlisted, recorded);
        let choice = chosen_one.and_then(|choice| match claimed.get(&choice.path.to_lowercase()) {
            Some(first) => Err(Skip::SamePath(first.clone())),
            None => {
                claimed.insert(choice.path.to_lowercase(), game.log_name());
                Ok(choice)
            }
        });
        chosen.push(choice);
    }
    chosen
}

/// `game`'s file and where it goes, or why it's skipped. `recorded` is the file the manifest
/// records for it, kept while it's one of the candidates.
fn choose_one(
    game: &Game,
    platforms: &Platforms,
    region_order: &[String],
    unzip_unlisted: bool,
    recorded: Option<&FileRecord>,
) -> Result<Choice, Skip> {
    if game.is_physical {
        return Err(Skip::Physical);
    }
    if game.missing_from_fs {
        return Err(Skip::Missing);
    }
    let target = platforms
        .target(&game.system)
        .map_err(|no_target| match no_target {
            NoTarget::NotSynced => Skip::NotSynced,
            NoTarget::NoCore(platform) => Skip::NoCore(platform),
        })?;
    let mut candidates = Vec::new();
    let mut unlisted_zip = false;
    for file in game.files.iter().filter(|file| file.is_game()) {
        if let Some(extension) = accepted_extension(&target.extensions, &file.file_name) {
            let name = &file.file_name;
            candidates.push(Candidate {
                file,
                origin: Origin::File,
                name,
                extension,
            });
        } else if is_zip(&file.file_name) {
            let Some(members) = &file.archive_members else {
                if unzip_unlisted && let Some(extension) = target.extensions.first() {
                    // Named after the zip, with the platform's first extension until the download
                    // shows which file it holds.
                    let name = &file.file_name;
                    candidates.push(Candidate {
                        file,
                        origin: Origin::UnlistedZip,
                        name,
                        extension,
                    });
                } else {
                    unlisted_zip = true;
                }
                continue;
            };
            for member in members {
                let name = base_name(&member.name);
                if let Some(extension) = accepted_extension(&target.extensions, name) {
                    candidates.push(Candidate {
                        file,
                        origin: Origin::Listed(member),
                        name,
                        extension,
                    });
                }
            }
        }
    }
    if let Some(recorded) = recorded {
        narrow(&mut candidates, |candidate| {
            candidate.file.id == recorded.romm_file_id
        });
        // Its zip can hold other games too, such as other regions, or be unpacked in RomM, which
        // gives the files new IDs. The Pocket's save is this one's. Of identical files, any will
        // do.
        let own = Some(recorded.fingerprint());
        let same = |candidate: &Candidate| candidate.fingerprint() == own;
        if let Some(same) = candidates.iter().position(same) {
            candidates = vec![candidates.swap_remove(same)];
        }
    }
    weigh_unlisted_zips(&mut candidates, region_order);
    let candidate = match candidates.len() {
        0 if unlisted_zip => return Err(Skip::ZipNotListed),
        0 => return Err(Skip::NoFile(once_each(target.extensions))),
        1 => candidates.remove(0),
        _ => match most_wanted(&candidates, region_order) {
            Some(index) => candidates.remove(index),
            None => {
                let names = candidates.iter().map(|candidate| candidate.name.into());
                return Err(Skip::SeveralFiles(names.collect()));
            }
        },
    };
    let stem = card_stem(candidate.name).ok_or(Skip::UnusableName)?;
    let stem = format!("Assets/{}/common/{stem}", target.platform);
    let unpack = match candidate.origin {
        Origin::File => Unpack::No,
        Origin::Listed(member) => Unpack::Listed(member.clone()),
        Origin::UnlistedZip => Unpack::UnlistedByExtension {
            extensions: once_each(target.extensions.clone()),
            stem: stem.clone(),
            region_order: region_order.to_vec(),
        },
    };
    Ok(Choice {
        platform: target.platform,
        path: format!("{stem}.{}", candidate.extension),
        file: RommFile::from(candidate.file),
        unpack,
    })
}

/// Leaves out of `candidates` those less likely to be the game than another, when a zip RomM didn't
/// list is one of them (Architecture §9.2, step 4). Such a zip may hold anything, such as a scanned
/// manual, and a file in a folder inside the game's may be a bonus.
fn weigh_unlisted_zips(candidates: &mut Vec<Candidate>, region_order: &[String]) {
    let unlisted = |candidate: &Candidate| matches!(candidate.origin, Origin::UnlistedZip);
    let top_level = |candidate: &Candidate| candidate.file.is_top_level;
    let likely = |candidate: &Candidate| !unlisted(candidate) || top_level(candidate);
    narrow(candidates, likely);
    if candidates.iter().any(|zip| unlisted(zip) && top_level(zip)) {
        candidates.retain(top_level);
    }
    // The region order picks between those left. When it can't, a file that's surely a game wins.
    let known = |candidate: &Candidate| !unlisted(candidate);
    if most_wanted(candidates, region_order).is_none() {
        narrow(candidates, known);
    }
}

/// Leaves only those of `candidates` that `fit`, unless none does.
fn narrow(candidates: &mut Vec<Candidate>, fit: impl Fn(&Candidate) -> bool) {
    if candidates.iter().any(&fit) {
        candidates.retain(fit);
    }
}

/// Which of `candidates` RomM's `region_order` wants most, as `by_region` picks it.
fn most_wanted(candidates: &[Candidate], region_order: &[String]) -> Option<usize> {
    let names = candidates.iter().map(|candidate| candidate.name);
    by_region(names, region_order)
}

/// The extension of file `name` as spelled in `extensions`, a platform's, when it's one of them.
/// The first core's capitalisation wins.
pub fn accepted_extension<'a>(extensions: &'a [String], name: &str) -> Option<&'a str> {
    let extension = extension_of(name);
    extensions
        .iter()
        .find(|accepted| !extension.is_empty() && accepted.eq_ignore_ascii_case(extension))
        .map(String::as_str)
}

/// Whether file `name` is a zip, by its extension.
fn is_zip(name: &str) -> bool {
    extension_of(name).eq_ignore_ascii_case("zip")
}

/// Whether RomM's `file` is a zip whose contents RomM didn't list.
pub fn is_unlisted_zip(file: &GameFile) -> bool {
    is_zip(&file.file_name) && file.archive_members.is_none()
}

/// The extension of file `name`, without its dot, or `""` when it has none.
fn extension_of(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => extension,
        _ => "",
    }
}

/// `name` without the folders before it, for a file inside a zip.
pub fn base_name(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// The name file `name` gets on the card, without its extension: the characters the card can't hold
/// replaced with `_`. `None` when nothing's left of the name.
fn card_stem(name: &str) -> Option<String> {
    let stem = card::without_extension(name);
    let stem: String = stem
        .chars()
        .map(|c| {
            if c.is_control() || NOT_ON_CARD.contains(&c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim();
    (!stem.is_empty() && stem.chars().any(|c| c != '.' && c != '_')).then(|| stem.into())
}

/// The name RomM's file `name`, or a file with it inside a zip, gets on the card, but for how its
/// extension is capitalised. `None` when nothing's left of it.
pub fn card_name(name: &str) -> Option<String> {
    let name = base_name(name);
    Some(format!("{}.{}", card_stem(name)?, extension_of(name)))
}

/// Which of the files named `names` RomM's `region_order` wants most, by the regions in their
/// names. `None` when none names a region in the order, or the best two tie.
pub fn by_region<'a>(
    names: impl Iterator<Item = &'a str>,
    region_order: &[String],
) -> Option<usize> {
    let ranks: Vec<Option<usize>> = names
        .map(|name| {
            regions(name)
                .filter_map(|code| {
                    let wanted = |wanted: &String| wanted.eq_ignore_ascii_case(code);
                    region_order.iter().position(wanted)
                })
                .min()
        })
        .collect();
    let best = ranks.iter().flatten().min()?;
    let mut at_best = ranks
        .iter()
        .enumerate()
        .filter(|(_, rank)| *rank == &Some(*best));
    let (index, _) = at_best.next()?;
    at_best.next().is_none().then_some(index)
}

/// The region codes of the regions file `name` names in its tags, read as RomM's `parse_tags` reads
/// them: `(USA, Europe)`, `[U]`, `(Reg Japan)`, `(NL-NO)`.
fn regions(name: &str) -> impl Iterator<Item = &'static str> + '_ {
    tags(name)
        .into_iter()
        .flat_map(|tag| tag.split(','))
        .flat_map(|tag| tag_regions(tag.trim()))
        .map(|region| region.code)
}

/// The text of each `(…)` and `[…]` tag in `name`, matched as RomM's `\(([^)]+)\)|\[([^]]+)\]` is.
fn tags(name: &str) -> Vec<&str> {
    let mut tags = Vec::new();
    let mut rest = name;
    while let Some(start) = rest.find(['(', '[']) {
        let close = if rest[start..].starts_with('(') {
            ')'
        } else {
            ']'
        };
        let after = &rest[start + 1..];
        match after.find(close) {
            Some(end) if end > 0 => {
                tags.push(&after[..end]);
                rest = &after[end + 1..];
            }
            _ => rest = after,
        }
    }
    tags
}

/// The regions one comma-separated part of a tag names, tried in RomM's order: a region's short
/// code with its exact capitals, then a language's code with its exact capitals (not a region), a
/// region's name or code in any capitals, `Reg <region>`, and `XX-YY` compounds.
fn tag_regions(tag: &str) -> Vec<&'static Region> {
    if let Some(region) = REGIONS.iter().find(|region| region.short == tag) {
        return vec![region];
    }
    if LANGUAGE_CODES.contains(&tag) {
        return Vec::new();
    }
    if let Some(region) = region_named(tag) {
        return vec![region];
    }
    let reg = tag.get(..4).filter(|start| {
        start[..3].eq_ignore_ascii_case("reg") && matches!(start.as_bytes()[3], b' ' | b'-' | b'|')
    });
    if reg.is_some() {
        return region_named(tag[4..].trim()).into_iter().collect();
    }
    compound_regions(tag)
}

/// The regions of a TOSEC-style compound tag such as `NL-NO`: two-letter parts that are all region
/// short codes with their exact capitals, or all regions by name or code in any capitals. Parts
/// that are all language codes are languages, so none.
fn compound_regions(tag: &str) -> Vec<&'static Region> {
    let parts: Vec<&str> = tag.split('-').collect();
    let compound = parts.len() > 1
        && parts
            .iter()
            .all(|part| part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic()));
    if !compound {
        return Vec::new();
    }
    let exact: Option<Vec<_>> = parts
        .iter()
        .map(|part| REGIONS.iter().find(|region| region.short == *part))
        .collect();
    if let Some(regions) = exact {
        return regions;
    }
    if parts.iter().all(|part| LANGUAGE_CODES.contains(part)) {
        return Vec::new();
    }
    parts
        .iter()
        .map(|part| region_named(part))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// The region with name or short code `tag`, in any capitals.
fn region_named(tag: &str) -> Option<&'static Region> {
    REGIONS.iter().find(|region| {
        tag.eq_ignore_ascii_case(region.name) || tag.eq_ignore_ascii_case(region.short)
    })
}

/// `extensions`, each listed once whatever its capitals, keeping the first spelling.
fn once_each(extensions: Vec<String>) -> Vec<String> {
    let mut listed: Vec<String> = Vec::new();
    for extension in extensions {
        if !listed
            .iter()
            .any(|seen| seen.eq_ignore_ascii_case(&extension))
        {
            listed.push(extension);
        }
    }
    listed
}

/// Game file `name` (`Tetris (World).gb`), RomM's file 31 with `size` and `md5`, chosen for the
/// Game Boy's common folder.
#[cfg(test)]
pub fn test_choice(name: &str, size: u64, md5: Option<String>) -> Choice {
    Choice {
        platform: "gb",
        path: format!("Assets/gb/common/{name}"),
        file: RommFile {
            id: 31,
            name: name.into(),
            size,
            md5,
        },
        unpack: Unpack::No,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{Core, Extensions};

    /// A Pocket whose cores play `gb` (`.gb`) and `gba` (`.gba`, `.GBA` from a second core).
    fn platforms() -> Platforms {
        let core = |platform: &str, extensions: &[&str]| {
            let mut listed = Extensions::default();
            let extensions = extensions.iter().map(|extension| extension.to_string());
            listed.add(platform, extensions);
            Core {
                platforms: vec![platform.into()],
                extensions: listed,
                bios_files: Vec::new(),
            }
        };
        let cores = [core("gb", &["gb"]), core("gba", &["gba", "GBA"])];
        Platforms::new(&cores, false)
    }

    fn region_order() -> Vec<String> {
        ROMM_REGION_ORDER.map(String::from).to_vec()
    }

    fn file(id: u64, name: &str) -> GameFile {
        GameFile {
            id,
            file_name: name.into(),
            file_size_bytes: 1024,
            md5_hash: Some("8e2ab8b3ef6f2d1e8e2ab8b3ef6f2d1e".into()),
            category: None,
            is_top_level: true,
            archive_members: None,
        }
    }

    fn game(name: &str, system: &str, files: Vec<GameFile>) -> Game {
        Game {
            id: 1,
            name: Some(name.into()),
            system: system.into(),
            is_physical: false,
            missing_from_fs: false,
            platform_id: None,
            platform_fs_slug: None,
            fs_name: None,
            has_multiple_files: false,
            files,
        }
    }

    fn choose_for(game: Game) -> Result<Choice, Skip> {
        choose(&[game], &platforms(), &region_order(), false, |_| None).remove(0)
    }

    /// The record of a game copied from RomM's file `romm_file_id`, whose bytes are `bytes`.
    fn copied_from(romm_file_id: u64, bytes: &[u8]) -> FileRecord {
        FileRecord {
            path: "Assets/gb/common/Tetris (Europe).gb".into(),
            size: bytes.len() as u64,
            md5: crate::hash::md5(bytes),
            romm_file_id,
            romm_file_name: "Tetris.zip".into(),
            romm_file_size: 1024,
            romm_file_md5: None,
            source: Source::ZipMember,
        }
    }

    fn path(chosen: Result<Choice, Skip>) -> Result<String, Skip> {
        chosen.map(|choice| choice.path)
    }

    #[test]
    fn a_games_file_goes_to_its_platforms_common_folder() {
        let tetris = game("Tetris", "gb", vec![file(31, "Tetris (World).gb")]);
        assert_eq!(
            choose_for(tetris),
            Ok(Choice {
                platform: "gb",
                path: "Assets/gb/common/Tetris (World).gb".into(),
                file: RommFile {
                    id: 31,
                    name: "Tetris (World).gb".into(),
                    size: 1024,
                    md5: Some("8e2ab8b3ef6f2d1e8e2ab8b3ef6f2d1e".into()),
                },
                unpack: Unpack::No,
            })
        );
    }

    #[test]
    fn the_extension_is_spelled_as_the_first_core_spells_it() {
        let metroid = game("Metroid", "gba", vec![file(1, "Metroid Fusion (USA).GBA")]);
        let expected = "Assets/gba/common/Metroid Fusion (USA).gba";
        assert_eq!(path(choose_for(metroid)), Ok(expected.into()));
    }

    #[test]
    fn manuals_and_other_extras_are_never_the_game() {
        let mut manual = file(2, "Tetris (World).gb");
        manual.category = Some("manual".into());
        let tetris = game("Tetris", "gb", vec![manual, file(3, "Tetris.pdf")]);
        assert_eq!(choose_for(tetris), Err(Skip::NoFile(vec!["gb".into()])));
    }

    #[test]
    fn a_file_in_a_zip_is_chosen_when_the_core_doesnt_take_zips() {
        let mut zip = file(5, "Metroid Fusion (USA).zip");
        let member = ArchiveMember {
            name: "roms/Metroid Fusion (USA).gba".into(),
            size: 8388608,
            md5_hash: Some("1f2e3d4c5b6a79881f2e3d4c5b6a7988".into()),
        };
        let readme = ArchiveMember {
            name: "readme.txt".into(),
            size: 10,
            md5_hash: None,
        };
        zip.archive_members = Some(vec![readme, member.clone()]);
        let chosen = choose_for(game("Metroid", "gba", vec![zip])).unwrap();
        assert_eq!(chosen.path, "Assets/gba/common/Metroid Fusion (USA).gba");
        assert_eq!(chosen.file.name, "Metroid Fusion (USA).zip");
        assert_eq!(chosen.unpack, Unpack::Listed(member));
    }

    #[test]
    fn a_zip_without_its_contents_listed_is_chosen_to_look_inside_when_the_setting_says_so() {
        let zip = file(5, "Metroid Fusion (USA).zip");
        let metroid = game("Metroid", "gba", vec![zip]);
        let chosen = choose(&[metroid], &platforms(), &region_order(), true, |_| None).remove(0);
        let chosen = chosen.unwrap();
        assert_eq!(chosen.path, "Assets/gba/common/Metroid Fusion (USA).gba");
        let unpack = Unpack::UnlistedByExtension {
            extensions: vec!["gba".into()],
            stem: "Assets/gba/common/Metroid Fusion (USA)".into(),
            region_order: region_order(),
        };
        assert_eq!(chosen.unpack, unpack);
        assert_eq!(chosen.file.name, "Metroid Fusion (USA).zip");
    }

    #[test]
    fn a_zip_without_its_contents_listed_is_skipped() {
        let zip = file(5, "Metroid Fusion (USA).zip");
        let metroid = game("Metroid", "gba", vec![zip]);
        assert_eq!(choose_for(metroid), Err(Skip::ZipNotListed));
    }

    #[test]
    fn an_unlisted_zip_in_a_folder_inside_the_games_is_chosen_only_when_nothing_else_fits() {
        // As RomM sends `Extras/Manual (USA).zip`, whose region would win.
        let extra = || GameFile {
            category: Some("game".into()),
            is_top_level: false,
            ..file(6, "Manual (USA).zip")
        };
        let choose = |files, recorded| {
            let metroid = game("Metroid", "gba", files);
            choose(&[metroid], &platforms(), &region_order(), true, |_| {
                recorded
            })
            .remove(0)
        };
        for name in ["Metroid Fusion (USA).gba", "Metroid Fusion.gba"] {
            let chosen = choose(vec![file(5, name), extra()], None).unwrap();
            assert_eq!((chosen.file.id, chosen.unpack), (5, Unpack::No), "{name}");
        }
        // A zip whose contents RomM listed holds the game for sure.
        let mut listed = file(5, "Metroid Fusion.zip");
        listed.archive_members = Some(vec![ArchiveMember {
            name: "Metroid Fusion.gba".into(),
            size: 8388608,
            md5_hash: None,
        }]);
        assert_eq!(choose(vec![listed, extra()], None).unwrap().file.id, 5);
        // A game already copied out of a zip stays with it.
        let files = vec![file(5, "Metroid Fusion (USA).gba"), extra()];
        let recorded = copied_from(6, b"the game");
        assert_eq!(choose(files, Some(&recorded)).unwrap().file.id, 6);
    }

    #[test]
    fn an_unlisted_zip_at_the_top_of_a_games_folder_can_be_the_game() {
        let at = |id, name: &str, is_top_level| GameFile {
            is_top_level,
            ..file(id, name)
        };
        let chosen = |files| {
            let metroid = game("Metroid", "gba", files);
            choose(&[metroid], &platforms(), &region_order(), true, |_| None).remove(0)
        };
        let id = |files| chosen(files).map(|choice| choice.file.id);
        let zip = || at(5, "Metroid (USA).zip", true);
        // A less wanted region beside it, or a more wanted one.
        assert_eq!(id(vec![zip(), at(6, "Metroid (Japan).gba", true)]), Ok(5));
        let japan = at(5, "Metroid (Japan).zip", true);
        assert_eq!(id(vec![japan, at(6, "Metroid (USA).gba", true)]), Ok(6));
        // Bonus files, as in `Extras/`, whatever their regions.
        let bonus = |id| at(id, "Bonus (USA).gba", false);
        assert_eq!(id(vec![zip(), bonus(6)]), Ok(5));
        assert_eq!(id(vec![zip(), bonus(6), bonus(7)]), Ok(5));
        let untagged = || at(5, "Metroid.zip", true);
        assert_eq!(id(vec![untagged(), bonus(6)]), Ok(5));
        // When the region order can't tell them apart, the file that's surely a game wins.
        assert_eq!(id(vec![zip(), at(6, "Metroid (USA).gba", true)]), Ok(6));
        assert_eq!(id(vec![untagged(), at(6, "Metroid.gba", true)]), Ok(6));
        let files = vec![
            zip(),
            at(6, "Metroid (USA).gba", true),
            at(7, "Metroid (USA) (Rev 1).gba", true),
        ];
        assert!(matches!(chosen(files), Err(Skip::SeveralFiles(names)) if names.len() == 2));
    }

    #[test]
    fn romms_region_order_picks_between_regions() {
        let files = vec![
            file(1, "Tetris (Japan).gb"),
            file(2, "Tetris (Europe).gb"),
            file(3, "Tetris (USA, Europe).gb"),
        ];
        let chosen = choose_for(game("Tetris", "gb", files)).unwrap();
        assert_eq!(chosen.file.id, 3);
        let files = vec![file(1, "Tetris [J].gb"), file(2, "Tetris [E].gb")];
        let chosen = choose_for(game("Tetris", "gb", files)).unwrap();
        assert_eq!(chosen.file.id, 2);
    }

    #[test]
    fn files_the_region_order_cant_tell_apart_are_skipped() {
        let names = ["Tetris (Rev 1).gb", "Tetris (Rev 2).gb"];
        let files = vec![file(1, names[0]), file(2, names[1])];
        let several = Skip::SeveralFiles(names.map(String::from).to_vec());
        assert_eq!(choose_for(game("Tetris", "gb", files)), Err(several));
        let files = vec![
            file(1, "Tetris (USA).gb"),
            file(2, "Tetris (USA) (Rev 1).gb"),
        ];
        assert!(matches!(
            choose_for(game("Tetris", "gb", files)),
            Err(Skip::SeveralFiles(_))
        ));
    }

    #[test]
    fn characters_the_card_cant_hold_become_underscores() {
        let zelda = game(
            "Zelda",
            "gb",
            vec![file(1, "Zelda: Link's \"Awakening\"?.gb")],
        );
        let expected = "Assets/gb/common/Zelda_ Link's _Awakening__.gb";
        assert_eq!(path(choose_for(zelda)), Ok(expected.into()));
        let tab = game("Tab", "gb", vec![file(1, "a\tb/c.gb")]);
        assert_eq!(
            path(choose_for(tab)),
            Ok("Assets/gb/common/a_b_c.gb".into())
        );
        for name in ["???.gb", "..gb", " .gb"] {
            let odd = game("Odd", "gb", vec![file(1, name)]);
            assert_eq!(choose_for(odd), Err(Skip::UnusableName), "{name}");
        }
    }

    #[test]
    fn of_two_games_with_the_same_path_the_first_keeps_it() {
        let first = game("Tetris", "gb", vec![file(1, "Tetris.gb")]);
        let second = game("Tetris DX", "gb", vec![file(2, "TETRIS.GB")]);
        let chosen = choose(
            &[first, second],
            &platforms(),
            &region_order(),
            false,
            |_| None,
        );
        assert!(chosen[0].is_ok());
        assert_eq!(chosen[1], Err(Skip::SamePath("Tetris".into())));
    }

    #[test]
    fn physical_missing_and_unplayable_games_are_skipped() {
        let mut physical = game("Tetris", "gb", vec![]);
        physical.is_physical = true;
        assert_eq!(choose_for(physical), Err(Skip::Physical));
        let mut missing = game("Tetris", "gb", vec![file(1, "Tetris.gb")]);
        missing.missing_from_fs = true;
        assert_eq!(choose_for(missing), Err(Skip::Missing));
        let snes = game("Mario", "snes", vec![file(1, "Mario.sfc")]);
        assert_eq!(choose_for(snes), Err(Skip::NoCore("snes")));
        let arcade = game("Pac-Man", "arcade", vec![file(1, "pacman.zip")]);
        assert_eq!(choose_for(arcade), Err(Skip::NotSynced));
    }

    #[test]
    fn regions_are_read_from_round_and_square_tags() {
        let found: Vec<_> = regions("Game (USA, Europe) (Rev 1) [!] [J] (En,Fr)").collect();
        assert_eq!(found, ["us", "eu", "jp"]);
        assert_eq!(regions("Game.gb").count(), 0);
    }

    #[test]
    fn regions_are_read_as_romm_reads_them() {
        for (name, expected) in [
            // A bracket with no partner doesn't hide the tags after it.
            ("Game ) (USA).gb", vec!["us"]),
            ("Game () (Europe).gb", vec!["eu"]),
            // Language codes with their exact capitals are languages.
            ("Game (Nl) (No).gb", vec![]),
            ("Game (NL) (nl) (no).gb", vec!["nl", "nl", "no"]),
            ("Game (Reg Japan) (reg-U).gb", vec!["jp", "us"]),
            ("Game (NL-NO) (En-Fr) (us-eu).gb", vec!["nl", "no"]),
            ("Game (Japan, USA).gb", vec!["jp", "us"]),
        ] {
            let found: Vec<_> = regions(name).collect();
            assert_eq!(found, expected, "{name}");
        }
    }

    #[test]
    fn the_region_order_is_read_whatever_its_capitals() {
        let files = vec![file(1, "Tetris (Europe).gb"), file(2, "Tetris (USA).gb")];
        let order = ["EU".to_string(), "US".into()];
        let chosen = choose(
            &[game("Tetris", "gb", files)],
            &platforms(),
            &order,
            false,
            |_| None,
        );
        assert_eq!(chosen[0].as_ref().unwrap().file.id, 1);
    }

    #[test]
    fn the_file_a_game_on_the_pocket_was_copied_from_is_kept_while_it_can_be() {
        let chosen_with = |recorded: Option<u64>| {
            let recorded = recorded.map(|id| copied_from(id, b"the game"));
            let files = vec![file(1, "Tetris (Europe).gb"), file(2, "Tetris (USA).gb")];
            let tetris = game("Tetris", "gb", files);
            let recorded = |_| recorded.as_ref();
            choose(&[tetris], &platforms(), &region_order(), false, recorded).remove(0)
        };
        assert_eq!(chosen_with(None).unwrap().file.id, 2);
        assert_eq!(chosen_with(Some(1)).unwrap().file.id, 1);
        // RomM no longer has it, or the game's cores no longer take it.
        assert_eq!(chosen_with(Some(9)).unwrap().file.id, 2);
    }

    #[test]
    fn a_game_on_the_pocket_keeps_its_file_in_a_zip_romm_listed_while_its_there() {
        let recorded = copied_from(5, b"Europe's game");
        let chosen = |zip_id, names: [&str; 2], europe_bytes: &[u8]| {
            let member = |name: &str, bytes: &[u8]| ArchiveMember {
                name: name.into(),
                size: bytes.len() as u64,
                md5_hash: Some(crate::hash::md5(bytes).to_uppercase()),
            };
            let mut zip = file(zip_id, "Tetris.zip");
            let members = vec![
                member(names[0], europe_bytes),
                member(names[1], b"another game!"),
            ];
            zip.archive_members = Some(members);
            let tetris = game("Tetris", "gb", vec![zip]);
            let recorded = |_| Some(&recorded);
            let chosen = choose(&[tetris], &platforms(), &region_order(), false, recorded);
            chosen.into_iter().next().unwrap().map(|choice| choice.path)
        };
        let europe = || Ok("Assets/gb/common/Tetris (Europe).gb".to_string());
        // A region RomM wants more, of the same size.
        let regions = ["Tetris (Europe).gb", "Tetris (USA).gb"];
        assert_eq!(chosen(5, regions, b"Europe's game"), europe());
        // A file the region order can't tell from it, and the zip added to RomM again.
        let hack = ["Tetris (Europe).gb", "Tetris (Europe) (Hack).gb"];
        assert_eq!(chosen(5, hack, b"Europe's game"), europe());
        assert_eq!(chosen(9, regions, b"Europe's game"), europe());
        // No longer in the zip, so the region order picks.
        let usa = Ok("Assets/gb/common/Tetris (USA).gb".to_string());
        assert_eq!(chosen(5, regions, b"another dump"), usa);
    }

    #[test]
    fn a_game_on_the_pocket_keeps_its_file_when_romm_has_it_under_another_id() {
        let recorded = copied_from(5, b"Europe's game");
        let chosen_with = |europes_id, europes_md5: Option<&str>| {
            let mut europe = file(europes_id, "Tetris (Europe).gb");
            europe.file_size_bytes = recorded.size;
            europe.md5_hash = europes_md5.map(String::from);
            let files = vec![file(2, "Tetris (USA).gb"), europe];
            let tetris = game("Tetris", "gb", files);
            let recorded = |_| Some(&recorded);
            let chosen = choose(&[tetris], &platforms(), &region_order(), false, recorded);
            chosen.into_iter().next().unwrap().unwrap().file.id
        };
        assert_eq!(chosen_with(41, Some(&recorded.md5)), 41);
        // Another dump, or one RomM didn't hash, can't be shown to be the same game.
        assert_eq!(chosen_with(41, Some(&"f".repeat(32))), 2);
        assert_eq!(chosen_with(41, None), 2);
        // The file it came from is still there, so it's kept, whatever's in it now.
        assert_eq!(chosen_with(5, None), 5);
    }

    #[test]
    fn identical_copies_of_a_game_on_the_pocket_dont_stop_its_updates() {
        let recorded = copied_from(5, b"Europe's game");
        let member = |name: &str| ArchiveMember {
            name: name.into(),
            size: 13,
            md5_hash: Some(recorded.md5.clone()),
        };
        let mut zip = file(5, "Tetris.zip");
        let twins = ["Old/Tetris (Europe).gb", "Tetris (Europe).gb"];
        zip.archive_members = Some(twins.map(member).to_vec());
        let tetris = game("Tetris", "gb", vec![zip]);
        let recorded = |_| Some(&recorded);
        let chosen = choose(&[tetris], &platforms(), &region_order(), false, recorded).remove(0);
        // Either would do: the first.
        assert_eq!(chosen.unwrap().unpack, Unpack::Listed(member(twins[0])));
    }

    #[test]
    fn a_choice_can_go_to_the_folder_its_game_is_already_in() {
        let tetris = game("Tetris", "gb", vec![file(31, "Tetris (World).gb")]);
        let moved = choose_for(tetris).unwrap().in_folder("Assets/gbc/common");
        assert_eq!(moved.path, "Assets/gbc/common/Tetris (World).gb");
    }

    #[test]
    fn a_missing_file_lists_each_extension_once() {
        let metroid = game("Metroid", "gba", vec![file(1, "Metroid.txt")]);
        assert_eq!(choose_for(metroid), Err(Skip::NoFile(vec!["gba".into()])));
    }
}
