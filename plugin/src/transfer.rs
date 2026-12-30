//! Copying a chosen game or a BIOS file onto the Pocket: download it in pieces into `host/tmp/`,
//! check it, unzip it there, copy it to the card, and make the record for the manifest. See
//! Architecture.md, sections 9.4 and 9.5. A file is never held in memory whole, only a piece of its
//! download at a time, so a file of any size can be copied.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use zip::ZipArchive;
use zip::result::ZipError;

use crate::card::{self, AssetPath, BiosFile, Card, FileError, IoProblem};
use crate::choose::{self, Choice, RommFile, Unpack};
use crate::hash::{self, Fingerprint, Fingerprinter, same_md5};
use crate::manifest::{BiosRecord, FileRecord, GameRecord, Source};
use crate::pocket_sync::PocketSync;
use crate::romm::{
    self, ArchiveMember, BaseUrl, Download, Firmware, Game, ListError, Piece, RequestError, SignIn,
};
use crate::staging::{Staged, Staging};

/// How much of a file is downloaded at a time, give or take the byte `download_in_pieces` adds to
/// the last piece: under the 50 MB Extism allows a response (Architecture §3.2), and as big as the
/// biggest Game Boy Advance cartridge, so most games come in one piece.
pub const PIECE: u64 = 32 * 1024 * 1024;

/// How many times a piece is asked for before its file fails, when RomM answers with a problem that
/// may pass.
const TRIES: u32 = 3;

/// How long to wait before asking for a piece again.
const RETRY_AFTER: Duration = Duration::from_secs(2);

/// How much is unzipped at a time.
const UNZIP_SIZE: usize = 1024 * 1024;

/// The name of a file's download in its folder in `host/tmp/`.
const DOWNLOADED: &str = "download";

/// The name of the file unzipped from a download, beside it.
const UNZIPPED: &str = "unzipped";

/// Why a game or BIOS file wasn't copied.
#[derive(Debug, PartialEq)]
pub enum CopyError {
    /// Copying can't go on, for this file or any other.
    Stop(Stop),
    /// This game or BIOS file can't be copied, but the next one may be.
    Game(GameError),
}

/// Why copying stops.
#[derive(Debug, PartialEq)]
pub enum Stop {
    /// RomM didn't accept the sign-in, or pairing didn't grant `roms.read`.
    Refused(ListError),
    /// The card is full, read-only or not RomM Sync's to write.
    Card(FileError),
    /// A download can't be kept in `host/tmp/` on the computer, as when its disk is full.
    Staging(IoProblem),
}

/// Why one game wasn't copied. A BIOS file fails only as a download, or when it can't be written.
#[derive(Debug, PartialEq)]
pub enum GameError {
    /// The download got no answer RomM Sync can use.
    Download(RequestError),
    /// RomM no longer has the file, as when it changed after the game list was read.
    FileGone,
    /// The download's size isn't the size RomM gave for the file. A download longer than that is
    /// stopped at the end of the piece that makes it too long.
    WrongSize { expected: u64, got: u64 },
    /// The download's MD5 isn't RomM's.
    WrongHash,
    /// Its zip can't be read.
    ZipUnreadable,
    /// It's a Neo Geo game whose zip, which RomM didn't list, holds none of the files its core loads:
    /// it isn't a Darksoft set.
    NotDarksoft,
    /// This file, to take from its zip, isn't in it.
    NotInZip(String),
    /// This file from its zip isn't the one RomM listed: its size or MD5 differs.
    WrongMember(String),
    /// Its zip, which RomM didn't list, holds no file with one of these extensions, the platform's.
    NoFileInZip(Vec<String>),
    /// Its zip, which RomM didn't list, holds several files that could be the game, and RomM's
    /// region order doesn't pick one. Holds their names.
    SeveralInZip(Vec<String>),
    /// Something is already at this path, where it would go: a file of the user's, or of another
    /// game, as when the file from its unlisted zip has another extension than the plan thought.
    /// It's never replaced (Architecture §13, rule 1).
    InTheWay(String),
    /// Writing it to the card failed, in a way that may not stop the next game.
    NotWritten(FileError),
}

impl From<GameError> for CopyError {
    fn from(error: GameError) -> Self {
        CopyError::Game(error)
    }
}

/// What games and BIOS files are copied with: RomM, `host/tmp/` and the card.
pub struct Copier<'a> {
    pub base: &'a BaseUrl,
    pub sign_in: &'a SignIn,
    pub staging: &'a Staging,
    pub card: &'a Card,
    /// The log line saying `done` bytes of a file of `size` bytes are downloaded, logged after each
    /// piece of a file bigger than one piece.
    pub progress: &'a dyn Fn(u64, u64) -> String,
}

/// Where `copy_game` puts a game's copy, and what it records it as.
pub struct Destination<'a> {
    /// The managed file it's written over, keeping that file's path: an update, or Repair copying a
    /// damaged file again. `None` for a new copy at the choice's path, where nothing may be.
    pub over: Option<&'a AssetPath>,
    /// The Pocket platform it's recorded for: the one whose folder it's in, which for a game already
    /// on the Pocket may not be the choice's (Architecture §9.5, step 1).
    pub platform: &'a str,
    /// When it was first put on the Pocket, as RFC 3339.
    pub added_at: &'a str,
}

/// Copies `game`, chosen as `choice`, onto the Pocket as `destination` says, and returns its record
/// for the manifest. `recorded` is its record until now, `None` for a game that isn't on the Pocket
/// yet. It's downloaded, checked and unzipped in `host/tmp/<game ID>/`, which is
/// deleted once it's copied or fails. Nothing is written to the card until the file is checked.
pub fn copy_game(
    pocket_sync: &mut impl PocketSync,
    copier: &Copier,
    game: &Game,
    choice: &Choice,
    recorded: Option<&GameRecord>,
    destination: &Destination,
) -> Result<GameRecord, CopyError> {
    let file = &choice.file;
    let staged = stage(copier, &game.id.to_string())?;
    let downloaded = staged.path(DOWNLOADED);
    let checked = download_file(pocket_sync, copier, game, file, &downloaded)?;
    let own = recorded.and_then(GameRecord::file);
    let own = own.map(FileRecord::fingerprint);
    let unzipped = staged.path(UNZIPPED);
    let (from, checked, path) = unpack(choice, own.as_ref(), downloaded, checked, unzipped)?;
    let path = place(copier.card, &from, checked.size, destination.over, &path)?;
    let record = file_record(file, path, checked, choice.source());
    Ok(GameRecord::new(
        game.log_name(),
        destination.platform.into(),
        vec![record],
        destination.added_at.into(),
    ))
}

/// Downloads `file` of `game` to `to` and checks it.
fn download_file(
    pocket_sync: &mut impl PocketSync,
    copier: &Copier,
    game: &Game,
    file: &RommFile,
    to: &Path,
) -> Result<Fingerprint, CopyError> {
    let download = romm::game_file(copier.base, copier.sign_in, game.id, file.id, &file.name);
    // RomM's hash for a zip isn't the zip's own, so a zip is checked by size only.
    let expected_md5 = file.md5.as_deref().filter(|_| !file.is_zip());
    download_checked(pocket_sync, copier, &download, file.size, expected_md5, to)
}

/// The file `choice` puts on the card, out of its RomM file, at `downloaded` with fingerprint
/// `checked`: where it is, unzipped to `unzipped` when that's a zip, its fingerprint, and its path
/// on the card. `own` is the fingerprint of the file the Pocket has for the game, if it has one.
fn unpack(
    choice: &Choice,
    own: Option<&Fingerprint>,
    downloaded: PathBuf,
    checked: Fingerprint,
    unzipped: PathBuf,
) -> Result<(PathBuf, Fingerprint, String), CopyError> {
    let path = choice.path.clone();
    Ok(match &choice.unpack {
        Unpack::No => (downloaded, checked, path),
        Unpack::Listed(member) => {
            let checked = unzip(&downloaded, member, &unzipped)?;
            (unzipped, checked, path)
        }
        Unpack::UnlistedNamed(name) => {
            let checked = unzip_named(&downloaded, name, &unzipped)?;
            (unzipped, checked, path)
        }
        Unpack::UnlistedByExtension {
            extensions,
            stem,
            region_order,
        } => {
            let (extension, checked) =
                unzip_unlisted(&downloaded, extensions, region_order, own, &unzipped)?;
            // The plan checked the path only with the platform's first extension. Writing never
            // replaces what's at the one it holds.
            (unzipped, checked, format!("{stem}.{extension}"))
        }
    })
}

