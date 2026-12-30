//! What Sync now and Repair do with each chosen game, and with the games taken out of the
//! collection, against the manifest and the card. See Architecture.md, section 9.3. What changed in
//! RomM is told from what RomM says about each file against what the manifest recorded: Sync now
//! never reads the card's files for it. Repair reads them back too, to adopt the files identical to
//! RomM's and copy damaged ones again.

use std::collections::BTreeSet;

use crate::card::{self, AssetPath, FileError, FileMove};
use crate::choose::neo_geo::SetChoice;
use crate::choose::{Choice, RommFile, Unpack};
use crate::hash::{Fingerprint, same_md5};
use crate::manifest::{FileRecord, GameRecord, Manifest};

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
    /// Leave it: the manifest records it at this path, outside `Assets/`, which the plugin never
    /// changes (`card::in_assets`).
    NotInAssets(String),
    /// Repair: record the file at this path as the game's, without copying it: it's identical to
    /// the file RomM's would make, as one copied by a sync that was stopped before recording it.
    Adopt(String),
    /// Repair: record the file at the choice's path as the game's, without copying it, then delete
    /// the managed file at this path, its old one, and move its saves: a `Replace` stopped after
    /// copying the new file, before deleting the old one.
    AdoptReplacing(AssetPath),
    /// Repair: copy RomM's file over the managed file at this path, keeping its name: the file
    /// isn't the one the plugin wrote, nor RomM's.
    Damaged(AssetPath),
    /// Repair: skip it, something the plugin didn't put there is at its path, and RomM gives no
    /// hash known to be that of the file it would put there, so the two can't be shown to be the
    /// same (Architecture §19, question 7).
    NoHash,
    /// Repair: leave it as it is, the file at this path can't be read back to check it.
    NotReadBack(String, FileError),
}

/// What to do with a chosen Neo Geo game, planned as one (Architecture §9.6, step 5).
#[derive(Debug, PartialEq)]
pub enum SetPlan {
    /// Copy the files of `copy`, as `kind` says, each over the game's own at its path or where
    /// nothing is. Repair: first record those of `adopt`, on the card already and identical to
    /// RomM's. One of the two may be empty.
    Files {
        copy: Vec<Choice>,
        kind: SetCopyKind,
        adopt: Vec<Choice>,
    },
    /// Move its files as `moves` says: RomM renamed its folder. Repair may instead finish a move a
    /// stopped sync left partway: `moved` are the files that sync moved, to record, with `moves`
    /// empty when that's all of them, and `copy` are those then to copy to the new folder, missing,
    /// damaged or changed in RomM.
    Rename {
        moves: Vec<FileMove>,
        moved: Vec<FileMove>,
        copy: Vec<Choice>,
    },
    /// Keep its folder: RomM renamed it, but something is already at this path, one of its files'
    /// new ones.
    RenameBlocked(String),
    /// Nothing: its files are on the Pocket, and RomM's are the ones they came from.
    OnPocket,
    /// Skip it: something that isn't recorded as the plugin's is already at this path, one of its
    /// files', and for Repair, isn't identical to RomM's.
    InTheWay(String),
    /// Skip it: the plugin put this game, which stays on the Pocket, at one of its files' paths.
    SamePath(u64),
    /// Leave it: the manifest records one of its files at this path, outside `Assets/`.
    NotInAssets(String),
    /// Repair: skip it, something is at this path, one of its files', and RomM gives no hash to
    /// show it's the same file.
    NoHash(String),
    /// Repair: leave it as it is, its file at this path can't be read back to check it.
    NotReadBack(String, FileError),
}

/// How a Neo Geo game's files are copied onto the Pocket. When they're copied for several reasons,
/// it's the last of them here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SetCopyKind {
    /// For the first time.
    Add,
    /// They're gone from the card.
    ReAdd,
    /// They changed in RomM, or the core loads them now and didn't before.
    Update,
    /// Repair: they aren't the files the plugin wrote.
    Repair,
}

/// What planning learns about the card's files.
pub trait OnCard {
    /// Whether anything is at `path`, from the card's root.
    fn has(&self, path: &str) -> bool;

    /// Whether files are read back from the card to check them, as Repair does. Sync now never
    /// reads them.
    fn reads_back(&self) -> bool;

