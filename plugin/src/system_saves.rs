//! System saves, the saves every game of a system shares: which cores have them, and which RomM
//! memory card each core's go to. See Architecture.md, section 10.9, and
//! docs/developer/research/system-saves.md.

use std::cmp::Reverse;

use crate::card::{NEO_GEO_CORE, NEO_GEO_PLATFORM};
use crate::manifest::Manifest;
use crate::romm::Game;
use crate::romm::memory_cards::MemoryCard;
use crate::ui::Key;

/// A core whose games share saves.
#[derive(Debug, PartialEq)]
pub struct SharingCore {
    /// Its system's name, for the log.
    pub system_name: Key,
    /// Its folder in `Cores/`, such as `jakesjews.GameCom`, which its RomM memory card is named
    /// after.
    pub folder: &'static str,
    /// The Pocket platform it plays, whose folder in `Saves/` its saves are in.
    pub platform: &'static str,
    /// The saves its games share. No other core's are backed up with them.
    pub files: &'static [&'static str],
    /// RomM's systems for its platform's games. Its RomM memory card goes under the first one that
    /// has any.
    systems: &'static [&'static str],
}

/// Every core whose system saves are backed up. It's a list checked by hand, since a core's
/// `data.json` doesn't reliably say which of its saves are shared
/// (docs/developer/research/system-saves.md, "Why a table"). A core whose games the plugin doesn't
/// sync yet gets a row once it does.
pub const SHARING_CORES: [SharingCore; 4] = [
    SharingCore {
        system_name: Key::NeoGeo,
        folder: NEO_GEO_CORE,
        platform: NEO_GEO_PLATFORM,
        files: &["backup.bak"],
        // It's the memory of the MVS, the arcade board.
        systems: &["neogeomvs", "neogeoaes"],
    },
    SharingCore {
        system_name: Key::GameCom,
        folder: "jakesjews.GameCom",
        platform: "gamecom",
        files: &["gamecom.sav"],
        systems: &["game-dot-com"],
    },
    SharingCore {
        system_name: Key::Atari7800,
        folder: "Miasmark.7800",
        platform: "7800",
        files: &["hsc.sav", "savekey.sav"],
        systems: &["atari7800"],
    },
    SharingCore {
        system_name: Key::Atari2600,
        folder: "Miasmark.2600",
        platform: "2600",
        files: &["savekey.sav", "fa2.sav"],
        systems: &["atari2600"],
    },
];

/// The RomM memory cards that hold a core's system saves.
#[derive(Debug, PartialEq)]
pub struct CoreMemoryCards<'a> {
    /// The one named after the core alone, which each overwriting backup adds a version to.
    pub undated: Option<&'a MemoryCard>,
    /// Those named with a date too, the last made first. Each holds one backup, so the first with
    /// a version holds the newest of theirs.
    pub dated: Vec<&'a MemoryCard>,
}

/// A core whose system saves a sync backs up.
#[derive(Debug, PartialEq)]
pub struct CoreToBackUp {
    pub core: &'static SharingCore,
    /// RomM's ID for the system a new RomM memory card for them goes under (`system_id`).
    pub system_id: Option<u64>,
}

/// The cores whose system saves a sync backs up: those with a game of their platform in `manifest`,
/// games about to be removed included. `games` are the Pocket collection's.
pub fn cores_to_back_up(manifest: &Manifest, games: &[Game]) -> Vec<CoreToBackUp> {
    let cores = SHARING_CORES.iter().filter(|core| core.has_games(manifest));
    cores
        .map(|core| CoreToBackUp {
            core,
            system_id: core.system_id(manifest, games),
        })
        .collect()
}

/// Where a core's system saves are uploaded.
#[derive(Debug, PartialEq)]
pub enum Destination {
    /// The RomM memory card with this ID.
    Existing(u64),
    /// One to make, with this name.
    New(String),
}

impl SharingCore {
    /// Whether the plugin put a game of its platform on the Pocket, by `manifest`. Only then are
    /// its system saves backed up.
    fn has_games(&self, manifest: &Manifest) -> bool {
        manifest.games().any(|game| game.platform == self.platform)
    }

    /// RomM's ID for the system its RomM memory card goes under: that of its games in `manifest`,
    /// as `games`, the Pocket collection's, say. `None` when the collection has none of them, as
    /// when they're all being removed.
    fn system_id(&self, manifest: &Manifest, games: &[Game]) -> Option<u64> {
        self.systems.iter().find_map(|system| {
            let mut games = games.iter().filter(|game| {
                let record = manifest.game(game.id);
                game.system == *system && record.is_some_and(|it| it.platform == self.platform)
            });
            games.find_map(|game| game.platform_id)
        })
    }