/// Why a Neo Geo game's files weren't all copied.
#[derive(Debug, PartialEq)]
pub struct SetError {
    pub error: CopyError,
    /// The game's record with the files it did replace, to keep in the manifest, so the next sync
    /// copies only the rest. `None` when the card is as it was.
    pub replaced: Option<Box<GameRecord>>,
}

impl From<CopyError> for SetError {
    fn from(error: CopyError) -> Self {
        let replaced = None;
        SetError { error, replaced }
    }
}

/// Copies `files` of Neo Geo game `game` onto the Pocket, each over the game's own file at its path,
/// as `recorded` has it, or where nothing is, and returns the game's record for the manifest:
/// `recorded`'s other files too. `recorded` is `None` for a game that isn't on the Pocket yet.
/// `added_at` is when it was first put there. Every file is downloaded into `host/tmp/<game ID>/`,
/// a zip several of them are in only once, and checked before any is written to the card. When one
/// can't be written, those written where nothing was are deleted, so the card never keeps files the
/// manifest doesn't record, and those replaced are in the error (Architecture §9.6, step 6).
pub fn copy_set(
    pocket_sync: &mut impl PocketSync,
    copier: &Copier,
    game: &Game,
    files: &[Choice],
    recorded: Option<&GameRecord>,
    added_at: &str,
) -> Result<GameRecord, SetError> {
    let staged = stage(copier, &game.id.to_string())?;
    let mut checked = Vec::new();
    // By RomM's file ID: several files may come out of one zip.
    let mut downloads = HashMap::new();
    for (index, choice) in files.iter().enumerate() {
        let file = &choice.file;
        let downloaded = staged.path(&format!("{DOWNLOADED}-{}", file.id));
        let fingerprint = match downloads.get(&file.id) {
            Some(fingerprint) => Fingerprint::clone(fingerprint),
            None => {
                let fingerprint = download_file(pocket_sync, copier, game, file, &downloaded)?;
                check_darksoft(&downloaded, files)?;
                downloads.insert(file.id, fingerprint.clone());
                fingerprint
            }
        };
        let unzipped = staged.path(&format!("{UNZIPPED}-{index}"));
        // A Neo Geo game's files are taken out by name, so none has to be told from another.
        let (from, fingerprint, _) = unpack(choice, None, downloaded, fingerprint, unzipped)?;
        checked.push((choice, from, fingerprint));
    }
    let set_record = |files| {
        let platform = card::NEO_GEO_PLATFORM.into();
        GameRecord::new(game.log_name(), platform, files, added_at.into())
    };
    // The game's files on the card as each is written: `kept` without those written where nothing
    // was, which don't stay when a later one can't be written.
    let mut kept = recorded.map_or(Vec::new(), |record| files_beside(record, files));
    let mut records = kept.clone();
    let mut replaced = false;
    let mut new = Vec::new();
    for (choice, from, fingerprint) in checked {
        let path = choice.path.as_str();
        let own = kept
            .iter()
            .position(|file| card::same_path(&file.path, path));
        let over = own
            .filter(|_| copier.card.has(path))
            .and_then(|_| AssetPath::new(path));
        if let Err(error) = place(copier.card, &from, fingerprint.size, over.as_ref(), path) {
            take_back(copier.card, &new, path);
            let replaced = replaced.then(|| Box::new(set_record(kept)));
            return Err(SetError { error, replaced });
        }
        let record = file_record(&choice.file, path.into(), fingerprint, choice.source());
        match own {
            Some(own) if over.is_some() => {
                kept[own] = record.clone();
                replaced = true;
            }
            _ => new.push(path),
        }
        match own {
            Some(own) => records[own] = record,
            None => records.push(record),
        }
    }
    Ok(set_record(records))
}

/// The record of Neo Geo game `game` with `files`, on the card already and identical to RomM's:
/// Repair adopts them without copying them. It keeps `recorded`'s other files in their folder.
/// `added_at` is when the game was first put on the Pocket.
pub fn adopted_set(
    game: &Game,
    files: &[Choice],
    recorded: Option<&GameRecord>,
    added_at: &str,
) -> GameRecord {
    let mut records = recorded.map_or(Vec::new(), |record| files_beside(record, files));
    for choice in files {
        // Only a file with a fingerprint is shown to be identical.
        let Some(romms) = choice.fingerprint() else {
            continue;
        };
        let path = choice.path.clone();
        let record = file_record(&choice.file, path, romms, choice.source());
        match records
            .iter_mut()
            .find(|own| card::same_path(&own.path, &record.path))
        {
            Some(own) => *own = record,
            None => records.push(record),
        }
    }
    let platform = card::NEO_GEO_PLATFORM.into();
    GameRecord::new(game.log_name(), platform, records, added_at.into())
}

/// The files of `recorded` in the folder `files` go to. Those recorded in another are gone from the
/// card: RomM renamed the game's folder, and it's copied to the new one.
fn files_beside(recorded: &GameRecord, files: &[Choice]) -> Vec<FileRecord> {
    let folder = |path: &str| {
        path.rsplit_once('/')
            .map(|(folder, _)| folder.to_uppercase())
    };
    let to = files.first().and_then(|choice| folder(&choice.path));
    let beside = |file: &&FileRecord| folder(&file.path) == to;
    recorded.files.iter().filter(beside).cloned().collect()
}

/// Deletes the files at `new`, of a Neo Geo game whose file at `failed` couldn't be written, and the
/// game's folder when that leaves it empty. One that can't be deleted is in the way at the next
/// sync, and Repair's to adopt.
fn take_back(card: &Card, new: &[&str], failed: &str) {
    for path in new {
        let _ = card.delete_managed(path);
    }
    card.delete_empty_set_folder(failed);
}

/// The record of RomM's `file`, written to the card at `path` as `written` describes, from
/// `source`.
fn file_record(file: &RommFile, path: String, written: Fingerprint, source: Source) -> FileRecord {
    FileRecord {
        path,
        size: written.size,
        md5: written.md5.to_ascii_lowercase(),
        romm_file_id: file.id,
        romm_file_name: file.name.clone(),
        romm_file_size: file.size,
        romm_file_md5: file.md5.clone(),
        source,
    }
}

/// Copies BIOS file `bios`, which is RomM's firmware file `firmware`, onto the Pocket as it is, and
/// returns its record for the manifest. It's written where nothing is, or over the plugin's own
/// damaged copy at `over`: Repair. It's downloaded in `host/tmp/bios-<firmware ID>/`, as a game is,
/// and nothing is written to the card until it's checked against RomM's size and MD5.
pub fn copy_bios_file(
    pocket_sync: &mut impl PocketSync,
    copier: &Copier,
    bios: &BiosFile,
    firmware: &Firmware,
    over: Option<&AssetPath>,
) -> Result<BiosRecord, CopyError> {
    let (staged, checked) = download_firmware(pocket_sync, copier, firmware)?;
    let downloaded = staged.path(DOWNLOADED);
    place(copier.card, &downloaded, checked.size, over, &bios.path)?;
    Ok(bios_record(firmware, checked))
}

/// A zip of BIOS files in RomM's firmware, downloaded and checked in `host/tmp/`, for
/// `copy_zipped_bios_file` to copy each from. It's deleted when dropped.
pub struct BiosZip<'a> {
    firmware: &'a Firmware,
    staged: Staged,
}

/// Downloads RomM's firmware file `firmware`, a zip of BIOS files, as `copy_bios_file` does.
pub fn download_bios_zip<'a>(
    pocket_sync: &mut impl PocketSync,
    copier: &Copier,
    firmware: &'a Firmware,
) -> Result<BiosZip<'a>, CopyError> {
    let (staged, _) = download_firmware(pocket_sync, copier, firmware)?;
    Ok(BiosZip { firmware, staged })
}

