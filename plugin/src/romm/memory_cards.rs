//! RomM memory cards, where system saves are backed up. See Architecture.md, sections 8 and 10.9,
//! and docs/developer/research/romm-api.md, "Memory cards".

use std::io::{Cursor, Write};

use extism_pdk::json::json;
use serde::Deserialize;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::{BaseUrl, ListError, SignIn, get_list, non_empty, parse, refused, send};
use crate::hash::{md5, same_md5};
use crate::pocket_sync::{FormPart, PocketSync, Request};

/// One of the user's RomM memory cards. Keeps only what the plugin reads.
#[derive(Debug, Deserialize, PartialEq)]
pub struct MemoryCard {
    pub id: u64,
    pub name: String,
}

/// A version of a RomM memory card: what one upload put there. Keeps only what the plugin reads.
#[derive(Debug, Deserialize, PartialEq)]
pub struct Version {
    /// Goes up with each upload, whichever RomM memory card it's to, so the newest of several
    /// versions has the highest.
    pub id: u64,
    /// The hash of what its zip holds (`content_hash`), or `None` when RomM couldn't make one.
    #[serde(default, deserialize_with = "non_empty")]
    content_hash: Option<String>,
    /// RomM no longer has its zip.
    #[serde(default)]
    missing_from_fs: bool,
}

impl Version {
    /// Whether it holds `files` and nothing else, and RomM still has it.
    pub fn holds(&self, files: &[SaveFile]) -> bool {
        let hash = self.content_hash.as_ref();
        !self.missing_from_fs && hash.is_some_and(|hash| same_md5(hash, &content_hash(files)))
    }
}

/// A file to keep in a RomM memory card.
#[derive(Clone, Debug, PartialEq)]
pub struct SaveFile {
    /// Its name, without a folder. No two files of one version have the same.
    pub name: &'static str,
    pub contents: Vec<u8>,
}

/// The user's RomM memory cards with the emulator `emulator`, the last changed first. An upload is
/// a change, but so is making one public, so the first isn't always the last uploaded to.
pub fn memory_cards(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    emulator: &str,
) -> Result<Vec<MemoryCard>, ListError> {
    let url = base.api_with_query(&["memory-cards"], &[("emulator", emulator)]);
    get_list(
        pocket_sync,
        &Request::get(url).with_bearer(sign_in.api_key()),
    )
}

/// The versions of RomM memory card `id`, newest first.
pub fn versions(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    id: u64,
) -> Result<Vec<Version>, ListError> {
    let url = base.api(&["memory-cards", &id.to_string(), "versions"]);
    get_list(
        pocket_sync,
        &Request::get(url).with_bearer(sign_in.api_key()),
    )
}

/// Makes a RomM memory card with no version yet, which only the user sees, and returns it. RomM
/// can't change its emulator or system (`system_id`) later.
pub fn create(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    name: &str,
    emulator: &str,
    system_id: Option<u64>,
) -> Result<MemoryCard, ListError> {
    let body = json!({
        "name": name, "emulator": emulator, "platform_id": system_id, "is_public": false,
    });
    let request =
        Request::post_json(base.api(&["memory-cards"]), &body).with_bearer(sign_in.api_key());
    let response = send(pocket_sync, &request)?;
    match response.status {
        200 | 201 => Ok(parse(&response)?),
        status => Err(refused(status)),
    }
}

/// Uploads `files` as the newest version of RomM memory card `id`. RomM keeps the older ones, and
/// takes files it already has as a new version all the same.
pub fn upload(
    pocket_sync: &mut impl PocketSync,
    base: &BaseUrl,
    sign_in: &SignIn,
    id: u64,
    files: &[SaveFile],
) -> Result<(), ListError> {
    let zip = zip_of(files);
    // RomM names the version after the RomM memory card, not after this.
    let part = FormPart {
        name: "cardFile",
        file_name: Some("system-saves.zip"),
        content_type: Some("application/zip"),
        contents: &zip,
    };
    let url = base.api(&["memory-cards", &id.to_string(), "versions"]);
    let request = Request::post_multipart(url, &[part]).with_bearer(sign_in.api_key());
    // Only the status says whether it's stored; the version RomM sends back isn't needed.
    match send(pocket_sync, &request)?.status {
        200 | 201 => Ok(()),
        status => Err(refused(status)),
    }
}

/// Where a browser signed in to RomM downloads the newest version of RomM memory card `id`.
pub fn download_url(base: &BaseUrl, id: u64) -> String {
    base.api(&["memory-cards", &id.to_string(), "content"])
}

