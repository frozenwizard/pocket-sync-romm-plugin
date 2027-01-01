//! Save sync: what to do with each game's save, from the Pocket's copy, RomM's copy and the save
//! record of the last sync. See Architecture.md, section 10.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::card::{AssetPath, AtSavePath, Card, FileError, IoProblem, PocketId, SAVE_EXTENSION};
use crate::hash;
use crate::manifest::{Manifest, SaveRecord};
use crate::pocket_sync::PocketSync;
use crate::romm::snapshots::{self, Channel, Listing, Push, Pushed, Snapshot};
use crate::romm::{BaseUrl, ListError, RequestError, SignIn};
use crate::store::{Backup, Backups};

/// How a save that RomM would take for a zip starts: RomM reads bytes as a zip when an archive
/// starts at the first byte, so such a save fails its check as a single file
/// (docs/developer/research/romm-api.md, gotcha 19).
const ZIP_START: &[u8] = b"PK\x03\x04";

/// The current snapshot of a game's Pocket channel in RomM, as far as the decisions need it: RomM's
/// copy of the save (Architecture §10.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Current<'a> {
    /// RomM's ID for the snapshot.
    pub snapshot_id: u64,
    /// Its save, or `None` when it has none, as after someone deleted the save in RomM by pushing a
    /// snapshot without one.
    pub save: Option<RommSave<'a>>,
}

/// The save a Pocket channel's current snapshot holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RommSave<'a> {
    /// Its MD5. RomM hashes every save it takes; one without a hash is passed as `""`, which
    /// matches no card file.
    pub md5: &'a str,
    /// Whether it's a Pocket save (`Snapshot::holds_pocket_save`). Another client, such as a
    /// libretro emulator given the Pocket channel, can push another kind, which the Pocket's cores
    /// can't read.
    pub from_pocket: bool,
}

/// What save sync does with one game's save (Architecture §10.3).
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Conflict {
    pub pocket: Change,
    pub romm: Change,
}

/// How one copy of a save changed since the Pocket last synced it. A deletion counts as a change.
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

/// What save sync reaches: the card, the backups on the computer, and RomM.
pub struct SaveSync<'a> {
    pub card: &'a Card,
    pub backups: &'a Backups,
    pub base: &'a BaseUrl,
    pub sign_in: &'a SignIn,
    /// The Pocket, whose ID names its channels and its backups.
    pub pocket: PocketId,
    /// The label of the Pocket's channels (`snapshots::pocket_label`).
    pub label: String,
    /// The time now, as `clock::now` writes it, which names backups.
    pub now: fn() -> String,
}

/// A game in the manifest whose save a sync syncs.
#[derive(Clone, Debug, PartialEq)]
pub struct SaveGame {
    pub game_id: u64,
    /// Its name, for the log.
    pub name: String,
    /// The file on the card its save is named after: its own, or a Neo Geo game's instance JSON.
    pub path: AssetPath,
    /// The RomM file its file was copied from, whose Pocket channel holds its save (Architecture
    /// §10.1).
    pub file_id: u64,
    /// Whether that file is a Neo Geo game's program RomM has no hash of. RomM can't tell it from
    /// other games', which have the same name, so its channels could be another game's.
    pub file_not_hashed: bool,
    /// The core that writes its save, to say in RomM. `None` when any of its platform's cores may
    /// have.
    pub core: Option<&'static str>,
    /// Its save record, when the record's path is `save_path`.
    pub record: Option<SaveRecord>,
}

impl SaveGame {
    /// Where its save is on the card.
    pub fn save_path(&self) -> String {
        self.path.save(SAVE_EXTENSION)
    }
}

/// What became of a game's save.
#[derive(Debug, PartialEq)]
pub enum Synced {
    /// Nothing: neither copy changed, or the save was deleted on the Pocket and stays deleted.
    Nothing,
    /// The Pocket's copy was uploaded, and is RomM's current now.
    Uploaded,
    /// The Pocket's copy was uploaded, and RomM's current already held it, or one RomM counts as
    /// the same.
    AlreadyInRomm,
    /// RomM's copy was copied to the Pocket, after the Pocket's was backed up here, when it had one.
    Downloaded(Option<PathBuf>),
    /// The save was deleted in RomM, so it was deleted on the Pocket, after a backup here.
    Deleted(PathBuf),
    /// The save was deleted on the Pocket and in RomM, so its record was dropped.
    RecordDropped,
    /// The two copies are identical, and RomM's current is recorded as the one the Pocket holds.
    Identical,
    /// Something that isn't a file is at its save path, so it isn't synced.
    NotAFile,
    /// RomM's current save in the Pocket channel isn't a Pocket save, so it isn't synced.
    NotPocketSave,
    /// Both copies changed since the last sync: a save conflict to ask about. Nothing changed.
    Conflict(Box<SaveConflict>),
    /// Keep Pocket's: the Pocket's copy was uploaded, and is RomM's current now. RomM's copy was
    /// pinned first, when there was one, so it's kept.
    KeptPockets { pinned: bool },
    /// Keep Pocket's, which deleted its copy: the save stays deleted on the Pocket, and RomM's
    /// current is recorded as the one it holds. RomM keeps its copy, pinned.
    KeptDeletion,
    /// Use RomM's: RomM's copy was copied to the Pocket. The Pocket's copy, when it had one, was
    /// backed up here, and kept in RomM as a pinned branch when its Pocket channel was there.
    UsedRomms {
        backup: Option<PathBuf>,
        pinned: bool,
    },
    /// Use RomM's, which deleted its copy: the save was deleted on the Pocket too, after a backup
    /// here, and kept in RomM as a pinned branch when its Pocket channel was there.
    UsedRommsDeletion { backup: PathBuf, pinned: bool },
    /// Keep Pocket's, but RomM's copy changed again meanwhile, so RomM kept the upload as a branch:
    /// the next sync asks again.
    ChangedAgain,
    /// Use RomM's, but RomM took the Pocket's copy as its current, which only a change in RomM
    /// meanwhile makes it do: the Pocket's copy stays, and RomM's copy is pinned, so both are kept.
    PocketsBecameCurrent,
    /// The Pocket's copy changed since the question was asked, so nothing was done: the next sync
    /// asks again.
    PocketChanged,
    /// The Pocket's copy starts as a zip does, which RomM takes for a zip, so it can't be uploaded.
    LooksLikeZip,
    /// RomM's copy doesn't match RomM's own MD5 for it, so it isn't copied to the Pocket.
    WrongDownload,
    /// RomM no longer has the save it listed, as when it changed meanwhile.
    GoneFromRomm,
}

impl Synced {
    /// Whether an answer to a save conflict that did this settled it: one copy is kept as the save,
    /// and the other kept too. One that changed nothing, as when a copy changed again meanwhile,
    /// didn't, and the next sync asks again.
    pub fn settles_conflict(&self) -> bool {
        match self {
            Synced::KeptPockets { .. }
            | Synced::KeptDeletion
            | Synced::UsedRomms { .. }
            | Synced::UsedRommsDeletion { .. }
            | Synced::PocketsBecameCurrent
            | Synced::RecordDropped => true,
            Synced::Nothing
            | Synced::Uploaded
            | Synced::AlreadyInRomm
            | Synced::Downloaded(_)
            | Synced::Deleted(_)
            | Synced::Identical
            | Synced::NotAFile
            | Synced::NotPocketSave
            | Synced::Conflict(_)
            | Synced::ChangedAgain
            | Synced::PocketChanged
            | Synced::LooksLikeZip
            | Synced::WrongDownload
            | Synced::GoneFromRomm => false,
        }
    }
}

/// A save conflict to ask about, with what answering it needs (Architecture §5.4, §10.5).
#[derive(Clone, Debug, PartialEq)]
pub struct SaveConflict {
    pub game: SaveGame,
    /// How each copy changed, which the question says.
    pub sides: Conflict,
    /// The size of the Pocket's copy, when it has one, which the question says.
    pub pocket_size: Option<u64>,
    /// The game's Pocket channel, or `None` when it has none, as when it was deleted in RomM.
    pub channel_id: Option<String>,
    /// That channel's current snapshot, RomM's copy, which may hold no save.
    pub current: Option<Snapshot>,
    /// The save record about that channel, whose snapshot the Pocket's copy builds on: the game's
    /// own record, unless that's about a channel on another file.
    pub channel_record: Option<SaveRecord>,
    /// The branch RomM kept of the Pocket's copy, when the conflict came from uploading it.
    pub branch: Option<Snapshot>,
}

