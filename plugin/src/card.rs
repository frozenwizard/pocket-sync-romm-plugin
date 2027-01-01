//! The Pocket's SD card: checking it is one, and the plugin's files on it. See Architecture.md,
//! sections 3.1 and 7.1.

use std::fmt;
use std::fs;
use std::io::{self, BufWriter, ErrorKind, Read};
use std::path::{Path, PathBuf};

use extism_pdk::json::error::Category;
use extism_pdk::json::{self, Map, Value};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::hash;
use crate::romm::SignIn;

mod cores;
mod memories;
mod neo_geo;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "SYS step 4, syncing system saves, reads them")
)]
mod system_saves;

pub use cores::{BiosFile, Core, Extensions, UnreadableCore};
pub use memories::{CoreMemories, MemoryFile, UnlistedMemories};
pub use neo_geo::{
    FileMove, InstanceJsonProblem, InstanceJsons, NEO_GEO_CORE, NEO_GEO_PLATFORM, NEO_GEO_PROGRAM,
    RejectedInstanceJson, SETS_FOLDER,
};
#[cfg(test)]
pub use neo_geo::{InstanceJson, test_instance_jsons};

/// The folder the Pocket's cores write saves to, mirroring `Assets/`.
const SAVES: &str = "Saves";

/// The extension of Pocket saves, the only saves synced (Architecture §10.1).
pub const SAVE_EXTENSION: &str = "sav";

/// The Pocket's folder of cores.
const CORES: &str = "Cores";

/// The Pocket's folder of games and the files cores take, where game and BIOS files go.
const ASSETS: &str = "Assets";

/// Folders every Pocket card has.
const POCKET_FOLDERS: [&str; 3] = [CORES, ASSETS, "Platforms"];

/// The plugin's folder on the card.
const FOLDER: &str = "romm-sync";

/// The Pocket's identity and when it last synced. Every computer that syncs the Pocket reads the
/// same one.
const DEVICE_FILE: &str = "device.json";

/// The RomM server the Pocket syncs with, and what it syncs. People may edit it by hand.
const SERVER_FILE: &str = "server.json";

/// What's added to a game's or BIOS file's name on the card while it's being written.
const GAME_PART: &str = ".romm-sync.part";

/// How much is written to the card at a time: large sequential writes are what cards are fastest
/// at (Architecture §14).
const WRITE_SIZE: usize = 1024 * 1024;

/// The characters FAT32 and exFAT cards can't hold in a file name. Control characters can't be held
/// either.
pub const NOT_ON_CARD: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// The version of the plugin's file formats, written in each file so a later plugin can tell an
/// older file.
pub const SCHEMA: u32 = 1;

/// A setting in `romm-sync/server.json` that turns part of syncing on or off (Architecture §7.1).
/// Settings changes them, and people may edit them by hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Setting {
    /// `copy_games_without_core`: games whose platform has no core on the Pocket are copied too.
    GamesWithoutCore,
    /// `unzip_unlisted_zips`: zips RomM didn't list the contents of are downloaded and looked
    /// inside.
    UnlistedZips,
    /// `copy_bios_files`: the BIOS files the Pocket's games need are copied from RomM's firmware.
    BiosFiles,
    /// `sync_saves`: the Pocket's saves are synced with RomM (Architecture §10).
    Saves,
}

impl Setting {
    /// Every setting, in the order Settings shows them.
    pub const ALL: [Setting; 4] = [
        Setting::GamesWithoutCore,
        Setting::UnlistedZips,
        Setting::BiosFiles,
        Setting::Saves,
    ];

    /// Its field in `romm-sync/server.json`.
    fn field(self) -> &'static str {
        match self {
            Setting::GamesWithoutCore => "copy_games_without_core",
            Setting::UnlistedZips => "unzip_unlisted_zips",
            Setting::BiosFiles => "copy_bios_files",
            Setting::Saves => "sync_saves",
        }
    }

    /// Its value when `romm-sync/server.json` doesn't hold `true` or `false` for it.
    pub fn usual(self) -> bool {
        match self {
            Setting::GamesWithoutCore | Setting::UnlistedZips => false,
            Setting::BiosFiles | Setting::Saves => true,
        }
    }
}

/// `back_up_memories` in `romm-sync/server.json`: whose Memories a sync backs up to RomM (Architecture
/// §10.8).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MemoriesSetting {
    /// None: the usual value.
    Off,
    /// Those of the games the plugin copied to the Pocket.
    SyncedGames,
    /// Those of every game RomM has.
    Everything,
}

impl MemoriesSetting {
    /// Every value, in the order Settings shows them.
    pub const ALL: [MemoriesSetting; 3] = [
        MemoriesSetting::Off,
        MemoriesSetting::SyncedGames,
        MemoriesSetting::Everything,
    ];

    /// The field's value in `romm-sync/server.json`.
    fn text(self) -> &'static str {
        match self {
            MemoriesSetting::Off => "off",
            MemoriesSetting::SyncedGames => "synced",
            MemoriesSetting::Everything => "all",
        }
    }
}

/// `back_up_system_saves` in `romm-sync/server.json`: how a sync backs up system saves to RomM
/// (Architecture §10.9).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "SYS step 4, syncing system saves, reads the setting"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SystemSavesSetting {
    /// As a new version of one RomM memory card for each core: the usual value.
    Overwrite,
    /// As a new RomM memory card each time.
    CreateNew,
    /// Not at all.
    Off,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "SYS step 4, syncing system saves, reads the setting"
    )
)]
impl SystemSavesSetting {
    /// Every value, in the order Settings shows them.
    pub const ALL: [SystemSavesSetting; 3] = [
        SystemSavesSetting::Overwrite,
        SystemSavesSetting::CreateNew,
        SystemSavesSetting::Off,
    ];

    /// The field's value in `romm-sync/server.json`.
    fn text(self) -> &'static str {
        match self {
            SystemSavesSetting::Overwrite => "overwrite",
            SystemSavesSetting::CreateNew => "new",
            SystemSavesSetting::Off => "off",
        }
    }
}

/// The Pocket collection saved in `romm-sync/server.json`: the RomM collection whose games belong
/// on the Pocket (Architecture §7.1).
#[derive(Clone, Debug, PartialEq)]
pub struct PocketCollection {
    /// RomM's ID for it. Every lookup is by ID, so it can be renamed in RomM.
    pub id: u64,
    /// Its name when it was chosen, or last synced, for the log.
    pub name: String,
}

/// The Pocket's ID: a random UUID, kept in `romm-sync/device.json`. RomM knows the Pocket by it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PocketId(Uuid);

impl fmt::Display for PocketId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
impl PocketId {
    pub fn parse(text: &str) -> Option<Self> {
        Uuid::parse_str(text).ok().map(PocketId)
    }
}

/// `romm-sync/device.json`.
#[derive(Serialize, Deserialize)]
struct DeviceFile {
    #[serde(default = "schema")]
    schema: u32,
    // A UUID, so a card edited by hand can't put a path in the file names it's used for.
    pocket_id: Uuid,
    /// When the Pocket last finished a sync, as RFC 3339. Sync now sets it.
    #[serde(default)]
    last_synced_at: Option<String>,
    /// Fields from a newer plugin, kept when this one writes the file.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// `SCHEMA`, for a file that leaves `schema` out.
pub fn schema() -> u32 {
    SCHEMA
}

/// `romm-sync/server.json` as the plugin writes it: `schema` and `host` first, then the rest of the
/// file. It's read as plain JSON, so a file written by hand, or with a field this plugin can't
/// read, keeps its other fields when the plugin changes one.
#[derive(Serialize)]
struct ServerFile {
    schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<Value>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// Why a file on the card can't be read or written: one of the plugin's, or a core's. It says where
/// the problem is and never holds the file's contents, so a token in it can't reach the log. `ui`
/// puts it into words.
#[derive(Debug, PartialEq)]
pub enum FileError {
    /// Reading or writing the file failed.
    Io(IoProblem),
    /// The file doesn't match its format, at `line` and `column`, counted from 1.
    Format {
        problem: FormatProblem,
        line: usize,
        column: usize,
    },
}

/// Why reading or writing a file failed, as far as the user can act on it. The system's own
/// message isn't kept: it can't be translated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IoProblem {
    NotFound,
    /// RomM Sync isn't allowed to read or write it.
    NotAllowed,
    /// The card is full.
    Full,
    /// The card is read-only, as it is in an SD adapter with its lock switch on.
    ReadOnly,
    /// Something is already at the path, and RomM Sync never replaces it (Architecture §13, rule
    /// 1).
    Exists,
    /// What was written isn't the size it should be, as when the file it was copied from changed
    /// meanwhile, so it wasn't put in place. Checking the size is enough: what it was copied from
    /// was checked first (Architecture §9.4).
    WrongSize,
    /// Anything else, with the system's error number when there is one. Inside Pocket Sync the
    /// plugin runs on WASI, so the number is WASI's (29 is an I/O error), not the computer's.
    Other(Option<i32>),
}

/// What's wrong with a file that doesn't match its format.
#[derive(Debug, PartialEq)]
pub enum FormatProblem {
    NotJson,
    EndsEarly,
    /// The file isn't a JSON object.
    NotObject,
    /// A field it needs is missing. Holds the field's path, such as `core.metadata`.
    Missing(String),
    /// A field has a value RomM Sync can't use. Holds the field's path.
    BadValue(String),
}

impl From<io::Error> for IoProblem {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::NotFound => IoProblem::NotFound,
            ErrorKind::PermissionDenied => IoProblem::NotAllowed,
            ErrorKind::StorageFull => IoProblem::Full,
            ErrorKind::ReadOnlyFilesystem => IoProblem::ReadOnly,
            _ => IoProblem::Other(error.raw_os_error()),
        }
    }
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        FileError::Io(error.into())
    }
}

