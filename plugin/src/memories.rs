//! Backing up Memories, the save states the Pocket's cores make: what each one is of, and which
//! game it belongs to. See Architecture.md, section 10.8, and docs/developer/research/memories.md.

pub mod picture;

use std::borrow::Cow;
use std::collections::HashMap;

use icu_normalizer::ComposingNormalizerBorrowed;

use crate::card::{file_name, folded, without_extension};
use crate::choose::{base_name, card_name, is_unlisted_zip};
use crate::manifest::Manifest;
use crate::romm::states::State;
use crate::romm::{Game, GameFile};

/// How many bytes a Memory's header has. What the core saved follows it.
pub const HEADER_SIZE: usize = 592;

/// Where the texts in a header start, and how many bytes each can take. One that's shorter ends
/// with a zero byte.
const AUTHOR: (usize, usize) = (68, 32);
const CORE: (usize, usize) = (100, 32);
const CORE_VERSION: (usize, usize) = (132, 32);
const GAME_FILE: (usize, usize) = (164, 256);
const PLATFORM: (usize, usize) = (420, 32);

/// The characters of bytes 128 to 255 in code page 437, in which the Pocket writes some names.
const CODE_PAGE_437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
    └┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// What a Memory's header says it's of.
#[derive(Debug, PartialEq)]
pub struct Header {
    /// The core that made it: `Spiritualized.GBA`.
    pub core: String,
    /// The core's version then, as the core gives it.
    pub core_version: String,
    /// The full name of the game's file: `Metroid Fusion (USA).gba`. The Memory's own file name
    /// can't say, since the Pocket cuts the game's name short in it.
    pub game_file: String,
    /// The platform the core was playing, such as `gba`, when the header says.
    pub platform: Option<String>,
}

impl Header {
    /// The header `bytes`, or `None` when it isn't one: it's too short, or names no core or game.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let text = |(start, size): (usize, usize)| {
            let text = decode(bytes.get(start..start + size)?);
            (!text.is_empty()).then_some(text)
        };
        if bytes.len() < HEADER_SIZE {
            return None;
        }
        Some(Header {
            core: format!("{}.{}", text(AUTHOR)?, text(CORE)?),
            core_version: text(CORE_VERSION).unwrap_or_default(),
            game_file: text(GAME_FILE)?,
            platform: text(PLATFORM),
        })
    }

    /// The platforms its game can be on: `core_platforms`, those its core plays
    /// (`Card::core_platforms`, `None` when it's uninstalled), and the header's, since a core may
    /// have played others when it made the Memory. `None` when neither says.
    pub fn platforms(&self, core_platforms: Option<Vec<String>>) -> Option<Vec<String>> {
        let mut platforms = core_platforms.unwrap_or_default();
        platforms.extend(self.platform.clone());
        (!platforms.is_empty()).then_some(platforms)
    }
}

/// The text at the start of `bytes`, up to the first zero byte: UTF-8, or code page 437 when it
/// isn't that.
fn decode(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&byte| byte == 0);
    let text = &bytes[..end.unwrap_or(bytes.len())];
    match str::from_utf8(text) {
        Ok(text) => text.into(),
        Err(_) => text.iter().map(|&byte| from_code_page_437(byte)).collect(),
    }
}

/// The character `byte` stands for in code page 437, whose first half is ASCII.
fn from_code_page_437(byte: u8) -> char {
    let high = byte.checked_sub(128);
    high.and_then(|index| CODE_PAGE_437.chars().nth(index.into()))
        .unwrap_or(byte.into())
}

/// `name` as names are compared: with each accented letter as one character (NFC), since a name can
/// come from a system that writes the accent apart, and without telling capitals from small letters,
/// as the card doesn't (`card::folded`).
fn comparable(name: &str) -> String {
    folded(&composed(name)).collect()
}

/// `name` with each accented letter as one character (NFC).
fn composed(name: &str) -> Cow<'_, str> {
    ComposingNormalizerBorrowed::new_nfc().normalize(name)
}

/// The games a Memory fits.
#[derive(Debug, PartialEq)]
pub enum Fit {
    None,
    /// Only the game with this RomM ID, so the Memory is of it.
    One(u64),
    /// More than one, so there's no telling which it's of.
    Several,
}

impl Fit {
    /// The fit of a Memory that fits the games `ids`, in which one may come more than once.
    fn of(ids: impl IntoIterator<Item = u64>) -> Self {
        let mut ids = ids.into_iter();
        match ids.next() {
            None => Fit::None,
            Some(first) if ids.all(|id| id == first) => Fit::One(first),
            Some(_) => Fit::Several,
        }
    }
}