    /// The MD5 of the file at `path`, read back from the card, when it's `size` bytes; `None` when
    /// it's another size, which isn't read. Asked only when `reads_back`. The error says why it
    /// can't be read.
    fn md5(&self, path: &str, size: u64) -> Result<Option<String>, FileError>;

    /// Whether the file at `path`, read back from the card, is the one `fingerprint` describes. It's
    /// read only when its size matches. Asked only when `reads_back`. The error says why it can't
    /// be read.
    fn holds(&self, path: &str, fingerprint: &Fingerprint) -> Result<bool, FileError> {
        let md5 = self.md5(path, fingerprint.size)?;
        Ok(md5.is_some_and(|md5| same_md5(&md5, &fingerprint.md5)))
    }
}

/// The card as Sync now sees it, from whether anything is at a path, which tests give as a closure:
/// it never reads files back.
#[cfg(test)]
impl<F: Fn(&str) -> bool> OnCard for F {
    fn has(&self, path: &str) -> bool {
        self(path)
    }

    fn reads_back(&self) -> bool {
        false
    }

    fn md5(&self, _: &str, _: u64) -> Result<Option<String>, FileError> {
        Ok(None)
    }
}

/// A card for tests, read back as Repair reads it: it holds `files`, each a path and what's in it.
/// Reading any of them back fails with `FakeCard::error` when it's `unreadable`.
#[cfg(test)]
pub struct FakeCard<'a> {
    files: &'a [(&'a str, &'a [u8])],
    unreadable: bool,
}

#[cfg(test)]
impl<'a> FakeCard<'a> {
    /// A card holding `files`.
    pub fn with(files: &'a [(&'a str, &'a [u8])]) -> Self {
        FakeCard {
            files,
            unreadable: false,
        }
    }

    /// A card holding `files`, none of which can be read back.
    pub fn unreadable(files: &'a [(&'a str, &'a [u8])]) -> Self {
        FakeCard {
            files,
            unreadable: true,
        }
    }

    /// Why an unreadable card's files can't be read back.
    pub fn error() -> FileError {
        FileError::Io(card::IoProblem::Other(Some(29)))
    }
}

#[cfg(test)]
impl OnCard for FakeCard<'_> {
    fn has(&self, path: &str) -> bool {
        self.files.iter().any(|(there, _)| *there == path)
    }

    fn reads_back(&self) -> bool {
        true
    }

    fn md5(&self, path: &str, size: u64) -> Result<Option<String>, FileError> {
        if self.unreadable {
            return Err(FakeCard::error());
        }
        let file = self.files.iter().find(|(there, _)| *there == path);
        let file = file.filter(|(_, bytes)| bytes.len() as u64 == size);
        Ok(file.map(|(_, bytes)| crate::hash::md5(bytes)))
    }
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
/// sync removes, which it does before copying or renaming any, so their paths are free. `card`
/// says what's on the card, and for Repair, reads files back from it.
pub fn plan(
    game_id: u64,
    choice: &Choice,
    manifest: &Manifest,
    removing: &BTreeSet<u64>,
    card: &impl OnCard,
) -> Plan {
    let recorded = manifest.game(game_id);
    if let Some(record) = recorded
        && record.is_on_card(|path| card.has(path))
    {
        if card.reads_back()
            && let Some(file) = record.file()
            && let Some(repair) = read_back(file, choice, card)
        {
            return repair;
        }
        return changes(game_id, record, choice, manifest, removing, card);
    }
    let taken = taken(game_id, &choice.path, manifest, removing, card);
    if taken == Some(Plan::InTheWay) && card.reads_back() {
        return adopt(choice, card);
    }
    if let Some(skip) = taken {
        return skip;
    }
    match recorded {
        Some(_) => Plan::ReAdd,
        None => Plan::Add,
    }
}