impl SaveConflict {
    /// RomM's copy: the channel's current snapshot, when it holds a save.
    pub fn romms_copy(&self) -> Option<&Snapshot> {
        self.current
            .as_ref()
            .filter(|current| current.save.is_some())
    }
}

/// Which copy of a save the user kept in a save conflict (Architecture §10.5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Keep {
    Pockets,
    Romms,
}

/// What a game's save record becomes once its save is synced.
#[derive(Debug, PartialEq)]
pub enum RecordChange {
    Keep,
    Set(SaveRecord),
    Drop,
}

/// What syncing a game's save did: what became of the save, and of its save record.
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub synced: Synced,
    pub record: RecordChange,
}

impl Outcome {
    /// `synced`, with the save record kept as it is.
    fn keeping(synced: Synced) -> Self {
        Outcome {
            synced,
            record: RecordChange::Keep,
        }
    }
}

/// Why a game's save wasn't synced. Nothing was changed on the Pocket that its record doesn't say.
#[derive(Debug, PartialEq)]
pub enum SaveError {
    /// The card's save can't be read, written or deleted.
    Card(FileError),
    /// The Pocket's copy can't be backed up on the computer, so it was left as it is.
    Backup(IoProblem),
    /// RomM didn't answer as it should.
    Romm(ListError),
}

impl From<FileError> for SaveError {
    fn from(error: FileError) -> Self {
        SaveError::Card(error)
    }
}

impl From<ListError> for SaveError {
    fn from(error: ListError) -> Self {
        SaveError::Romm(error)
    }
}

/// The games among `manifest`'s whose save is another game's too, each with the other's name:
/// games whose files have the same name, without the extension, in one folder, as `Tetris.gb` and
/// `Tetris.gbc` do. Their cores share the one save on the Pocket, which can't go to two Pocket
/// channels, so it isn't synced. A game `leaving` says is being removed won't share a staying
/// game's save once it's gone, so it doesn't count against that game; its own last sync is
/// skipped when another game has its save too (Architecture §10.6).
pub fn sharing(manifest: &Manifest, leaving: impl Fn(u64) -> bool) -> HashMap<u64, String> {
    let mut by_save: HashMap<String, Vec<(u64, &str)>> = HashMap::new();
    for (id, record) in manifest.games_by_id() {
        let Some(game) = record.save_named_after() else {
            continue;
        };
        // Compared as the card compares names (`card::same_path`).
        let save = game.save(SAVE_EXTENSION).to_uppercase();
        by_save.entry(save).or_default().push((id, &record.name));
    }
    let mut sharing = HashMap::new();
    for games in by_save.values() {
        for &(id, _) in games {
            let counts = |other: u64| other != id && (leaving(id) || !leaving(other));
            if let Some((_, other)) = games.iter().find(|&&(other, _)| counts(other)) {
                sharing.insert(id, other.to_string());
            }
        }
    }
    sharing
}

/// Syncs `game`'s save, given `listing`, RomM's channels on the games' files (Architecture §10). A
/// save conflict is left as it is. The record change says what the manifest must record now, and
/// is to be written at once (§7.1).
pub fn sync_save(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    listing: &Listing,
    game: &SaveGame,
) -> Result<Outcome, SaveError> {
    let at_save_path = sync.card.read_save(&game.path)?;
    let (record, channel) = find_channel(sync, pocket_sync, listing, game)?;
    let current = channel
        .as_ref()
        .and_then(|channel| channel.current.as_ref());
    let romm = current.map(|current| Current {
        snapshot_id: current.id,
        save: (current.save.as_ref()).map(|save| RommSave {
            // RomM hashes every save it takes; one without a hash matches no card file.
            md5: save.content_hash.as_deref().unwrap_or(""),
            from_pocket: current.holds_pocket_save(),
        }),
    });
    let action = decide(&at_save_path, record.as_ref(), romm);
    let channel_id = channel.as_ref().map(|channel| channel.id.as_str());
    match action {
        Action::Nothing => Ok(Outcome::keeping(Synced::Nothing)),
        Action::NotAFile => Ok(Outcome::keeping(Synced::NotAFile)),
        Action::NotPocketSave => Ok(Outcome::keeping(Synced::NotPocketSave)),
        Action::Conflict(sides) => {
            let pocket_size = match at_save_path {
                AtSavePath::File { .. } => Some(sync.card.save_contents(&game.path)?.len() as u64),
                AtSavePath::Missing | AtSavePath::NotAFile => None,
            };
            let conflict = SaveConflict {
                game: game.clone(),
                sides,
                pocket_size,
                channel_id: channel_id.map(String::from),
                current: current.cloned(),
                channel_record: record,
                branch: None,
            };
            Ok(Outcome::keeping(Synced::Conflict(Box::new(conflict))))
        }
        Action::DropRecord => Ok(Outcome {
            synced: Synced::RecordDropped,
            record: RecordChange::Drop,
        }),
        Action::Upload => upload(
            sync,
            pocket_sync,
            game,
            record.as_ref(),
            channel_id,
            current,
        ),
        Action::Download => {
            let current = current.expect("a download is of RomM's current snapshot");
            download(sync, pocket_sync, game, &at_save_path, current)
        }
        Action::DeleteOnPocket => {
            let backup = back_up(sync, game, &at_save_path)?.expect("the Pocket has a copy");
            sync.card.delete_save(&game.path)?;
            Ok(Outcome {
                synced: Synced::Deleted(backup),
                record: RecordChange::Drop,
            })
        }
        Action::RecordHeld => {
            let current = current.expect("RomM's current snapshot is identical");
            let held = snapshots::hold(pocket_sync, sync.base, sync.sign_in, current.id)?;
            let AtSavePath::File { md5 } = &at_save_path else {
                unreachable!("an identical save is on the Pocket");
            };
            Ok(Outcome {
                synced: Synced::Identical,
                record: RecordChange::Set(record_of(game, md5, &held)),
            })
        }
    }
}

/// `game`'s Pocket channel, from `listing` or else asked for by its ID, and its save record when
/// the record is about that channel (Architecture §10.1, §10.4). The recorded channel is the
/// game's while it's on the game's file, whatever file ID the record names, since RomM keys a
/// channel by its file's contents. Gone (deleted in RomM), the game has none, and its record stands.
/// On another file, or on none, the game's file changed: the record no longer applies, and the game
/// takes the oldest channel with the Pocket's label on its file, as a game without a record does.
fn find_channel(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    listing: &Listing,
    game: &SaveGame,
) -> Result<(Option<SaveRecord>, Option<Channel>), ListError> {
    let on_file = |channel: &Channel| channel.rom_file_id == Some(game.file_id);
    let oldest = || {
        let pocket_channels = listing.channels.iter();
        let mut on_file: Vec<&Channel> = pocket_channels
            .filter(|channel| channel.label == sync.label && on_file(channel))
            .collect();
        on_file.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
        on_file.first().map(|channel| (*channel).clone())
    };
    let Some(record) = &game.record else {
        return Ok((None, oldest()));
    };
    let listed = listing
        .channels
        .iter()
        .find(|channel| channel.id == record.romm_channel_id)
        .cloned();
    let recorded = match listed {
        Some(listed) => Some(listed),
        None => snapshots::channel(
            pocket_sync,
            sync.base,
            sync.sign_in,
            &record.romm_channel_id,
        )?,
    };
    match recorded {
        Some(channel) if on_file(&channel) => Ok((Some(record.clone()), Some(channel))),
        Some(_) => Ok((None, oldest())),
        None => Ok((Some(record.clone()), None)),
    }
}