/// A zip of `files`, without folders (Architecture §10.9).
fn zip_of(files: &[SaveFile]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let written = files.iter().try_for_each(|file| {
        zip.start_file(file.name, SimpleFileOptions::default())?;
        Ok(zip.write_all(&file.contents)?)
    });
    let zip = written.and_then(|()| zip.finish());
    // Writing to memory can't fail, and no two files have one name.
    zip.expect("a zip in memory is written").into_inner()
}

/// RomM's hash of a zip of `files`: the MD5 of a line for each, its name and its own MD5, in the
/// order of their names (RomM 5.5.2, `hash_zip_contents`).
fn content_hash(files: &[SaveFile]) -> String {
    let mut files: Vec<_> = files.iter().collect();
    files.sort_by_key(|file| file.name);
    let lines: Vec<_> = files
        .iter()
        .map(|file| format!("{}:{}", file.name, md5(&file.contents)))
        .collect();
    md5(lines.join("\n").as_bytes())
}

/// RomM's `MemoryCardSchema` for RomM memory card `id`, named `name`, with what the plugin reads as
/// given and the rest as RomM 5.5.2 returns it.
#[cfg(test)]
pub fn test_memory_card_json(id: u64, name: &str) -> extism_pdk::json::Value {
    json!({
        "id": id, "user_id": 1, "emulator": "analogue-pocket-6f1c5d0e", "platform_id": 4,
        "name": name, "slot": 1, "is_public": false,
        "created_at": "2026-12-30T18:04:00+00:00", "updated_at": "2026-12-30T18:04:00+00:00",
    })
}

