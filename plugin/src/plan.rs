//! What Sync now does with each chosen game, and with the games taken out of the collection,
//! against the manifest and the card. See Architecture.md, section 9.3. Updates and renames come
//! later in M3.

use std::collections::BTreeSet;

use crate::choose::Choice;
use crate::manifest::Manifest;

/// The biggest file the plugin downloads, until downloads come in pieces: the biggest Game Boy
/// Advance cartridge, 32 MiB.
pub const MAX_DOWNLOAD: u64 = 32 * 1024 * 1024;

/// What to do with a chosen game.
#[derive(Debug, PartialEq)]
pub enum Plan {
    /// Copy it: it isn't on the Pocket yet.
    Add,
    /// Copy it again: the plugin put it on the Pocket, but its file is gone.
    ReAdd,
    /// Nothing: its files are on the Pocket.
    OnPocket,
    /// Skip it: something the plugin didn't put there is already at its path, and is never
    /// replaced (Architecture §13, rule 1).
    InTheWay,
    /// Skip it: the plugin put this game, which stays on the Pocket, at its path.
    SamePath(u64),
    /// Skip it: its file is too big to download in one go.
    TooBig,
}

/// The games `manifest` records that aren't among `in_collection`, the IDs of the collection's
/// games: Sync now removes them. RomM lists a physical game, or one whose file it can't find, in the
/// collection all the same, so it's never removed.
pub fn removals(manifest: &Manifest, in_collection: &BTreeSet<u64>) -> BTreeSet<u64> {
    manifest
        .games_by_id()
        .map(|(id, _)| id)
        .filter(|id| !in_collection.contains(id))
        .collect()
}

