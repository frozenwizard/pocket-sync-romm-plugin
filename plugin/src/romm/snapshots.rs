//! RomM's save channels and snapshots, where save sync keeps each game's Pocket saves. See
//! Architecture.md, sections 8, 8.2 and 10.4, and docs/research/romm-api.md, "Save channels and
//! snapshots".

use serde::{Deserialize, Serialize};

use super::{BaseUrl, ListError, RequestError, SignIn, get_list, non_empty, parse, refused, send};
use crate::card::PocketId;
use crate::pocket_sync::{FormPart, PocketSync, Request};

/// The `emulator` RomM records for the Pocket's saves: the `platform` the Pocket pairs with
/// (Architecture §8.1).
const EMULATOR: &str = "analogue-pocket";

/// The `shape` and `format` of the Pocket's saves in RomM: one file, as the core wrote it.
const SHAPE: &str = "SINGLE";
const FORMAT: &str = "native";

/// How many files' channels one listing asks for. Each file adds about 20 characters to the URL,
/// and nginx, which serves RomM, takes a request line of up to 8 KB by default
/// (`large_client_header_buffers`).
const FILES_PER_LISTING: usize = 100;

/// A save channel in RomM: one playthrough of one RomM file, holding a line of snapshots. Keeps
/// only what the plugin reads.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Channel {
    /// RomM's ID for it, a UUID.
    pub id: String,
    /// Its label: a Pocket channel's is the Pocket's (`pocket_label`).
    pub label: String,
    /// The RomM file it's on, or `None` when no file of its game matches it any more: after the
    /// game is deleted from RomM, or its file's contents change under the same ID
    /// (docs/research/romm-api.md, "Save channels and snapshots").
    #[serde(default)]
    pub rom_file_id: Option<u64>,
    /// When it was made, as RFC 3339 in UTC: of several Pocket channels on one file, the oldest is
    /// the game's (Architecture §10.1).
    pub created_at: String,
    /// Its current snapshot, or `None` while it's empty.
    #[serde(default)]
    pub current: Option<Snapshot>,
}

/// One version of a save in a channel, as RomM keeps it. Keeps only what the plugin reads.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Snapshot {
    /// RomM's ID for it. A newer snapshot always has another ID, even one restoring an older.
    pub id: u64,
    /// The channel it's in, which a push that makes a new channel names only here.
    pub channel_id: String,
    /// When it was made, as RFC 3339 in UTC: a save conflict's question says it (Architecture §5.4).
    pub created_at: String,
    /// The emulator its push named: `analogue-pocket` for the plugin's.
    #[serde(default)]
    pub emulator: Option<String>,
    /// Its save, or `None` when it has none, as after someone deleted the save in RomM.
    #[serde(default)]
    pub save: Option<SnapshotSave>,
}

impl Snapshot {
    /// Whether its save is a Pocket save (Architecture §10.3): a single file in its emulator's own
    /// format that no other emulator wrote. RomM keeps the first save row it gets for some bytes,
    /// so a push of bytes another emulator sent first holds that emulator's row: a snapshot the
    /// Pocket pushed counts whatever its save names. A save naming no emulator, as one uploaded in
    /// RomM's web page, counts too.
    pub fn holds_pocket_save(&self) -> bool {
        let Some(save) = &self.save else {
            return false;
        };
        let names = |field: &Option<String>, value: &str| field.as_deref() == Some(value);
        let another =
            |emulator: &Option<String>| emulator.as_deref().is_some_and(|e| e != EMULATOR);
        names(&save.shape, SHAPE)
            && names(&save.format, FORMAT)
            && (names(&self.emulator, EMULATOR)
                || !another(&self.emulator) && !another(&save.emulator))
    }
}

/// The save a snapshot holds.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SnapshotSave {
    /// RomM's ID for it, which `save_contents` downloads it by.
    pub id: u64,
    /// Its MD5, or `None` when RomM has no hash for it, which it always has for a save it took.
    #[serde(default, deserialize_with = "non_empty")]
    pub content_hash: Option<String>,
    /// `SINGLE` for one file; `MULTI` and `FOLDER` travel as a zip.
    #[serde(default)]
    pub shape: Option<String>,
    /// `native` for the emulator's own format, or `neutral`.
    #[serde(default)]
    pub format: Option<String>,
    /// The emulator whose push first sent its bytes, if it named one.
    #[serde(default)]
    pub emulator: Option<String>,
}

