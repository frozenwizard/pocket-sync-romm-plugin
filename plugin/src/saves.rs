//! Save sync: what to do with each game's save, from the Pocket's copy, RomM's copy and the save
//! record of the last sync. See Architecture.md, section 10.

use crate::card::AtSavePath;
use crate::manifest::SaveRecord;

/// The current snapshot of a game's Pocket channel in RomM, as far as the decisions need it: RomM's
/// copy of the save (Architecture §10.3).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "save sync (M4 step 5) reads RomM's copy")
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Current<'a> {
    /// RomM's ID for the snapshot.
    pub snapshot_id: u64,
    /// Its save, or `None` when it has none, as after someone deleted the save in RomM by pushing a
    /// snapshot without one.
    pub save: Option<RommSave<'a>>,
}

/// The save a Pocket channel's current snapshot holds.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "save sync (M4 step 5) reads RomM's copy")
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RommSave<'a> {
    /// Its MD5. RomM hashes every save it takes; one without a hash is passed as `""`, which
    /// matches no card file.
    pub md5: &'a str,
    /// Whether it's a Pocket save: a single file in the Pocket's own format, from
    /// `analogue-pocket`, as the plugin pushes them. Another client, such as a libretro emulator
    /// given the Pocket channel, can push another kind, which the Pocket's cores can't read.
    pub from_pocket: bool,
}

/// What save sync does with one game's save (Architecture §10.3).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "save sync (M4 step 5) acts on the decisions")
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Nothing: neither copy changed, the save was deleted on the Pocket and stays deleted, or the
    /// game has no save on either side.
    Nothing,
    /// Upload the Pocket's copy to its Pocket channel.
    Upload,
    /// Back up the Pocket's copy, when there is one, then copy RomM's to the Pocket.
    Download,
    /// RomM's copy was deleted: back up the Pocket's copy, delete it on the Pocket and drop the save
    /// record.
    DeleteOnPocket,
    /// Both copies were deleted: drop the save record.
    DropRecord,
    /// The two copies are identical, whatever else changed: record RomM's current snapshot as the
    /// one the Pocket holds (`hold=true`). Never a save conflict.
    RecordHeld,
    /// Both copies changed since the last sync: ask which to keep.
    Conflict(Conflict),
    /// Something that isn't a file, such as a folder or a link, is at the save path. It isn't a
    /// save, so it's never read or replaced: the game's save is skipped, and the log says so.
    NotAFile,
    /// RomM's current save in the Pocket channel isn't a Pocket save (`RommSave::from_pocket`), so
    /// it's never compared or copied to the Pocket: the game's save is skipped, and the log says
    /// so, until a Pocket save is current again.
    NotPocketSave,
}

/// How each copy changed in a save conflict, which the question says (Architecture §5.4).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "save conflicts (M4 step 6) ask about them")
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Conflict {
    pub pocket: Change,
    pub romm: Change,
}

/// How one copy of a save changed since the Pocket last synced it. A deletion counts as a change.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "save conflicts (M4 step 6) ask about them")
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// It's another save than the last sync's. On RomM's side, another snapshot with a save is
    /// current: §10.3 calls it newer.
    Changed,
    /// It was deleted: on the Pocket, there's no card file; in RomM, the Pocket channel is gone or
    /// empty, or its current snapshot has no save.
    Deleted,
    /// It was never synced: there's no save record.
    New,
}

/// How one copy of a game's save compares with its save record.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SinceSync {
    Same,
    Changed,
    Deleted,
}