/// The games the manifest records, by the names of their files on the card, so that each of many
/// Memories is matched without going through every game.
pub struct ManifestGames<'a>(HashMap<String, Vec<(u64, &'a str)>>);

impl<'a> ManifestGames<'a> {
    pub fn new(manifest: &'a Manifest) -> Self {
        let mut games: HashMap<_, Vec<_>> = HashMap::new();
        for (id, record) in manifest.games_by_id() {
            for file in &record.files {
                let name = comparable(file_name(&file.path));
                games.entry(name).or_default().push((id, &*record.platform));
            }
        }
        ManifestGames(games)
    }

    /// The games a Memory of `game_file` fits: those with a file of that name, on one of
    /// `platforms` (`Header::platforms`), or on any when those aren't known.
    pub fn fit(&self, game_file: &str, platforms: Option<&[String]>) -> Fit {
        let named = self.0.get(&comparable(game_file));
        let is_played = |on: &str| {
            platforms.is_none_or(|platforms| platforms.iter().any(|platform| platform == on))
        };
        let games = named.into_iter().flatten();
        Fit::of(games.filter(|(_, on)| is_played(on)).map(|&(id, _)| id))
    }
}

/// Which of RomM's `games` a Memory of `game_file` fits: those with a file of that name, or a zip
/// that holds one. When none has, those with a zip of that name whose contents RomM didn't list.
/// RomM's names are compared as the card holds them, since `game_file` is one from the card. Extras
/// such as patches, often named after their game, don't count, nor do games whose file RomM lost.
/// `games` are those on RomM's systems for the Memory's platforms.
pub fn fit_in_romm(game_file: &str, games: &[Game]) -> Fit {
    let wanted = comparable(game_file);
    let on_card = |name: &str| card_name(name).map(|name| comparable(&name));
    // As the card holds it, or as RomM does, for a game the player copied.
    let is_it = |name: &str| {
        on_card(name).is_some_and(|name| name == wanted) || comparable(base_name(name)) == wanted
    };
    let holds_it = |file: &GameFile| {
        let mut members = file.archive_members.iter().flatten();
        is_it(&file.file_name) || members.any(|member| is_it(&member.name))
    };
    let may_hold_it = |file: &GameFile| {
        is_unlisted_zip(file)
            && on_card(&file.file_name)
                .is_some_and(|name| without_extension(&name) == without_extension(&wanted))
    };
    match fit_by(games, holds_it) {
        Fit::None => fit_by(games, may_hold_it),
        fit => fit,
    }
}

/// Which of RomM's `games` have a file that `fits`.
fn fit_by(games: &[Game], fits: impl Fn(&GameFile) -> bool) -> Fit {
    let present = games.iter().filter(|game| !game.missing_from_fs);
    let fitting = present.filter(|game| {
        let mut files = game.files.iter().filter(|file| file.is_game());
        files.any(&fits)
    });
    Fit::of(fitting.map(|game| game.id))
}

/// What can join the letters of one word in RomM's search index.
const WORD_JOINERS: [char; 2] = ['_', '\''];

/// What to search RomM for to find the game of `game_file`: the words of its name, without tags such
/// as `(USA)` and `[!]`, which a game whose zip or folder is called something else doesn't have.
/// RomM only finds games that have every word, so words with accents are left out when there are
/// others: RomM's file may be named with them written apart. `fit_in_romm` then tells which game it
/// is.
pub fn search_term(game_file: &str) -> String {
    let name = composed(game_file);
    let stem = without_extension(&name);
    let mut depth = 0_usize;
    let untagged: String = stem
        .chars()
        .map(|character| {
            match character {
                '(' | '[' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                _ if depth == 0 => return character,
                _ => {}
            }
            ' '
        })
        .collect();
    let mut words = words(&untagged);
    if words.is_empty() {
        words = self::words(stem);
    }
    let plain: Vec<_> = (words.iter().copied())
        .filter(|word| word.is_ascii())
        .collect();
    // A few letters alone would find most games.
    match plain.iter().any(|word| word.len() > 3) {
        true => plain.join(" "),
        false => words.join(" "),
    }
}

/// The words of `text`, as RomM's search tells them apart.
fn words(text: &str) -> Vec<&str> {
    text.split(|character: char| !character.is_alphanumeric() && !WORD_JOINERS.contains(&character))
        .map(|word| word.trim_matches(WORD_JOINERS))
        .filter(|word| !word.is_empty())
        .collect()
}