    /// Those of `memory_cards`, a Pocket's, that hold its system saves: named after it alone, or with
    /// a date (`dated_name`). One renamed in RomM isn't its any more.
    pub fn memory_cards<'a>(&self, memory_cards: &'a [MemoryCard]) -> CoreMemoryCards<'a> {
        // By ID, which goes up with each one made: making one public changes the order RomM lists
        // them in.
        let mut last_made_first: Vec<_> = memory_cards.iter().collect();
        last_made_first.sort_by_key(|memory_card| Reverse(memory_card.id));
        let mut own = last_made_first.iter().copied();
        let undated = own.find(|memory_card| memory_card.name == self.folder);
        last_made_first.retain(|memory_card| self.is_dated(&memory_card.name));
        CoreMemoryCards {
            undated,
            dated: last_made_first,
        }
    }

    /// Where a backup that overwrites the last one is uploaded, with `own`, its RomM memory cards.
    pub fn overwriting(&self, own: &CoreMemoryCards) -> Destination {
        match own.undated {
            Some(memory_card) => Destination::Existing(memory_card.id),
            None => Destination::New(self.folder.into()),
        }
    }

    /// Where a new backup is uploaded, with `own`, its RomM memory cards: another one, named with
    /// the date and time `now` (`clock::now`).
    ///
    /// Making one and uploading to it are two requests, so an upload that fails leaves one without
    /// a version. When the last dated one is such, as `last_is_empty` says, it's used rather than
    /// making another each time.
    pub fn creating_new(
        &self,
        own: &CoreMemoryCards,
        last_is_empty: bool,
        now: &str,
    ) -> Destination {
        match own.dated.first() {
            Some(memory_card) if last_is_empty => Destination::Existing(memory_card.id),
            _ => Destination::New(self.dated_name(now)),
        }
    }

    /// Its folder's name, then the date and time of `now`, which `clock::now` writes in UTC:
    /// `jakesjews.GameCom 2026-12-30 18:04 UTC`. It isn't translated: it's how the plugin finds
    /// the RomM memory card again.
    fn dated_name(&self, now: &str) -> String {
        format!("{} {} {} UTC", self.folder, &now[..10], &now[11..16])
    }

    /// Whether `name` is one `dated_name` makes.
    fn is_dated(&self, name: &str) -> bool {
        const PATTERN: &str = " 0000-00-00 00:00 UTC";
        let Some(date) = name.strip_prefix(self.folder) else {
            return false;
        };
        let matches = |(byte, pattern): (u8, u8)| match pattern {
            b'0' => byte.is_ascii_digit(),
            _ => byte == pattern,
        };
        date.len() == PATTERN.len() && date.bytes().zip(PATTERN.bytes()).all(matches)
    }
}

/// The sharing core in the folder `folder`.
#[cfg(test)]
pub fn test_sharing_core(folder: &str) -> &'static SharingCore {
    let mut cores = SHARING_CORES.iter();
    cores.find(|core| core.folder == folder).unwrap()
}

#[cfg(test)]
mod tests {
    use extism_pdk::json::{self, json};

    use super::*;
    use crate::manifest::GameRecord;

    const NOW: &str = "2026-12-30T18:04:59Z";