/// The channels RomM listed on some files (`channels_on_files`).
#[derive(Debug, Default, PartialEq)]
pub struct Listing {
    /// The user's channels on the files RomM knows, whatever their label.
    pub channels: Vec<Channel>,
    /// The files RomM doesn't know, as when one was deleted from RomM since the manifest recorded
    /// it.
    pub unknown_files: Vec<u64>,
}

/// A save to push to a channel as its new current snapshot (Architecture §10.4).
pub struct Push<'a> {
    /// The RomM file the channel is on.
    pub rom_file_id: u64,
    /// The channel, or `None` to make a new one labelled `label`.
    pub channel_id: Option<&'a str>,
    pub label: &'a str,
    /// The snapshot the push builds on: the one the Pocket holds, or `None` for an empty channel.
    /// RomM keeps the push as a branch when the channel's current is another.
    pub expected_current_id: Option<u64>,
    /// The save's name on the card, which RomM keeps it under.
    pub file_name: &'a str,
    /// The save, byte for byte.
    pub save: &'a [u8],
    /// Its MD5, which RomM checks.
    pub md5: &'a str,
    /// The core that wrote it, when that's known.
    pub core: Option<&'a str>,
}

/// What RomM did with a push.
#[derive(Debug, PartialEq)]
pub enum Pushed {
    /// The push is the channel's new current: `201`.
    Current(Snapshot),
    /// The channel's current already holds the save, or one RomM counts as the same, which differs
    /// only in a clock or scratch RAM: `200`. The Pocket now holds that current.
    AlreadyCurrent(Snapshot),
    /// The channel's current isn't the one the push built on, so RomM kept the push as a branch,
    /// which the Pocket now holds, and left `current` as it is: `409`. `current` is `None` when the
    /// channel has no current; a current without a save is one whose save was deleted.
    Branch {
        current: Option<Snapshot>,
        branch: Snapshot,
    },
}

/// `POST /api/snapshots`'s `manifest` part.
#[derive(Serialize)]
struct Manifest<'a> {
    rom_file_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    channel_id: Option<&'a str>,
    label: &'a str,
    /// Always sent, as `null` for an empty channel: left out, RomM takes the current the Pocket last
    /// saw, and listing channels counts as seeing (docs/research/romm-api.md, gotcha 14).
    expected_current_id: Option<u64>,
    save: ManifestSave<'a>,
    emulator: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    core: Option<&'a str>,
}

#[derive(Serialize)]
struct ManifestSave<'a> {
    hash: &'a str,
    shape: &'a str,
    format: &'a str,
}

impl Push<'_> {
    /// Its `manifest` part, saying what the push is (docs/research/romm-api.md, "Save channels and
    /// snapshots").
    fn manifest(&self) -> Manifest<'_> {
        Manifest {
            rom_file_id: self.rom_file_id,
            channel_id: self.channel_id,
            label: self.label,
            expected_current_id: self.expected_current_id,
            save: ManifestSave {
                hash: self.md5,
                shape: SHAPE,
                format: FORMAT,
            },
            emulator: EMULATOR,
            core: self.core,
        }
    }
}

/// RomM's `409` answer to a push.
#[derive(Deserialize)]
struct Conflict {
    #[serde(default)]
    current: Option<Snapshot>,
    /// Missing when the `409` is for another reason, such as a hardcore save, which the Pocket's
    /// never are.
    branch: Option<Snapshot>,
}

/// The label of the Pocket's channels: `analogue-pocket-` and the first 8 hex digits of its ID,
/// such as `analogue-pocket-6f1c5d0e` (Architecture §10.1).
pub fn pocket_label(pocket: PocketId) -> String {
    let id = pocket.to_string();
    format!("{EMULATOR}-{}", &id[..8])
}

/// The user's channels on the RomM files `file_ids`, each with its current snapshot. They're asked
/// for a hundred files at a time. RomM answers `404` for a whole listing when one of its files is
/// gone (docs/research/romm-api.md, gotcha 15), so those files are then asked for one at a time,
/// and the ones RomM doesn't know are listed apart.
pub fn channels_on_files(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    file_ids: &[u64],
) -> Result<Listing, ListError> {
    let mut listing = Listing::default();
    // Each once, so a file is listed the same way whichever path lists it.
    let mut file_ids = file_ids.to_vec();
    file_ids.sort_unstable();
    file_ids.dedup();
    for files in file_ids.chunks(FILES_PER_LISTING) {
        match list_channels(pocket_sync, base, sign_in, files)? {
            Some(channels) => listing.channels.extend(channels),
            None if files.len() == 1 => listing.unknown_files.extend(files),
            None => {
                for file in files {
                    match list_channels(pocket_sync, base, sign_in, &[*file])? {
                        Some(channels) => listing.channels.extend(channels),
                        None => listing.unknown_files.push(*file),
                    }
                }
            }
        }
    }
    Ok(listing)
}