/// What save sync does with a game's save, given what's at its save path on the Pocket,
/// `save_path`, its save record, and RomM's copy, `current`, the current snapshot of its Pocket
/// channel: `None` when it has no Pocket channel, the recorded one is gone, or it's empty
/// (Architecture §10.3). The record is the one that applies: `GameRecord::save` leaves out one
/// whose path isn't the game's save (§7.1), and the caller passes `None` for one whose channel is
/// no longer on the game's file, so the save is compared as never synced (§10.1). The caller keeps
/// or drops such a record.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "save sync (M4 step 5) decides each game's save")
)]
pub fn decide(
    save_path: &AtSavePath,
    record: Option<&SaveRecord>,
    current: Option<Current>,
) -> Action {
    let pocket_md5 = match save_path {
        AtSavePath::NotAFile => return Action::NotAFile,
        AtSavePath::File { md5 } => Some(md5.as_str()),
        AtSavePath::Missing => None,
    };
    let romm_save = current.and_then(|current| current.save);
    if romm_save.is_some_and(|save| !save.from_pocket) {
        return Action::NotPocketSave;
    }
    let action = match record {
        Some(record) => with_record(pocket_md5, record, current),
        None => never_synced(pocket_md5.is_some(), romm_save.is_some()),
    };
    // The same save on both sides, or a run cut off after an upload and before the manifest was
    // written, is never asked about. When nothing changed, the record already says so.
    let identical =
        matches!((pocket_md5, romm_save), (Some(pocket), Some(romm)) if same_md5(pocket, romm.md5));
    match action {
        Action::Nothing => Action::Nothing,
        _ if identical => Action::RecordHeld,
        action => action,
    }
}

/// The table's action for a save with a save record (Architecture §10.3): the Pocket's copy has
/// MD5 `pocket_md5`, or there's no card file, and RomM's copy is `current`, as `decide` takes it.
fn with_record(pocket_md5: Option<&str>, record: &SaveRecord, current: Option<Current>) -> Action {
    let pocket = match pocket_md5 {
        Some(md5) if same_md5(md5, &record.base_md5) => SinceSync::Same,
        Some(_) => SinceSync::Changed,
        None => SinceSync::Deleted,
    };
    let romm = match current {
        Some(current) if current.snapshot_id == record.romm_snapshot_id => SinceSync::Same,
        // A newer snapshot holding the save the Pocket holds, as restoring that snapshot in RomM
        // makes, isn't a change.
        Some(Current {
            save: Some(save), ..
        }) if same_md5(save.md5, &record.romm_content_hash) => SinceSync::Same,
        Some(Current { save: Some(_), .. }) => SinceSync::Changed,
        Some(Current { save: None, .. }) | None => SinceSync::Deleted,
    };
    match (pocket, romm) {
        (SinceSync::Same, SinceSync::Same) => Action::Nothing,
        (SinceSync::Changed, SinceSync::Same) => Action::Upload,
        (SinceSync::Same, SinceSync::Changed) => Action::Download,
        (SinceSync::Same, SinceSync::Deleted) => Action::DeleteOnPocket,
        (SinceSync::Changed, SinceSync::Changed) => conflict(Change::Changed, Change::Changed),
        (SinceSync::Changed, SinceSync::Deleted) => conflict(Change::Changed, Change::Deleted),
        // A save deleted on the Pocket stays deleted until RomM's copy changes.
        (SinceSync::Deleted, SinceSync::Same) => Action::Nothing,
        (SinceSync::Deleted, SinceSync::Changed) => conflict(Change::Deleted, Change::Changed),
        (SinceSync::Deleted, SinceSync::Deleted) => Action::DropRecord,
    }
}

/// The table's action for a save without a save record, never synced (Architecture §10.3): whether
/// the Pocket has a card file, and whether RomM's current snapshot has a save.
fn never_synced(on_pocket: bool, in_romm: bool) -> Action {
    match (on_pocket, in_romm) {
        (true, true) => conflict(Change::New, Change::New),
        (true, false) => Action::Upload,
        (false, true) => Action::Download,
        (false, false) => Action::Nothing,
    }
}

/// A save conflict between the Pocket's copy, changed as `pocket` says, and RomM's.
fn conflict(pocket: Change, romm: Change) -> Action {
    Action::Conflict(Conflict { pocket, romm })
}