/// Repair, reading back `file`, a game's managed file, chosen now as `choice`: `None` when it's the
/// file the plugin wrote, to plan as Sync now does. When it's not, but it's identical to the file
/// RomM's would make, as an update stopped before recording it leaves it, it's adopted; otherwise
/// it's damaged, and RomM's is copied over it.
fn read_back(file: &FileRecord, choice: &Choice, card: &impl OnCard) -> Option<Plan> {
    let not_read_back = |error| Some(Plan::NotReadBack(file.path.clone(), error));
    match card.holds(&file.path, &file.fingerprint()) {
        Ok(true) => return None,
        Ok(false) => {}
        Err(error) => return not_read_back(error),
    }
    if let Some(romms) = choice.fingerprint() {
        match card.holds(&file.path, &romms) {
            Ok(true) => return Some(Plan::Adopt(file.path.clone())),
            Ok(false) => {}
            Err(error) => return not_read_back(error),
        }
    }
    let Some(at) = AssetPath::new(&file.path) else {
        return Some(Plan::NotInAssets(file.path.clone()));
    };
    Some(Plan::Damaged(at))
}

/// Repair, finding something the manifest doesn't record at `choice`'s path: whether it's the file
/// RomM's would make, to adopt. One RomM gives no hash known to be its is never adopted.
fn adopt(choice: &Choice, card: &impl OnCard) -> Plan {
    let Some(romms) = choice.fingerprint() else {
        return Plan::NoHash;
    };
    match card.holds(&choice.path, &romms) {
        Ok(true) => Plan::Adopt(choice.path.clone()),
        Ok(false) => Plan::InTheWay,
        Err(error) => Plan::NotReadBack(choice.path.clone(), error),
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
    card: &impl OnCard,
) -> Plan {
    let Some(file) = record.file() else {
        return Plan::OnPocket;
    };
    let romm = &choice.file;
    let same_hash = same_hash(romm, file);
    let changed = changed(choice, file);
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
        Change::Update => Plan::Update(at),
        Change::Replace => match taken(game_id, &choice.path, manifest, removing, card) {
            // A replace stopped after copying the new file, before deleting the old one, leaves
            // RomM's file at the new path.
            Some(Plan::InTheWay) if card.reads_back() => match adopt(choice, card) {
                Plan::Adopt(_) => Plan::AdoptReplacing(at),
                not_adopted => not_adopted,
            },
            Some(skip) => skip,
            None => Plan::Replace(at),
        },
        Change::Rename => {
            let to = renamed_to(choice, &file.path);
            match (
                AssetPath::new(&to),
                taken(game_id, &to, manifest, removing, card),
            ) {
                (Some(to), None) => Plan::Rename { from: at, to },
                _ => Plan::RenameBlocked(to),
            }
        }
    }
}

/// Whether RomM's file `romm` has the hash it had when `file` was copied from it; `None` unless both
/// RomM and the manifest have one.
fn same_hash(romm: &RommFile, file: &FileRecord) -> Option<bool> {
    let (now, then) = (romm.md5.as_deref()?, file.romm_file_md5.as_deref()?);
    Some(same_md5(now, then))
}

/// Whether RomM's file for `choice` changed since `file` was copied from it: its hash, or its size
/// when there's no hash to compare, or the hash may miss a change.
fn changed(choice: &Choice, file: &FileRecord) -> bool {
    let resized = choice.file.size != file.romm_file_size;
    match same_hash(&choice.file, file) {
        Some(true) => resized && choice.hash_may_miss_a_change(),
        Some(false) => true,
        None => resized,
    }
}

/// Whether RomM's file for `choice`, one of a Neo Geo game's, isn't the one the plugin wrote as
/// `own`: by its own size and hash, since the zip it may be in changes with any file inside. Without
/// a hash for it, whether RomM's file changed.
pub fn set_file_changed(choice: &Choice, own: &FileRecord) -> bool {
    match choice.fingerprint() {
        Some(romms) => romms.size != own.size || !same_md5(&romms.md5, &own.md5),
        None => changed(choice, own),
    }
}

/// Whether `choice` puts its game somewhere other than `recorded`, its path now, as the card
/// compares names. A zip RomM didn't list gets its extension from the file inside, so only its
/// name without the extension is known.
fn moves(choice: &Choice, recorded: &str) -> bool {
    match &choice.unpack {
        Unpack::UnlistedByExtension { stem, .. } => {
            !card::same_path(stem, card::without_extension(recorded))
        }
        _ => !card::same_path(&choice.path, recorded),
    }
}

