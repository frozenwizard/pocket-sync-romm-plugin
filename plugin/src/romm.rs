//! Talking to the RomM server. See Architecture.md, section 8, and docs/research/romm-api.md.

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "SYS step 4, syncing system saves, calls RomM's memory cards"
    )
)]
pub mod memory_cards;
pub mod pairing;
pub mod snapshots;
pub mod states;

use std::fmt;

use extism_pdk::json;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use url::Url;

use crate::hash::Fingerprint;
use crate::platforms;
use crate::pocket_sync::{PocketSync, Request, Response};

/// The URL RomM's paths join onto, made by `base_url`. It ends in `/`, so a server under a sub-path
/// such as `https://example.com/romm` works.
#[derive(Debug, PartialEq)]
pub struct BaseUrl(Url);

impl BaseUrl {
    /// The URL of the API endpoint at `segments` under `api/`, each escaped as one path segment, so
    /// a value from the card can't change which endpoint is called.
    fn api(&self, segments: &[&str]) -> String {
        self.api_with_query(segments, &[])
    }

    /// `api`'s URL with `query` added, each name and value escaped.
    fn api_with_query(&self, segments: &[&str], query: &[(&str, &str)]) -> String {
        let mut url = self.0.clone();
        url.path_segments_mut()
            .expect("an http URL has a path")
            .pop_if_empty()
            .push("api")
            .extend(segments);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        url.into()
    }

    /// The URL of the web page at `path`, as RomM gives it (`/pair/device?…`), under the server's
    /// sub-path. `None` if the result isn't a URL. It always starts with the base URL, so the page
    /// is on the user's server, whatever `path` holds.
    fn page(&self, path: &str) -> Option<String> {
        let page = format!("{}{}", self.0.as_str(), path.trim_start_matches('/'));
        let url = Url::parse(&page).ok()?;
        Some(url.into())
    }
}

/// The sign-in RomM gave the Pocket when it paired: a token for the API, bound to the Pocket's
/// RomM device, and that device's ID.
#[derive(PartialEq)]
pub struct SignIn {
    api_key: String,
    device_id: String,
}

impl SignIn {
    /// The sign-in with token `api_key` for device `device_id`. `None` unless both are there, and
    /// the token is one Extism can send: a token with a space or a line break in it would end the
    /// call.
    pub fn new(api_key: String, device_id: String) -> Option<SignIn> {
        let sendable = !api_key.is_empty() && api_key.chars().all(|c| c.is_ascii_graphic());
        (sendable && !device_id.is_empty()).then_some(SignIn { api_key, device_id })
    }

    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }
}

// Leaves the token out, so a debug print can't put it in a log (Architecture §13, rule 9).
impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("SignIn")
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

/// Why a request to RomM didn't get an answer the plugin can use.
#[derive(Debug, PartialEq)]
pub enum RequestError {
    /// The request failed without a response. A refused connection or a bad certificate ends the
    /// call instead, so this is rare. Extism's reason isn't kept: it can't be translated.
    NoResponse,
    /// RomM answered with a status or a body the plugin didn't expect. Holds the HTTP status.
    Unexpected(u16),
}

/// Why connecting to RomM failed.
#[derive(Debug, PartialEq)]
pub enum ConnectError {
    Request(RequestError),
    /// Something answered, but not as RomM does. Holds the HTTP status.
    NotRomm(u16),
    /// RomM is older than `MINIMUM_VERSION`. Holds its version.
    TooOld(String),
}

/// What RomM made of the sign-in saved on the card.
#[derive(Debug, PartialEq)]
pub enum SignInCheck {
    /// RomM accepts the token. `user` is the RomM user it acts as, who owns the Pocket's device and
    /// the collections it may mirror: `None` when pairing didn't grant `devices.read`, so RomM
    /// won't say.
    Accepted { user: Option<u64> },
    /// RomM doesn't accept the token (expired, revoked, its device deleted, or from another
    /// server), or the device ID isn't the token's.
    Rejected,
}

/// Why RomM didn't delete the Pocket's device.
#[derive(Debug, PartialEq)]
pub enum DeleteDeviceError {
    /// RomM doesn't accept the token (revoked, expired, from another server, or its device already
    /// deleted), so it can't say whether the device is there.
    Rejected,
    /// The token works, but pairing didn't grant `devices.write`.
    NotAllowed,
    /// The token works, but the device ID isn't its device.
    NoDevice,
    Request(RequestError),
}

impl From<RequestError> for DeleteDeviceError {
    fn from(error: RequestError) -> Self {
        DeleteDeviceError::Request(error)
    }
}

/// Why RomM didn't give the collections, games, firmware, systems, file or saves asked for, or take a
/// save.
#[derive(Debug, PartialEq)]
pub enum ListError {
    /// RomM doesn't accept the token (expired, revoked, its device deleted, or from another
    /// server).
    Rejected,
    /// The token works, but pairing didn't grant the permission asked for: `collections.read`,
    /// `roms.read`, `firmware.read`, `platforms.read`, or for saves `assets.read` or
    /// `assets.write`.
    NotAllowed,
    Request(RequestError),
}

impl From<RequestError> for ListError {
    fn from(error: RequestError) -> Self {
        ListError::Request(error)
    }
}

/// A regular collection in RomM: the user's own, or another user's public one. Keeps only what the
/// plugin reads.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Collection {
    pub id: u64,
    pub name: String,
    /// The RomM user it belongs to.
    #[serde(default)]
    pub user_id: Option<u64>,
    /// Whether every user can see it. Only its owner sees one that isn't.
    #[serde(default)]
    pub is_public: bool,
}

/// Why RomM didn't create a collection.
#[derive(Debug, PartialEq)]
pub enum CreateError {
    /// The user already has a collection with that name. RomM compares names without regard to
    /// capitals, as its database does.
    NameTaken,
    Refused(ListError),
}

impl From<RequestError> for CreateError {
    fn from(error: RequestError) -> Self {
        CreateError::Refused(error.into())
    }
}

/// The Pocket's device, as far as the plugin reads it.
#[derive(Deserialize)]
struct Device {
    /// The RomM user it belongs to. Its answer is still taken without one: the sign-in works.
    #[serde(default)]
    user_id: Option<u64>,
}