/// Downloads RomM's firmware file `firmware` as `DOWNLOADED` in `host/tmp/bios-<firmware ID>/`, and
/// checks it against RomM's size and MD5. Returns the folder and the file's fingerprint.
fn download_firmware(
    pocket_sync: &mut impl PocketSync,
    copier: &Copier,
    firmware: &Firmware,
) -> Result<(Staged, Fingerprint), CopyError> {
    let staged = stage(copier, &format!("bios-{}", firmware.id))?;
    let download = romm::firmware_file(copier.base, copier.sign_in, firmware);
    let (size, md5) = (firmware.file_size_bytes, firmware.md5_hash.as_deref());
    let to = staged.path(DOWNLOADED);
    let checked = download_checked(pocket_sync, copier, &download, size, md5, &to)?;
    Ok((staged, checked))
}

/// Copies BIOS file `bios` out of `zip` onto the Pocket, as `copy_bios_file` does, once it's shown
/// to be `dump`. It's the file with its name in the zip, whatever folder it's in there.
pub fn copy_zipped_bios_file(
    copier: &Copier,
    zip: &BiosZip,
    bios: &BiosFile,
    dump: &Fingerprint,
    over: Option<&AssetPath>,
) -> Result<BiosRecord, CopyError> {
    let downloaded = zip.staged.path(DOWNLOADED);
    let archive = open_zip(&downloaded)?;
    let named = |name: &str| {
        !name.starts_with("__MACOSX/") && choose::base_name(name).eq_ignore_ascii_case(&bios.name)
    };
    // One whose name can't be read isn't it.
    let mut names = archive.file_names().filter_map(Result::ok);
    let name = names
        .find(|name| named(name))
        .ok_or_else(|| GameError::NotInZip(bios.name.clone()))?;
    let member = ArchiveMember {
        name: name.into(),
        size: dump.size,
        md5_hash: Some(dump.md5.clone()),
    };
    let unzipped = zip.staged.path(UNZIPPED);
    let checked = unzip(&downloaded, &member, &unzipped)?;
    place(copier.card, &unzipped, checked.size, over, &bios.path)?;
    Ok(bios_record(zip.firmware, checked))
}

/// The record of a BIOS file on the card as `written` describes, from RomM's firmware file
/// `firmware`, or from inside it.
pub fn bios_record(firmware: &Firmware, written: Fingerprint) -> BiosRecord {
    BiosRecord {
        size: written.size,
        md5: written.md5.to_ascii_lowercase(),
        romm_firmware_id: firmware.id,
        romm_file_name: firmware.file_name.clone(),
        romm_file_md5: firmware.md5_hash.clone(),
    }
}

/// The record of `game`, chosen as `choice`, whose file is at `path` on the card already, identical
/// to the one RomM's file makes: Repair adopts it, as `destination` says, without copying it. `None`
/// when RomM gives no size and MD5 to record it by (`Choice::fingerprint`).
pub fn adopted(
    game: &Game,
    choice: &Choice,
    path: &str,
    destination: &Destination,
) -> Option<GameRecord> {
    let romms = choice.fingerprint()?;
    let record = file_record(&choice.file, path.into(), romms, choice.source());
    Some(GameRecord::new(
        game.log_name(),
        destination.platform.into(),
        vec![record],
        destination.added_at.into(),
    ))
}

/// A new folder in `host/tmp/` named `name`, for one file's download. Copying stops when it can't
/// be made: no other file's could be either.
fn stage(copier: &Copier, name: &str) -> Result<Staged, CopyError> {
    copier.staging.folder(name).map_err(not_staged)
}

/// Copying stops because of `error`, keeping a download in `host/tmp/`.
fn not_staged(error: io::Error) -> CopyError {
    CopyError::Stop(Stop::Staging(error.into()))
}

/// Downloads `download`, RomM's file of `size` bytes, to `to`, and checks it against `size`, and
/// against `expected_md5` when there's one to check. Returns its fingerprint. The error says why
/// it can't be used.
fn download_checked(
    pocket_sync: &mut impl PocketSync,
    copier: &Copier,
    download: &Download,
    size: u64,
    expected_md5: Option<&str>,
    to: &Path,
) -> Result<Fingerprint, CopyError> {
    let downloaded = download_in_pieces(pocket_sync, copier, download, size, to, PIECE)?;
    if downloaded.size != size {
        let got = downloaded.size;
        return Err(GameError::WrongSize {
            expected: size,
            got,
        }
        .into());
    }
    if expected_md5.is_some_and(|expected| !same_md5(&downloaded.md5, expected)) {
        return Err(GameError::WrongHash.into());
    }
    Ok(downloaded)
}

/// Downloads `download`, RomM's file of `size` bytes, to `to`, `piece_size` bytes at a time,
/// appending each piece, and returns the fingerprint of what it got. Each piece of a file bigger
/// than one piece logs how much is downloaded. Response headers, which would give the file's size,
/// don't reach the plugin, so the last piece asks for one byte more than RomM's size leaves: the
/// file ends where a piece comes back shorter than asked for, or RomM says nothing is left (`416`),
/// and a file longer than RomM says shows up without asking again. Downloading stops once there's
/// more than `size`.
fn download_in_pieces(
    pocket_sync: &mut impl PocketSync,
    copier: &Copier,
    download: &Download,
    size: u64,
    to: &Path,
    piece_size: u64,
) -> Result<Fingerprint, CopyError> {
    let mut file = File::create(to).map_err(not_staged)?;
    let mut downloaded = Fingerprinter::default();
    loop {
        let start = downloaded.size();
        let left = size.saturating_sub(start);
        let length = match left <= piece_size {
            true => left + 1,
            false => piece_size,
        };
        let (bytes, last) = match download_piece_retrying(pocket_sync, download, start, length)? {
            Piece::Part(bytes) => {
                let last = (bytes.len() as u64) < length;
                (bytes, last)
            }
            // A server that doesn't serve pieces sends the whole file to the first request.
            Piece::Whole(bytes) if start == 0 => (bytes, true),
            Piece::Whole(_) => {
                return Err(GameError::Download(RequestError::Unexpected(200)).into());
            }
            Piece::PastEnd => break,
            Piece::Gone => return Err(GameError::FileGone.into()),
        };
        file.write_all(&bytes).map_err(not_staged)?;
        downloaded.add(&bytes);
        // On a line of its own, inside the copy's open line, which ends with the copy's mark.
        if size > piece_size {
            pocket_sync.write(&format!("\n{}", (copier.progress)(downloaded.size(), size)));
        }
        if last || downloaded.size() > size {
            break;
        }
    }
    Ok(downloaded.finish())
}

/// RomM's `length` bytes of `download`'s file from byte `start`, as `romm::download_piece` gets
/// them, but asked for again when RomM answers with a problem that may pass, `TRIES` times in all.
/// A rejected sign-in stops copying.
fn download_piece_retrying(
    pocket_sync: &mut impl PocketSync,
    download: &Download,
    start: u64,
    length: u64,
) -> Result<Piece, CopyError> {
    let mut tries = 1;
    loop {
        match romm::download_piece(pocket_sync, download, start, length) {
            Ok(piece) => return Ok(piece),
            Err(ListError::Request(error)) if tries < TRIES && may_pass(&error) => {
                tries += 1;
                pocket_sync.wait(RETRY_AFTER);
            }
            Err(ListError::Request(error)) => return Err(GameError::Download(error).into()),
            Err(refused) => return Err(CopyError::Stop(Stop::Refused(refused))),
        }
    }
}

/// Whether `error` may not happen when the same request is sent again: a problem of the server's
/// own (`5xx`), too many requests (`429`), or the rare failure without a response that doesn't end
/// the plugin's call (`PocketSync::send`).
fn may_pass(error: &RequestError) -> bool {
    match error {
        RequestError::NoResponse => true,
        RequestError::Unexpected(status) => *status == 429 || *status >= 500,
    }
}