/// Uploads the Pocket's copy of `game`'s save to its Pocket channel `channel_id`, or a new one
/// with the Pocket's label, building on `current`, the channel's current snapshot. A `409` makes a
/// save conflict, described as `record`, the save record about that channel, says.
fn upload(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    game: &SaveGame,
    record: Option<&SaveRecord>,
    channel_id: Option<&str>,
    current: Option<&Snapshot>,
) -> Result<Outcome, SaveError> {
    let Some((contents, md5)) = card_copy(sync, game)? else {
        return Ok(Outcome::keeping(Synced::LooksLikeZip));
    };
    let expected = current.map(|current| current.id);
    let pushed = push_copy(
        sync,
        pocket_sync,
        game,
        channel_id,
        expected,
        &contents,
        &md5,
    )?;
    let (synced, snapshot) = match pushed {
        Pushed::Current(snapshot) => (Synced::Uploaded, snapshot),
        Pushed::AlreadyCurrent(snapshot) => (Synced::AlreadyInRomm, snapshot),
        // RomM's copy changed after it was read: a save conflict, whose branch is already there.
        Pushed::Branch { current, branch } => {
            let has_save = current
                .as_ref()
                .is_some_and(|current| current.save.is_some());
            let sides = match (record, has_save) {
                (Some(_), true) => Conflict {
                    pocket: Change::Changed,
                    romm: Change::Changed,
                },
                (Some(_), false) => Conflict {
                    pocket: Change::Changed,
                    romm: Change::Deleted,
                },
                (None, true) => Conflict {
                    pocket: Change::New,
                    romm: Change::New,
                },
                (None, false) => Conflict {
                    pocket: Change::New,
                    romm: Change::Deleted,
                },
            };
            let conflict = SaveConflict {
                game: game.clone(),
                sides,
                pocket_size: Some(contents.len() as u64),
                channel_id: channel_id.map(String::from),
                channel_record: record.cloned(),
                current,
                branch: Some(branch),
            };
            return Ok(Outcome::keeping(Synced::Conflict(Box::new(conflict))));
        }
    };
    Ok(Outcome {
        synced,
        record: RecordChange::Set(record_of(game, &md5, &snapshot)),
    })
}

/// The Pocket's copy of `game`'s save, read from the card, with its MD5. `None` when it starts as a
/// zip does, which RomM would take for one (docs/developer/research/romm-api.md, gotcha 19), so it
/// can't be pushed.
fn card_copy(sync: &SaveSync, game: &SaveGame) -> Result<Option<(Vec<u8>, String)>, SaveError> {
    let contents = sync.card.save_contents(&game.path)?;
    if contents.starts_with(ZIP_START) {
        return Ok(None);
    }
    let md5 = hash::md5(&contents);
    Ok(Some((contents, md5)))
}

/// Pushes `contents`, the Pocket's copy of `game`'s save with MD5 `md5`, to Pocket channel
/// `channel_id`, or a new one with the Pocket's label, building on snapshot `expected`.
fn push_copy(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    game: &SaveGame,
    channel_id: Option<&str>,
    expected: Option<u64>,
    contents: &[u8],
    md5: &str,
) -> Result<Pushed, ListError> {
    let save_path = game.save_path();
    let push = Push {
        rom_file_id: game.file_id,
        channel_id,
        label: &sync.label,
        expected_current_id: expected,
        file_name: save_path.rsplit('/').next().unwrap_or(&save_path),
        save: contents,
        md5,
        core: game.core,
    };
    snapshots::push(pocket_sync, sync.base, sync.sign_in, &push)
}

/// Copies `current`'s save, RomM's copy of `game`'s save, to the Pocket, once it's checked and the
/// Pocket's copy, if it has one, is backed up (Architecture §10.4). It's recorded as the snapshot
/// the Pocket holds (`hold=true`) just before it's written, so a refused hold leaves the card as it
/// was; a write that fails after leaves RomM's record of what the Pocket holds ahead, which nothing
/// relies on, since every push names the snapshot it builds on. Saves are small, so it's held in
/// memory rather than staged in `host/tmp/`.
fn download(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    game: &SaveGame,
    at_save_path: &AtSavePath,
    current: &Snapshot,
) -> Result<Outcome, SaveError> {
    let contents = match fetch(sync, pocket_sync, current)? {
        Ok(contents) => contents,
        Err(not_fetched) => return Ok(Outcome::keeping(not_fetched)),
    };
    let backup = back_up(sync, game, at_save_path)?;
    let record = put_on_pocket(sync, pocket_sync, game, current, &contents)?;
    Ok(Outcome {
        synced: Synced::Downloaded(backup),
        record: RecordChange::Set(record),
    })
}

/// The bytes of `current`'s save, RomM's copy, checked against RomM's MD5 for it. The inner error
/// says why there's no copy to put on the Pocket.
fn fetch(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    current: &Snapshot,
) -> Result<Result<Vec<u8>, Synced>, SaveError> {
    let save = (current.save.as_ref()).expect("a download is of a snapshot's save");
    let downloaded = snapshots::save_contents(pocket_sync, sync.base, sync.sign_in, save.id)?;
    let Some(contents) = downloaded else {
        return Ok(Err(Synced::GoneFromRomm));
    };
    let md5 = hash::md5(&contents);
    if (save.content_hash.as_deref()).is_some_and(|hash| !same_md5(hash, &md5)) {
        return Ok(Err(Synced::WrongDownload));
    }
    Ok(Ok(contents))
}

/// Records `current` as the snapshot the Pocket holds (`hold=true`), then writes `contents`, its
/// save, as `game`'s save on the Pocket, whose copy is backed up already, and returns the save
/// record to keep. A refused hold leaves the card as it was; a write that fails after leaves RomM's
/// record of what the Pocket holds ahead, which nothing relies on, since every push names the
/// snapshot it builds on (Architecture §10.4).
fn put_on_pocket(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    game: &SaveGame,
    current: &Snapshot,
    contents: &[u8],
) -> Result<SaveRecord, SaveError> {
    let held = snapshots::hold(pocket_sync, sync.base, sync.sign_in, current.id)?;
    sync.card.write_save(&game.path, contents)?;
    Ok(record_of(game, &hash::md5(contents), &held))
}

/// Answers save conflict `conflict` by keeping the copy `keep` says, and keeping the other too
/// (Architecture §10.5). When the Pocket's copy changed since the question was asked, nothing is
/// done, and the next sync asks again.
pub fn resolve(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    conflict: &SaveConflict,
    keep: Keep,
) -> Result<Outcome, SaveError> {
    // Read again: what's on the card is what's kept or replaced.
    let at_save_path = sync.card.read_save(&conflict.game.path)?;
    let pocket_deleted = conflict.sides.pocket == Change::Deleted;
    match (at_save_path, keep) {
        (AtSavePath::NotAFile, _) => Ok(Outcome::keeping(Synced::NotAFile)),
        (AtSavePath::Missing, _) if !pocket_deleted => Ok(Outcome::keeping(Synced::PocketChanged)),
        (AtSavePath::File { .. }, _) if pocket_deleted => {
            Ok(Outcome::keeping(Synced::PocketChanged))
        }
        (AtSavePath::Missing, Keep::Pockets) => keep_deletion(sync, pocket_sync, conflict),
        (AtSavePath::File { .. }, Keep::Pockets) => keep_pockets(sync, pocket_sync, conflict),
        (at_save_path, Keep::Romms) => use_romms(sync, pocket_sync, conflict, &at_save_path),
    }
}

/// Keep Pocket's, whose copy was deleted: nothing is pushed, the save stays deleted, and RomM's
/// copy, which the Pocket's deletion would otherwise leave to pruning, is pinned. RomM's current is
/// recorded as the one the Pocket holds, so the next sync doesn't ask again.
fn keep_deletion(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    conflict: &SaveConflict,
) -> Result<Outcome, SaveError> {
    let (Some(record), Some(channel_id), Some(current)) = (
        &conflict.channel_record,
        &conflict.channel_id,
        conflict.romms_copy(),
    ) else {
        return Ok(Outcome::keeping(Synced::Nothing));
    };
    snapshots::pin(pocket_sync, sync.base, sync.sign_in, current.id)?;
    let content_hash = (current.save.as_ref()).and_then(|save| save.content_hash.clone());
    let record = SaveRecord {
        romm_channel_id: channel_id.clone(),
        romm_snapshot_id: current.id,
        romm_content_hash: content_hash.unwrap_or_else(|| record.romm_content_hash.clone()),
        ..record.clone()
    };
    Ok(Outcome {
        synced: Synced::KeptDeletion,
        record: RecordChange::Set(record),
    })
}