/// RomM's `MemoryCardVersionSchema` for version `id`, holding `files`, with what the plugin reads as
/// RomM would work it out and the rest as RomM 5.5.2 returns it.
#[cfg(test)]
pub fn test_version_json(id: u64, files: &[SaveFile]) -> extism_pdk::json::Value {
    json!({
        "id": id, "memory_card_id": 7, "file_name": "jakesjews.GameCom [2026-12-30].card.zip",
        "file_size_bytes": 1, "content_hash": content_hash(files), "missing_from_fs": false,
        "download_path": format!("/api/memory-cards/versions/{id}/content"),
        "created_at": "2026-12-30T18:04:00+00:00", "updated_at": "2026-12-30T18:04:00+00:00",
    })
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;
    use crate::pocket_sync::FakePocketSync;
    use crate::romm::{RequestError, base_url, test_error_response, test_sign_in};

    const MEMORY_CARDS: &str = "https://romm.example.com/api/memory-cards";
    const LABEL: &str = "analogue-pocket-6f1c5d0e";

    fn base() -> BaseUrl {
        base_url("https://romm.example.com").unwrap()
    }

    fn file(name: &'static str, contents: &[u8]) -> SaveFile {
        SaveFile {
            name,
            contents: contents.into(),
        }
    }

    /// An Atari 7800's two files, one of them blank.
    fn atari_7800() -> [SaveFile; 2] {
        [file("savekey.sav", &[0xFF; 16]), file("hsc.sav", b"scores")]
    }

    /// The version RomM's JSON `json` is of.
    fn version(json: &extism_pdk::json::Value) -> Version {
        extism_pdk::json::from_value(json.clone()).unwrap()
    }

    #[test]
    fn a_pockets_memory_cards_are_listed_by_its_emulator() {
        let body = json!([test_memory_card_json(7, "jakesjews.GameCom")]).to_string();
        let mut pocket_sync = FakePocketSync::default();
        let url = format!("{MEMORY_CARDS}?emulator={LABEL}");
        pocket_sync.respond("GET", &url, 200, &body);

        let listed = memory_cards(&mut pocket_sync, &base(), &test_sign_in("rmm_x"), LABEL);

        let expected = MemoryCard {
            id: 7,
            name: "jakesjews.GameCom".into(),
        };
        assert_eq!(listed, Ok(vec![expected]));
        let sign_in = ("Authorization", "Bearer rmm_x".to_string());
        assert_eq!(pocket_sync.sent[0].headers, [sign_in]);
    }

    /// The hashes are RomM's own, from its Python run over a zip of the same files.
    #[test]
    fn a_zips_hash_is_romms_whatever_order_its_files_are_in() {
        let [savekey, hsc] = atari_7800();
        let hash = "1a09cf89d20030102b3adc942f43772b";
        assert_eq!(content_hash(&[savekey.clone(), hsc.clone()]), hash);
        assert_eq!(content_hash(&[hsc, savekey]), hash);
        let gamecom = [file("gamecom.sav", b"saves")];
        assert_eq!(content_hash(&gamecom), "6c8b68b6fcb7fbc7049ca378f0073b56");
    }

    #[test]
    fn a_version_holds_files_when_romm_has_them_all_and_no_others() {
        let files = atari_7800();
        let stored = test_version_json(9, &files);
        assert!(version(&stored).holds(&files));
        assert!(!version(&stored).holds(&files[..1]));
        assert!(!version(&stored).holds(&[files[0].clone(), file("hsc.sav", b"new scores")]));

        let mut lost = stored.clone();
        lost["missing_from_fs"] = json!(true);
        assert!(!version(&lost).holds(&files));
        for no_hash in [json!(null), json!("")] {
            let mut unhashed = stored.clone();
            unhashed["content_hash"] = no_hash;
            assert!(!version(&unhashed).holds(&files));
        }
    }

    #[test]
    fn a_memory_cards_versions_are_read_newest_first() {
        let files = atari_7800();
        let body = json!([
            test_version_json(9, &files),
            test_version_json(8, &files[..1])
        ])
        .to_string();
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", &format!("{MEMORY_CARDS}/7/versions"), 200, &body);

        let read = versions(&mut pocket_sync, &base(), &test_sign_in("rmm_x"), 7).unwrap();

        let ids: Vec<_> = read.iter().map(|version| version.id).collect();
        assert_eq!(ids, [9, 8]);
        assert!(read[0].holds(&files));
    }

    #[test]
    fn a_memory_card_is_made_private_and_under_a_system_when_theres_one() {
        for system_id in [Some(4), None] {
            let mut pocket_sync = FakePocketSync::default();
            let body = test_memory_card_json(7, "jakesjews.GameCom").to_string();
            pocket_sync.respond("POST", MEMORY_CARDS, 200, &body);
            let sign_in = test_sign_in("rmm_x");
            let name = "jakesjews.GameCom";

            let made = create(&mut pocket_sync, &base(), &sign_in, name, LABEL, system_id);

            assert_eq!(made.unwrap().id, 7);
            let expected = json!({
                "name": name, "emulator": LABEL, "platform_id": system_id, "is_public": false,
            });
            assert_eq!(pocket_sync.sent[0].json(), expected);
        }
    }

    #[test]
    fn files_are_uploaded_as_a_zip_without_folders() {
        let mut pocket_sync = FakePocketSync::default();
        let url = format!("{MEMORY_CARDS}/7/versions");
        pocket_sync.respond("POST", &url, 200, "{}");
        let sign_in = test_sign_in("rmm_x");

        let sent = upload(&mut pocket_sync, &base(), &sign_in, 7, &atari_7800());

        assert_eq!(sent, Ok(()));
        let zip = Cursor::new(pocket_sync.sent[0].form_part("cardFile"));
        let mut zip = zip::ZipArchive::new(zip).unwrap();
        assert_eq!(zip.len(), 2);
        for file in atari_7800() {
            let mut contents = Vec::new();
            let mut zipped = zip.by_name(file.name).unwrap();
            zipped.read_to_end(&mut contents).unwrap();
            assert_eq!(contents, file.contents);
        }
    }

    #[test]
    fn romm_may_refuse_a_memory_card_or_a_version() {
        for (status, error) in [
            (401, ListError::Rejected),
            (403, ListError::NotAllowed),
            (404, RequestError::Unexpected(404).into()),
            (413, RequestError::Unexpected(413).into()),
        ] {
            let mut pocket_sync = FakePocketSync::default();
            let sign_in = test_sign_in("rmm_x");
            let refusal = test_error_response("no");
            let url = format!("{MEMORY_CARDS}/7/versions");
            pocket_sync.respond("POST", MEMORY_CARDS, status, &refusal);
            pocket_sync.respond("POST", &url, status, &refusal);

            let made = create(&mut pocket_sync, &base(), &sign_in, "name", LABEL, None);
            assert_eq!(made.unwrap_err(), error);
            let sent = upload(&mut pocket_sync, &base(), &sign_in, 7, &atari_7800());
            assert_eq!(sent.unwrap_err(), error);
        }
    }

    #[test]
    fn a_memory_card_is_downloaded_under_the_servers_sub_path() {
        let base = base_url("https://example.com/romm").unwrap();
        let expected = "https://example.com/romm/api/memory-cards/7/content";
        assert_eq!(download_url(&base, 7), expected);
    }
}