/// Whether two MD5s in hex are the same. RomM writes them in lowercase, but a manifest edited by
/// hand may not.
fn same_md5(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYNCED: &str = "0f343b0931126a20f133d67c2b018a3b";
    const PLAYED: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
    const ELSEWHERE: &str = "5d41402abc4b2a76b9719d911017c592";

    /// Metroid Fusion's save record: the Pocket holds snapshot 991, whose save is the card file it
    /// synced.
    fn record() -> SaveRecord {
        SaveRecord {
            path: "Saves/gba/common/Metroid Fusion (USA).sav".into(),
            base_md5: SYNCED.into(),
            romm_channel_id: "0193b8e2-7c4a-7d10-9f3e-5a2b8c1d4e6f".into(),
            romm_file_id: 5678,
            romm_snapshot_id: 991,
            romm_content_hash: SYNCED.into(),
        }
    }

    fn card_file(md5: &str) -> AtSavePath {
        AtSavePath::File { md5: md5.into() }
    }

    /// A Pocket save with MD5 `md5`.
    fn pocket_save(md5: &str) -> Option<RommSave<'_>> {
        Some(RommSave {
            md5,
            from_pocket: true,
        })
    }

    /// The snapshot the record says the Pocket holds.
    fn recorded() -> Option<Current<'static>> {
        Some(Current {
            snapshot_id: 991,
            save: pocket_save(SYNCED),
        })
    }

    /// Another snapshot, with a save, made in RomM since the last sync.
    fn newer(md5: &'static str) -> Option<Current<'static>> {
        Some(Current {
            snapshot_id: 1004,
            save: pocket_save(md5),
        })
    }

    /// A snapshot without a save, as a push that deletes the save in RomM makes.
    fn without_a_save() -> Option<Current<'static>> {
        Some(Current {
            snapshot_id: 1004,
            save: None,
        })
    }

    #[test]
    fn a_save_unchanged_on_both_sides_is_left_alone() {
        let action = decide(&card_file(SYNCED), Some(&record()), recorded());
        assert_eq!(action, Action::Nothing);
    }

    #[test]
    fn a_save_changed_on_the_pocket_is_uploaded() {
        let action = decide(&card_file(PLAYED), Some(&record()), recorded());
        assert_eq!(action, Action::Upload);
    }

    #[test]
    fn a_save_changed_in_romm_is_downloaded() {
        let action = decide(&card_file(SYNCED), Some(&record()), newer(ELSEWHERE));
        assert_eq!(action, Action::Download);
    }

    #[test]
    fn a_save_deleted_in_romm_is_deleted_on_the_pocket() {
        let record = record();
        let gone = decide(&card_file(SYNCED), Some(&record), None);
        let emptied = decide(&card_file(SYNCED), Some(&record), without_a_save());
        assert_eq!(gone, Action::DeleteOnPocket);
        assert_eq!(emptied, Action::DeleteOnPocket);
    }

    #[test]
    fn a_save_changed_on_the_pocket_and_changed_or_deleted_in_romm_is_a_conflict() {
        let record = record();
        let changed = decide(&card_file(PLAYED), Some(&record), newer(ELSEWHERE));
        let deleted = decide(&card_file(PLAYED), Some(&record), without_a_save());
        let gone = decide(&card_file(PLAYED), Some(&record), None);
        assert_eq!(changed, conflict(Change::Changed, Change::Changed));
        assert_eq!(deleted, conflict(Change::Changed, Change::Deleted));
        assert_eq!(gone, conflict(Change::Changed, Change::Deleted));
    }

    #[test]
    fn a_save_deleted_on_the_pocket_stays_deleted() {
        let action = decide(&AtSavePath::Missing, Some(&record()), recorded());
        assert_eq!(action, Action::Nothing);
    }

    #[test]
    fn a_save_deleted_on_the_pocket_and_changed_in_romm_is_a_conflict() {
        let action = decide(&AtSavePath::Missing, Some(&record()), newer(ELSEWHERE));
        assert_eq!(action, conflict(Change::Deleted, Change::Changed));
    }

    #[test]
    fn a_save_deleted_on_both_sides_loses_its_record() {
        let record = record();
        let gone = decide(&AtSavePath::Missing, Some(&record), None);
        let emptied = decide(&AtSavePath::Missing, Some(&record), without_a_save());
        assert_eq!(gone, Action::DropRecord);
        assert_eq!(emptied, Action::DropRecord);
    }

    #[test]
    fn a_save_never_synced_is_uploaded_when_romm_has_none() {
        let no_channel = decide(&card_file(PLAYED), None, None);
        let no_save = decide(&card_file(PLAYED), None, without_a_save());
        assert_eq!(no_channel, Action::Upload);
        assert_eq!(no_save, Action::Upload);
    }

    #[test]
    fn romms_save_comes_down_when_the_pocket_has_none_and_none_was_synced() {
        let action = decide(&AtSavePath::Missing, None, newer(ELSEWHERE));
        assert_eq!(action, Action::Download);
    }

    #[test]
    fn a_save_never_synced_on_both_sides_is_a_conflict() {
        let action = decide(&card_file(PLAYED), None, newer(ELSEWHERE));
        assert_eq!(action, conflict(Change::New, Change::New));
    }

    #[test]
    fn a_game_without_a_save_anywhere_is_left_alone() {
        let no_channel = decide(&AtSavePath::Missing, None, None);
        let no_save = decide(&AtSavePath::Missing, None, without_a_save());
        assert_eq!(no_channel, Action::Nothing);
        assert_eq!(no_save, Action::Nothing);
    }

    #[test]
    fn the_same_save_on_both_sides_is_never_a_conflict() {
        let never_synced = decide(&card_file(PLAYED), None, newer(PLAYED));
        assert_eq!(never_synced, Action::RecordHeld);
    }

    #[test]
    fn a_newer_snapshot_holding_the_pockets_save_is_recorded_without_downloading_it() {
        // The Pocket's save didn't change. RomM answered its last push with a save of the same
        // identity but other bytes, and a newer snapshot now holds the card file's bytes.
        let record = SaveRecord {
            base_md5: PLAYED.into(),
            romm_content_hash: ELSEWHERE.into(),
            ..record()
        };
        let action = decide(&card_file(PLAYED), Some(&record), newer(PLAYED));
        assert_eq!(action, Action::RecordHeld);
    }

    #[test]
    fn a_restored_copy_of_the_snapshot_the_pocket_holds_isnt_a_change_in_romm() {
        // Restoring snapshot 991 in RomM makes snapshot 1004, with the same save.
        let record = record();
        let changed = decide(&card_file(PLAYED), Some(&record), newer(SYNCED));
        let deleted = decide(&AtSavePath::Missing, Some(&record), newer(SYNCED));
        assert_eq!(changed, Action::Upload);
        assert_eq!(deleted, Action::Nothing);
    }

    #[test]
    fn the_recorded_snapshot_is_the_same_whatever_its_save() {
        let emptied = Some(Current {
            snapshot_id: 991,
            save: None,
        });
        let action = decide(&card_file(SYNCED), Some(&record()), emptied);
        assert_eq!(action, Action::Nothing);
    }

    #[test]
    fn a_save_in_the_pocket_channel_that_isnt_a_pocket_save_is_skipped() {
        let other_client = Some(Current {
            snapshot_id: 1004,
            save: Some(RommSave {
                md5: ELSEWHERE,
                from_pocket: false,
            }),
        });
        let synced = decide(&card_file(SYNCED), Some(&record()), other_client);
        let never_synced = decide(&AtSavePath::Missing, None, other_client);
        assert_eq!(synced, Action::NotPocketSave);
        assert_eq!(never_synced, Action::NotPocketSave);
    }

    #[test]
    fn a_run_cut_off_after_an_upload_records_the_upload_instead_of_asking() {
        // The upload made snapshot 1004 from the card file, and the manifest still records 991.
        let action = decide(&card_file(PLAYED), Some(&record()), newer(PLAYED));
        assert_eq!(action, Action::RecordHeld);
    }

    #[test]
    fn a_card_file_back_to_the_recorded_snapshots_save_is_recorded_without_uploading() {
        // RomM answered an earlier push with a save of the same identity but other bytes, so the
        // recorded snapshot's save isn't the card file the record was made from.
        let mut record = record();
        record.base_md5 = ELSEWHERE.into();
        let action = decide(&card_file(SYNCED), Some(&record), recorded());
        assert_eq!(action, Action::RecordHeld);
    }

    #[test]
    fn md5s_are_compared_without_regard_to_capitals() {
        let mut record = record();
        record.base_md5 = SYNCED.to_uppercase();
        let action = decide(&card_file(SYNCED), Some(&record), recorded());
        assert_eq!(action, Action::Nothing);
    }

    #[test]
    fn something_at_the_save_path_that_isnt_a_file_is_skipped_whatever_romm_has() {
        let record = record();
        let synced = decide(&AtSavePath::NotAFile, Some(&record), newer(ELSEWHERE));
        let never_synced = decide(&AtSavePath::NotAFile, None, newer(ELSEWHERE));
        assert_eq!(synced, Action::NotAFile);
        assert_eq!(never_synced, Action::NotAFile);
    }
}