/// Copies the checked file at `from`, in `host/tmp/`, `size` bytes, to the card: over the managed
/// file at `over`, keeping its path, or else as a new game or BIOS file at `path`, which never
/// replaces anything already there. Returns the path it's at. A copy of another size isn't kept. A
/// full, read-only or forbidden card stops copying; any other problem may be this file's alone.
fn place(
    card: &Card,
    from: &Path,
    size: u64,
    over: Option<&AssetPath>,
    path: &str,
) -> Result<String, CopyError> {
    let contents = File::open(from).map_err(not_staged)?;
    let (written, path) = match over {
        Some(over) => (card.update_managed(over, contents, size), over.as_str()),
        None => (card.write_game(path, contents, size), path),
    };
    written.map_err(|error| not_written(error, path))?;
    Ok(path.into())
}

/// Why the game or BIOS file at `path` wasn't written to the card: `error`. A full, read-only or
/// forbidden card stops copying.
fn not_written(error: FileError, path: &str) -> CopyError {
    match error {
        FileError::Io(IoProblem::Exists) => GameError::InTheWay(path.into()).into(),
        FileError::Io(IoProblem::Full | IoProblem::ReadOnly | IoProblem::NotAllowed) => {
            CopyError::Stop(Stop::Card(error))
        }
        _ => GameError::NotWritten(error).into(),
    }
}

/// The zip downloaded to `zip`, in `host/tmp/`.
fn open_zip(zip: &Path) -> Result<ZipArchive<BufReader<File>>, CopyError> {
    let file = File::open(zip).map_err(not_staged)?;
    Ok(ZipArchive::new(BufReader::new(file)).map_err(|_| GameError::ZipUnreadable)?)
}

/// Unzips `member` of the zip at `zip` to `to`, beside it, checks it against its size and MD5 in
/// RomM's listing, and returns its fingerprint.
fn unzip(zip: &Path, member: &ArchiveMember, to: &Path) -> Result<Fingerprint, CopyError> {
    let mut archive = open_zip(zip)?;
    let mut file = archive.by_name(&member.name).map_err(|error| match error {
        ZipError::FileNotFound => GameError::NotInZip(member.name.clone()),
        _ => GameError::ZipUnreadable,
    })?;
    // Checked before unzipping, so a file of another size isn't unzipped in vain.
    if file.size() != member.size {
        return Err(GameError::WrongMember(member.name.clone()).into());
    }
    let unzipped = unzip_to(&mut file, to)?;
    let matches = unzipped.size == member.size
        && (member.md5_hash.as_deref()).is_none_or(|expected| same_md5(&unzipped.md5, expected));
    if !matches {
        return Err(GameError::WrongMember(member.name.clone()).into());
    }
    Ok(unzipped)
}

/// The files of `archive`, by index and full name. Folders, and the `__MACOSX` copies a Mac adds,
/// aren't files.
fn files_in(archive: &mut ZipArchive<BufReader<File>>) -> Result<Vec<(usize, String)>, CopyError> {
    let mut files = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|_| GameError::ZipUnreadable)?;
        let name = entry
            .name()
            .map_err(|_| GameError::ZipUnreadable)?
            .to_string();
        let copied_by_mac =
            name.starts_with("__MACOSX/") || choose::base_name(&name).starts_with("._");
        if !entry.is_dir() && !copied_by_mac {
            files.push((index, name));
        }
    }
    Ok(files)
}

/// The index in its zip of the file named `name`, as the card compares names, in any folder, among
/// `files`, which `files_in` gave.
fn index_named(files: &[(usize, String)], name: &str) -> Option<usize> {
    let mut files = files.iter();
    let file = files.find(|(_, file)| card::same_path(choose::base_name(file), name));
    file.map(|(index, _)| *index)
}

/// Checks that the zip at `zip`, when RomM didn't list it, holds any of the Neo Geo game's `files` to
/// take out of it. One that holds only some fails when the first it lacks is taken out.
fn check_darksoft(zip: &Path, files: &[Choice]) -> Result<(), CopyError> {
    let mut named = files.iter().filter_map(|choice| match &choice.unpack {
        Unpack::UnlistedNamed(name) => Some(name),
        _ => None,
    });
    let Some(first) = named.next() else {
        return Ok(());
    };
    let held = files_in(&mut open_zip(zip)?)?;
    let is_held = |name: &String| index_named(&held, name).is_some();
    match is_held(first) || named.any(is_held) {
        true => Ok(()),
        false => Err(GameError::NotDarksoft.into()),
    }
}

/// Unzips the file named `name`, as the card compares names, in any folder of the zip at `zip`,
/// which RomM didn't list, to `to`, beside it. Returns its fingerprint; the zip's own CRC checks it.
fn unzip_named(zip: &Path, name: &str, to: &Path) -> Result<Fingerprint, CopyError> {
    let mut archive = open_zip(zip)?;
    let files = files_in(&mut archive)?;
    let index = index_named(&files, name).ok_or_else(|| GameError::NotInZip(name.into()))?;
    let mut file = archive
        .by_index(index)
        .map_err(|_| GameError::ZipUnreadable)?;
    unzip_to(&mut file, to)
}

/// Unzips the one file in the zip at `zip`, which RomM didn't list, with one of `extensions`, a
/// platform's, to `to`, beside it. Returns its extension as `extensions` spells it, and its
/// fingerprint; the zip's own CRC checks it. Of several, it's the one with fingerprint `own`, the
/// file the Pocket has for the game, so its save stays with the same game. Without that one, RomM's
/// `region_order` picks.
fn unzip_unlisted(
    zip: &Path,
    extensions: &[String],
    region_order: &[String],
    own: Option<&Fingerprint>,
    to: &Path,
) -> Result<(String, Fingerprint), CopyError> {
    let mut archive = open_zip(zip)?;
    let mut candidates = Vec::new();
    for (index, name) in files_in(&mut archive)? {
        if let Some(extension) = choose::accepted_extension(extensions, choose::base_name(&name)) {
            candidates.push((index, name, extension.to_string()));
        }
    }
    let chosen = match candidates.len() {
        0 => return Err(GameError::NoFileInZip(extensions.to_vec()).into()),
        1 => 0,
        _ => {
            let kept = own.and_then(|own| {
                candidates
                    .iter()
                    .position(|(index, ..)| is_file(&mut archive, *index, own))
            });
            let names = candidates
                .iter()
                .map(|(_, name, _)| choose::base_name(name));
            match kept.or_else(|| choose::by_region(names, region_order)) {
                Some(chosen) => chosen,
                None => {
                    let names = candidates.into_iter().map(|(_, name, _)| name);
                    return Err(GameError::SeveralInZip(names.collect()).into());
                }
            }
        }
    };
    let (index, _, extension) = candidates.swap_remove(chosen);
    let mut file = archive
        .by_index(index)
        .map_err(|_| GameError::ZipUnreadable)?;
    let unzipped = unzip_to(&mut file, to)?;
    Ok((extension, unzipped))
}

/// Whether the file at `index` in `archive` has `fingerprint`. It's read only when it has its size.
/// One that can't be read hasn't.
fn is_file(
    archive: &mut ZipArchive<BufReader<File>>,
    index: usize,
    fingerprint: &Fingerprint,
) -> bool {
    archive.by_index(index).is_ok_and(|file| {
        file.size() == fingerprint.size
            && hash::md5_of(file).is_ok_and(|md5| same_md5(&md5, &fingerprint.md5))
    })
}

/// Unzips `file`, from a zip, to `to`, `UNZIP_SIZE` at a time, and returns its fingerprint. The zip
/// reader checks the file's CRC as it reads it.
fn unzip_to(file: &mut impl Read, to: &Path) -> Result<Fingerprint, CopyError> {
    let mut unzipped = BufWriter::new(File::create(to).map_err(not_staged)?);
    let mut fingerprinter = Fingerprinter::default();
    let mut buffer = vec![0; UNZIP_SIZE];
    loop {
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Err(GameError::ZipUnreadable.into()),
        };
        let bytes = &buffer[..read];
        unzipped.write_all(bytes).map_err(not_staged)?;
        fingerprinter.add(bytes);
    }
    unzipped.flush().map_err(not_staged)?;
    Ok(fingerprinter.finish())
}