/// Whether RomM has a Memory.
#[derive(Debug, PartialEq)]
pub enum Stored {
    Yes,
    /// RomM noted that the file of the state with this ID is gone, which it may no longer be
    /// (`State::missing_from_fs`).
    Lost(u64),
    No,
}

impl Stored {
    /// Whether RomM has the Memory that `is_it` finds among its `states`.
    pub fn of(states: &[State], is_it: impl Fn(&State) -> bool) -> Self {
        let mut stored = Stored::No;
        for state in states.iter().filter(|state| is_it(state)) {
            if !state.missing_from_fs {
                return Stored::Yes;
            }
            stored = Stored::Lost(state.id);
        }
        stored
    }
}

/// The header of a Memory that `core`, as `<author>.<core>`, made of `game_file`.
#[cfg(test)]
pub fn test_header(core: &str, core_version: &str, game_file: &[u8]) -> Vec<u8> {
    let (author, core) = core.split_once('.').unwrap();
    let mut header = vec![0; HEADER_SIZE];
    for ((start, _), text) in [
        (AUTHOR, author.as_bytes()),
        (CORE, core.as_bytes()),
        (CORE_VERSION, core_version.as_bytes()),
        (GAME_FILE, game_file),
    ] {
        header[start..start + text.len()].copy_from_slice(text);
    }
    header
}

#[cfg(test)]
mod tests {
    use extism_pdk::json::{self, Value, json};

    use super::*;
    use crate::manifest::{FileRecord, GameRecord, Source};

    const FUSION: &str = "Metroid Fusion (USA).gba";

    fn game_file(name: &[u8]) -> String {
        Header::parse(&test_header("a.b", "1", name))
            .unwrap()
            .game_file
    }

    /// A manifest of games, each with its ID, platform and file name.
    fn manifest(games: &[(u64, &str, &str)]) -> Manifest {
        let mut manifest = Manifest::new("device");
        for &(id, platform, file) in games {
            let file = FileRecord {
                path: format!("Assets/{platform}/common/{file}"),
                size: 1,
                md5: String::new(),
                romm_file_id: 1,
                romm_file_name: file.into(),
                romm_file_size: 1,
                romm_file_md5: None,
                source: Source::File,
            };
            let name = "A game".into();
            let record = GameRecord::new(name, platform.into(), vec![file], String::new());
            manifest.record(id, record);
        }
        manifest
    }

    fn fit(games: &[(u64, &str, &str)], file: &str, platforms: Option<&[&str]>) -> Fit {
        let platforms = platforms.map(|names| names.iter().map(|&name| name.into()).collect());
        let platforms: Option<Vec<String>> = platforms;
        ManifestGames::new(&manifest(games)).fit(file, platforms.as_deref())
    }

    /// A game in RomM with a file for each of `files`: its name, and what RomM lists in it.
    fn romm_game(id: u64, files: &[(&str, Option<&[&str]>)]) -> Game {
        let member = |name: &&str| json!({"name": name, "size": 1, "md5_hash": null});
        let files: Vec<Value> = files
            .iter()
            .map(|(name, members)| {
                let members = members.map(|names| names.iter().map(member).collect::<Vec<_>>());
                json!({"id": 1, "file_name": name, "file_size_bytes": 1, "md5_hash": null,
                       "category": null, "archive_members": members})
            })
            .collect();
        json::from_value(json!({
            "id": id, "name": "A game", "platform_slug": "gba", "is_physical": false,
            "missing_from_fs": false, "files": files}))
        .unwrap()
    }

    #[test]
    fn a_header_says_which_core_and_game_a_memory_is_of() {
        let header = test_header("Spiritualized.GBA", "1.3.0", FUSION.as_bytes());
        let expected = Header {
            core: "Spiritualized.GBA".into(),
            core_version: "1.3.0".into(),
            game_file: FUSION.into(),
            platform: None,
        };
        assert_eq!(Header::parse(&header), Some(expected));
    }

