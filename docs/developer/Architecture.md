# Architecture: RomM Sync, a Pocket Sync plugin

**Status:** draft, revised 2026-11-18 after a design review, on 2026-11-23 to keep the server address and sign-in on the card, in `romm-sync/server.json`, on 2026-12-06 to copy BIOS files in M2, on 2026-12-15 to require RomM 5.5 and sync saves through its channels and snapshots, on 2026-12-24 to sync Neo Geo games in Darksoft format, and on 2026-12-30 to back up system saves. Terms follow [GLOSSARY.md](../../GLOSSARY.md). Decisions with lasting trade-offs are in [docs/developer/adr/](adr/). [Open questions](#19-open-questions) lists what is still undecided.

## 1. Purpose

A plugin for [Pocket Sync](https://github.com/neil-morrison44/pocket-sync) that keeps an Analogue Pocket in step with a self-hosted [RomM](https://github.com/rommapp/romm) library:

- **Games:** the games in the Pocket's RomM collection are copied onto it, and games taken out of the collection are removed.
- **Saves:** the Pocket's in-game saves go to RomM and come back from it, so a lost or replaced card loses nothing. When both copies changed since the last sync, you choose which one to keep.

No tool does this today. Pocket Sync manages cores, firmware and save backups, but games are copied by hand or from local folders. RomM's own clients (Grout, Argosy, RomM Desktop) run on devices with a network; the Pocket has none.

## 2. Scope

### First stable release (v1)

1. Sign in to RomM by pairing each Pocket as its own RomM device.
2. Mirror one regular RomM collection onto the Pocket: add, update, rename and remove games.
3. Sync the Pocket's in-game saves with RomM, both ways, in channels of the Pocket's own, asking only when both copies changed.
4. Never lose data: no half-written games, no deleted files the plugin didn't write, and the copy not chosen in a save conflict is always kept.
5. Keep slow SD card work to a minimum: download, unpack and check on the computer's disk, then copy finished files to the card.
6. Every single-file cartridge system whose RomM-to-Pocket mapping is confirmed.
7. The BIOS files the Pocket's games need, from RomM's firmware.
8. Neo Geo games in Darksoft format, with their BIOS files and memory card saves ([9.6](#96-neo-geo-games)).
9. A backup in RomM of the Memories (save states) cores make, for players who turn it on ([10.8](#108-memories)).
10. A backup in RomM of system saves, the saves every game of a system shares ([10.9](#109-system-saves)).

### Later milestones

- **Install on device** (M6): designed in [section 11](#11-install-on-device), built after v1.
- **Shared saves:** carry a game on between the Pocket and Rommarch, RomP or RomM's web player, switched on one system at a time after testing on a real Pocket ([ADR 0001](adr/0001-pocket-saves-stay-separate.md), [10.7](#107-shared-saves-later)).
- **Restore deleted saves:** a Settings option that brings back RomM's copy of saves deleted on the Pocket, one button per game plus **All**. It goes under Sync settings' **Saves**, which then opens a question of its own, with the Saves setting and Restore deleted saves.
- **Translations** into other languages (v1 is English only). Support for them is built in M0.
- **Restore Memories:** putting a Memory RomM has back on the Pocket, once it's known whether the Pocket accepts one copied back ([10.8](#108-memories)).
- **pupdate** as a second plugin host.
- **Neo Geo BIOS files from other systems:** looking for `neogeo.zip` under RomM's arcade system and the other Neo Geo systems too, not only the one the Neo Geo games are on ([9.5](#95-bios-files)).
- **The other Neo Geo cores:** Mazamars312's Analogizer build and uniplexed.NeoMillie. They load games from the same folders as Mazamars312.NeoGeo, but each has its own instance JSONs and saves ([research](research/neo-geo.md#the-cores)).

### Not planned

- Devices other than the Analogue Pocket. This plugin only runs in Pocket Sync.
- Browsing the library inside the plugin. Pocket Sync gives plugins a log and buttons, nothing more, so games are chosen in RomM.
- Syncing in the background or when the card is connected. Pocket Sync runs plugins only when the user starts them.
- Arcade and CD-based systems (large files, conversions, per-core layouts), and Neo Geo games in any format but Darksoft's, such as MAME zips ([9.6](#96-neo-geo-games)).
- Memories of cartridges ([10.8](#108-memories)).
- Putting a system save back on the Pocket: they're only backed up ([10.9](#109-system-saves)).
- Smart and virtual collections as the Pocket collection.

## 3. Context

### 3.1 The Pocket's SD card

The Pocket and its SD card are treated as one thing: the Pocket's identity is a file on the card, and whichever computer the card is plugged into syncs the same Pocket.

The parts of the card this plugin reads or writes:

| Path | What it holds | Plugin use |
|---|---|---|
| `Cores/<author>.<core>/core.json` | The core's metadata, including `metadata.platform_ids` | Which platforms this Pocket's cores play |
| `Cores/<author>.<core>/data.json` | The core's data slots, including the file extensions it accepts and the BIOS files it needs | Which file to copy, with what extension, and which BIOS files |
| `Assets/<platform>/common/` | Games and BIOS files shared by every core of that system | Where games and most BIOS files go |
| `Assets/<platform>/<author>.<core>/` | Files one core uses alone, such as janisc.NGPC's BIOS files | Where such a core's BIOS files go |
| `Assets/ng/Mazamars312.NeoGeo/` | The Neo Geo core's instance JSONs, one for each game it plays, each naming the game's folder and files | Which Neo Geo games the Pocket plays, and which files each needs ([9.6](#96-neo-geo-games)); read only |
| `Assets/ng/common/<folder>/` | A Neo Geo game's files, in Darksoft's layout | Where Neo Geo games go |
| `Saves/<platform>/common/<file stem>.sav` | In-game saves, named after the game file, shared by every core of that system | Save sync |
| `Saves/<platform>/common/<file stem>.rtc` | A separate clock file some cores write (mincer_ray.GBA) | Never synced in v1; moves with its game when the game gets a new name |
| `Saves/ng/Mazamars312.NeoGeo/<name>.sav` | A Neo Geo game's memory card, named after the instance JSON the core loaded it with | Save sync ([10.1](#101-where-saves-live)) |
| System saves, such as `Saves/gamecom/common/gamecom.sav` | A save every game of a system shares | Backed up to RomM unless that's turned off ([10.9](#109-system-saves)); read only |
| `Memories/Save States/<author>.<core>/*.sta` | Memories (save states) a core made | Backed up to RomM when that's turned on ([10.8](#108-memories)); read only |
| The rest of `Memories/` | Memories of cartridges, screenshots | Not touched |
| `pocket_sync.json` | Pocket Sync's own settings | Not touched |
| `romm-sync/` | This plugin's files on the card | See [7.1](#71-on-the-card) |

Things to remember about the card:

- It's FAT32 or exFAT. File times are local time with coarse precision, so the plugin decides by hashes and sizes, never by file times.
- The Pocket is case-sensitive about file extensions: `.GBA` and `.gba` differ.
- A core writes its save when it quits, or when the Pocket sleeps or powers off. The file's size is set by the core, not by the file it loaded.
- Writing to it is slow, and people pull it out mid-write.

### 3.2 The plugin host: Pocket Sync

Pocket Sync has run plugins since v6.0.0 (June 2026); v6.1.1 fixed running them in the signed macOS app. The interface is defined in [openfpga-library/pocket-plugin](https://github.com/openfpga-library/pocket-plugin) and the host is `src-tauri/src/commands/plugins.rs` in Pocket Sync. pupdate is meant to run the same plugins (untested here).

A plugin is Rust compiled to WebAssembly (`wasm32-wasip1`) with [Extism](https://extism.org) (`extism-pdk`). What the host gives it, and what it doesn't:

| Area | What the plugin gets | Effect on this design |
|---|---|---|
| Entry points | `start()` and `handle_response(HostMessage)`, each returning a `PluginMessage` | The plugin is a state machine: every question ends a call ([section 12](#12-control-flow)) |
| Instance | One Extism plugin instance per run, used for `start` and every `handle_response`, dropped on `Exit`, an error or Stop | A run's state lives in memory: Extism resets an instance only after a call to `_start`, which the plugin doesn't export |
| User interface | `PluginMessage::Choice { name, query, choices }` (one button per choice, laid out by Pocket Sync in a row under the query, wrapping onto more rows as needed; the plugin can't change the layout), `Text { name, query }`, `Exit`; either question's query keeps its line breaks; `print_msg` writes to a log, adding to its last line until a line break, in Pocket Sync and `demo_host` alike | Menus, confirmations and conflict questions are buttons, a few to a question so they stay readable ([5.5](#55-options-and-settings)), and a question puts each sentence on its own line; progress is log lines; no game lists or box art |
| Answers | `HostMessage::Answer { name, value }` or `Kill` | `Kill` only arrives while the plugin waits for an answer |
| Stopping | Pocket Sync's Stop cancels the plugin at once, even mid-call (Extism cancel handle) | Every write must survive being cut off ([section 13](#13-safety-rules)) |
| Files | Two folders, through WASI: `pocket/` is the card root, `host/` is a private folder on the computer | Card data, including the server address and sign-in, in `pocket/romm-sync/`; temp files and backups in `host/` |
| `host/` | `<Pocket Sync app data>/<owner>-<repo>/host`: created at install, kept across plugin updates, deleted at uninstall, never cleaned otherwise | The plugin cleans its own temp files. On Windows it's in the roaming profile, so no big permanent cache. |
| Network | HTTP through Extism, only to hosts in `plugin.json`'s `allowed_hosts` (patterns matched against the host name, port excluded) | `"allowed_hosts": ["*"]`, since every user's RomM is at a different address |
| Network failures | A request that gets no response (refused connection, unknown server, bad certificate, invalid URL, or a host not in `allowed_hosts`) ends the plugin's call: Extism returns the error from its host function, which traps, so the plugin can't catch it. No timeout is set, so a server that accepts the connection but never answers holds the call until Stop | The address must start with `http://` or `https://`; the plugin can't try one and fall back to the other. "Connecting to …" is logged before the first request, so the log names the server when a run ends this way. The first screen offers Options before connecting, so a bad address can be changed on the next run |
| Response size | 50 MB per HTTP response (Extism's default; Pocket Sync doesn't change it). The plugin doesn't read response headers, which Extism passes on only when the host allows it | Files are downloaded in pieces of 32 MiB with `Range` ([9.4](#94-transfer-pipeline)). Without `Content-Range`, a file's end is where a piece comes back shorter than asked for, or RomM answers `416` |
| Other | `open_url` opens the browser, and ends the plugin's call when the browser can't be opened; config key `locale` gives the system's language, even when Pocket Sync's "Always use English (US)" is ticked (`demo_host` doesn't set it); one thread; `std::thread::sleep` works; no time or memory limits set | Pairing logs RomM's approval link and code before opening the page, then polls; no WebSockets; no free-space query |
| Install and update | The user adds the GitHub repo link; Pocket Sync fetches the latest release's `plugin.wasm` and `plugin.json` | Releases are the distribution channel ([section 17](#17-build-and-release)) |

### 3.3 RomM

The plugin needs **RomM 5.5.0 or newer** (5.4.0 added Install on device, and 5.5.0 save channels and snapshots). [Section 8](#8-romm-api-used) lists every call.

What RomM already provides, so the plugin doesn't have to:

- **Devices and pairing:** a device approves itself through RomM's web page and gets a token bound to it. Pairing again with the same identifier and user gives back the same device, while it exists. RomM has no server ID; a device ID that changes when the Pocket pairs again means a different server, or a device deleted in RomM.
- **Collections:** the game list can be filtered by a collection and can include each game's files.
- **File details:** each file has its name, size, CRC, MD5 and SHA-1, and its category. For most zips it also has the name, size and hashes of every file inside (`archive_members`); [9.2](#92-choosing-what-to-copy), step 4, says when RomM leaves them out.
- **Save sync:** channels, each one playthrough of one game file, holding a line of snapshots; a record of which snapshot each device holds; a `409` when a push would go over a snapshot the device hasn't seen, with the push kept as a branch; and old snapshots kept per channel (the newest 10 by default, plus pinned ones).
- **Install on device:** the web page queues a game for a device; the device claims it and reports the outcome.

## 4. System overview

```
 RomM web page / Argosy / RomP / Rommarch
   │  add games to the Pocket collection (later: "Install on device → Analogue Pocket")
   ▼
 ┌──────────────────────┐        HTTPS/HTTP (Extism, allowed_hosts "*")
 │      RomM server     │◄──────────────────────────────────────┐
 │  collections, games, │                                       │
 │  saves, installs     │                                       │
 └──────────────────────┘                                       │
                                     ┌──────────────────────────┴───────────┐
                                     │ Pocket Sync (on the computer)        │
                                     │  ┌────────────────────────────────┐  │
                                     │  │ RomM Sync (plugin.wasm)        │  │
                                     │  │  prompts ⇄ Pocket Sync window  │  │
                                     │  └───────┬───────────────┬────────┘  │
                                     │          │ WASI          │ WASI      │
                                     │     host/ (computer)   pocket/ (card)│
                                     └──────────┼───────────────┼───────────┘
                                                ▼               ▼
                                   temp downloads,            Assets/, Saves/,
                                   save backups               romm-sync/ (ID, server, manifest)
```

The card is the whole record: any computer that syncs the Pocket sees the same Pocket ID, server address, sign-in, RomM device ID, collection and manifest, so a second computer needs no setup. The costs:
- A computer that reaches the server at a different address (a LAN address at home, a VPN address elsewhere) has to change it, and the change applies to every computer.
- A lost card carries a working sign-in until it's revoked in RomM ([section 15](#15-security-and-privacy)).

## 5. User flows

### 5.1 First run with a Pocket

1. Pocket Sync is connected to the card; the user starts the plugin from the Plugins page.
2. **Check the card:** it must look like a Pocket card (`Cores/`, `Assets/`, `Platforms/`), or the run ends before anything is written.
3. **Pocket ID:** if `romm-sync/device.json` is missing, create it with a new random ID. If it's there but can't be read, the run ends and the file is left alone: a new ID would make RomM see a different Pocket.
4. **Server:** if the card has no `romm-sync/server.json`, ask for the address (`Text`) and save it there. It must start with `http://` or `https://` and name a server, with an optional port and path; the plugin checks this before saving, with the URL parser Extism uses, because Extism ends the call on an address it can't parse ([3.2](#32-the-plugin-host-pocket-sync), network failures). An answer that isn't an address, an empty one included, offers **Try again** and **Cancel**: on first setup Cancel ends the run, and when changing the address it goes back where the address was asked: Options or Server settings. Then check `GET /api/heartbeat` answers and is 5.5 or newer.
5. **Pair:** start pairing with the Pocket ID and the name "Analogue Pocket", log the approval link and code, open RomM's approval page (`open_url`), and poll every 2 seconds until it's approved, denied or expired ([8.1](#81-pairing)). The approver can rename the device on that page. A denial, an expired code or a failed request offers Connect again.
6. **Save the sign-in:** if `server.json` has no RomM device ID, or has the one pairing returned, save the token as `api_key` and the device ID as `romm_device_id` there. A different ID means pairing gave the Pocket a new device: ask **Pair as new device**, **Unpair** or **Cancel** before saving anything ([13](#13-safety-rules), rule 8). Once saved, check the granted permissions against the ones requested and say which features are off if any were left out.
7. **Choose the Pocket collection:** offer **Use "Analogue Pocket"** (created if it doesn't exist) or the user's other regular collections as buttons. Smart and virtual collections are never listed. Save the choice as `collection` in `server.json`.
   - The user's collections are those whose `user_id` is the Pocket's device's (`GET /api/devices/{romm_device_id}`). Connect's sign-in check reads the device already, so the question asked on Connect uses the user it read rather than reading the device again. Other users' public collections are left out: Install on device (M6) adds games to the Pocket collection, which only its owner can do. Without `devices.read` the plugin can't tell, so it lists every collection the user can see and says why. When the collections can't be read, the log says why and the question isn't asked: it goes back where it was asked from (below), or to Connect, which pairs again, when RomM rejects the sign-in.
   - **Use "Analogue Pocket"** comes first and takes the user's collection of that name, or makes it in RomM when there's none (`POST /api/collections`, private); RomM refusing (`collections.write` not granted) is logged and the question asked again. The name is matched without regard to capitals, as RomM's database checks a name already taken. Without `devices.read`, only a private "Analogue Pocket" is surely the user's, since only its owner can see it; a public one stays in the list for the user to pick. When RomM answers that the user has one already (`409`), as it can then, the log says so and the collections are read again. The other collections follow, by name, 8 a page, with **Previous** and **More…** between pages, then **Back**. A collection whose name is empty, another's too, or one of those buttons' labels gets its ID added (`Favourites (#3)`), since Pocket Sync sends back only the label.
   - The question is asked when Connect finds no `collection`, from Server settings' **Change collection**, and by Sync now when RomM no longer has the saved one (deleted, or no longer the user's to see). **Back** goes back where it was asked: the first question (**Connect**, **Options**, **Exit**), Server settings, or the menu; nothing is saved. A choice is saved and logged, then goes to the menu, or back to Server settings.
   - A `server.json` that can't be written ends the run, as the sign-in does.
8. Offer **Sync now**.

Once `server.json` exists, a run starts with **Connect**, **Options** and **Exit**. Connect runs the heartbeat check (step 4), checks the saved sign-in by reading the Pocket's device (`GET /api/devices/{romm_device_id}`), pairs if there's no sign-in or RomM rejects it (steps 5 and 6), saying the sign-in expired or the Pocket's device was deleted in RomM, asks for a collection if there's none (step 7), and shows the menu. Options is described in [5.5](#55-options-and-settings).

The same Pocket on a second computer needs no setup: the card carries the address, sign-in and collection. If that computer reaches the server at a different address, the user changes it in Options, which changes it for every computer.

### 5.2 Sync now

1. **Preflight:** check the card looks like a Pocket card (`Cores/`, `Assets/`, `Platforms/`); load the card's files, including the address and sign-in in `server.json`; check the server; delete leftover `.part` files in the plugin's folders; empty `host/tmp/`. A manifest recorded with another device than `server.json`'s asks the new-device question before anything else ([13](#13-safety-rules), rule 8).
2. **(M6) Claim install requests** and add the playable games to the Pocket collection ([section 11](#11-install-on-device)).
3. **Plan games:** fetch the Pocket collection's games with their files and compare them with the manifest, the card and the installed cores. This gives add, update, rename, remove, re-add and skip lists ([9.3](#93-planning)), and the BIOS files the games need ([9.5](#95-bios-files)). Games skipped because something is already where they go are counted in one line, which points to **Repair** in Settings' Server settings ([5.5](#55-options-and-settings)): it records those a stopped sync copied.
4. **Saves:** unless saves are skipped in Settings ([5.5](#55-options-and-settings)), sync the saves of games in the manifest, including games about to be removed, on the RomM files they were copied from. A game whose RomM file changed under the same ID waits for step 7, or for a later sync when this one doesn't copy that file ([10.1](#101-where-saves-live)). Ask about each save conflict ([5.4](#54-save-conflicts)). A game to be removed whose save's last sync doesn't finish, as when its conflict is skipped, stays on the card for now (**Hold**, [9.3](#93-planning)). Then, unless Settings says not to, back up the system saves that changed ([10.9](#109-system-saves)). Then, when Memories are backed up in Settings, upload the Memories RomM doesn't have, including those of games about to be renamed or removed ([10.8](#108-memories)).
5. **Confirm, when removing games:** a sync that removes games asks first, saying how many it removes and what it copies, a sentence to a line:

   ```
   The Analogue Pocket collection no longer has some of the games RomM Sync put on this Pocket, so this sync removes them from the Pocket (games: 3).
   Their saves stay on the Pocket.
   It also makes the other changes RomM asks for (new games: 12, updated: 1, renamed: 1, BIOS files: 2, 180 MB to download).
   Show details lists them in the log.
   [Sync] [Show details] [Cancel]
   ```

   **Show details** writes the lists to the log and asks again; **Cancel** changes nothing more, the saves synced and the system saves and Memories backed up in step 4 staying so, and goes back to the menu. A sync that removes nothing doesn't ask: it logs how many games and BIOS files it copies, and how big, and goes on.
6. **Transfer:** removals first (frees space), then renames, then BIOS files ([9.5](#95-bios-files)), then updates and additions, staged in `host/tmp/` ([9.4](#94-transfer-pipeline)). BIOS files come before any game download, and are copied even when there are no games to copy.
7. **Saves for new games:** unless saves are skipped in Settings, once the manifest records them, written as Finish would, run the save decisions ([10.3](#103-decisions)) for games added in this run, and for games now on another or a changed RomM file ([10.1](#101-where-saves-live)), asking about any conflict as in step 4. A game re-added because its file went missing keeps its save record and was handled in step 4, unless its RomM file changed.
8. **(M6) Report install requests:** `done`, `already_installed` or `failed` with a reason.
9. **Finish:** write the manifest, when the sync changed it, set `last_synced_at` in `device.json`, empty `host/tmp/`, log a summary, and return to the menu. A sync that stops before its transfer is done (card full, sign-in rejected, Stop, card pulled out) writes nothing to the manifest but its save records, and the log says Repair records what it copied ([13](#13-safety-rules), rule 3). It still empties `host/tmp/`, unless Pocket Sync's Stop, or a request that got no response, ended the call: then the next run empties it. `last_synced_at` isn't written yet ([19](#19-open-questions), question 8).

### 5.3 Removing games

Taking a game out of the Pocket collection removes it on the next sync, after the confirmation in step 5. Its save is synced one last time in step 4, unless saves are skipped in Settings, then left on the card and ignored. If the game is added back later, that save is treated as never synced.

### 5.4 Save conflicts

A save conflict is asked only when both the Pocket's copy and RomM's copy changed since the last sync. One question per game, named `save-conflict:<game ID>`, with the facts in the question:

```
Metroid Fusion (USA)'s save changed on the Pocket and in RomM since the last sync.
Pocket: changed (32 KB)
RomM: changed 2026-11-17 21:40 UTC
The copy you don't choose is kept too: in RomM, or backed up on this computer.
[Keep Pocket's] [Use RomM's] [Skip for now]
[Keep Pocket's for all the rest] [Use RomM's for all the rest]
```

Whichever copy isn't chosen is kept ([10.5](#105-conflicts-and-keeping-the-other-copy)). **Skip for now** leaves both untouched and asks again next sync. A deletion on either side counts as a change and is described in the question, as is a save never synced. Each sentence of the question is on its own line, as in every question ([3.2](#32-the-plugin-host-pocket-sync)). RomM's time is shown in UTC, as RomM writes it; a time RomM wrote otherwise is shown as written. A save's size counts 1024 bytes a KB, since saves are powers of two. An answer that isn't one of the buttons shown gets the same question again. Before acting on an answer, the log names the server, since the question may have waited a long while. A conflict left unasked because saves stopped syncing is named in the log. The buttons for all the rest are there only when more conflicts follow, and answer this one and every one left in that part of the sync (before the transfer, or the new games' after it). The conflicts are asked once the other saves are synced; leaving the questions (Kill) drops the ones left, and the next sync asks again.

### 5.5 Options and Settings

**Options**, on the first screen, works before connecting, so a run that ended on a bad address can still reach it:
- **Change server address:** asks for the new address, saves it in `server.json` (keeping the rest of the file, the sign-in included) and connects. A server that moved accepts the sign-in, so there's no pairing again. A different server rejects it, so Connect pairs, and the device ID pairing returns differs from the saved one, which is asked about before anything is saved ([13](#13-safety-rules), rule 8). Editing `server.json` by hand works too; the plugin reads it again each time it's needed.
- **Unpair:** asks first, saying how many games and BIOS files it removes ([13](#13-safety-rules), rule 5): those the manifest records whose file is on the card. Then it checks the server (heartbeat), deletes the Pocket's device in RomM, removes the games and BIOS files RomM Sync put on the Pocket, deletes `manifest.json` and its backup, whose device ID would otherwise trip rule 8 after pairing again, and deletes `server.json` last, so the next step asks for an address and pairs. The Pocket keeps `device.json` (its ID) and its saves.
  - Only managed files are removed ([7.3](#73-rules)): each by the path the manifest records, without reading it, so a file changed by hand at that path goes too. A Neo Geo game's folder goes too when that leaves it empty ([9.6](#96-neo-geo-games)). The log ends with how many games and BIOS files were removed.
  - Only `manifest.json` itself is read, for the question and the removal, never its backup: an older backup could count the wrong games, and Unpair deletes it unread.
  - The `<name>.romm-sync.part` files cut-off copies left anywhere in `Assets/`, and a `manifest.json.tmp` a cut-off manifest write left, are deleted too ([13](#13-safety-rules), rule 2).
  - A file that can't be deleted is logged with why, and the rest are removed; the manifest is deleted all the same, so the user deletes that file by hand. A manifest that can't be deleted is logged, and the next Sync now asks about it (rule 8).
  - A manifest that can't be read is logged, with why, before the question, which then says the files stay: Unpair leaves them and deletes the manifest, and the log says only that they stayed.
  - When RomM doesn't delete the device (it doesn't accept the sign-in, pairing didn't grant `devices.write`, or the device isn't the sign-in's), the plugin says why and how to clean up by hand (in RomM, and by deleting `server.json`), changes nothing on the Pocket, and goes back to Options.
  - When RomM deleted the device but `server.json` can't be deleted, the run stops and says to delete it by hand.
  - A Pocket with no address or no sign-in isn't paired, so there's nothing to unpair.
- **Pocket name** (later): the name RomM shows for this Pocket's device, "Analogue Pocket" until it's changed here or on RomM's approval page.

The menu's **Settings**, once connected, offers **Sync settings**, **Server settings**, and **Back** to the menu. Grouping them keeps each question's row of buttons short: Pocket Sync lays a question's buttons out in a row, wrapping as needed, and a plugin can't change that ([3.2](#32-the-plugin-host-pocket-sync)).

**Sync settings** chooses what a sync copies, with **Back** to Settings:
- **Games:** the settings about which games are copied, with **Back** to Sync settings:
  - **Games without a core:** **Skip them**, or **Copy anyway**, saved as `copy_games_without_core` in `server.json` ([9.1](#91-systems)).
  - **Zips RomM didn't list:** **Skip them**, or **Look inside**, saved as `unzip_unlisted_zips` in `server.json` ([9.2](#92-choosing-what-to-copy)).
- **BIOS files:** **Copy them**, or **Skip them**, saved as `copy_bios_files` in `server.json` ([9.5](#95-bios-files)).
- **Saves:** **Sync them**, or **Skip them**, saved as `sync_saves` in `server.json` ([section 10](#10-save-sync)). Skipped, a sync reads, syncs and backs up no save, and the saves of games leaving the Pocket aren't synced one last time, though they stay on the card as always; the log says saves are skipped. A save still moves with its game when the game gets a new name ([9.3](#93-planning)), so the core finds it. Syncing again carries on from the save records, asking about any save that changed on both sides meanwhile.
- **System saves:** **Write to a single backup**, **Create new backup every time**, or **Do not back up**, saved as `back_up_system_saves` in `server.json` ([10.9](#109-system-saves)). Not backed up, a sync doesn't read them, and what RomM already has stays there.
- **Memories:** **Don't back up**, **Back up synced games**, or **Back up everything**, saved as `back_up_memories` in `server.json` ([10.8](#108-memories)). Synced games are the ones the plugin copied; everything adds the other games RomM has. Its question says "Copies the save states you make on the Pocket to their games in RomM. (Memories of cartridges aren't included)." Not backed up, a sync doesn't read `Memories/`, and what RomM already has stays there.

**Server settings** is about the server and collection the Pocket syncs with, with **Back** to Settings:
- **Change collection:** pick another regular collection, with the question in [5.1](#51-first-run-with-a-pocket), step 7. The next sync plans the difference, and asks before removing the old collection's games ([5.2](#52-sync-now), step 5).
- **Change server address:** the same as in Options, except that Cancel, after an answer that isn't an address, comes back to Server settings.
- **Repair:** Sync now with checking turned on, for a card a sync was stopped on, or one that may be damaged. It asks first, a sentence to a line: "Repair checks every game and BIOS file RomM Sync syncs against the manifest and RomM, reading each one back from the card, which can take a few minutes." and "It replaces damaged files, records files identical to RomM's, and cleans up after stopped syncs." **Repair** syncs as Sync now does, with the same plan, transfer and question before removing games, then shows the menu; **Back** goes back to Server settings. On top of a sync, Repair:
  - deletes the `<name>.romm-sync.part` files stopped copies left anywhere in `Assets/` ([13](#13-safety-rules), rule 2);
  - drops the manifest's records whose path can't be one of the plugin's files ([7.3](#73-rules)), leaving the files alone, and of several games recorded at one path, keeps the one whose record matches the file there, or else the first by RomM game ID;
  - reads each managed game back: one whose MD5 isn't the manifest's `md5` is recorded as it is when it's identical to the file RomM's makes now, as an update stopped before it was recorded leaves it, and otherwise RomM's file is copied over it, keeping its name. A replace stopped after copying RomM's new file, before deleting the old one, is finished: the new file is recorded, the old one deleted and its save moved;
  - adopts a file the manifest doesn't record at a game's path when its size and MD5 match the file RomM's makes ([9.3](#93-planning)). One RomM gives no sure hash for, such as a zip copied as it is, stays in the way, and the log says why ([19](#19-open-questions), question 7);
  - does the same for the BIOS files the games need ([9.5](#95-bios-files), step 8);
  - leaves a game or BIOS file as it is when its file can't be read back, and the log says why.

  Repair reads back only what it can compare with RomM's copy: the games Sync now syncs, not those it skips (no core, physical or missing in RomM, and the like), and the BIOS files the games need, none when BIOS files are skipped in Settings. Nothing changes on the Pocket before the sync goes ahead, but its saves: Cancel on the question before removing games leaves the leftovers and the records as they are, except the save records of the saves already synced (§5.2, step 4), which are written as each is synced.
- **Unpair:** the same as in Options, except where it goes back to when it doesn't unpair. Cancel, a Pocket that's no longer paired, and a device RomM doesn't delete for another reason come back to Server settings. A server that can't be used, or a sign-in RomM rejects, goes to the first question (**Connect**, **Options**, **Exit**) instead: the log then says to check the address in Options or to connect again, and only the first question reaches both.

Sync settings and Games show only their buttons, with no text above them. Server settings' question is the server's address, when there is one, and the collection the Pocket mirrors, each on its own line ("RomM server: https://romm.example.com", "Collection: Favourites"). A setting's button asks its own question: both its values, the usual one first, with the one it has in brackets ("Saves: [synced]/skipped"), then, after a blank line, a sentence on what the setting is for ("Sets whether a sync copies the BIOS files the Pocket's games need from RomM's firmware."), then more about it, a sentence to a line, each a bullet point, with a button for each value, the usual one first, and **Back**. It doesn't ask "Copy them, or skip them?": the buttons do. The answer is saved in `server.json` at once, keeping the rest of the file, and logged ("✅ BIOS files: now skipped.", or, for System saves, whose values don't read as a state, its button: "✅ System saves: now set to "Create new backup every time"."), then the question with the setting's button is shown again: Games, or Sync settings. Choosing the value a setting already has changes nothing, so a setting the file leaves out keeps following its usual value. A `server.json` that can't be read ends the run, as anywhere else; one that can't be written is logged, and the setting stays as it was. Each setting has its own words in the locale files, since languages word them differently.

The log's lines about a setting point to Settings, not to `server.json`: "⏭️ BIOS files aren't copied, as set in Settings (BIOS files: skipped).", and a game skipped for a zip RomM didn't list says to choose **Sync settings**, **Games**, **Zips RomM didn't list**, then **Look inside**, in Settings. Lines that point to Repair say where it is: "…Repair, in Settings' Server settings, records the games and BIOS files it copied." Apart from Settings itself, the buttons' names in these lines come from the buttons' own words in the locale files, so renaming one of those buttons renames it in the log too.


## 6. Components

The plugin is one Rust crate with modules split along these lines. Logic that doesn't touch Extism (planning, manifest, mapping, save decisions) builds and tests on the normal host target too.

| Module | Responsibility |
|---|---|
| `lib` (entry) | `start` and `handle_response`; holds the run's state; turns errors into log lines and a menu; picks the language, fixed at `en-US` until Pocket Sync passes the one the user chose |
| `flow` | The state machine: which phase runs next and which question to ask ([section 12](#12-control-flow)) |
| `ui` | Building `Choice` and `Text` messages, naming questions, logging; every string looked up in the bundled `locales/<lang>/index.json` files (Pocket Sync's layout), each falling back from `de-AT` to `de` to English. Pocket Sync sends back the button's text as the answer, so answers are matched to the choice they stand for, never to English text |
| `pocket_sync` | What the plugin uses of Pocket Sync (the log, HTTP, `open_url`, waiting) behind a trait, so tests use a fake in place of Extism |
| `romm::client` | HTTP over Extism: base URL, bearer token, JSON, error mapping (401, 403, 404, 409, 429), multipart bodies, `Range` downloads |
| `romm::pairing` | Device pairing's calls: start it, and poll it once for the token and device ID; the permissions asked for. `flow` opens the approval page, waits between polls and writes the log, since that's text the user sees |
| `romm::api` | Typed calls: heartbeat, devices, collections, games, files, firmware, systems, installs |
| `romm::snapshots` | Save channels and snapshots' calls: the channels on the games' files, a channel by ID, pushes, a save's bytes, holding and pinning a snapshot; what counts as a Pocket save ([10.3](#103-decisions)) |
| `card` | Checking the card, reading `core.json` and `data.json` (game slots and BIOS files) and the Neo Geo core's instance JSONs, card paths, the plugin's card files (`device.json`, `server.json`) |
| `platforms` | RomM system ↔ Pocket platform ID mapping, checked against installed cores |
| `manifest` | Loading, saving (safely, with `.bak`) and querying the record of what the plugin put on the card |
| `choose` | Picking each game's file and its path on the Pocket ([9.2](#92-choosing-what-to-copy)), or a Neo Geo game's files and their folder ([9.6](#96-neo-geo-games)) |
| `plan` | Comparing the collection, manifest, card and cores into add / update / rename / remove / re-add / skip, and for Repair, adopt and damaged |
| `repair` | What Repair corrects in the manifest before it plans: records with a bad path, several games at one path |
| `removal` | Removing the games and BIOS files the plugin put on the Pocket, by the paths the manifest records: the games a sync removes, and everything for Unpair |
| `bios` | The BIOS files the Pocket's games need, whether each is on the Pocket, and which of RomM's firmware files each is, from the table of known BIOS files ([9.5](#95-bios-files)) |
| `transfer` | Downloading games and BIOS files in pieces into `host/tmp/`, verifying hashes, unzipping, copying them to the card, `.part` then rename |
| `staging` | `host/tmp/`: a folder for each file being copied, deleted once it's copied or fails, and the whole of it emptied when a run starts and when a sync finishes |
| `clock` | The time now, as RFC 3339, for the plugin's files |
| `saves` | Decisions, upload, download, conflicts |
| `memories` | Finding the Memories cores made, reading each one's header and picture, and matching it to its game ([10.8](#108-memories)) |
| `system_saves` | The cores whose games share saves, and which RomM memory cards each core's go to ([10.9](#109-system-saves)) |
| `installs` | (M6) Claiming, adding to the collection, reporting outcomes |
| `store` | Save backups in `host/backups/` |

## 7. Data and storage

### 7.1 On the card

Everything lives in one folder at the card root, `romm-sync/`. The only secret is the sign-in in `server.json` ([section 15](#15-security-and-privacy)).

Every file has a `schema` number, so a later plugin can tell an older file. `device.json` and `server.json` are written to `<name>.part` and renamed into place, so a card pulled out mid-write never holds half a file under the real name. The manifest has its own procedure, below.

**`romm-sync/device.json`**: the Pocket's identity, written once, and when it last finished a sync.

```json
{
  "schema": 1,
  "pocket_id": "6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71",
  "last_synced_at": "2026-11-18T09:00:00Z"
}
```

- `pocket_id` is a random UUID. It's sent as RomM's `client_device_identifier`, so pairing this Pocket again with the same server and user gets the same RomM device, while it exists. Its first 8 hex digits name the Pocket channels ([10.1](#101-where-saves-live)). It must parse as a UUID, so a card edited by hand can't put a path into the file names it's used for.
- `last_synced_at` is `null` until the first sync finishes.
- Only `pocket_id` is required. Fields from a newer plugin are kept when this one writes the file.
- A `device.json` that can't be read, or doesn't match its format, is left alone and the run stops, because a new ID would make RomM see a different Pocket. The user restores it, or deletes it to sync as a new Pocket.

**`romm-sync/server.json`**: the RomM server this Pocket syncs with, its sign-in, and what it syncs.

```json
{
  "schema": 1,
  "host": "https://romm.example.com",
  "api_key": "rmm_…",
  "romm_device_id": "c1a2…",
  "collection": { "id": 12, "name": "Analogue Pocket" },
  "copy_games_without_core": false,
  "unzip_unlisted_zips": false,
  "copy_bios_files": true,
  "sync_saves": true,
  "back_up_system_saves": "overwrite",
  "back_up_memories": "off"
}
```

- `host` is the server's address, starting with `http://` or `https://`, possibly with a sub-path (`https://example.com/romm`). It's the only field required, so the file can be written by hand with just `{"host": "…"}`; the plugin fills in the rest.
- `api_key` is the client token from pairing. `romm_device_id` is RomM's ID for this Pocket's device, returned by pairing. It says which RomM server the manifest's IDs belong to: pairing with a different server, or after the device was deleted in RomM, gives a different device ID ([13](#13-safety-rules), rule 8).
- Connect checks the sign-in each time. When either field is missing, `api_key` holds a space or a line break (which can't be sent), or RomM rejects it (expired, revoked, its device deleted, or from another server), the Pocket pairs again.
- The permissions granted and the token's expiry aren't stored. RomM narrows a token's permissions to whatever its user holds at the time, so a saved list could be wrong, and Connect's check catches an expired token.
- `collection` is the Pocket collection: RomM's `id` for it, which every lookup uses, and its `name` for the log. Sync now reads it by ID (`GET /api/collections/{id}`), and saves the name again when it was renamed in RomM, keeping the other fields in `collection`; choosing another collection writes it afresh, since those fields were about the old one. One that's missing, or isn't an object with a whole-number `id`, is asked for again (5.1, step 7).
- `copy_games_without_core`, when `true`, copies games whose platform has no core installed too ([9.1](#91-systems)). Missing or anything else means `false`.
- `unzip_unlisted_zips`, when `true`, downloads zips RomM didn't list the contents of and looks inside them ([9.2](#92-choosing-what-to-copy), step 4). Missing or anything else means `false`, and those games are skipped.
- `copy_bios_files` copies the BIOS files the Pocket's games need from RomM's firmware ([9.5](#95-bios-files)) unless it's `false`. Missing or anything else means `true`. When it's `false`, BIOS files already copied stay on the card.
- `sync_saves` syncs the Pocket's saves with RomM ([section 10](#10-save-sync)) unless it's `false`. Missing or anything else means `true`.
- `back_up_system_saves` says how the saves every game of a system shares are backed up to RomM ([10.9](#109-system-saves)): `"overwrite"`, as a new version of one RomM memory card for each core, `"new"`, as a new RomM memory card each time, or `"off"`, not at all. Missing or anything else means `"overwrite"`.
- `back_up_memories` says which Memories cores made are uploaded to their games in RomM ([10.8](#108-memories)): `"synced"`, those of games in the manifest, or `"all"`, those of any game RomM has. Missing or anything else means `"off"`, none.
- Unpair deletes the whole file ([5.5](#55-options-and-settings)); `device.json` stays.
- Changing the address (in Options, or by hand) keeps every other field, including fields the plugin doesn't know. The plugin reads the file again each time it needs it, so edits made while it waits are used.
- A `server.json` with no address in `host` (missing, empty or not text) asks for the address, and entering one keeps the file's other fields. One that can't be read stops the run, wherever it's read, and is left alone, since it may hold the sign-in.

**`romm-sync/manifest.json`**: every file the plugin put on the card, and the last-synced state of each save.

```json
{
  "schema": 1,
  "revision": 42,
  "romm_device_id": "c1a2…",
  "games": {
    "1234": {
      "name": "Metroid Fusion (USA)",
      "platform": "gba",
      "files": [
        {
          "path": "Assets/gba/common/Metroid Fusion (USA).gba",
          "size": 8388608,
          "md5": "…",
          "romm_file_id": 5678,
          "romm_file_name": "Metroid Fusion (USA).zip",
          "romm_file_size": 4891234,
          "romm_file_md5": "…",
          "source": "zip-member"
        }
      ],
      "save": {
        "path": "Saves/gba/common/Metroid Fusion (USA).sav",
        "base_md5": "…",
        "romm_channel_id": "0193b8e2-7c4a-7d10-9f3e-5a2b8c1d4e6f",
        "romm_file_id": 5678,
        "romm_snapshot_id": 991,
        "romm_content_hash": "…"
      },
      "added_at": "2026-11-18T09:05:00Z"
    }
  },
  "bios_files": {
    "Assets/jtngp/common/ngp.rom": {
      "size": 65536,
      "md5": "…",
      "romm_firmware_id": 231,
      "romm_file_name": "[BIOS] SNK Neo Geo Pocket (Japan, Europe) (En,Ja).bin",
      "romm_file_md5": "…"
    }
  }
}
```

- Keyed by RomM game ID; every lookup is by ID, never by name. `name` and `platform` (the Pocket platform) are kept for logs, renames and recovery.
- `size` and `md5` are the file as written to the card; `romm_file_size` and `romm_file_md5` are RomM's file, which differ when the game was unzipped. `romm_file_md5` is `null` when RomM has no hash for the file. `romm_file_name` spots a rename in RomM ([9.3](#93-planning)). `source` is `file` when RomM's file was copied as it is, and `zip-member` when the card file was unpacked from RomM's zip.
- A Neo Geo game ([9.6](#96-neo-geo-games)) has a record in `files` for each file the plugin put in its folder. Every other game has one. It also has an `instance_json`, which no other game has: the instance JSON its core loads it with, such as `Assets/ng/Mazamars312.NeoGeo/Metal Slug 2.json`, which its save is named after. It's kept so the save is still found when the core or the instance JSON is gone. When RomM has a file's contents under another file ID or in another zip, the file's `romm_` fields follow without copying it again, since the game's Pocket channel is on RomM's file.
- `save` is missing until the game has a synced save. `path` is the save on the card: the game's file's name in `Saves/`, with `.sav`, or for a Neo Geo game, its instance JSON's ([10.1](#101-where-saves-live)). A record whose `path` is anything else comes from a damaged or hand-edited manifest, and counts as missing ([7.3](#73-rules)). `base_md5` is the card file's MD5 when it was last synced. `romm_channel_id` is the game's Pocket channel and `romm_file_id` the RomM file it's on; `romm_snapshot_id` is the snapshot the Pocket holds there, and `romm_content_hash` that snapshot's save's MD5 ([10.2](#102-records)). If the save file is deleted on the Pocket, the record stays, so the plugin knows it was deleted rather than never made ([10.3](#103-decisions)).
- The save record stays while the game does: a game copied again (an **Update**, a **Re-add**, or Repair copying a damaged file) or adopted by Repair keeps it. When the game gets a new name (RomM renamed its file, or the plugin copied another of its files, or copied it again under the new name; [9.3](#93-planning)), its save moves with it and `path` follows. When the save can't follow, because something is already at the new name or moving it fails, the record is dropped: what's at the new name isn't the save it describes. That save is then treated as never synced ([10.3](#103-decisions)), like a removed game's leftover save ([10.6](#106-removed-games)): a file there is asked about when RomM has a save for the game, unless the two are identical, and uploaded when it has none; RomM's copy comes down to an empty name. The record goes with the whole entry when the game is removed, and when Repair drops a record it can't use (a file outside `Assets/`, or a second game at one path); that game's save is then treated as never synced.
- `bios_files` holds the BIOS files the plugin put on the card, keyed by their path, since two cores can share one. `size` and `md5` are the file as written; `romm_firmware_id`, `romm_file_name` and `romm_file_md5` are RomM's firmware file it came from, which is copied as it is, or for a Neo Geo BIOS file taken out of `neogeo.zip`, that zip ([9.5](#95-bios-files), step 5). `romm_file_md5` is `null` when RomM has no hash for it.
- `revision` goes up on every write, so a computer can tell whether a cached copy is current.
- Written to `manifest.json.tmp`, then the old file is renamed to `manifest.json.bak` and the new one renamed into place. An old file that can't be read isn't kept, so the backup stays the last good copy. On load, a missing or broken `manifest.json` falls back to `.bak`, except for Unpair, which reads only `manifest.json` ([5.5](#55-options-and-settings)). When neither can be read, Sync now stops and leaves both alone.
- A Pocket without one gets one when its first sync finishes, with `server.json`'s `romm_device_id`, so the card says which device its games are recorded with. Unpair deletes it and its backup, once it has removed the files it records ([5.5](#55-options-and-settings)); Pair as new device clears its records ([13](#13-safety-rules), rule 8).
- Written when a sync's transfer is done, before the saves of the games it added are synced (step 7 of [5.2](#52-sync-now)), or when Repair finishes, and only when it changed. A sync stopped before then (card full, sign-in rejected, Stop, card pulled out) writes nothing more than its save records, so the files it copied aren't recorded: the next Sync now skips them as in the way, and Repair adopts them. Pair as new device and Unpair write or delete it straight away. It's also written right after every save record change (an upload, a download, a deletion, a save recorded as identical, a record dropped), so a cut-off run never mistakes the plugin's own upload for a change in RomM. That write is of the manifest as the card holds it with the save record changed, not of the one the sync is working on, so the sync's other changes, Repair's dropped records among them, are still written only when it finishes.

### 7.2 On the computer (`host/`)

Nothing in `host/` is needed to sync. It holds working files and backups only.

| Path | Holds | Notes |
|---|---|---|
| `host/tmp/` | Downloads in progress and the files unzipped from them, in `host/tmp/<rom_id>/` or `host/tmp/bios-<firmware_id>/` | Each file's folder is deleted once the file is copied or fails. The whole folder is emptied when a run starts, which clears what a stopped run left, and when a sync finishes |
| `host/backups/saves/<pocket_id>/<platform>/<save name>/<timestamp>.sav` | Every save the plugin replaced or deleted on the card, or that lost a conflict | Newest 10 per game kept, never counting the one just written, so a computer clock that's behind can't delete it. `<platform>` is the platform folder the game is in and `<save name>` the save's name on the card without `.sav`, both taken from the game's checked path, so a hand-edited manifest can't put a backup anywhere else; a name Windows can't hold or that would leave the folder (empty, `.`, `..`, trailing dots or spaces, `CON` and the other device names) is changed with `_`. `<timestamp>` is UTC, such as `20261205T093015Z`, since Windows can't hold `:` in a name, with `-2` and on, past the highest there, for another in the same second. A backup that's a save's only copy, from Use RomM's with no Pocket channel to keep a branch in ([10.5](#105-conflicts-and-keeping-the-other-copy)), ends in `-only` and is never deleted. Each is written to `.part`, flushed to disk and renamed, and is never replaced; a `.part` a cut-off backup left is deleted by the game's next backup. A backup that can't be written stops the save being replaced or deleted |
| `host/log/` | A copy of the last few runs' logs (optional) | For bug reports; no tokens in logs |

### 7.3 Rules

- The card holds everything any computer needs to carry on syncing, the address and the sign-in included.
- The sign-in is on the card, so a lost card carries a working sign-in until it's revoked in RomM ([section 15](#15-security-and-privacy)).
- The plugin only ever replaces, renames or deletes managed files: the card files the manifest records, at the paths it records. Sync now doesn't read a file to check it first; Repair does ([5.5](#55-options-and-settings)). It only puts files in `Assets/`, so a recorded path that isn't relative and in `Assets/`, or that has a `..`, `.` or empty part, comes from a damaged or hand-edited manifest: it's logged and left alone, and the record stays until Repair drops it. A save record counts only when its `path` is the save of the game's recorded file, or of a Neo Geo game's instance JSON ([10.1](#101-where-saves-live)), so a damaged one never makes the plugin write or delete anywhere else. A game or BIOS file is only ever written where nothing is, except an **Update**, which writes RomM's new copy over the game's own managed file at its recorded path (`.part`, then renamed), and Repair, which does the same over a damaged managed game or BIOS file. The size and MD5 recorded when it wrote each one, with RomM's file's, say which of RomM's files it is, so a file changed or renamed in RomM is spotted and updated or renamed ([9.3](#93-planning)). The one file it renames that it didn't write is a renamed game's save (`.sav`, and a Game Boy Advance cartridge's `.rtc` clock), which follows the game so its core still finds it: only where nothing is, never replaced or deleted. Save sync also replaces or deletes a game's save, at its checked save path only, and only once it's backed up on the computer ([10.3](#103-decisions), [13](#13-safety-rules) rule 6).

## 8. RomM API used

Permissions requested when pairing, covering every planned milestone so nobody has to pair again: `platforms.read`, `roms.read`, `collections.read`, `collections.write`, `devices.read`, `devices.write`, `assets.read`, `assets.write`, `firmware.read`.

| Purpose | Call | Permission |
|---|---|---|
| Server version and install setting | `GET /api/heartbeat` (`SYSTEM.VERSION`, `DEVICE_INSTALL.ENABLED`, `DEVICE_INSTALL.EXCLUDED_PLATFORM_SLUGS`) | none |
| Start pairing | `POST /api/auth/device/init` `{client_device_identifier, name, client, platform, client_version, requested_scopes}` → `device_code`, `user_code`, `verification_path`, `verification_path_complete`, `expires_in`, `interval` | none (rate-limited) |
| Finish pairing | `POST /api/auth/device/token` `{device_code}` → `access_token`, `device_id`, `scopes`, `expires_at` | none |
| Check the sign-in on Connect | `GET /api/devices/{device_id}` | `devices.read`; a `403` still means signed in |
| The user whose collections are offered | `GET /api/devices/{device_id}` → `user_id` | `devices.read`; without it every visible collection is offered |
| Unpair | `DELETE /api/devices/{device_id}` (only the device's own token); RomM deletes the device's tokens with it | `devices.write` |
| Systems | `GET /api/platforms` | `platforms.read` |
| List collections | `GET /api/collections` (regular only are offered) | `collections.read` |
| The Pocket collection, on Sync now; later also a quick change check | `GET /api/collections/{id}` (`404` when it's gone) → `name`, `rom_ids`, `updated_at` | `collections.read` |
| Create the Pocket collection | `POST /api/collections?is_public=false&is_favorite=false`, multipart field `name`; `409` when the user has one of that name | `collections.write` |
| Games in the collection | `GET /api/roms?collection_id=…&with_files=true&limit=…&offset=…`, optionally `&updated_after=…` | `roms.read` |
| One game | `GET /api/roms/{id}` | `roms.read` |
| Read RomM's region order | `GET /api/config` (`SCAN_REGION_PRIORITY`), without the sign-in | none |
| Download a game file | `GET /api/roms/{id}/content/{file_name}?file_ids={file_id}` with `Range: bytes=…` | `roms.read` |
| The Pocket channels on the games' files, each with its current snapshot | `GET /api/channels?rom_file_id=…&rom_file_id=…` | `assets.read` |
| One channel, by its ID | `GET /api/channels?channel_id=…` (`404` when it's gone) | `assets.read` |
| Upload a save | `POST /api/snapshots`, multipart: part `manifest`, JSON `{rom_file_id, channel_id, label, expected_current_id, save: {hash, shape: "SINGLE", format: "native"}, emulator: "analogue-pocket"}`, and part `save`, the file. Without `channel_id`, the push makes a new channel with the `label` | `assets.write` |
| Download a save | `GET /api/saves/{save_id}/content`, the current snapshot's save | `assets.read` |
| Record the Pocket as holding a snapshot | `GET /api/snapshots/{id}?hold=true` | `assets.read` |
| The user's save states in RomM, to upload only the Memories it doesn't have | `GET /api/states` | `assets.read` |
| Find the game of a Memory the plugin didn't copy the game of (**Back up everything**) | `GET /api/roms?platform_ids=…&search_term=…&with_files=true` | `roms.read` |
| Back up a Memory | `POST /api/states?rom_id=…&emulator=analogue-pocket&core=…&core_version=…&device_id=…`, multipart: part `stateFile`, the `.sta`, and part `screenshotFile`, its picture as a PNG of the same name | `assets.write` |
| Label a backed-up Memory | `PUT /api/states/{id}/labels` `{"labels": ["Analogue Pocket"]}`, which replaces the labels it has | `assets.write` |
| The Pocket's RomM memory cards, for its system saves | `GET /api/memory-cards?emulator=analogue-pocket-…` | `assets.read` |
| What the newest version of one holds, by its hash | `GET /api/memory-cards/{id}/versions` | `assets.read` |
| Make a RomM memory card | `POST /api/memory-cards` `{name, emulator, platform_id}` | `assets.write` |
| Back up a core's system saves | `POST /api/memory-cards/{id}/versions`, multipart: part `cardFile`, a zip | `assets.write` |
| Keep the copy not chosen in a save conflict | `PATCH /api/snapshots/{id}` `{"is_pinned": true}` | `assets.write` |
| (M6) Accept installs | `PUT /api/devices/{device_id}` `{"capabilities": {"remote_install": true}}` | `devices.write` |
| (M6) Add claimed games to the collection | `POST /api/collections/{id}/roms` `{rom_ids}` | `collections.write` |
| (M6) Claim install requests | `POST /api/devices/{device_id}/installs/claim` (only the device's own token) | `devices.write`, `roms.read` |
| (M6) Report an install request | `PUT /api/devices/{device_id}/installs/{request_id}` `{status, reason}` (only the device's own token) | `devices.write` |
| Firmware files, for BIOS files | `GET /api/firmware` (every system, no `platform_id`) | `firmware.read` |
| RomM's system for each firmware file, to match BIOS files by name | `GET /api/platforms` | `platforms.read` |
| Download a BIOS file | `GET /api/firmware/{id}/content/{file_name}` with `Range: bytes=…` | `firmware.read` |

### 8.1 Pairing

- Init takes `client` `romm-sync`, `platform` `analogue-pocket` (the `emulator` label of the Pocket's saves) and the plugin's version as `client_version`. It returns `expires_in` 600 seconds and `interval` 5 seconds.
- The approval link is `verification_path_complete` joined onto the server address, sub-path included.
- The plugin polls every 2 seconds (`POLL_INTERVAL` in `plugin/src/romm/pairing.rs`), faster than `interval`. While waiting, RomM answers `slow_down` to a poll inside 5 seconds of the last, which the plugin treats as still waiting; the first poll after approval gets the token all the same. A `429` adds 5 seconds to the wait.
- The approver chooses which of the requested permissions to grant, and can only grant ones they have themselves. RomM's own permission groups, Viewer and Editor, start with every one the plugin asks for, but an admin can change those groups, make others, or take a permission from one user.
- Polling `/api/auth/device/token` answers:
  - **400 `authorization_pending`** while waiting;
  - **400 `slow_down`** when polled faster than the interval;
  - **400 `access_denied`** for 60 seconds after the user denies, then `expired_token`;
  - **400 `expired_token`** when the code has expired or is unknown;
  - **429** past 60 polls a minute from one address;
  - **200** with the token on approval. The token is handed out once; a later poll gets `expired_token`.
- Pairing again with the same Pocket ID and user returns the same device, renamed to whatever the approver chose, with a new token. Earlier tokens stay valid until revoked in RomM.
- RomM picks a device's ID itself. Deleting a device in RomM deletes its tokens too, so later requests get `401`; pairing again then makes a new device with a new ID.

### 8.2 Save rules that matter

The wire format and RomM's source are in the [RomM API research](research/romm-api.md#save-channels-and-snapshots).

- **A channel belongs to one file** of one game, by the file's SHA-1, or its name and size when RomM has no hash. A push names the file (`rom_file_id`), and one into a channel of another file gets `422`. When RomM's file for a game is replaced, the game's channels stay on the old one.
- **A push names the snapshot it builds on** (`expected_current_id`, `null` for an empty channel). When the channel's current is another, RomM keeps the push as a branch, answers **409** with the current, and leaves the current as it is. The plugin always sends it: left out, RomM takes the current the Pocket last saw, and listing channels counts as seeing.
- **A push RomM already has** (the current's save, or one that differs only in a clock or scratch RAM RomM leaves out of a save's identity) is answered `200` with the current, and the Pocket is recorded as holding it.
- **RomM records the snapshot each device holds** in each channel: when it pushes, and when it downloads with `hold=true`.
- **Old snapshots are pruned per channel:** the newest 10 by default (`SNAPSHOT_RETENTION`), plus the current and pinned ones. The snapshot a device holds isn't kept, and a push building on one that's gone gets `404`. An unpinned branch goes after 30 days (`SNAPSHOT_BRANCH_LIFETIME_DAYS`). Snapshots can't be deleted. A channel's save goes when someone deletes the channel, or pushes a snapshot without a save. Restoring an older snapshot in RomM makes a new one.
- The Pocket's token is bound to its device, so channel and snapshot calls act for the Pocket without a `device_id`, and need only `assets.read` and `assets.write`.

## 9. Game sync

### 9.1 Systems

A mapping table (data in the plugin, with tests) turns RomM's system into the Pocket's platform ID. The table and where each entry comes from are in [research/pocket-cores.md](research/pocket-cores.md).

| RomM system | Pocket platform |
|---|---|
| `gb`, `gbc`, `gba` | `gb`, `gbc`, `gba` |
| `nes`, `famicom`, `fds` | `nes` |
| `snes`, `sfam`, `satellaview` | `snes` |
| `n64`, `nds`, `virtualboy`, `pokemon-mini` | `n64`, `nds`, `virtualboy`, `poke_mini` |
| `genesis`, `sega32`, `sms`, `gamegear`, `sg1000` | `genesis`, `32x`, `sms`, `gg`, `sg1000` |
| `tg16`, `supergrafx` | `pce` |
| `neo-geo-pocket`, `neo-geo-pocket-color` | `ngpc`, else jotego's `jtngp` / `jtngpc` (the Color core plays the first model's games too) |
| `wonderswan`, `wonderswan-color` | `wonderswan` |
| `atari2600`, `atari5200`, `atari7800`, `lynx`, `jaguar` | `2600`, `5200`, `7800`, `lynx`, `jaguar` |
| `colecovision`, `intellivision`, `odyssey-2`, `vectrex`, `fairchild-channel-f`, `arcadia-2001`, `adventure-vision`, `creativision`, `gamate`, `game-dot-com`, `supervision`, `mega-duck-slash-cougar-boy`, `astrocade`, `rca-studio-ii`, `vc-4000`, `interton-vc-4000`, `videobrain`, `arduboy` | one platform each, such as `coleco`, `intv`, `channel_f` |
| `neogeoaes`, `neogeomvs` | `ng`, for games in Darksoft format ([9.6](#96-neo-geo-games)) |
| Arcade, CD systems, computers | Not planned |

- A platform counts when an installed core lists it in `core.json`. A system with more than one platform goes to the first one a core plays.
- A game whose platform has no core is skipped with a reason, unless `copy_games_without_core` in `server.json` is `true` ([7.1](#71-on-the-card)): then it goes to its system's first platform anyway, ready for when a core is installed. A Neo Geo game is skipped all the same, since only the core's instance JSONs say which of its files to copy ([9.6](#96-neo-geo-games)).
- A core whose `core.json` or `data.json` is missing or can't be read is skipped, and the log says which and why; so is a folder in `Cores/` that can't be read. Its platforms count only if another core lists them. A folder whose name starts with `.` isn't a core.
- Game Boy games go to `gb`, even on a Pocket whose only Game Boy core is the Color one.

### 9.2 Choosing what to copy

A Neo Geo game's files are chosen as [9.6](#96-neo-geo-games) says. For each other game with a file on the server (physical and missing games are skipped first, with a reason, [9.3](#93-planning)), and a platform this Pocket plays ([9.1](#91-systems)):

1. Take its files in the `game` category (or uncategorised), ignoring manuals and other documents.
2. Find the extensions the platform's cores accept: the `extensions` of each core's game slot in `data.json`, the slot with no fixed `filename` that isn't `nonvolatile`, core-specific or an instance JSON. When they list none (ColecoVision's lists none), or the platform has no core, use the table's usual extensions for it. Extensions match whatever their capitalisation.
3. If a file has an accepted extension, copy it as it is.
4. If it's a zip and the core doesn't take zips, look in `archive_members` for a file with an accepted extension. The plugin then knows the name, size and hashes it will unpack before downloading. A zip whose contents RomM didn't list, as it doesn't for a zip in the game's own folder, when it doesn't hash, or for a zip it last hashed before 4.9.0 ([19](#19-open-questions), question 7), is left out of the choice, and when nothing else fits, the game is skipped with a reason. Unless `unzip_unlisted_zips` is `true` ([7.1](#71-on-the-card)): then the zip can be chosen too. It may hold a manual or anything else, so one in a folder inside the game's, such as `Extras/`, is chosen only when nothing else fits. One at the top of the game's folder comes before any file in a folder inside it, which may be a bonus. RomM's region order (step 5) picks between that zip and the files beside it, and when it can't, the zip is left out. A chosen zip's game is named after the zip (`Pokemon Red (USA).zip` becomes `Pokemon Red (USA).gb`, with the platform's first extension until the download shows which file it holds). Once it's downloaded, the one file in it with an accepted extension is taken out, with folders and the `__MACOSX` copies a Mac adds ignored. Of several, it's the one with the size and MD5 the manifest records for a game already on the Pocket, so adding a region to the zip never puts another game under the same save. Without that one, RomM's region order picks. None, or a tie, skips the game with a reason. The file keeps its own extension, and when that changes the path, the path is checked again before writing, so something already there is never replaced. It's checked by the zip's own CRC, since any hash RomM has for the zip may be another file's.
5. More than one file that could be the game (a game folder holding several regions): RomM's region order picks one, by the regions in the files' names (`(USA)`, `(U)`, `[E]`, as RomM reads them). The order is `scan.priority.region` in RomM's `config.yml`, read from `GET /api/config`, or RomM's own `us, wor, ss, eu, jp` when that can't be read. When no file names a region in the order, or the best two tie, the game is skipped with a reason rather than guessed. A game already on the Pocket keeps the file the manifest records it came from (`romm_file_id`) while that's still one of these. When that file is a zip RomM listed, or is gone, as when the zip was unpacked in RomM, the game keeps the file with the size and MD5 the manifest records, the first of them when there are identical copies. So a better region added to RomM later, or to the zip, doesn't replace it, and its save stays with the same game.
6. Use RomM's file name (for a file in a zip, its name without the zip's folders), with the extension spelled as the platform's first core spells it (`.GBA` → `.gba`), cores taken by folder name. Characters FAT32 and exFAT can't hold (`\ / : * ? " < > |` and control characters) become `_`. A name with nothing else left is skipped with a reason. The path is `Assets/<platform>/common/<name>`. A game already on the Pocket stays in the folder it's in, even when a core that comes first for its system was installed since, which would give it another platform's folder now ([9.5](#95-bios-files), step 1).
7. Two games that would land on the same path, compared without regard to capitals as the card does: keep the first and skip the second with a reason.
8. Nothing suitable: skip with a reason ("no file this Pocket takes (.gba)").

### 9.3 Planning

Inputs: the Pocket collection's games (with files), the manifest, the card, the installed cores, and the save conflicts left unanswered in this run.

| Case | Result |
|---|---|
| In the collection, not in the manifest, nothing at the target path | **Add** |
| In the collection, not in the manifest, anything at the target path | **Skip**, with a reason ("something RomM Sync didn't put there is already at …"), without reading it. One line counts these and points to Repair |
| Repair: in the collection, not in the manifest, an identical file at the target path: its size and MD5 match those of the file RomM's makes (RomM's own, or the one it listed in its zip) | **Adopt**: record it as managed without copying, even when it's too big to download. RomM with no hash known to be its (a zip copied as it is, or one RomM didn't list): **Skip**, saying so. A different file: **Skip**, as Sync now does |
| Repair: in both, the card file's MD5 isn't the manifest's `md5` | Identical to the file RomM's makes now: **Adopt** it at its path. Otherwise it's damaged: copy RomM's file over it, at its recorded path, keeping its name |
| Repair: in both, RomM has another file for the game under another name, and the file at its path is identical to the one RomM's makes | A replace stopped before deleting the old file: **Adopt** the new one, then delete the old one and move its save and clock as for a **Rename** |
| In the collection, not in the manifest, the target path recorded for another game | That game is removed in this sync: **Add**, since removals come first. It stays: **Skip**, with the same-path reason naming it |
| In both, RomM's file is the one recorded (`romm_file_id`), and its MD5 differs from `romm_file_md5`, or, when either has no hash, its size differs from `romm_file_size`. For a zip copied as it is, or one RomM didn't list, another size is a change even with the same MD5, renamed or not: RomM's hash for a zip in a game's own folder covers only the biggest file inside | **Update**: copy RomM's file over the card file, at its recorded path, keeping its name. From a zip, it's the file the Pocket has while that's still in the zip ([9.2](#92-choosing-what-to-copy), steps 4 and 5) |
| In both, RomM renamed the file (`romm_file_name`), the same MD5 on both sides, and the name it gets on the card changes | **Rename** the card file, then its save and clock (`Saves/<platform>/common/<stem>.sav` and `.rtc`) when they're there, so its core still finds them; no copy. Nothing is ever replaced: when something is at the new name, the game keeps its old one, the log says so, and the next sync tries again. A save in the way stays where it is. The save record follows a save that moves; when the save can't follow, the record is dropped ([7.1](#71-on-the-card)) |
| In both, RomM renamed the file without hashes on both sides | It can't be shown to be the same file: **Update** in place, keeping the name on the card |
| In both, RomM renamed the file, the same MD5 on both sides, but its name on the card stays (a zip whose file inside keeps its name, or only capitals changed) | Refresh `romm_file_name` in the manifest; nothing on the card changes. Without hashes on both sides, the row above applies: an **Update** in place |
| In both, the recorded file is gone from the game in RomM, or its cores no longer take it, and another is chosen: the one identical to the file on the Pocket, when RomM has it ([9.2](#92-choosing-what-to-copy), step 5) | **Update** to that file: over the old one when it has the same name; otherwise copied to its own name, checked as for **Add**, then the old file is deleted and its save and clock move as for a **Rename** |
| In both, only the game's name changed in RomM | Refresh `name` in the manifest; nothing on the card changes |
| In the manifest, not in the collection | **Remove**: delete its files by the paths the manifest records, without reading them ([7.3](#73-rules)), and its record. A file that can't be deleted keeps the record, so the next sync tries again. Its save is synced one last time first, unless saves are skipped in Settings ([10.6](#106-removed-games)). Unless that last sync didn't finish: its save conflict skipped, left unasked because saves stopped syncing, or changed again meanwhile, or its sync failed or never ran because saves stopped (**Hold**: it stays on the Pocket, recorded, and the sync that syncs its save removes it; the log says why). A removed game whose save can't be synced, as the log says, isn't held: its file is gone from RomM, its save is another game's too, RomM's copy isn't a Pocket save, or the sign-in doesn't allow saves. A path a held game holds stays taken, so a game planned to go there isn't copied, renamed or adopted there this sync, and the log says so |
| In the manifest, card file missing (deleted on the Pocket or by hand) | **Re-add**, logged as copied again so the user notices. When it gets a new name, because RomM renamed its file meanwhile, its save and clock move to it as for a **Rename**, as they do when Repair adopts the file there instead |
| A physical game in RomM (one with no file), or one whose file is missing on the server | **Skip**, with a reason. A copy already on the card and its manifest record stay as they are: the game is still in the collection, so it isn't removed |
| No core for its platform, or no suitable file | **Skip**, with a reason |

How RomM reports a changed file:

- A file renamed or moved on RomM's disk keeps its game, with a new `file_name`: a scan matches it to the game by its CRC, MD5 and SHA-1, or else by its title ID, or else by its name ([research](research/romm-api.md#physical-missing-and-renamed-games)). RomM reads title IDs for N64, and for DS when the server turns that on. With hashing turned off in RomM, a renamed file with no title ID becomes a new game instead.
- A different dump under a new name becomes a new game with a new ID, synced once it's in the collection. The old game is flagged missing until it's taken out of the collection. But a dump with the old game's title ID, such as a later revision of an N64 game, takes over the old game instead, so it's an **Update**.
- A physical game never gets a file. Adding the game's file to RomM makes a separate game, which has to be added to the collection.
- A scan flags a game missing when it can't find the game's file, such as on a share that wasn't mounted, and clears the flag when a later scan finds it. That's why a missing game is skipped, never removed.

Repair reads each file back from the card to hash it: a managed file at its recorded size, and a file in the way only when its size is the one RomM's would have. That's acceptable for cartridge-sized files, and only Repair does it. A file that can't be read back is logged, and its game left as it is.

What changed in RomM is told from RomM's file details against what the manifest recorded; the card's files are never read for it ([7.3](#73-rules)). A game already on the Pocket stays in its folder ([9.2](#92-choosing-what-to-copy), step 6), and a rename or a new file for it goes there too.

(Later) For speed on later runs, `GET /api/collections/{id}` gives `rom_ids` and `updated_at`. If neither changed since the last run, only games with `updated_after` the last sync need fetching. Planning also depends on what RomM's `updated_at` doesn't see (the cores installed, Settings, files deleted by hand), so this waits until a sync is measured slow.

The plugin can't see the card's free space. The confirmation shows the total to download, and running out of space during the transfer stops the run cleanly ([section 13](#13-safety-rules)).

### 9.4 Transfer pipeline

For each game to add or update:

1. **Download** into `host/tmp/<rom_id>/`, in pieces of 32 MiB with `Range`, appending each to one file and hashing it as it comes, so only one piece is ever held in memory. A file bigger than one piece logs how much is downloaded after each piece. The last piece asks for one byte more than RomM's size leaves, so the file ends where a piece comes back shorter than asked for, without asking again, or where RomM answers `416` ([3.2](#32-the-plugin-host-pocket-sync)), and a file longer than RomM says shows up: downloading stops once there's more than RomM's size. A server that doesn't serve pieces sends the whole file to the first request: it's taken as it is, and one over 50 MB ends the call, as a request with no response does ([3.2](#32-the-plugin-host-pocket-sync)). A piece RomM answers with a `5xx` or `429` is asked for again, 2 seconds later, up to three times in all, before the game fails. So is one that fails without a response in the rare way that doesn't end the call; a connection refused or cut off ends it, and the next sync starts that game again. A game that fails is logged with the reason and the run carries on with the next; the next sync tries it again.
2. **Check** size, and the hash when RomM has one, against RomM's file details. A zip is checked by size only: RomM's hash for a zip is over the files inside it, not the zip ([research](research/romm-api.md#game-files)), so each unpacked file is checked against its own hash in step 3.
3. **Unpack** if needed, into `host/tmp/<rom_id>/` beside the zip, a piece at a time, and check the unpacked file against `archive_members`. A file from a zip RomM didn't list is checked by the zip's own CRC.
4. **Copy to the card** from `host/tmp/` as `<name>.part`, in large sequential writes (1 MiB at a time), then rename to the final name. A game's own `.part` is named `<name>.romm-sync.part`, so it can never be a file of the user's, and a leftover one is known to be the plugin's.
5. **Record** the file in the manifest (in memory; written when the sync finishes, [7.1](#71-on-the-card)).
6. **Delete** `host/tmp/<rom_id>/`, whether the game was copied or not.

Rules:

- No downloading or unpacking on the card, and no hashing there except by Repair.
- No reading files back from the card to check them. They were verified in `host/` first, so the size after copying is enough: a `.part` that isn't the size checked isn't renamed into place.
- Removals run before additions to free space.
- A download that can't be kept in `host/tmp/`, as when the computer's disk is full, stops copying as a full card does: the log says how many games weren't copied and why, and the manifest's game records aren't written ([13](#13-safety-rules), rule 7).

Plugins run on one thread, so downloading and copying take turns rather than overlapping.

### 9.5 BIOS files

Some cores won't play a game without a BIOS file, such as jotego's Neo Geo Pocket cores, which need `ngp.rom`. Sync now copies the ones the Pocket's games need from RomM's firmware, unless `copy_bios_files` in `server.json` is `false` ([7.1](#71-on-the-card)). The cores' BIOS files, and the sources of the table below, are in [research/pocket-cores.md](research/pocket-cores.md#bios-files).

1. **Which games:** those on the Pocket after this sync: the games copied in this run and those already there. A game already there counts for the platform its file is in, as the manifest records it, not the one it would go to now, which changes when a core that comes first for its system is installed. Games skipped for any reason don't count, nor do games this sync removes, and with no games, no BIOS files are copied. A game kept back because its save's last sync didn't finish (**Hold**, [9.3](#93-planning)) doesn't count either, since that's decided after the BIOS files are matched; it was on the Pocket already, so its BIOS files usually are too.
2. **Which BIOS files:** each slot, in the `data.json` of the cores installed, that has a fixed `filename`, isn't `nonvolatile` or an instance JSON, and whose own platform (`platform_ids[bits 24–25]` of `parameters`) is one of those games' platforms. Optional slots count. A slot for another platform is left out, as jotego's `crtcfg.bin` is (a CRT setting, for its second platform `jtpatreon`). So is a `filename` that isn't a plain file name: one with a `/` or `\`, `.` or `..`, or a character the card can't hold.
3. **Where:** `Assets/<platform>/<author>.<core>/<filename>` when bit 1 of `parameters` says the file is the core's alone, as janisc.NGPC's `boot0.rom` is; otherwise `Assets/<platform>/common/<filename>`. Two cores naming the same path share one file.
4. **Already on the Pocket:** a BIOS file in the manifest whose file is on the card is left alone, and so is anything else at its path, which the plugin never replaces ([13](#13-safety-rules), rule 1): to have RomM's copy instead, delete it. One log line counts both. A BIOS file in the manifest whose file is gone is copied again.
5. **Which of RomM's files:** when a BIOS file is missing, RomM's firmware is read once (`GET /api/firmware`, every system). RomM computes the MD5 and SHA-1 of every firmware file. Its names are the uploader's and often differ from the cores' (`gb_bios.bin` for `dmg_bios.bin`), and a file can be under another system. A file RomM's last scan couldn't find (`missing_from_fs`) is left out, since it can't be downloaded.
   - **A BIOS file the plugin knows** (`KNOWN` in `plugin/src/bios.rs`: platform, file name and the SHA-1s of the dumps it takes) takes the RomM file with one of those SHA-1s, whatever its name or system; of several, they're the same dump, so the lowest ID. A RomM file with its name but another SHA-1 isn't used: the log names it and says the core isn't known to take it.
   - **A BIOS file the plugin doesn't know** takes the RomM file with the same name, ignoring case, on a RomM system that maps to its platform ([9.1](#91-systems)), read with `GET /api/platforms`. One such file is taken, with or without an MD5. Several with different MD5s skip it with a reason rather than guessing; several identical ones give the lowest ID. When RomM's systems can't be read, the log lists these BIOS files as not copied, and the ones the plugin knows are still copied.
   - **Neo Geo's BIOS files** (`uni-bios_4_0.rom`, `000-lo.lo` and `sfix.sfix`, in `KNOWN`) usually exist in RomM only inside MAME's `neogeo.zip`, whose contents RomM doesn't list ([research](research/neo-geo.md#bios-files)). One RomM has no separate copy of is taken from the `neogeo.zip` in the firmware of the RomM system the Pocket's Neo Geo games are on: the system their `platform_id` names, since two RomM systems can share a slug, the lowest ID first when they're on several. The zip is downloaded once for all three, and each is taken out in `host/tmp/` and checked against the size and MD5 of the dump `KNOWN` lists before it's written to the card. A `neogeo.zip` under another system, such as arcade, isn't looked at yet ([section 2](#2-scope), Later). With no `neogeo.zip` there, or one without a dump the core takes, the log names the BIOS file and the system to upload `neogeo.zip` to.
   - **None:** one log line lists every BIOS file RomM has no copy of.
6. **Copy:** every missing BIOS file is matched to RomM's first, so the log says what RomM lacks, and how many will be copied and how big, before anything is downloaded. Then each is copied as a game is ([9.4](#94-transfer-pipeline)): downloaded into `host/tmp/bios-<firmware_id>/`, checked against RomM's size and MD5, written as `<filename>.romm-sync.part` and renamed into place, then recorded in the manifest's `bios_files` ([7.1](#71-on-the-card)). One that fails is logged and the next is copied; a rejected sign-in, a card problem or a download the computer can't keep stops the run, before any game is copied. Either way, the log ends the step with how many were copied.
7. **When:** before the first game download ([5.2](#52-sync-now), step 6), even when there are no games to copy. The question asked before removing games counts them with the games, and **Show details** lists them.
8. **Never removed by a sync:** not when RomM no longer has the file, the core is uninstalled or `copy_bios_files` turns `false`, since a core may still need it. Only Unpair removes the BIOS files the plugin put on the Pocket, and its question counts them ([5.5](#55-options-and-settings)). Pair as new device clears their records ([13](#13-safety-rules), rule 8). Nor does a sync update them: a core takes only the dumps of a BIOS file the plugin knows, whatever RomM's file is called, and RomM's firmware is read only when one is missing. Repair ([5.5](#55-options-and-settings)), unless `copy_bios_files` is `false`, reads back each BIOS file the games need that the plugin put on the Pocket: one whose MD5 isn't the manifest's `md5` is copied again from RomM's file for it (step 5), over the old one, unless it's identical to that file already, which is then recorded. Something the manifest doesn't record at a BIOS file's path counts as on the Pocket, as in step 4, and is recorded when its size and MD5 match RomM's file. Otherwise it's left, as a sync leaves it, with a log line when RomM has a different file for it or no hash of it. For a Neo Geo BIOS file from `neogeo.zip`, RomM's file is the one the zip holds, which Repair compares by the size and MD5 of the dumps `KNOWN` lists. RomM's firmware is read whenever one of these needs it. A BIOS file no core needs now isn't checked.
9. **Permissions:** `firmware.read`, and `platforms.read` for the name match. When RomM refuses the firmware list, the log says copying BIOS files is off, and the games sync as usual.

### 9.6 Neo Geo games

The plugin supports one Neo Geo core, **Mazamars312.NeoGeo**; the others wait for later ([section 2](#2-scope)). It loads a game from a folder of files in Darksoft's layout, `Assets/ng/common/<folder>/`, through an **instance JSON**: a file the core comes with, one for each game it plays, naming the game's folder (`data_path`) and the files to load from it (`data_slots`), with hardware settings some games need. The plugin reads them, and never writes, renames or deletes one. So the Pocket lists every game the core has an instance JSON for, on the card or not, which the README explains. The cores, their files and RomM's side are in [research/neo-geo.md](research/neo-geo.md).

1. **Which games:** a game on a RomM system that maps to `ng` ([9.1](#91-systems)) is copied when it's a Darksoft set: RomM lists it as a folder of files, `fs_name` being the folder, or as a zip holding them (step 7). Anything else, such as a MAME zip, is skipped with a reason, since the cores don't load it. Physical and missing games are skipped first, as for any game ([9.3](#93-planning)). RomM gives clones the same name, so the log and **Show details** name a Neo Geo game with its folder: "Super Baseball 2020 (2020bba)", or a zipped one with its zip: "Metal Slug 2 (mslug2.zip)".
2. **Instance JSONs:** the JSON files in `Assets/ng/Mazamars312.NeoGeo/`, read on each sync that has Neo Geo games to plan: about 250 small files. One that can't be read or parsed, isn't an instance JSON, lists no files, or names a folder or file the card can't hold (such as `../common`) is rejected: it's left out, and the log says which and why. A game is copied when an instance JSON's `data_path`, without a `/` at its end, is the game's folder, ignoring case as the card does. Otherwise it's skipped with a reason ("the Neo Geo core has no instance JSON for `mslug2`"). Without the core, Neo Geo games aren't copied, even when `copy_games_without_core` is `true` or another Neo Geo core is installed, and the log says they need Mazamars312.NeoGeo. A game already on the Pocket whose instance JSON is missing or rejected, or whose core is gone, stays as it is: it isn't updated, renamed, copied again or repaired until the instance JSON is back, and the log says why. It's still removed when it leaves the collection, by its recorded paths.
3. **Which files:** the files the game's instance JSON lists in `data_slots`, each of which must be one of the game's files in RomM, by name. A set missing one is skipped with a reason naming it. The set's other files, such as Darksoft's `fpga`, stay behind. These few fixed names are the check that a game is in Darksoft's format, made before anything is downloaded. The files' sizes aren't checked against the core's `size_maximum`.
4. **Where:** `Assets/ng/common/<folder>/<file>`, with RomM's names. A folder or file name the card can't hold, or that's empty, `.` or `..`, skips the game with a reason. Of two games with the same folder, compared without regard to capitals, the first keeps it and the second is skipped, as in [9.2](#92-choosing-what-to-copy), step 7. A zip RomM didn't list, which may not be a Darksoft set, never takes a folder another game wants, whichever comes first.
5. **Planning:** the game is planned as one ([9.3](#93-planning)), from RomM's file details against the manifest's records of its files:
   - **Add** when nothing is at any of its files' paths. Anything at one of them skips the game as in the way, without reading it, and Repair adopts it. The folder itself may be there already, holding other files.
   - **Re-add** copies again those of the game's files that are gone from the card.
   - **Update** when RomM's files for it changed: a file's MD5, or its size when either side has no hash or the game is in a zip RomM didn't list ([9.3](#93-planning)), or a file the instance JSON now lists. The changed and new files are copied, over the game's own files at their recorded paths or where nothing is. A file the instance JSON no longer lists stays on the card, recorded, until the game is removed; it isn't updated or copied again. Something the plugin didn't put there, at the path of a file to copy where nothing should be, holds back the whole update, and the game is skipped as in the way: a game updated in part may not run.
   - **Rename** when RomM's folder for it has a new name, with the same files: they're moved to the new folder, only where nothing is, and the save follows when the instance JSON it's named after changes ([10.1](#101-where-saves-live)). Something already at one of the new paths keeps the game where it is, and the log says so, as for any game. A game whose files changed too, or are missing from the card, is updated in its old folder first, and moved by the next sync. A file gone from the card that the core no longer loads isn't recorded in the new folder. When none of the game's files are left in the old folder, the game is planned at the new one. A move a stopped sync left partway, or didn't record, is Repair's to finish: Sync now skips the game as in the way when a recorded file is gone from the old folder and something is at its new path. Repair records the files already in the new folder that are identical to the recorded ones or RomM's, moves the rest, and copies any that are missing, damaged or changed to the new folder. When a file the core loads differs there, the game is left as it is, and the log names the file.
   - **Remove** deletes its files by their recorded paths, then its folder when that leaves it empty.
   - **Repair** reads back the game's files. For a game the manifest records, each is treated as [9.3](#93-planning) treats a game's file: one identical to RomM's is recorded, and a damaged or missing one is copied again. A game it doesn't record is adopted as a whole: when every one of its files on the card is identical to RomM's, they're recorded and the missing ones copied, so a game a stopped sync copied partway is finished. When one differs, or RomM has no hash known to be its, the whole folder is left alone, and the log names the file. Neo Geo games are up to 90 MB, so Repair takes longer on a Pocket with them.
6. **Transfer:** every file of the game is downloaded into `host/tmp/<rom_id>/` and checked against RomM's size and MD5 ([9.4](#94-transfer-pipeline)) before any is written to the card. Then each is copied as `<file>.romm-sync.part` and renamed. When one can't be copied, the files this sync wrote where nothing was are deleted, then the folder when that leaves it empty, and the game is logged as not copied. An Update that fails partway records the files it replaced, and the next sync copies the rest. A sync stopped mid-game (Stop, card pulled out) leaves what it wrote: the next Sync now skips the game as in the way, pointing to Repair, which finishes it (step 5).
7. **Zipped sets:** a game whose one file is a zip holding the files an instance JSON lists, by their names without the zip's folders, goes to the folder named after the zip without `.zip` (`mslug2.zip` to `mslug2`), which must be that instance JSON's `data_path`. When RomM lists the zip's contents (`archive_members`), they're checked before downloading, and each file is taken out in `host/tmp/` and checked against RomM's hashes for it. A zip RomM didn't list is looked inside only when `unzip_unlisted_zips` is `true` ([9.2](#92-choosing-what-to-copy), step 4), and each file is checked by the zip's own CRC. One that doesn't hold the files skips the game with a reason, and nothing is written to the card. The files' records have `source` `zip-member`.
8. **BIOS files** come from RomM's firmware as other games' do, Neo Geo's usually out of `neogeo.zip` ([9.5](#95-bios-files), step 5). **Saves** are in [10.1](#101-where-saves-live).

## 10. Save sync

The **Saves** setting, in Settings' Sync settings, turns all of this off except Memories ([10.8](#108-memories)) and system saves ([10.9](#109-system-saves)), which each have a setting of their own: skipped, no save is read, synced or backed up, and no game is held for its save; a save still moves with its renamed game ([5.5](#55-options-and-settings)).

### 10.1 Where saves live

- **On the Pocket:** `Saves/<platform>/common/<file stem>.sav`, named after the game's file, written by whichever core plays the game. Only `.sav` files are synced. `.rtc` clock files (mincer_ray.GBA) stay on the card untouched, except that both move with their game when it gets a new name: RomM renamed its file, or has another file for it under a new name ([9.3](#93-planning)).
- **In RomM:** the game's **Pocket channel**, a channel on the RomM file the plugin copied, labelled `analogue-pocket-<first 8 hex digits of the Pocket ID>` (for example `analogue-pocket-6f1c5d0e`). Each of its snapshots holds the card file byte for byte, as a `native` save of one file, with `emulator` `analogue-pocket`. The push names the save after the card file, and RomM keeps it under that name with the upload time added (`Metroid Fusion (USA) [2026-12-22_11-54-46-783].sav`). The plugin never reads that name: RomM's copy comes down to the game's save path ([research](research/romm-api.md#save-channels-and-snapshots)).
- **Finding it:** the channel the save record names (`romm_channel_id`). A game without one takes the oldest of the user's channels on its file with the Pocket's label, or gets a new one from its first push.
- **A new file means a new channel.** A channel belongs to one file ([8.2](#82-save-rules-that-matter)). When RomM's file for the game is replaced or changed, or the plugin copies another of the game's files ([9.3](#93-planning)), the recorded channel is no longer on the game's file. The save then goes to a new Pocket channel on the game's file, as a save never synced there, and the old channel stays in RomM. RomM keys a channel to its file's SHA-1, or its name and size when it has no hash, and keeps a file's ID when its contents change, so after a change in RomM that the plugin notices ([9.3](#93-planning)) the recorded channel is on no file ([research](research/romm-api.md#save-channels-and-snapshots)); a recorded channel RomM reports on another file, or on none, counts as the game's file having changed. Sync now syncs each game's save on the file the game was copied from before the transfer. A game whose RomM file changed under the same ID waits, and the log says so: its old channel is on no file, so its save can only go to the changed file's Pocket channel. A game the transfer puts another or the changed file of on the Pocket is synced after the transfer, on that file's Pocket channel, so the save moves only once that file is on the Pocket. A game whose update or copy fails, or that this sync doesn't copy, keeps its save where it was until a sync puts the file on the Pocket.
- **Two games, one save.** Games whose files have the same name, without the extension, in one folder (`Tetris.gb` and `Tetris.gbc`) share one save on the Pocket, which can't go to two Pocket channels. Neither game's save is synced, and the log says so. A game being removed doesn't count against a staying game, which has the save to itself once it's gone, but its own last sync is skipped ([10.6](#106-removed-games)); a game the sync adds counts from the sync after.
- **Neo Geo games** ([9.6](#96-neo-geo-games)) keep their memory card save in the core's folder of `Saves/ng/`, named after the instance JSON the core loaded the game with: `Assets/ng/Mazamars312.NeoGeo/Metal Slug 2.json` saves to `Saves/ng/Mazamars312.NeoGeo/Metal Slug 2.sav`. Saves the other Neo Geo cores write, in their own folders, aren't synced. Its Pocket channel is on its program, `prom`, which every instance JSON lists: clones can share graphics and sound files, and RomM knows a channel's file by its contents. A zipped game's is on the zip. RomM knows a zip in the game's own folder by its biggest file alone, which a clone's zip may share. So when one is deleted in RomM and its clone scanned in later, RomM can give the clone the deleted game's save. That's rare, and accepted: preventing it would mean not syncing those games' saves. When RomM has no hash of `prom`, it knows the file only by its name and size, which other games' can share, so the game's save isn't synced, and the log says why. A push names the `core` that wrote the save, `Mazamars312.NeoGeo`, without its version, since other Neo Geo cores can't all load it. The backup RAM every Neo Geo game shares (`backup.bak`) is a system save ([10.9](#109-system-saves)).
- Each Pocket is its own RomM device with its own channels. Pockets never share saves with each other, and in v1 not with libretro clients either ([ADR 0001](adr/0001-pocket-saves-stay-separate.md)).

### 10.2 Records

- RomM records which snapshot of each Pocket channel the Pocket holds.
- The manifest keeps the same thing on the card (`path`, `base_md5`, `romm_channel_id`, `romm_file_id`, `romm_snapshot_id`, `romm_content_hash`), so decisions don't depend on the server alone and any computer can carry on.

### 10.3 Decisions

Each side is compared with the last-synced state in the manifest's save record. A record whose channel is no longer on the game's file is compared as never synced ([10.1](#101-where-saves-live)).

**The Pocket's side:**
- **same:** the card file's MD5 equals `base_md5`;
- **changed:** it differs;
- **deleted:** there's a save record but no card file;
- **new:** a card file but no save record (never synced);
- **none:** neither.

Something at the save path that isn't a file, such as a folder or a link, isn't a save. It's never read or replaced: the game's save is skipped, and the log says so.

Only a Pocket save counts on RomM's side: a single file in its emulator's own format (save `shape` `SINGLE`, `format` `native`) that no other emulator wrote. That's a snapshot the plugin pushed (snapshot `emulator` `analogue-pocket`), whatever its save names, since RomM keeps the first save row it gets for some bytes, or one whose save names `analogue-pocket` or no emulator, as a save uploaded in RomM's web page does ([research](research/romm-api.md#save-channels-and-snapshots)). Another client given the Pocket channel, such as a libretro emulator, can make a current save of another kind, which the Pocket's cores can't read. It's never compared or copied to the Pocket: the game's save is skipped, and the log says so, until a Pocket save is current again (restored in RomM, for example).

**RomM's side** (the Pocket channel's current snapshot):
- **same:** it's the recorded snapshot (`romm_snapshot_id`), or a newer one holding the recorded save (`romm_content_hash`), as restoring that snapshot in RomM makes;
- **newer:** another snapshot is current, and it has a save;
- **deleted:** there's a save record, but the Pocket channel is gone or its current has no save;
- **new:** a Pocket channel whose current has a save, but no save record;
- **none:** neither.

| Pocket | RomM | Action |
|---|---|---|
| same | same | nothing |
| changed | same | upload |
| same | newer | back up the Pocket's copy, then download |
| same | deleted | back up the Pocket's copy, delete it on the card, drop the record |
| changed | newer or deleted | **ask** (save conflict) |
| deleted | same | nothing: it stays deleted |
| deleted | newer | **ask** (save conflict) |
| deleted | deleted | drop the record |
| new | none | upload |
| none | new | download |
| new | new | **ask** (save conflict) |
| none | none | nothing |

- **Identical contents are never a conflict.** Whenever RomM's current save has the card file's MD5, the plugin records that snapshot as the one the Pocket holds (`hold=true`) and goes on, whatever the table says, unless neither side changed: the record already says so. That covers the same save on both sides, and a run cut off after an upload, before the manifest was written.
- RomM's copy only changes when someone pushes, restores or deletes a save there by hand. Restoring an older snapshot in RomM makes a new one, which the Pocket takes as newer.
- **A save deleted on the Pocket stays deleted.** Its record stays in the manifest with no card file. RomM's copy comes back in two ways: RomM's copy changes (asked, since both sides changed), or the game is removed and later added back ([10.6](#106-removed-games)). If the Pocket writes a new save for the game, that one is "changed" and is uploaded. A **Restore deleted saves** option is planned for later ([section 18](#18-milestones)).
- **A save deleted in RomM is deleted on the Pocket too,** after a backup to `host/backups/`, unless the Pocket's copy also changed, which makes it a save conflict.
- Saves are small, so hashing them on the card is acceptable.

Sync now and Repair sync saves before the question about removing games, a game being removed included, one last time, and, for the games they copy or adopt or put another or a changed RomM file of on the Pocket, after the transfer; they ask about each save conflict, a push RomM answers with `409` included ([5.4](#54-save-conflicts)), and keep a game being removed whose last sync didn't finish (**Hold**, [9.3](#93-planning)).

### 10.4 Upload and download details

- **Reading RomM's side:** `GET /api/channels` lists the Pocket channels on the files of the games in the manifest, those being removed included, a hundred files a request, so the address stays under the 8 KB request line nginx, in front of RomM, takes by default. A single file RomM no longer has fails a whole listing with `404` ([research](research/romm-api.md#gotchas), gotcha 15), so the files of a listing that fails that way are listed again one at a time, which says which ones RomM doesn't know. A recorded channel it doesn't list is asked for by its ID: gone (`404`) means it was deleted in RomM, and one on another file, or on none, means the game's file changed ([10.1](#101-where-saves-live)).
- **Upload:** push to the Pocket channel with the recorded snapshot as `expected_current_id`, and the card file as a `SINGLE`, `native` save with its MD5. A new channel (none yet, or the recorded one deleted in RomM) is made by a push with no `channel_id`, `null` as `expected_current_id`, and the Pocket's label. `201` (a new current) and `200` (RomM's current already holds it) are recorded: the snapshot RomM answers with, its save's hash, and the card file's MD5 as `base_md5`. A `409` means RomM's copy changed after the check: RomM kept the push as a branch, and the game joins the conflict questions.
- A save that starts as a zip does (`PK\x03\x04`) isn't uploaded, since RomM would take it for one ([research](research/romm-api.md#gotchas), gotcha 19): the log says so.
- **Download:** the current snapshot's save, held in memory, since saves are small, and checked against RomM's MD5 for it. The card's copy is backed up to `host/backups/` first, then the snapshot is recorded as held (`hold=true`), then RomM's copy is written to the card as `<save>.romm-sync.part` and renamed. A refused hold, or a backup that can't be written, leaves the card's copy as it is; a write that fails after the hold leaves RomM's record of what the Pocket holds ahead, which nothing relies on, since every push names the snapshot it builds on.
- **The Pocket must be off the card while it syncs.** Pocket Sync already requires the card to be in a reader, or the Pocket in USB mode.

### 10.5 Conflicts and keeping the other copy

The copy not chosen is pinned in RomM, so pruning never drops it ([8.2](#82-save-rules-that-matter)).

- **"Keep Pocket's":** RomM's copy, the current, is pinned when it has a save, then the Pocket's copy is pushed with it as `expected_current_id`, so it becomes the current. Pinning first means RomM's copy is never left unpinned behind the Pocket's. With the Pocket channel deleted in RomM, the push makes a new one and nothing is pinned. A `409` here means RomM's copy changed again meanwhile: RomM keeps the push as a branch, and the next sync asks again. If the Pocket's side is a deletion, nothing is pushed and the save stays deleted: RomM's copy, which nothing else would keep from pruning, is pinned, and RomM's current is recorded in the manifest as the one the Pocket holds.
- **"Use RomM's":** RomM's copy is downloaded and checked first, so nothing changes when it's no good. The Pocket's copy, if there is one, is kept in RomM as a branch, pushed on the recorded snapshot (`null` for a save never synced), which is pinned: it isn't stuck on one computer. When the question came from a `409`, that branch is already there, and is pinned. Then the Pocket's copy is backed up to `host/backups/` on this computer: as the save's only copy, never pruned ([7.2](#72-on-the-computer-host)), when RomM couldn't keep it, because the Pocket channel itself was deleted in RomM, the save starts like a zip and can't be pushed, or RomM no longer has the recorded snapshot to build on (`404`, as once more than 10 newer ones were made). Then RomM's copy is written to the card, and recorded as held, or, if RomM's side is a deletion, the card file is deleted and the record dropped. Should RomM take the push as its current, which only a change in RomM meanwhile could make it do, RomM's copy is pinned, the Pocket's stays, and nothing else changes. A failed attempt leaves its pinned branch, and the next sync asks again.
- **Skip for now:** nothing moves; the question comes back next sync. A game being removed stays on the card until it's answered.
- An answer given after the Pocket's copy changed since the question (deleted, or put back) does nothing, and the next sync asks again.

### 10.6 Removed games

When a game leaves the Pocket collection, its save is synced one last time (step 4 of [5.2](#52-sync-now)), unless saves are skipped in Settings. Then the game's manifest entry goes, and the `.sav` stays on the card, ignored. If the game comes back later, the leftover save is treated as never synced: uploaded if the game has no Pocket channel with a save, asked about unless identical otherwise. A save deleted on the Pocket before the game was removed is forgotten with the record, so adding the game back brings RomM's copy down again. A removed game whose file RomM no longer has can't be synced that last time: the log says so, and its save stays on the card. Nor can one whose save is another game's too ([10.1](#101-where-saves-live)); a game being removed doesn't count against a staying game's save, which is that game's alone once it's gone. A removed game whose last sync didn't finish, its save conflict unsettled or its sync failed, stays on the Pocket for now (**Hold**, [9.3](#93-planning)).

### 10.7 Shared saves (later)

A later milestone lets a game carry on between the Pocket and libretro clients (Rommarch, RomP, RomM's web player), switched on one system at a time once its conversion is tested on a real Pocket. The [research notes](research/save-compatibility.md) have the per-system rules: most systems need only a rename or a resize; Genesis and the Game Boy clock games need a lossless conversion; Neo Geo Pocket is incompatible.

- A shared system's saves go in RomM's `autosave` slot as `<file stem>.srm` (plus `.rtc` for clock games) in libretro layout, which is what Rommarch expects.
- The milestone chooses between converting in the plugin and adding Pocket formats to RomM's own save conversion (argosy-sigil, in RomM since 5.5.0; [research](research/save-conversion.md)).
- Switching a system over needs no special handling: its first sync meets two never-synced saves and asks unless they're identical.

### 10.8 Memories

The Pocket's Memories are save states: `.sta` files in `Memories/Save States/`, in a folder for each core. When the **Memories** setting is on ([5.5](#55-options-and-settings)), a sync uploads the ones RomM doesn't have to their games' states, with their pictures. The format, and what was tried on a real Pocket and server, are in [research/memories.md](research/memories.md).

1. **Backup only.** The plugin never writes, renames or deletes anything in `Memories/`, and doesn't put a Memory back (a later milestone may, [section 2](#2-scope)). One deleted on the Pocket stays in RomM. One deleted in RomM comes back with the next sync, while it's still on the Pocket.
2. **Which ones:** the `.sta` files in the cores' folders. With **Back up synced games**, those of games in the manifest; with **Back up everything**, also those of other games RomM has. Those directly in `Memories/Save States/` are of cartridges and are left out: they hold no name, only the cartridge's signature, which nothing available turns into a game ([research](research/memories.md#decision-cartridge-memories-arent-supported)).
3. **Matching:** the Memory's header holds the game's full file name with its extension. The Memory's own file name isn't used, since the Pocket cuts the game's name short in it.
   - **In the manifest:** the game is the one whose card file has that name, on a platform the core lists in its `core.json` ([9.1](#91-systems)) or the header names.
   - **In RomM,** with **Back up everything**, for a Memory that fits no game in the manifest: the plugin searches RomM's systems for those platforms, and a second system whose games such a core also plays, as a Game Boy Color core plays Game Boy games ([research](research/pocket-cores.md)). It searches by the words of the name, without its extension or tags such as `(USA)`, since RomM only finds games that have every word, and leaves out words with accents when there are others. When nothing fits and the name has a `_`, which may stand for a character the card can't hold, it searches again without it. The game is the one whose file, or a file RomM lists in its zip, has the Memory's name. When none has, it's one whose zip has that name and whose contents RomM didn't list. Patches, manuals and other extras don't count, nor do games whose file RomM has lost.
   - **Core uninstalled:** the platform the header names is used. When it names none, the name alone decides, on any system in [9.1](#91-systems).
   - **Names** are compared as the card holds them, ignoring capitals.
   - **More than one game fits:** the Memory is skipped, and the log says so.
   - **Text:** the header is read as UTF-8, or as code page 437 when it isn't valid UTF-8, as the Pocket writes the "é" of "Pokémon", and accents are compared in one form (NFC).
4. **When:** after the saves in step 4 of [5.2](#52-sync-now), before any game is renamed, removed or copied. Memories made under a game's old name are then uploaded before the rename. Old names aren't tracked, so two kinds are never backed up: those made before a rename while the setting was off, and those whose upload fails in the sync that renames their game. With **Back up synced games**, Memories already on the card of a game this sync adds wait for the next sync, since the game isn't in the manifest yet.
5. **Upload:** the plugin first asks RomM for all the user's states, in one request. A Memory whose file name is among them is backed up already, and isn't opened. For one whose name isn't, the plugin compares its MD5 with the states' `content_hash`, since a state can be renamed in RomM. A state whose file RomM has lost doesn't count, so that Memory is uploaded again. RomM keeps such a state marked `missing_from_fs` even after a new upload, so the plugin asks for a marked state's contents to tell whether the file is really gone. Only a Memory that neither finds is uploaded. It keeps its own file name, with the core and its version from the header, and the Pocket's RomM device as the one it came from, when pairing granted `devices.write`. A second request gives the state the label `Analogue Pocket`, unless it has labels already, since RomM replaces them all. When that request fails, the Memory is still backed up, and the log says the label is missing. Nothing is recorded on the Pocket. When RomM's list can't be fetched, no Memory is uploaded, the log says so, and the next sync tries again.
6. **Failures:** a Memory that can't be read or uploaded is logged, and the rest go on. The next sync tries it again, since RomM still doesn't have it, unless its game was renamed meanwhile (4). One whose picture can't be read is uploaded without it. A `404` means the game was deleted from RomM: the rest of its Memories are skipped, and the log says the game wasn't found.
7. **Removed games:** the Memories RomM doesn't have are uploaded one last time in the same step. A failed upload doesn't hold the game on the Pocket, since its Memories stay on the card either way.
8. **The log** has one line for each game, not each Memory. Counts are in brackets, so a line reads the same for one Memory as for many:
   - with Memories to upload: "Backing up Final Fantasy V Advance's Memories to RomM (74)… ✅", or, when some fail, "⚠️ 72 of Final Fantasy V Advance's 74 Memories were backed up.", after a line for each that failed and why
   - not found in RomM: a line saying so, with the game's name and how many Memories it has

   Other lines say that RomM's states are being read, that RomM is being searched for the other Memories' games, and how many Memories RomM already has, so a sync with nothing new to back up still says what it checked. With **Back up synced games**, the log also lists the games whose Memories were left out because the plugin didn't copy them, with how many each has, and says how to include them.

Each upload sets the game's "last played" in RomM to the time of the upload, which the plugin can't prevent. So the first backup makes every game with Memories look just played, and later ones only those with a new Memory. [Saves](../Saves.md#memories) says so.

### 10.9 System saves

Some cores keep one save file, or two, for every game of a system, instead of one for each game: a **system save**. A save channel belongs to one game's file ([8.2](#82-save-rules-that-matter)), so it can't hold one. When the **System saves** setting is on ([5.5](#55-options-and-settings)), a sync backs them up to RomM memory cards, which belong to a user rather than a game. Which cores have one, and what RomM does with a RomM memory card, are in [research/system-saves.md](research/system-saves.md).

1. **Backup only.** The plugin only reads system saves: it never writes, renames or deletes one, and can't put one back. It never deletes a RomM memory card either. [Saves](../Saves.md#putting-a-system-save-back) says how to put one back by hand.
2. **Which ones:** those in this table, on a platform the manifest has a game on, games about to be removed included. The table is checked by hand, since a core's `data.json` doesn't reliably say which saves are shared.

   | Platform | Core | Files | RomM's system |
   |---|---|---|---|
   | `ng` | Mazamars312.NeoGeo | `backup.bak` | `neogeomvs`, `neogeoaes` |
   | `gamecom` | jakesjews.GameCom | `gamecom.sav` | `game-dot-com` |
   | `7800` | Miasmark.7800 | `hsc.sav`, `savekey.sav` | `atari7800` |
   | `2600` | Miasmark.2600 | `savekey.sav`, `fa2.sav` | `atari2600` |

   Each file is in `Saves/<platform>/common/`. One that isn't there is left out, and a core with none has nothing to back up. The `backup.bak` in `Saves/ng/Mazamars312.NeoGeo/` is the one the core's release zip ships, not a save, so it's never read ([research](research/system-saves.md#where-the-files-are)). They're backed up byte for byte, blank ones included, since a blank save is a save all the same. A platform whose first game this sync adds waits for the next sync. Jaguar CD, Neo Geo CD, CD-i, Sega CD and X68000 cores have system saves too, and get a row once their games sync.
3. **In RomM:** a private RomM memory card named after the core's folder, such as `jakesjews.GameCom`. Its `emulator` is the label of the Pocket's channels, `analogue-pocket-<first 8 hex digits of the Pocket ID>` ([10.1](#101-where-saves-live)), so each Pocket has its own. Its system is the one the platform's synced games are on in RomM; for Neo Geo, `neogeomvs` when they're on both, since the backup RAM is the arcade board's. RomM can't change it later. When none of those games is in the Pocket collection any more, it's made without a system.
4. **Contents:** each version is a zip of all the core's files, under their own names, without folders. A player who copied a `Saves` folder onto the card by hand could replace every save on it ([research](research/system-saves.md#putting-one-back-by-hand)).
5. **Finding it:** the plugin lists the Pocket's RomM memory cards by `emulator`. A core's are those with the core's name, alone or followed by a date and time as in 6. Nothing is recorded on the Pocket. So one deleted in RomM is made again, and one renamed is left alone and another made.
6. **What's uploaded:** nothing, when the newest version among the core's RomM memory cards holds the same files, which RomM's hash of it says without a download, and RomM still has its zip. The newest version is the one with the highest ID, not the first RomM lists: it lists first the RomM memory card changed last, and making one public changes it too. Otherwise, by the setting:
   - **Write to a single backup**, the usual value: a new version of the one named after the core alone, made if there's none. RomM keeps its older versions, and deletes none.
   - **Create new backup every time**: the first version of a new one, whose name has the date and time after the core's, in UTC: `jakesjews.GameCom 2026-12-30 18:04 UTC`. When the last one made this way has no version yet, as when its upload failed, that one is used instead.
7. **When:** after the saves in step 4 of [5.2](#52-sync-now), before Memories, and before any game is removed, so a system whose last game is leaving gets one last backup. The **Saves** setting doesn't affect it.
8. **Failures:** a file that can't be read, or an upload that fails, is logged with why. The core's other files aren't uploaded without it, the other cores go on, and the next sync tries again. When RomM's list can't be fetched, nothing is uploaded, and when pairing didn't grant what an upload needs, the cores left aren't tried. No game stays on the Pocket for it.
9. **The log** first says which files couldn't be read, then that it's checking RomM, and for how many cores. Each core it uploads gets "Backing up Game.com's system save to RomM… ✅", and below that where to download it, `<RomM's address>/api/memory-cards/<id>/content`, which a browser signed in to RomM opens. It ends with how many cores' saves haven't changed since their last backup, if any.

## 11. Install on device

Designed now, built in M6.

- **Prerequisites:** RomM 5.5+ (the plugin's own minimum; Install on device came in 5.4) with `DEVICE_INSTALL_ENABLED` on (the default). Pairing already grants `devices.write` and `roms.read`.
- **Offering installs:** the plugin marks the device as accepting installs (`remote_install`) once M6 ships. "Analogue Pocket" then appears in RomM's Install on device dialog.
- **Lifecycle:** `pending` → `taken` (claim) → `done`, `already_installed` or `failed` (reported by the plugin), or `cancelled` (by the user in RomM).
- **Claiming** happens at the start of Sync now and returns every request the device holds, including ones taken by a run that was cut off.
- **Each claimed request:**
  - **Can't be played on this Pocket** (no installed core for the system, or no suitable file): report `failed` with the reason (500 characters at most), and don't add the game to the collection.
  - **Playable:** add it to the Pocket collection, then plan it like any other addition. The collection stays the only list of what belongs on the Pocket, and removing a sent game means taking it out of the collection.
  - **Already on the Pocket** with matching files: report `already_installed`.
  - **On the card after the transfer:** report `done`.
  - **Temporary failure** (card full, download error): leave the request unreported. The next sync claims it again and reports `done` once the game lands. If the request expires first, nothing is lost: the game is already in the collection.
  - **Cancelled in RomM after the claim:** the report call fails; ignore it.
- **Expiry:** requests expire `DEVICE_INSTALL_REQUEST_TTL_DAYS` after they're queued or claimed (2 by default) and vanish without notice. The plugin only runs when the user starts it, so [Installation](../Installation.md) recommends `DEVICE_INSTALL_REQUEST_TTL_DAYS=0` (never). Once claimed, the game is safe in the collection.
- **Persistence:** requests live in RomM's Redis/Valkey. The built-in one snapshots to `/redis-data` hourly and on a clean stop, so requests survive restarts when that folder is a persistent volume; a crash can lose the last hour.
- **RomM forgets finished requests at once.** It never knows what's on the card; the manifest is the only record.
- **The Pocket almost always shows "Offline"** in RomM's dialog, because "Online" means holding a live connection, or having claimed in the last 90 seconds. Requests still wait for it.

## 12. Control flow

Pocket Sync calls `start()` once, then `handle_response()` with each answer, and shows whatever question the plugin returns. A question can only be asked by returning from a call. So:

- The run's state (phase, plan, pending conflict list, claimed requests) lives in the plugin's memory between calls, held by `lib`. Pocket Sync keeps one instance per run, and Extism resets an instance's memory only after a call to `_start`, which a Rust `cdylib` doesn't export (it exports `_initialize`). Each run gets a new instance, so nothing carries over from the last run. `lib` also drops the state when the plugin returns `Exit`, and an answer that arrives with no run is an error, not a new run.
- Long phases (planning, transfer) run inside one call and report progress through `print_msg`.
- A sync, Repair and Unpair each start with a blank line and a heading, "──────── Starting Sync ────────", and end with one, "──────── Sync Complete ────────", since Pocket Sync's log can't be cleared and holds every earlier run in the window. Repair's are "Starting Repair" and "Repair Complete", and Unpair's "Unpairing" and "Unpair Complete". Both are between two rules of `=`. The rules are part of each heading's text in the locale files, since Pocket Sync's log has a proportional font: each is fitted to its heading's width in Avenir, the font on macOS, so elsewhere their ends can differ. Each part of a sync that has something to do has a lighter heading below a blank line, "──── Syncing saves ────": checking games, checking BIOS files, syncing saves, backing up system saves, backing up Memories, cleaning up (Repair), removing games, renaming games, recording files already on the Pocket (Repair), copying BIOS files, copying games, and syncing the saves of the games just copied. The one at the end means the run got to its end, whatever the lines above say failed on the way. A run that's cancelled, stops early, or can't save the manifest at the end has none, and its last lines say why.
- Just above that last heading, a sync and Repair log a **Summary**: a table of the games on each platform, with how many were added, updated (copied again, renamed or moved), unchanged and removed, and a total; then the BIOS files, saves, system saves and Memories, each count on an indented line of its own. What's off in Settings is left out. Pocket Sync's log has a proportional font, so tabs line the table's columns up, and the platform comes last since its length varies.
- Log lines show how things went at a glance, with marks that are part of the locale files' text, so translations keep them:
  - These lines say something is under way, end in "…", and are left open while it happens, then end with ✅ when it worked or ❌ when it didn't: copying, updating or repairing a game, copying or repairing a BIOS file, renaming or removing a game, and backing up a system save. A removed game gets ✅ only once it's gone from the Pocket and the manifest. A game replaced by another of RomM's files says so on a line of its own, then its "Copying …" line takes the mark. A file big enough to log its download progress gets the mark at the end of its last progress line. A run cut off mid-copy leaves the line without one, so the log shows which copy it was. Other lines ending in "…" ("Connecting to …", "Syncing …'s save with …") are whole lines: the lines after them say how it went.
  - Other lines start with a mark: ✅ when something was done, such as a save synced or a file recorded; ⏭️ when a game, save, core or BIOS file is skipped, or a feature is off; ❌ when something failed; ⚠️ when the user may need to act, such as deleting a file by hand. The line saying why a copy, rename or removal ended with ❌ starts with ⚠️, except one saying a feature is off or a request to RomM failed, which keeps its own mark wherever it's logged. A removal that leaves the game, because a file is outside `Assets/`, says so, and that Repair drops the record.
  - A problem and why it happened are one line: "⚠️ Advance Wars wasn't copied: the download doesn't match RomM's MD5". The line's text holds the reason as `{reason}`, so a language can put it where it reads best.
  - Lines that only say what's happening or count things ("Connecting to …", "Reading …", "Games copied: 2 of 3") have no mark.
- A phase that needs answers (confirmation, conflicts) returns a question and continues in the next `handle_response`.
- Questions are named after their phase and subject (`confirm-sync`, `save-conflict:1234`), so a stale or unexpected answer is recognised and ignored. The run remembers the question waiting; an answer to another question, or one that matches none of its buttons, gets the same question again.

```
start ──► Check card, Pocket ID ──► [no server.json] ──Text──► Connect
                                └─► [server.json] ──Choice──► Connect / Options / Exit
Options ──► Change server address ──Text──► Connect
        └─► Unpair ──Choice──► Heartbeat ──► Delete the device in RomM ──► Remove games and BIOS files,
                               delete the manifest ──► Delete server.json ──Text──► Connect
Connect ──► Heartbeat ──► Sign-in check ──► [none, or rejected] Pair ──► [no collection] ──Choice──► Collection
                                                                     └─► [new device] ──Choice──► New device
New device ──► Pair as new device ──► Clear the manifest's records, forget the collection ──Choice──► Collection
           └─► Unpair ──Choice──► Heartbeat ──► Delete the new device in RomM ──► Remove games and BIOS files,
                                  delete the manifest ──► Delete server.json ──Text──► Connect
                      └─► Cancel ──Choice──► New device
           └─► Cancel ──Choice──► Connect / Options / Exit
Collection ──► a collection, or Use "Analogue Pocket" (made if missing) ──► save ──► Menu, or Server settings
           └─► More… / Previous ──Choice──► Collection
           └─► Back ──► where it was asked: Connect / Options / Exit, Server settings, or Menu
Menu ──Sync now──► [manifest of another device] ──Choice──► Other device's records
                └─► [no collection, or RomM no longer has it] ──Choice──► Collection
                └─► (M6 Claim) ──► Plan ──► Saves ──Choice per conflict──► [removing games] Confirm ──Choice──►
                    Transfer ──► New-game saves ──Choice per conflict──► (M6 Report) ──► Finish ──► Menu
Confirm ──► Sync ──► Transfer
        └─► Show details ──Choice──► Confirm
        └─► Cancel ──Choice──► Menu
Other device's records ──► Pair as new device ──► Clear the manifest's records ──► Sync now
                       └─► Unpair ──Choice──► as from Server settings, with Cancel back here and the menu instead of
                                              Server settings
                       └─► Cancel ──Choice──► Menu
Menu ──Settings──► Sync settings ──Choice──► Games ──Choice──► a game setting ──Choice──► [its value changed] save ──► Games
                                                           └─► Back ──► Sync settings
                                         └─► BIOS files / Saves / System saves / Memories ──Choice──► [its value changed] save ──► Sync settings
                                         └─► Back ──► Settings
                └─► Server settings ──Choice──► Change collection ──Choice──► Collection
                                             └─► Change server address ──Text──► Connect
                                                 └─► [not an address] ──Choice──► Try again ──Text──► Change server address
                                                                               └─► Cancel ──► Server settings
                                             └─► Repair ──Choice──► Repair ──► as Sync now, reading the card's files back ──► Menu
                                                                └─► Back ──► Server settings
                                             └─► Unpair ──Choice──► Heartbeat ──► Delete the device in RomM ──► Remove games
                                                        and BIOS files, delete the manifest ──► Delete server.json ──Text──► Connect
                                                        └─► [Cancel, not paired, device not deleted] ──► Server settings
                                                        └─► [server can't be used, sign-in rejected] ──Choice──► Connect / Options / Exit
                                             └─► Back ──► Settings
                └─► Back ──► Menu
Menu ──Exit──► Exit
```

`Kill` (sent while waiting for an answer) returns `Exit`. There's nothing to save: no game is being copied while a question waits, a save change is written to the manifest as it's made, and the sync's other changes are written once its transfer is done, so a sync left at a save conflict question before the transfer, or at the question before removing games, keeps the saves it synced and nothing else; one left at a question about a new game's save has recorded its games too. Stop during a long call cuts the plugin off with no warning, which [section 13](#13-safety-rules) covers.

## 13. Safety rules

1. **Never touch a file the plugin didn't write.** Only managed files are replaced, renamed or deleted, and only in `Assets/` ([7.3](#73-rules)). A Neo Geo game's folder is deleted only when removing the game's files leaves it empty ([9.6](#96-neo-geo-games)), and the core's instance JSONs are only read. A game or BIOS file is only ever written where nothing is, except an **Update**, which writes RomM's new copy over the game's own managed file at its recorded path (`.part`, then renamed), and Repair, which does the same over a damaged managed file. The one file it touches that it didn't write: a renamed game's save and clock move with it, only where nothing is ([9.3](#93-planning)). Save sync replaces or deletes a game's save at its save path, after backing it up (rule 6).
2. **No half-written files on the card.** Every card write goes to `.part` and is renamed when complete. Leftover `.part` files in the plugin's folders are deleted at the start of a run. Leftover `<name>.romm-sync.part` game and BIOS files in `Assets/`, and save copies in `Saves/`, are deleted by Unpair and by Repair. Sync now doesn't look for them, and the next copy of the same game replaces its own.
3. **The manifest is replaced safely** (`.tmp`, `.bak`, rename): when a sync's transfer is done, and after every save record change, so no save record is lost. A sync cut off or stopped before its transfer is done writes no more than those save records, so the manifest's game and BIOS file records stay as they were before the sync, and Repair records what it copied (rule 4).
4. **A cut-off run recovers,** through Repair. A card file with the right name that's missing from the manifest, and whose size and MD5 match RomM's, is adopted rather than downloaded again. Sync now skips it as in the way, and points to Repair. (M6) Claimed requests come back on the next claim.
5. **Ask before deleting games,** and say how many; **Show details** lists which. Unpair, which removes every game and BIOS file RomM Sync put on the Pocket, says how many of each and doesn't list them. BIOS files are only ever deleted by Unpair.
6. **Saves are never lost.** The copy not chosen in a conflict is kept ([10.5](#105-conflicts-and-keeping-the-other-copy)), every card save the plugin replaces or deletes is backed up in `host/backups/`, and saves of removed games stay on the card. System saves and Memories are only read.
7. **Card full:** stop the transfer, delete the current `.part`, and say how much was left. The manifest's game records aren't written (rule 3): Repair records what was copied. (M6) Waiting install requests stay unreported.
8. **New device:** a RomM device ID from pairing that differs from the one in `server.json` means the Pocket's device was deleted in RomM, or the address points at a different RomM server; the plugin can't tell which. It saves nothing until the user chooses:
   - **Pair as new device** saves the new sign-in and starts fresh with it. The manifest's game and BIOS file records are cleared first, and the manifest takes the new device's ID; the files become unmanaged and are never replaced or deleted. Sync now skips each as a file in the way, and Repair adopts those matching RomM's again. The backup, which holds the cleared records, is deleted once the cleared manifest is saved, so it can't bring them back. A `manifest.json` that can't be read is replaced by an empty one, once the log says why. One that's missing, with a backup that can't be read, gets an empty one too, and the backup is left as it is: the log says the user may recover it by fixing it, or delete it by hand, until the next save of the manifest replaces it. Then `collection` is cleared, so the collection is asked for again. A run cut off before the sign-in is saved never syncs the old server's records or collection ID with the new sign-in.
   - **Unpair** asks first, then unpairs as Options does ([5.5](#55-options-and-settings)) with the new sign-in, so it deletes the new device in RomM. Cancel on that question comes back to this one.
   - **Cancel** saves nothing and offers Connect again. The new device stays in RomM, and the next Connect asks again.
   - A manifest whose `romm_device_id` differs from `server.json`'s (a manifest Unpair couldn't delete, `server.json` deleted by hand, or a hand edit) gets the same question from Sync now, with the sign-in in `server.json`, before RomM is asked anything. Nothing syncs until the user chooses. **Pair as new device** clears the records as above, and the sync goes on. **Unpair** asks first, with Cancel coming back to this question, then unpairs with that sign-in; when it doesn't unpair, it goes back to the menu, or to the first question when the server can't be used or RomM rejects the sign-in, as Server settings' Unpair does. **Cancel** changes nothing and goes back to the menu. A manifest with no games and no BIOS files has nothing to mix up, so it takes `server.json`'s device ID instead.
9. **Tokens never appear in logs.** An error about one of the plugin's files says where the problem is (line, column and field) and never quotes the file.

## 14. Performance

- Card writes happen once per game, as large sequential writes. No downloading or unpacking on the card, and no reading back except by Repair.
- Downloads are pieces of 32 MiB (under Extism's 50 MB limit), appended to one file in `host/tmp/` and hashed as they come, so a file of any size is copied with at most one piece in memory.
- The manifest's game records are written once per sync, when its transfer is done, not per file; save records are written as each changes.
- Later syncs fetch only a changed collection and changed games.
- Saves are hashed on the card, since they're small. Games and BIOS files are hashed on the card only by Repair.

## 15. Security and privacy

- `allowed_hosts: ["*"]` lets the plugin reach any web address. Pocket Sync doesn't show this to users, so [Installation](../Installation.md#what-the-plugin-can-access) says so plainly, and the plugin only ever contacts the RomM address the user entered.
- **The sign-in is on the card,** as `api_key` in `server.json`. Anyone holding the card can use it, with the permissions granted at pairing (games, collections, saves and the device), until it's revoked in RomM. That's the price of a card that syncs from any computer with no setup. [Installation](../Installation.md#what-the-plugin-can-access) tells users to revoke a lost card's token.
- The token is bound to the Pocket's RomM device. Revoking that device's token in RomM's settings cuts the Pocket off on every computer.
- Changing the address keeps the sign-in, so the next Connect sends it to the new address. A mistyped address that reaches someone else's server would receive it.
- Each pairing adds a token, and earlier ones stay valid until revoked in RomM (a RomM limitation).
- Nothing personal goes into the repo: no addresses, user names or real tokens in code, tests or fixtures.

## 16. Testing

| Level | What | How |
|---|---|---|
| Unit | Mapping, choosing files, planning (including adopt, rename and hold), manifest load/save/recovery, save decisions, parsing RomM replies | `cargo test` on the normal host target; the logic modules don't depend on Extism |
| Plugin | The whole flow against a fake card and a fake RomM | pocket-plugin's `demo_host` runs `plugin.wasm` from the terminal, or Pocket Sync runs it, with `test-pocket/` as the card ([running-locally.md](running-locally.md)) |
| Fake RomM | Pairing (pending, slow down, denied, expired, approved), heartbeat, collections, the game list with `collection_id` and `with_files`, file downloads with `Range`, save channels and snapshots (`200` for a push RomM already has, `409` with a branch), (M6) install requests | A small fake server in `tools/`, started from the one used for Rommarch, which already does pairing, collections, games and saves |
| Fake card | Several `Cores/*/core.json` and `data.json` samples, `Assets/`, `Saves/` | Fixtures in `plugin/tests/fixtures/card/` |
| Real | A real Pocket and a real RomM 5.5 server | By hand before each release, in Pocket Sync on macOS, Windows and Linux |

Cases worth a test each:
- a run cut off mid-download, mid-copy, and mid-manifest write;
- the card filling up;
- `409` on upload, answered with **Use RomM's**: the branch is pinned;
- a push RomM already has, answered `200`;
- a game replaced in RomM, and a game renamed in RomM;
- a game whose RomM file changed: its save goes to a new Pocket channel, and the old one stays;
- an identical file already on the card (adopt) and a different one (skip);
- a file deleted on the card;
- a removed game whose save conflict is skipped, or whose save's last sync fails, and a new game planned at its path;
- a save deleted on the Pocket: stays deleted over several syncs, is asked about when RomM's copy changes, follows a rename, is uploaded when the Pocket saves again, and comes back when the game is removed and added back;
- a save deleted in RomM, with and without changes on the Pocket: the Pocket channel deleted, and a snapshot without a save;
- an older snapshot restored in RomM;
- a run cut off right after a save upload;
- a removed game whose file RomM no longer has;
- the server address changed in Options and by hand, keeping the rest of `server.json`;
- a `server.json` written by hand with only `host`, and one that can't be read;
- an address that refuses the connection: the run ends, and Options is still reachable on the next run;
- two Pockets on one computer;
- the same card paired with a different RomM server;
- Neo Geo games: a Darksoft set with an instance JSON, one without, one missing a file, a MAME zip, a zipped set, a copy that fails partway, a sync stopped mid-game, then Repair, Repair on a folder filled by hand with one file that differs, and a game on the Pocket whose instance JSON or core is gone;
- Neo Geo BIOS files from `neogeo.zip` on the Darksoft system, and from a system without one;
- Memories: one RomM doesn't have, one it already has, one of a cartridge, one renamed in RomM, one whose file RomM lost, one whose label can't be set, one whose state already has labels, one of a game the plugin didn't copy with each setting, one of a game RomM doesn't have, one that fits two games in RomM, a game deleted from RomM, a game name too long for the file name, two systems with the same file name with and without the core, one from another system's core with a copied game's file name, a game name with an accent, an upload that fails, a list of states that can't be fetched, and a game renamed or removed in the same sync;
- system saves: one RomM doesn't have, one that hasn't changed, one that has with each setting, a switch from one setting to the other, a core with one of its two files, a blank one, one that can't be read, a RomM memory card deleted or renamed in RomM, one with no version, another Pocket's, a platform with no synced game, one whose last game this sync removes, Neo Geo games on both of RomM's systems, an upload that fails, and a list that can't be fetched.

## 17. Build and release

- **Toolchain:** stable Rust, `rustup target add wasm32-wasip1`, `extism-pdk`. Release builds use `cargo build --locked -p plugin --release --target wasm32-wasip1`.
- **Pure Rust only:** every dependency has to build for `wasm32-wasip1`, e.g. a zip reader with a pure-Rust deflate, and an MD5 crate.
- **`plugin.json`:**

  ```json
  {
    "name": "RomM Sync",
    "description": "Sync games and saves between your RomM library and this Pocket",
    "allowed_hosts": ["*"],
    "logo_url": "https://raw.githubusercontent.com/<owner>/pocket-sync-romm-plugin/main/docs/logo.png"
  }
  ```

  The `logo_url` comes with a logo; until then it's left out.

- **Release:**
  - A GitHub release tagged `v` and `plugin/Cargo.toml`'s version, with `plugin.wasm`, `plugin.json`, `SHA256SUMS` and a build provenance attestation.
  - Pocket Sync installs and updates from the latest release, and records its tag as the version. GitHub's latest release is never a draft or a pre-release, so Pocket Sync doesn't see those.
  - The plugin's ID in Pocket Sync is `<owner>-pocket-sync-romm-plugin`, which also names its `host/` folder. Renaming the repo makes it a different plugin and strands every user's save backups in `host/`, so the name is fixed.
- **CI:**
  - `.github/workflows/ci.yml` runs format, Clippy for both targets, the unit tests and the `wasm32-wasip1` build on every pull request, every push to `main`, and before a release is built;
  - `.github/workflows/add_to_release.yml`, when a release is published, checks that the tag matches the version, runs `ci.yml`'s checks, then builds and attaches the release files;
  - later: the `demo_host` flow tests.

## 18. Milestones

Each milestone is small, tested commits, with its tests passing before the next starts.

| # | Milestone | Done when |
|---|---|---|
| M0 | Skeleton | The plugin builds for `wasm32-wasip1`, runs in `demo_host`, shows a menu, logs, and keeps state between calls. Its text comes from bundled locale files with English as the fallback (the language is fixed at `en-US` for now), and answers are matched to the choice they stand for, not to English text |
| M1 | Server and pairing | Pocket ID, server address in `server.json` with Connect and Options, heartbeat check, pairing with polling, token in `server.json`, permission check, Unpair, new-device check |
| M2 | Games: add | Choose or create the Pocket collection; plan and copy the games of every mapped system ([9.1](#91-systems)); copy the BIOS files they need from RomM's firmware ([9.5](#95-bios-files)); manifest; checking each game in memory (staging in `host/tmp/` comes with pieces, M3); `.part` then rename |
| M3 | Games: update, rename, remove, repair | Updates and renames from what RomM says about each file against the manifest, without reading the card; confirmed removals; **Repair** in Settings, which checks the card's files, adopts existing ones and recovers after a cut-off sync, BIOS files included; `Range` downloads |
| M4 | Saves | RomM 5.5 required, Pocket channels, decisions, conflicts, backups, final sync for removed games |
| NG | Neo Geo | Neo Geo games in Darksoft format, as folders and as zips, through Mazamars312.NeoGeo's instance JSONs ([9.6](#96-neo-geo-games)); their BIOS files from `neogeo.zip` ([9.5](#95-bios-files)); their memory card saves ([10.1](#101-where-saves-live)) |
| MEM | Memories | The Memories cores made backed up to their games' states in RomM, with their pictures, when the **Memories** setting is on ([10.8](#108-memories)); [Saves](../Saves.md#memories) explains the setting and its effect on RomM's "last played"; the v0.4.0 release |
| SYS | System saves | The saves every game of a system shares, on the Neo Geo, Game.com, Atari 7800 and Atari 2600 cores that have them, backed up to RomM memory cards as the **System saves** setting says ([10.9](#109-system-saves)); [Saves](../Saves.md#system-saves) explains the setting and how to put one back by hand, tried once on a real Pocket; the v0.5.0 release |
| M5 | First stable release (v1) | Each mapped system checked on a real Pocket, its cores' BIOS files in the table of known ones ([9.5](#95-bios-files)), README, `plugin.json`, the v1.0.0 release, a real-Pocket test on all three operating systems |
| M6 | Install on device | Accept installs, claim, add to the collection, report outcomes |
| Later | Shared saves (per system), Restore deleted saves (Settings), translations into other languages, Restore Memories, pupdate, fetching only changed games ([9.3](#93-planning), end), Neo Geo BIOS files from other systems and the other Neo Geo cores ([section 2](#2-scope)) | |

M0 to M4, NG and MEM are built, with v0.4.0 still to be released. SYS is built but not yet tried on a real Pocket. M5 is next. Test releases, numbered v0.x, can come out between milestones so the plugin can be tried on a real Pocket before v1. The first, v0.1.0, came out at M2. Each one's notes say what doesn't work yet.

## 19. Open questions

1. **GBA clock files:** v1 never syncs `.rtc` files; it only moves one with its game when the game gets a new name. Revisit with shared saves.
2. **Free space:** ask Pocket Sync's author for a host function that reports the card's free space?
3. **Install request expiry:** a note in [Installation](../Installation.md) for now; revisit if users lose requests.
4. **Shared saves:** convert in the plugin or through RomM's sigil; which Game Boy layout to write (gambatte, used by Rommarch and the web player, or mGBA, used by RomP); whether sharing is a per-Pocket setting; how conflicts with libretro clients work in `autosave`. Also confirm whether the Pocket's timestamp is UTC or local time.
5. **Cores:** core quirks such as PC Engine's MB128 save size. (RomM's system names are settled: PC Engine is `tg16`; see [research/pocket-cores.md](research/pocket-cores.md).)
6. **A game updated under a new file name:** its save is named after the old file. Should the save follow the game, which suits a new revision though saves aren't always compatible between versions, or start empty? **Decided (M3)** within one RomM game: when RomM renames its file, or gives it another file under a new name, the save and clock move with it. A new version RomM makes a new game is a removal and an addition, and its save is left behind; carrying it across is for save sync (M4). **Decided (M4):** the save stays with the old game: it's synced one last time as that game leaves, and stays on the card under its name ([10.6](#106-removed-games)). The new game starts with the save in its own file's Pocket channel, if any, which for a new game is usually none: saves from other clients don't count ([10.3](#103-decisions)). When its file has the old one's name, so its save path is the old game's, the leftover save counts as never synced and goes to the new game's Pocket channel, or is asked about ([10.6](#106-removed-games)); otherwise carrying the old save across is left to the user.
7. **Files RomM didn't hash:** Adopt ([9.3](#93-planning)) and recovery after a cut-off run ([13](#13-safety-rules), rule 4) need RomM's MD5 to match the card file's. **Decided (M3):** a file RomM has no MD5 for is never adopted; it stays in the way, and the log says RomM gives no hash that shows it's the same file. Without archives, this only comes up with hashing turned off in RomM, since no cartridge system is one RomM doesn't hash. A zip copied as it is, for a core that takes zips, never has one: RomM's hash for a zip is over the files inside, or only the biggest, so such a game is never adopted. RomM also lists no `archive_members` then. Even when it hashes, it lists none for a zip in the game's own folder, nor for one it last hashed before 4.9.0, until a **Recalculate hashes** scan. Such a zip can't be looked into before downloading ([9.2](#92-choosing-what-to-copy), step 4); for now it's skipped, unless `unzip_unlisted_zips` is `true`. For zips, `unzip_unlisted_zips` lets the plugin look inside after downloading, checking by the zip's CRC ([9.2](#92-choosing-what-to-copy)).
8. **Rewriting `device.json`:** `last_synced_at` would rewrite `device.json` at the end of every sync. On FAT32 and exFAT, replacing a file by rename isn't atomic, so a card pulled mid-rename could leave only `device.json.part`, which the next run deletes as a leftover before reading the Pocket's ID, giving the Pocket a new one. Write it with a backup, as the manifest is, or recover from the `.part`, before writing `last_synced_at`. The fast path, which reads it, should also use RomM's clock ([research](research/romm-api.md), gotcha 2). **Deferred** with the fast path (Later, [18](#18-milestones)).
9. **Neo Geo saves:** a channel belongs to one RomM file ([8.2](#82-save-rules-that-matter)), and a Neo Geo game has several. Which one holds the game's Pocket channel? And should a push say which core wrote the save (RomM takes `core` and `core_version`)? **Decided (NG):** its program, `prom`, or the zip of a zipped game; and yes, `core` only, for Neo Geo games ([10.1](#101-where-saves-live)).
10. **Games whose core is uninstalled:** they stay on the Pocket today, on every platform, whatever `copy_games_without_core` says. Should Sync now remove them when it's `false`? And the setting's name, **Games without a core**, needs a clearer one. **Deferred.**
11. **Neo Geo's `backup.bak`:** does Mazamars312.NeoGeo write it in `Saves/ng/common/`, or in its own folder, where its release zip puts one? **Decided (SYS):** in `common`, as a Pocket's card showed ([research](research/system-saves.md#where-the-files-are)), so the plugin reads only that one.

## 20. References

- [GLOSSARY.md](../../GLOSSARY.md), [ADR 0001](adr/0001-pocket-saves-stay-separate.md), [save compatibility research](research/save-compatibility.md), [RomM API research](research/romm-api.md)
- Pocket Sync: <https://github.com/neil-morrison44/pocket-sync> (plugin host in `src-tauri/src/commands/plugins.rs`; plugins since v6.0.0)
- Plugin interface and `demo_host`: <https://github.com/openfpga-library/pocket-plugin>
- Extism: <https://extism.org>
- openFPGA `data.json` (save slots): <https://www.analogue.co/developer/docs/core-definition-files/data-json>
- RomM: <https://github.com/rommapp/romm>, version 5.5.0 or newer. Source read for this design:
  - `backend/endpoints/device/auth.py` and `backend/utils/device_auth.py` (pairing)
  - `backend/endpoints/channels.py`, `backend/endpoints/snapshots.py` and `backend/handler/snapshots/` (save channels and snapshots, at 5.5.2), and `backend/endpoints/saves.py` (downloading a snapshot's save)
  - `backend/endpoints/collections.py` and `backend/handler/database/rom_filters.py` (collections and the game list)
  - `backend/endpoints/device/install.py` and `backend/handler/device_install/` (Install on device)
  - `docker/init_scripts/init` (Valkey persistence)
- RomP (for comparison: pairing, installs, save sync): <https://github.com/RompEmu/RomP>