/// Where `choice` renames its game, on the card at `recorded`, to. A zip RomM didn't list can still
/// have a hash, if only of the biggest file inside, so it can be renamed; its choice has the
/// platform's first extension until a download shows the file inside, which isn't downloaded for a
/// rename, so the file keeps the extension it has.
fn renamed_to(choice: &Choice, recorded: &str) -> String {
    match (&choice.unpack, extension(recorded)) {
        (Unpack::UnlistedByExtension { stem, .. }, Some(extension)) => {
            format!("{stem}.{extension}")
        }
        _ => choice.path.clone(),
    }
}

/// The extension of `path`'s file, without its dot.
fn extension(path: &str) -> Option<&str> {
    path.rsplit_once('.')
        .map(|(_, extension)| extension)
        .filter(|extension| !extension.contains('/'))
}

/// What to do with Neo Geo game `game_id`, chosen as `choice`, given what `plan` is given. A game on
/// the Pocket is updated in its recorded folder, and moved only once its files are RomM's, so one
/// whose files changed too is moved by the next sync. One with no file left there goes to RomM's
/// folder, and Repair finishes a move a stopped sync left partway. A file of it the core no longer
/// loads stays, and isn't copied again.
pub fn plan_set(
    game_id: u64,
    choice: &SetChoice,
    manifest: &Manifest,
    removing: &BTreeSet<u64>,
    card: &impl OnCard,
) -> SetPlan {
    let taken = |path: &str| taken(game_id, path, manifest, removing, card);
    plan_set_or_skip(manifest.game(game_id), choice, &taken, card).unwrap_or_else(|skip| skip)
}

/// `plan_set`, for the game recorded as `record`, if it is. `taken` says why nothing of it can go at
/// a path. The error is the plan that leaves the whole game as it is.
fn plan_set_or_skip(
    record: Option<&GameRecord>,
    choice: &SetChoice,
    taken: &impl Fn(&str) -> Option<Plan>,
    card: &impl OnCard,
) -> Result<SetPlan, SetPlan> {
    let Some(record) = record else {
        return new_set(choice, SetCopyKind::Add, taken, card);
    };
    let mut recorded = Vec::new();
    for file in &record.files {
        let at = AssetPath::new(&file.path);
        let at = at.ok_or_else(|| SetPlan::NotInAssets(file.path.clone()))?;
        recorded.push((at, file));
    }
    let folder = recorded
        .first()
        .map_or(choice.folder_path.as_str(), |(at, _)| at.folder());
    let renamed = !card::same_path(folder, &choice.folder_path);
    let mut moves = Vec::new();
    // Those a stopped sync moved to RomM's folder already, before recording it.
    let mut moved = Vec::new();
    if renamed {
        for (from, file) in &recorded {
            let name = card::file_name(from.as_str());
            let to = format!("{}/{name}", choice.folder_path);
            let to = AssetPath::new(&to).ok_or(SetPlan::RenameBlocked(to))?;
            let from = from.clone();
            if card.has(from.as_str()) {
                moves.push(FileMove { from, to });
                continue;
            }
            if taken(to.as_str()) != Some(Plan::InTheWay) {
                continue;
            }
            // Gone from its folder, with something at its new path: perhaps a stopped sync moved it.
            // Sync now, which doesn't read it, leaves the game to Repair. Moving the rest would
            // forget this file, and copying it to its old folder would leave it unable to follow.
            let left = || SetPlan::InTheWay(to.as_str().into());
            if !card.reads_back() {
                return Err(left());
            }
            let chosen = choice.file_named(name);
            let romms = chosen.and_then(|chosen| chosen.fingerprint());
            let is_ours = holds(card, to.as_str(), &file.fingerprint())?
                || match romms {
                    Some(romms) => holds(card, to.as_str(), &romms)?,
                    None => false,
                };
            if is_ours {
                moved.push(FileMove { from, to });
            } else if chosen.is_some() {
                return Err(left());
            }
        }
        if moves.is_empty() && moved.is_empty() {
            return new_set(choice, SetCopyKind::ReAdd, taken, card);
        }
        if !moved.is_empty() {
            return finish_move(choice, &recorded, moves, moved, taken, card);
        }
    }
    let mut files = SetFiles::default();
    for file in &choice.files {
        let name = card::file_name(&file.path);
        let named = |path: &str| card::same_path(card::file_name(path), name);
        let own = recorded.iter().find(|(at, _)| named(at.as_str()));
        let path = own.map_or(format!("{folder}/{name}"), |(at, _)| at.as_str().into());
        let file = Choice {
            path,
            ..file.clone()
        };
        files.plan(file, own.map(|(_, file)| *file), taken, card)?;
    }
    if !files.is_empty() {
        return Ok(files.into());
    }
    if !renamed {
        return Ok(SetPlan::OnPocket);
    }
    free_to_move(&moves, taken)?;
    Ok(SetPlan::Rename {
        moves,
        moved,
        copy: Vec::new(),
    })
}

