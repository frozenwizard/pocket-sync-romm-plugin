//! Copying a chosen game or a BIOS file onto the Pocket: download, check, unzip, write to the card,
//! and the record for the manifest. See Architecture.md, sections 9.4 and 9.5. Until downloads
//! come in pieces, a file is held and checked in memory, then written to the card in one go.

use std::io::{Cursor, Read};

use zip::ZipArchive;
use zip::result::ZipError;

use crate::card::{AssetPath, BiosFile, Card, FileError, IoProblem};
use crate::choose::{self, Choice, Unpack};
use crate::hash::{md5, same_md5};
use crate::manifest::{BiosRecord, FileRecord, GameRecord, Source};
use crate::plan::MAX_DOWNLOAD;
use crate::pocket_sync::PocketSync;
use crate::romm::{self, ArchiveMember, BaseUrl, Firmware, Game, ListError, RequestError, SignIn};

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
}

/// Why one game wasn't copied. A BIOS file fails only as a download, or when it can't be written.
#[derive(Debug, PartialEq)]
pub enum GameError {
    /// The download got no answer RomM Sync can use.
    Download(RequestError),
    /// RomM no longer has the file, as when it changed after the game list was read.
    FileGone,
    /// The download's size isn't the size RomM gave for the file.
    WrongSize { expected: u64, got: u64 },
    /// The download's MD5 isn't RomM's.
    WrongHash,
    /// Its zip can't be read.
    ZipUnreadable,
    /// The file to take from its zip isn't in it.
    NotInZip,
    /// The file from its zip isn't the one RomM listed: its size or MD5 differs.
    WrongMember,
    /// Its zip, which RomM didn't list, holds no file with one of these extensions, the platform's.
    NoFileInZip(Vec<String>),
    /// Its zip, which RomM didn't list, holds several files that could be the game, and RomM's
    /// region order doesn't pick one. Holds their names.
    SeveralInZip(Vec<String>),
    /// The file to take from its zip is this big, over 32 MiB.
    TooBigInZip(u64),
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
/// for the manifest. Nothing is written to the card until the file is checked.
pub fn copy_game(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    card: &Card,
    game: &Game,
    choice: &Choice,
    destination: &Destination,
) -> Result<GameRecord, CopyError> {
    let file = &choice.file;
    let download = romm::download_file(pocket_sync, base, sign_in, game.id, file.id, &file.name);
    // RomM's hash for a zip is over the files inside it, so a zip is checked by size only.
    let expected_md5 = file.md5.as_deref().filter(|_| !file.is_zip());
    let downloaded = check_download(download, file.size, expected_md5)?;
    let (bytes, source, path) = match &choice.unpack {
        Unpack::No => (downloaded, Source::File, choice.path.clone()),
        Unpack::Listed(member) => {
            let bytes = unzip(&downloaded, member)?;
            (bytes, Source::ZipMember, choice.path.clone())
        }
        Unpack::Unlisted {
            extensions,
            stem,
            region_order,
        } => {
            let (extension, bytes) = unzip_unlisted(&downloaded, extensions, region_order)?;
            // The plan checked the path only with the platform's first extension. Writing never
            // replaces what's at the one it holds.
            (bytes, Source::ZipMember, format!("{stem}.{extension}"))
        }
    };
    let path = match destination.over {
        Some(over) => {
            card.update_managed(over, &bytes)
                .map_err(|error| not_written(error, over.as_str()))?;
            over.as_str().to_string()
        }
        None => {
            write(card, &path, &bytes)?;
            path
        }
    };
    let record = FileRecord {
        path,
        size: bytes.len() as u64,
        md5: md5(&bytes),
        romm_file_id: file.id,
        romm_file_name: file.name.clone(),
        romm_file_size: file.size,
        romm_file_md5: file.md5.clone(),
        source,
    };
    Ok(GameRecord {
        name: game.log_name(),
        platform: destination.platform.into(),
        files: vec![record],
        added_at: destination.added_at.into(),
    })
}

/// Copies BIOS file `bios`, which is RomM's firmware file `firmware`, onto the Pocket as it is, and
/// returns its record for the manifest. It's written where nothing is, or over the plugin's own
/// damaged copy at `over`: Repair. Nothing is written to the card until the file is checked against
/// RomM's size and MD5.
pub fn copy_bios_file(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    card: &Card,
    bios: &BiosFile,
    firmware: &Firmware,
    over: Option<&AssetPath>,
) -> Result<BiosRecord, CopyError> {
    let download = romm::download_firmware(pocket_sync, base, sign_in, firmware);
    let expected_md5 = firmware.md5_hash.as_deref();
    let downloaded = check_download(download, firmware.file_size_bytes, expected_md5)?;
    match over {
        Some(over) => card
            .update_managed(over, &downloaded)
            .map_err(|error| not_written(error, over.as_str()))?,
        None => write(card, &bios.path, &downloaded)?,
    }
    Ok(BiosRecord {
        size: downloaded.len() as u64,
        md5: md5(&downloaded),
        romm_firmware_id: firmware.id,
        romm_file_name: firmware.file_name.clone(),
        romm_file_md5: firmware.md5_hash.clone(),
    })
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
    let file = &choice.file;
    let source = match choice.unpack {
        Unpack::No => Source::File,
        _ => Source::ZipMember,
    };
    let record = FileRecord {
        path: path.into(),
        size: romms.size,
        md5: romms.md5.to_ascii_lowercase(),
        romm_file_id: file.id,
        romm_file_name: file.name.clone(),
        romm_file_size: file.size,
        romm_file_md5: file.md5.clone(),
        source,
    };
    Some(GameRecord {
        name: game.log_name(),
        platform: destination.platform.into(),
        files: vec![record],
        added_at: destination.added_at.into(),
    })
}

/// The record of a BIOS file on the card already, identical to RomM's firmware file `firmware`:
/// Repair adopts it without copying it. `None` when RomM has no MD5 for it.
pub fn adopted_bios_file(firmware: &Firmware) -> Option<BiosRecord> {
    let romms = firmware.fingerprint()?;
    Some(BiosRecord {
        size: romms.size,
        md5: romms.md5.to_ascii_lowercase(),
        romm_firmware_id: firmware.id,
        romm_file_name: firmware.file_name.clone(),
        romm_file_md5: firmware.md5_hash.clone(),
    })
}

/// The file `download` got from RomM, once it's checked against the `size` RomM gave for it, and
/// against `expected_md5` when there's one to check. The error says why it can't be used, and stops
/// copying when RomM refused the sign-in.
fn check_download(
    download: Result<Option<Vec<u8>>, ListError>,
    size: u64,
    expected_md5: Option<&str>,
) -> Result<Vec<u8>, CopyError> {
    let downloaded = match download {
        Ok(Some(downloaded)) => downloaded,
        Ok(None) => return Err(GameError::FileGone.into()),
        Err(ListError::Request(error)) => return Err(GameError::Download(error).into()),
        Err(refused) => return Err(CopyError::Stop(Stop::Refused(refused))),
    };
    let got = downloaded.len() as u64;
    if got != size {
        return Err(GameError::WrongSize {
            expected: size,
            got,
        }
        .into());
    }
    if expected_md5.is_some_and(|expected| !same_md5(&md5(&downloaded), expected)) {
        return Err(GameError::WrongHash.into());
    }
    Ok(downloaded)
}

/// Writes `bytes` as the game or BIOS file at `path` on the card, which never replaces anything
/// already there. A full, read-only or forbidden card stops copying; any other problem may be this
/// file's alone.
fn write(card: &Card, path: &str, bytes: &[u8]) -> Result<(), CopyError> {
    card.write_game(path, bytes)
        .map_err(|error| not_written(error, path))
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

/// `member` of zip `zip`, checked against its size and MD5 in RomM's listing.
fn unzip(zip: &[u8], member: &ArchiveMember) -> Result<Vec<u8>, GameError> {
    let mut archive = ZipArchive::new(Cursor::new(zip)).map_err(|_| GameError::ZipUnreadable)?;
    let mut file = archive.by_name(&member.name).map_err(|error| match error {
        ZipError::FileNotFound => GameError::NotInZip,
        _ => GameError::ZipUnreadable,
    })?;
    // Checked before unpacking, so a member bigger than listed is never held in memory.
    if file.size() != member.size {
        return Err(GameError::WrongMember);
    }
    let bytes = read_whole(&mut file)?;
    let matches = member
        .md5_hash
        .as_deref()
        .is_none_or(|expected| same_md5(&md5(&bytes), expected));
    if !matches {
        return Err(GameError::WrongMember);
    }
    Ok(bytes)
}

/// The one file in zip `zip`, which RomM didn't list, with one of `extensions`, a platform's: its
/// extension as `extensions` spells it, and its contents, checked by the zip's own CRC. Of several,
/// RomM's `region_order` picks one. Folders, and the `__MACOSX` copies a Mac adds, aren't files.
fn unzip_unlisted(
    zip: &[u8],
    extensions: &[String],
    region_order: &[String],
) -> Result<(String, Vec<u8>), GameError> {
    let mut archive = ZipArchive::new(Cursor::new(zip)).map_err(|_| GameError::ZipUnreadable)?;
    let mut candidates = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|_| GameError::ZipUnreadable)?;
        let name = entry
            .name()
            .map_err(|_| GameError::ZipUnreadable)?
            .to_string();
        let base = choose::base_name(&name);
        if entry.is_dir() || name.starts_with("__MACOSX/") || base.starts_with("._") {
            continue;
        }
        if let Some(extension) = choose::accepted_extension(extensions, base) {
            candidates.push((index, name.clone(), extension.to_string()));
        }
    }
    let chosen = match candidates.len() {
        0 => return Err(GameError::NoFileInZip(extensions.to_vec())),
        1 => 0,
        _ => {
            let names = candidates
                .iter()
                .map(|(_, name, _)| choose::base_name(name));
            match choose::by_region(names, region_order) {
                Some(chosen) => chosen,
                None => {
                    let names = candidates.into_iter().map(|(_, name, _)| name);
                    return Err(GameError::SeveralInZip(names.collect()));
                }
            }
        }
    };
    let (index, _, extension) = candidates.swap_remove(chosen);
    let mut file = archive
        .by_index(index)
        .map_err(|_| GameError::ZipUnreadable)?;
    let bytes = read_whole(&mut file)?;
    Ok((extension, bytes))
}

