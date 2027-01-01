//! The summary a sync or Repair ends with: what it did with games, BIOS files, saves, system
//! saves and Memories.

use std::collections::{BTreeMap, BTreeSet};

use crate::card::{BiosFile, Card};
use crate::manifest::{GameRecord, Manifest};
use crate::pocket_sync::PocketSync;
use crate::saves::Synced;
use crate::ui::{Key, Strings};

use super::{BLANK_LINE, log_heading};

/// What a sync did, counted as it goes. What Settings turns off is `None`, and left out.
#[derive(Default)]
pub struct Summary {
    /// The games on each platform.
    pub games: BTreeMap<String, GamesCount>,
    pub bios: Option<BiosCount>,
    pub saves: Option<SavesCount>,
    pub system_saves: Option<SystemSavesCount>,
    pub memories: Option<MemoriesCount>,
}

impl Summary {
    /// Logs it under its heading. `card` tells which BIOS files made it onto the Pocket.
    pub fn log(&self, strings: &Strings, card: &Card, pocket_sync: &mut impl PocketSync) {
        pocket_sync.log(BLANK_LINE);
        log_heading(strings, Key::Summary, pocket_sync);
        pocket_sync.log(strings.get(Key::SummaryGames));
        let mut total = GamesCount::default();
        for (platform, games) in &self.games {
            pocket_sync.log(&games.row(strings, platform));
            total.add(games);
        }
        pocket_sync.log(&total.row(strings, strings.get(Key::SummaryTotal)));
        if let Some(bios) = &self.bios {
            let copied = bios.missing.iter().filter(|path| card.has(path)).count();
            let values = [
                ("copied", copied),
                ("on_pocket", bios.on_pocket),
                ("not_copied", bios.missing.len() - copied),
            ];
            pocket_sync.log(&filled(strings, Key::SummaryBios, &values));
        }
        if let Some(saves) = &self.saves {
            let values = [
                ("uploaded", saves.uploaded),
                ("downloaded", saves.downloaded),
                ("deleted", saves.deleted),
                ("conflicts", saves.conflicts),
                ("not_synced", saves.not_synced),
            ];
            pocket_sync.log(&filled(strings, Key::SummarySaves, &values));
        }
        if let Some(system_saves) = &self.system_saves {
            let values = [
                ("uploaded", system_saves.uploaded),
                ("in_romm", system_saves.in_romm),
                ("not_backed_up", system_saves.not_backed_up),
            ];
            pocket_sync.log(&filled(strings, Key::SummarySystemSaves, &values));
        }
        if let Some(memories) = &self.memories {
            let values = [
                ("uploaded", memories.uploaded),
                ("in_romm", memories.in_romm),
                ("not_backed_up", memories.not_backed_up),
            ];
            pocket_sync.log(&filled(strings, Key::SummaryMemories, &values));
        }
    }
}

/// `key`'s text, filled with the counts `values`.
fn filled(strings: &Strings, key: Key, values: &[(&str, usize)]) -> String {
    let values: Vec<_> = (values.iter())
        .map(|&(name, count)| (name, count.to_string()))
        .collect();
    let values: Vec<_> = (values.iter())
        .map(|(name, count)| (*name, count.as_str()))
        .collect();
    strings.fill(key, &values)
}

/// What a sync did with the games on a platform.
#[derive(Debug, Default, PartialEq)]
pub struct GamesCount {
    added: usize,
    /// Copied again, or renamed or moved.
    updated: usize,
    unchanged: usize,
    removed: usize,
}

impl GamesCount {
    /// The games on each platform, from the manifest as it was `before` the sync and is `after` it,
    /// and the games it `copied`, by ID.
    pub fn by_platform(
        before: Option<&Manifest>,
        after: &Manifest,
        copied: &BTreeSet<u64>,
    ) -> BTreeMap<String, GamesCount> {
        let mut platforms: BTreeMap<String, GamesCount> = BTreeMap::new();
        for (id, game) in after.games_by_id() {
            let count = platforms.entry(game.platform.clone()).or_default();
            match before.and_then(|before| before.game(id)) {
                None => count.added += 1,
                Some(old) if copied.contains(&id) || !same_paths(old, game) => count.updated += 1,
                Some(_) => count.unchanged += 1,
            }
        }
        let recorded = before.into_iter().flat_map(Manifest::games_by_id);
        for (_, game) in recorded.filter(|&(id, _)| after.game(id).is_none()) {
            platforms.entry(game.platform.clone()).or_default().removed += 1;
        }
        platforms
    }

    fn add(&mut self, other: &GamesCount) {
        self.added += other.added;
        self.updated += other.updated;
        self.unchanged += other.unchanged;
        self.removed += other.removed;
    }

