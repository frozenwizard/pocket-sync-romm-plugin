//! What Sync now does with each chosen game, and with the games taken out of the collection,
//! against the manifest and the card. See Architecture.md, section 9.3. What changed in RomM is
//! told from what RomM says about each file against what the manifest recorded: the card's files
//! are never read for it.

use std::collections::BTreeSet;

use crate::card::{self, AssetPath};
use crate::choose::{Choice, Unpack};
use crate::hash::same_md5;
use crate::manifest::{GameRecord, Manifest};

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
    /// Nothing: its files are on the Pocket, and RomM's file is the one they came from.
    OnPocket,
    /// Copy RomM's file over the managed file at this path, keeping its name: RomM's file changed,
    /// or was renamed in a way that can't be shown to be the same file.
    Update(AssetPath),
    /// Copy RomM's file to the choice's path, then delete the managed file at this path and move its
    /// saves: RomM has another file for the game now, under another name.
    Replace(AssetPath),
    /// Rename the managed file, and its saves, from `from` to `to`: RomM renamed its file, which is
    /// the same file.
    Rename { from: AssetPath, to: AssetPath },
    /// Keep its name: RomM renamed its file, but something is already at this path, its new one.
    RenameBlocked(String),
    /// Skip it: something the plugin didn't put there is already at its path, and is never
    /// replaced (Architecture §13, rule 1).
    InTheWay,
    /// Skip it: the plugin put this game, which stays on the Pocket, at its path.
    SamePath(u64),
    /// Skip it: its file is too big to download in one go.
    TooBig,
    /// Leave it: the manifest records it at this path, outside `Assets/`, which the plugin never
    /// changes (`card::in_assets`).
    NotInAssets(String),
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

/// What to do with game `game_id`, chosen as `choice`. A game already on the Pocket stays in its
/// folder, so its choice is in that folder (`Choice::in_folder`). `removing` are the games this
/// sync removes, which it does before copying or renaming any, so their paths are free. `on_card`
/// says whether anything is at a path on the card.
pub fn plan(
    game_id: u64,
    choice: &Choice,
    manifest: &Manifest,
    removing: &BTreeSet<u64>,
    on_card: impl Fn(&str) -> bool,
) -> Plan {
    let recorded = manifest.game(game_id);
    if let Some(record) = recorded
        && record.is_on_card(&on_card)
    {
        return changes(game_id, record, choice, manifest, removing, &on_card);
    }
    if choice.file.size > MAX_DOWNLOAD {
        return Plan::TooBig;
    }
    if let Some(skip) = taken(game_id, &choice.path, manifest, removing, &on_card) {
        return skip;
    }
    match recorded {
        Some(_) => Plan::ReAdd,
        None => Plan::Add,
    }
}

/// What changed in RomM about game `game_id`, on the Pocket as `record`, now chosen as `choice`:
/// RomM's file against the one the manifest says it came from (Architecture §9.3).
fn changes(
    game_id: u64,
    record: &GameRecord,
    choice: &Choice,
    manifest: &Manifest,
    removing: &BTreeSet<u64>,
    on_card: &impl Fn(&str) -> bool,
) -> Plan {
    let Some(file) = record.file() else {
        return Plan::OnPocket;
    };
    let romm = &choice.file;
    // `None` unless both RomM and the manifest have a hash for it.
    let same_hash = match (romm.md5.as_deref(), file.romm_file_md5.as_deref()) {
        (Some(now), Some(then)) => Some(same_md5(now, then)),
        _ => None,
    };
    let changed = same_hash.map_or(romm.size != file.romm_file_size, |same| !same);
    let renamed = romm.name != file.romm_file_name;
    let moves = moves(choice, &file.path);
    enum Change {
        Update,
        Replace,
        Rename,
    }
    let change = if romm.id != file.romm_file_id {
        // The file it came from is gone from RomM, or its cores no longer take it.
        match moves {
            true => Change::Replace,
            false => Change::Update,
        }
    } else if changed || renamed && same_hash.is_none() {
        Change::Update
    } else if renamed && moves {
        Change::Rename
    } else {
        // Unchanged, or renamed in RomM without changing its name on the card, as a zip is when
        // the file inside keeps its name.
        return Plan::OnPocket;
    };
    let Some(at) = AssetPath::new(&file.path) else {
        return Plan::NotInAssets(file.path.clone());
    };
    match change {
        Change::Update | Change::Replace if romm.size > MAX_DOWNLOAD => Plan::TooBig,
        Change::Update => Plan::Update(at),
        Change::Replace => match taken(game_id, &choice.path, manifest, removing, on_card) {
            Some(skip) => skip,
            None => Plan::Replace(at),
        },
        Change::Rename => {
            let to = renamed_to(choice, &file.path);
            match (
                AssetPath::new(&to),
                taken(game_id, &to, manifest, removing, on_card),
            ) {
                (Some(to), None) => Plan::Rename { from: at, to },
                _ => Plan::RenameBlocked(to),
            }
        }
    }
}