/// A file read by `Card::read_with_backup`.
#[derive(Debug, PartialEq)]
pub enum Recovered<T> {
    /// The file itself.
    File(T),
    /// Its backup, because the file was missing (`None`) or couldn't be read (why).
    Backup(T, Option<FileError>),
}

impl<T> Recovered<T> {
    /// The file read, whichever copy it came from.
    pub fn into_inner(self) -> T {
        match self {
            Recovered::File(file) | Recovered::Backup(file, _) => file,
        }
    }
}

/// What `Card::delete_managed` found at a managed file's path.
#[derive(Debug, PartialEq)]
pub enum Deletion {
    /// The file, now deleted.
    Deleted,
    /// Nothing: it was already gone.
    Gone,
    /// Nothing was touched: the path isn't in `Assets/`, so it can't be one of the plugin's files,
    /// whatever a damaged or hand-edited manifest says (`in_assets`).
    NotInAssets,
}

/// What `Card::move_save` found.
#[derive(Debug, PartialEq)]
pub enum SaveMove {
    /// The save, now under the game's new name.
    Moved,
    /// Nothing to move: the game hasn't been played, its core keeps saves elsewhere, or the save's
    /// name doesn't change, as when only the game's extension does.
    NothingToMove,
    /// Nothing to move, but something is already at the save's new name, which the game's core
    /// reads from now on: a save a removed game left behind, or one put there by hand.
    NewNameTaken,
    /// Something is already at the save's new name, so the save stays where it was. Nothing is
    /// ever replaced.
    InTheWay,
}

/// What's at a game's save path on the Pocket: the Pocket's side of save sync (Architecture §10.3).
#[derive(Debug, PartialEq)]
pub enum AtSavePath {
    /// Nothing: the game hasn't been played, or its save was deleted.
    Missing,
    /// A save, with its MD5.
    File { md5: String },
    /// Something that isn't a file, such as a folder or a link, which the plugin never reads or
    /// replaces.
    NotAFile,
}

/// A path from the card's root in `Assets/`, where the plugin puts games and BIOS files, checked
/// with `in_assets`. Only a managed file at one is replaced or renamed, so a damaged or
/// hand-edited manifest can't make the plugin change a file anywhere else.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetPath(String);

impl AssetPath {
    /// `path`, or `None` when it isn't in `Assets/` or climbs out of it.
    pub fn new(path: &str) -> Option<Self> {
        in_assets(path).then(|| AssetPath(path.into()))
    }

    /// The path, from the card's root.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The folder it's in, such as `Assets/gb/common`.
    pub fn folder(&self) -> &str {
        folder(&self.0)
    }

    /// Where the Pocket's cores keep this game's save with `extension`, such as `sav`: the same
    /// place in `Saves/`, named after the game without its extension (Architecture §10.1).
    pub fn save(&self, extension: &str) -> String {
        let in_assets = &self.0[ASSETS.len() + 1..];
        let (folder, name) = in_assets.rsplit_once('/').unwrap_or(("", in_assets));
        let stem = without_extension(name);
        match folder {
            "" => format!("{SAVES}/{stem}.{extension}"),
            folder => format!("{SAVES}/{folder}/{stem}.{extension}"),
        }
    }
}

/// Why `Card::read_with_backup` read neither a file nor its backup, naming the one to fix.
#[derive(Debug, PartialEq)]
pub enum Unreadable {
    /// The file can't be read, and its backup is missing or can't be read either.
    File(FileError),
    /// The file is missing, and its backup can't be read.
    Backup(FileError),
}

/// Why the Pocket has no ID. A new ID would make RomM see a different Pocket, so a `device.json`
/// that's there is always left alone.
#[derive(Debug, PartialEq)]
pub enum PocketIdError {
    /// `device.json` is there but can't be read.
    Unreadable(FileError),
    /// `device.json` doesn't match its format. Nobody should edit it, so it's damaged.
    Mismatch(FileError),
    /// There was no `device.json`, and writing one failed.
    NotSaved(FileError),
}

/// The Pocket's SD card, at the folder Pocket Sync gives the plugin.
pub struct Card {
    root: PathBuf,
}