/// Keep Pocket's: RomM's copy is pinned, when it has one, so pruning never drops it, then the
/// Pocket's copy is pushed with RomM's current as the snapshot it builds on, so it becomes the
/// current.
fn keep_pockets(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    conflict: &SaveConflict,
) -> Result<Outcome, SaveError> {
    let game = &conflict.game;
    let Some((contents, md5)) = card_copy(sync, game)? else {
        return Ok(Outcome::keeping(Synced::LooksLikeZip));
    };
    let romms = conflict.romms_copy();
    // First, so RomM's copy is never left unpinned behind the Pocket's.
    if let Some(romms) = romms {
        snapshots::pin(pocket_sync, sync.base, sync.sign_in, romms.id)?;
    }
    let channel_id = conflict.channel_id.as_deref();
    let expected = conflict.current.as_ref().map(|current| current.id);
    let snapshot = match push_copy(
        sync,
        pocket_sync,
        game,
        channel_id,
        expected,
        &contents,
        &md5,
    )? {
        Pushed::Current(snapshot) | Pushed::AlreadyCurrent(snapshot) => snapshot,
        Pushed::Branch { .. } => return Ok(Outcome::keeping(Synced::ChangedAgain)),
    };
    Ok(Outcome {
        synced: Synced::KeptPockets {
            pinned: romms.is_some(),
        },
        record: RecordChange::Set(record_of(game, &md5, &snapshot)),
    })
}

/// Use RomM's: RomM's copy is fetched and checked first, so nothing changes when there's no good
/// copy to use. The Pocket's copy, if there is one, is kept in RomM as a pinned branch, pushed on the
/// recorded snapshot, or the branch a `409` made already, then backed up on this computer: as the
/// save's only copy when RomM couldn't keep it, as when its Pocket channel was deleted or the
/// recorded snapshot pruned. Then RomM's copy is put on the Pocket, or, when RomM's side is a
/// deletion, the Pocket's copy is deleted.
fn use_romms(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    conflict: &SaveConflict,
    at_save_path: &AtSavePath,
) -> Result<Outcome, SaveError> {
    let game = &conflict.game;
    let romms = conflict.romms_copy();
    let fetched = match romms {
        Some(romms) => match fetch(sync, pocket_sync, romms)? {
            Ok(contents) => Some(contents),
            Err(not_fetched) => return Ok(Outcome::keeping(not_fetched)),
        },
        None => None,
    };
    let pockets = match at_save_path {
        AtSavePath::File { .. } => Some(sync.card.save_contents(&game.path)?),
        AtSavePath::Missing | AtSavePath::NotAFile => None,
    };
    let mut pinned = false;
    let mut in_romm = false;
    if let (Some(contents), Some(channel_id)) = (&pockets, &conflict.channel_id) {
        let branch = match &conflict.branch {
            Some(branch) => Some(branch.id),
            None => match push_branch(sync, pocket_sync, conflict, channel_id, contents)? {
                Branched::Kept(branch) => Some(branch),
                Branched::AlreadyInRomm => {
                    in_romm = true;
                    None
                }
                Branched::NotKept => None,
                Branched::BecameCurrent => {
                    if let Some(romms) = romms {
                        snapshots::pin(pocket_sync, sync.base, sync.sign_in, romms.id)?;
                    }
                    return Ok(Outcome::keeping(Synced::PocketsBecameCurrent));
                }
            },
        };
        if let Some(branch) = branch {
            snapshots::pin(pocket_sync, sync.base, sync.sign_in, branch)?;
            pinned = true;
        }
    }
    let backup = match &pockets {
        Some(contents) => {
            let backup = match pinned || in_romm {
                true => Backup::Copy,
                false => Backup::OnlyCopy,
            };
            let time = (sync.now)();
            let backed_up = sync
                .backups
                .back_up(sync.pocket, &game.path, contents, &time, backup);
            Some(backed_up.map_err(SaveError::Backup)?)
        }
        None => None,
    };
    match (romms, fetched) {
        (Some(romms), Some(contents)) => {
            let record = put_on_pocket(sync, pocket_sync, game, romms, &contents)?;
            Ok(Outcome {
                synced: Synced::UsedRomms { backup, pinned },
                record: RecordChange::Set(record),
            })
        }
        _ => match backup {
            Some(backup) => {
                sync.card.delete_save(&game.path)?;
                Ok(Outcome {
                    synced: Synced::UsedRommsDeletion { backup, pinned },
                    record: RecordChange::Drop,
                })
            }
            None => Ok(Outcome {
                synced: Synced::RecordDropped,
                record: RecordChange::Drop,
            }),
        },
    }
}

/// What became of the Pocket's copy pushed as a branch (`push_branch`).
enum Branched {
    /// RomM kept it as this branch.
    Kept(u64),
    /// RomM's current already holds it, or one RomM counts as the same.
    AlreadyInRomm,
    /// RomM couldn't keep it: it starts like a zip, or the recorded snapshot it builds on was
    /// pruned (`404`).
    NotKept,
    /// RomM took it as its current, which only a change in RomM meanwhile makes it do.
    BecameCurrent,
}

/// Pushes `contents`, the Pocket's copy of `conflict`'s save, to Pocket channel `channel_id` on the
/// recorded snapshot (`null` for a save never synced), which isn't the current, so RomM keeps it as
/// a branch.
fn push_branch(
    sync: &SaveSync,
    pocket_sync: &mut impl PocketSync,
    conflict: &SaveConflict,
    channel_id: &str,
    contents: &[u8],
) -> Result<Branched, SaveError> {
    if contents.starts_with(ZIP_START) {
        return Ok(Branched::NotKept);
    }
    let md5 = hash::md5(contents);
    let expected = (conflict.channel_record.as_ref()).map(|record| record.romm_snapshot_id);
    let game = &conflict.game;
    match push_copy(
        sync,
        pocket_sync,
        game,
        Some(channel_id),
        expected,
        contents,
        &md5,
    ) {
        Ok(Pushed::Branch { branch, .. }) => Ok(Branched::Kept(branch.id)),
        Ok(Pushed::AlreadyCurrent(_)) => Ok(Branched::AlreadyInRomm),
        Ok(Pushed::Current(_)) => Ok(Branched::BecameCurrent),
        // RomM can't see the snapshot it builds on: pruned, as past the newest 10.
        Err(ListError::Request(RequestError::Unexpected(404))) => Ok(Branched::NotKept),
        Err(error) => Err(error.into()),
    }
}

/// Backs up the Pocket's copy of `game`'s save, when `at_save_path` says there is one, before save
/// sync replaces or deletes it, and returns where the backup is (Architecture §13, rule 6).
fn back_up(
    sync: &SaveSync,
    game: &SaveGame,
    at_save_path: &AtSavePath,
) -> Result<Option<PathBuf>, SaveError> {
    if !matches!(at_save_path, AtSavePath::File { .. }) {
        return Ok(None);
    }
    let contents = sync.card.save_contents(&game.path)?;
    let backup = sync
        .backups
        .back_up(
            sync.pocket,
            &game.path,
            &contents,
            &(sync.now)(),
            Backup::Copy,
        )
        .map_err(SaveError::Backup)?;
    Ok(Some(backup))
}