/// Whether `choice` puts its game somewhere other than `recorded`, its path now, as the card
/// compares names. A zip RomM didn't list gets its extension from the file inside, so only its
/// name without the extension is known.
fn moves(choice: &Choice, recorded: &str) -> bool {
    match &choice.unpack {
        Unpack::Unlisted { stem, .. } => !card::same_path(stem, without_extension(recorded)),
        _ => !card::same_path(&choice.path, recorded),
    }
}

/// Where `choice` renames its game, on the card at `recorded`, to. A zip RomM didn't list can still
/// have hashes, over its bytes, so it can be renamed; its choice has the platform's first extension
/// until a download shows the file inside, which isn't downloaded for a rename, so the file keeps
/// the extension it has.
fn renamed_to(choice: &Choice, recorded: &str) -> String {
    match (&choice.unpack, extension(recorded)) {
        (Unpack::Unlisted { stem, .. }, Some(extension)) => format!("{stem}.{extension}"),
        _ => choice.path.clone(),
    }
}

/// `path` without its file's extension.
fn without_extension(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, extension)) if !extension.contains('/') => stem,
        _ => path,
    }
}

/// The extension of `path`'s file, without its dot.
fn extension(path: &str) -> Option<&str> {
    path.rsplit_once('.')
        .map(|(_, extension)| extension)
        .filter(|extension| !extension.contains('/'))
}