/// A game in a collection, with its files. Keeps only the fields syncing needs.
#[derive(Debug, Deserialize)]
pub struct Game {
    pub id: u64,
    /// `None` when RomM hasn't matched the game.
    pub name: Option<String>,
    /// RomM's system for it, such as `gba`.
    #[serde(rename = "platform_slug")]
    pub system: String,
    /// A game the user owns on a cartridge, with no file in RomM.
    pub is_physical: bool,
    /// RomM's last scan couldn't find its file, as when a share wasn't mounted. A later scan that
    /// finds it clears this.
    pub missing_from_fs: bool,
    /// The name of its file on RomM's disk, or of its folder when it's one.
    #[serde(default, deserialize_with = "non_empty")]
    pub fs_name: Option<String>,
    /// RomM's ID for its system. Two systems can have the same `system`, told apart by this.
    #[serde(default)]
    pub platform_id: Option<u64>,
    /// The name of its system's folder in RomM's library, which no other system has.
    #[serde(default, deserialize_with = "non_empty")]
    pub platform_fs_slug: Option<String>,
    /// It's a folder of several files, as a Neo Geo game in Darksoft's format is.
    #[serde(default)]
    pub has_multiple_files: bool,
    pub files: Vec<GameFile>,
}

impl Game {
    /// Its name for the log: RomM's, or `#<id>` when RomM hasn't matched it. A Neo Geo game's has
    /// its folder too, or its file when it's one file, since RomM gives clones the same name:
    /// `Super Baseball 2020 (2020bba)`, `Metal Slug 2 (mslug2.zip)`.
    pub fn log_name(&self) -> String {
        let name = self.name.clone().unwrap_or_else(|| format!("#{}", self.id));
        match &self.fs_name {
            Some(fs_name) if platforms::is_neo_geo(&self.system) => format!("{name} ({fs_name})"),
            _ => name,
        }
    }
}

/// One of a game's files.
#[derive(Debug, Deserialize)]
pub struct GameFile {
    pub id: u64,
    pub file_name: String,
    pub file_size_bytes: u64,
    /// `None` when RomM has no hash for the file.
    #[serde(default, deserialize_with = "non_empty")]
    pub md5_hash: Option<String>,
    /// `game`, `dlc`, `hack`, `manual`… RomM 5.5 gives every file one. `None` counts as the game
    /// (Architecture §9.2).
    pub category: Option<String>,
    /// Whether it's directly in its game's folder, not in one inside it.
    #[serde(default)]
    pub is_top_level: bool,
    /// The files inside, when it's an archive RomM listed the contents of (Architecture §9.2, step 4,
    /// says when it doesn't).
    pub archive_members: Option<Vec<ArchiveMember>>,
}

impl GameFile {
    /// Whether it may be the game itself rather than a manual, DLC, patch or other extra: the first
    /// filter of Architecture §9.2, before the extensions the core accepts. RomM categorises a file
    /// by the top folder it's in within a game's folder. A game that's a single file, a file at the
    /// top of a game's folder and one in a folder that isn't a category, such as `Extras/`, are all
    /// `game`. A patch (`.ips`, `.bps`…) is `patch` wherever it is.
    pub fn is_game(&self) -> bool {
        matches!(self.category.as_deref(), None | Some("game"))
    }
}

/// A file inside an archive.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ArchiveMember {
    pub name: String,
    pub size: u64,
    #[serde(default, deserialize_with = "non_empty")]
    pub md5_hash: Option<String>,
}

impl ArchiveMember {
    /// Its size and MD5, when RomM gives them.
    pub fn fingerprint(&self) -> Option<Fingerprint> {
        let md5 = self.md5_hash.clone()?;
        Some(Fingerprint {
            size: self.size,
            md5,
        })
    }
}

/// A firmware file in RomM, such as a BIOS file. Keeps only what the plugin reads.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Firmware {
    pub id: u64,
    /// RomM's ID for its system, which `systems` gives the name of.
    pub platform_id: u64,
    /// Its name as it was uploaded to RomM, which may not be the name a core gives it.
    pub file_name: String,
    pub file_size_bytes: u64,
    /// `None` when RomM has no hash for it, though RomM hashes every firmware file it scans.
    #[serde(default, deserialize_with = "non_empty")]
    pub md5_hash: Option<String>,
    #[serde(default, deserialize_with = "non_empty")]
    pub sha1_hash: Option<String>,
    /// RomM's last scan couldn't find its file, so it can't be downloaded.
    #[serde(default)]
    pub missing_from_fs: bool,
}

impl Firmware {
    /// Its size and MD5, when RomM has an MD5 for it.
    pub fn fingerprint(&self) -> Option<Fingerprint> {
        let md5 = self.md5_hash.clone()?;
        Some(Fingerprint {
            size: self.file_size_bytes,
            md5,
        })
    }
}

/// One of RomM's systems: its ID, and its name in the plugin's table, such as `gba`.
#[derive(Debug, Deserialize, PartialEq)]
pub struct System {
    pub id: u64,
    pub slug: String,
}

/// Reads a string RomM may leave out, as `None` when it's `""` as well as `null`: RomM stores `""`
/// for a hash it didn't compute (docs/research/romm-api.md, gotcha 11). `deserialize_with` stops
/// serde reading a missing field as `None`, so each field using this needs `#[serde(default)]` too.
fn non_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let string = Option::<String>::deserialize(deserializer)?;
    Ok(string.filter(|string| !string.is_empty()))
}

/// The `emulator` RomM records for the Pocket's saves and Memories: the `platform` the Pocket pairs
/// with (Architecture §8.1).
const EMULATOR: &str = "analogue-pocket";

/// How many games to ask for at once. Fewer than RomM allows, so a page with every game's files
/// stays well under the 50 MB Extism allows a response.
const GAMES_PER_PAGE: usize = 200;

/// One page of `GET /api/roms`.
#[derive(Deserialize)]
struct GamesPage {
    items: Vec<Game>,
}

/// `GET /api/heartbeat`, keeping only what the plugin reads.
#[derive(Deserialize)]
struct Heartbeat {
    #[serde(rename = "SYSTEM")]
    system: ServerInfo,
}

#[derive(Deserialize)]
struct ServerInfo {
    #[serde(rename = "VERSION")]
    version: String,
}

/// `GET /api/config`, keeping only what the plugin reads.
#[derive(Deserialize)]
struct Config {
    #[serde(rename = "SCAN_REGION_PRIORITY")]
    region_order: Vec<String>,
}

/// The URL RomM's paths join onto. `None` unless `host` is an `http://` or `https://` address with
/// a server and nothing after its path. It's checked with the URL parser Extism uses, because
/// Extism ends the call on an address it can't parse (and can't be asked to try `https://` then
/// `http://` either).
pub fn base_url(host: &str) -> Option<BaseUrl> {
    let url = Url::parse(host.trim()).ok()?;
    let usable = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|server| !server.is_empty())
        // A query or fragment would swallow the paths joined on, and a user name or password
        // would be sent to the server.
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    if !usable {
        return None;
    }
    let mut base = url;
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    Some(BaseUrl(base))
}