    #[test]
    fn a_memorys_platforms_are_its_cores_and_the_headers() {
        let mut bytes = test_header("a.b", "1", FUSION.as_bytes());
        let of = |bytes: &[u8], core: Option<&[&str]>| {
            let core = core.map(|core| core.iter().map(|&platform| platform.into()).collect());
            Header::parse(bytes).unwrap().platforms(core)
        };
        assert_eq!(of(&bytes, None), None);

        bytes[PLATFORM.0..PLATFORM.0 + 3].copy_from_slice(b"gba");
        let gba = Some(vec!["gba".into()]);
        assert_eq!(of(&bytes, None), gba);
        assert_eq!(of(&bytes, Some(&[])), gba);
        let both = Some(vec!["gbc".into(), "gb".into(), "gba".into()]);
        assert_eq!(of(&bytes, Some(&["gbc", "gb"])), both);
    }

    #[test]
    fn a_game_name_that_fills_its_place_is_read_whole() {
        let name = [b'x'; 256];
        assert_eq!(game_file(&name).len(), 256);
    }

    #[test]
    fn what_isnt_a_header_is_refused() {
        let header = test_header("Spiritualized.GBA", "1.3.0", FUSION.as_bytes());
        assert_eq!(Header::parse(&header[..HEADER_SIZE - 1]), None);
        assert_eq!(Header::parse(&[0; HEADER_SIZE]), None);
        assert_eq!(Header::parse(b""), None);
    }

    #[test]
    fn a_name_is_read_as_utf_8_or_else_code_page_437() {
        assert_eq!(game_file("Pokémon.gba".as_bytes()), "Pokémon.gba");
        assert_eq!(game_file(b"Pok\x82mon.gba"), "Pokémon.gba");
        assert_eq!(game_file(b"\x80\x9b\xe1\xff"), "Ç¢ß\u{a0}");
        assert_eq!(CODE_PAGE_437.chars().count(), 128);
    }

    #[test]
    fn a_memory_fits_the_game_with_its_file_name_on_a_platform_its_core_plays() {
        let games = [
            (1, "gba", FUSION),
            (2, "gba", "Metroid Fusion (Europe).gba"),
            (3, "genesis", "Pitfall.bin"),
            (4, "2600", "Pitfall.bin"),
        ];
        assert_eq!(fit(&games, FUSION, Some(&["gba"])), Fit::One(1));
        assert_eq!(fit(&games, "Pitfall.bin", Some(&["2600"])), Fit::One(4));
        assert_eq!(fit(&games, "Kirby.gba", Some(&["gba"])), Fit::None);
    }

    #[test]
    fn a_memory_of_another_platforms_game_with_the_same_file_name_doesnt_fit() {
        let games = [(4, "2600", "Pitfall.bin")];
        assert_eq!(fit(&games, "Pitfall.bin", Some(&["genesis"])), Fit::None);
    }

    #[test]
    fn a_memory_of_a_core_with_several_platforms_fits_a_game_on_any() {
        let games = [(1, "gbc", "Tetris DX.gbc"), (2, "gb", "Tetris.gb")];
        let gbc = Some(["gbc", "gb"].as_slice());
        assert_eq!(fit(&games, "Tetris DX.gbc", gbc), Fit::One(1));
        assert_eq!(fit(&games, "Tetris.gb", gbc), Fit::One(2));
    }

    #[test]
    fn without_platforms_a_memorys_name_alone_decides() {
        let games = [
            (1, "gba", FUSION),
            (3, "genesis", "Pitfall.bin"),
            (4, "2600", "Pitfall.bin"),
        ];
        assert_eq!(fit(&games, FUSION, None), Fit::One(1));
        assert_eq!(fit(&games, "Pitfall.bin", None), Fit::Several);
    }

    #[test]
    fn names_match_however_accents_and_capitals_are_written() {
        let apart = "Poke\u{301}mon - Emerald (USA).gba";
        let games = [(1, "gba", apart)];
        let from_header = game_file(b"Pok\x82mon - Emerald (USA).gba");
        assert_eq!(fit(&games, &from_header, Some(&["gba"])), Fit::One(1));
        assert_eq!(
            fit(&games, "POKÉMON - emerald (USA).GBA", None),
            Fit::One(1)
        );
    }

    #[test]
    fn a_memory_fits_romms_game_by_its_file_or_one_in_its_zip() {
        let games = [
            romm_game(1, &[("Kirby.gba", None)]),
            romm_game(2, &[("Castlevania.zip", None)]),
            romm_game(
                3,
                &[("fusion.zip", Some(&["roms/Metroid Fusion (USA).gba"]))],
            ),
        ];
        assert_eq!(fit_in_romm("Kirby.gba", &games), Fit::One(1));
        assert_eq!(fit_in_romm("Castlevania.gba", &games), Fit::One(2));
        assert_eq!(fit_in_romm(FUSION, &games), Fit::One(3));
        assert_eq!(
            fit_in_romm("Metroid Fusion (Europe).gba", &games),
            Fit::None
        );
    }