/// Why nothing of game `game_id` can go at `path`: a game that stays on the Pocket holds it, or
/// something the plugin didn't put there is there. `None` when it's free, as it is when only games
/// this sync removes hold it, since their files are deleted first.
fn taken(
    game_id: u64,
    path: &str,
    manifest: &Manifest,
    removing: &BTreeSet<u64>,
    on_card: &impl Fn(&str) -> bool,
) -> Option<Plan> {
    let mut others = manifest
        .games_at(path)
        .map(|(id, _)| id)
        .filter(|&id| id != game_id)
        .peekable();
    let held = others.peek().is_some();
    if let Some(staying) = others.find(|id| !removing.contains(id)) {
        return Some(Plan::SamePath(staying));
    }
    (!held && on_card(path)).then_some(Plan::InTheWay)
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

    const MD5: &str = "982ed5d2b12a0377eb14bcdc4123744e";
    const RENAMED: &str = "Assets/gb/common/Tetris (World) (Rev 1).gb";

    /// The manifest recording Tetris on the Pocket, with RomM's MD5 for its file.
    fn hashed_tetris() -> Manifest {
        let mut manifest = manifest_with_tetris_at(PATH);
        manifest.game_mut(12).unwrap().files[0].romm_file_md5 = Some(MD5.into());
        manifest
    }

    /// What to do with Tetris, on the Pocket at `PATH`, chosen now as `choice`.
    fn plan_on_pocket(choice: &Choice, manifest: &Manifest) -> Plan {
        plan_tetris(choice, manifest, |path| path == PATH)
    }

    fn at(path: &str) -> AssetPath {
        AssetPath::new(path).unwrap()
    }

    #[test]
    fn a_game_whose_file_changed_in_romm_is_updated_in_place() {
        let manifest = hashed_tetris();
        let fixed = test_choice("Tetris (World).gb", 32768, Some("f".repeat(32)));
        assert_eq!(plan_on_pocket(&fixed, &manifest), Plan::Update(at(PATH)));
        let same = test_choice("Tetris (World).gb", 32768, Some(MD5.to_uppercase()));
        assert_eq!(plan_on_pocket(&same, &manifest), Plan::OnPocket);
        // Without RomM's hash, by its size.
        let manifest = manifest_with_tetris_at(PATH);
        assert_eq!(
            plan_on_pocket(&choice(65536), &manifest),
            Plan::Update(at(PATH))
        );
        assert_eq!(plan_on_pocket(&choice(32768), &manifest), Plan::OnPocket);
        let huge = choice(MAX_DOWNLOAD + 1);
        assert_eq!(plan_on_pocket(&huge, &manifest), Plan::TooBig);
    }

    #[test]
    fn a_file_renamed_in_romm_is_renamed_on_the_pocket_when_its_hash_says_its_the_same() {
        let manifest = hashed_tetris();
        let renamed = test_choice("Tetris (World) (Rev 1).gb", 32768, Some(MD5.into()));
        let rename = Plan::Rename {
            from: at(PATH),
            to: at(RENAMED),
        };
        assert_eq!(plan_on_pocket(&renamed, &manifest), rename);
        // Something is already at its new name.
        let both = |path: &str| path == PATH || path == RENAMED;
        let blocked = Plan::RenameBlocked(RENAMED.into());
        assert_eq!(plan_tetris(&renamed, &manifest, both), blocked);
        // Without hashes on both sides, it can't be shown to be the same file.
        let unhashed = test_choice("Tetris (World) (Rev 1).gb", 32768, None);
        assert_eq!(plan_on_pocket(&unhashed, &manifest), Plan::Update(at(PATH)));
    }

    #[test]
    fn a_game_from_a_zip_romm_didnt_list_keeps_its_extension_when_renamed() {
        let manifest = hashed_tetris();
        // RomM hashed the zip as it is, since it can't look inside, and the file inside is a `.gb`.
        let mut renamed = test_choice("Tetris (World) (Rev 1).zip", 32768, Some(MD5.into()));
        renamed.path = "Assets/gb/common/Tetris (World) (Rev 1).gbc".into();
        renamed.unpack = Unpack::Unlisted {
            extensions: vec!["gbc".into(), "gb".into()],
            stem: "Assets/gb/common/Tetris (World) (Rev 1)".into(),
            region_order: Vec::new(),
        };
        let rename = Plan::Rename {
            from: at(PATH),
            to: at(RENAMED),
        };
        assert_eq!(plan_on_pocket(&renamed, &manifest), rename);
    }

    #[test]
    fn a_rename_that_keeps_the_name_on_the_pocket_changes_nothing_there() {
        let manifest = hashed_tetris();
        // A zip renamed in RomM, the file inside keeping its name.
        let mut zipped = test_choice("Tetris.zip", 32768, Some(MD5.into()));
        zipped.path = PATH.into();
        assert_eq!(plan_on_pocket(&zipped, &manifest), Plan::OnPocket);
        let capitals = test_choice("TETRIS (WORLD).GB", 32768, Some(MD5.into()));
        assert_eq!(plan_on_pocket(&capitals, &manifest), Plan::OnPocket);
    }

    #[test]
    fn another_file_in_romm_for_a_game_replaces_its_old_one() {
        let manifest = hashed_tetris();
        let mut other = test_choice("Tetris (World) (Rev 1).gb", 32768, Some(MD5.into()));
        other.file.id = 32;
        assert_eq!(plan_on_pocket(&other, &manifest), Plan::Replace(at(PATH)));
        let both = |path: &str| path == PATH || path == RENAMED;
        assert_eq!(plan_tetris(&other, &manifest, both), Plan::InTheWay);
        // Under the old file's name, it's copied over it.
        let mut same_name = test_choice("Tetris (World).gb", 32768, Some(MD5.into()));
        same_name.file.id = 32;
        assert_eq!(
            plan_on_pocket(&same_name, &manifest),
            Plan::Update(at(PATH))
        );
    }

    #[test]
    fn a_game_recorded_outside_assets_is_never_changed() {
        let outside = "romm-sync/device.json";
        let mut manifest = manifest_with_tetris_at(outside);
        let on_card = |path: &str| path == outside;
        assert_eq!(
            plan_tetris(&choice(32768), &manifest, on_card),
            Plan::OnPocket
        );
        let changed = choice(65536);
        let not_in_assets = Plan::NotInAssets(outside.into());
        assert_eq!(plan_tetris(&changed, &manifest, on_card), not_in_assets);
        manifest.game_mut(12).unwrap().files[0].path = "Assets/../romm-sync/device.json".into();
        let on_card = |_: &str| true;
        let climbing = Plan::NotInAssets("Assets/../romm-sync/device.json".into());
        assert_eq!(plan_tetris(&changed, &manifest, on_card), climbing);
    }

    #[test]
    fn a_file_over_32_mib_is_too_big_for_now() {
        let manifest = Manifest::new("c1a2");
        let plan_for = |size| plan_tetris(&choice(size), &manifest, |_| false);
        assert_eq!(plan_for(MAX_DOWNLOAD), Plan::Add);
        assert_eq!(plan_for(MAX_DOWNLOAD + 1), Plan::TooBig);
    }
}