/// All of `file`, from a zip, when it's 32 MiB or less: it's checked first, so a bigger one is
/// never held in memory. The zip reader checks the file's CRC as it reads it.
fn read_whole(file: &mut zip::read::ZipFile<'_, impl Read>) -> Result<Vec<u8>, GameError> {
    if file.size() > MAX_DOWNLOAD {
        return Err(GameError::TooBigInZip(file.size()));
    }
    let mut bytes = Vec::with_capacity(file.size() as usize);
    file.read_to_end(&mut bytes)
        .map_err(|_| GameError::ZipUnreadable)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card;
    use crate::choose::{Unpack, test_choice};
    use crate::pocket_sync::FakePocketSync;
    use crate::romm::{base_url, test_sign_in};
    use std::fs;
    use std::io::Write;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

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
        zip_with(&files)
    }

    /// A zip holding each of `files`, a name and its contents.
    fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// Tetris chosen as a zip RomM didn't list, for a platform taking `extensions`.
    fn unlisted(zip: &[u8], extensions: &[&str]) -> Choice {
        let mut choice = test_choice("Tetris (World).zip", zip.len() as u64, None);
        let stem = "Assets/gb/common/Tetris (World)";
        choice.path = format!("{stem}.{}", extensions[0]);
        choice.unpack = Unpack::Unlisted {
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

    /// Copies Tetris, chosen as `choice`, onto the card at `root`, with RomM answering `url` with
    /// `status` and `body`.
    fn copy_onto(
        root: &tempfile::TempDir,
        choice: &Choice,
        url: &str,
        status: u16,
        body: &[u8],
    ) -> Result<GameRecord, CopyError> {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", url, status, body);
        copy_game(
            &mut pocket_sync,
            &base_url("https://romm.example.com").unwrap(),
            &test_sign_in("rmm_secret"),
            &Card::new(root.path()),
            &tetris(),
            choice,
            &Destination {
                over: None,
                platform: "gb",
                added_at: "2026-12-05T09:30:15Z",
            },
        )
    }

    /// Copies Tetris, chosen as `choice`, onto a new card, with RomM answering `url` with `body`.
    fn copy(
        choice: &Choice,
        url: &str,
        body: &[u8],
    ) -> (Result<GameRecord, CopyError>, tempfile::TempDir) {
        let root = card::test_card();
        let copied = copy_onto(&root, choice, url, 200, body);
        (copied, root)
    }

    fn game_on_card(root: &tempfile::TempDir) -> Option<Vec<u8>> {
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
        let expected = GameRecord {
            name: "Tetris".into(),
            platform: "gb".into(),
            files: vec![record],
            added_at: "2026-12-05T09:30:15Z".into(),
        };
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
            assert_eq!(copied, Err(GameError::WrongMember.into()));
            assert_eq!(game_on_card(&root), None);
        }
        let mut missing = member(GAME.len() as u64, None);
        missing.name = "Tetris (World).gb".into();
        let (copied, _) = copy(&zipped(&zip, missing), ZIPPED, &zip);
        assert_eq!(copied, Err(GameError::NotInZip.into()));
        let not_a_zip = b"not a zip at all";
        let choice = zipped(not_a_zip, member(GAME.len() as u64, None));
        let (copied, _) = copy(&choice, ZIPPED, not_a_zip);
        assert_eq!(copied, Err(GameError::ZipUnreadable.into()));
    }

    #[test]
    fn the_file_in_a_zip_romm_didnt_list_is_named_after_the_zip() {
        let zip = zip_with(&[("roms/tetris.gb", GAME), ("readme.txt", b"read me")]);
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
        let zip = zip_with(&[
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
        let zip = zip_with(&[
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
    fn an_unlisted_zip_without_a_file_the_platform_takes_is_skipped() {
        let zip = zip_of(&["readme.txt"]);
        let (copied, _) = copy(&unlisted(&zip, &["gb"]), ZIPPED, &zip);
        let no_file = GameError::NoFileInZip(vec!["gb".into()]);
        assert_eq!(copied, Err(no_file.into()));
    }

    #[test]
    fn a_file_in_a_zip_over_32_mib_is_never_unzipped() {
        let big = vec![0; MAX_DOWNLOAD as usize + 1];
        let zip = zip_with(&[("Tetris (World).gb", &big)]);
        let (copied, root) = copy(&unlisted(&zip, &["gb"]), ZIPPED, &zip);
        assert_eq!(copied, Err(GameError::TooBigInZip(MAX_DOWNLOAD + 1).into()));
        assert_eq!(game_on_card(&root), None);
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
        let copied = copy_onto(&root, &choice, ZIPPED, 200, &zip);
        assert_eq!(copied, Err(GameError::InTheWay(PATH.into()).into()));
        assert_eq!(
            fs::read_to_string(root.path().join(PATH)).unwrap(),
            "the user's own"
        );
    }

    #[test]
    fn an_update_is_written_over_the_managed_file_keeping_its_path_and_platform() {
        let root = card::test_card();
        let card = Card::new(root.path());
        card.write_game(PATH, b"the old game").unwrap();
        let over = AssetPath::new(PATH).unwrap();
        // Unzipped from a zip RomM didn't list, its file inside has another extension now.
        let zip = zip_of(&["Tetris (World).gbc"]);
        let choice = unlisted(&zip, &["gb", "gbc"]);
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", ZIPPED, 200, &zip);
        let destination = Destination {
            over: Some(&over),
            platform: "gbc",
            added_at: "2026-11-18T09:05:00Z",
        };
        let copied = copy_game(
            &mut pocket_sync,
            &base_url("https://romm.example.com").unwrap(),
            &test_sign_in("rmm_secret"),
            &card,
            &tetris(),
            &choice,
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
        let copied = copy_onto(&root, &plain(None), TETRIS, 200, GAME);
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
        let copied = copy_onto(&root, &plain(None), TETRIS, 200, GAME);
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
    ) -> (Result<BiosRecord, CopyError>, tempfile::TempDir) {
        let root = card::test_card();
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", BIOS_URL, status, body);
        let bios = BiosFile {
            platform: "jtngp".into(),
            name: "ngp.rom".into(),
            path: BIOS_PATH.into(),
        };
        let copied = copy_bios_file(
            &mut pocket_sync,
            &base_url("https://romm.example.com").unwrap(),
            &test_sign_in("rmm_secret"),
            &Card::new(root.path()),
            &bios,
            firmware,
            None,
        );
        (copied, root)
    }

    #[test]
    fn a_checked_bios_file_is_written_under_the_cores_name_and_recorded() {
        let (copied, root) = copy_bios(&ngp_bios(Some(md5(BIOS))), 200, BIOS);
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

    #[test]
    fn a_damaged_bios_file_is_copied_over_and_a_file_identical_to_romms_recorded_as_it_is() {
        let root = card::test_card();
        let card = Card::new(root.path());
        card.write_game(BIOS_PATH, b"a damaged BIOS").unwrap();
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", BIOS_URL, 200, BIOS);
        let bios = BiosFile {
            platform: "jtngp".into(),
            name: "ngp.rom".into(),
            path: BIOS_PATH.into(),
        };
        let firmware = ngp_bios(Some(md5(BIOS).to_uppercase()));
        let copied = copy_bios_file(
            &mut pocket_sync,
            &base_url("https://romm.example.com").unwrap(),
            &test_sign_in("rmm_secret"),
            &card,
            &bios,
            &firmware,
            Some(&AssetPath::new(BIOS_PATH).unwrap()),
        );
        assert_eq!(fs::read(root.path().join(BIOS_PATH)).unwrap(), BIOS);
        let adopted = adopted_bios_file(&firmware).unwrap();
        assert_eq!(adopted.md5, md5(BIOS));
        assert_eq!(copied.unwrap().md5, adopted.md5);
        assert_eq!(adopted_bios_file(&ngp_bios(None)), None);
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
        let (copied, root) = copy_bios(&ngp_bios(Some(md5(b"another BIOS"))), 200, BIOS);
        assert_eq!(copied, Err(GameError::WrongHash.into()));
        assert!(!root.path().join(BIOS_PATH).exists());
        let (copied, _) = copy_bios(&ngp_bios(None), 200, b"a cut-off BIOS");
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
}