/// Whether nothing is where `moves` puts a Neo Geo game's files. The error is the plan that keeps
/// its folder.
fn free_to_move(moves: &[FileMove], taken: &impl Fn(&str) -> Option<Plan>) -> Result<(), SetPlan> {
    let blocked = |moving: &&FileMove| taken(moving.to.as_str()).is_some();
    match moves.iter().find(blocked) {
        Some(blocked) => Err(SetPlan::RenameBlocked(blocked.to.as_str().into())),
        None => Ok(()),
    }
}

/// Repair's plan for a Neo Geo game whose files, `recorded`, a stopped sync was moving to its
/// choice's folder: `moved` are there already, and `moves` are still to move. Whatever else is to be
/// copied goes to the new folder. The error is the plan that leaves the game as it is.
fn finish_move(
    choice: &SetChoice,
    recorded: &[(AssetPath, &FileRecord)],
    moves: Vec<FileMove>,
    moved: Vec<FileMove>,
    taken: &impl Fn(&str) -> Option<Plan>,
    card: &impl OnCard,
) -> Result<SetPlan, SetPlan> {
    free_to_move(&moves, taken)?;
    let mut copy = Vec::new();
    for file in &choice.files {
        let name = card::file_name(&file.path);
        let named = |path: &AssetPath| card::same_path(card::file_name(path.as_str()), name);
        let own = recorded.iter().find(|(at, _)| named(at));
        let copied = match own {
            Some((_, own)) if moved.iter().any(|moved| named(&moved.to)) => {
                set_file_changed(file, own)
            }
            Some((at, own)) if card.has(at.as_str()) => {
                let mut files = SetFiles::default();
                let path = at.as_str().into();
                let here = Choice {
                    path,
                    ..file.clone()
                };
                files.plan(here, Some(own), taken, card)?;
                !files.is_empty()
            }
            // Nowhere on the card, unless it's at its new path unrecorded: once the game is recorded
            // there, the next Repair adopts it.
            _ => {
                let mut files = SetFiles::default();
                files.plan(file.clone(), None, taken, card)?;
                !files.copy.is_empty()
            }
        };
        if copied {
            copy.push(file.clone());
        }
    }
    Ok(SetPlan::Rename { moves, moved, copy })
}

/// What to do with a Neo Geo game that has no file the manifest records on the card, going to its
/// choice's folder, copied as `kind`. The error is the plan that skips it: the whole folder is left
/// alone when one of its files there isn't identical to RomM's.
fn new_set(
    choice: &SetChoice,
    kind: SetCopyKind,
    taken: &impl Fn(&str) -> Option<Plan>,
    card: &impl OnCard,
) -> Result<SetPlan, SetPlan> {
    let mut files = SetFiles::default();
    for file in &choice.files {
        files.plan(file.clone(), None, taken, card)?;
    }
    let SetFiles { copy, adopt, .. } = files;
    Ok(SetPlan::Files { copy, kind, adopt })
}

/// The files of a Neo Geo game to copy, and to record as they are, as `SetPlan::Files` has them.
#[derive(Default)]
struct SetFiles {
    copy: Vec<Choice>,
    kind: Option<SetCopyKind>,
    adopt: Vec<Choice>,
}