/// The user's channels on files `file_ids`, or `None` when RomM doesn't know one of them.
fn list_channels(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    file_ids: &[u64],
) -> Result<Option<Vec<Channel>>, ListError> {
    let file_ids: Vec<String> = file_ids.iter().map(u64::to_string).collect();
    let query: Vec<(&str, &str)> = file_ids
        .iter()
        .map(|id| ("rom_file_id", id.as_str()))
        .collect();
    let url = base.api_with_query(&["channels"], &query);
    let request = Request::get(url).with_bearer(sign_in.api_key());
    match get_list(pocket_sync, &request) {
        Err(ListError::Request(RequestError::Unexpected(404))) => Ok(None),
        listed => listed.map(Some),
    }
}

/// Channel `id`, the one a save record names, or `None` when it's gone: RomM answers `404`, as for
/// a channel deleted in RomM. An answer without it is unexpected, so it never reads as gone.
pub fn channel(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    id: &str,
) -> Result<Option<Channel>, ListError> {
    let url = base.api_with_query(&["channels"], &[("channel_id", id)]);
    let request = Request::get(url).with_bearer(sign_in.api_key());
    match get_list::<Vec<Channel>>(pocket_sync, &request) {
        Ok(channels) => match channels.into_iter().find(|channel| channel.id == id) {
            Some(channel) => Ok(Some(channel)),
            None => Err(RequestError::Unexpected(200).into()),
        },
        Err(ListError::Request(RequestError::Unexpected(404))) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Pushes `push`'s save to its channel as a `SINGLE`, `native` save (Architecture §10.4). RomM
/// answers `404` when the snapshot it builds on is gone, pruned past the newest ten (§8.2).
pub fn push(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    push: &Push,
) -> Result<Pushed, ListError> {
    let manifest = push.manifest();
    let manifest = extism_pdk::json::to_vec(&manifest).expect("a push's manifest serializes");
    let parts = [
        FormPart {
            name: "manifest",
            file_name: None,
            content_type: Some("application/json"),
            contents: &manifest,
        },
        FormPart {
            name: "save",
            file_name: Some(push.file_name),
            content_type: Some("application/octet-stream"),
            contents: push.save,
        },
    ];
    let url = base.api(&["snapshots"]);
    let request = Request::post_multipart(url, &parts).with_bearer(sign_in.api_key());
    let response = send(pocket_sync, &request)?;
    match response.status {
        201 => Ok(Pushed::Current(parse(&response)?)),
        200 => Ok(Pushed::AlreadyCurrent(parse(&response)?)),
        409 => match parse::<Conflict>(&response)? {
            Conflict {
                current,
                branch: Some(branch),
            } => Ok(Pushed::Branch { current, branch }),
            Conflict { branch: None, .. } => Err(RequestError::Unexpected(409).into()),
        },
        status => Err(refused(status)),
    }
}

/// The bytes of save `save_id`, a snapshot's save, or `None` when RomM no longer has it.
pub fn save_contents(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    save_id: u64,
) -> Result<Option<Vec<u8>>, ListError> {
    // Built from the ID: the save's `download_path` starts at the server's root, which drops a
    // sub-path (docs/research/romm-api.md, gotcha 18).
    let save_id = save_id.to_string();
    let url = base.api(&["saves", &save_id, "content"]);
    let request = Request::get(url).with_bearer(sign_in.api_key());
    let response = send(pocket_sync, &request)?;
    match response.status {
        200 => Ok(Some(response.body)),
        404 => Ok(None),
        status => Err(refused(status)),
    }
}

/// Records the Pocket as holding snapshot `snapshot_id` (`hold=true`), as after downloading it, or
/// finding the card file identical to its save (Architecture §10.3), and returns it.
pub fn hold(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    snapshot_id: u64,
) -> Result<Snapshot, ListError> {
    let snapshot_id = snapshot_id.to_string();
    let url = base.api_with_query(&["snapshots", &snapshot_id], &[("hold", "true")]);
    let request = Request::get(url).with_bearer(sign_in.api_key());
    get_list(pocket_sync, &request)
}

/// Pins snapshot `snapshot_id`, so RomM never prunes it: the copy not chosen in a save conflict
/// (Architecture §10.5).
pub fn pin(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    snapshot_id: u64,
) -> Result<(), ListError> {
    let snapshot_id = snapshot_id.to_string();
    let url = base.api(&["snapshots", &snapshot_id]);
    let body = extism_pdk::json::json!({ "is_pinned": true });
    let request = Request::patch_json(url, &body).with_bearer(sign_in.api_key());
    // Only the status says whether it's pinned; the snapshot RomM sends back isn't needed.
    match send(pocket_sync, &request)?.status {
        200 => Ok(()),
        status => Err(refused(status)),
    }
}

/// The save in a snapshot `test_snapshot_json` makes: the card file it holds.
#[cfg(test)]
pub struct TestSave<'a> {
    /// The card file's name, which the push gave it.
    pub card_name: &'a str,
    pub size: u64,
    pub md5: &'a str,
}

/// RomM's `SnapshotSchema` for snapshot `id` in channel `channel` on game `rom_id`, holding `save`
/// when it has one, as RomM 5.5.2 returns one the Pocket (`test_sign_in`'s device `c1a2`) pushed
/// at 2026-11-17T21:40:00Z and holds. Its shape is a real snapshot's from a real Pocket's push:
/// RomM keeps the save under the card file's name with the upload time added, in the server's time
/// zone (UTC here), and answers `states` with an object (docs/research/romm-api.md, "Save
/// channels and snapshots").
#[cfg(test)]
pub fn test_snapshot_json(
    id: u64,
    channel: &str,
    rom_id: u64,
    save: Option<TestSave>,
) -> extism_pdk::json::Value {
    use extism_pdk::json::json;
    const CREATED_AT: &str = "2026-11-17T21:40:00+00:00";
    let device =
        json!({"id": "c1a2", "name": "Analogue Pocket", "client": "romm-sync", "is_own": true});
    let save = save.map(|save| {
        let save_id = id + 100;
        let stem = save
            .card_name
            .strip_suffix(".sav")
            .unwrap_or(save.card_name);
        let file_name = format!("{stem} [2026-11-17_21-40-00-417].sav");
        // RomM encodes every byte but letters, digits and `-._~`, as Python's `quote` does.
        let name: String = file_name
            .bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    char::from(byte).to_string()
                }
                byte => format!("%{byte:02X}"),
            })
            .collect();
        json!({
            "id": save_id, "file_name": file_name, "file_size_bytes": save.size,
            "content_hash": save.md5, "identity_hash": save.md5, "shape": SHAPE,
            "format": FORMAT, "emulator": EMULATOR, "emulator_version": null, "core": null,
            "core_version": null,
            "download_path": format!(
                "/api/saves/{save_id}/content?timestamp=2026-11-17%2021%3A40%3A00&name={name}"
            ),
            "screenshot": null
        })
    });
    json!({
        "id": id, "digest": format!("sha256:{id:064x}"), "kind": "channel",
        "parent_snapshot_id": null, "channel_id": channel, "author_user_id": 1,
        "device": device, "emulator": EMULATOR, "rom_id": rom_id,
        "rom_sha1": format!("{rom_id:040x}"), "save_target": null, "is_hardcore": false,
        "is_pinned": false, "pin_count": 0, "is_public": false, "created_at": CREATED_AT,
        "held_by": [{"device": device, "synced_at": CREATED_AT}], "save": save, "states": {},
        "thumbnail": null
    })
}

