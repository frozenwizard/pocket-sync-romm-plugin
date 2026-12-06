//! What Sync now does with each chosen game, against the manifest and the card. See Architecture.md,
//! section 9.3. For now it only adds games: updates, renames and removals come with M3.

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
    /// Skip it: its file is too big to download in one go.
    TooBig,
}

/// What to do with game `game_id`, chosen as `choice`. `on_card` says whether anything is at a path
/// on the card.
pub fn plan(
    game_id: u64,
    choice: &Choice,
    manifest: &Manifest,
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
    if on_card(&choice.path) {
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
        manifest.record(12, game);
        manifest
    }

    #[test]
    fn a_new_game_with_nothing_at_its_path_is_added() {
        let manifest = Manifest::new("c1a2");
        assert_eq!(plan(12, &choice(32768), &manifest, |_| false), Plan::Add);
    }

    #[test]
    fn something_the_plugin_didnt_put_at_a_games_path_is_never_replaced() {
        let manifest = Manifest::new("c1a2");
        let on_card = |path: &str| path == PATH;
        assert_eq!(plan(12, &choice(32768), &manifest, on_card), Plan::InTheWay);
    }

    #[test]
    fn a_game_already_on_the_pocket_is_left_alone() {
        let manifest = manifest_with_tetris_at(PATH);
        let on_card = |path: &str| path == PATH;
        assert_eq!(plan(12, &choice(32768), &manifest, on_card), Plan::OnPocket);
    }

    #[test]
    fn a_game_whose_file_was_deleted_from_the_pocket_is_copied_again() {
        let manifest = manifest_with_tetris_at(PATH);
        assert_eq!(plan(12, &choice(32768), &manifest, |_| false), Plan::ReAdd);
        // Its path in RomM changed too, and something else is there now.
        let manifest = manifest_with_tetris_at("Assets/gb/common/Old.gb");
        let on_card = |path: &str| path == PATH;
        assert_eq!(plan(12, &choice(32768), &manifest, on_card), Plan::InTheWay);
    }

    #[test]
    fn a_file_over_32_mib_is_too_big_for_now() {
        let manifest = Manifest::new("c1a2");
        let plan_for = |size| plan(12, &choice(size), &manifest, |_| false);
        assert_eq!(plan_for(MAX_DOWNLOAD), Plan::Add);
        assert_eq!(plan_for(MAX_DOWNLOAD + 1), Plan::TooBig);
    }
}