/// Sends `request`, failing with `NoResponse` when no response arrives.
fn send(pocket_sync: &mut impl PocketSync, request: &Request) -> Result<Response, RequestError> {
    pocket_sync.send(request).ok_or(RequestError::NoResponse)
}

/// Reads `response`'s JSON body, failing with `Unexpected` when it isn't the shape expected.
fn parse<T: DeserializeOwned>(response: &Response) -> Result<T, RequestError> {
    json::from_slice(&response.body).map_err(|_| RequestError::Unexpected(response.status))
}

/// The oldest RomM the plugin works with, as major and minor version: 5.5 brought RomM's save
/// channels and snapshots, which save sync uses.
const MINIMUM_VERSION: (u32, u32) = (5, 5);

/// `MINIMUM_VERSION` as RomM writes a version, such as `5.5`, for the log.
pub fn minimum_version() -> String {
    let (major, minor) = MINIMUM_VERSION;
    format!("{major}.{minor}")
}

/// Checks the server at `base` is RomM `MINIMUM_VERSION` or newer, and returns its version.
pub fn connect(pocket_sync: &mut impl PocketSync, base: &BaseUrl) -> Result<String, ConnectError> {
    let request = Request::get(base.api(&["heartbeat"]));
    let response = send(pocket_sync, &request).map_err(ConnectError::Request)?;
    if response.status != 200 {
        return Err(ConnectError::NotRomm(response.status));
    }
    let heartbeat: Heartbeat =
        parse(&response).map_err(|_| ConnectError::NotRomm(response.status))?;
    let version = heartbeat.system.version;
    if is_supported(&version) {
        Ok(version)
    } else {
        Err(ConnectError::TooOld(version))
    }
}

/// Whether RomM `version`, such as `5.5.0`, is [`MINIMUM_VERSION`] or newer. A development build
/// counts as new.
fn is_supported(version: &str) -> bool {
    if version == "development" {
        return true;
    }
    let mut numbers = version.split('.').map(|part| part.parse::<u32>());
    match (numbers.next(), numbers.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= MINIMUM_VERSION,
        _ => false,
    }
}

/// Asks RomM whether it still accepts `sign_in`, and whose it is, by reading the Pocket's device
/// with it.
pub fn check_sign_in(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
) -> Result<SignInCheck, RequestError> {
    let request =
        Request::get(base.api(&["devices", sign_in.device_id()])).with_bearer(sign_in.api_key());
    let response = send(pocket_sync, &request)?;
    match response.status {
        // Accepted however the device reads: only its user is lost when it can't be read.
        200 => {
            let device = parse::<Device>(&response).ok();
            let user = device.and_then(|device| device.user_id);
            Ok(SignInCheck::Accepted { user })
        }
        // The token works, but pairing didn't grant `devices.read`.
        403 => Ok(SignInCheck::Accepted { user: None }),
        // RomM hides another device's ID from a token bound to one device as a 404.
        401 | 404 => Ok(SignInCheck::Rejected),
        status => Err(RequestError::Unexpected(status)),
    }
}

/// Deletes the Pocket's device in RomM with `sign_in`. RomM deletes the device's tokens with it, so
/// `sign_in` stops working too.
pub fn delete_device(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
) -> Result<(), DeleteDeviceError> {
    let request =
        Request::delete(base.api(&["devices", sign_in.device_id()])).with_bearer(sign_in.api_key());
    let response = send(pocket_sync, &request)?;
    match response.status {
        // RomM answers 204.
        200..=299 => Ok(()),
        401 => Err(DeleteDeviceError::Rejected),
        403 => Err(DeleteDeviceError::NotAllowed),
        404 => Err(DeleteDeviceError::NoDevice),
        status => Err(RequestError::Unexpected(status).into()),
    }
}

/// The regular collections `sign_in`'s user can see: their own, and other users' public ones.
pub fn collections(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
) -> Result<Vec<Collection>, ListError> {
    let request = Request::get(base.api(&["collections"])).with_bearer(sign_in.api_key());
    get_list(pocket_sync, &request)
}

/// Collection `id`, or `None` when `sign_in`'s user can't see it, as when it was deleted.
pub fn collection(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    id: u64,
) -> Result<Option<Collection>, ListError> {
    let id = id.to_string();
    let request = Request::get(base.api(&["collections", &id])).with_bearer(sign_in.api_key());
    match get_list(pocket_sync, &request) {
        Err(ListError::Request(RequestError::Unexpected(404))) => Ok(None),
        read => read.map(Some),
    }
}

/// Creates a private collection named `name` for `sign_in`'s user, and returns it.
pub fn create_collection(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    name: &str,
) -> Result<Collection, CreateError> {
    let query = [("is_public", "false"), ("is_favorite", "false")];
    let url = base.api_with_query(&["collections"], &query);
    let request = Request::post_form(url, &[("name", name)]).with_bearer(sign_in.api_key());
    let response = send(pocket_sync, &request)?;
    match response.status {
        200..=299 => Ok(parse(&response)?),
        401 => Err(CreateError::Refused(ListError::Rejected)),
        403 => Err(CreateError::Refused(ListError::NotAllowed)),
        409 => Err(CreateError::NameTaken),
        status => Err(RequestError::Unexpected(status).into()),
    }
}

/// The RomM user `sign_in` acts as: the user of the Pocket's device, which owns the collections
/// the Pocket may mirror. `None` when pairing didn't grant `devices.read`.
pub fn signed_in_user(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
) -> Result<Option<u64>, ListError> {
    match check_sign_in(pocket_sync, base, sign_in)? {
        SignInCheck::Accepted { user } => Ok(user),
        SignInCheck::Rejected => Err(ListError::Rejected),
    }
}

/// RomM's region order, `scan.priority.region` in its `config.yml`, most wanted first, such as
/// `us, wor, ss, eu, jp`. Anyone can read it, so it's asked for without the sign-in.
pub fn region_order(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
) -> Result<Vec<String>, RequestError> {
    let response = send(pocket_sync, &Request::get(base.api(&["config"])))?;
    if response.status != 200 {
        return Err(RequestError::Unexpected(response.status));
    }
    let config: Config = parse(&response)?;
    Ok(config.region_order)
}