/// RomM's `ChannelSchema` for the user's channel `id`, labelled `label`, on game `rom_id`'s file
/// `rom_file_id` (`None` when no file of the game matches it any more), made at `created_at`, with
/// current snapshot `current` (`test_snapshot_json`'s), as RomM 5.5.2 returns it.
#[cfg(test)]
pub fn test_channel_json(
    id: &str,
    label: &str,
    rom_id: u64,
    rom_file_id: Option<u64>,
    created_at: &str,
    current: Option<extism_pdk::json::Value>,
) -> extism_pdk::json::Value {
    use extism_pdk::json::json;
    let updated_at = current
        .as_ref()
        .map_or(json!(created_at), |current| current["created_at"].clone());
    json!({
        "id": id, "label": label, "is_public": false, "is_hardcore": false, "is_own": true,
        "owner_username": "someone",
        "current_snapshot_id": current.as_ref().map(|current| current["id"].clone()),
        "rom_id": rom_id, "rom_file_id": rom_file_id, "created_at": created_at,
        "updated_at": updated_at, "snapshot_count": u64::from(current.is_some()),
        "current": current
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pocket_sync::FakePocketSync;
    use crate::romm::{base_url, test_error_response, test_sign_in};
    use extism_pdk::json::{self, Value, json};

    const CHANNEL: &str = "0193b8e2-7c4a-7d10-9f3e-5a2b8c1d4e6f";

    fn base() -> BaseUrl {
        base_url("https://example.com/romm").unwrap()
    }

    fn sign_in() -> SignIn {
        test_sign_in("rmm_secret")
    }

    /// RomM's `SnapshotSchema` for snapshot `id`, with a save of MD5 `md5` when there is one.
    fn snapshot_json(id: u64, md5: Option<&str>) -> Value {
        let save = md5.map(|md5| TestSave {
            card_name: "Metroid Fusion (USA).sav",
            size: 32768,
            md5,
        });
        test_snapshot_json(id, CHANNEL, 1234, save)
    }

    fn snapshot(id: u64, md5: Option<&str>) -> Snapshot {
        json::from_value(snapshot_json(id, md5)).unwrap()
    }

    /// RomM's `ChannelSchema` for channel `id` on file `file`, with current snapshot `current`.
    fn channel_json(id: &str, file: u64, current: Option<Value>) -> Value {
        let label = "analogue-pocket-6f1c5d0e";
        test_channel_json(
            id,
            label,
            1234,
            Some(file),
            "2026-11-17T09:00:00+00:00",
            current,
        )
    }

    fn listing_url(files: impl Iterator<Item = u64>) -> String {
        let query: Vec<String> = files.map(|file| format!("rom_file_id={file}")).collect();
        format!("https://example.com/romm/api/channels?{}", query.join("&"))
    }

    #[test]
    fn the_pockets_label_is_the_first_8_hex_digits_of_its_id() {
        let pocket = PocketId::parse("6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71").unwrap();
        assert_eq!(pocket_label(pocket), "analogue-pocket-6f1c5d0e");
    }

    #[test]
    fn the_channels_on_files_are_read_with_their_current_snapshots() {
        let mut pocket_sync = FakePocketSync::default();
        let current = snapshot_json(991, Some("0f343b0931126a20f133d67c2b018a3b"));
        let body = json!([
            channel_json(CHANNEL, 5678, Some(current)),
            channel_json("e", 5679, None)
        ]);
        pocket_sync.respond(
            "GET",
            &listing_url([5678, 5679].into_iter()),
            200,
            body.to_string(),
        );
        let listing = channels_on_files(&mut pocket_sync, &base(), &sign_in(), &[5678, 5679]);
        let listing = listing.unwrap();
        let metroid_fusion = Channel {
            id: CHANNEL.into(),
            label: "analogue-pocket-6f1c5d0e".into(),
            rom_file_id: Some(5678),
            created_at: "2026-11-17T09:00:00+00:00".into(),
            current: Some(snapshot(991, Some("0f343b0931126a20f133d67c2b018a3b"))),
        };
        assert_eq!(listing.channels[0], metroid_fusion);
        assert_eq!(listing.channels[1].current, None);
        assert_eq!(listing.unknown_files, Vec::<u64>::new());
        assert_eq!(
            pocket_sync.sent[0].headers,
            [("Authorization", "Bearer rmm_secret".to_string())]
        );
    }

    #[test]
    fn a_snapshot_without_a_save_or_a_hash_reads_as_none() {
        let snapshot = snapshot(992, None);
        assert_eq!(snapshot.save, None);
        let mut without_hash = snapshot_json(993, Some(""));
        without_hash["save"]["content_hash"] = Value::Null;
        let read: Snapshot = json::from_value(without_hash).unwrap();
        assert_eq!(read.save.unwrap().content_hash, None);
    }

    #[test]
    fn channels_are_listed_a_hundred_files_at_a_time() {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", &listing_url(1..=100), 200, "[]");
        pocket_sync.respond("GET", &listing_url(101..=101), 200, "[]");
        let files: Vec<u64> = (1..=101).collect();
        let listing = channels_on_files(&mut pocket_sync, &base(), &sign_in(), &files);
        assert_eq!(listing, Ok(Listing::default()));
        assert_eq!(pocket_sync.sent.len(), 2);
    }

    #[test]
    fn a_listing_with_a_file_romm_doesnt_know_is_asked_again_a_file_at_a_time() {
        let mut pocket_sync = FakePocketSync::default();
        let not_found = test_error_response("Not found");
        pocket_sync.respond(
            "GET",
            &listing_url([5678, 9999].into_iter()),
            404,
            &not_found,
        );
        let body = json!([channel_json(CHANNEL, 5678, None)]).to_string();
        pocket_sync.respond("GET", &listing_url([5678].into_iter()), 200, body);
        pocket_sync.respond("GET", &listing_url([9999].into_iter()), 404, &not_found);
        let listing = channels_on_files(&mut pocket_sync, &base(), &sign_in(), &[5678, 9999]);
        let listing = listing.unwrap();
        assert_eq!(listing.channels.len(), 1);
        assert_eq!(listing.unknown_files, [9999]);
    }

    #[test]
    fn a_listing_of_one_file_romm_doesnt_know_is_asked_for_once() {
        let mut pocket_sync = FakePocketSync::default();
        let url = listing_url([9999].into_iter());
        pocket_sync.respond("GET", &url, 404, test_error_response("Not found"));
        let listing = channels_on_files(&mut pocket_sync, &base(), &sign_in(), &[9999]);
        assert_eq!(listing.unwrap().unknown_files, [9999]);
        assert_eq!(pocket_sync.sent.len(), 1);
    }

    #[test]
    fn a_file_named_twice_is_listed_once() {
        let mut pocket_sync = FakePocketSync::default();
        let body = json!([channel_json(CHANNEL, 5678, None)]).to_string();
        pocket_sync.respond("GET", &listing_url([5678].into_iter()), 200, body);
        let listing = channels_on_files(&mut pocket_sync, &base(), &sign_in(), &[5678, 5678]);
        assert_eq!(listing.unwrap().channels.len(), 1);
    }

    #[test]
    fn a_pocket_save_is_one_native_file_no_other_emulator_wrote() {
        // A snapshot whose push named `pushed` and whose save names the rest; `None` leaves a
        // field out.
        let snapshot = |pushed: Option<&str>, save: [Option<&str>; 3]| -> Snapshot {
            let mut snapshot = snapshot_json(991, Some("x"));
            snapshot["emulator"] = json!(pushed);
            for (field, value) in ["shape", "format", "emulator"].into_iter().zip(save) {
                snapshot["save"][field] = json!(value);
            }
            json::from_value(snapshot).unwrap()
        };
        let pocket = Some("analogue-pocket");
        let (single, native) = (Some("SINGLE"), Some("native"));
        assert!(snapshot(pocket, [single, native, pocket]).holds_pocket_save());
        // The Pocket pushed bytes mGBA sent first, so RomM kept mGBA's save row.
        assert!(snapshot(pocket, [single, native, Some("mgba")]).holds_pocket_save());
        // Uploaded in RomM's web page, naming no emulator.
        assert!(snapshot(None, [single, native, None]).holds_pocket_save());
        assert!(!snapshot(Some("mgba"), [single, native, Some("mgba")]).holds_pocket_save());
        assert!(!snapshot(Some("mgba"), [single, native, None]).holds_pocket_save());
        assert!(!snapshot(None, [single, native, Some("mgba")]).holds_pocket_save());
        assert!(!snapshot(pocket, [Some("MULTI"), native, pocket]).holds_pocket_save());
        assert!(!snapshot(pocket, [single, Some("neutral"), pocket]).holds_pocket_save());
        assert!(!snapshot(pocket, [None, native, pocket]).holds_pocket_save());
        assert!(!snapshot(pocket, [single, None, pocket]).holds_pocket_save());
        assert!(!self::snapshot(992, None).holds_pocket_save());
    }

    #[test]
    fn romm_may_refuse_to_list_channels() {
        for (status, error) in [
            (401, ListError::Rejected),
            (403, ListError::NotAllowed),
            (500, ListError::Request(RequestError::Unexpected(500))),
        ] {
            let mut pocket_sync = FakePocketSync::default();
            let url = listing_url([5678].into_iter());
            pocket_sync.respond("GET", &url, status, test_error_response("x"));
            let listing = channels_on_files(&mut pocket_sync, &base(), &sign_in(), &[5678]);
            assert_eq!(listing, Err(error), "{status}");
        }
    }

    #[test]
    fn a_recorded_channel_is_read_by_its_id_and_is_gone_when_romm_doesnt_know_it() {
        let mut pocket_sync = FakePocketSync::default();
        let url = format!("https://example.com/romm/api/channels?channel_id={CHANNEL}");
        let body = json!([channel_json(CHANNEL, 5678, None)]).to_string();
        pocket_sync.respond("GET", &url, 200, body);
        pocket_sync.respond("GET", &url, 404, test_error_response("Not found"));
        let found = channel(&mut pocket_sync, &base(), &sign_in(), CHANNEL).unwrap();
        assert_eq!(found.map(|channel| channel.rom_file_id), Some(Some(5678)));
        let gone = channel(&mut pocket_sync, &base(), &sign_in(), CHANNEL);
        assert_eq!(gone, Ok(None));
    }

    #[test]
    fn an_answer_without_the_recorded_channel_is_unexpected_not_gone() {
        let mut pocket_sync = FakePocketSync::default();
        let url = format!("https://example.com/romm/api/channels?channel_id={CHANNEL}");
        pocket_sync.respond("GET", &url, 200, "[]");
        let read = channel(&mut pocket_sync, &base(), &sign_in(), CHANNEL);
        assert_eq!(read, Err(RequestError::Unexpected(200).into()));
    }

    const SNAPSHOTS: &str = "https://example.com/romm/api/snapshots";

    fn metroid_fusion_push<'a>(channel_id: Option<&'a str>, expected: Option<u64>) -> Push<'a> {
        Push {
            rom_file_id: 5678,
            channel_id,
            label: "analogue-pocket-6f1c5d0e",
            expected_current_id: expected,
            file_name: "Metroid Fusion (USA).sav",
            save: b"the save",
            md5: "a1b2c3d4e5f60718293a4b5c6d7e8f90",
            core: None,
        }
    }

    #[test]
    fn a_push_sends_the_save_and_a_manifest_naming_the_snapshot_it_builds_on() {
        let mut pocket_sync = FakePocketSync::default();
        let body = snapshot_json(1004, Some("a1b2c3d4e5f60718293a4b5c6d7e8f90")).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, body);
        let to_push = metroid_fusion_push(Some(CHANNEL), Some(991));
        let pushed = push(&mut pocket_sync, &base(), &sign_in(), &to_push);
        let new = snapshot(1004, Some("a1b2c3d4e5f60718293a4b5c6d7e8f90"));
        assert_eq!(pushed, Ok(Pushed::Current(new)));
        let sent = &pocket_sync.sent[0];
        let manifest: Value = json::from_slice(&sent.form_part("manifest")).unwrap();
        assert_eq!(
            manifest,
            json!({
                "rom_file_id": 5678,
                "channel_id": CHANNEL,
                "label": "analogue-pocket-6f1c5d0e",
                "expected_current_id": 991,
                "save": {
                    "hash": "a1b2c3d4e5f60718293a4b5c6d7e8f90",
                    "shape": "SINGLE",
                    "format": "native"
                },
                "emulator": "analogue-pocket"
            })
        );
        assert_eq!(sent.form_part("save"), b"the save");
        assert_eq!(
            sent.form_part_head("save"),
            "form-data; name=\"save\"; filename=\"Metroid Fusion (USA).sav\"\r\n\
             Content-Type: application/octet-stream"
        );
        assert!(
            sent.headers
                .contains(&("Authorization", "Bearer rmm_secret".into()))
        );
    }

    #[test]
    fn a_push_to_a_new_channel_names_no_channel_and_expects_an_empty_one() {
        let mut pocket_sync = FakePocketSync::default();
        let body = snapshot_json(1004, Some("a1b2c3d4e5f60718293a4b5c6d7e8f90")).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, body);
        let to_push = metroid_fusion_push(None, None);
        push(&mut pocket_sync, &base(), &sign_in(), &to_push).unwrap();
        let manifest: Value = json::from_slice(&pocket_sync.sent[0].form_part("manifest")).unwrap();
        assert_eq!(manifest.get("channel_id"), None);
        assert_eq!(manifest["expected_current_id"], Value::Null);
    }

    #[test]
    fn a_push_romm_already_has_is_answered_with_its_current() {
        let mut pocket_sync = FakePocketSync::default();
        let body = snapshot_json(991, Some("0f343b0931126a20f133d67c2b018a3b")).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 200, body);
        let to_push = metroid_fusion_push(Some(CHANNEL), Some(991));
        let pushed = push(&mut pocket_sync, &base(), &sign_in(), &to_push);
        let current = snapshot(991, Some("0f343b0931126a20f133d67c2b018a3b"));
        assert_eq!(pushed, Ok(Pushed::AlreadyCurrent(current)));
    }

    #[test]
    fn a_push_over_a_newer_current_is_kept_as_a_branch() {
        let mut pocket_sync = FakePocketSync::default();
        let body = json!({
            "current": snapshot_json(1003, Some("5d41402abc4b2a76b9719d911017c592")),
            "branch": snapshot_json(1004, Some("a1b2c3d4e5f60718293a4b5c6d7e8f90")),
            "reason": "moved"
        });
        pocket_sync.respond("POST", SNAPSHOTS, 409, body.to_string());
        let to_push = metroid_fusion_push(Some(CHANNEL), Some(991));
        let pushed = push(&mut pocket_sync, &base(), &sign_in(), &to_push);
        let current = Some(snapshot(1003, Some("5d41402abc4b2a76b9719d911017c592")));
        let branch = snapshot(1004, Some("a1b2c3d4e5f60718293a4b5c6d7e8f90"));
        assert_eq!(pushed, Ok(Pushed::Branch { current, branch }));
    }

    #[test]
    fn romm_may_refuse_a_push() {
        for (status, body, error) in [
            (401, test_error_response("x"), ListError::Rejected),
            (403, test_error_response("x"), ListError::NotAllowed),
            // A channel on another file.
            (
                422,
                r#"{"rom_file_id": "x"}"#.into(),
                RequestError::Unexpected(422).into(),
            ),
            (
                409,
                r#"{"hardcore_downgrade": true}"#.into(),
                RequestError::Unexpected(409).into(),
            ),
        ] {
            let mut pocket_sync = FakePocketSync::default();
            pocket_sync.respond("POST", SNAPSHOTS, status, body);
            let to_push = metroid_fusion_push(Some(CHANNEL), Some(991));
            let pushed = push(&mut pocket_sync, &base(), &sign_in(), &to_push);
            assert_eq!(pushed, Err(error), "{status}");
        }
    }

    #[test]
    fn a_save_is_downloaded_by_its_id_under_the_servers_path() {
        let mut pocket_sync = FakePocketSync::default();
        let url = "https://example.com/romm/api/saves/1091/content";
        pocket_sync.respond("GET", url, 200, "RomM's save");
        pocket_sync.respond("GET", url, 404, test_error_response("Not found"));
        let contents = save_contents(&mut pocket_sync, &base(), &sign_in(), 1091);
        assert_eq!(contents, Ok(Some(b"RomM's save".to_vec())));
        let gone = save_contents(&mut pocket_sync, &base(), &sign_in(), 1091);
        assert_eq!(gone, Ok(None));
    }

    #[test]
    fn holding_a_snapshot_reads_it_with_hold() {
        let mut pocket_sync = FakePocketSync::default();
        let url = "https://example.com/romm/api/snapshots/1004?hold=true";
        let body = snapshot_json(1004, Some("a1b2c3d4e5f60718293a4b5c6d7e8f90")).to_string();
        pocket_sync.respond("GET", url, 200, body);
        let held = hold(&mut pocket_sync, &base(), &sign_in(), 1004);
        assert_eq!(held.map(|snapshot| snapshot.id), Ok(1004));
    }

    #[test]
    fn pinning_a_snapshot_patches_it() {
        let mut pocket_sync = FakePocketSync::default();
        let url = "https://example.com/romm/api/snapshots/1003";
        let body = snapshot_json(1003, Some("5d41402abc4b2a76b9719d911017c592")).to_string();
        pocket_sync.respond("PATCH", url, 200, body);
        // A pin RomM took is taken whatever it sends back.
        pocket_sync.respond("PATCH", url, 200, "not a snapshot");
        pocket_sync.respond("PATCH", url, 403, test_error_response("Forbidden"));
        assert_eq!(pin(&mut pocket_sync, &base(), &sign_in(), 1003), Ok(()));
        assert_eq!(pocket_sync.sent[0].json(), json!({ "is_pinned": true }));
        assert_eq!(pin(&mut pocket_sync, &base(), &sign_in(), 1003), Ok(()));
        let refused = pin(&mut pocket_sync, &base(), &sign_in(), 1003);
        assert_eq!(refused, Err(ListError::NotAllowed));
    }
}