    #[test]
    fn a_file_with_the_memorys_name_comes_before_a_zip_that_may_hold_it() {
        let named = ("Tetris.gbc", None);
        let games = [
            romm_game(1, &[("Tetris.zip", None)]),
            romm_game(2, &[named]),
        ];
        assert_eq!(fit_in_romm("Tetris.gbc", &games), Fit::One(2));
    }

    #[test]
    fn a_file_with_another_extension_or_a_zip_of_another_file_doesnt_fit() {
        let games = [
            romm_game(1, &[("Dracula.fds", None)]),
            romm_game(2, &[("Dracula.zip", Some(&["Kirby.nes"]))]),
        ];
        assert_eq!(fit_in_romm("Dracula.nes", &games), Fit::None);
    }

    #[test]
    fn romms_names_are_compared_as_the_card_holds_them() {
        let windows: &[&str] = &["roms\\Metroid Fusion (USA).gba"];
        let games = [
            romm_game(1, &[("Zelda: Oracle of Ages.gbc", None)]),
            romm_game(2, &[("fusion.zip", Some(windows))]),
        ];
        assert_eq!(
            fit_in_romm("Zelda: Oracle of Ages.gbc", &games),
            Fit::One(1)
        );
        let on_card = "Zelda_ Oracle of Ages.gbc";
        assert_eq!(fit_in_romm(on_card, &games), Fit::One(1));
        assert_eq!(fit_in_romm(FUSION, &games), Fit::One(2));
    }

    #[test]
    fn extras_and_games_whose_file_is_gone_dont_fit() {
        let mut hack = romm_game(1, &[(FUSION, None)]);
        hack.files[0].category = Some("patch".into());
        let mut gone = romm_game(2, &[(FUSION, None)]);
        gone.missing_from_fs = true;
        let mut games = vec![hack, gone];
        assert_eq!(fit_in_romm(FUSION, &games), Fit::None);

        games.push(romm_game(3, &[(FUSION, None)]));
        assert_eq!(fit_in_romm(FUSION, &games), Fit::One(3));
    }

    #[test]
    fn romm_is_searched_for_a_names_words_without_its_tags() {
        let terms = [
            (FUSION, "Metroid Fusion"),
            (
                "Pokemon - Emerald Version (USA, Europe) (Rev 1).gba",
                "Pokemon Emerald Version",
            ),
            (
                "Legend of Zelda, The - Link's Awakening [!].gb",
                "Legend of Zelda The Link's Awakening",
            ),
            ("Zelda_ Oracle of Ages.gbc", "Zelda Oracle of Ages"),
            ("goodboy_galaxy.gba", "goodboy_galaxy"),
            ("Poke\u{301}mon - Edici\u{f3}n Esmeralda.gba", "Esmeralda"),
            ("Pok\u{e9}mon 3.gba", "Pok\u{e9}mon 3"),
            ("(Demo).gba", "Demo"),
        ];
        for (file, term) in terms {
            assert_eq!(search_term(file), term);
        }
    }

    #[test]
    fn a_state_whose_file_romm_lost_may_not_be_stored() {
        let state = |id, name: &str, missing_from_fs| State {
            id,
            file_name: name.into(),
            content_hash: None,
            missing_from_fs,
            labels: None,
        };
        let states = [
            state(1, "a.sta", true),
            state(2, "b.sta", true),
            state(3, "b.sta", false),
        ];
        let named = |name: &str| Stored::of(&states, |state| state.file_name == name);
        assert_eq!(named("a.sta"), Stored::Lost(1));
        assert_eq!(named("b.sta"), Stored::Yes);
        assert_eq!(named("c.sta"), Stored::No);
    }

    #[test]
    fn a_memory_that_fits_two_of_romms_games_has_no_one_game() {
        let zip: (&str, Option<&[&str]>) = ("Kirby.zip", Some(&["Kirby.gba"]));
        let twice = [romm_game(1, &[("Kirby.gba", None), zip])];
        assert_eq!(fit_in_romm("Kirby.gba", &twice), Fit::One(1));

        let games = [romm_game(1, &[("Kirby.gba", None)]), romm_game(2, &[zip])];
        assert_eq!(fit_in_romm("Kirby.gba", &games), Fit::Several);
    }
}