/// Every game in collection `collection_id`, with its files, a page at a time.
pub fn collection_games(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    collection_id: u64,
) -> Result<Vec<Game>, ListError> {
    let collection_id = collection_id.to_string();
    let collection = [("collection_id", collection_id.as_str())];
    games(pocket_sync, base, sign_in, &collection)
}

/// The games on RomM's systems `system_ids` that `term` finds, with their files. RomM looks for each
/// of its words in a game's name, its file's name and its other names (RomM 5.5.2,
/// `_build_name_conditions`).
pub fn search_games(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    system_ids: &[u64],
    term: &str,
) -> Result<Vec<Game>, ListError> {
    let system_ids: Vec<String> = system_ids.iter().map(u64::to_string).collect();
    let on_systems = system_ids.iter().map(|id| ("platform_ids", id.as_str()));
    let filters: Vec<_> = on_systems.chain([("search_term", term)]).collect();
    games(pocket_sync, base, sign_in, &filters)
}

/// Every game `filters`, parameters of `GET /api/roms`, let through, with its files, a page at a
/// time.
fn games(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    filters: &[(&str, &str)],
) -> Result<Vec<Game>, ListError> {
    let limit = GAMES_PER_PAGE.to_string();
    let mut games = Vec::new();
    loop {
        let offset = games.len().to_string();
        let mut query = filters.to_vec();
        query.extend([
            ("with_files", "true"),
            // RomM adds these unless told not to, and the ID index scans every game on each page.
            ("with_provider_metadata", "false"),
            ("with_char_index", "false"),
            ("with_filter_values", "false"),
            ("with_rom_id_index", "false"),
            // In a fixed order, so no game moves between pages.
            ("order_by", "id"),
            ("order_dir", "asc"),
            ("limit", limit.as_str()),
            ("offset", offset.as_str()),
        ]);
        let request =
            Request::get(base.api_with_query(&["roms"], &query)).with_bearer(sign_in.api_key());
        let page: GamesPage = get_list(pocket_sync, &request)?;
        let last_page = page.items.len() < GAMES_PER_PAGE;
        games.extend(page.items);
        if last_page {
            return Ok(games);
        }
    }
}

/// A file to download from RomM in pieces: one of a game's files, or a firmware file. Made by
/// `game_file` and `firmware_file`, downloaded with `download_piece`.
pub struct Download(Request);

/// File `file_id` of game `game_id`, named `file_name`. Asked for with its own ID alone, RomM's
/// nginx serves the file itself, so `Range` works (docs/research/romm-api.md, Game files).
pub fn game_file(
    base: &BaseUrl,
    sign_in: &SignIn,
    game_id: u64,
    file_id: u64,
    file_name: &str,
) -> Download {
    let game_id = game_id.to_string();
    let file_ids = file_id.to_string();
    let url = base.api_with_query(
        &["roms", &game_id, "content", file_name],
        &[("file_ids", &file_ids)],
    );
    Download(Request::get(url).with_bearer(sign_in.api_key()))
}

/// Every firmware file in RomM that `sign_in`'s user can see, on every system.
pub fn firmware(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
) -> Result<Vec<Firmware>, ListError> {
    let request = Request::get(base.api(&["firmware"])).with_bearer(sign_in.api_key());
    get_list(pocket_sync, &request)
}

/// RomM's systems, which say which system each firmware file is for.
pub fn systems(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
) -> Result<Vec<System>, ListError> {
    let request = Request::get(base.api(&["platforms"])).with_bearer(sign_in.api_key());
    get_list(pocket_sync, &request)
}

/// Firmware file `firmware`.
pub fn firmware_file(base: &BaseUrl, sign_in: &SignIn, firmware: &Firmware) -> Download {
    let id = firmware.id.to_string();
    let url = base.api(&["firmware", &id, "content", &firmware.file_name]);
    Download(Request::get(url).with_bearer(sign_in.api_key()))
}

/// What RomM sent for a piece of a file.
#[derive(Debug, PartialEq)]
pub enum Piece {
    /// The bytes asked for, or fewer when the file ends first: `206`.
    Part(Vec<u8>),
    /// The whole file, from a server that doesn't serve pieces: `200`.
    Whole(Vec<u8>),
    /// Nothing: the file ends before the first byte asked for: `416`.
    PastEnd,
    /// RomM has no such file, as when it changed after the game list was read: `404`.
    Gone,
}

/// The `length` bytes, at least 1, of `download`'s file from byte `start`, asked for with `Range`.
/// Extism limits a response to 50 MB, so `length` must be under that. A server that doesn't serve
/// pieces sends the whole file, which must be under it too, or the call ends.
pub fn download_piece(
    pocket_sync: &mut impl PocketSync,
    download: &Download,
    start: u64,
    length: u64,
) -> Result<Piece, ListError> {
    let mut request = download.0.clone();
    // `Range` counts bytes from 0, and names the last one.
    let last = start + length - 1;
    request
        .headers
        .push(("Range", format!("bytes={start}-{last}")));
    let response = send(pocket_sync, &request)?;
    match response.status {
        206 => Ok(Piece::Part(response.body)),
        200 => Ok(Piece::Whole(response.body)),
        401 => Err(ListError::Rejected),
        403 => Err(ListError::NotAllowed),
        404 => Ok(Piece::Gone),
        416 => Ok(Piece::PastEnd),
        status => Err(RequestError::Unexpected(status).into()),
    }
}

/// Sends `request` and reads its JSON body: a list, or one item, such as a collection.
fn get_list<T: DeserializeOwned>(
    pocket_sync: &mut impl PocketSync,
    request: &Request,
) -> Result<T, ListError> {
    let response = send(pocket_sync, request)?;
    match response.status {
        200 => Ok(parse(&response)?),
        status => Err(refused(status)),
    }
}

/// Why RomM refused a request, from an answer's `status` that isn't one the call expects.
fn refused(status: u16) -> ListError {
    match status {
        401 => ListError::Rejected,
        403 => ListError::NotAllowed,
        status => RequestError::Unexpected(status).into(),
    }
}

/// The sign-in with token `api_key` for device `c1a2`.
#[cfg(test)]
pub fn test_sign_in(api_key: &str) -> SignIn {
    SignIn::new(api_key.into(), "c1a2".into()).unwrap()
}