/// A zip holding each of `files`, a name and its contents, for tests.
#[cfg(test)]
pub fn test_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    for (name, contents) in files {
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(*name, options).unwrap();
        zip.write_all(contents).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card;
    use crate::choose::{Unpack, test_choice};
    use crate::hash::md5;
    use crate::pocket_sync::FakePocketSync;
    use crate::romm::{base_url, test_sign_in};
    use std::fs;
    use tempfile::TempDir;

    const GAME: &[u8] = b"a Game Boy game";
    const TETRIS: &str =
        "https://romm.example.com/api/roms/12/content/Tetris%20(World).gb?file_ids=31";
    const ZIPPED: &str =
        "https://romm.example.com/api/roms/12/content/Tetris%20(World).zip?file_ids=31";
    const PATH: &str = "Assets/gb/common/Tetris (World).gb";

    fn tetris() -> Game {
        Game {
            id: 12,
            name: Some("Tetris".into()),
            system: "gb".into(),
            is_physical: false,
            missing_from_fs: false,
            platform_id: None,
            platform_fs_slug: None,
            fs_name: None,
            has_multiple_files: false,
            files: vec![],
        }
    }

    /// Tetris chosen as RomM's plain `.gb` file, with `md5`.
    fn plain(md5: Option<String>) -> Choice {
        test_choice("Tetris (World).gb", GAME.len() as u64, md5)
    }

    /// A zip holding `GAME` as `roms/Tetris (World).gb`.
    fn zip_of_game() -> Vec<u8> {
        zip_of(&["roms/Tetris (World).gb"])
    }

    /// A zip holding `GAME` under each of `names`.
    fn zip_of(names: &[&str]) -> Vec<u8> {
        let files: Vec<_> = names.iter().map(|name| (*name, GAME)).collect();
        test_zip(&files)
    }

    /// Tetris chosen as a zip RomM didn't list, for a platform taking `extensions`.
    fn unlisted(zip: &[u8], extensions: &[&str]) -> Choice {
        let mut choice = test_choice("Tetris (World).zip", zip.len() as u64, None);
        let stem = "Assets/gb/common/Tetris (World)";
        choice.path = format!("{stem}.{}", extensions[0]);
        choice.unpack = Unpack::UnlistedByExtension {
            extensions: extensions
                .iter()
                .map(|extension| extension.to_string())
                .collect(),
            stem: stem.into(),
            region_order: vec!["us".into(), "eu".into()],
        };
        choice
    }

    /// Tetris chosen as the `.gb` file inside `zip`, listed as `member`.
    fn zipped(zip: &[u8], member: ArchiveMember) -> Choice {
        // RomM's hash for a zip is over its files, so it never matches the zip itself.
        let mut choice = test_choice("Tetris (World).zip", zip.len() as u64, Some(md5(GAME)));
        choice.path = PATH.into();
        choice.unpack = Unpack::Listed(member);
        choice
    }

    fn member(size: u64, md5_hash: Option<String>) -> ArchiveMember {
        ArchiveMember {
            name: "roms/Tetris (World).gb".into(),
            size,
            md5_hash,
        }
    }

    /// What a test copies with: RomM at `romm.example.com`, the card at its root, and `host/tmp/`
    /// in a folder of its own.
    struct Copying {
        base: BaseUrl,
        sign_in: SignIn,
        staging: Staging,
        card: Card,
        host: TempDir,
    }

    impl Copying {
        fn onto(root: &TempDir) -> Self {
            let host = tempfile::tempdir().unwrap();
            Copying {
                base: base_url("https://romm.example.com").unwrap(),
                sign_in: test_sign_in("rmm_secret"),
                staging: Staging::new(host.path().join("tmp")),
                card: Card::new(root.path()),
                host,
            }
        }

        fn copier(&self) -> Copier<'_> {
            Copier {
                base: &self.base,
                sign_in: &self.sign_in,
                staging: &self.staging,
                card: &self.card,
                progress: &progress,
            }
        }

        /// What's left in `host/tmp/`.
        fn staged(&self) -> Vec<String> {
            let Ok(entries) = fs::read_dir(self.host.path().join("tmp")) else {
                return Vec::new();
            };
            let names = entries.map(|entry| entry.unwrap().file_name());
            names.map(|name| name.to_string_lossy().into()).collect()
        }
    }

    /// The log line saying how much of a file is downloaded, as the tests' copier makes it.
    fn progress(done: u64, size: u64) -> String {
        format!("{done} of {size}")
    }

    /// Copies Tetris, chosen as `choice`, onto the card at `root`, with RomM answering `url` with
    /// `status` and `body`.
    fn copy_onto(
        root: &TempDir,
        choice: &Choice,
        url: &str,
        status: u16,
        body: &[u8],
    ) -> Result<GameRecord, CopyError> {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", url, status, body);
        let copying = Copying::onto(root);
        let copied = copy_game(
            &mut pocket_sync,
            &copying.copier(),
            &tetris(),
            choice,
            None,
            &Destination {
                over: None,
                platform: "gb",
                added_at: "2026-12-05T09:30:15Z",
            },
        );
        assert_eq!(copying.staged(), Vec::<String>::new(), "{copied:?}");
        copied
    }

    /// Copies Tetris, chosen as `choice`, onto a new card, with RomM sending `body` as the piece
    /// asked for from `url`.
    fn copy(choice: &Choice, url: &str, body: &[u8]) -> (Result<GameRecord, CopyError>, TempDir) {
        let root = card::test_card();
        let copied = copy_onto(&root, choice, url, 206, body);
        (copied, root)
    }

    fn game_on_card(root: &TempDir) -> Option<Vec<u8>> {
        fs::read(root.path().join(PATH)).ok()
    }

    #[test]
    fn a_checked_game_is_written_to_the_card_and_recorded() {
        let (copied, root) = copy(&plain(Some(md5(GAME).to_uppercase())), TETRIS, GAME);
        assert_eq!(game_on_card(&root), Some(GAME.to_vec()));
        let record = FileRecord {
            path: PATH.into(),
            size: GAME.len() as u64,
            md5: md5(GAME),
            romm_file_id: 31,
            romm_file_name: "Tetris (World).gb".into(),
            romm_file_size: GAME.len() as u64,
            romm_file_md5: Some(md5(GAME).to_uppercase()),
            source: Source::File,
        };
        let expected = GameRecord::new(
            "Tetris".into(),
            "gb".into(),
            vec![record],
            "2026-12-05T09:30:15Z".into(),
        );
        assert_eq!(copied, Ok(expected));
    }

    #[test]
    fn a_game_without_a_hash_is_checked_by_size() {
        let (copied, root) = copy(&plain(None), TETRIS, GAME);
        assert!(copied.is_ok());
        assert!(game_on_card(&root).is_some());
    }

    #[test]
    fn a_download_that_doesnt_match_romm_isnt_written() {
        let (copied, root) = copy(&plain(Some(md5(b"another game"))), TETRIS, GAME);
        assert_eq!(copied, Err(GameError::WrongHash.into()));
        assert_eq!(game_on_card(&root), None);
        let (copied, root) = copy(&plain(None), TETRIS, b"a cut-off game");
        let wrong_size = GameError::WrongSize {
            expected: GAME.len() as u64,
            got: 14,
        };
        assert_eq!(copied, Err(wrong_size.into()));
        assert_eq!(game_on_card(&root), None);
    }

    #[test]
    fn a_game_in_a_zip_is_unzipped_and_checked() {
        let zip = zip_of_game();
        let choice = zipped(&zip, member(GAME.len() as u64, Some(md5(GAME))));
        let (copied, root) = copy(&choice, ZIPPED, &zip);
        assert_eq!(game_on_card(&root), Some(GAME.to_vec()));
        let record = &copied.unwrap().files[0];
        assert_eq!(
            (record.size, record.source),
            (GAME.len() as u64, Source::ZipMember)
        );
        assert_eq!(record.romm_file_name, "Tetris (World).zip");
    }

    #[test]
    fn a_file_from_a_zip_that_doesnt_match_romms_listing_isnt_written() {
        let zip = zip_of_game();
        for listed in [
            member(GAME.len() as u64, Some(md5(b"another game"))),
            member(1, None),
        ] {
            let (copied, root) = copy(&zipped(&zip, listed), ZIPPED, &zip);
            assert_eq!(
                copied,
                Err(GameError::WrongMember("roms/Tetris (World).gb".into()).into())
            );
            assert_eq!(game_on_card(&root), None);
        }
        let mut missing = member(GAME.len() as u64, None);
        missing.name = "Tetris (World).gb".into();
        let (copied, _) = copy(&zipped(&zip, missing), ZIPPED, &zip);
        assert_eq!(
            copied,
            Err(GameError::NotInZip("Tetris (World).gb".into()).into())
        );
        let not_a_zip = b"not a zip at all";
        let choice = zipped(not_a_zip, member(GAME.len() as u64, None));
        let (copied, _) = copy(&choice, ZIPPED, not_a_zip);
        assert_eq!(copied, Err(GameError::ZipUnreadable.into()));
    }

    #[test]
    fn the_file_in_a_zip_romm_didnt_list_is_named_after_the_zip() {
        let zip = test_zip(&[("roms/tetris.gb", GAME), ("readme.txt", b"read me")]);
        let (copied, root) = copy(&unlisted(&zip, &["gb"]), ZIPPED, &zip);
        assert_eq!(game_on_card(&root), Some(GAME.to_vec()));
        let record = &copied.unwrap().files[0];
        assert_eq!(
            (record.path.as_str(), record.source),
            (PATH, Source::ZipMember)
        );
    }

    #[test]
    fn folders_and_the_copies_a_mac_adds_arent_files_in_an_unlisted_zip() {
        let zip = test_zip(&[
            ("roms/", b""),
            ("roms/tetris.gb", GAME),
            ("__MACOSX/roms/._tetris.gb", b"Mac metadata"),
            ("roms/._tetris.gb", b"Mac metadata"),
        ]);
        let (copied, root) = copy(&unlisted(&zip, &["gb"]), ZIPPED, &zip);
        assert!(copied.is_ok(), "{copied:?}");
        assert_eq!(game_on_card(&root), Some(GAME.to_vec()));
    }

    #[test]
    fn romms_region_order_picks_between_files_in_a_zip_it_didnt_list() {
        let zip = test_zip(&[
            ("Tetris (Japan).gb", b"the Japanese game"),
            ("Tetris (USA).gb", GAME),
        ]);
        let (copied, root) = copy(&unlisted(&zip, &["gb"]), ZIPPED, &zip);
        assert!(copied.is_ok(), "{copied:?}");
        assert_eq!(game_on_card(&root), Some(GAME.to_vec()));
    }

    #[test]
    fn files_in_an_unlisted_zip_the_region_order_cant_tell_apart_are_skipped() {
        let zip = zip_of(&["Tetris.gb", "Tetris DX.gb"]);
        let (copied, root) = copy(&unlisted(&zip, &["gb"]), ZIPPED, &zip);
        let several = GameError::SeveralInZip(vec!["Tetris.gb".into(), "Tetris DX.gb".into()]);
        assert_eq!(copied, Err(several.into()));
        assert_eq!(game_on_card(&root), None);
    }

    #[test]
    fn a_game_copied_again_from_an_unlisted_zip_stays_the_file_the_pocket_has() {
        let (copied, _) = copy(&plain(None), TETRIS, GAME);
        let recorded = copied.unwrap();
        let copy_again = |files: &[(&str, &[u8])]| {
            let zip = test_zip(files);
            let root = card::test_card();
            let copying = Copying::onto(&root);
            let mut pocket_sync = FakePocketSync::default();
            pocket_sync.respond("GET", ZIPPED, 206, &zip);
            let destination = Destination {
                over: None,
                platform: "gb",
                added_at: &recorded.added_at,
            };
            copy_game(
                &mut pocket_sync,
                &copying.copier(),
                &tetris(),
                &unlisted(&zip, &["gb"]),
                Some(&recorded),
                &destination,
            )
            .map(|_| String::from_utf8(game_on_card(&root).unwrap()).unwrap())
        };
        let kept = Ok("a Game Boy game".to_string());
        // Whatever RomM's region order wants more, or can't tell apart, at the same size too.
        let europe = ("Tetris (Europe).gb", GAME);
        assert_eq!(
            copy_again(&[("Tetris (USA).gb", b"the USA's game!"), europe]),
            kept
        );
        assert_eq!(
            copy_again(&[("Tetris hack.gb", b"a hack"), ("Tetris.gb", GAME)]),
            kept
        );
        // Once it's gone from the zip, the region order picks again.
        let fixed = [
            ("Tetris (Europe).gb", &b"fixed"[..]),
            ("Tetris (Japan).gb", b"Japan's"),
        ];
        assert_eq!(copy_again(&fixed), Ok("fixed".into()));
    }

    #[test]
    fn an_unlisted_zip_without_a_file_the_platform_takes_is_skipped() {
        let zip = zip_of(&["readme.txt"]);
        let (copied, _) = copy(&unlisted(&zip, &["gb"]), ZIPPED, &zip);
        let no_file = GameError::NoFileInZip(vec!["gb".into()]);
        assert_eq!(copied, Err(no_file.into()));
    }

    #[test]
    fn a_file_from_an_unlisted_zip_keeps_its_own_extension_and_never_replaces_anything() {
        let zip = zip_of(&["Tetris (World).gb"]);
        let choice = unlisted(&zip, &["gbc", "gb"]);
        assert_eq!(choice.path, "Assets/gb/common/Tetris (World).gbc");
        let (copied, root) = copy(&choice, ZIPPED, &zip);
        assert_eq!(copied.unwrap().files[0].path, PATH);
        assert_eq!(game_on_card(&root), Some(GAME.to_vec()));

        let root = card::test_card();
        fs::create_dir_all(root.path().join("Assets/gb/common")).unwrap();
        fs::write(root.path().join(PATH), "the user's own").unwrap();
        let copied = copy_onto(&root, &choice, ZIPPED, 206, &zip);
        assert_eq!(copied, Err(GameError::InTheWay(PATH.into()).into()));
        assert_eq!(
            fs::read_to_string(root.path().join(PATH)).unwrap(),
            "the user's own"
        );
    }

    #[test]
    fn an_update_is_written_over_the_managed_file_keeping_its_path_and_platform() {
        let root = card::test_card();
        let copying = Copying::onto(&root);
        let card = &copying.card;
        card.write_game(PATH, &b"the old game"[..], 12).unwrap();
        let over = AssetPath::new(PATH).unwrap();
        // Unzipped from a zip RomM didn't list, its file inside has another extension now.
        let zip = zip_of(&["Tetris (World).gbc"]);
        let choice = unlisted(&zip, &["gb", "gbc"]);
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", ZIPPED, 206, &zip);
        let destination = Destination {
            over: Some(&over),
            platform: "gbc",
            added_at: "2026-11-18T09:05:00Z",
        };
        let copied = copy_game(
            &mut pocket_sync,
            &copying.copier(),
            &tetris(),
            &choice,
            None,
            &destination,
        )
        .unwrap();
        assert_eq!(copied.files[0].path, PATH);
        assert_eq!(
            (copied.platform.as_str(), copied.added_at.as_str()),
            ("gbc", "2026-11-18T09:05:00Z")
        );
        assert_eq!(game_on_card(&root), Some(GAME.to_vec()));
        assert!(!card.has("Assets/gb/common/Tetris (World).gbc"));
    }

    #[test]
    fn a_file_romm_no_longer_has_fails_only_that_game() {
        let root = card::test_card();
        let copied = copy_onto(&root, &plain(None), TETRIS, 404, b"{}");
        assert_eq!(copied, Err(GameError::FileGone.into()));
    }

    #[test]
    fn a_refused_sign_in_stops_copying() {
        let root = card::test_card();
        let copied = copy_onto(&root, &plain(None), TETRIS, 401, b"{}");
        assert_eq!(
            copied,
            Err(CopyError::Stop(Stop::Refused(ListError::Rejected)))
        );
    }

    #[test]
    fn a_card_that_cant_take_one_game_fails_only_that_game() {
        let root = card::test_card();
        // A file where the game's folder should be.
        fs::create_dir_all(root.path().join("Assets/gb")).unwrap();
        fs::write(root.path().join("Assets/gb/common"), "").unwrap();
        let copied = copy_onto(&root, &plain(None), TETRIS, 206, GAME);
        assert!(
            matches!(copied, Err(CopyError::Game(GameError::NotWritten(_)))),
            "{copied:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_card_that_cant_be_written_stops_copying() {
        use std::os::unix::fs::PermissionsExt;
        let root = card::test_card();
        let folder = root.path().join("Assets/gb/common");
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let copied = copy_onto(&root, &plain(None), TETRIS, 206, GAME);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        let not_allowed = FileError::Io(IoProblem::NotAllowed);
        assert_eq!(copied, Err(CopyError::Stop(Stop::Card(not_allowed))));
    }

    const BIOS: &[u8] = b"a Neo Geo Pocket BIOS";
    const BIOS_PATH: &str = "Assets/jtngp/common/ngp.rom";
    const BIOS_URL: &str = "https://romm.example.com/api/firmware/9/content/ngp_bios.ngp";

    /// RomM's copy of the Neo Geo Pocket BIOS, `BIOS`, with MD5 `md5`.
    fn ngp_bios(md5: Option<String>) -> Firmware {
        Firmware {
            id: 9,
            platform_id: 5,
            file_name: "ngp_bios.ngp".into(),
            file_size_bytes: BIOS.len() as u64,
            md5_hash: md5,
            sha1_hash: None,
            missing_from_fs: false,
        }
    }

    /// Copies `firmware` as jotego's `ngp.rom` onto a new card, with RomM answering its download
    /// with `status` and `body`.
    fn copy_bios(
        firmware: &Firmware,
        status: u16,
        body: &[u8],
    ) -> (Result<BiosRecord, CopyError>, TempDir) {
        let root = card::test_card();
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", BIOS_URL, status, body);
        let bios = BiosFile {
            platform: "jtngp".into(),
            name: "ngp.rom".into(),
            path: BIOS_PATH.into(),
        };
        let copying = Copying::onto(&root);
        let copied = copy_bios_file(&mut pocket_sync, &copying.copier(), &bios, firmware, None);
        assert_eq!(copying.staged(), Vec::<String>::new());
        (copied, root)
    }

    #[test]
    fn a_checked_bios_file_is_written_under_the_cores_name_and_recorded() {
        let (copied, root) = copy_bios(&ngp_bios(Some(md5(BIOS))), 206, BIOS);
        assert_eq!(fs::read(root.path().join(BIOS_PATH)).unwrap(), BIOS);
        let record = BiosRecord {
            size: BIOS.len() as u64,
            md5: md5(BIOS),
            romm_firmware_id: 9,
            romm_file_name: "ngp_bios.ngp".into(),
            romm_file_md5: Some(md5(BIOS)),
        };
        assert_eq!(copied, Ok(record));
    }

    /// The Neo Geo BIOS file `name`.
    fn neo_geo_bios(name: &str) -> BiosFile {
        BiosFile {
            platform: "ng".into(),
            name: name.into(),
            path: format!("Assets/ng/common/{name}"),
        }
    }

    #[test]
    fn bios_files_come_out_of_one_downloaded_zip_and_only_as_the_dump_asked_for() {
        let root = card::test_card();
        let zip = test_zip(&[
            ("__MACOSX/sfix.sfix", b"a Mac's copy"),
            ("sfix.sfix", b"the letters"),
            ("neogeo/000-LO.lo", b"the zooming"),
        ]);
        let firmware = Firmware {
            file_name: "neogeo.zip".into(),
            file_size_bytes: zip.len() as u64,
            ..ngp_bios(Some(md5(&zip)))
        };
        let url = "https://romm.example.com/api/firmware/9/content/neogeo.zip";
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", url, 206, zip);
        let copying = Copying::onto(&root);
        let copier = copying.copier();
        let zip = download_bios_zip(&mut pocket_sync, &copier, &firmware).unwrap();
        let copy = |name: &str, bytes: &[u8]| {
            let dump = Fingerprint {
                size: bytes.len() as u64,
                md5: md5(bytes),
            };
            copy_zipped_bios_file(&copier, &zip, &neo_geo_bios(name), &dump, None)
        };
        let record = copy("sfix.sfix", b"the letters").unwrap();
        assert_eq!(record.md5, md5(b"the letters"));
        assert_eq!(record.romm_file_name, "neogeo.zip");
        assert_eq!(record.romm_file_md5, firmware.md5_hash);
        copy("000-lo.lo", b"the zooming").unwrap();
        let on_card = |name: &str| fs::read(root.path().join("Assets/ng/common").join(name));
        assert_eq!(on_card("sfix.sfix").unwrap(), b"the letters");
        assert_eq!(on_card("000-lo.lo").unwrap(), b"the zooming");
        fs::remove_file(root.path().join("Assets/ng/common/sfix.sfix")).unwrap();
        let wrong = copy("sfix.sfix", b"THE LETTERS");
        assert!(matches!(
            wrong,
            Err(CopyError::Game(GameError::WrongMember(_)))
        ));
        assert!(on_card("sfix.sfix").is_err());
        let missing = copy("uni-bios_4_0.rom", b"the BIOS");
        assert_eq!(
            missing,
            Err(GameError::NotInZip("uni-bios_4_0.rom".into()).into())
        );
        drop(zip);
        assert_eq!(copying.staged(), Vec::<String>::new());
    }

    #[test]
    fn a_damaged_bios_file_is_copied_over_and_a_file_identical_to_romms_recorded_as_it_is() {
        let root = card::test_card();
        let copying = Copying::onto(&root);
        copying
            .card
            .write_game(BIOS_PATH, &b"a damaged BIOS"[..], 14)
            .unwrap();
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", BIOS_URL, 206, BIOS);
        let bios = BiosFile {
            platform: "jtngp".into(),
            name: "ngp.rom".into(),
            path: BIOS_PATH.into(),
        };
        let firmware = ngp_bios(Some(md5(BIOS).to_uppercase()));
        let copied = copy_bios_file(
            &mut pocket_sync,
            &copying.copier(),
            &bios,
            &firmware,
            Some(&AssetPath::new(BIOS_PATH).unwrap()),
        );
        assert_eq!(fs::read(root.path().join(BIOS_PATH)).unwrap(), BIOS);
        let adopted = bios_record(&firmware, firmware.fingerprint().unwrap());
        assert_eq!(adopted.md5, md5(BIOS));
        assert_eq!(copied.unwrap().md5, adopted.md5);
    }

    #[test]
    fn a_game_file_identical_to_romms_is_recorded_as_a_copy_would_be() {
        let destination = Destination {
            over: None,
            platform: "gb",
            added_at: "2026-12-12T09:00:00Z",
        };
        let choice = plain(Some(md5(GAME).to_uppercase()));
        let record = adopted(&tetris(), &choice, PATH, &destination).unwrap();
        let file = record.file().unwrap();
        assert_eq!((file.path.as_str(), file.size), (PATH, GAME.len() as u64));
        assert_eq!(file.md5, md5(GAME));
        assert_eq!(file.source, Source::File);
        let zip = zip_of_game();
        let zipped = zipped(&zip, member(GAME.len() as u64, Some(md5(GAME))));
        let record = adopted(&tetris(), &zipped, PATH, &destination).unwrap();
        assert_eq!(record.file().unwrap().source, Source::ZipMember);
        assert_eq!(record.file().unwrap().romm_file_size, zip.len() as u64);
        // Without RomM's MD5 there's nothing to show it's the same file.
        assert_eq!(adopted(&tetris(), &plain(None), PATH, &destination), None);
    }

    #[test]
    fn a_bios_file_that_doesnt_match_romm_isnt_written() {
        let (copied, root) = copy_bios(&ngp_bios(Some(md5(b"another BIOS"))), 206, BIOS);
        assert_eq!(copied, Err(GameError::WrongHash.into()));
        assert!(!root.path().join(BIOS_PATH).exists());
        let (copied, _) = copy_bios(&ngp_bios(None), 206, b"a cut-off BIOS");
        let wrong_size = GameError::WrongSize {
            expected: BIOS.len() as u64,
            got: 14,
        };
        assert_eq!(copied, Err(wrong_size.into()));
    }

    #[test]
    fn a_bios_file_romm_no_longer_has_fails_and_a_refused_sign_in_stops_copying() {
        let (copied, _) = copy_bios(&ngp_bios(None), 404, b"{}");
        assert_eq!(copied, Err(GameError::FileGone.into()));
        let (copied, _) = copy_bios(&ngp_bios(None), 401, b"{}");
        assert_eq!(
            copied,
            Err(CopyError::Stop(Stop::Refused(ListError::Rejected)))
        );
    }

    /// Downloads Tetris's file, `size` bytes as RomM gives it, 4 bytes at a time, with RomM
    /// answering each request with the next of `answers`, a status and a body, the last repeating.
    /// Returns what it gave, the file downloaded, and Pocket Sync as the download left it.
    fn download_by_fours(
        size: u64,
        answers: &[(u16, &[u8])],
    ) -> (Result<Fingerprint, CopyError>, Vec<u8>, FakePocketSync) {
        let mut pocket_sync = FakePocketSync::default();
        for (status, body) in answers {
            pocket_sync.respond("GET", TETRIS, *status, body);
        }
        // The copy's line, which a download's progress goes under (Architecture §12).
        pocket_sync.write("Copying Tetris…");
        let root = card::test_card();
        let copying = Copying::onto(&root);
        let copier = copying.copier();
        let staged = copying.staging.folder("12").unwrap();
        let to = staged.path(DOWNLOADED);
        let download = romm::game_file(copier.base, copier.sign_in, 12, 31, "Tetris (World).gb");
        let downloaded = download_in_pieces(&mut pocket_sync, &copier, &download, size, &to, 4);
        let file = fs::read(&to).unwrap_or_default();
        (downloaded, file, pocket_sync)
    }

    /// The `Range` each request asked for, in turn.
    fn ranges(pocket_sync: &FakePocketSync) -> Vec<&str> {
        pocket_sync
            .sent
            .iter()
            .map(|request| {
                let (_, range) = (request.headers.iter())
                    .find(|(name, _)| *name == "Range")
                    .expect("a piece is asked for with Range");
                range.as_str()
            })
            .collect()
    }

    #[test]
    fn a_file_is_downloaded_a_piece_at_a_time_logging_how_much_is_downloaded() {
        let pieces: [(u16, &[u8]); 4] = [
            (206, b"a Ga"),
            (206, b"me B"),
            (206, b"oy g"),
            (206, b"ame"),
        ];
        let (downloaded, file, pocket_sync) = download_by_fours(15, &pieces);
        let fingerprint = Fingerprint {
            size: 15,
            md5: md5(GAME),
        };
        assert_eq!(downloaded, Ok(fingerprint));
        assert_eq!(file, GAME);
        assert_eq!(
            ranges(&pocket_sync),
            ["bytes=0-3", "bytes=4-7", "bytes=8-11", "bytes=12-15"]
        );
        assert_eq!(
            pocket_sync.lines,
            [
                "Copying Tetris…",
                "4 of 15",
                "8 of 15",
                "12 of 15",
                "15 of 15"
            ]
        );
    }

    #[test]
    fn a_file_filling_its_last_piece_ends_without_asking_again() {
        let pieces: [(u16, &[u8]); 2] = [(206, b"the "), (206, b"game")];
        let (downloaded, file, pocket_sync) = download_by_fours(8, &pieces);
        assert_eq!(downloaded.unwrap().size, 8);
        assert_eq!(file, b"the game");
        // The last piece asks for a byte past RomM's size.
        assert_eq!(ranges(&pocket_sync), ["bytes=0-3", "bytes=4-8"]);
    }

    #[test]
    fn a_file_shorter_than_romm_says_ends_where_romm_says_nothing_is_left() {
        let pieces: [(u16, &[u8]); 3] = [(206, b"the "), (206, b"game"), (416, b"")];
        let (downloaded, _, pocket_sync) = download_by_fours(12, &pieces);
        assert_eq!(downloaded.unwrap().size, 8);
        assert_eq!(
            ranges(&pocket_sync),
            ["bytes=0-3", "bytes=4-7", "bytes=8-12"]
        );
    }

    #[test]
    fn a_server_that_doesnt_serve_pieces_sends_the_whole_file_at_once() {
        let (downloaded, file, pocket_sync) = download_by_fours(15, &[(200, GAME)]);
        assert_eq!(downloaded.unwrap().md5, md5(GAME));
        assert_eq!(file, GAME);
        assert_eq!(pocket_sync.sent.len(), 1);
        // A whole file after the first piece isn't the rest of it.
        let pieces: [(u16, &[u8]); 2] = [(206, b"a Ga"), (200, GAME)];
        let (downloaded, _, _) = download_by_fours(15, &pieces);
        let unexpected = GameError::Download(RequestError::Unexpected(200));
        assert_eq!(downloaded, Err(unexpected.into()));
    }

    #[test]
    fn a_piece_is_asked_for_again_when_romm_has_a_problem_that_may_pass() {
        let pieces: [(u16, &[u8]); 6] = [
            (206, b"a Ga"),
            (503, b""),
            (429, b""),
            (206, b"me B"),
            (206, b"oy g"),
            (206, b"ame"),
        ];
        let (downloaded, file, pocket_sync) = download_by_fours(15, &pieces);
        assert_eq!(downloaded.unwrap().md5, md5(GAME));
        assert_eq!(file, GAME);
        assert_eq!(&ranges(&pocket_sync)[1..4], ["bytes=4-7"; 3]);
        assert_eq!(pocket_sync.waited, RETRY_AFTER * 2);
    }

    #[test]
    fn a_piece_still_failing_after_three_tries_fails_its_file() {
        let pieces: [(u16, &[u8]); 2] = [(206, b"a Ga"), (500, b"")];
        let (downloaded, _, pocket_sync) = download_by_fours(15, &pieces);
        let unexpected = GameError::Download(RequestError::Unexpected(500));
        assert_eq!(downloaded, Err(unexpected.into()));
        assert_eq!(pocket_sync.sent.len(), 1 + 3);
        // A problem that won't pass isn't asked about again.
        let (downloaded, _, pocket_sync) = download_by_fours(15, &[(400, b"")]);
        let unexpected = GameError::Download(RequestError::Unexpected(400));
        assert_eq!(downloaded, Err(unexpected.into()));
        assert_eq!(pocket_sync.sent.len(), 1);
        assert_eq!(pocket_sync.waited, Duration::ZERO);
    }

    #[test]
    fn a_file_longer_than_romm_says_stops_downloading_once_it_is() {
        let pieces: [(u16, &[u8]); 2] = [(206, b"a Ga"), (206, b"me ")];
        let (downloaded, _, pocket_sync) = download_by_fours(6, &pieces);
        assert_eq!(downloaded.unwrap().size, 7);
        assert_eq!(ranges(&pocket_sync), ["bytes=0-3", "bytes=4-6"]);
    }

    #[test]
    fn a_download_is_deleted_from_the_computer_whether_its_copied_or_not() {
        // `copy_onto` checks `host/tmp/` is empty after every copy.
        let (copied, _) = copy(&plain(Some(md5(GAME))), TETRIS, GAME);
        assert!(copied.is_ok());
        let (copied, _) = copy(&plain(Some(md5(b"another game"))), TETRIS, GAME);
        assert_eq!(copied, Err(GameError::WrongHash.into()));
        let root = card::test_card();
        let zip = zip_of_game();
        let choice = zipped(&zip, member(GAME.len() as u64, Some(md5(GAME))));
        assert!(copy_onto(&root, &choice, ZIPPED, 206, &zip).is_ok());
    }

    #[test]
    fn a_download_that_cant_be_kept_on_the_computer_stops_copying() {
        let root = card::test_card();
        let copying = Copying::onto(&root);
        // A file where `host/tmp/` should be.
        fs::write(copying.host.path().join("tmp"), "").unwrap();
        let mut pocket_sync = FakePocketSync::default();
        let destination = Destination {
            over: None,
            platform: "gb",
            added_at: "2026-12-05T09:30:15Z",
        };
        let choice = plain(None);
        let copier = copying.copier();
        let copied = copy_game(
            &mut pocket_sync,
            &copier,
            &tetris(),
            &choice,
            None,
            &destination,
        );
        assert!(
            matches!(copied, Err(CopyError::Stop(Stop::Staging(_)))),
            "{copied:?}"
        );
        // RomM wasn't asked for anything.
        assert!(pocket_sync.sent.is_empty());
    }
}