/// `game`'s save record once the card file with MD5 `md5` is synced with `snapshot`.
fn record_of(game: &SaveGame, md5: &str, snapshot: &Snapshot) -> SaveRecord {
    let content_hash = snapshot
        .save
        .as_ref()
        .and_then(|save| save.content_hash.clone());
    SaveRecord {
        path: game.save_path(),
        base_md5: md5.into(),
        romm_channel_id: snapshot.channel_id.clone(),
        romm_file_id: game.file_id,
        romm_snapshot_id: snapshot.id,
        romm_content_hash: content_hash.unwrap_or_else(|| md5.into()),
    }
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

    mod syncing {
        use super::super::*;
        use crate::card;
        use crate::manifest::{FileRecord, GameRecord, Source};
        use crate::pocket_sync::FakePocketSync;
        use crate::romm::snapshots::{TestSave, test_channel_json, test_snapshot_json};
        use crate::romm::{RequestError, base_url, test_error_response, test_sign_in};
        use extism_pdk::json::{self, Value, json};
        use std::fs;
        use tempfile::TempDir;

        const CHANNEL: &str = "0193b8e2-7c4a-7d10-9f3e-5a2b8c1d4e6f";
        const LABEL: &str = "analogue-pocket-6f1c5d0e";
        const GAME: &str = "Assets/gba/common/Metroid Fusion (USA).gba";
        const SAVE: &str = "Saves/gba/common/Metroid Fusion (USA).sav";
        const SNAPSHOTS: &str = "https://romm.example.com/api/snapshots";
        /// When Metroid Fusion's Pocket channel was made.
        const MADE: &str = "2026-11-17T09:00:00+00:00";

        /// A Pocket card and its computer's backups, with RomM at `romm.example.com`.
        struct Pocket {
            root: TempDir,
            card: Card,
            backups: Backups,
            base: BaseUrl,
            sign_in: SignIn,
        }

        impl Pocket {
            fn new() -> Self {
                let root = card::test_card();
                Pocket {
                    card: Card::new(root.path()),
                    backups: Backups::new(root.path().join("host/backups")),
                    root,
                    base: base_url("https://romm.example.com").unwrap(),
                    sign_in: test_sign_in("rmm_secret"),
                }
            }

            fn sync(&self) -> SaveSync<'_> {
                SaveSync {
                    card: &self.card,
                    backups: &self.backups,
                    base: &self.base,
                    sign_in: &self.sign_in,
                    pocket: PocketId::parse("6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71").unwrap(),
                    label: LABEL.into(),
                    now: || "2026-12-05T09:30:15Z".into(),
                }
            }

            fn put_save(&self, contents: &[u8]) {
                let path = self.root.path().join(SAVE);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, contents).unwrap();
            }

            fn save(&self) -> Option<Vec<u8>> {
                fs::read(self.root.path().join(SAVE)).ok()
            }

            /// The backups of Metroid Fusion's save.
            fn backups(&self) -> Vec<Vec<u8>> {
                let folder = "host/backups/saves/6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71/gba";
                let folder = self.root.path().join(folder).join("Metroid Fusion (USA)");
                let Ok(entries) = fs::read_dir(folder) else {
                    return Vec::new();
                };
                entries
                    .map(|entry| fs::read(entry.unwrap().path()).unwrap())
                    .collect()
            }

            /// Syncs Metroid Fusion's save, recorded as `record`, with RomM listing `channels`.
            fn sync_save(
                &self,
                pocket_sync: &mut FakePocketSync,
                record: Option<SaveRecord>,
                channels: Vec<Channel>,
            ) -> Result<Outcome, SaveError> {
                let game = SaveGame {
                    game_id: 1234,
                    name: "Metroid Fusion".into(),
                    path: AssetPath::new(GAME).unwrap(),
                    file_id: 5678,
                    file_not_hashed: false,
                    core: None,
                    record,
                };
                let listing = Listing {
                    channels,
                    unknown_files: Vec::new(),
                };
                sync_save(&self.sync(), pocket_sync, &listing, &game)
            }
        }

        /// RomM's snapshot `id` in channel `channel`, with a save of MD5 `md5` when it has one.
        fn snapshot_json(id: u64, channel: &str, md5: Option<&str>) -> Value {
            let save = md5.map(|md5| TestSave {
                card_name: "Metroid Fusion (USA).sav",
                size: 32768,
                md5,
            });
            test_snapshot_json(id, channel, 1234, save)
        }

        /// Channel `id`, labelled `label`, on RomM file `file`, made at `created_at`, with its
        /// current snapshot `current`, with a save of MD5 `md5` when it has one.
        fn channel(
            id: &str,
            label: &str,
            file: u64,
            created_at: &str,
            current: Option<(u64, Option<&str>)>,
        ) -> Channel {
            let current = current.map(|(snapshot, md5)| snapshot_json(snapshot, id, md5));
            let channel = test_channel_json(id, label, 1234, Some(file), created_at, current);
            json::from_value(channel).unwrap()
        }

        /// Metroid Fusion's Pocket channel, with current snapshot `snapshot`, holding a save of MD5
        /// `md5`.
        fn pocket_channel(snapshot: u64, md5: &str) -> Channel {
            channel(CHANNEL, LABEL, 5678, MADE, Some((snapshot, Some(md5))))
        }

        /// The record of the Pocket holding snapshot 991, whose save is `old`.
        fn record() -> SaveRecord {
            SaveRecord {
                path: SAVE.into(),
                base_md5: hash::md5(b"old"),
                romm_channel_id: CHANNEL.into(),
                romm_file_id: 5678,
                romm_snapshot_id: 991,
                romm_content_hash: hash::md5(b"old"),
            }
        }

        /// The record of the Pocket holding snapshot `snapshot` of channel `channel`, whose save is
        /// the card file `contents`.
        fn synced(contents: &[u8], channel: &str, snapshot: u64) -> SaveRecord {
            SaveRecord {
                base_md5: hash::md5(contents),
                romm_channel_id: channel.into(),
                romm_snapshot_id: snapshot,
                romm_content_hash: hash::md5(contents),
                ..record()
            }
        }

        fn pushed_manifest(pocket_sync: &FakePocketSync) -> Value {
            let push = pocket_sync
                .sent
                .iter()
                .find(|sent| sent.url == SNAPSHOTS)
                .unwrap();
            json::from_slice(&push.form_part("manifest")).unwrap()
        }

        #[test]
        fn a_changed_save_is_pushed_on_the_snapshot_the_pocket_holds_and_recorded() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let answer = snapshot_json(1004, CHANNEL, Some(&hash::md5(b"new")));
            pocket_sync.respond("POST", SNAPSHOTS, 201, answer.to_string());
            let channels = vec![pocket_channel(991, &hash::md5(b"old"))];
            let outcome = pocket.sync_save(&mut pocket_sync, Some(record()), channels);
            let expected = Outcome {
                synced: Synced::Uploaded,
                record: RecordChange::Set(synced(b"new", CHANNEL, 1004)),
            };
            assert_eq!(outcome, Ok(expected));
            let manifest = pushed_manifest(&pocket_sync);
            assert_eq!(manifest["channel_id"], CHANNEL);
            assert_eq!(manifest["expected_current_id"], 991);
            assert_eq!(manifest["rom_file_id"], 5678);
            let push = &pocket_sync.sent[0];
            assert_eq!(push.form_part("save"), b"new");
            assert!(
                push.form_part_head("save")
                    .contains("filename=\"Metroid Fusion (USA).sav\"")
            );
        }

        #[test]
        fn a_save_romm_already_has_is_recorded_as_its_current() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            // RomM counts it the same as its current, whose save differs only in its clock.
            let answer = snapshot_json(991, CHANNEL, Some(&hash::md5(b"old")));
            pocket_sync.respond("POST", SNAPSHOTS, 200, answer.to_string());
            let channels = vec![pocket_channel(991, &hash::md5(b"old"))];
            let outcome = pocket
                .sync_save(&mut pocket_sync, Some(record()), channels)
                .unwrap();
            assert_eq!(outcome.synced, Synced::AlreadyInRomm);
            let expected = SaveRecord {
                base_md5: hash::md5(b"new"),
                ..record()
            };
            assert_eq!(outcome.record, RecordChange::Set(expected));
        }

        #[test]
        fn a_save_never_synced_without_a_pocket_channel_makes_one() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let made = "0194c7a1-5b2d-7e3f-8a4b-6c5d7e8f9a0b";
            let answer = snapshot_json(1, made, Some(&hash::md5(b"new")));
            pocket_sync.respond("POST", SNAPSHOTS, 201, answer.to_string());
            // Another client's channel on the game's file isn't the Pocket's.
            let theirs = channel("x", "default", 5678, "2026-01-01T00:00:00+00:00", None);
            let outcome = pocket
                .sync_save(&mut pocket_sync, None, vec![theirs])
                .unwrap();
            assert_eq!(outcome.record, RecordChange::Set(synced(b"new", made, 1)));
            let manifest = pushed_manifest(&pocket_sync);
            assert_eq!(manifest.get("channel_id"), None);
            assert_eq!(manifest["label"], LABEL);
            assert_eq!(manifest["expected_current_id"], Value::Null);
        }

        #[test]
        fn a_save_never_synced_goes_to_the_oldest_pocket_channel_on_the_games_file() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let answer = snapshot_json(7, "older", Some(&hash::md5(b"new")));
            pocket_sync.respond("POST", SNAPSHOTS, 201, answer.to_string());
            let channels = vec![
                channel(
                    "newer",
                    LABEL,
                    5678,
                    "2026-11-17T09:00:00+00:00",
                    Some((5, None)),
                ),
                // Emptied in RomM: its current has no save.
                channel(
                    "older",
                    LABEL,
                    5678,
                    "2026-11-16T09:00:00+00:00",
                    Some((6, None)),
                ),
                channel("other file", LABEL, 9999, "2026-11-15T09:00:00+00:00", None),
            ];
            pocket.sync_save(&mut pocket_sync, None, channels).unwrap();
            let manifest = pushed_manifest(&pocket_sync);
            assert_eq!(manifest["channel_id"], "older");
            assert_eq!(manifest["expected_current_id"], 6);
        }

        #[test]
        fn a_save_changed_in_romm_is_copied_to_the_pocket_after_a_backup() {
            let pocket = Pocket::new();
            pocket.put_save(b"old");
            let mut pocket_sync = FakePocketSync::default();
            let content = "https://romm.example.com/api/saves/1104/content";
            pocket_sync.respond("GET", content, 200, "romm");
            let hold = "https://romm.example.com/api/snapshots/1004?hold=true";
            let held = snapshot_json(1004, CHANNEL, Some(&hash::md5(b"romm")));
            pocket_sync.respond("GET", hold, 200, held.to_string());
            let channels = vec![pocket_channel(1004, &hash::md5(b"romm"))];
            let outcome = pocket
                .sync_save(&mut pocket_sync, Some(record()), channels)
                .unwrap();
            assert!(
                matches!(outcome.synced, Synced::Downloaded(Some(_))),
                "{outcome:?}"
            );
            assert_eq!(
                outcome.record,
                RecordChange::Set(synced(b"romm", CHANNEL, 1004))
            );
            assert_eq!(pocket.save(), Some(b"romm".to_vec()));
            assert_eq!(pocket.backups(), [b"old".to_vec()]);
            assert!(pocket_sync.sent.iter().any(|sent| sent.url == hold));
        }

        #[test]
        fn romms_save_comes_down_without_a_backup_when_the_pocket_has_none() {
            let pocket = Pocket::new();
            let mut pocket_sync = FakePocketSync::default();
            let content = "https://romm.example.com/api/saves/1104/content";
            pocket_sync.respond("GET", content, 200, "romm");
            let hold = "https://romm.example.com/api/snapshots/1004?hold=true";
            let held = snapshot_json(1004, CHANNEL, Some(&hash::md5(b"romm")));
            pocket_sync.respond("GET", hold, 200, held.to_string());
            let channels = vec![pocket_channel(1004, &hash::md5(b"romm"))];
            let outcome = pocket.sync_save(&mut pocket_sync, None, channels).unwrap();
            assert_eq!(outcome.synced, Synced::Downloaded(None));
            assert_eq!(pocket.save(), Some(b"romm".to_vec()));
            assert!(pocket.backups().is_empty());
        }

        #[test]
        fn a_download_romm_wont_record_as_held_leaves_the_pockets_copy() {
            let pocket = Pocket::new();
            pocket.put_save(b"old");
            let mut pocket_sync = FakePocketSync::default();
            let content = "https://romm.example.com/api/saves/1104/content";
            pocket_sync.respond("GET", content, 200, "romm");
            let hold = "https://romm.example.com/api/snapshots/1004?hold=true";
            pocket_sync.respond("GET", hold, 500, test_error_response("x"));
            let channels = vec![pocket_channel(1004, &hash::md5(b"romm"))];
            let outcome = pocket.sync_save(&mut pocket_sync, Some(record()), channels);
            let refused = SaveError::Romm(ListError::Request(RequestError::Unexpected(500)));
            assert_eq!(outcome, Err(refused));
            assert_eq!(pocket.save(), Some(b"old".to_vec()));
        }

        #[test]
        fn a_download_that_doesnt_match_romms_md5_changes_nothing() {
            let pocket = Pocket::new();
            pocket.put_save(b"old");
            let mut pocket_sync = FakePocketSync::default();
            let content = "https://romm.example.com/api/saves/1104/content";
            pocket_sync.respond("GET", content, 200, "cut short");
            let channels = vec![pocket_channel(1004, &hash::md5(b"romm"))];
            let outcome = pocket.sync_save(&mut pocket_sync, Some(record()), channels);
            assert_eq!(outcome, Ok(Outcome::keeping(Synced::WrongDownload)));
            assert_eq!(pocket.save(), Some(b"old".to_vec()));
            assert!(pocket.backups().is_empty());
        }

        #[test]
        fn a_save_whose_pocket_channel_was_deleted_in_romm_is_deleted_on_the_pocket_after_a_backup()
        {
            let pocket = Pocket::new();
            pocket.put_save(b"old");
            let mut pocket_sync = FakePocketSync::default();
            let url = format!("https://romm.example.com/api/channels?channel_id={CHANNEL}");
            pocket_sync.respond("GET", &url, 404, test_error_response("Not found"));
            let outcome = pocket
                .sync_save(&mut pocket_sync, Some(record()), Vec::new())
                .unwrap();
            assert!(matches!(outcome.synced, Synced::Deleted(_)), "{outcome:?}");
            assert_eq!(outcome.record, RecordChange::Drop);
            assert_eq!(pocket.save(), None);
            assert_eq!(pocket.backups(), [b"old".to_vec()]);
        }

        #[test]
        fn a_recorded_channel_on_another_file_leaves_the_save_never_synced_on_the_games_file() {
            let pocket = Pocket::new();
            pocket.put_save(b"old");
            let mut pocket_sync = FakePocketSync::default();
            let url = format!("https://romm.example.com/api/channels?channel_id={CHANNEL}");
            let moved = test_channel_json(CHANNEL, LABEL, 1234, None, MADE, None);
            let moved = json!([moved]);
            pocket_sync.respond("GET", &url, 200, moved.to_string());
            let on_file = channel(
                "new",
                LABEL,
                5678,
                "2026-11-18T09:00:00+00:00",
                Some((5, Some("x"))),
            );
            let outcome = pocket.sync_save(&mut pocket_sync, Some(record()), vec![on_file]);
            let Ok(Outcome {
                synced: Synced::Conflict(conflict),
                record: RecordChange::Keep,
            }) = outcome
            else {
                panic!("{outcome:?}");
            };
            let sides = Conflict {
                pocket: Change::New,
                romm: Change::New,
            };
            assert_eq!(conflict.sides, sides);
            assert_eq!(conflict.channel_record, None);
            assert_eq!(conflict.channel_id.as_deref(), Some("new"));
            assert_eq!(conflict.pocket_size, Some(3));
        }

        #[test]
        fn identical_copies_are_recorded_as_the_snapshot_the_pocket_holds() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let hold = "https://romm.example.com/api/snapshots/1004?hold=true";
            let held = snapshot_json(1004, CHANNEL, Some(&hash::md5(b"new")));
            pocket_sync.respond("GET", hold, 200, held.to_string());
            let channels = vec![pocket_channel(1004, &hash::md5(b"new"))];
            let outcome = pocket.sync_save(&mut pocket_sync, Some(record()), channels);
            let expected = Outcome {
                synced: Synced::Identical,
                record: RecordChange::Set(synced(b"new", CHANNEL, 1004)),
            };
            assert_eq!(outcome, Ok(expected));
            assert!(pocket.backups().is_empty());
        }

        #[test]
        fn an_upload_over_a_current_that_changed_meanwhile_is_a_conflict_with_its_branch() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let branch = json!({
                "current": snapshot_json(1003, CHANNEL, Some("x")),
                "branch": snapshot_json(1004, CHANNEL, Some(&hash::md5(b"new"))),
                "reason": "moved"
            });
            pocket_sync.respond("POST", SNAPSHOTS, 409, branch.to_string());
            let channels = vec![pocket_channel(991, &hash::md5(b"old"))];
            let outcome = pocket.sync_save(&mut pocket_sync, Some(record()), channels);
            let Ok(Outcome {
                synced: Synced::Conflict(conflict),
                record: RecordChange::Keep,
            }) = outcome
            else {
                panic!("{outcome:?}");
            };
            let sides = Conflict {
                pocket: Change::Changed,
                romm: Change::Changed,
            };
            assert_eq!(conflict.sides, sides);
            assert_eq!(conflict.branch.map(|branch| branch.id), Some(1004));
            assert_eq!(conflict.current.map(|current| current.id), Some(1003));
        }

        #[test]
        fn a_save_that_starts_like_a_zip_isnt_uploaded() {
            let pocket = Pocket::new();
            pocket.put_save(b"PK\x03\x04 a save");
            let mut pocket_sync = FakePocketSync::default();
            let outcome = pocket.sync_save(&mut pocket_sync, None, Vec::new());
            assert_eq!(outcome, Ok(Outcome::keeping(Synced::LooksLikeZip)));
            assert!(pocket_sync.sent.is_empty());
        }

        #[test]
        fn a_save_that_cant_be_backed_up_is_left_on_the_pocket() {
            let pocket = Pocket::new();
            pocket.put_save(b"old");
            // A file where the backups' folder should be.
            fs::create_dir_all(pocket.root.path().join("host")).unwrap();
            fs::write(pocket.root.path().join("host/backups"), "").unwrap();
            let mut pocket_sync = FakePocketSync::default();
            let url = format!("https://romm.example.com/api/channels?channel_id={CHANNEL}");
            pocket_sync.respond("GET", &url, 404, test_error_response("Not found"));
            let outcome = pocket.sync_save(&mut pocket_sync, Some(record()), Vec::new());
            assert!(matches!(outcome, Err(SaveError::Backup(_))), "{outcome:?}");
            assert_eq!(pocket.save(), Some(b"old".to_vec()));
        }

        /// Metroid Fusion's save conflict, how `sides` says, with RomM's channel `channel_id`, its
        /// current snapshot `current`, and the branch `branch` a push made.
        fn conflict(
            sides: Conflict,
            channel_id: Option<&str>,
            current: Option<Snapshot>,
            branch: Option<Snapshot>,
        ) -> SaveConflict {
            SaveConflict {
                game: SaveGame {
                    game_id: 1234,
                    name: "Metroid Fusion".into(),
                    path: AssetPath::new(GAME).unwrap(),
                    file_id: 5678,
                    file_not_hashed: false,
                    core: None,
                    record: Some(record()),
                },
                sides,
                pocket_size: Some(3),
                channel_id: channel_id.map(String::from),
                current,
                channel_record: Some(record()),
                branch,
            }
        }

        fn snapshot(id: u64, md5: Option<&str>) -> Snapshot {
            json::from_value(snapshot_json(id, CHANNEL, md5)).unwrap()
        }

        const BOTH_CHANGED: Conflict = Conflict {
            pocket: Change::Changed,
            romm: Change::Changed,
        };

        const DELETED_IN_ROMM: Conflict = Conflict {
            pocket: Change::Changed,
            romm: Change::Deleted,
        };

        #[test]
        fn use_romms_pins_the_branch_a_conflicting_upload_made_without_pushing_again() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let content = "https://romm.example.com/api/saves/1103/content";
            pocket_sync.respond("GET", content, 200, "romm");
            let branch = snapshot(1004, Some(&hash::md5(b"new")));
            let pin = "https://romm.example.com/api/snapshots/1004";
            pocket_sync.respond(
                "PATCH",
                pin,
                200,
                snapshot_json(1004, CHANNEL, None).to_string(),
            );
            let hold = "https://romm.example.com/api/snapshots/1003?hold=true";
            let held = snapshot_json(1003, CHANNEL, Some(&hash::md5(b"romm")));
            pocket_sync.respond("GET", hold, 200, held.to_string());
            let current = Some(snapshot(1003, Some(&hash::md5(b"romm"))));
            let conflict = conflict(BOTH_CHANGED, Some(CHANNEL), current, Some(branch));
            let outcome = resolve(&pocket.sync(), &mut pocket_sync, &conflict, Keep::Romms);
            let outcome = outcome.unwrap();
            assert!(
                matches!(
                    outcome.synced,
                    Synced::UsedRomms {
                        backup: Some(_),
                        pinned: true
                    }
                ),
                "{outcome:?}"
            );
            assert_eq!(
                outcome.record,
                RecordChange::Set(synced(b"romm", CHANNEL, 1003))
            );
            assert!(pocket_sync.sent.iter().all(|sent| sent.method != "POST"));
            assert_eq!(pocket.save(), Some(b"romm".to_vec()));
        }

        #[test]
        fn use_romms_with_its_pocket_channel_deleted_keeps_only_the_backup() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let conflict = conflict(DELETED_IN_ROMM, None, None, None);
            let outcome = resolve(&pocket.sync(), &mut pocket_sync, &conflict, Keep::Romms);
            let outcome = outcome.unwrap();
            assert!(
                matches!(
                    outcome.synced,
                    Synced::UsedRommsDeletion { pinned: false, .. }
                ),
                "{outcome:?}"
            );
            assert_eq!(outcome.record, RecordChange::Drop);
            assert!(pocket_sync.sent.is_empty());
            assert_eq!(pocket.save(), None);
            assert_eq!(pocket.backups(), [b"new".to_vec()]);
        }

        #[test]
        fn use_romms_of_a_save_deleted_in_romm_deletes_it_after_keeping_it_as_a_pinned_branch() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let branch = json!({
                "current": snapshot_json(1003, CHANNEL, None),
                "branch": snapshot_json(1004, CHANNEL, Some(&hash::md5(b"new"))),
                "reason": "moved"
            });
            pocket_sync.respond("POST", SNAPSHOTS, 409, branch.to_string());
            let pin = "https://romm.example.com/api/snapshots/1004";
            pocket_sync.respond("PATCH", pin, 200, branch["branch"].to_string());
            let emptied = Some(snapshot(1003, None));
            let conflict = conflict(DELETED_IN_ROMM, Some(CHANNEL), emptied, None);
            let outcome = resolve(&pocket.sync(), &mut pocket_sync, &conflict, Keep::Romms);
            let outcome = outcome.unwrap();
            assert!(
                matches!(
                    outcome.synced,
                    Synced::UsedRommsDeletion { pinned: true, .. }
                ),
                "{outcome:?}"
            );
            assert_eq!(pushed_manifest(&pocket_sync)["expected_current_id"], 991);
            assert_eq!(pocket.save(), None);
            assert_eq!(pocket.backups(), [b"new".to_vec()]);
        }

        #[test]
        fn keep_pockets_with_its_pocket_channel_deleted_makes_a_new_one_and_pins_nothing() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let made = "0194c7a1-5b2d-7e3f-8a4b-6c5d7e8f9a0b";
            let answer = snapshot_json(1, made, Some(&hash::md5(b"new")));
            pocket_sync.respond("POST", SNAPSHOTS, 201, answer.to_string());
            let conflict = conflict(DELETED_IN_ROMM, None, None, None);
            let outcome = resolve(&pocket.sync(), &mut pocket_sync, &conflict, Keep::Pockets);
            let expected = Outcome {
                synced: Synced::KeptPockets { pinned: false },
                record: RecordChange::Set(synced(b"new", made, 1)),
            };
            assert_eq!(outcome, Ok(expected));
            let manifest = pushed_manifest(&pocket_sync);
            assert_eq!(manifest.get("channel_id"), None);
            assert_eq!(manifest["expected_current_id"], Value::Null);
            assert!(pocket_sync.sent.iter().all(|sent| sent.method != "PATCH"));
        }

        #[test]
        fn use_romms_over_a_pruned_recorded_snapshot_keeps_the_pockets_copy_as_the_only_backup() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let content = "https://romm.example.com/api/saves/1103/content";
            pocket_sync.respond("GET", content, 200, "romm");
            // RomM can't see snapshot 991 any more, which the push builds on.
            pocket_sync.respond("POST", SNAPSHOTS, 404, test_error_response("Not found"));
            let hold = "https://romm.example.com/api/snapshots/1003?hold=true";
            let held = snapshot_json(1003, CHANNEL, Some(&hash::md5(b"romm")));
            pocket_sync.respond("GET", hold, 200, held.to_string());
            let current = Some(snapshot(1003, Some(&hash::md5(b"romm"))));
            let conflict = conflict(BOTH_CHANGED, Some(CHANNEL), current, None);
            let outcome = resolve(&pocket.sync(), &mut pocket_sync, &conflict, Keep::Romms);
            let outcome = outcome.unwrap();
            let Synced::UsedRomms {
                backup: Some(backup),
                pinned: false,
            } = &outcome.synced
            else {
                panic!("{outcome:?}");
            };
            assert!(
                backup.to_string_lossy().ends_with("-only.sav"),
                "{backup:?}"
            );
            assert_eq!(pocket.save(), Some(b"romm".to_vec()));
            assert!(pocket_sync.sent.iter().all(|sent| sent.method != "PATCH"));
        }

        #[test]
        fn use_romms_that_romm_takes_as_its_current_pins_romms_copy_and_changes_nothing() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let content = "https://romm.example.com/api/saves/1103/content";
            pocket_sync.respond("GET", content, 200, "romm");
            let made_current = snapshot_json(1004, CHANNEL, Some(&hash::md5(b"new")));
            pocket_sync.respond("POST", SNAPSHOTS, 201, made_current.to_string());
            let pin = "https://romm.example.com/api/snapshots/1003";
            pocket_sync.respond(
                "PATCH",
                pin,
                200,
                snapshot_json(1003, CHANNEL, None).to_string(),
            );
            let current = Some(snapshot(1003, Some(&hash::md5(b"romm"))));
            let conflict = conflict(BOTH_CHANGED, Some(CHANNEL), current, None);
            let outcome = resolve(&pocket.sync(), &mut pocket_sync, &conflict, Keep::Romms);
            assert_eq!(outcome, Ok(Outcome::keeping(Synced::PocketsBecameCurrent)));
            assert!(pocket_sync.sent.iter().any(|sent| sent.url == pin));
            assert_eq!(pocket.save(), Some(b"new".to_vec()));
        }

        #[test]
        fn an_answer_after_the_pockets_copy_changed_does_nothing_and_asks_next_sync() {
            let pocket = Pocket::new();
            // The question said the Pocket's copy changed, but it's gone now.
            let mut pocket_sync = FakePocketSync::default();
            let current = Some(snapshot(1003, Some(&hash::md5(b"romm"))));
            let conflict = conflict(BOTH_CHANGED, Some(CHANNEL), current, None);
            for keep in [Keep::Pockets, Keep::Romms] {
                let outcome = resolve(&pocket.sync(), &mut pocket_sync, &conflict, keep);
                assert_eq!(outcome, Ok(Outcome::keeping(Synced::PocketChanged)));
            }
            assert!(pocket_sync.sent.is_empty());
        }

        #[test]
        fn a_conflicting_upload_on_a_new_file_is_described_as_never_synced() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let url = format!("https://romm.example.com/api/channels?channel_id={CHANNEL}");
            let moved = test_channel_json(CHANNEL, LABEL, 1234, Some(9999), MADE, None);
            let moved = json!([moved]);
            pocket_sync.respond("GET", &url, 200, moved.to_string());
            let branch = json!({
                "current": snapshot_json(6, "new", Some("x")),
                "branch": snapshot_json(7, "new", Some(&hash::md5(b"new"))),
                "reason": "moved"
            });
            pocket_sync.respond("POST", SNAPSHOTS, 409, branch.to_string());
            // A Pocket channel on the game's file, emptied in RomM, so the save is uploaded to it.
            let on_file = channel(
                "new",
                LABEL,
                5678,
                "2026-11-18T09:00:00+00:00",
                Some((5, None)),
            );
            let outcome = pocket.sync_save(&mut pocket_sync, Some(record()), vec![on_file]);
            let Ok(Outcome {
                synced: Synced::Conflict(conflict),
                ..
            }) = outcome
            else {
                panic!("{outcome:?}");
            };
            let sides = Conflict {
                pocket: Change::New,
                romm: Change::New,
            };
            assert_eq!(conflict.sides, sides);
            assert_eq!(conflict.channel_record, None);
        }

        #[test]
        fn keep_pockets_over_a_current_that_changed_again_asks_next_sync() {
            let pocket = Pocket::new();
            pocket.put_save(b"new");
            let mut pocket_sync = FakePocketSync::default();
            let pin = "https://romm.example.com/api/snapshots/1003";
            pocket_sync.respond(
                "PATCH",
                pin,
                200,
                snapshot_json(1003, CHANNEL, Some("x")).to_string(),
            );
            let branch = json!({
                "current": snapshot_json(1005, CHANNEL, Some("y")),
                "branch": snapshot_json(1006, CHANNEL, Some(&hash::md5(b"new"))),
                "reason": "moved"
            });
            pocket_sync.respond("POST", SNAPSHOTS, 409, branch.to_string());
            let current = Some(snapshot(1003, Some("x")));
            let conflict = conflict(BOTH_CHANGED, Some(CHANNEL), current, None);
            let outcome = resolve(&pocket.sync(), &mut pocket_sync, &conflict, Keep::Pockets);
            assert_eq!(outcome, Ok(Outcome::keeping(Synced::ChangedAgain)));
        }

        fn game_at(path: &str, name: &str) -> GameRecord {
            let file = FileRecord {
                path: path.into(),
                size: 1,
                md5: "x".into(),
                romm_file_id: 1,
                romm_file_name: "x".into(),
                romm_file_size: 1,
                romm_file_md5: None,
                source: Source::File,
            };
            GameRecord::new(name.into(), "gb".into(), vec![file], "x".into())
        }

        #[test]
        fn games_whose_files_have_one_name_in_one_folder_share_a_save() {
            let mut manifest = Manifest::new("c1a2");
            manifest.record(1, game_at("Assets/gb/common/Tetris.gb", "Tetris"));
            manifest.record(2, game_at("Assets/gb/common/TETRIS.gbc", "Tetris DX"));
            manifest.record(
                3,
                game_at("Assets/gbc/common/Tetris.gbc", "Tetris DX (gbc)"),
            );
            let sharing = sharing(&manifest, |_| false);
            assert_eq!(sharing.get(&1).map(String::as_str), Some("Tetris DX"));
            assert_eq!(sharing.get(&2).map(String::as_str), Some("Tetris"));
            assert_eq!(sharing.get(&3), None);
        }

        #[test]
        fn a_game_being_removed_shares_a_save_only_from_its_own_side() {
            let mut manifest = Manifest::new("c1a2");
            manifest.record(1, game_at("Assets/gb/common/Tetris.gb", "Tetris"));
            manifest.record(2, game_at("Assets/gb/common/Tetris.gbc", "Tetris DX"));
            let sharing = sharing(&manifest, |id| id == 2);
            assert_eq!(
                sharing.get(&1),
                None,
                "the save is Tetris's alone once Tetris DX goes"
            );
            assert_eq!(sharing.get(&2).map(String::as_str), Some("Tetris"));
        }
    }
}