/// RomM's error body, `{"detail": …}`.
#[cfg(test)]
pub fn test_error_response(detail: &str) -> String {
    json::json!({ "detail": detail }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pocket_sync::FakePocketSync;

    fn base(host: &str) -> BaseUrl {
        base_url(host).unwrap()
    }

    #[test]
    fn a_host_gets_a_slash_for_paths_to_join_onto() {
        let cases = [
            ("https://romm.example.com", "https://romm.example.com/"),
            (" http://192.168.1.5:8080/ ", "http://192.168.1.5:8080/"),
            ("https://example.com/romm", "https://example.com/romm/"),
            ("http://192.168.1.5", "http://192.168.1.5/"),
            ("http://[::1]:8080", "http://[::1]:8080/"),
            (
                "https://romm.example.com:8443/romm",
                "https://romm.example.com:8443/romm/",
            ),
            // Written the way Extism will read it.
            ("HTTPS://Romm.Example.com", "https://romm.example.com/"),
            ("https://romm.example.com:443", "https://romm.example.com/"),
        ];
        for (host, expected) in cases {
            assert_eq!(
                base_url(host).map(|base| String::from(base.0)).as_deref(),
                Some(expected),
                "{host}"
            );
        }
    }

    #[test]
    fn a_host_needs_http_or_https_and_a_server() {
        for host in [
            "romm.example.com",
            "ftp://x",
            "https://",
            "https://a b",
            "localhost:8080",
            "",
        ] {
            assert_eq!(base_url(host), None, "{host}");
        }
    }

    // Each would end the call (Extism can't parse it) or send the heartbeat somewhere else.
    #[test]
    fn a_host_must_be_an_address_extism_can_request() {
        for host in [
            "https://:8080",
            "https://romm.example.com:84a3",
            "https://romm.example.com:+80",
            "https://romm.example.com:70000",
            "https://[::1",
            "https://::1",
            "https://[nope]",
            "https://999.1.1.1",
            "https://user@romm.example.com",
            "https://romm.example.com?x",
            "https://romm.example.com/#x",
            "https://romm%20example.com",
            "https://romm.example.com\u{200E}",
            "https://xn--a.com",
            "https://foo.0x1",
            "https://romm.1.",
        ] {
            assert_eq!(base_url(host), None, "{host}");
        }
    }

    #[test]
    fn api_paths_join_onto_the_servers_path() {
        let base = base("https://example.com/romm");
        assert_eq!(
            base.api(&["auth", "device", "init"]),
            "https://example.com/romm/api/auth/device/init"
        );
        assert_eq!(
            base.api(&["devices", "a/b?c#d"]),
            "https://example.com/romm/api/devices/a%2Fb%3Fc%23d"
        );
    }

    #[test]
    fn pages_stay_on_the_server() {
        let base = base("https://example.com/romm");
        for (path, expected) in [
            (
                "/pair/device?user_code=FDF64KC5",
                "https://example.com/romm/pair/device?user_code=FDF64KC5",
            ),
            (
                "//evil.example/x",
                "https://example.com/romm/evil.example/x",
            ),
            (
                "javascript:alert(1)",
                "https://example.com/romm/javascript:alert(1)",
            ),
            ("/a b", "https://example.com/romm/a%20b"),
        ] {
            assert_eq!(base.page(path).as_deref(), Some(expected), "{path}");
        }
    }

    #[test]
    fn romm_5_5_or_newer_is_supported() {
        for version in ["5.5.0", "5.10.1", "6.0.0", "5.5.0-beta.1", "development"] {
            assert!(is_supported(version), "{version}");
        }
        for version in ["5.4.2", "5.3.9", "4.9", "5", "unknown", ""] {
            assert!(!is_supported(version), "{version}");
        }
    }

    #[test]
    fn the_minimum_version_is_written_as_romm_writes_versions() {
        assert_eq!(minimum_version(), "5.5");
        assert!(is_supported(&format!("{}.0", minimum_version())));
    }

    const HEARTBEAT: &str = "https://example.com/romm/api/heartbeat";

    fn connect_to(status: u16, body: &str) -> Result<String, ConnectError> {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", HEARTBEAT, status, body);
        connect(&mut pocket_sync, &base("https://example.com/romm"))
    }

    #[test]
    fn connecting_reads_the_version_from_the_heartbeat() {
        let body = r#"{"SYSTEM": {"VERSION": "5.5.0", "GIT_BRANCH": null}, "DEVICE_INSTALL": {}}"#;
        assert_eq!(connect_to(200, body), Ok("5.5.0".into()));
        let old = r#"{"SYSTEM": {"VERSION": "5.4.2"}}"#;
        assert_eq!(
            connect_to(200, old),
            Err(ConnectError::TooOld("5.4.2".into()))
        );
    }

    #[test]
    fn a_server_that_isnt_romm_is_refused() {
        assert_eq!(
            connect_to(404, "Not Found"),
            Err(ConnectError::NotRomm(404))
        );
        assert_eq!(connect_to(200, "<html>"), Err(ConnectError::NotRomm(200)));
        assert_eq!(connect_to(200, "{}"), Err(ConnectError::NotRomm(200)));
    }

    #[test]
    fn connecting_fails_without_a_response() {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.fail("GET", HEARTBEAT);
        assert_eq!(
            connect(&mut pocket_sync, &base("https://example.com/romm")),
            Err(ConnectError::Request(RequestError::NoResponse))
        );
    }

    const DEVICE: &str = "https://romm.example.com/api/devices/c1a2";

    fn check(status: u16, body: &str) -> Result<SignInCheck, RequestError> {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", DEVICE, status, body);
        check_sign_in(
            &mut pocket_sync,
            &base("https://romm.example.com"),
            &test_sign_in("rmm_secret"),
        )
    }

    #[test]
    fn the_sign_in_is_checked_by_reading_the_pockets_device() {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", DEVICE, 200, r#"{"id": "c1a2", "user_id": 1}"#);
        let sign_in = test_sign_in("rmm_secret");
        let checked = check_sign_in(
            &mut pocket_sync,
            &base("https://romm.example.com"),
            &sign_in,
        );
        assert_eq!(checked, Ok(SignInCheck::Accepted { user: Some(1) }));
        assert_eq!(
            pocket_sync.sent[0].headers,
            [("Authorization", "Bearer rmm_secret".to_string())]
        );
    }

    #[test]
    fn romm_accepts_or_rejects_the_sign_in() {
        let forbidden = test_error_response("Forbidden");
        let unknown = SignInCheck::Accepted { user: None };
        assert_eq!(check(403, &forbidden), Ok(unknown));
        // A device RomM Sync can't read is still the sign-in working.
        let no_user = Ok(SignInCheck::Accepted { user: None });
        assert_eq!(check(200, "{}"), no_user);
        assert_eq!(check(200, "not JSON"), no_user);
        assert_eq!(check(401, "{}"), Ok(SignInCheck::Rejected));
        assert_eq!(check(404, "{}"), Ok(SignInCheck::Rejected));
        assert_eq!(check(500, "oops"), Err(RequestError::Unexpected(500)));
    }

    fn delete(status: u16) -> (Result<(), DeleteDeviceError>, FakePocketSync) {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("DELETE", DEVICE, status, test_error_response("x"));
        let deleted = delete_device(
            &mut pocket_sync,
            &base("https://romm.example.com"),
            &test_sign_in("rmm_secret"),
        );
        (deleted, pocket_sync)
    }

    #[test]
    fn the_pockets_device_is_deleted_with_its_sign_in() {
        let (deleted, pocket_sync) = delete(204);
        assert_eq!(deleted, Ok(()));
        assert_eq!(pocket_sync.sent[0].method, "DELETE");
        assert_eq!(
            pocket_sync.sent[0].headers,
            [("Authorization", "Bearer rmm_secret".to_string())]
        );
    }

    #[test]
    fn romm_may_refuse_to_delete_the_device() {
        for (status, error) in [
            (401, DeleteDeviceError::Rejected),
            (403, DeleteDeviceError::NotAllowed),
            (404, DeleteDeviceError::NoDevice),
            (
                500,
                DeleteDeviceError::Request(RequestError::Unexpected(500)),
            ),
        ] {
            assert_eq!(delete(status).0, Err(error), "{status}");
        }
    }

    const COLLECTIONS: &str = "https://romm.example.com/api/collections";

    #[test]
    fn collections_are_read_with_the_sign_in() {
        let mut pocket_sync = FakePocketSync::default();
        let body = r#"[
            {"id": 3, "name": "Favourites", "is_public": false, "rom_ids": [1, 2]},
            {"id": 7, "name": "Analogue Pocket", "is_public": false, "rom_ids": []}
        ]"#;
        pocket_sync.respond("GET", COLLECTIONS, 200, body);
        let collections = collections(
            &mut pocket_sync,
            &base("https://romm.example.com"),
            &test_sign_in("rmm_secret"),
        )
        .unwrap();
        let read: Vec<_> = collections.iter().map(|c| (c.id, &*c.name)).collect();
        assert_eq!(read, [(3, "Favourites"), (7, "Analogue Pocket")]);
        assert_eq!(
            pocket_sync.sent[0].headers,
            [("Authorization", "Bearer rmm_secret".to_string())]
        );
    }

    #[test]
    fn romm_may_refuse_to_list() {
        for (status, error) in [
            (401, ListError::Rejected),
            (403, ListError::NotAllowed),
            (500, ListError::Request(RequestError::Unexpected(500))),
        ] {
            let mut pocket_sync = FakePocketSync::default();
            pocket_sync.respond("GET", COLLECTIONS, status, test_error_response("x"));
            let listed = collections(
                &mut pocket_sync,
                &base("https://romm.example.com"),
                &test_sign_in("rmm_secret"),
            );
            assert_eq!(listed.unwrap_err(), error, "{status}");
        }
    }

    /// The URL of the page of collection 7's games starting at `offset`.
    fn games_page(offset: usize) -> String {
        format!(
            "https://romm.example.com/api/roms?collection_id=7&with_files=true\
             &with_provider_metadata=false&with_char_index=false&with_filter_values=false\
             &with_rom_id_index=false&order_by=id&order_dir=asc&limit=200&offset={offset}"
        )
    }

    /// A page of games with IDs `ids`, each with one file, as RomM sends it.
    fn games_body(ids: impl Iterator<Item = u64>) -> String {
        let items: Vec<_> = ids
            .map(|id| {
                json::json!({
                    "id": id,
                    "name": format!("Game {id}"),
                    "platform_slug": "gb",
                    "is_physical": false,
                    "missing_from_fs": false,
                    "fs_name": format!("Game {id}.gb"),
                    "files": [{
                        "id": id * 10,
                        "file_name": format!("Game {id}.gb"),
                        "file_size_bytes": 32768,
                        "md5_hash": "8e2ab8b3ef6f2d1e8e2ab8b3ef6f2d1e",
                        "category": null,
                        "archive_members": null
                    }]
                })
            })
            .collect();
        json::json!({ "items": items, "total": null, "limit": 200, "offset": 0 }).to_string()
    }

    #[test]
    fn a_collections_games_are_read_a_page_at_a_time() {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", &games_page(0), 200, games_body(1..=200));
        pocket_sync.respond("GET", &games_page(200), 200, games_body(201..=201));
        let games = collection_games(
            &mut pocket_sync,
            &base("https://romm.example.com"),
            &test_sign_in("rmm_secret"),
            7,
        )
        .unwrap();
        assert_eq!(games.len(), 201);
        assert_eq!(pocket_sync.sent.len(), 2);
        let last = &games[200];
        assert_eq!((last.id, last.name.as_deref()), (201, Some("Game 201")));
        assert_eq!(last.files[0].file_name, "Game 201.gb");
        assert_eq!(last.files[0].file_size_bytes, 32768);
    }

    #[test]
    fn a_games_archive_members_are_read() {
        let mut pocket_sync = FakePocketSync::default();
        let body = r#"{"items": [{
            "id": 4, "name": null, "platform_slug": "gba", "is_physical": false, "missing_from_fs": true,
            "files": [{
                "id": 40, "file_name": "Game.zip", "file_size_bytes": 1000,
                "md5_hash": null, "category": "game",
                "archive_members": [{"name": "Game.gba", "size": 4194304, "crc_hash": "0a1b2c3d",
                                     "md5_hash": "1f2e3d4c5b6a79881f2e3d4c5b6a7988", "sha1_hash": null}]
            }]
        }]}"#;
        pocket_sync.respond("GET", &games_page(0), 200, body);
        let games = collection_games(
            &mut pocket_sync,
            &base("https://romm.example.com"),
            &test_sign_in("rmm_secret"),
            7,
        )
        .unwrap();
        let file = &games[0].files[0];
        assert_eq!(games[0].name, None);
        assert!(games[0].missing_from_fs && !games[0].is_physical);
        assert_eq!(file.category.as_deref(), Some("game"));
        let members = file.archive_members.as_ref().unwrap();
        assert_eq!((&*members[0].name, members[0].size), ("Game.gba", 4194304));
    }

    #[test]
    fn only_a_neo_geo_games_name_has_its_folder() {
        let game = |system: &str, name: Option<&str>| {
            let game = json::json!({
                "id": 7, "name": name, "platform_slug": system, "is_physical": false,
                "missing_from_fs": false, "fs_name": "2020bba", "has_multiple_files": true,
                "files": [
                    {"id": 1, "file_name": "prom", "file_size_bytes": 1, "is_top_level": true}
                ],
            });
            json::from_value::<Game>(game).unwrap()
        };
        let clone = game("neogeoaes", Some("Super Baseball 2020"));
        assert!(clone.has_multiple_files && clone.files[0].is_top_level);
        assert_eq!(clone.log_name(), "Super Baseball 2020 (2020bba)");
        assert_eq!(game("neogeomvs", None).log_name(), "#7 (2020bba)");
        assert_eq!(game("gba", Some("Game")).log_name(), "Game");
    }

    #[test]
    fn an_empty_or_missing_hash_is_no_hash() {
        // The file's `md5_hash`, read from `md5_hash`, or with no such field when it's `None`.
        let read = |md5_hash: Option<json::Value>| {
            let mut file = json::json!({"id": 1, "file_name": "Game.gb", "file_size_bytes": 0});
            if let Some(md5_hash) = md5_hash {
                file["md5_hash"] = md5_hash;
            }
            json::from_value::<GameFile>(file).unwrap().md5_hash
        };
        let hash = "8e2ab8b3ef6f2d1e8e2ab8b3ef6f2d1e";
        assert_eq!(read(Some(json::json!(hash))).as_deref(), Some(hash));
        assert_eq!(read(Some(json::json!(""))), None);
        assert_eq!(read(Some(json::Value::Null)), None);
        assert_eq!(read(None), None);

        let member = json::json!({"name": "Game.gba", "size": 0, "md5_hash": ""});
        let member = json::from_value::<ArchiveMember>(member).unwrap();
        assert_eq!(member.md5_hash, None);
    }

    const CONFIG: &str = "https://romm.example.com/api/config";

    #[test]
    fn the_region_order_is_read_from_romms_config_without_the_sign_in() {
        let mut pocket_sync = FakePocketSync::default();
        let body = r#"{"CONFIG_FILE_MOUNTED": true, "SCAN_REGION_PRIORITY": ["eu", "us"]}"#;
        pocket_sync.respond("GET", CONFIG, 200, body);
        let order = region_order(&mut pocket_sync, &base("https://romm.example.com"));
        assert_eq!(order, Ok(vec!["eu".to_string(), "us".into()]));
        assert_eq!(pocket_sync.sent[0].headers, []);
    }

    #[test]
    fn a_config_without_a_region_order_is_unexpected() {
        for (status, body) in [(200, "{}"), (500, "oops")] {
            let mut pocket_sync = FakePocketSync::default();
            pocket_sync.respond("GET", CONFIG, status, body);
            let order = region_order(&mut pocket_sync, &base("https://romm.example.com"));
            assert_eq!(order, Err(RequestError::Unexpected(status)), "{body}");
        }
    }

    const TETRIS_FILE: &str =
        "https://romm.example.com/api/roms/12/content/Tetris%20(World)%23%3F.gb?file_ids=31";

    /// Asks RomM, answering with `status` and `body`, for bytes 4 to 7 of Tetris's file.
    fn piece(status: u16, body: &str) -> (Result<Piece, ListError>, FakePocketSync) {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", TETRIS_FILE, status, body);
        let download = game_file(
            &base("https://romm.example.com"),
            &test_sign_in("rmm_secret"),
            12,
            31,
            "Tetris (World)#?.gb",
        );
        let piece = download_piece(&mut pocket_sync, &download, 4, 4);
        (piece, pocket_sync)
    }

    #[test]
    fn a_piece_of_a_games_file_is_asked_for_with_range_and_the_sign_in() {
        let (piece, pocket_sync) = piece(206, "me B");
        assert_eq!(piece, Ok(Piece::Part(b"me B".to_vec())));
        assert_eq!(
            pocket_sync.sent[0].headers,
            [
                ("Authorization", "Bearer rmm_secret".to_string()),
                ("Range", "bytes=4-7".to_string())
            ]
        );
    }

    #[test]
    fn romm_may_send_the_whole_file_or_refuse_a_piece() {
        for (status, answer) in [
            (200, Ok(Piece::Whole(b"{}".to_vec()))),
            (401, Err(ListError::Rejected)),
            (403, Err(ListError::NotAllowed)),
            (404, Ok(Piece::Gone)),
            (416, Ok(Piece::PastEnd)),
            (500, Err(ListError::Request(RequestError::Unexpected(500)))),
        ] {
            assert_eq!(piece(status, "{}").0, answer, "{status}");
        }
    }

    #[test]
    fn every_firmware_file_is_read_with_the_sign_in() {
        let mut pocket_sync = FakePocketSync::default();
        let body = r#"[{"id": 6, "platform_id": 3, "file_name": "dmg_boot.bin",
            "file_size_bytes": 256, "md5_hash": "32fbbd84168d3482956eb3c5051637f5",
            "sha1_hash": "4ed31ec6b0b175bb109c0eb5fd3d193da823339f", "crc_hash": "59c8598e",
            "is_verified": true, "full_path": "bios/gb/dmg_boot.bin"},
            {"id": 7, "platform_id": 3, "file_name": "x.bin", "file_size_bytes": 0,
             "md5_hash": "", "sha1_hash": null}]"#;
        let url = "https://romm.example.com/api/firmware";
        pocket_sync.respond("GET", url, 200, body);
        let base = base("https://romm.example.com");
        let firmware = firmware(&mut pocket_sync, &base, &test_sign_in("rmm_secret")).unwrap();
        assert_eq!(
            firmware[0],
            Firmware {
                id: 6,
                platform_id: 3,
                file_name: "dmg_boot.bin".into(),
                file_size_bytes: 256,
                md5_hash: Some("32fbbd84168d3482956eb3c5051637f5".into()),
                sha1_hash: Some("4ed31ec6b0b175bb109c0eb5fd3d193da823339f".into()),
                missing_from_fs: false,
            }
        );
        assert_eq!(
            (&firmware[1].md5_hash, &firmware[1].sha1_hash),
            (&None, &None)
        );
        assert_eq!(
            pocket_sync.sent[0].headers,
            [("Authorization", "Bearer rmm_secret".to_string())]
        );
    }

    #[test]
    fn romms_systems_are_read_with_the_sign_in() {
        let mut pocket_sync = FakePocketSync::default();
        let url = "https://romm.example.com/api/platforms";
        let body = r#"[{"id": 3, "slug": "gb", "fs_slug": "gb", "name": "Game Boy"}]"#;
        pocket_sync.respond("GET", url, 200, body);
        pocket_sync.respond("GET", url, 403, test_error_response("Forbidden"));
        let base = base("https://romm.example.com");
        let read = systems(&mut pocket_sync, &base, &test_sign_in("rmm_secret"));
        let gb = System {
            id: 3,
            slug: "gb".into(),
        };
        assert_eq!(read, Ok(vec![gb]));
        let read = systems(&mut pocket_sync, &base, &test_sign_in("rmm_secret"));
        assert_eq!(read, Err(ListError::NotAllowed));
    }

    #[test]
    fn a_firmware_file_is_downloaded_under_its_escaped_name() {
        let mut pocket_sync = FakePocketSync::default();
        // `[` and `]` are allowed in a path segment, so they aren't escaped.
        let url = "https://romm.example.com/api/firmware/9/content/[BIOS]%20NGP%20%23%3F.bin";
        pocket_sync.respond("GET", url, 206, "the BIOS");
        let file = Firmware {
            id: 9,
            platform_id: 3,
            file_name: "[BIOS] NGP #?.bin".into(),
            file_size_bytes: 8,
            md5_hash: None,
            sha1_hash: None,
            missing_from_fs: false,
        };
        let base = base("https://romm.example.com");
        let download = firmware_file(&base, &test_sign_in("rmm_secret"), &file);
        let piece = download_piece(&mut pocket_sync, &download, 0, 32);
        assert_eq!(piece, Ok(Piece::Part(b"the BIOS".to_vec())));
        assert_eq!(
            pocket_sync.sent[0].headers,
            [
                ("Authorization", "Bearer rmm_secret".to_string()),
                ("Range", "bytes=0-31".to_string())
            ]
        );
    }

    #[test]
    fn one_collection_is_read_by_its_id() {
        let mut pocket_sync = FakePocketSync::default();
        let url = "https://romm.example.com/api/collections/7";
        let body = r#"{"id": 7, "name": "Analogue Pocket", "user_id": 1, "rom_ids": [12]}"#;
        pocket_sync.respond("GET", url, 200, body);
        pocket_sync.respond("GET", url, 404, test_error_response("Collection not found"));
        let base = base("https://romm.example.com");
        let sign_in = test_sign_in("rmm_secret");
        let pocket = Collection {
            id: 7,
            name: "Analogue Pocket".into(),
            user_id: Some(1),
            is_public: false,
        };
        assert_eq!(
            collection(&mut pocket_sync, &base, &sign_in, 7),
            Ok(Some(pocket))
        );
        assert_eq!(collection(&mut pocket_sync, &base, &sign_in, 7), Ok(None));
    }

    #[test]
    fn a_collection_is_created_with_a_multipart_form() {
        let mut pocket_sync = FakePocketSync::default();
        let url = "https://romm.example.com/api/collections?is_public=false&is_favorite=false";
        let body = r#"{"id": 11, "name": "Analogue Pocket", "user_id": 1}"#;
        pocket_sync.respond("POST", url, 200, body);
        let base = base("https://romm.example.com");
        let created = create_collection(
            &mut pocket_sync,
            &base,
            &test_sign_in("rmm_secret"),
            "Analogue Pocket",
        );
        assert_eq!(created.map(|collection| collection.id), Ok(11));
        let sent = &pocket_sync.sent[0];
        let content_type = &sent.headers[0];
        assert_eq!(content_type.0, "Content-Type");
        let boundary = content_type
            .1
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let form = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\n\
             Analogue Pocket\r\n--{boundary}--\r\n"
        );
        assert_eq!(String::from_utf8(sent.body.clone().unwrap()).unwrap(), form);
        assert_eq!(
            sent.headers[1],
            ("Authorization", "Bearer rmm_secret".into())
        );
    }

    #[test]
    fn romm_may_refuse_to_create_a_collection() {
        for (status, refused) in [
            (401, CreateError::Refused(ListError::Rejected)),
            (403, CreateError::Refused(ListError::NotAllowed)),
            (409, CreateError::NameTaken),
            (
                500,
                CreateError::Refused(RequestError::Unexpected(500).into()),
            ),
        ] {
            let mut pocket_sync = FakePocketSync::default();
            let url = "https://romm.example.com/api/collections?is_public=false&is_favorite=false";
            pocket_sync.respond("POST", url, status, test_error_response("x"));
            let base = base("https://romm.example.com");
            let sign_in = test_sign_in("rmm_secret");
            let created = create_collection(&mut pocket_sync, &base, &sign_in, "Analogue Pocket");
            assert_eq!(created, Err(refused), "{status}");
        }
    }

    #[test]
    fn the_signed_in_user_is_read_from_the_pockets_device() {
        let url = "https://romm.example.com/api/devices/c1a2";
        for (status, body, user) in [
            (
                200,
                r#"{"id": "c1a2", "user_id": 4, "name": "Analogue Pocket"}"#,
                Ok(Some(4)),
            ),
            (403, r#"{"detail": "Forbidden"}"#, Ok(None)),
            (404, r#"{"detail": "Not found"}"#, Err(ListError::Rejected)),
            (
                401,
                r#"{"detail": "Not authenticated"}"#,
                Err(ListError::Rejected),
            ),
        ] {
            let mut pocket_sync = FakePocketSync::default();
            pocket_sync.respond("GET", url, status, body);
            let base = base("https://romm.example.com");
            let read = signed_in_user(&mut pocket_sync, &base, &test_sign_in("rmm_secret"));
            assert_eq!(read, user, "{status}");
        }
    }

    #[test]
    fn only_game_and_uncategorised_files_are_the_game() {
        let file = |category: Option<&str>| GameFile {
            id: 1,
            file_name: "Game.gb".into(),
            file_size_bytes: 32768,
            md5_hash: None,
            category: category.map(Into::into),
            is_top_level: true,
            archive_members: None,
        };
        for category in [None, Some("game")] {
            assert!(file(category).is_game(), "{category:?}");
        }
        for category in ["manual", "dlc", "hack", "patch", "update", "translation"] {
            assert!(!file(Some(category)).is_game(), "{category}");
        }
    }

    #[test]
    fn a_debug_print_of_a_sign_in_leaves_out_the_token() {
        let printed = format!("{:?}", test_sign_in("rmm_secret"));
        assert!(!printed.contains("rmm_secret"), "{printed}");
        assert!(printed.contains("c1a2"), "{printed}");
    }
}