impl Card {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Card { root: root.into() }
    }

    /// Whether the card looks like a Pocket's: it has the folders every Pocket card has.
    pub fn is_pocket_card(&self) -> bool {
        POCKET_FOLDERS
            .iter()
            .all(|folder| self.root.join(folder).is_dir())
    }

    /// The Pocket's ID. A card with no `device.json` gets one with a new ID.
    pub fn pocket_id(&self) -> Result<PocketId, PocketIdError> {
        match self.read::<DeviceFile>(DEVICE_FILE) {
            Ok(Some(file)) => Ok(PocketId(file.pocket_id)),
            Ok(None) => {
                let file = DeviceFile {
                    schema: SCHEMA,
                    pocket_id: Uuid::new_v4(),
                    last_synced_at: None,
                    rest: Map::new(),
                };
                self.write(DEVICE_FILE, &file)
                    .map_err(PocketIdError::NotSaved)?;
                Ok(PocketId(file.pocket_id))
            }
            Err(error @ FileError::Io(_)) => Err(PocketIdError::Unreadable(error)),
            Err(error @ FileError::Format { .. }) => Err(PocketIdError::Mismatch(error)),
        }
    }

    /// The server's address, from `host` in `romm-sync/server.json`. `None` when there's no such
    /// file or it has no address in `host`. The error says why the file can't be read.
    pub fn server_host(&self) -> Result<Option<String>, FileError> {
        let file = self.read::<Map<String, Value>>(SERVER_FILE)?;
        Ok(text_field(file.as_ref(), "host"))
    }

    /// The sign-in in `romm-sync/server.json`, from `api_key` and `romm_device_id`. `None` unless
    /// both are there and make a sign-in that can be used (`SignIn::new`).
    pub fn sign_in(&self) -> Result<Option<SignIn>, FileError> {
        let file = self.read::<Map<String, Value>>(SERVER_FILE)?;
        let api_key = text_field(file.as_ref(), "api_key");
        let device_id = text_field(file.as_ref(), "romm_device_id");
        Ok(api_key
            .zip(device_id)
            .and_then(|(api_key, device_id)| SignIn::new(api_key, device_id)))
    }

    /// RomM's ID for the Pocket's device, from `romm_device_id` in `romm-sync/server.json`, even
    /// when there's no sign-in to go with it. `None` when there's none.
    pub fn romm_device_id(&self) -> Result<Option<String>, FileError> {
        let file = self.read::<Map<String, Value>>(SERVER_FILE)?;
        Ok(text_field(file.as_ref(), "romm_device_id"))
    }

    /// Whether `setting` in `romm-sync/server.json` is on: `true` or `false`, or its usual value
    /// when it's missing or anything else. The error says why the file can't be read.
    pub fn setting(&self, setting: Setting) -> Result<bool, FileError> {
        let file = self.read::<Map<String, Value>>(SERVER_FILE)?;
        Ok(file
            .and_then(|file| file.get(setting.field())?.as_bool())
            .unwrap_or(setting.usual()))
    }

    /// Whose Memories a sync backs up, from `back_up_memories` in `romm-sync/server.json`: none when
    /// it's missing or anything else. The error says why the file can't be read.
    pub fn memories_setting(&self) -> Result<MemoriesSetting, FileError> {
        let file = self.read::<Map<String, Value>>(SERVER_FILE)?;
        let text = text_field(file.as_ref(), "back_up_memories");
        let saved = MemoriesSetting::ALL
            .into_iter()
            .find(|setting| text.as_deref() == Some(setting.text()));
        Ok(saved.unwrap_or(MemoriesSetting::Off))
    }

    /// How a sync backs up system saves, from `back_up_system_saves` in `romm-sync/server.json`:
    /// `Overwrite` when it's missing or anything else. The error says why the file can't be read.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "SYS step 4, syncing system saves, reads the setting"
        )
    )]
    pub fn system_saves_setting(&self) -> Result<SystemSavesSetting, FileError> {
        let file = self.read::<Map<String, Value>>(SERVER_FILE)?;
        let text = text_field(file.as_ref(), "back_up_system_saves");
        let saved = SystemSavesSetting::ALL
            .into_iter()
            .find(|setting| text.as_deref() == Some(setting.text()));
        Ok(saved.unwrap_or(SystemSavesSetting::Overwrite))
    }

    /// The Pocket collection, from `collection` in `romm-sync/server.json`. `None` when there's
    /// none, or it isn't an object with a whole-number `id`, so the user is asked for one. Its
    /// name is empty when `name` is missing or isn't text.
    pub fn pocket_collection(&self) -> Result<Option<PocketCollection>, FileError> {
        let file = self.read::<Map<String, Value>>(SERVER_FILE)?;
        let saved = file
            .as_ref()
            .and_then(|file| file.get("collection")?.as_object());
        let Some(id) = saved.and_then(|saved| saved.get("id")?.as_u64()) else {
            return Ok(None);
        };
        let name = saved.and_then(|saved| saved.get("name")?.as_str());
        Ok(Some(PocketCollection {
            id,
            name: name.unwrap_or_default().into(),
        }))
    }

    /// Saves `collection` as the Pocket collection in `romm-sync/server.json`, keeping the rest of
    /// the file. While it's the same collection, as when it was renamed in RomM, the fields in
    /// `collection` the plugin doesn't know are kept too; another collection starts afresh, since
    /// they were about the old one. One that can't be read is left alone.
    pub fn save_pocket_collection(&self, collection: &PocketCollection) -> Result<(), FileError> {
        self.change_server_file(|file| {
            let mut saved = match file.remove("collection") {
                Some(Value::Object(saved))
                    if saved.get("id").and_then(Value::as_u64) == Some(collection.id) =>
                {
                    saved
                }
                _ => Map::new(),
            };
            saved.insert("id".into(), collection.id.into());
            saved.insert("name".into(), collection.name.clone().into());
            file.insert("collection".into(), Value::Object(saved));
        })
    }

    /// Removes the Pocket collection from `romm-sync/server.json`, keeping the rest of the file, so
    /// the next Connect asks for one. One that can't be read is left alone.
    pub fn forget_pocket_collection(&self) -> Result<(), FileError> {
        self.change_server_file(|file| {
            file.remove("collection");
        })
    }

    /// Sets `setting` in `romm-sync/server.json` to `on`, keeping the rest of the file. One that
    /// can't be read is left alone, since it may hold the sign-in.
    pub fn save_setting(&self, setting: Setting, on: bool) -> Result<(), FileError> {
        self.change_server_file(|file| {
            file.insert(setting.field().into(), on.into());
        })
    }

    /// Sets `back_up_memories` in `romm-sync/server.json` to `setting`, as `save_setting` sets a
    /// setting.
    pub fn save_memories_setting(&self, setting: MemoriesSetting) -> Result<(), FileError> {
        self.change_server_file(|file| {
            file.insert("back_up_memories".into(), setting.text().into());
        })
    }

    /// Sets `back_up_system_saves` in `romm-sync/server.json` to `setting`, as `save_setting` sets
    /// a setting.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "SYS step 4, syncing system saves, changes the setting"
        )
    )]
    pub fn save_system_saves_setting(&self, setting: SystemSavesSetting) -> Result<(), FileError> {
        self.change_server_file(|file| {
            file.insert("back_up_system_saves".into(), setting.text().into());
        })
    }

    /// Sets `host` in `romm-sync/server.json`, keeping the rest of the file, sign-in included. A
    /// missing file is created. One that can't be read is left alone, since it may hold the
    /// sign-in.
    pub fn save_server_host(&self, host: &str) -> Result<(), FileError> {
        self.change_server_file(|file| {
            file.insert("host".into(), host.into());
        })
    }

    /// Sets `api_key` and `romm_device_id` in `romm-sync/server.json` to `sign_in`, keeping the
    /// rest of the file. One that can't be read is left alone.
    pub fn save_sign_in(&self, sign_in: &SignIn) -> Result<(), FileError> {
        self.change_server_file(|file| {
            file.insert("api_key".into(), sign_in.api_key().into());
            file.insert("romm_device_id".into(), sign_in.device_id().into());
        })
    }

    /// Deletes `romm-sync/server.json`, the RomM address and sign-in, leaving the Pocket's ID. A
    /// missing file counts as deleted. The error says why it can't be deleted.
    pub fn delete_server_file(&self) -> Result<(), FileError> {
        delete_if_there(&self.path(SERVER_FILE))
    }

    /// Reads `romm-sync/server.json` as plain JSON, applies `change`, and writes it back. A missing
    /// file starts empty. The error says why the file can't be read or written.
    fn change_server_file(
        &self,
        change: impl FnOnce(&mut Map<String, Value>),
    ) -> Result<(), FileError> {
        let mut rest = self
            .read::<Map<String, Value>>(SERVER_FILE)?
            .unwrap_or_default();
        change(&mut rest);
        let file = ServerFile {
            schema: rest.remove("schema").unwrap_or(SCHEMA.into()),
            host: rest.remove("host"),
            rest,
        };
        self.write(SERVER_FILE, &file)
    }

    /// The JSON file `name` in the plugin's folder, or `None` if there's no such file.
    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, FileError> {
        read_json(&self.path(name))
    }

    /// Writes `file` as the JSON file `name` in the plugin's folder.
    fn write(&self, name: &str, file: &impl Serialize) -> Result<(), FileError> {
        let path = self.path(name);
        let json = to_json(file);
        write_then(&path, ".part", json.as_slice(), json.len() as u64, |part| {
            fs::rename(part, &path)
        })
    }

    /// The JSON file `name` in the plugin's folder, or its backup, `<name>.bak`, when the file is
    /// missing or can't be read. `None` when neither is there.
    pub fn read_with_backup<T: DeserializeOwned>(
        &self,
        name: &str,
    ) -> Result<Option<Recovered<T>>, Unreadable> {
        let broken = match self.read(name) {
            Ok(Some(file)) => return Ok(Some(Recovered::File(file))),
            Ok(None) => None,
            Err(error) => Some(error),
        };
        match (self.read(&backup_name(name)), broken) {
            (Ok(Some(backup)), broken) => Ok(Some(Recovered::Backup(backup, broken))),
            // The file's own problem is the one to fix.
            (_, Some(error)) => Err(Unreadable::File(error)),
            (Ok(None), None) => Ok(None),
            (Err(error), None) => Err(Unreadable::Backup(error)),
        }
    }

    /// Writes `file` as the JSON file `name` in the plugin's folder, keeping the file it replaces
    /// as `<name>.bak`. It's written to `<name>.tmp`, the old file is renamed to `<name>.bak`, then
    /// the new one is renamed into place, so a write cut off at any point leaves the file or its
    /// backup whole for `read_with_backup`. An old file that can't be read isn't kept: the backup
    /// it would replace is the last good copy.
    pub fn write_with_backup<T: Serialize + DeserializeOwned>(
        &self,
        name: &str,
        file: &T,
    ) -> Result<(), FileError> {
        let path = self.path(name);
        let keep_old = matches!(self.read::<T>(name), Ok(Some(_)));
        let json = to_json(file);
        write_then(
            &path,
            ".tmp",
            json.as_slice(),
            json.len() as u64,
            |temporary| {
                if keep_old {
                    fs::rename(&path, self.path(&backup_name(name)))?;
                }
                fs::rename(temporary, &path)
            },
        )
    }

    /// Deletes the JSON file `name` in the plugin's folder, its backup, `<name>.bak`, and the
    /// `<name>.tmp` a cut-off `write_with_backup` may have left. The backup goes before the file, so
    /// a delete cut off in between never leaves the backup for `read_with_backup` to bring back. A
    /// missing one counts as deleted. The error says why one can't be deleted.
    pub fn delete_with_backup(&self, name: &str) -> Result<(), FileError> {
        delete_if_there(&with_suffix(&self.path(name), ".tmp"))?;
        self.delete_backup(name)?;
        delete_if_there(&self.path(name))
    }

    /// Deletes the backup `write_with_backup` keeps of the JSON file `name` in the plugin's folder,
    /// `<name>.bak`. A missing one counts as deleted. The error says why it can't be deleted.
    pub fn delete_backup(&self, name: &str) -> Result<(), FileError> {
        delete_if_there(&self.path(&backup_name(name)))
    }

    /// Deletes the managed game or BIOS file at `path`, from the card's root: the path the manifest
    /// records it at (Architecture §7.3), or where this sync just wrote it, when the rest of its
    /// game couldn't be written (§9.6, step 6). It isn't read first. A path outside `Assets/` is left
    /// alone. The error says why it can't be deleted.
    pub fn delete_managed(&self, path: &str) -> Result<Deletion, FileError> {
        if !in_assets(path) {
            return Ok(Deletion::NotInAssets);
        }
        match fs::remove_file(self.root.join(path)) {
            Ok(()) => Ok(Deletion::Deleted),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Deletion::Gone),
            Err(error) => Err(error.into()),
        }
    }

    /// Writes `contents`, such as a game checked in `host/tmp/`, as the game or BIOS file at `path`,
    /// from the card's root, creating its folder. It goes to `<path>.romm-sync.part` first, and is
    /// renamed only once all `size` bytes are written, so a card pulled out mid-write never holds
    /// half a game. The name is RomM Sync's own, so a file of the user's is never truncated or
    /// deleted for it, and a leftover one is known to be the plugin's. Anything already at `path`,
    /// even another game the plugin put there, is never replaced: that's `IoProblem::Exists`.
    pub fn write_game(&self, path: &str, contents: impl Read, size: u64) -> Result<(), FileError> {
        let path = self.root.join(path);
        let exists = FileError::Io(IoProblem::Exists);
        // Checked before writing, so nothing is written in vain, and again before the rename,
        // which would replace it.
        if is_there(&path) {
            return Err(exists);
        }
        let mut taken = false;
        let written = write_then(&path, GAME_PART, contents, size, |part| {
            taken = is_there(&path);
            match taken {
                true => Err(ErrorKind::AlreadyExists.into()),
                false => fs::rename(part, &path),
            }
        });
        match written {
            Err(_) if taken => Err(exists),
            written => written,
        }
    }

    /// Writes `contents` over the managed game at `path`, whose file in RomM changed. It goes to
    /// `<path>.romm-sync.part` first, and is renamed over the old file only once all `size` bytes
    /// are written, so a card pulled out mid-write never holds half a game. The error says why it
    /// can't be written.
    pub fn update_managed(
        &self,
        path: &AssetPath,
        contents: impl Read,
        size: u64,
    ) -> Result<(), FileError> {
        let path = self.root.join(path.as_str());
        write_then(&path, GAME_PART, contents, size, |part| {
            fs::rename(part, &path)
        })
    }

    /// Renames the managed game at `from` to `to`, its file's new name in RomM, never replacing
    /// anything at `to`: that's `IoProblem::Exists`. The error says why it can't be renamed.
    pub fn rename_managed(&self, from: &AssetPath, to: &AssetPath) -> Result<(), FileError> {
        let to = self.root.join(to.as_str());
        if is_there(&to) {
            return Err(FileError::Io(IoProblem::Exists));
        }
        fs::rename(self.root.join(from.as_str()), to)?;
        Ok(())
    }

    /// Moves the save with `extension` of the game renamed from `from` to `to`, so the Pocket's core
    /// still finds it (Architecture §9.3). The save is the core's, not the plugin's: it's moved
    /// only when nothing is at its new name, and never replaced or deleted (§13, rules 1 and 6).
    /// The error says why it can't be moved.
    pub fn move_save(
        &self,
        from: &AssetPath,
        to: &AssetPath,
        extension: &str,
    ) -> Result<SaveMove, FileError> {
        let (from, to) = (from.save(extension), to.save(extension));
        // Otherwise the save itself would be in the way of its own new name.
        if same_path(&from, &to) {
            return Ok(SaveMove::NothingToMove);
        }
        let (from, to) = (self.root.join(from), self.root.join(to));
        match (presence(&from)?, presence(&to)?) {
            (false, false) => Ok(SaveMove::NothingToMove),
            (false, true) => Ok(SaveMove::NewNameTaken),
            (true, true) => Ok(SaveMove::InTheWay),
            (true, false) => {
                fs::rename(from, to)?;
                Ok(SaveMove::Moved)
            }
        }
    }

    /// Whether anything is at `path`, from the card's root, such as `Assets/gb/common/Tetris.gb`.
    pub fn has(&self, path: &str) -> bool {
        is_there(&self.root.join(path))
    }

    /// The MD5 of the game or BIOS file at `path`, from the card's root, read back from the card,
    /// when it's a file of `size` bytes: Repair checks the card's files (Architecture §9.3). `None`
    /// when it's another size or isn't a file, which isn't read, so a file that can't be the one
    /// wanted costs nothing to check. The error says why it can't be read.
    pub fn md5_if_size(&self, path: &str, size: u64) -> Result<Option<String>, FileError> {
        let path = self.root.join(path);
        let metadata = path.symlink_metadata()?;
        if !metadata.is_file() || metadata.len() != size {
            return Ok(None);
        }
        Ok(Some(hash::md5_of(fs::File::open(path)?)?))
    }

    /// What's at the save path of the game at `game`, with the MD5 of a save there, read from the
    /// card: save sync compares it with the save record (Architecture §10.3). Saves are small, so
    /// reading each one every sync is cheap. The error says why it can't be read.
    pub fn read_save(&self, game: &AssetPath) -> Result<AtSavePath, FileError> {
        let path = self.root.join(game.save(SAVE_EXTENSION));
        let metadata = match path.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(AtSavePath::Missing),
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() {
            return Ok(AtSavePath::NotAFile);
        }
        let md5 = hash::md5_of(fs::File::open(path)?)?;
        Ok(AtSavePath::File { md5 })
    }

    /// The save of the game at `game`, read whole from the card, which `read_save` found is a file:
    /// save sync uploads it or backs it up. Saves are small, so holding one in memory is cheap. The
    /// error says why it can't be read.
    pub fn save_contents(&self, game: &AssetPath) -> Result<Vec<u8>, FileError> {
        Ok(fs::read(self.root.join(game.save(SAVE_EXTENSION)))?)
    }

    /// Writes `contents`, RomM's copy of the save of the game at `game`, as its save on the card,
    /// replacing the Pocket's copy, which save sync backed up first (Architecture §10.4). It goes to
    /// `<save>.romm-sync.part` first, and is renamed into place once all of it is written, so a
    /// card pulled out mid-write never holds half a save. The error says why it can't be written.
    pub fn write_save(&self, game: &AssetPath, contents: &[u8]) -> Result<(), FileError> {
        let path = self.root.join(game.save(SAVE_EXTENSION));
        let size = contents.len() as u64;
        write_then(&path, GAME_PART, contents, size, |part| {
            fs::rename(part, &path)
        })
    }

    /// Deletes the save of the game at `game` from the card, which save sync backed up first: the
    /// save was deleted in RomM (Architecture §10.3). One already gone is no error. The error says
    /// why it can't be deleted.
    pub fn delete_save(&self, game: &AssetPath) -> Result<(), FileError> {
        match fs::remove_file(self.root.join(game.save(SAVE_EXTENSION))) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Deletes the `.part` files a cut-off write left in the plugin's folder (Architecture §13,
    /// rule 2). Best effort: one that can't be deleted stays, and the next write of its file
    /// replaces it anyway.
    pub fn remove_leftover_parts(&self) {
        let Ok(entries) = fs::read_dir(self.root.join(FOLDER)) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "part")
                && path.is_file()
            {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Deletes the `<name>.romm-sync.part` files cut-off copies left anywhere in `Assets/`, of games
    /// and BIOS files, and in `Saves/`, of saves copied from RomM: Unpair, which removes everything
    /// the plugin put on the Pocket, and Repair, which cleans up after stopped syncs. Returns how
    /// many were deleted. Best effort: one that can't be deleted, or a folder that can't be read, is
    /// left. Links aren't followed, so nothing outside those folders is touched.
    pub fn remove_leftover_game_parts(&self) -> usize {
        remove_parts_in(&self.root.join(ASSETS)) + remove_parts_in(&self.root.join(SAVES))
    }

    /// The path of `name` in the plugin's folder.
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(FOLDER).join(name)
    }
}

