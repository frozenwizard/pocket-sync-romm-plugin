//! Copying a chosen game onto the Pocket: download, check, unzip, write to the card, and the record
//! for the manifest. See Architecture.md, section 9.4. Until downloads come in pieces, a game is
//! held and checked in memory, then written to the card in one go.

use std::io::{Cursor, Read};

use md5::{Digest, Md5};
use zip::ZipArchive;
use zip::result::ZipError;

use crate::card::{Card, FileError, IoProblem};
use crate::choose::Choice;
use crate::manifest::{FileRecord, GameRecord, Source};
use crate::pocket_sync::PocketSync;
use crate::romm::{self, ArchiveMember, BaseUrl, Game, ListError, RequestError, SignIn};

/// Why a game wasn't copied.
#[derive(Debug, PartialEq)]
pub enum CopyError {
    /// Copying can't go on, for this game or any other.
    Stop(Stop),
    /// This game can't be copied, but the next one may be.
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

/// Why one game wasn't copied.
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
    /// Writing it to the card failed, in a way that may not stop the next game.
    NotWritten(FileError),
}

impl From<GameError> for CopyError {
    fn from(error: GameError) -> Self {
        CopyError::Game(error)
    }
}

/// Copies `game`, chosen as `choice`, onto the Pocket, and returns its record for the manifest.
/// `added_at` is when it was first put on the Pocket. Nothing is written to the card until the
/// file is checked.
pub fn copy_game(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    card: &Card,
    game: &Game,
    choice: &Choice,
    added_at: &str,
) -> Result<GameRecord, CopyError> {
    let file = &choice.file;
    let downloaded =
        match romm::download_file(pocket_sync, base, sign_in, game.id, file.id, &file.name) {
            Ok(Some(downloaded)) => downloaded,
            Ok(None) => return Err(GameError::FileGone.into()),
            Err(ListError::Request(error)) => return Err(GameError::Download(error).into()),
            Err(refused) => return Err(CopyError::Stop(Stop::Refused(refused))),
        };
    let got = downloaded.len() as u64;
    if got != file.size {
        let expected = file.size;
        return Err(GameError::WrongSize { expected, got }.into());
    }
    // RomM's hash for a zip is over the files inside it, so a zip is checked by size only.
    let checks = !file.is_zip()
        && file
            .md5
            .as_deref()
            .is_some_and(|md5| !same_md5(&downloaded, md5));
    if checks {
        return Err(GameError::WrongHash.into());
    }
    let (bytes, source) = match &choice.member {
        None => (downloaded, Source::File),
        Some(member) => (unzip(&downloaded, member)?, Source::ZipMember),
    };
    if let Err(error) = card.write_game(&choice.path, &bytes) {
        let stops = matches!(
            error,
            FileError::Io(IoProblem::Full | IoProblem::ReadOnly | IoProblem::NotAllowed)
        );
        return Err(match stops {
            true => CopyError::Stop(Stop::Card(error)),
            false => GameError::NotWritten(error).into(),
        });
    }
    let record = FileRecord {
        path: choice.path.clone(),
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
        platform: choice.platform.into(),
        files: vec![record],
        added_at: added_at.into(),
    })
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
    let mut bytes = Vec::with_capacity(member.size as usize);
    // The zip reader checks each file's CRC as it reads it.
    file.read_to_end(&mut bytes)
        .map_err(|_| GameError::ZipUnreadable)?;
    let matches = member
        .md5_hash
        .as_deref()
        .is_none_or(|md5| same_md5(&bytes, md5));
    if !matches {
        return Err(GameError::WrongMember);
    }
    Ok(bytes)
}

/// The MD5 of `bytes`, in lowercase hex.
fn md5(bytes: &[u8]) -> String {
    format!("{:x}", Md5::digest(bytes))
}

/// Whether `bytes` have the MD5 `md5_hex`, written in hex of either case.
fn same_md5(bytes: &[u8], md5_hex: &str) -> bool {
    md5(bytes).eq_ignore_ascii_case(md5_hex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card;
    use crate::choose::test_choice;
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
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("roms/Tetris (World).gb", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(GAME).unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// Tetris chosen as the `.gb` file inside `zip`, listed as `member`.
    fn zipped(zip: &[u8], member: ArchiveMember) -> Choice {
        // RomM's hash for a zip is over its files, so it never matches the zip itself.
        let mut choice = test_choice("Tetris (World).zip", zip.len() as u64, Some(md5(GAME)));
        choice.path = PATH.into();
        choice.member = Some(member);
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
            "2026-12-05T09:30:15Z",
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
}