impl SetFiles {
    /// Adds what to do with `file`, whose path is where it is or goes, and which the manifest
    /// records there as `own`, if it does. Nothing is added when it's on the Pocket as it should
    /// be. The error is the plan that leaves the whole game as it is.
    fn plan(
        &mut self,
        file: Choice,
        own: Option<&FileRecord>,
        taken: &impl Fn(&str) -> Option<Plan>,
        card: &impl OnCard,
    ) -> Result<(), SetPlan> {
        let path = file.path.as_str();
        let kind = match own.filter(|_| card.has(path)) {
            Some(own) => {
                if card.reads_back() && !holds(card, path, &own.fingerprint())? {
                    // An update stopped before recording it leaves RomM's file there.
                    if let Some(romms) = file.fingerprint()
                        && holds(card, path, &romms)?
                    {
                        self.adopt.push(file);
                        return Ok(());
                    }
                    SetCopyKind::Repair
                } else if set_file_changed(&file, own) {
                    SetCopyKind::Update
                } else {
                    return Ok(());
                }
            }
            None => match taken(path) {
                None if own.is_some() => SetCopyKind::ReAdd,
                None => SetCopyKind::Update,
                Some(Plan::SamePath(other)) => return Err(SetPlan::SamePath(other)),
                Some(_) if card.reads_back() => {
                    let romms = file.fingerprint();
                    let romms = romms.ok_or_else(|| SetPlan::NoHash(path.into()))?;
                    if !holds(card, path, &romms)? {
                        return Err(SetPlan::InTheWay(path.into()));
                    }
                    self.adopt.push(file);
                    return Ok(());
                }
                Some(_) => return Err(SetPlan::InTheWay(path.into())),
            },
        };
        self.kind = self.kind.max(Some(kind));
        self.copy.push(file);
        Ok(())
    }

    fn is_empty(&self) -> bool {
        self.copy.is_empty() && self.adopt.is_empty()
    }
}

impl From<SetFiles> for SetPlan {
    fn from(files: SetFiles) -> Self {
        SetPlan::Files {
            copy: files.copy,
            // Only without a kind when there are none to copy.
            kind: files.kind.unwrap_or(SetCopyKind::Add),
            adopt: files.adopt,
        }
    }
}

/// `OnCard::holds`, the error being the plan that leaves a Neo Geo game as it is.
fn holds(card: &impl OnCard, path: &str, fingerprint: &Fingerprint) -> Result<bool, SetPlan> {
    let held = card.holds(path, fingerprint);
    held.map_err(|error| SetPlan::NotReadBack(path.into(), error))
}