/// Whether `path`, from the manifest, can be one of the plugin's files: relative, in `Assets/`, with
/// no `..`, `.` or empty parts. The plugin only ever writes games and BIOS files in `Assets/`, so a
/// path anywhere else comes from a damaged or hand-edited manifest, and is never deleted, replaced
/// or renamed (Architecture §7.3, §13 rule 1). Without this, `Path::join` would let an absolute
/// path, or one climbing out with `..`, reach any file the plugin's folders do.
pub fn in_assets(path: &str) -> bool {
    let mut parts = path.split('/');
    parts.next() == Some(ASSETS)
        && !path.contains('\\')
        && path.len() > ASSETS.len() + 1
        && parts.all(|part| !matches!(part, "" | "." | ".."))
}

/// Whether `name` is a plain file name the card can hold: not empty, `.` or `..`, and with no
/// folder separator, control character or other character FAT32 and exFAT can't hold.
fn plain_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name
            .chars()
            .any(|c| c.is_control() || NOT_ON_CARD.contains(&c))
}

/// The name of the file at `path`, without its folder.
pub fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// The folder the file at `path` is in, or nothing when it's in none.
pub fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// `path` without its file's extension.
pub fn without_extension(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, extension)) if !extension.contains('/') => stem,
        _ => path,
    }
}

/// Whether paths `a` and `b` name the same file on the card. FAT32 and exFAT don't tell capitals
/// from small letters: they compare names upper-cased, a character at a time, so a word-final `ς`
/// and `σ` match as well. Compared without allocating, since Sync now does it for every game.
pub fn same_path(a: &str, b: &str) -> bool {
    folded(a).eq(folded(b))
}

/// `text` as the card compares names: upper-cased, a character at a time.
pub fn folded(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().flat_map(char::to_uppercase)
}

/// Whether anything is at `path`, a link included, without following it.
fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Whether anything is at `path`, as `is_there` says, except that failing to look is an error
/// rather than nothing there: what's done next depends on the answer, so a card that can't be read
/// mustn't pass for an empty one.
fn presence(path: &Path) -> Result<bool, FileError> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// The JSON file at `path`, or `None` if there's no such file.
fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, FileError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut file = json::Deserializer::from_slice(&bytes);
    let value = serde_path_to_error::deserialize(&mut file)
        .map_err(|error| describe(&error.path().to_string(), error.into_inner()))?;
    // Nothing may follow the JSON value, as `json::from_slice` checks.
    file.end().map_err(|error| describe(".", error))?;
    Ok(Some(value))
}

/// The text in field `name` of `file`, trimmed. `None` when it's missing, empty or not text.
fn text_field(file: Option<&Map<String, Value>>, name: &str) -> Option<String> {
    let text = file?.get(name)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.into())
}

/// Where `error` is in a file, and what kind of problem it is. `path` is the field being read, `.`
/// for the whole file. The JSON parser's own message can quote a value from the file, which could
/// be a token, so only a missing field's name is taken from it.
fn describe(path: &str, error: json::Error) -> FileError {
    let problem = match error.classify() {
        Category::Syntax | Category::Io => FormatProblem::NotJson,
        Category::Eof => FormatProblem::EndsEarly,
        Category::Data => {
            let message = error.to_string();
            let missing = message
                .strip_prefix("missing field `")
                .and_then(|rest| rest.split_once('`'));
            match missing {
                Some((field, _)) if path == "." => FormatProblem::Missing(field.into()),
                Some((field, _)) => FormatProblem::Missing(format!("{path}.{field}")),
                None if path == "." => FormatProblem::NotObject,
                None => FormatProblem::BadValue(path.into()),
            }
        }
    };
    FileError::Format {
        problem,
        line: error.line(),
        column: error.column(),
    }
}

/// The JSON the plugin writes for `file`.
fn to_json(file: &impl Serialize) -> Vec<u8> {
    json::to_vec_pretty(file).expect("the plugin's files serialize")
}

/// Deletes every `<name>.romm-sync.part` file in `folder` and the folders inside it, without
/// following links, and returns how many were deleted. Best effort, as
/// `Card::remove_leftover_game_parts` says.
fn remove_parts_in(folder: &Path) -> usize {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    let mut deleted = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            deleted += remove_parts_in(&path);
        } else if kind.is_file()
            && entry.file_name().to_string_lossy().ends_with(GAME_PART)
            && fs::remove_file(path).is_ok()
        {
            deleted += 1;
        }
    }
    deleted
}

/// Deletes the file at `path`. A missing one counts as deleted.
fn delete_if_there(path: &Path) -> Result<(), FileError> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// The name of the backup of the plugin's file `name`.
fn backup_name(name: &str) -> String {
    format!("{name}.bak")
}