    fn gamecom() -> &'static SharingCore {
        test_sharing_core("jakesjews.GameCom")
    }

    /// RomM memory cards with these names, made in this order: their IDs go up from 1.
    fn memory_cards(names: &[&str]) -> Vec<MemoryCard> {
        let memory_card = |(index, name): (usize, &&str)| MemoryCard {
            id: index as u64 + 1,
            name: (*name).into(),
        };
        names.iter().enumerate().map(memory_card).collect()
    }

    /// A manifest with games of these IDs on these platforms.
    fn manifest(games: &[(u64, &str)]) -> Manifest {
        let mut manifest = Manifest::new("c1a2");
        for (id, platform) in games {
            let added_at = "2026-12-05T09:30:15Z".into();
            let record = GameRecord::new("A game".into(), (*platform).into(), vec![], added_at);
            manifest.record(*id, record);
        }
        manifest
    }

    /// A game with ID `id` on RomM's system `system`, whose ID is `system_id`.
    fn game(id: u64, system: &str, system_id: u64) -> Game {
        json::from_value(json!({
            "id": id, "name": "A game", "platform_slug": system, "platform_id": system_id,
            "is_physical": false, "missing_from_fs": false, "files": []
        }))
        .unwrap()
    }

    #[test]
    fn a_cores_system_saves_are_backed_up_once_the_pocket_has_a_game_of_its_platform() {
        let manifest = manifest(&[(1, "gamecom"), (2, "gb")]);
        assert!(gamecom().has_games(&manifest));
        assert!(!test_sharing_core("Miasmark.7800").has_games(&manifest));
    }

    #[test]
    fn a_romm_memory_card_goes_under_the_system_the_pockets_games_are_on() {
        let manifest = manifest(&[(1, "gamecom"), (2, "ng"), (3, "ng")]);
        let on_pocket = game(1, "game-dot-com", 40);
        assert_eq!(gamecom().system_id(&manifest, &[on_pocket]), Some(40));
        // A game in the collection that isn't on the Pocket yet doesn't count.
        let not_yet = game(9, "game-dot-com", 40);
        assert_eq!(gamecom().system_id(&manifest, &[not_yet]), None);
        assert_eq!(gamecom().system_id(&manifest, &[]), None);
    }

    #[test]
    fn neo_geos_romm_memory_card_goes_under_the_arcade_system_when_games_are_on_both() {
        let neo_geo = test_sharing_core("Mazamars312.NeoGeo");
        let manifest = manifest(&[(2, "ng"), (3, "ng")]);
        let home = || game(2, "neogeoaes", 50);
        let arcade = || game(3, "neogeomvs", 60);
        assert_eq!(neo_geo.system_id(&manifest, &[home(), arcade()]), Some(60));
        assert_eq!(neo_geo.system_id(&manifest, &[home()]), Some(50));
        assert_eq!(neo_geo.system_id(&manifest, &[arcade()]), Some(60));
    }

    #[test]
    fn a_cores_romm_memory_cards_are_named_after_it_alone_or_with_a_date() {
        let all = memory_cards(&[
            "jakesjews.GameCom 2026-12-30 18:04 UTC",
            "jakesjews.GameCom",
            "jakesjews.GameCom old",
            "jakesjews.GameCom 2026-12-30",
            "jakesjews.GameCom 2026-12-30 18:04 UTC (kept)",
            "jakesjews.GameComm",
            "My jakesjews.GameCom",
            "Miasmark.7800",
            // As long as a date, with a character of two bytes.
            "jakesjews.GameCom 2026-12-30 18:04 Ué",
        ]);
        let own = gamecom().memory_cards(&all);
        assert_eq!(own.undated.unwrap().id, 2);
        assert_eq!(ids(&own.dated), [1]);
    }

    fn ids(memory_cards: &[&MemoryCard]) -> Vec<u64> {
        memory_cards.iter().map(|it| it.id).collect()
    }

    #[test]
    fn dated_romm_memory_cards_are_the_last_made_first_whatever_order_romm_lists_them_in() {
        let dated = [
            "jakesjews.GameCom 2026-12-28 09:00 UTC",
            "jakesjews.GameCom 2026-12-29 09:00 UTC",
            "jakesjews.GameCom 2026-12-30 09:00 UTC",
        ];
        let mut all = memory_cards(&dated);
        // As when the first was made public last.
        all.swap(1, 2);
        assert_eq!(ids(&gamecom().memory_cards(&all).dated), [3, 2, 1]);
    }

    #[test]
    fn overwriting_uses_the_romm_memory_card_named_after_the_core_alone() {
        let name = "jakesjews.GameCom";
        let dated = "jakesjews.GameCom 2026-12-29 09:00 UTC";
        let destination = |names: &[&str]| {
            let all = memory_cards(names);
            gamecom().overwriting(&gamecom().memory_cards(&all))
        };
        assert_eq!(destination(&[name, dated]), Destination::Existing(1));
        let new = Destination::New(name.into());
        assert_eq!(destination(&[]), new);
        assert_eq!(destination(&[dated]), new);
    }

    /// Where a new backup of Game.com's system save goes, with RomM memory cards `names`.
    fn creating_new(names: &[&str], last_is_empty: bool) -> Destination {
        let all = memory_cards(names);
        let own = gamecom().memory_cards(&all);
        gamecom().creating_new(&own, last_is_empty, NOW)
    }

    #[test]
    fn creating_new_names_each_romm_memory_card_with_the_date() {
        let new = Destination::New("jakesjews.GameCom 2026-12-30 18:04 UTC".into());
        let dated = "jakesjews.GameCom 2026-12-29 09:00 UTC";
        assert_eq!(creating_new(&[], false), new);
        assert_eq!(creating_new(&["jakesjews.GameCom", dated], false), new);
        // The next sync finds it by that name.
        let Destination::New(name) = new else {
            unreachable!();
        };
        let found = memory_cards(&[&name]);
        assert_eq!(ids(&gamecom().memory_cards(&found).dated), [1]);
    }

    #[test]
    fn creating_new_uses_a_dated_romm_memory_card_an_upload_never_reached() {
        let dated = "jakesjews.GameCom 2026-12-29 09:00 UTC";
        assert_eq!(creating_new(&[dated], true), Destination::Existing(1));
    }

    #[test]
    fn no_core_has_a_file_twice() {
        for core in &SHARING_CORES {
            for (index, file) in core.files.iter().enumerate() {
                assert!(!core.files[..index].contains(file), "{}", core.folder);
            }
        }
    }
}