/// Why nothing of game `game_id` can go at `path`: a game that stays on the Pocket holds it, or
/// something the plugin didn't put there is there. `None` when it's free, as it is when only games
/// this sync removes hold it, since their files are deleted first.
fn taken(
    game_id: u64,
    path: &str,
    manifest: &Manifest,
    removing: &BTreeSet<u64>,
    card: &impl OnCard,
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
    (!held && card.has(path)).then_some(Plan::InTheWay)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::choose::test_choice;
    use crate::hash::md5;
    use crate::manifest::{FileRecord, GameRecord, Source};
    use crate::romm::ArchiveMember;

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
        let game = GameRecord::new(
            "Tetris".into(),
            "gb".into(),
            vec![file],
            "2026-12-05T09:00:00Z".into(),
        );
        manifest.record(id, game);
    }

    /// What to do with Tetris, game 12, when this sync removes nothing.
    fn plan_tetris(choice: &Choice, manifest: &Manifest, on_card: impl Fn(&str) -> bool) -> Plan {
        plan(12, choice, manifest, &BTreeSet::new(), &on_card)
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
        let plan_for = |removing| plan(12, &choice(32768), &manifest, removing, &on_card);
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
        let plan_for = |removing: &BTreeSet<u64>| {
            plan(12, &choice(32768), &manifest, removing, &|_: &str| true)
        };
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
        // RomM hashed the zip without listing what's in it, and the file inside is a `.gb`.
        let mut renamed = test_choice("Tetris (World) (Rev 1).zip", 32768, Some(MD5.into()));
        renamed.path = "Assets/gb/common/Tetris (World) (Rev 1).gbc".into();
        renamed.unpack = Unpack::UnlistedByExtension {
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
    fn a_zip_romm_didnt_list_changed_when_its_size_did_whatever_its_hash() {
        // RomM's hash for a zip in a game's own folder covers only the biggest file inside.
        let mut manifest = hashed_tetris();
        let record = &mut manifest.game_mut(12).unwrap().files[0];
        record.romm_file_name = "Tetris.zip".into();
        let record = record.clone();
        let zip = |name: &str, size, unpack: &Unpack| Choice {
            path: PATH.into(),
            unpack: unpack.clone(),
            ..test_choice(name, size, Some(MD5.into()))
        };
        let look_inside = Unpack::UnlistedByExtension {
            extensions: vec!["gb".into()],
            stem: "Assets/gb/common/Tetris (World)".into(),
            region_order: Vec::new(),
        };
        // Copied as it is, by a core that takes zips, or looked inside.
        for unpack in [Unpack::No, look_inside] {
            let plan = |name, size| plan_on_pocket(&zip(name, size, &unpack), &manifest);
            assert_eq!(plan("Tetris.zip", 32768), Plan::OnPocket);
            assert_eq!(plan("Tetris.zip", 40000), Plan::Update(at(PATH)));
            // Renamed too, it isn't the same file under another name.
            assert_eq!(plan("Tetris v2.zip", 40000), Plan::Update(at(PATH)));
        }
        // A Neo Geo game's files, too.
        let named = Unpack::UnlistedNamed("prom".into());
        assert!(!set_file_changed(
            &zip("Tetris.zip", 32768, &named),
            &record
        ));
        assert!(set_file_changed(&zip("Tetris.zip", 40000, &named), &record));
        // RomM's hash for a zip it listed covers every file inside.
        let listed = Unpack::Listed(ArchiveMember {
            name: "Tetris (World).gb".into(),
            size: 32768,
            md5_hash: None,
        });
        let repacked = zip("Tetris.zip", 40000, &listed);
        assert_eq!(plan_on_pocket(&repacked, &manifest), Plan::OnPocket);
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

    const GAME: &[u8] = b"a Game Boy game";

    /// Tetris chosen as RomM's file holding `bytes`, with RomM's hash for it.
    fn romms(bytes: &[u8]) -> Choice {
        test_choice("Tetris (World).gb", bytes.len() as u64, Some(md5(bytes)))
    }

    /// The manifest recording Tetris at `path` as the file holding `bytes`, copied from RomM's.
    fn recording(path: &str, bytes: &[u8]) -> Manifest {
        let mut manifest = manifest_with_tetris_at(path);
        let file = &mut manifest.game_mut(12).unwrap().files[0];
        (file.size, file.md5) = (bytes.len() as u64, md5(bytes));
        (file.romm_file_size, file.romm_file_md5) = (bytes.len() as u64, Some(md5(bytes)));
        manifest
    }

    #[test]
    fn repair_adopts_a_file_identical_to_romms_at_a_games_path() {
        let manifest = Manifest::new("c1a2");
        let plan_with =
            |choice: &Choice, card: &FakeCard| plan(12, choice, &manifest, &BTreeSet::new(), card);
        let identical = FakeCard::with(&[(PATH, GAME)]);
        assert_eq!(
            plan_with(&romms(GAME), &identical),
            Plan::Adopt(PATH.into())
        );
        let different = FakeCard::with(&[(PATH, b"another Game Boy")]);
        assert_eq!(
            plan_with(&romms(b"another Game Boy"), &identical),
            Plan::InTheWay
        );
        assert_eq!(plan_with(&romms(GAME), &different), Plan::InTheWay);
        // Without RomM's hash there's nothing to show it's the same file.
        let unhashed = test_choice("Tetris (World).gb", GAME.len() as u64, None);
        assert_eq!(plan_with(&unhashed, &identical), Plan::NoHash);
        // A zip's hash in RomM is over the files inside, so a zip copied as it is has none.
        let mut zip = test_choice("Tetris (World).zip", GAME.len() as u64, Some(md5(GAME)));
        zip.path = PATH.into();
        assert_eq!(plan_with(&zip, &identical), Plan::NoHash);
        let unread = plan(
            12,
            &romms(GAME),
            &manifest,
            &BTreeSet::new(),
            &FakeCard::unreadable(&[(PATH, GAME)]),
        );
        assert_eq!(unread, Plan::NotReadBack(PATH.into(), FakeCard::error()));
    }

    #[test]
    fn repair_adopts_a_file_from_a_zip_by_what_romm_listed_in_it() {
        let manifest = Manifest::new("c1a2");
        let mut zipped = test_choice("Tetris (World).zip", 64 * 1024 * 1024, None);
        zipped.path = PATH.into();
        zipped.unpack = Unpack::Listed(ArchiveMember {
            name: "Tetris (World).gb".into(),
            size: GAME.len() as u64,
            md5_hash: Some(md5(GAME)),
        });
        let card = FakeCard::with(&[(PATH, GAME)]);
        let plan_with = |card: &FakeCard| plan(12, &zipped, &manifest, &BTreeSet::new(), card);
        assert_eq!(plan_with(&card), Plan::Adopt(PATH.into()));
        // Nothing to adopt, so it's copied.
        assert_eq!(plan_with(&FakeCard::with(&[])), Plan::Add);
    }

    #[test]
    fn repair_plans_the_plugins_own_file_as_sync_now_does_when_its_the_one_it_wrote() {
        let manifest = recording(PATH, GAME);
        let card = FakeCard::with(&[(PATH, GAME)]);
        let plan_with = |choice: &Choice| plan(12, choice, &manifest, &BTreeSet::new(), &card);
        assert_eq!(plan_with(&romms(GAME)), Plan::OnPocket);
        assert_eq!(plan_with(&romms(b"Tetris, fixed")), Plan::Update(at(PATH)));
    }

    #[test]
    fn repair_copies_the_plugins_own_file_again_when_its_damaged() {
        let manifest = recording(PATH, GAME);
        let plan_with = |card: &FakeCard| plan(12, &romms(GAME), &manifest, &BTreeSet::new(), card);
        assert_eq!(
            plan_with(&FakeCard::with(&[(PATH, b"a Game Boy gamf")])),
            Plan::Damaged(at(PATH))
        );
        assert_eq!(
            plan_with(&FakeCard::with(&[(PATH, b"cut off")])),
            Plan::Damaged(at(PATH))
        );
        let unread = plan(
            12,
            &romms(GAME),
            &manifest,
            &BTreeSet::new(),
            &FakeCard::unreadable(&[(PATH, GAME)]),
        );
        assert_eq!(unread, Plan::NotReadBack(PATH.into(), FakeCard::error()));
    }

    #[test]
    fn repair_records_the_plugins_own_file_when_its_romms_new_one_already() {
        // An update stopped after writing the file and before recording it.
        let manifest = recording(PATH, GAME);
        let card = FakeCard::with(&[(PATH, b"Tetris, fixed")]);
        let fixed = romms(b"Tetris, fixed");
        let plan = plan(12, &fixed, &manifest, &BTreeSet::new(), &card);
        assert_eq!(plan, Plan::Adopt(PATH.into()));
    }

    #[test]
    fn repair_records_a_game_under_its_new_name_after_a_stopped_rename() {
        let manifest = recording(PATH, GAME);
        let card = FakeCard::with(&[(RENAMED, GAME)]);
        let renamed = test_choice("Tetris (World) (Rev 1).gb", 15, Some(md5(GAME)));
        let plan = plan(12, &renamed, &manifest, &BTreeSet::new(), &card);
        assert_eq!(plan, Plan::Adopt(RENAMED.into()));
    }

    #[test]
    fn repair_finishes_replacing_a_games_old_file_when_romms_new_one_is_there_already() {
        let manifest = recording(PATH, GAME);
        let mut other = test_choice("Tetris (World) (Rev 1).gb", 10, Some(md5(b"Revision 1")));
        other.file.id = 32;
        let plan_with = |card: &FakeCard| plan(12, &other, &manifest, &BTreeSet::new(), card);
        let both = FakeCard::with(&[(PATH, GAME), (RENAMED, b"Revision 1")]);
        assert_eq!(plan_with(&both), Plan::AdoptReplacing(at(PATH)));
        let theirs = FakeCard::with(&[(PATH, GAME), (RENAMED, b"Revision X")]);
        assert_eq!(plan_with(&theirs), Plan::InTheWay);
        assert_eq!(
            plan_with(&FakeCard::with(&[(PATH, GAME)])),
            Plan::Replace(at(PATH))
        );
    }
}