/// Writes `contents`, which should be `size` bytes, beside `path`, under its name with `suffix`
/// added, creating the folder, then has `place` put that file in place, so a card pulled out
/// mid-write never holds half a file under the real name. A file of another size isn't put in
/// place: that's `IoProblem::WrongSize`. When any step fails, the file written is deleted.
fn write_then(
    path: &Path,
    suffix: &str,
    contents: impl Read,
    size: u64,
    place: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<(), FileError> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let written_to = with_suffix(path, suffix);
    let written = match write_and_sync(&written_to, contents) {
        Ok(written) if written == size => place(&written_to).map_err(FileError::from),
        Ok(_) => Err(FileError::Io(IoProblem::WrongSize)),
        Err(error) => Err(error.into()),
    };
    if written.is_err() {
        // Best effort. One left behind is deleted when the next run starts, or replaced by the
        // next write.
        let _ = fs::remove_file(&written_to);
    }
    written
}

/// `path` with `suffix` added to its file name: `manifest.json` becomes `manifest.json.bak`.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Writes all of `contents` to a new file at `path`, `WRITE_SIZE` at a time, waits until it's on
/// the disk or card, and returns how many bytes it wrote.
fn write_and_sync(path: &Path, mut contents: impl Read) -> io::Result<u64> {
    let mut file = BufWriter::with_capacity(WRITE_SIZE, fs::File::create(path)?);
    let written = io::copy(&mut contents, &mut file)?;
    let file = file.into_inner().map_err(|error| error.into_error())?;
    file.sync_all()?;
    Ok(written)
}

/// An empty folder set up like a Pocket's card, deleted when dropped.
#[cfg(test)]
pub fn test_card() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for folder in POCKET_FOLDERS {
        fs::create_dir(root.path().join(folder)).unwrap();
    }
    root
}

/// Reading and writing the plugin's JSON files on a test card.
#[cfg(test)]
pub mod test_json {
    use std::fs;
    use std::path::{Path, PathBuf};

    use extism_pdk::json::{self, Value};
    use tempfile::TempDir;

    /// The plugin's file `name` on the test card at `root`.
    pub fn file(root: &TempDir, name: &str) -> PathBuf {
        root.path().join(super::FOLDER).join(name)
    }

