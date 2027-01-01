# RomM API

**Status:** research notes, 2026-11-19; physical, missing and renamed games and empty hashes added 2026-11-28; firmware added 2026-12-06; [save channels and snapshots](#save-channels-and-snapshots) added 2026-12-15, read from RomM 5.5.2 (tag `5.5.2`), with save fields, pruned parents and how a channel follows its file read from the same tag on 2026-12-20; [memory cards](#memory-cards) added 2026-12-30 from the same tag; checked against the same tag and corrected on 2026-12-28 (paging, permissions, file categories, zips in folders, renames, `is_verified`). Read from RomM's source (`rommapp/romm` at `c9d06c8`, 2026-11-19) and RomP's client (`RompEmu/RomP` at `1f16682`, 2026-11-15). Nothing here was called against a live server. Covers every endpoint RomP calls and every endpoint [Architecture.md §8](../Architecture.md#8-romm-api-used) plans for the plugin. RomM 5.5.2 has 302 routes, so something this note leaves out may still exist: 293 are in its OpenAPI spec. The other nine aren't: they're the WebDAV routes RetroArch syncs with, under `/api/sync/retroarch` (`endpoints/sync/retroarch.py`).

## Summary

- **OpenAPI:** yes. Every RomM server serves its spec at `/openapi.json`, with Swagger UI at `/api/docs` and ReDoc at `/api/redoc`. RomP doesn't use it; its client is written by hand.
- **Auth:** a bearer client token (`rmm_…`) from device pairing. Each endpoint needs one or more permissions (scopes).
- **Shapes:** JSON in and out, except uploads (multipart, with the metadata in the query string, not the form) and file content (raw bytes).
- **RomP** calls 46 routes plus one Socket.IO channel (counted 2026-11-19, before RomM 5.5). The plugin needs 32 routes: 28 in v1 and 4 more for M6. RomP calls 24 of them.
- **Saves changed in 5.5:** RomM 5.5.0 (2026-12-06) keeps saves in channels of snapshots, one channel per playthrough of one game file, written with `POST /api/snapshots`. A push that lost a race is kept as a branch and answered with `409`. The 5.4 slot routes still work and file into channels ([Save channels and snapshots](#save-channels-and-snapshots)).
- **What clients get wrong:** `/api/roms` returns heavy extras unless told not to; `updated_after` is strict and its `+00:00` must be escaped; collections take multipart forms and `PUT` replaces the whole membership; save calls with a `device_id` need `devices.*` as well as `assets.*`; a hash RomM didn't compute is `""`; physical and missing games come back in game lists. Details in [Gotchas](#gotchas).

## OpenAPI

RomM is a FastAPI app (`backend/main.py:118-124`) that keeps FastAPI's default spec URL and moves the docs pages under `/api`:

| URL | What |
|---|---|
| `<server>/openapi.json` | The OpenAPI 3 spec as JSON. The Docker image's nginx forwards it to the backend (`docker/nginx/templates/default.conf.template:115`). |
| `<server>/api/docs` | Swagger UI: every route, its parameters and schemas, with "Try it out". |
| `<server>/api/redoc` | The same spec as ReDoc. |

- **Without a server:** `backend/tools/dump_openapi.py out.json` writes the spec from RomM's source. Importing the app needs the database settings in the environment but never connects.
- **Readable copy in RomM's repo:** the web frontend generates TypeScript types from `/openapi.json` with `openapi-typescript-codegen` (`frontend/package.json:31`) and commits them in `frontend/src/__generated__/models/`, one file per schema (`SaveSchema.ts`, `DeviceAuthTokenResponse.ts`, …). That's the quickest way to read a schema on GitHub. Spot-checked against the Python models; they match.
- **Socket payloads:** the spec also includes the Socket.IO payload models (`backend/utils/openapi.py`), but not the socket protocol itself.
- **Version drift:** the spec is generated from the running version, so it always matches the server you fetch it from. Endpoints added in 5.4 (notifications, installs, save confirmations) are missing from older servers' specs.

**For the plugin:** OpenAPI generators for Rust (openapi-generator, progenitor) emit `reqwest` clients, which don't run inside Extism. Like RomP, write small `serde` structs that hold only the fields the plugin reads, with `#[serde(default)]` on anything optional, so fields newer RomM versions add don't break decoding. A spec dumped from the RomM version the plugin targets is a useful reference to diff on upgrades and to keep the fake server honest.

## Conventions

- **Base URL:** the server address, possibly under a sub-path (`https://host/romm/`). Keep a trailing `/` and join relative paths onto it, so `api/heartbeat` becomes `https://host/romm/api/heartbeat`. RomP tries `https://` then `http://` when the user types no scheme (`client.rs:27-51`).
- **Auth header:** `Authorization: Bearer rmm_…`. `heartbeat`, `auth/device/init` and `auth/device/token` need none. When the server sets `DISABLE_DOWNLOAD_ENDPOINT_AUTH`, `GET /api/roms/{id}`, its content and firmware content need none either; sending the token anyway is harmless.
- **Errors:** JSON `{"detail": "…"}`.
  - **401:** no token, or one RomM doesn't accept: unknown, revoked, expired, or its user disabled (`raise_auth_error` in `decorators/auth.py`, `resolve_client_token` in `handler/auth/hybrid_auth.py`). Every cause gets the same `{"detail": "Not authenticated"}`. Deleting a device deletes its tokens (`client_tokens.device_id` has `ondelete="CASCADE"`, `models/client_token.py`), so a deleted device's token gets a 401, never the endpoint's 404.
  - **403:** the token lacks the permission (`{"detail": "Forbidden"}`, `decorators/auth.py:97`).
  - **404:** not found, or the endpoint is newer than the server. A token bound to one device gets a 404 for any other device (`require_token_device` in `utils/auth.py`).
  - **409:** save conflict.
  - **422:** bad parameters; `detail` is then a list of `{loc, msg, type}`.
  - **429:** rate limited.
- **Times:** ISO 8601 with an offset. RomM writes them in UTC (`2026-09-25T09:38:20+00:00`, `responses/base.py:8-11`). Times sent as query parameters need a timezone too.
- **Paging:** `limit` (default 50, up to 1,000 since 5.5.0 and 10,000 before; more gets `422`) and `offset` (`PageParams`, `responses/base.py`). Of the endpoints here, only `/api/roms` wraps its page in an object; the other lists are plain JSON arrays.
- **Query values:** booleans are `true`/`false`. A list repeats the key (`statuses=finished&statuses=retired`), except `file_ids`, which is comma-separated.

## Endpoints

"Plugin" means planned in [Architecture.md §8](../Architecture.md#8-romm-api-used): ✓ for v1, M6 for Install on device, later for after v1. "+ `devices.*`" means the call also needs that permission when it passes `device_id`.

### Connection and pairing

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/heartbeat` | none | ✓ | ✓ |
| `GET /api/config` | none | | ✓ |
| `POST /api/auth/device/init` | none | ✓ | ✓ |
| `POST /api/auth/device/token` | none | ✓ | ✓ |
| `GET /api/users/me` | `me.read` | ✓ | |
| `GET /api/users/{id}/avatar` | `assets.read` | ✓ | |
| `POST /api/users/{id}/ra/refresh` | `me.write` | ✓ | |

### Library

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/platforms` | `platforms.read` | ✓ | ✓ |
| `GET /api/roms` | `roms.read` | ✓ | ✓ |
| `GET /api/roms/identifiers` | `roms.read` | ✓ | |
| `GET /api/roms/by-hash` | `roms.read` | | |
| `GET /api/roms/{id}` | `roms.read` | ✓ | ✓ |
| `GET /api/roms/{id}/content/{file_name}` | `roms.read` | ✓ | ✓ |
| `GET /api/roms/{id}/similar` | `roms.read` | ✓ | |
| `GET /api/recommendations` | `roms.read` | ✓ | |
| `PUT /api/roms/{id}/props` | `roms.user.write` | ✓ | |
| `GET /api/firmware` | `firmware.read` | ✓ | ✓ |
| `GET /api/firmware/{id}/content/{file_name}` | `firmware.read` | ✓ | ✓ |

### Collections

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/collections` | `collections.read` | ✓ | ✓ |
| `GET /api/collections/smart` | `collections.read` | ✓ | |
| `GET /api/collections/virtual?type=…` | `collections.read` | ✓ | |
| `GET /api/collections/{id}` | `collections.read` | ✓ | ✓ |
| `POST /api/collections` | `collections.write` | ✓ | ✓ |
| `PUT /api/collections/{id}` | `collections.write` | ✓ | |
| `DELETE /api/collections/{id}` | `collections.write` | ✓ | |
| `POST /api/collections/{id}/roms` | `collections.write` | ✓ | M6 |
| `DELETE /api/collections/{id}/roms` | `collections.write` | ✓ | |

### Saves, states and screenshots

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/saves` | `assets.read` + `devices.read` | ✓ | |
| `POST /api/saves` | `assets.write` + `devices.write` | ✓ | |
| `GET /api/saves/{id}/content` | `assets.read` + `devices.read` | ✓ | see below |
| `POST /api/saves/{id}/downloaded` | `devices.write` | ✓ | |
| `GET /api/states` | `assets.read` | ✓ | ✓ |
| `POST /api/states` | `assets.write` | ✓ | ✓ |
| `GET /api/states/{id}/content` | `assets.read` | ✓ | ✓ |
| `PUT /api/states/{id}/labels` | `assets.write` | | ✓ |
| `POST /api/states/delete` | `assets.write` | ✓ | |
| `POST /api/screenshots` | `assets.write` | ✓ | |
| `GET /api/screenshots/{id}/content` | `assets.read` | ✓ | |

### Memory cards (RomM 5.3)

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/memory-cards` | `assets.read` | | ✓ |
| `POST /api/memory-cards` | `assets.write` | | ✓ |
| `GET /api/memory-cards/{id}/versions` | `assets.read` | | ✓ |
| `POST /api/memory-cards/{id}/versions` | `assets.write` | | ✓ |
| `GET /api/memory-cards/{id}/content` | `assets.read` | | |
| `GET /api/memory-cards/versions/{id}/content` | `assets.read` | | |
| `PUT /api/memory-cards/{id}`, `PUT /api/memory-cards/{id}/visibility` | `assets.write` | | |
| `POST /api/memory-cards/delete` | `assets.write` | | |

### Save channels and snapshots (RomM 5.5)

Naming a `device_id` other than the token's own also needs `devices.write`; a token bound to a device acts for it without one.

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/channels` | `assets.read` | ✓ | ✓ |
| `POST /api/channels` | `assets.write` | ✓ | |
| `PATCH /api/channels/{id}` | `assets.write` | | |
| `POST /api/channels/{id}/attach` | `assets.write` | | |
| `DELETE /api/channels/{id}/held` | `assets.read` | | |
| `DELETE /api/channels/{id}` | `assets.write` | | |
| `GET /api/snapshots` | `assets.read` | ✓ | |
| `GET /api/snapshots/{id}` (`hold=true`) | `assets.read` | ✓ | ✓ |
| `POST /api/snapshots` | `assets.write` | ✓ | ✓ |
| `PATCH /api/snapshots/{id}` | `assets.write` | ✓ | ✓ |
| `GET /api/saves/{id}/content` (a snapshot's save) | `assets.read` | ✓ | ✓ |
| `GET /api/saves/layouts` | `assets.read` | | later |

### Play tracking

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/play-sessions` | `roms.user.read` | ✓ | |
| `POST /api/play-sessions` | `roms.user.write` | ✓ | |
| `POST /api/activity/heartbeat` | `roms.user.write` | ✓ | |
| `DELETE /api/activity/heartbeat` | `roms.user.write` | ✓ | |

### Devices and Install on device

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/devices/{device_id}` | `devices.read` | | ✓ |
| `DELETE /api/devices/{device_id}` | `devices.write` | | ✓ |
| `PUT /api/devices/{device_id}` | `devices.write` | ✓ | M6 |
| `POST /api/devices/{device_id}/installs/claim` | `devices.write`, `roms.read` | ✓ | M6 |
| `PUT /api/devices/{device_id}/installs/{request_id}` | `devices.write` | ✓ | M6 |
| Socket.IO `/devices` channel | `devices.read`, device token | ✓ | |

### Notifications (RomM 5.4)

| Call | Permission | RomP | Plugin |
|---|---|---|---|
| `GET /api/notifications` | `me.read` | ✓ | |
| `POST /api/notifications/read` | `me.write` | ✓ | |
| `DELETE /api/notifications/{id}` | `me.write` | ✓ | |
| `DELETE /api/notifications` | `me.write` | ✓ | |

## Requests and responses

Schema names are the ones in the spec and in `frontend/src/__generated__/models/`. Responses list the fields RomP or the plugin use; the schema has the rest.

### Heartbeat

`GET /api/heartbeat` → `HeartbeatResponse`:

```json
{
  "SYSTEM": {"VERSION": "5.4.0", "GIT_BRANCH": null, "SHOW_SETUP_WIZARD": false},
  "DEVICE_INSTALL": {"ENABLED": true, "EXCLUDED_PLATFORM_SLUGS": []},
  "SAVE_SYNC": {}, "METADATA_SOURCES": {}, "FILESYSTEM": {}, "EMULATION": {}, "FRONTEND": {},
  "OIDC": {}, "NOTIFICATIONS": {}, "CONVERTO": {}, "ROM_PATCHER": {}, "TASKS": {}
}
```

(The contents of the sections shown as `{}` are left out here.)

- **Version:** RomP takes the part of `SYSTEM.VERSION` before the first `.` as the major version and needs 5 or more; it also accepts `"development"` (`client.rs:53-69`). The plugin needs 5.5.
- **Older servers:** `DEVICE_INSTALL` is missing before 5.4, so read it as optional.
- **Server clock:** the response's HTTP `Date` header is the server's clock. RomP reads it to set its sync cursor (`client.rs:199-206`).

### Config

`GET /api/config` → `ConfigResponse`: RomM's settings from `config.yml`. Anyone can read it (`endpoints/configs.py:145`, no `protected_route`); with a sign-in it also gives `CONFIG_FILE_PARSE_ERROR`. The plugin reads only the region order:

```json
{ "CONFIG_FILE_MOUNTED": true, "SCAN_REGION_PRIORITY": ["us", "wor", "ss", "eu", "jp"] }
```

- `SCAN_REGION_PRIORITY` is `scan.priority.region`, most wanted first, defaulting to `us, wor, ss, eu, jp` (`config/config_manager.py:890`; the same in 5.4.0). RomM uses it to pick titles, artwork and release dates from metadata.
- The codes are RomM's lowercase region codes (`REGION_NAME_TO_PROVIDER_SHORTCODE` in `handler/filesystem/base_handler.py`): `us` USA, `wor` World, `eu` Europe, `jp` Japan, `uk` England, `de` Germany, and so on. `ss` and `cus` are ScreenScraper's own, not regions, so no file name maps to them.
- A file name's regions are its round or square tags, comma-separated, each matching a region's name or its short code in `REGIONS` (`(USA, Europe)`, `(U)`, `[E]`), in any capitalisation (`parse_tags` in `handler/filesystem/roms_handler.py`).

### Pairing

`POST /api/auth/device/init`, JSON:

```json
{
  "client_device_identifier": "6f1c5d0e…",
  "name": "RomP on studio",
  "client": "Romp",
  "platform": "macos",
  "client_version": "0.22.0",
  "requested_scopes": ["me.read", "me.write", "platforms.read", "roms.read", "roms.user.read", "roms.user.write", "firmware.read", "assets.read", "assets.write", "devices.read", "devices.write", "collections.read", "collections.write"]
}
```

That's RomP's request (`client.rs:208-224`, `pairing.rs:4-18`). The plugin asks for fewer permissions ([Architecture.md §8](../Architecture.md#8-romm-api-used)).

→ `DeviceAuthInitResponse`:

```json
{
  "device_code": "<64 chars>",
  "user_code": "FDF64KC5",
  "verification_path": "/pair/device",
  "verification_path_complete": "/pair/device?user_code=FDF64KC5",
  "expires_in": 600,
  "interval": 5
}
```

- **Approval link:** the paths are relative; join them onto the base URL to make the link to open, or to show as a QR code.
- **Older servers:** a 404 means a RomM older than 5.0, with no device sign-in.
- **Same device every time:** `client_device_identifier` is the client's own stable ID. Pairing again with the same one, approved by the same user, gets the same RomM device back (`get_device_by_client_identifier` in `device/auth.py`, `approve`). Otherwise RomM makes a new device and picks its ID (`uuid4`); a client can't choose it.

`POST /api/auth/device/token`, JSON `{"device_code": "…"}`. Poll it every `interval` seconds:

| Status | Body | Meaning |
|---|---|---|
| 400 | `{"detail": "authorization_pending"}` | Not approved yet |
| 400 | `{"detail": "slow_down"}` | Polling too fast: add 5 s to the interval (RomP, `pairing.rs:45-48`) |
| 400 | `{"detail": "access_denied"}` | The user denied it |
| 400 | `{"detail": "expired_token"}` | The code expired, is unknown, or was already used |
| 429 | `{"detail": "…"}` | Rate limited; RomP treats it like `slow_down` |
| 200 | `DeviceAuthTokenResponse` | Approved |

```json
{"id": 12, "access_token": "rmm_…", "device_id": "c1a2…", "scopes": ["roms.read", "…"], "expires_at": null}
```

- **Device ID:** `device_id` is RomM's ID for the device, the one save and install calls take. RomP fetches the same value from `GET /api/users/me` as `current_device_id`, which needs `me.read`.
- **Granted permissions:** `scopes` lists what was actually granted, which can be fewer than requested. RomP saves it and turns features off when a permission is missing (`app/save_sync.rs:63-95`).
  - The approver can grant only what was requested and what they hold themselves (`device/auth.py`, `approve`). An admin holds everything. Anyone else holds what their permission group does, with whatever an admin gave or took from that user alone (`_resolve_grant_map`, `handler/auth/permissions.py`). RomM's own groups, Viewer and Editor, start with everything the plugin asks for: a Viewer reads the library, and changes their own collections, saves and devices (`LEGACY_VIEWER_GRANTS`, `handler/auth/permissions_map.py`). An admin can change those groups, or make ones that hold less.
  - On every request, a token's permissions are narrowed again to what its user holds by then (`effective_scopes`, `handler/auth/hybrid_auth.py`), so the list from pairing can go stale.
- **Expiry:** the approver can give the token an expiry (`expires_in` on approve), returned as `expires_at`. An expired token is treated as unknown.
- **The token is handed out once.** The next poll gets `expired_token`.
- **`slow_down` only while waiting:** RomM records each poll's time and answers `slow_down` to one inside `interval` of the last, but only while the pairing is pending (`device/auth.py`, `token`). The first poll after approval gets the token however soon it comes.

### User

`GET /api/users/me` → `UserSchema`. RomP reads `id`, `username`, `current_device_id`, `avatar_path` (empty string when there's no picture), `ra_username` and `ra_progression`.

`GET /api/users/{id}/avatar` → image bytes. `POST /api/users/{id}/ra/refresh`, JSON `{"incremental": true}` → empty; it asks RomM to fetch the user's latest RetroAchievements progress.

### Platforms

`GET /api/platforms` (optional `updated_after`) → array of `PlatformSchema`: `id`, `slug`, `fs_slug`, `name`, `display_name`, `custom_name`, `rom_count`, `category`, `abbreviation`, `alternative_names`, `firmware_count`, and others.

### Game list

`GET /api/roms` → `CustomLimitOffsetPage[SimpleRomSchema]`. Its parameters (`roms/__init__.py:710-795`, filters in `handler/database/rom_filters.py:118`):

| Parameter | Default | Notes |
|---|---|---|
| `limit`, `offset` | 50, 0 | `limit` up to 1,000; RomP uses 500 |
| `rom_ids` | none | Since 5.5.0: exactly these games, in this order, instead of a page. Repeat it, up to 500 times. Games the user can't see are left out, filters don't apply, and `total` is `null` |
| `order_by`, `order_dir` | `""`, `asc` | Use `order_by=id` for stable paging |
| `updated_after` | none | Strictly after: `Rom.updated_at > updated_after` (`roms_handler.py:1672`) |
| `with_char_index` | **true** | A letter → position index for the web gallery |
| `with_filter_values` | | Gone since 5.5.0, which ignores it: the filter menus' values are at `GET /api/roms/filter-values`. RomP and the plugin still send it |
| `with_rom_id_index` | **true** | Every matching ROM ID in order; scans the whole result set |
| `with_total` | true | The count; free when `with_rom_id_index` is on |
| `with_provider_metadata` | **true** | When false, the per-provider metadata blobs (`igdb_metadata`, `ss_metadata`, …) come back `null` |
| `with_files` | false | Include each game's `files` |
| Filters | none | `platform_ids`, `collection_id`, `smart_collection_id`, `virtual_collection_id`, `search_term`, `last_played`, `statuses`, `favorite`, `group_by_meta_id`, `genres`, `regions`, … |
| `missing`, `physical` | none | `true` keeps only, `false` leaves out, games whose file is missing or physical games; unset includes both (`rom_filters.py:167-174`) |

**`search_term`** finds games that have every word of it in their name, file or folder name, or other names. Files inside a zip or folder aren't searched. On MariaDB and MySQL a word of a few letters or more is found only where one starts, and `_` and `'` inside a word don't end it. `|` separates searches (`_build_name_conditions`, 5.5.2).

RomP's library page (`client.rs:273-292`):

```
GET /api/roms?offset=500&limit=500&order_by=id&order_dir=asc&with_char_index=false&with_filter_values=false&with_rom_id_index=false&updated_after=2026-09-25T09%3A38%3A20%2B00%3A00
```

The plugin's collection page, from §8 plus the flags above:

```
GET /api/roms?collection_id=12&with_files=true&with_provider_metadata=false&with_char_index=false&with_filter_values=false&with_rom_id_index=false&order_by=id&order_dir=asc&limit=200&offset=0
```

Response:

```json
{
  "items": [ /* SimpleRomSchema */ ],
  "total": 4596,
  "limit": 500,
  "offset": 500,
  "char_index": {},
  "rom_id_index": []
}
```

`total` is `null` when both `with_rom_id_index` and `with_total` are false. The last page is the first one shorter than `limit`.

**`SimpleRomSchema`** has about 90 fields. The useful ones:

- **Identity:** `id`, `platform_id`, `platform_slug`, `platform_fs_slug`, `platform_display_name`, `name` (may be `null`; RomP falls back to the file name without its extension), `slug`.
- **File:** `fs_name`, `fs_name_no_tags`, `fs_name_no_ext`, `fs_extension`, `fs_path`, `fs_size_bytes`, `has_simple_single_file`, `has_nested_single_file`, `has_multiple_files`, `crc_hash`, `md5_hash`, `sha1_hash`.
- **Files:** `files`, an array of `RomFileSchema`, filled only with `with_files=true`.
- **On disk:** `is_physical` (added by hand, with no file), `missing_from_fs` (the last scan didn't find its file), and `has_file_on_disk` (neither of those). See [Physical, missing and renamed games](#physical-missing-and-renamed-games).
- **Changes:** `created_at`, `updated_at`.
- **Artwork:** `path_cover_small`, `path_cover_large`, `merged_screenshots`. These are server paths under `/assets/romm/resources/…`; fetch them relative to the base URL.
- **The user's own data:** `rom_user` (`last_played`, `now_playing`, `backlogged`, `status`, `is_main_sibling`, `rating`, …).
- **Versions of the same game:** `sibling_roms` (`id`, `name`, `fs_name_no_tags`, `fs_name_no_ext`, `is_main_sibling`): the games on the same platform matched to the same metadata ID (IGDB, ScreenScraper, …). They don't say whether a sibling has a file.
- **Metadata:** `metadatum` (genres, companies, release date, rating), and provider IDs (`igdb_id`, `ss_id`, `ra_id`, …).

**`RomFileSchema`:** `id`, `rom_id`, `file_name`, `file_path`, `file_size_bytes`, `full_path`, `is_top_level`, `crc_hash`, `md5_hash`, `sha1_hash`, `ra_hash`, `archive_members` (`[{name, size, crc_hash, md5_hash, sha1_hash}]` for a game that is one archive, else `null`; [Game files](#game-files)), and `category` (`game`, `dlc`, `hack`, `manual`, `patch`, `update`, `translation`, …). `category` comes from the top folder the file is in within the game's folder: a file at the top, or a game that's a single file, is `game`, and since 5.5.0 so is one in a folder that isn't a category (`Extras/`), which was `null` before (`default_category_to_game`, `responses/rom.py`). From 5.5 a patch format (`.ips`, `.bps`…) is always `patch`. A file has a `missing_from_fs` flag since 5.5.0, but nothing sets it for a game's file: a scan flags the game, or drops the file from a game that's still there (`sync_rom_files`, `handler/database/roms_handler.py`).

### Physical, missing and renamed games

- **Physical games** (RomM 5) are added by hand with `POST /api/roms/physical`, to catalogue a copy someone owns. They have `is_physical: true`, no files, and an `fs_path` ending in `.physical` that never exists on disk (`handler/scan_handler.py:91-110`). Nothing turns `is_physical` off: scanning the game's file makes a separate game with its own ID, a sibling when both are matched to the same metadata.
- **Missing games:** before reading new files, a platform scan flags every game whose file it can't find with `missing_from_fs: true`, and it clears the flag when a later scan finds the file (`endpoints/sockets/scan.py:1040-1045`, `mark_missing_roms` in `handler/database/roms_handler.py:2567`). An unmounted share flags a whole platform. A platform scan leaves physical games alone, but they're flagged too when a library scan finds no folder for their system (`mark_missing_platforms`, `handler/database/platforms_handler.py`), or when one is scanned by itself, so check `is_physical` first. A missing game keeps its file rows and hashes, but its files can't be downloaded.
- **Renames:** a new file that matches a missing game of its system is moved onto that game, which keeps its ID, collections and notes. It matches by CRC, MD5 and SHA-1 together, or else by title ID, or else, since 5.5.0, by file name, when no stored hash or title ID says it's another file (`handler/scan/reassociation.py`, `get_matching_missing_rom` in `handler/database/roms_handler.py`).
  - Of the systems the plugin syncs, RomM reads title IDs for N64 (`adapters/services/sigil.py`), and for DS when the server sets `ROM_CONVERTO_ENABLED`, which is off by default (`adapters/services/rom_converto.py`). Where there's none, a different dump becomes a new game, and so does a renamed file when RomM doesn't hash.
  - A different dump takes over the missing game's entry only when both have the same title ID. On N64 that's the cartridge's game code, which includes the region: a later revision takes over, and another region's version becomes a new game. Two games can share a code too, as Ocarina of Time and Master Quest do in Europe ([#6102](https://github.com/rommapp/romm/issues/6102)).

### One game

- **`GET /api/roms/{id}`** → `DetailedRomSchema`. It has every `SimpleRomSchema` field, with `files` always filled, plus `user_saves`, `user_states`, `user_screenshots`, `user_collections`, `all_user_*` and `download_formats`.
- **`GET /api/roms/identifiers`** → `[4596, 4597, …]`: every ROM ID the user can see. RomP compares it with its local copy to find games deleted on the server.
- **`GET /api/roms/by-hash`** with `crc_hash`, `md5_hash`, `sha1_hash` or `ra_hash` → `DetailedRomSchema` of the first game with any of those hashes, or with a file that has one; `404` when there's none. Neither RomP nor the plugin uses it.
- **`GET /api/roms/{id}/similar?limit=12`** (`limit` 1–50) → `[{rom: SimpleRomSchema, score, reasons: [{facet, value}]}]`.
- **`GET /api/recommendations?limit=24`** → the same items, each with `seed_rom_id` and `seed_rom_name` (the game the pick came from).
- **`PUT /api/roms/{id}/props`**, JSON `RomUserData` with every field optional: `now_playing`, `backlogged`, `status` (`incomplete`, `finished`, `completed_100`, `retired`, `never_playing`), `is_main_sibling`, `hidden`, `rating`, `difficulty`, `completion`, `pinned_media`. The query string can add `update_last_played=true` or `remove_last_played=true`. Returns `RomUserSchema`.
  - RomP sends `{}` with `update_last_played=true` to mark a game played.
  - To change play status it sends all three fields, with `"status": null` to clear one.

### Game files

`GET /api/roms/{id}/content/{file_name}`. Query:
- `file_ids`: comma-separated file IDs.
- `purpose`: `download` (the default) or `play`; it only changes how RomM's audit log records the fetch.
- `format`: the formats the client can read, such as `zso,iso`. When the stored file isn't in one of them, RomM sends a converted copy instead (5.4+, single files only). It needs both `ROM_CONVERTO_ENABLED` on the server and `converto.download_conversion_enabled` in `config.yml` (**Download-time conversion** in RomM's settings), and both are off by default. It converts disc, 3DS and Switch games, none of them for a system the plugin syncs (`OPERATIONS`, `adapters/services/rom_converto.py`). Not used by RomP.

`{file_name}` is the name the download is served under. RomP pushes it as a single escaped path segment, so `#`, `?` and `/` in names survive (`client.rs:615-631`):

```
GET /api/roms/4596/content/Tir%20Na%20Nog.tzx?file_ids=9811&purpose=download
Range: bytes=1048576-
```

What comes back depends on how many files are selected (`roms/__init__.py:1829-1855`):

- **One file**, which includes any request with a single ID in `file_ids`: nginx serves the file itself, so `Range` works and the answer is `206`. A range starting past the end gets `416`; one ending past it is served to the file's end (RFC 9110, §14.1.2).
- **Several files, with a `Range` header:** a cached ZIP, which can be resumed.
- **Several files, without `Range`:** a ZIP streamed by nginx's mod_zip, which can't be resumed.

RomP downloads one file at a time with its own `file_ids`, resuming with `Range`. It checks the result against the file's `sha1_hash`, or against `file_size_bytes` when there's no hash or the file is an archive (`download.rs:90-185`).

- **A zip's hashes aren't the zip's.** For an archive RomM can read, `crc_hash`, `md5_hash` and `sha1_hash` are computed over the files inside, in path order, so a hash database can match them (`handler/filesystem/roms_handler.py:1030-1102`). A downloaded zip never matches them: check its size, and each unpacked file against its entry in `archive_members`. An archive RomM can't read is hashed as its raw bytes, and lists no `archive_members`.
- **A zip in a game's folder doesn't list `archive_members`,** even when RomM hashes it, and its hashes are those of the biggest file inside (`get_rom_files` and `_calculate_rom_hashes`, `handler/filesystem/roms_handler.py`; the same on `master` on 2026-12-28). The exception is a lone zip that RomM moved into a folder itself, as it does when someone uploads a manual for the game: it keeps its list and hashes until RomM next hashes it (`promote_single_file_to_folder`, `handler/rom_conversion.py`).
- **A zip last hashed before RomM 4.9.0 has hashes but no `archive_members`.** 4.9.0 added the list without filling it in, and a quick scan keeps the old row while the file's size and date are the same (`_flat_file_unchanged`, `handler/filesystem/roms_handler.py`). A **Recalculate hashes** scan reads it again.

### Firmware

`GET /api/firmware` (optional `platform_id`) → array of `FirmwareSchema`: `id`, `platform_id`, `file_name`, `file_name_no_tags`, `file_name_no_ext`, `file_extension`, `file_path`, `full_path`, `file_size_bytes`, `crc_hash`, `md5_hash`, `sha1_hash`, `is_verified`, `missing_from_fs`, `created_at`, `updated_at` (`endpoints/firmware.py`, `get_platform_firmware`; `endpoints/responses/firmware.py`). Checked against RomM `master` on 2026-12-06.

- **Without `platform_id`** it returns every firmware file the user can see, on every system, unpaged. It gives the system only as `platform_id`, so its slug comes from `GET /api/platforms`.
- **Names are the uploader's.** Firmware lives in `bios/<system>/` in the library (`filesystem.structure.firmware`), under the name it was uploaded or scanned with. A file can sit under the wrong system: one server seen had the ColecoVision BIOS as `BIOS.col` under `gamegear`.
- **Hashes are always there.** A scan computes MD5, SHA-1 and CRC for every firmware file, whatever `filesystem.skip_hash_calculation` says (`handler/filesystem/firmware_handler.py`, `calculate_file_hashes`).
- **`is_verified`** is true when the file matches `backend/models/fixtures/known_bios_files.json`, keyed `<system>:<file name>`: by that key with size and a hash, or else by size and MD5 or SHA-1 under any name (`models/firmware.py`, `verify_file_hashes`). Uploads set it, and so does a scan, for each file it hashes (`_identify_firmware`, `endpoints/sockets/scan.py`). The list has no Neo Geo Pocket entry.

`GET /api/firmware/{id}/content/{file_name}` → the file's bytes. The `{file_name}` segment isn't checked against the file; the download is named after RomM's. A file missing on disk is a `404`. It needs `firmware.read`, or nothing when the server sets `DISABLE_DOWNLOAD_ENDPOINT_AUTH`. There's no endpoint that downloads several firmware files at once.

- **Pieces:** it's served by Starlette's `FileResponse` (`get_firmware_content` in `endpoints/firmware.py`), not nginx. Starlette 1.10.0, the version in RomM's `uv.lock`, answers one `Range` with `206`, serves a range ending past the file to its end, and answers a range starting at or past the end with `416` (`starlette/responses.py`, `_parse_range_header`). Checked against RomM `master` on 2026-12-13.

### Collections

- **`GET /api/collections`** (optional `updated_after`) → array of `CollectionSchema`:
  - `id`, `name`, `description`, `rom_ids`, `rom_count`;
  - `is_public`, `is_favorite`, `is_smart`, `is_virtual`;
  - `user_id`, `owner_username`;
  - `created_at`, `updated_at`;
  - `path_cover_small`, `path_cover_large`.
- **`GET /api/collections/smart`** → `SmartCollectionSchema` (adds `filter_criteria`, `filter_summary`). **`GET /api/collections/virtual?type=…`** → `VirtualCollectionSchema`, whose `id` is a string, not a number.
- **`GET /api/collections/{id}`** → one `CollectionSchema`, or `404` when the user can't see it (deleted, or another user's private one). The plugin reads the Pocket collection this way, and can use its `rom_ids` and `updated_at` as a quick check for changes.
- **Whose:** `GET /api/collections` returns the user's own collections and other users' public ones (`CollectionSchema.for_user`: `c.user_id == user_id or c.is_public`). A client tells them apart by `user_id`. Without `me.read`, the user's ID comes from the device: `GET /api/devices/{device_id}` returns `DeviceSchema`, which includes `user_id` (`endpoints/responses/device/__init__.py`, checked on `master` 2026-12-06).
- **`POST /api/collections`** takes a **multipart form**, not JSON:
  - Query string: `is_public` and `is_favorite`.
  - Form fields: `name` (plus optional `description`, `url_cover`, and an `artwork` file).
  - Returns the new `CollectionSchema`.
  - `409` when the user already has a collection with that name (`add_collection` in `endpoints/collections.py`). The check is a database lookup by name, so on MariaDB, which RomM's example setup uses, it ignores capitals: "analogue pocket" takes the name "Analogue Pocket". `name` is a `Form` field, so the body could be URL-encoded too; the plugin sends multipart.

  ```
  POST /api/collections?is_public=false&is_favorite=false
  Content-Type: multipart/form-data; boundary=…

  --…
  Content-Disposition: form-data; name="name"

  Analogue Pocket
  --…--
  ```

- **`PUT /api/collections/{id}`** is also a multipart form, and `rom_ids` is **required**: a JSON array as text, such as `[1,2,3]`. It replaces the collection's games, so renaming means sending the current `rom_ids` back with the new `name`. RomP reads the collection first for this (`client.rs:567-581`).
- **`POST /api/collections/{id}/roms`** and **`DELETE /api/collections/{id}/roms`** take JSON `{"rom_ids": [7]}` and return the updated `CollectionSchema`. Use these to add or remove games without replacing the list.
- **`DELETE /api/collections/{id}`** → empty.

### Saves

The save rules (slots, `409`, pruning) are in [Architecture.md §8.2](../Architecture.md#82-save-rules-that-matter). This section is the wire format.

**`GET /api/saves?rom_id=5&slot=autosave&device_id=…`** (also `rom_ids`, `platform_id`) → array of `SaveSchema`:

```json
{
  "id": 1, "rom_id": 5, "user_id": 1,
  "file_name": "Zelda.srm", "file_size_bytes": 8192,
  "slot": "autosave", "emulator": "snes9x", "content_hash": "3f2a…",
  "created_at": "2026-09-26T10:00:00+00:00", "updated_at": "2026-09-26T10:00:00+00:00",
  "download_path": "…", "screenshot": null, "origin_device_id": "c1a2…",
  "device_syncs": [{"device_id": "c1a2…", "device_name": "Analogue Pocket", "last_synced_at": "…", "is_untracked": false, "is_current": true}]
}
```

Several emulators' saves can share a slot. RomP picks its own by `emulator` and takes the newest by `updated_at` (`saves.rs:114-118, 534-543`).

**`POST /api/saves`**: all the metadata goes in the **query string**, and the file goes in multipart field `saveFile` (`saves.py:259-300`):

| Query parameter | Notes |
|---|---|
| `rom_id` | Required |
| `slot` | Up to 255 characters |
| `emulator`, `core` | Up to 50 characters each |
| `emulator_version`, `core_version` | Up to 100 characters each |
| `device_id` | Needs `devices.write` too; turns on the conflict check |
| `content_hash` | RomM 5.4 records it as the version this device holds |
| `overwrite` | Default `false`; `true` skips the conflict and same-content checks |
| `session_id` | Optional; RomP never sends it outside tests |
| `autocleanup`, `autocleanup_limit` | Default `false`, 10 |

```
POST /api/saves?rom_id=5&slot=autosave&emulator=snes9x&device_id=dev&overwrite=false&content_hash=3f2a…
Content-Type: multipart/form-data; boundary=…

--…
Content-Disposition: form-data; name="saveFile"; filename="Zelda.srm"

<bytes>
--…--
```

An optional `screenshotFile` part can go alongside. The response is the new `SaveSchema`, or **409** `{"detail": "…"}` when the slot's newest save isn't the one this device last synced.

**`content_hash`** is the lowercase hex MD5 of the file. For a ZIP, RomP hashes it the way it says RomM does: one `name:md5` line per file inside the ZIP, sorted, joined with `\n`, then MD5 of that (`saves.rs:16-41`).

**`GET /api/saves/{id}/content?device_id=…`** → the save's bytes. Other parameters:
- `optimistic`: default `true`. With a `device_id`, RomM records the device as holding this version as soon as it downloads (`saves.py:660-673`). RomP sends `optimistic=true`, which changes nothing.
- `session_id`.
- `core`, `option`, `profile`, `companion`: RomM's save conversion, unused by RomP.

**`POST /api/saves/{id}/downloaded`**, JSON `{"device_id": "…", "content_hash": "…"}` → `SaveSchema`. This tells RomM the device holds this exact version. It exists from RomM 5.4; RomP only logs a failure.

### Save channels and snapshots

RomM 5.5 (#5198) keeps saves in **channels**. A channel is one playthrough of one game file, owned by one user, and points at its current **snapshot**: a fixed checkpoint holding an optional save and a bank of states (`models/channel.py`, `models/snapshot.py`). Read at tag `5.5.2`.

- **Keyed to a file, not a game.** A channel records its file's SHA-1, or its name and size when RomM has no hash (`handler/snapshots/file_key.py`). A push names the file by `rom_file_id`. A push into a channel of another file gets `422`, "the channel belongs to another game" (`handler/snapshots/write.py:312`). RomM moves channels to a new file only when its own converter (rom-converto) replaces one (`move_channels`, `snapshots_handler.py:202`). A file replaced in the library leaves its channels on the old key. `GET /api/roms/{id}` lists the user's channels on the game, whatever their file, then other users' public ones, in `user_channels`.
- **A channel stores only its key, not a file ID.** The `rom_file_id` a `ChannelSchema` reports is the game's file whose key matches today (`get_channel_files`, `snapshots_handler.py:988`), and a listing by `rom_file_id` matches channels on that file's current key (`get_channels_for_file`). A rescan keeps a file's ID when its bytes change, matching rows by path (`sync_rom_files`, `handler/database/roms_handler.py:3139`), and writes its new hashes. A channel on the old contents then reports `rom_file_id: null`, isn't listed by that file's ID, and a push naming the file into it gets `422`. With hashing off, the key is name and size, so a change that keeps the size keeps the channel on the file.
- **Labels** are free text up to 255 characters, and not unique.
- **Kinds:** `channel` (on the line), `branch` (a push that lost a race, kept) and `archival` (left behind when a channel is deleted).
- **Retention:** each channel keeps its newest `SNAPSHOT_RETENTION` (10) `channel` snapshots, plus pinned ones and the current. An unpinned branch is deleted after `SNAPSHOT_BRANCH_LIFETIME_DAYS` (30) (`handler/snapshots/retention.py`; `snapshots_handler.py:1153-1190`). The heartbeat reports both under `SAVE_SYNC`. The snapshot a device holds isn't kept: past the newest 10, it's pruned like any other (`prune_channel`). A push whose parent is gone, which is its `expected_current_id` when it names no `parent_snapshot_id`, gets `404`, "Parent snapshot not found" (`_expected_and_parent` and `_plan`, `write.py:245-342`), as does one whose parent is pruned while it's stored (`_hold_planned_rows`, `write.py:709`).
- **A save's `shape`, `format` and `emulator` may each be `null`** (`models/assets.py:183-193`), but a push sending a save by hash must name its `shape` and `format` (`_one_source`, `endpoints/snapshots.py:181`), so only `emulator` is left out in practice. A new save row takes its `emulator` from the push's manifest, as the snapshot does (`write.py:512`). **RomM reuses save rows by hash:** a push of bytes the user already has on the game, in any of their channels, holds that save row, with the `emulator`, `shape` and `format` of whoever sent them first (`get_saves_by_hash`, `_plan`). So a snapshot's own `emulator` says who pushed it; its save's says who first sent its bytes. A `200` for a save with the same identity doesn't compare emulators either (`_same_save_identity`). A restore in the Save data tab is a push naming the old snapshot as parent and leaving the save out, so the new snapshot reuses the parent's save row, fields and all, and takes the parent's `emulator` (`restoreManifest` in `frontend/src/utils/snapshots.ts`; `_plan`). A restore of another user's snapshot copies its save into a new row naming no emulator (`copied_part`). With sigil installed, a `SINGLE`, `native` memory card (psx, ps2, gamecube) holding other games' saves is cut to the game's own part and stored as `neutral` (`own_saves_only`, `handler/snapshots/shared_card.py`). A legacy slot upload bridged into a channel gets `format: native`, its file's shape and the emulator the client named, if any (`handler/snapshots/bridge.py`). It reaches a channel only when its slot is the channel's label (`handler/snapshots/legacy.py`), and becomes the current only when `may_load` allows: not when it names another emulator than the current's. RomM itself reads a missing format as native (`snapshots_handler.py:506`) and a missing emulator as one any client might load.
- **Snapshots can't be deleted.** There's no `DELETE /api/snapshots/{id}`. A channel's save goes away with a push of `"save": null`, or when the channel is deleted, which keeps its current and pinned snapshots as archival ones. Restoring an older snapshot in RomM's Save data tab makes a new snapshot, so a channel's current never goes back to an older ID.
- **What a device holds:** for each device and channel, RomM records the snapshot the device holds and the current it last saw (`models/device_channel_sync.py`). A push records the device as holding what it pushed, or the current when the push changed nothing. `GET /api/snapshots/{id}?hold=true` records a download, and so does downloading a channel's current save with a `device_id` (`record_device_holds_save`). Listing channels, or a channel's first page of history, records the current as seen.

**`GET /api/channels?rom_file_id=5678&rom_file_id=…`** (also `rom_id` for physical games, `channel_id`, `detached_platform_id` and `device_id`) → array of `ChannelSchema`: the caller's channels on those files, empty ones included.

```json
{
  "id": "0193b8e2-…", "label": "analogue-pocket-6f1c5d0e", "is_public": false, "is_hardcore": false,
  "is_own": true, "owner_username": "…", "current_snapshot_id": 991, "rom_id": 1234,
  "rom_file_id": 5678, "created_at": "…", "updated_at": "…", "snapshot_count": 3,
  "current": null
}
```

`current` is null while the channel is empty, and otherwise a `SnapshotSchema`. A single unknown or hidden ID fails the whole request with `404`.

**`SnapshotSchema`:** `id`, `digest` (`sha256:…`), `kind`, `parent_snapshot_id`, `channel_id`, `author_user_id`, `device` (`{id, name, client, is_own}` or `null`), `emulator`, `rom_id`, `rom_sha1`, `save_target`, `is_hardcore`, `is_pinned`, `pin_count`, `is_public`, `created_at`, `held_by` (`[{device, synced_at}]`), `save`, `states` and `thumbnail`. `save` is `null` when the snapshot has none, or:

```json
{
  "id": 4, "file_name": "Metroid Fusion (USA) [2026-12-22_11-54-46-783].sav", "file_size_bytes": 65536,
  "content_hash": "3f2a…", "identity_hash": "…", "shape": "SINGLE", "format": "native",
  "emulator": "analogue-pocket", "emulator_version": null, "core": null, "core_version": null,
  "download_path": "/api/saves/4/content?timestamp=…&name=…", "screenshot": null
}
```

**`POST /api/channels`**, JSON `{"rom_file_id": 5678, "label": "…", "id": "<uuid>"}` → `201` `ChannelSchema`. `id` is optional: a client may pick it, so a channel it made offline keeps it, and one already taken gets `409`. A first push with an unknown `channel_id` and a `label` makes the channel too.

**`POST /api/snapshots`** (`device_id` optional, the token's device by default): multipart, with a `manifest` part (JSON, as a text field or a file) and a `save` part holding the bytes. Optional parts: `save_screenshot` and `state:<core>:<slot>`.

```json
{
  "rom_file_id": 5678,
  "channel_id": "0193b8e2-…",
  "label": "analogue-pocket-6f1c5d0e",
  "expected_current_id": 991,
  "save": {"hash": "3f2a…", "shape": "SINGLE", "format": "native"},
  "emulator": "analogue-pocket"
}
```

- `save.hash` is the lowercase hex MD5 of the `save` part, and a mismatch gets `422`. A `SINGLE` save travels raw; `MULTI` and `FOLDER` travel as a zip, and RomM checks which the bytes are (`_assert_shape`). `format` is `native` or `neutral` ([save-conversion.md](save-conversion.md)).
- `"save": null` writes a snapshot with no save; leaving `save` out carries the parent's. `"save": {"copy_of": <save id>}` copies one of the user's saves in without uploading it.
- `expected_current_id` is the current the push builds on; `null` expects an empty channel. Left out, RomM takes the current the device last saw, then the snapshot it holds, then an empty channel (`_expected_and_parent`, `write.py:245`).
- `parent_snapshot_id` defaults to `expected_current_id`. States the manifest doesn't list carry over from the parent.
- The `save` part may be left out when RomM already has that hash for the game. When it doesn't, the answer is `400` `{"missing": ["save"]}`.
- **RomM renames the save it keeps:** the save's `file_name` is the `save` part's file name with the upload time added, in the server's time zone, to the millisecond. A push of `Mario Golf (U) [C][!].sav` from a real Pocket became `Mario Golf (U) [C][!] [2026-12-22_11-54-46-783].sav`, its snapshot's `created_at` being `2026-12-22T17:54:46+00:00` (RomM 5.5.2, on a server at UTC−6). The bytes and `content_hash` are unchanged.
- `emulator` must be usable as one folder name (`check_emulator_folder_name`, `utils/uploads.py:77`), up to 50 characters.

Answers (`endpoints/snapshots.py:638-660, 778-797`; `handler/snapshots/write.py:750-855`):

| Status | Body | Meaning |
|---|---|---|
| `201` | `SnapshotSchema` | The push is the new current |
| `200` | The current's `SnapshotSchema` | Nothing new: the push has the current's content, or a save with the same identity (only a clock or scratch RAM moved). The device now holds the current |
| `409` | `{"current": SnapshotSchema or null, "branch": SnapshotSchema, "reason": "moved" or "moved_from_older"}` | The current isn't `expected_current_id`. The push is stored as a branch, which the device now holds; the current doesn't change |
| `409` | `{"hardcore_downgrade": true}` | A save that isn't hardcore over a hardcore current |
| `400` | `{"missing": [...]}` | The manifest names content that was neither sent nor already held |
| `404` | | The file, channel or parent isn't visible to the caller |
| `422` | `{"rom_file_id": "…"}` or `{"manifest": "…"}` | A channel of another file, a new channel without a label, content that doesn't match its hash, or a bad manifest |

**`GET /api/snapshots?channel_id=…&limit=50&cursor=<id>`** → `SnapshotSchema` array, newest first, up to 100 a page.

**`GET /api/snapshots/{id}?hold=true`** → `SnapshotSchema`, and records it as the device's held snapshot.

**`PATCH /api/snapshots/{id}`**, JSON `{"is_pinned": true}` → `SnapshotSchema`. Any reader may pin. A pinned snapshot, branch or not, is never pruned.

**A snapshot's save:** `GET /api/saves/{save.id}/content` gives its bytes. With a `device_id`, RomM records the device as holding the channel's current when that is the save. `download_path` is the same route with a cache-busting query.

**Other channel calls:** `PATCH /api/channels/{id}` `{label, is_public}` (owner only). `DELETE /api/channels/{id}` → `204` (owner only). `POST /api/channels/{id}/attach` `{rom_file_id}` gives a channel whose game was deleted a file again (`409` when it has one, `422` across systems). `DELETE /api/channels/{id}/held` forgets what the device holds.

**Slots on 5.5:** `POST /api/saves?slot=…` still works.
- Each upload to a slot gets a file name of its own, so it never rewrites a save a snapshot holds. It becomes the next snapshot in the channel labelled after the slot (`autosave` and `default` map to `default`, `handler/snapshots/legacy.py:21`), keyed to the game's `channel_file_id` (`handler/snapshots/bridge.py`).
- An upload identical to an older version is made the newest (`saves.py:533-571`), which fixes 5.4's quirk.
- A legacy write that would rewrite a held save gets `409`, "belongs to a sync channel" (`handler/asset_store.py:216`).
- RetroArch's WebDAV sync serves a channel's current only when it's native and its own core wrote it (`snapshots_handler.py:470-506`).

### States and screenshots

- **`GET /api/states?rom_id=5`** → array of `StateSchema`: `id`, `rom_id`, `file_name`, `emulator`, `core`, `updated_at`, and `screenshot` (`{id, …}` or `null`).
- **`POST /api/states`** works like a save upload:
  - Query string: `rom_id`, `emulator`, `core`, `core_version`, `device_id`.
  - Multipart: `stateFile`, plus an optional `screenshotFile`.
  - Returns `StateSchema`.
- **`GET /api/states/{id}/content`** → bytes.
- **`POST /api/states/delete`**, JSON `{"states": [3, 4]}` → the deleted IDs.
- **`PUT /api/states/{id}/labels`**, JSON `{"labels": ["…"]}`, replaces a state's labels: up to 20, of up to 255 characters.
- **A lost file stays marked.** When RomM notes that a state's file is gone (`missing_from_fs`, which only its RetroArch sync does), uploading the state again stores the file but doesn't clear the mark (`store_state_file`, 5.5.2). `GET /api/states/{id}/content` tells whether the file is there: `404` when it isn't.
- **`POST /api/screenshots?rom_id=7`**, multipart `screenshotFile` (RomP sends `image/png`) → `ScreenshotSchema`.
- **`GET /api/screenshots/{id}/content`** → bytes.

### Memory cards

RomM's saves for the emulators it streams, which belong to a user rather than a game. The plugin keeps system saves in them ([system-saves.md](system-saves.md)). Read from RomM 5.5.2. On `master` on 2026-12-30 the calls the plugin makes work the same.

- **`GET /api/memory-cards?emulator=…`** → the user's own `MemoryCardSchema`s, the last changed first (`updated_at`): `id`, `user_id`, `emulator`, `platform_id`, `name`, `slot`, `is_public`, `created_at`, `updated_at`. An upload moves one to the front, but so does renaming it or making it public, so the first isn't always the last uploaded to. Those on a system hidden from the user are left out.
- **`POST /api/memory-cards`**, JSON `{"name": "…", "emulator": "…", "platform_id": 4, "is_public": false}` → `MemoryCardSchema`, with no version yet.
  - `name` up to 255 characters, and not unique. `emulator` up to 50, matching `^[A-Za-z0-9][A-Za-z0-9 ._-]*$`, or `400`.
  - `platform_id` may be left out. `404` when the user can't see that system.
- **`GET /api/memory-cards/{id}/versions`** → its versions, newest first: `id`, `memory_card_id`, `file_name`, `file_size_bytes`, `content_hash` (may be `null`), `download_path`, `missing_from_fs`, `created_at`, `updated_at`. Listing them checks that each file is still there. IDs go up with each upload, whichever RomM memory card it's to, so they tell which of two versions is newer.
- **`POST /api/memory-cards/{id}/versions`**, multipart `cardFile`, a zip of up to 256 MiB, unpacked too → the new version. Not a zip, or one with a path outside its folder or a symlink, gets `400`; too big, `413`.
  - It's always the newest version, even when it's the same as an older one. Nothing deletes old versions, and there's no conflict check.
- **`content_hash`** is over what the zip holds, not the zip: the MD5 of a `<name>:<MD5 in hex>` line for each file, sorted by name and joined by `\n` (`hash_zip_contents`, `backend/handler/filesystem/assets_handler.py`). So it can be worked out from the files, however they're compressed.
- **`GET /api/memory-cards/{id}/content`** → the newest version's zip, `404` when there's none. `GET /api/memory-cards/versions/{id}/content` → an older one.
- **`PUT /api/memory-cards/{id}`** renames, `PUT …/visibility` makes it public or private. The emulator and system can't be changed.
- **`POST /api/memory-cards/delete`**, JSON `{"cards": [3]}`. One version can't be deleted on its own.

### Play tracking

**`POST /api/play-sessions`**, JSON:

```json
{"device_id": "c1a2…", "sessions": [{"rom_id": 7, "start_time": "2026-09-30T10:00:00+00:00", "end_time": "2026-09-30T10:30:00+00:00", "duration_ms": 1800000}]}
```

→

```json
{"results": [{"index": 0, "status": "created", "id": 1}], "created_count": 1, "skipped_count": 0}
```

A session's `status` is `created`, `duplicate` or `error`. A session may also carry a `save_slot`.

- **`GET /api/play-sessions?rom_id=7&limit=100&offset=0`** (also `device_id`, `start_after`, `end_before`) → a plain array of `PlaySessionSchema`. Page through it until a page comes back shorter than `limit`.
- **`POST /api/activity/heartbeat`**, JSON `{"rom_id": 7, "device_id": "…"}` → `ActivityEntrySchema`. This marks the game as being played now on that device.
- **`DELETE /api/activity/heartbeat?device_id=…`** clears it.

### Devices and Install on device

- **`DELETE /api/devices/{device_id}`** → 204, no body. It deletes the device, its tokens, its save-sync records and its waiting install requests (`device/__init__.py`, `delete_device`). The permission check comes first (403 without `devices.write`), then a token bound to another device gets a 404.
- **`PUT /api/devices/{device_id}`**, JSON `DeviceUpdatePayload` with every field optional. RomP sends only `{"capabilities": {"remote_install": true}}` to offer the device in RomM's "Install on device", and `false` to withdraw it. Returns `DeviceSchema`. RomP only does this when the heartbeat's `DEVICE_INSTALL.ENABLED` is true.
- **`POST /api/devices/{device_id}/installs/claim`** (no body) → array of `InstallRequestSchema`. It takes every request waiting for the device and returns everything the device holds, oldest first. Only the device's own token can claim. RomM shows the device as online for 90 seconds after (`mark_claimed`, `endpoints/sockets/devices.py`), as it does while the device holds a [socket](#device-socket).

  ```json
  [{"id": "r1", "user_id": 1, "device_id": "c1a2…", "rom_id": 7, "file_ids": [3, 4], "status": "taken", "reason": null, "created_at": "…", "updated_at": "…"}]
  ```

  An empty `file_ids` means the whole game.

- **`PUT /api/devices/{device_id}/installs/{request_id}`**, JSON `{"status": "done", "reason": null}` → `InstallRequestSchema`.
  - The statuses are `pending`, `taken`, `done`, `already_installed`, `failed` and `cancelled`; a client reports `done`, `already_installed` or `failed`.
  - `reason` is at most 500 characters (`responses/device/install.py:18`).

### Device socket

RomP hears about installs the moment they're queued, over Socket.IO 5 on Engine.IO 4, as text frames on a WebSocket (`romm/device_socket.rs`, `romm/socketio.rs`):

- **URL:** `wss://<base>/ws/socket.io/?EIO=4&transport=websocket` (`ws://` for `http://`).
- **Joining:** the server opens with `0{"sid":…,"pingInterval":25000,"pingTimeout":20000}`. The client joins the channel with `40/devices,{"token":"rmm_…"}`.
- **Accepted:** `40/devices,{"sid":…}`. **Refused:** `44/devices,{"message":…}`; reconnecting won't help.
  - Only a token bound to a device, holding `devices.read`, is let in (`sockets/devices.py:105-120`).
- **Keep-alive:** the server sends `2` (ping); the client answers `3` (pong). Silence for `pingInterval + pingTimeout` means the link is gone.
- **Events:**
  - `42/devices,["install:queued",{"id":"r1","rom_id":7}]`
  - `42/devices,["install:cancelled",{"id":"r1","rom_id":7}]`
  - Both are sent to that device's room only (`sockets/devices.py:176-197`). RomP answers a connect or a queued event by claiming (above).

The plugin can't hold a socket open between runs, so it claims at the start of each sync instead ([Architecture.md §11](../Architecture.md#11-install-on-device)).

### Notifications

These exist from RomM 5.4 on; older servers answer `404`, which RomP treats as "none".

- **`GET /api/notifications`** → array of `NotificationSchema`, newest first: `id`, `kind`, `level`, `title`, `body`, `link`, `icon`, `data`, `actor`, `read_at`, `created_at`. A known `kind` comes with no `title`; the client words it.
- **`POST /api/notifications/read`**, JSON `{"ids": [3, 4]}` (`null` means all) → empty. RomP sends at most 200 IDs per call.
- **`DELETE /api/notifications/{id}`** dismisses one; **`DELETE /api/notifications`** dismisses all.

## Gotchas

1. **`/api/roms` is heavy by default.** `with_char_index` and `with_rom_id_index` default to true, and the ID index scans the whole result set on every page. Turn both off, and `with_provider_metadata` too, unless the client needs them. This matters for the plugin: Extism caps a response at 50 MB.
2. **`updated_after` is strictly after,** and the client's clock may disagree with the server's. RomP stores the server's `Date` header minus 60 seconds as the next cursor (`sync.rs:8-12, 160-195`).
3. **Escape `+` in times.** In a query string an unescaped `+` reads as a space, so `+00:00` has to be sent as `%2B00%3A00`. `reqwest`'s `.query()` does this; a URL built by hand must too, or can send `Z` instead.
4. **Collections take multipart forms,** with flags in the query string. `PUT /api/collections/{id}` replaces the game list and requires `rom_ids` as JSON text. Use `POST`/`DELETE …/roms` to add or remove games.
5. **Uploads put metadata in the query string,** not in the form. Only the file parts (`saveFile`, `stateFile`, `screenshotFile`) are multipart.
6. **`device_id` costs permissions:** on save calls it also needs `devices.read` (list, download) or `devices.write` (upload) (`saves.py:296, 546, 904`).
7. **File names go in the path,** so escape them as one segment.
8. **Defaults RomP restates:** `optimistic=true` on save downloads and `purpose=download` on game files are already the defaults.
9. **Length limits:** `slot` 255, `emulator` 50, install `reason` 500.
10. **Endpoints differ by version:** 5.4 added notifications, installs, `content_hash` on uploads and `POST /api/saves/{id}/downloaded`. 5.5 added channels, snapshots and save conversion. On older servers check the heartbeat version, or treat `404` as "not supported".
11. **No hash is `""`, not `null`.** RomM stores an empty string for each hash it didn't compute: with `filesystem.skip_hash_calculation: true` in its config, on platforms in `NON_HASHABLE_PLATFORMS` (Switch, PS3 to PS5, PC and the like; no cartridge systems), and for 0-byte files (`handler/filesystem/roms_handler.py:86, 221-231`). Older rows can be `null`. Treat both as no hash.
12. **Physical and missing games come back by default.** Read `is_physical` and `missing_from_fs` on each game, and skip those games. Don't leave them out with `physical=false&missing=false`: a game is flagged missing when a scan can't find its file, such as on a share that wasn't mounted, so leaving it out makes it look gone from the collection, and the plugin would remove it from the Pocket.
13. **A zip's MD5 isn't the zip's.** RomM hashes the files inside an archive, not the archive itself, so check a downloaded zip by its size ([Game files](#game-files)).
14. **Send `expected_current_id` with every push.** Left out, RomM takes the current the device last saw, and listing channels records that. A push after a listing would then replace a current the device never synced. RomP always sends it (`crates/romp-app/src/romm/snapshots.rs`).
15. **One unknown ID fails a channel listing.** `GET /api/channels` answers `404` for the whole request when any `rom_file_id` or `channel_id` in it is unknown or hidden, so a game deleted from RomM breaks a listing of many.
16. **A channel belongs to one file.** When RomM's file for a game is replaced, the game's channels stay on the old file, and pushing to them with the new one gets `422`. Start a new channel on the new file; `"save": {"copy_of": …}` carries the save across without uploading it.
17. **Branches expire.** An unpinned branch is deleted after 30 days. Pin a branch that holds a copy to keep.
18. **`download_path` is root-relative.** It starts with `/api/`, so joining it onto a server under a sub-path drops the sub-path. Build `api/saves/{id}/content` from the save's ID instead.
19. **A save that starts like a zip is taken as one.** RomM reads bytes as a zip when an archive starts at the first byte (`PK\x03\x04`), so a `SINGLE` save that happens to start that way fails the shape check.

## Compared with Architecture.md §8

- **The game list call** (`GET /api/roms?collection_id=…&with_files=true…`) should add `with_char_index=false&with_rom_id_index=false&with_provider_metadata=false&order_by=id&order_dir=asc` (gotcha 1).
- **§9.3's "games with `updated_after` the last sync"** should take "the last sync" from the server's clock, and send the time escaped or with `Z` (gotchas 2 and 3).
- **The save rows** moved from 5.4's slots to channels and snapshots on 2026-12-15, when the plugin began requiring RomM 5.5. They match RomM 5.5.2's source ([Save channels and snapshots](#save-channels-and-snapshots)).
- **Everything else in the §8 table matches RomM's source,** including `device_id` in the token response.

## Sources

- **RomM**, `rommapp/romm` at `c9d06c8`:
  - routes in `backend/endpoints/` (`device/auth.py`, `device/install.py`, `roms/__init__.py`, `saves.py`, `collections.py`, `sockets/devices.py`, …);
  - schemas in `backend/endpoints/responses/` and `frontend/src/__generated__/models/`;
  - app setup in `backend/main.py`, `docker/nginx/templates/default.conf.template`.
- **RomP**, `RompEmu/RomP` at `1f16682`, in `crates/romp-app/src/`: `romm/client.rs` (every call, with wiremock tests), `romm/types.rs`, `romm/pairing.rs`, `romm/device_socket.rs`, `romm/socketio.rs`, `sync.rs`, `download.rs`, `saves.rs`. GPL-3.0-or-later: read for behaviour, not copied.
- **RomM 5.5.2** (tag `5.5.2`), for channels and snapshots: `backend/endpoints/{channels,snapshots,saves}.py`, `backend/endpoints/responses/snapshots.py`, `backend/handler/snapshots/` (`write.py`, `manifest.py`, `file_key.py`, `legacy.py`, `bridge.py`, `retention.py`), `backend/handler/database/snapshots_handler.py`, `backend/models/{channel,snapshot,device_channel_sync}.py`, and the 5.5.0 release notes. For the corrections of 2026-12-28: `backend/endpoints/responses/{base,rom}.py`, `backend/endpoints/roms/__init__.py`, `backend/endpoints/sockets/{devices,scan}.py`, `backend/handler/auth/permissions_map.py`, `backend/handler/filesystem/roms_handler.py` and `backend/handler/scan/reassociation.py`.
- **RomP**, `crates/romp-app/src/romm/snapshots.rs` and `channels.rs` (read 2026-12-13 and 2026-12-15).
- RomM's route list was pulled from source with Python's `ast` module, without running RomM.