/// What to do with game `game_id`, chosen as `choice`. `removing` are the games this sync removes,
/// which it does before copying any, so their paths are free. `on_card` says whether anything is at
/// a path on the card.
pub fn plan(
    game_id: u64,
    choice: &Choice,
    manifest: &Manifest,
    removing: &BTreeSet<u64>,
    on_card: impl Fn(&str) -> bool,
) -> Plan {
    let recorded = manifest.game(game_id);
    if let Some(record) = recorded
        && record.files.iter().all(|file| on_card(&file.path))
    {
        return Plan::OnPocket;
    }
    if choice.file.size > MAX_DOWNLOAD {
        return Plan::TooBig;
    }
    let mut others = manifest
        .games_at(&choice.path)
        .map(|(id, _)| id)
        .filter(|&id| id != game_id)
        .peekable();
    let held = others.peek().is_some();
    if let Some(staying) = others.find(|id| !removing.contains(id)) {
        return Plan::SamePath(staying);
    }
    // A path held only by games this sync removes is free: their files are deleted first.
    if !held && on_card(&choice.path) {
        return Plan::InTheWay;
    }
    match recorded {
        Some(_) => Plan::ReAdd,
        None => Plan::Add,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::choose::test_choice;
    use crate::manifest::{FileRecord, GameRecord, Source};

    const PATH: &str = "Assets/gb/common/Tetris (World).gb";

    fn choice(size: u64) -> Choice {
        test_choice("Tetris (World).gb", size, None)
    }

    /// A manifest recording Tetris, game 12, at `path`.
    fn manifest_with_tetris_at(path: &str) -> Manifest {
        let mut manifest = Manifest::new("c1a2");
        record_at(&mut manifest, 12, path);
        manifest
    }

    /// Records game `id` in `manifest`, as Tetris at `path`.
    fn record_at(manifest: &mut Manifest, id: u64, path: &str) {
        let file = FileRecord {
            path: path.into(),
            size: 32768,
            md5: "982ed5d2b12a0377eb14bcdc4123744e".into(),
            romm_file_id: 31,
            romm_file_name: "Tetris (World).gb".into(),
            romm_file_size: 32768,
            romm_file_md5: None,
            source: Source::File,
        };
        let game = GameRecord {
            name: "Tetris".into(),
            platform: "gb".into(),
            files: vec![file],
            added_at: "2026-12-05T09:00:00Z".into(),
        };
        manifest.record(id, game);
    }

    /// What to do with Tetris, game 12, when this sync removes nothing.
    fn plan_tetris(choice: &Choice, manifest: &Manifest, on_card: impl Fn(&str) -> bool) -> Plan {
        plan(12, choice, manifest, &BTreeSet::new(), on_card)
    }

    #[test]
    fn a_new_game_with_nothing_at_its_path_is_added() {
        let manifest = Manifest::new("c1a2");
        assert_eq!(plan_tetris(&choice(32768), &manifest, |_| false), Plan::Add);
    }

    #[test]
    fn something_the_plugin_didnt_put_at_a_games_path_is_never_replaced() {
        let manifest = Manifest::new("c1a2");
        let on_card = |path: &str| path == PATH;
        assert_eq!(
            plan_tetris(&choice(32768), &manifest, on_card),
            Plan::InTheWay
        );
    }

    #[test]
    fn a_game_already_on_the_pocket_is_left_alone() {
        let manifest = manifest_with_tetris_at(PATH);
        let on_card = |path: &str| path == PATH;
        assert_eq!(
            plan_tetris(&choice(32768), &manifest, on_card),
            Plan::OnPocket
        );
    }

    #[test]
    fn a_game_whose_file_was_deleted_from_the_pocket_is_copied_again() {
        let manifest = manifest_with_tetris_at(PATH);
        assert_eq!(
            plan_tetris(&choice(32768), &manifest, |_| false),
            Plan::ReAdd
        );
        // Its path in RomM changed too, and something else is there now.
        let manifest = manifest_with_tetris_at("Assets/gb/common/Old.gb");
        let on_card = |path: &str| path == PATH;
        assert_eq!(
            plan_tetris(&choice(32768), &manifest, on_card),
            Plan::InTheWay
        );
    }

    #[test]
    fn games_taken_out_of_the_collection_are_removed() {
        let mut manifest = manifest_with_tetris_at(PATH);
        record_at(&mut manifest, 40, "Assets/gb/common/Pong.gb");
        record_at(&mut manifest, 41, "Assets/gb/common/Qix.gb");
        let in_collection = BTreeSet::from([12, 41, 99]);
        assert_eq!(removals(&manifest, &in_collection), BTreeSet::from([40]));
        assert_eq!(removals(&manifest, &BTreeSet::new()).len(), 3);
    }

    #[test]
    fn a_path_another_game_on_the_pocket_holds_is_never_used() {
        let mut manifest = Manifest::new("c1a2");
        record_at(&mut manifest, 40, "Assets/gb/common/TETRIS (World).gb");
        let on_card = |path: &str| path.eq_ignore_ascii_case(PATH);
        let removing = BTreeSet::new();
        let plan_for = |removing| plan(12, &choice(32768), &manifest, removing, on_card);
        assert_eq!(plan_for(&removing), Plan::SamePath(40));
        // Unless this sync removes that game first.
        assert_eq!(plan_for(&BTreeSet::from([40])), Plan::Add);
    }

    #[test]
    fn a_path_two_games_hold_is_free_only_when_both_are_removed() {
        // A manifest from before the plugin stopped writing over files.
        let mut manifest = Manifest::new("c1a2");
        record_at(&mut manifest, 40, PATH);
        record_at(&mut manifest, 41, PATH);
        let plan_for =
            |removing: &BTreeSet<u64>| plan(12, &choice(32768), &manifest, removing, |_| true);
        assert_eq!(plan_for(&BTreeSet::from([40])), Plan::SamePath(41));
        assert_eq!(plan_for(&BTreeSet::from([41])), Plan::SamePath(40));
        assert_eq!(plan_for(&BTreeSet::from([40, 41])), Plan::Add);
    }

    #[test]
    fn a_file_over_32_mib_is_too_big_for_now() {
        let manifest = Manifest::new("c1a2");
        let plan_for = |size| plan_tetris(&choice(size), &manifest, |_| false);
        assert_eq!(plan_for(MAX_DOWNLOAD), Plan::Add);
        assert_eq!(plan_for(MAX_DOWNLOAD + 1), Plan::TooBig);
    }
}