    /// The JSON file at `path`.
    pub fn read(path: &Path) -> Value {
        json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    /// Writes `value` as the JSON file at `path`, creating its folder.
    pub fn write(path: &Path, value: &Value) {
        write_text(path, &value.to_string());
    }

    /// Writes `text`, such as a file that isn't valid JSON, to `path`, creating its folder.
    pub fn write_text(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romm::test_sign_in;
    use extism_pdk::json::json;
    use tempfile::TempDir;

    fn device_file(root: &TempDir) -> PathBuf {
        test_json::file(root, DEVICE_FILE)
    }

    fn server_file(root: &TempDir) -> PathBuf {
        test_json::file(root, SERVER_FILE)
    }

    #[test]
    fn a_pocket_card_has_cores_assets_and_platforms() {
        let root = test_card();
        assert!(Card::new(root.path()).is_pocket_card());
        fs::remove_dir(root.path().join("Platforms")).unwrap();
        assert!(!Card::new(root.path()).is_pocket_card());
    }

    #[test]
    fn a_new_pocket_gets_an_id_that_stays() {
        let root = test_card();
        let card = Card::new(root.path());
        let id = card.pocket_id().unwrap();
        assert_eq!(card.pocket_id().unwrap(), id);

        assert_eq!(
            test_json::read(&device_file(&root)),
            json!({"schema": 1, "pocket_id": id.to_string(), "last_synced_at": null})
        );
        assert!(!root.path().join(FOLDER).join("device.json.part").exists());
    }

    #[test]
    fn an_existing_id_is_read() {
        let root = test_card();
        test_json::write_text(
            &device_file(&root),
            r#"{
              "schema": 1,
              "pocket_id": "6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71",
              "last_synced_at": "2026-11-18T09:00:00Z"
            }"#,
        );
        let id = Card::new(root.path()).pocket_id().unwrap();
        assert_eq!(id.to_string(), "6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71");
    }

    #[test]
    fn a_device_file_needs_only_the_id() {
        let root = test_card();
        let id = "6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71";
        test_json::write(&device_file(&root), &json!({"pocket_id": id}));
        assert_eq!(Card::new(root.path()).pocket_id().unwrap().to_string(), id);
    }

    #[test]
    fn a_broken_device_file_is_left_alone() {
        let root = test_card();
        for broken in [r#"{"schema": 1, "pocket_id": "../../x"}"#, "{"] {
            test_json::write_text(&device_file(&root), broken);
            let result = Card::new(root.path()).pocket_id();
            assert!(
                matches!(result, Err(PocketIdError::Mismatch(_))),
                "{broken}"
            );
            assert_eq!(fs::read_to_string(device_file(&root)).unwrap(), broken);
        }
    }

    #[test]
    fn a_failed_write_is_reported() {
        let root = test_card();
        // A folder where the file being written should be.
        fs::create_dir_all(root.path().join(FOLDER).join("device.json.part")).unwrap();
        let result = Card::new(root.path()).pocket_id();
        assert!(matches!(result, Err(PocketIdError::NotSaved(_))));
    }

    #[test]
    fn a_failed_write_leaves_no_part_file() {
        let root = test_card();
        // A folder with something in it can't be replaced by a file, so the rename fails.
        fs::create_dir_all(server_file(&root).join("in-the-way")).unwrap();
        let card = Card::new(root.path());
        assert!(card.write(SERVER_FILE, &json!({})).is_err());
        assert!(!root.path().join(FOLDER).join("server.json.part").exists());
    }

    #[test]
    fn a_file_written_with_a_backup_keeps_the_one_it_replaces() {
        let root = test_card();
        let card = Card::new(root.path());
        card.write_with_backup("notes.json", &json!({"n": 1}))
            .unwrap();
        card.write_with_backup("notes.json", &json!({"n": 2}))
            .unwrap();
        let folder = root.path().join(FOLDER);
        assert_eq!(test_json::read(&folder.join("notes.json")), json!({"n": 2}));
        assert_eq!(
            test_json::read(&folder.join("notes.json.bak")),
            json!({"n": 1})
        );
        assert!(!folder.join("notes.json.tmp").exists());
        assert_eq!(
            card.read_with_backup("notes.json"),
            Ok(Some(Recovered::File(json!({"n": 2}))))
        );
    }

    #[test]
    fn a_missing_or_broken_file_falls_back_to_its_backup() {
        let root = test_card();
        let card = Card::new(root.path());
        let folder = root.path().join(FOLDER);
        test_json::write_text(&folder.join("notes.json.bak"), r#"{"n": 1}"#);
        // A write cut off between its two renames leaves only the backup.
        assert_eq!(
            card.read_with_backup("notes.json"),
            Ok(Some(Recovered::Backup(json!({"n": 1}), None)))
        );
        test_json::write_text(&folder.join("notes.json"), "{");
        let broken = ends_early();
        assert_eq!(
            card.read_with_backup("notes.json"),
            Ok(Some(Recovered::Backup(json!({"n": 1}), Some(broken))))
        );
    }

    #[test]
    fn without_a_backup_to_read_the_files_own_problem_is_reported() {
        let root = test_card();
        let card = Card::new(root.path());
        let folder = root.path().join(FOLDER);
        assert_eq!(card.read_with_backup::<Value>("notes.json"), Ok(None));
        test_json::write_text(&folder.join("notes.json"), "{");
        let unreadable = Err(Unreadable::File(ends_early()));
        assert_eq!(card.read_with_backup::<Value>("notes.json"), unreadable);
        test_json::write_text(&folder.join("notes.json.bak"), "[");
        let unreadable = Err(Unreadable::File(ends_early()));
        assert_eq!(card.read_with_backup::<Value>("notes.json"), unreadable);
        // With the file missing, the backup is the one to fix.
        fs::remove_file(folder.join("notes.json")).unwrap();
        let read = card.read_with_backup::<Value>("notes.json");
        assert!(matches!(read, Err(Unreadable::Backup(_))), "{read:?}");
    }

    #[test]
    fn a_file_that_cant_be_read_doesnt_replace_its_backup() {
        let root = test_card();
        let card = Card::new(root.path());
        let folder = root.path().join(FOLDER);
        test_json::write_text(&folder.join("notes.json"), "{");
        test_json::write(&folder.join("notes.json.bak"), &json!({"n": 1}));
        card.write_with_backup("notes.json", &json!({"n": 2}))
            .unwrap();
        assert_eq!(test_json::read(&folder.join("notes.json")), json!({"n": 2}));
        assert_eq!(
            test_json::read(&folder.join("notes.json.bak")),
            json!({"n": 1})
        );
    }

    #[test]
    fn a_failed_write_with_a_backup_leaves_the_file_alone() {
        let root = test_card();
        let card = Card::new(root.path());
        card.write_with_backup("notes.json", &json!({"n": 1}))
            .unwrap();
        // A folder with something in it where the new file is written first.
        let folder = root.path().join(FOLDER);
        fs::create_dir_all(folder.join("notes.json.tmp").join("in-the-way")).unwrap();
        assert!(
            card.write_with_backup("notes.json", &json!({"n": 2}))
                .is_err()
        );
        assert_eq!(test_json::read(&folder.join("notes.json")), json!({"n": 1}));
        assert!(!folder.join("notes.json.bak").exists());
    }

    #[test]
    fn leftover_part_files_are_removed() {
        let root = test_card();
        let folder = root.path().join(FOLDER);
        fs::create_dir_all(folder.join("folder.part")).unwrap();
        for name in ["device.json.part", "server.json.part", "notes.txt"] {
            test_json::write_text(&folder.join(name), "");
        }
        Card::new(root.path()).remove_leftover_parts();
        let mut left: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["folder.part", "notes.txt"]);
    }

    #[test]
    fn a_card_without_server_json_has_no_host() {
        let root = test_card();
        assert_eq!(Card::new(root.path()).server_host(), Ok(None));
    }

    #[test]
    fn a_saved_host_is_read_back() {
        let root = test_card();
        let card = Card::new(root.path());
        card.save_server_host("https://romm.example.com").unwrap();
        assert_eq!(
            card.server_host(),
            Ok(Some("https://romm.example.com".into()))
        );
        assert_eq!(
            test_json::read(&server_file(&root)),
            json!({"schema": 1, "host": "https://romm.example.com"})
        );
    }

    #[test]
    fn a_hand_written_server_json_needs_only_host() {
        let root = test_card();
        test_json::write_text(
            &server_file(&root),
            r#"{"host": " http://192.168.1.5:8080 "}"#,
        );
        let host = Card::new(root.path()).server_host();
        assert_eq!(host, Ok(Some("http://192.168.1.5:8080".into())));
    }

    #[test]
    fn a_server_json_without_an_address_has_no_host() {
        let root = test_card();
        for file in [
            json!({"host": ""}),
            json!({"host": "  "}),
            json!({"host": null}),
            json!({"host": 5}),
            json!({"api_key": "k"}),
        ] {
            test_json::write(&server_file(&root), &file);
            assert_eq!(Card::new(root.path()).server_host(), Ok(None), "{file}");
        }
    }

    #[test]
    fn changing_the_host_keeps_the_rest_of_server_json() {
        let root = test_card();
        let before = json!({"host": "https://old.example.com", "api_key": "k", "collection": 12});
        test_json::write(&server_file(&root), &before);
        Card::new(root.path())
            .save_server_host("https://new.example.com")
            .unwrap();
        assert_eq!(
            test_json::read(&server_file(&root)),
            json!({"schema": 1, "host": "https://new.example.com", "api_key": "k", "collection": 12})
        );
    }

    #[test]
    fn a_new_host_keeps_the_rest_of_a_server_json_without_one() {
        let root = test_card();
        let before = json!({"schema": "1", "host": null, "api_key": "k", "romm_device_id": "d"});
        test_json::write(&server_file(&root), &before);
        Card::new(root.path())
            .save_server_host("https://romm.example.com")
            .unwrap();
        assert_eq!(
            test_json::read(&server_file(&root)),
            json!({"schema": "1", "host": "https://romm.example.com", "api_key": "k", "romm_device_id": "d"})
        );
    }

    #[test]
    fn a_broken_server_json_is_reported_and_kept() {
        let root = test_card();
        let broken = r#"{"host": "https://romm.example.com", "api_key": "k",}"#;
        test_json::write_text(&server_file(&root), broken);
        let card = Card::new(root.path());
        assert!(card.server_host().is_err());
        assert!(card.save_server_host("https://other.example.com").is_err());
        assert!(card.sign_in().is_err());
        assert!(card.save_sign_in(&test_sign_in("rmm_new")).is_err());
        assert_eq!(fs::read_to_string(server_file(&root)).unwrap(), broken);
    }

    #[test]
    fn a_saved_sign_in_is_read_back_and_keeps_the_rest_of_server_json() {
        let root = test_card();
        let before =
            json!({"host": "https://romm.example.com", "api_key": "rmm_old", "collection": 12});
        test_json::write(&server_file(&root), &before);
        let card = Card::new(root.path());
        card.save_sign_in(&test_sign_in("rmm_new")).unwrap();
        assert_eq!(card.sign_in(), Ok(Some(test_sign_in("rmm_new"))));
        assert_eq!(
            test_json::read(&server_file(&root)),
            json!({
                "schema": 1,
                "host": "https://romm.example.com",
                "api_key": "rmm_new",
                "romm_device_id": "c1a2",
                "collection": 12,
            })
        );
    }

    #[test]
    fn a_sign_in_needs_a_usable_token_and_a_device_id() {
        let root = test_card();
        let card = Card::new(root.path());
        assert_eq!(card.sign_in(), Ok(None));
        for file in [
            json!({"api_key": "rmm_k"}),
            json!({"romm_device_id": "d"}),
            json!({"api_key": "", "romm_device_id": "d"}),
            json!({"api_key": "rmm_k", "romm_device_id": 5}),
            json!({"api_key": "rmm k", "romm_device_id": "d"}),
            json!({"api_key": "rmm_k\nX-Other: 1", "romm_device_id": "d"}),
        ] {
            test_json::write(&server_file(&root), &file);
            assert_eq!(card.sign_in(), Ok(None), "{file}");
        }
    }

    #[test]
    fn the_romm_device_id_is_read_without_a_sign_in() {
        let root = test_card();
        let card = Card::new(root.path());
        assert_eq!(card.romm_device_id(), Ok(None));
        for (file, device_id) in [
            (json!({"romm_device_id": "c1a2"}), Some("c1a2")),
            (
                json!({"api_key": "", "romm_device_id": " c1a2 "}),
                Some("c1a2"),
            ),
            (json!({"api_key": "rmm_k", "romm_device_id": ""}), None),
            (json!({"romm_device_id": 5}), None),
        ] {
            test_json::write(&server_file(&root), &file);
            assert_eq!(
                card.romm_device_id(),
                Ok(device_id.map(Into::into)),
                "{file}"
            );
        }
    }

    #[test]
    fn games_without_a_core_are_copied_only_when_server_json_says_true() {
        let root = test_card();
        let card = Card::new(root.path());
        assert_eq!(card.setting(Setting::GamesWithoutCore), Ok(false));
        for (file, copied) in [
            (json!({"copy_games_without_core": true}), true),
            (json!({"copy_games_without_core": false}), false),
            (json!({"copy_games_without_core": "true"}), false),
            (json!({"host": "https://romm.example.com"}), false),
        ] {
            test_json::write(&server_file(&root), &file);
            assert_eq!(
                card.setting(Setting::GamesWithoutCore),
                Ok(copied),
                "{file}"
            );
        }
    }

    #[test]
    fn a_game_is_written_whole_into_its_folder() {
        let root = test_card();
        let card = Card::new(root.path());
        let path = "Assets/gb/common/Tetris (World).gb";
        assert!(!card.has(path));
        card.write_game(path, &b"the game"[..], 8).unwrap();
        assert!(card.has(path));
        assert_eq!(fs::read(root.path().join(path)).unwrap(), b"the game");
        assert!(!card.has("Assets/gb/common/Tetris (World).gb.romm-sync.part"));
    }

    /// Where the plugin writes Tetris on a test card.
    const TETRIS: &str = "Assets/gb/common/Tetris (World).gb";

    #[test]
    fn a_game_that_isnt_the_size_it_should_be_isnt_put_in_place() {
        let root = test_card();
        let card = Card::new(root.path());
        let wrong_size = Err(FileError::Io(IoProblem::WrongSize));
        assert_eq!(card.write_game(TETRIS, &b"the game"[..], 9), wrong_size);
        assert!(!card.has(TETRIS));
        assert!(!card.has(&format!("{TETRIS}{GAME_PART}")));
        card.write_game(TETRIS, &b"the game"[..], 8).unwrap();
        let tetris = AssetPath::new(TETRIS).unwrap();
        let cut_off = card.update_managed(&tetris, &b"the fixed"[..], 14);
        assert_eq!(cut_off, wrong_size);
        assert_eq!(fs::read(root.path().join(TETRIS)).unwrap(), b"the game");
    }

    #[test]
    fn a_game_never_replaces_anything_at_its_path() {
        let root = test_card();
        let card = Card::new(root.path());
        test_json::write_text(&root.path().join(TETRIS), "the user's own");
        let exists = Err(FileError::Io(IoProblem::Exists));
        assert_eq!(card.write_game(TETRIS, &b"the game"[..], 8), exists);
        // Not even a game the plugin put there itself.
        let other = "Assets/gb/common/Other.gb";
        card.write_game(other, &b"one game"[..], 8).unwrap();
        assert_eq!(card.write_game(other, &b"another game"[..], 12), exists);
        assert_eq!(fs::read(root.path().join(other)).unwrap(), b"one game");
        let part = format!("{other}{GAME_PART}");
        assert!(!card.has(&part));
    }

    #[test]
    fn only_relative_paths_in_assets_can_be_the_plugins_files() {
        for path in [
            "Assets/gb/common/Tetris (World).gb",
            "Assets/jtngp/common/ngp.rom",
            "Assets/gb/common/..Tetris.gb",
        ] {
            assert!(in_assets(path), "{path}");
        }
        for path in [
            "romm-sync/device.json",
            "/Assets/gb/common/Tetris.gb",
            "Assets",
            "Assets/",
            "Assets/../romm-sync/device.json",
            "Assets/gb/./common/Tetris.gb",
            "Assets/gb//Tetris.gb",
            "Assets/gb/common/",
            "Assets\\..\\romm-sync\\device.json",
            "assets/gb/common/Tetris.gb",
            "C:/Assets/gb/common/Tetris.gb",
            "",
        ] {
            assert!(!in_assets(path), "{path}");
        }
    }

    #[test]
    fn a_manifest_path_outside_assets_is_never_deleted() {
        let root = test_card();
        let card = Card::new(root.path());
        test_json::write_text(&card.path(DEVICE_FILE), "{}");
        let climbing = "Assets/../romm-sync/device.json";
        for path in [climbing, "romm-sync/device.json"] {
            assert_eq!(card.delete_managed(path), Ok(Deletion::NotInAssets));
        }
        assert!(card.path(DEVICE_FILE).is_file());
    }

    #[test]
    fn a_games_save_is_beside_it_in_saves_named_after_it() {
        let tetris = AssetPath::new(TETRIS).unwrap();
        assert_eq!(tetris.save("sav"), "Saves/gb/common/Tetris (World).sav");
        assert_eq!(tetris.folder(), "Assets/gb/common");
        let dotted = AssetPath::new("Assets/gba/common/Mr. Driller 2 (Japan).gba").unwrap();
        assert_eq!(
            dotted.save("rtc"),
            "Saves/gba/common/Mr. Driller 2 (Japan).rtc"
        );
        assert_eq!(AssetPath::new("romm-sync/device.json"), None);
    }

    #[test]
    fn paths_are_compared_as_the_card_compares_names() {
        assert!(same_path(TETRIS, "assets/GB/common/TETRIS (world).GB"));
        assert!(same_path(
            "Assets/gba/common/ΟΔΥΣΣΕΥΣ.gba",
            "Assets/gba/common/οδυσσευς.gba"
        ));
        assert!(!same_path(TETRIS, "Assets/gb/common/Tetris (World).gbc"));
    }

    #[test]
    fn an_updated_game_replaces_its_old_file_whole() {
        let root = test_card();
        let card = Card::new(root.path());
        card.write_game(TETRIS, &b"the game"[..], 8).unwrap();
        let tetris = AssetPath::new(TETRIS).unwrap();
        card.update_managed(&tetris, &b"the fixed game"[..], 14)
            .unwrap();
        assert_eq!(
            fs::read(root.path().join(TETRIS)).unwrap(),
            b"the fixed game"
        );
        assert!(!card.has(&format!("{TETRIS}{GAME_PART}")));
    }

    #[test]
    fn a_renamed_game_never_replaces_anything_and_its_saves_follow_it() {
        let root = test_card();
        let card = Card::new(root.path());
        card.write_game(TETRIS, &b"the game"[..], 8).unwrap();
        let (from, to) = (
            AssetPath::new(TETRIS).unwrap(),
            AssetPath::new("Assets/gb/common/Tetris (World) (Rev 1).gb").unwrap(),
        );
        test_json::write_text(&root.path().join(to.as_str()), "the user's own");
        let exists = Err(FileError::Io(IoProblem::Exists));
        assert_eq!(card.rename_managed(&from, &to), exists);
        assert!(card.has(TETRIS));
        fs::remove_file(root.path().join(to.as_str())).unwrap();
        card.rename_managed(&from, &to).unwrap();
        assert!(!card.has(TETRIS));
        assert_eq!(
            fs::read(root.path().join(to.as_str())).unwrap(),
            b"the game"
        );

        let (back, saved) = (to, from);
        test_json::write_text(&root.path().join(back.save("sav")), "progress");
        assert_eq!(
            card.move_save(&back, &saved, "rtc"),
            Ok(SaveMove::NothingToMove)
        );
        test_json::write_text(&root.path().join(saved.save("sav")), "other progress");
        assert_eq!(card.move_save(&back, &saved, "sav"), Ok(SaveMove::InTheWay));
        fs::remove_file(root.path().join(saved.save("sav"))).unwrap();
        assert_eq!(card.move_save(&back, &saved, "sav"), Ok(SaveMove::Moved));
        let moved = fs::read_to_string(root.path().join(saved.save("sav"))).unwrap();
        assert_eq!(moved, "progress");
        assert!(!card.has(&back.save("sav")));
        assert_eq!(
            card.move_save(&back, &saved, "sav"),
            Ok(SaveMove::NewNameTaken)
        );
        // Only the game's extension changes, so its save keeps its name.
        let gbc = AssetPath::new("Assets/gb/common/Tetris (World).gbc").unwrap();
        assert_eq!(
            card.move_save(&saved, &gbc, "sav"),
            Ok(SaveMove::NothingToMove)
        );
        assert!(card.has(&saved.save("sav")));
    }

    #[test]
    fn a_managed_file_is_deleted_by_its_path_whatever_it_holds_now() {
        let root = test_card();
        let card = Card::new(root.path());
        card.write_game(TETRIS, &b"the game"[..], 8).unwrap();
        fs::write(root.path().join(TETRIS), b"a patched game").unwrap();
        assert_eq!(card.delete_managed(TETRIS), Ok(Deletion::Deleted));
        assert!(!card.has(TETRIS));
        assert_eq!(card.delete_managed(TETRIS), Ok(Deletion::Gone));
    }

    #[test]
    fn leftover_copies_are_removed_from_every_folder_in_assets_and_saves_and_nothing_else() {
        let root = test_card();
        let card = Card::new(root.path());
        let assets = root.path().join(ASSETS);
        let parts = [
            assets.join("gb/common/Tetris (World).gb.romm-sync.part"),
            assets.join("ngpc/janisc.NGPC/boot0.rom.romm-sync.part"),
            root.path()
                .join("Saves/gb/common/Tetris (World).sav.romm-sync.part"),
        ];
        let kept = [
            assets.join("gb/common/Tetris (World).gb"),
            assets.join("gb/common/notes.part"),
            root.path().join("Saves/gb/common/Tetris (World).sav"),
            root.path().join("Platforms/gb.json.romm-sync.part"),
        ];
        for file in parts.iter().chain(&kept) {
            test_json::write_text(file, "x");
        }
        assert_eq!(card.remove_leftover_game_parts(), 3);
        assert!(parts.iter().all(|part| !part.exists()));
        assert!(kept.iter().all(|file| file.is_file()));
    }

    #[test]
    fn a_file_is_read_back_for_its_md5_only_when_its_size_matches() {
        let root = test_card();
        let card = Card::new(root.path());
        card.write_game(TETRIS, &b"the game"[..], 8).unwrap();
        let md5 = card.md5_if_size(TETRIS, 8).unwrap();
        assert_eq!(md5, Some(hash::md5(b"the game")));
        assert_eq!(card.md5_if_size(TETRIS, 9), Ok(None));
        assert_eq!(card.md5_if_size("Assets/gb/common", 8), Ok(None));
        let missing = card.md5_if_size("Assets/gb/common/Pong.gb", 8);
        assert_eq!(missing, Err(FileError::Io(IoProblem::NotFound)));
    }

    #[test]
    fn a_games_save_is_read_for_its_md5() {
        let root = test_card();
        let card = Card::new(root.path());
        let tetris = AssetPath::new(TETRIS).unwrap();
        let save = root.path().join("Saves/gb/common/Tetris (World).sav");
        assert_eq!(card.read_save(&tetris), Ok(AtSavePath::Missing));
        test_json::write_text(&save, "progress");
        let md5 = hash::md5(b"progress");
        assert_eq!(card.read_save(&tetris), Ok(AtSavePath::File { md5 }));
        // A core may write an empty save, which is a save all the same.
        fs::write(&save, b"").unwrap();
        let md5 = hash::md5(b"");
        assert_eq!(card.read_save(&tetris), Ok(AtSavePath::File { md5 }));
        fs::remove_file(&save).unwrap();
        fs::create_dir(&save).unwrap();
        assert_eq!(card.read_save(&tetris), Ok(AtSavePath::NotAFile));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_a_games_save_path_is_never_read() {
        let root = test_card();
        let card = Card::new(root.path());
        let save = root.path().join("Saves/gb/common/Tetris (World).sav");
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(root.path().join("romm-sync/device.json"), &save).unwrap();
        let found = card.read_save(&AssetPath::new(TETRIS).unwrap());
        assert_eq!(found, Ok(AtSavePath::NotAFile));
    }

    #[cfg(unix)]
    #[test]
    fn a_save_that_cant_be_read_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let root = test_card();
        let card = Card::new(root.path());
        let save = root.path().join("Saves/gb/common/Tetris (World).sav");
        test_json::write_text(&save, "progress");
        fs::set_permissions(&save, fs::Permissions::from_mode(0o000)).unwrap();
        let found = card.read_save(&AssetPath::new(TETRIS).unwrap());
        fs::set_permissions(&save, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(found, Err(FileError::Io(IoProblem::NotAllowed)));
    }

    #[cfg(unix)]
    #[test]
    fn a_save_is_never_moved_when_its_folder_cant_be_looked_in() {
        use std::os::unix::fs::PermissionsExt;
        let root = test_card();
        let card = Card::new(root.path());
        let folder = root.path().join("Saves/gb/common");
        test_json::write_text(&folder.join("Tetris.sav"), "progress");
        let (from, to) = (
            AssetPath::new("Assets/gb/common/Tetris.gb").unwrap(),
            AssetPath::new(TETRIS).unwrap(),
        );
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        let moved = card.move_save(&from, &to, "sav");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(moved, Err(FileError::Io(IoProblem::NotAllowed)));
        assert!(card.has("Saves/gb/common/Tetris.sav"));
    }

    #[cfg(unix)]
    #[test]
    fn a_managed_file_that_cant_be_deleted_is_reported_and_kept() {
        use std::os::unix::fs::PermissionsExt;
        let root = test_card();
        let card = Card::new(root.path());
        card.write_game(TETRIS, &b"the game"[..], 8).unwrap();
        let folder = root.path().join("Assets/gb/common");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let deleted = card.delete_managed(TETRIS);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(deleted, Err(FileError::Io(IoProblem::NotAllowed)));
        assert!(card.has(TETRIS));
    }

    #[test]
    fn unlisted_zips_are_looked_inside_only_when_server_json_says_true() {
        let root = test_card();
        let card = Card::new(root.path());
        assert_eq!(card.setting(Setting::UnlistedZips), Ok(false));
        test_json::write(&server_file(&root), &json!({"unzip_unlisted_zips": true}));
        assert_eq!(card.setting(Setting::UnlistedZips), Ok(true));
        test_json::write(&server_file(&root), &json!({"unzip_unlisted_zips": "yes"}));
        assert_eq!(card.setting(Setting::UnlistedZips), Ok(false));
    }

    #[test]
    fn deleting_server_json_keeps_the_pocket_id() {
        let root = test_card();
        let card = Card::new(root.path());
        let id = card.pocket_id().unwrap();
        card.save_sign_in(&test_sign_in("rmm_k")).unwrap();
        card.delete_server_file().unwrap();
        assert!(!server_file(&root).exists());
        assert_eq!(card.pocket_id().unwrap(), id);
        // Already gone.
        assert_eq!(card.delete_server_file(), Ok(()));
    }

    #[test]
    fn a_server_json_that_cant_be_deleted_is_reported() {
        let root = test_card();
        // A folder can't be deleted as a file.
        fs::create_dir_all(server_file(&root)).unwrap();
        assert!(Card::new(root.path()).delete_server_file().is_err());
    }

    /// What a file that's only `{` gives.
    fn ends_early() -> FileError {
        at(FormatProblem::EndsEarly, 1, 1)
    }

    fn at(problem: FormatProblem, line: usize, column: usize) -> FileError {
        FileError::Format {
            problem,
            line,
            column,
        }
    }

    // A value in the file could be a token, and errors go to the log.
    #[test]
    fn errors_say_where_the_problem_is_not_what_the_file_holds() {
        let root = test_card();
        let card = Card::new(root.path());
        let id = "6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71";
        for (device_file_text, expected) in [
            (
                format!(r#"{{"schema": "x", "pocket_id": "{id}"}}"#),
                at(FormatProblem::BadValue("schema".into()), 1, 14),
            ),
            (
                r#"{"schema": 1}"#.to_string(),
                at(FormatProblem::Missing("pocket_id".into()), 1, 13),
            ),
            ("{".to_string(), ends_early()),
        ] {
            test_json::write_text(&device_file(&root), &device_file_text);
            let error = card.pocket_id().unwrap_err();
            assert_eq!(
                error,
                PocketIdError::Mismatch(expected),
                "{device_file_text}"
            );
        }

        test_json::write_text(&server_file(&root), r#""rmm_secret123""#);
        let error = card.server_host().unwrap_err();
        assert_eq!(error, at(FormatProblem::NotObject, 1, 15));
        test_json::write_text(&server_file(&root), r#"{"api_key": "rmm_secret123",}"#);
        let error = card.server_host().unwrap_err();
        assert_eq!(error, at(FormatProblem::NotJson, 1, 29));
        assert!(!format!("{error:?}").contains("rmm_"), "{error:?}");
    }

    #[test]
    fn io_errors_are_sorted_into_what_the_user_can_do_about_them() {
        for (error, problem) in [
            (ErrorKind::NotFound.into(), IoProblem::NotFound),
            (ErrorKind::PermissionDenied.into(), IoProblem::NotAllowed),
            (ErrorKind::StorageFull.into(), IoProblem::Full),
            (ErrorKind::ReadOnlyFilesystem.into(), IoProblem::ReadOnly),
            (
                io::Error::from_raw_os_error(1234),
                IoProblem::Other(Some(1234)),
            ),
            (io::Error::other("no number"), IoProblem::Other(None)),
        ] {
            let error: io::Error = error;
            assert_eq!(FileError::from(error), FileError::Io(problem));
        }
    }

    #[test]
    fn memories_are_backed_up_only_when_server_json_says_whose() {
        let root = test_card();
        let card = Card::new(root.path());
        assert_eq!(card.memories_setting(), Ok(MemoriesSetting::Off));
        for (value, backup) in [
            (json!("synced"), MemoriesSetting::SyncedGames),
            (json!("all"), MemoriesSetting::Everything),
            (json!("off"), MemoriesSetting::Off),
            (json!("some"), MemoriesSetting::Off),
            (json!(true), MemoriesSetting::Off),
        ] {
            test_json::write(&server_file(&root), &json!({"back_up_memories": value}));
            assert_eq!(card.memories_setting(), Ok(backup), "{value}");
        }
        for backup in MemoriesSetting::ALL {
            card.save_memories_setting(backup).unwrap();
            assert_eq!(card.memories_setting(), Ok(backup));
        }
    }

    #[test]
    fn system_saves_are_backed_up_over_the_last_unless_server_json_says_otherwise() {
        let root = test_card();
        let card = Card::new(root.path());
        assert_eq!(
            card.system_saves_setting(),
            Ok(SystemSavesSetting::Overwrite)
        );
        for (value, backup) in [
            (json!("overwrite"), SystemSavesSetting::Overwrite),
            (json!("new"), SystemSavesSetting::CreateNew),
            (json!("off"), SystemSavesSetting::Off),
            (json!("some"), SystemSavesSetting::Overwrite),
            (json!(false), SystemSavesSetting::Overwrite),
        ] {
            test_json::write(&server_file(&root), &json!({"back_up_system_saves": value}));
            assert_eq!(card.system_saves_setting(), Ok(backup), "{value}");
        }
        for backup in SystemSavesSetting::ALL {
            card.save_system_saves_setting(backup).unwrap();
            assert_eq!(card.system_saves_setting(), Ok(backup));
        }
    }

    #[test]
    fn a_missing_setting_has_its_usual_value_and_bios_files_and_saves_are_off_only_when_false() {
        let root = test_card();
        let card = Card::new(root.path());
        for setting in Setting::ALL {
            assert_eq!(card.setting(setting), Ok(setting.usual()), "{setting:?}");
        }
        for (value, copied) in [
            (json!(false), false),
            (json!(true), true),
            (json!("false"), true),
            (json!(0), true),
            (json!(null), true),
        ] {
            test_json::write(&server_file(&root), &json!({"copy_bios_files": value}));
            assert_eq!(card.setting(Setting::BiosFiles), Ok(copied), "{value}");
            test_json::write(&server_file(&root), &json!({"sync_saves": value}));
            assert_eq!(card.setting(Setting::Saves), Ok(copied), "{value}");
        }
    }

    #[test]
    fn the_pocket_collection_is_read_from_server_json_when_it_has_an_id() {
        let root = test_card();
        let card = Card::new(root.path());
        assert_eq!(card.pocket_collection(), Ok(None));
        let favourites = PocketCollection {
            id: 3,
            name: "Favourites".into(),
        };
        for (collection, read) in [
            (
                json!({"id": 3, "name": "Favourites"}),
                Some(favourites.clone()),
            ),
            (
                json!({"id": 3}),
                Some(PocketCollection {
                    id: 3,
                    name: "".into(),
                }),
            ),
            (json!({"name": "Favourites"}), None),
            (json!({"id": "3", "name": "Favourites"}), None),
            (json!(3), None),
            (json!(null), None),
        ] {
            test_json::write(&server_file(&root), &json!({"collection": collection}));
            assert_eq!(card.pocket_collection(), Ok(read), "{collection}");
        }
    }

    #[test]
    fn the_pocket_collection_is_saved_and_forgotten_keeping_the_rest_of_server_json() {
        let root = test_card();
        let card = Card::new(root.path());
        let by_hand = json!({"host": "https://romm.example.com", "api_key": "rmm_x", "mine": 1});
        test_json::write(&server_file(&root), &by_hand);
        let favourites = PocketCollection {
            id: 3,
            name: "Favourites".into(),
        };
        card.save_pocket_collection(&favourites).unwrap();
        assert_eq!(
            test_json::read(&server_file(&root)),
            json!({
                "schema": 1,
                "host": "https://romm.example.com",
                "api_key": "rmm_x",
                "mine": 1,
                "collection": {"id": 3, "name": "Favourites"}
            })
        );
        assert_eq!(card.pocket_collection(), Ok(Some(favourites)));
        card.forget_pocket_collection().unwrap();
        let server = test_json::read(&server_file(&root));
        assert!(server["collection"].is_null(), "{server}");
        assert_eq!(server["api_key"], "rmm_x");
    }

    #[test]
    fn a_renamed_pocket_collection_keeps_its_other_fields_and_another_starts_afresh() {
        let root = test_card();
        let card = Card::new(root.path());
        let by_hand = json!({"collection": {"id": 7, "name": "Analogue Pocket", "note": "mine"}});
        test_json::write(&server_file(&root), &by_hand);
        let renamed = PocketCollection {
            id: 7,
            name: "Pocket games".into(),
        };
        card.save_pocket_collection(&renamed).unwrap();
        let server = test_json::read(&server_file(&root));
        let kept = json!({"id": 7, "name": "Pocket games", "note": "mine"});
        assert_eq!(server["collection"], kept);
        let another = PocketCollection {
            id: 3,
            name: "Favourites".into(),
        };
        card.save_pocket_collection(&another).unwrap();
        let server = test_json::read(&server_file(&root));
        assert_eq!(server["collection"], json!({"id": 3, "name": "Favourites"}));
    }

    #[test]
    fn a_saved_setting_keeps_the_rest_of_server_json() {
        let root = test_card();
        let card = Card::new(root.path());
        let by_hand = json!({"host": "https://romm.example.com", "api_key": "rmm_x", "mine": [1]});
        test_json::write(&server_file(&root), &by_hand);
        card.save_setting(Setting::BiosFiles, false).unwrap();
        card.save_setting(Setting::GamesWithoutCore, true).unwrap();
        assert_eq!(
            test_json::read(&server_file(&root)),
            json!({
                "schema": 1,
                "host": "https://romm.example.com",
                "api_key": "rmm_x",
                "mine": [1],
                "copy_bios_files": false,
                "copy_games_without_core": true
            })
        );
        assert_eq!(card.setting(Setting::BiosFiles), Ok(false));
    }
}