    /// Its row in the table, which `platform` names.
    fn row(&self, strings: &Strings, platform: &str) -> String {
        let [added, updated, unchanged, removed] =
            [self.added, self.updated, self.unchanged, self.removed].map(|count| count.to_string());
        let values = [
            ("added", added.as_str()),
            ("updated", &updated),
            ("unchanged", &unchanged),
            ("removed", &removed),
            ("platform", platform),
        ];
        strings.fill(Key::SummaryPlatform, &values)
    }
}

/// Whether `old` and `new`, records of the same game, have its files at the same paths.
fn same_paths(old: &GameRecord, new: &GameRecord) -> bool {
    let paths = |game: &GameRecord| -> BTreeSet<String> {
        game.files.iter().map(|file| file.path.clone()).collect()
    };
    paths(old) == paths(new)
}

/// The BIOS files the games need, as the card has them before any is copied.
pub struct BiosCount {
    on_pocket: usize,
    /// The paths of those that aren't there.
    missing: Vec<String>,
}

impl BiosCount {
    /// Which of `needed` `card` has.
    pub fn before(card: &Card, needed: &[&BiosFile]) -> Self {
        let paths = needed.iter().map(|bios| bios.path.as_str());
        let missing: Vec<String> = (paths.filter(|path| !card.has(path)))
            .map(String::from)
            .collect();
        BiosCount {
            on_pocket: needed.len() - missing.len(),
            missing,
        }
    }
}

/// How many saves a sync changed, how many save conflicts are left, and how many saves couldn't be
/// synced. A save with nothing to sync isn't counted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SavesCount {
    uploaded: usize,
    downloaded: usize,
    deleted: usize,
    conflicts: usize,
    /// Saves that couldn't be synced, each with a log line saying why, and errors.
    pub not_synced: usize,
}

impl SavesCount {
    /// Counts what syncing a save did.
    pub fn add(&mut self, synced: &Synced) {
        match synced {
            Synced::Uploaded => self.uploaded += 1,
            Synced::Downloaded(_) => self.downloaded += 1,
            Synced::Deleted(_) => self.deleted += 1,
            Synced::Conflict(_) => self.conflicts += 1,
            // Answers to save conflicts, which `answer` counts.
            Synced::KeptPockets { .. }
            | Synced::KeptDeletion
            | Synced::UsedRomms { .. }
            | Synced::UsedRommsDeletion { .. }
            | Synced::ChangedAgain
            | Synced::PocketsBecameCurrent
            | Synced::PocketChanged => {}
            Synced::NotAFile
            | Synced::NotPocketSave
            | Synced::LooksLikeZip
            | Synced::WrongDownload
            | Synced::GoneFromRomm => self.not_synced += 1,
            // Recorded, with nothing copied either way.
            Synced::Nothing | Synced::AlreadyInRomm | Synced::RecordDropped | Synced::Identical => {
            }
        }
    }

    /// Counts what answering a save conflict, counted before, did. One it doesn't settle is left.
    pub fn answer(&mut self, synced: &Synced) {
        if !synced.settles_conflict() {
            return;
        }
        self.conflicts = self.conflicts.saturating_sub(1);
        match synced {
            Synced::KeptPockets { .. } => self.uploaded += 1,
            Synced::UsedRomms { .. } => self.downloaded += 1,
            Synced::UsedRommsDeletion { .. } => self.deleted += 1,
            // Nothing copied either way.
            _ => {}
        }
    }

    /// Adds the counts of `other`, the sync's other pass over saves.
    pub fn merge(&mut self, other: SavesCount) {
        self.uploaded += other.uploaded;
        self.downloaded += other.downloaded;
        self.deleted += other.deleted;
        self.conflicts += other.conflicts;
        self.not_synced += other.not_synced;
    }
}

/// How many cores' system saves a sync backed up, how many RomM had already, and how many aren't
/// backed up, as the log says why.
#[derive(Debug, Default, PartialEq)]
pub struct SystemSavesCount {
    pub uploaded: usize,
    pub in_romm: usize,
    pub not_backed_up: usize,
}

/// How many of the Memories cores made a sync backed up, how many RomM had already, and how many
/// aren't backed up, as the log says why.
#[derive(Debug, Default, PartialEq)]
pub struct MemoriesCount {
    pub uploaded: usize,
    pub in_romm: usize,
    pub not_backed_up: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answered_save_conflict_counts_as_what_its_answer_did() {
        let two_left = SavesCount {
            conflicts: 2,
            ..SavesCount::default()
        };
        let mut saves = two_left;
        saves.answer(&Synced::KeptPockets { pinned: true });
        let kept = SavesCount {
            uploaded: 1,
            conflicts: 1,
            ..SavesCount::default()
        };
        assert_eq!(saves, kept);
        // Not settled, so the next sync asks again.
        saves.answer(&Synced::ChangedAgain);
        assert_eq!(saves, kept);
    }
}
