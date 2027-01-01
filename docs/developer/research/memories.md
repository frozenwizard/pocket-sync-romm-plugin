# Memories (save states)

**Status:** research notes, 2026-12-25. From Analogue's docs, the source of other tools, the openFPGA core inventory, RomM 5.5.2's source, and the Memories on one real card (firmware 2.7), read only. Only test uploads to RomM have been tried; nothing is built in the plugin.

**Outcome:** cartridge Memories [won't be supported](#decision-cartridge-memories-arent-supported) for now. Cores' Memories will be [backed up to RomM](#decision-back-up-cores-memories), before v1.0.0.

The question: can the plugin copy the Pocket's Memories to RomM, and back? When this was written, the [spec](../Architecture.md#2-scope) had save states on its Later list, and the plugin didn't touch `Memories/`.

## On the card

- **Folder:** `Memories/Save States/<author>.<core>/`, one folder per core. Memories of cartridges sit directly in `Memories/Save States/`. Pocket Sync, PocketLink and the `janisc.NGPC` core's docs all use this path. Analogue's [folder docs](https://www.analogue.co/developer/docs/openfpga/directories-and-sd-folder-structure) still give `/Memories/Beta/<author>.<core>` (2022).
- **File names,** from the real card:
  - A core's: `20230818_235949_USR_00000000_Final Fantasy V Advance (USA).sta`. That's the date, the time, `USR_00000000`, then the game's file name without its extension.
  - A cartridge's: `20200112_151814_GBA_20FC2FDF_.sta`. It has the system and an 8-digit hex ID, and no name.
- **Sizes:** 0.5 to 0.6 MB for `Spiritualized.GBA`, 0.1 MB for `Spiritualized.GBC`.
- **A `.sav` with the same name** sits beside each cartridge Memory. The Memories listed from cores had none.
- **Limit:** 128 Memories per core, by Analogue's folder docs.
- **Format:** Analogue doesn't document it. These parts come from other tools' source:

| Offset | What | Source |
|---|---|---|
| 20, 4 bytes | ID, little-endian. For a core, the CRC32 of `<author>.<core>`. For a cartridge, the [signature](#cartridge-memories) in the file name. | The real card |
| 68, 32 bytes | Core author | Pocket Sync, `getBinaryMetadata.ts` |
| 100, 32 bytes | Core name | same |
| 132, 32 bytes | Core version | `janisc/openfpga-NGPC`, `tools/savinfo.py` |
| 164, 256 bytes | Game, with its extension: `Final Fantasy V Advance (USA).gba` | Pocket Sync, the real card |
| 420 | Platform: `gba` | Pocket Sync, the real card |
| 592 | The core's own data | `savinfo.py` |
| Last 52,756 bytes | Picture, [below](#the-picture) | Pocket Sync, `decodeSaveStateThumbnail.ts` |

  Text is UTF-8 or code page 437. The author, core, version, game and thumbnail were all read correctly from the real card. In a cartridge's Memory the text fields are empty.

### The picture

It's stored as 121 columns of 109 pixels, from the right edge of the picture to the left, each column from top to bottom. The first column isn't shown, so the picture is 120 wide and 109 high, the shape of the Pocket's screen.

- A pixel is 4 bytes: blue, green, red, and one more.
- A column takes 436 bytes. All 121 take 52,756.
- Pixel `y` of column `c` starts at `436 × c + 4 × y`, counted from the start of the 52,756 bytes.

Pocket Sync's decoder draws it 145 high instead, from `436 × c + 3 × y + (y mod 4)`, which reads every third pixel twice and so stretches the picture. On two pictures from the real card, each of those pairs of rows was identical, and colours ran smoothly from pixel to pixel only when read 4 bytes apart (a mean step of 8 against 33, and 24 against 61). Drawn 109 high, their proportions are right.

## Which cores make them

A core opts in with `sleep_supported` in `core.json` ([docs](https://www.analogue.co/developer/docs/core-definition-files/core-json)). In the inventory's newest releases, 71 of 571 cores do. They include cores for Game Boy, Game Boy Color, Game Boy Advance, NES, Master System, Game Gear, SG-1000, Genesis, WonderSwan, Neo Geo Pocket Color, Lynx, Virtual Boy, Atari 2600 and Intellivision. `Mazamars312.NeoGeo` doesn't.

**A Memory belongs to the core that made it.** The data is whatever that core wrote. Analogue's docs don't say whether a newer version of the core can load an older Memory.

## Where RomM could keep them

| | How | For | Against |
|---|---|---|---|
| **States** | `POST /api/states` with `emulator`, `core`, `core_version` and an optional screenshot | Made for this. Many per game, each with a picture. | Tied to the game, not to one of its files. No channels, so no conflict handling. Each upload sets the game's "last played" to now (`endpoints/states.py`). |
| **States in a snapshot** | A `state:<core>:<slot>` part of `POST /api/snapshots` | Kept with the save it goes with. | Uses slots, which Memories don't have. Old snapshots are pruned (10 by default), and their states may go too. |
| **Saves** | `POST /api/saves` or a channel | Reuses the plugin's save sync. | A `.sta` isn't a save. In the game's channel it would become the current save, and other devices would load it. |

RomM's upload size limit applies to all three (`MAX_ASSET_UPLOAD_SIZE_BYTES`).

**Tried on the maintainer's RomM server, 2026-12-25:** uploading a Metal Gear Solid Memory from `Spiritualized.GBC` to its game as a state, with its picture as the screenshot, worked.

### Without matching games: a memory card

RomM 5.5.2 has no general file store, but its **memory cards** (`endpoints/memory_cards.py`) come close. They're made for emulators RomM streams.

- **Not tied to a game.** `POST /api/memory-cards` takes a `name`, an `emulator` (any folder-safe name) and an optional `platform_id`. It needs `assets.write`, which the plugin's token has.
- **Takes any zip.** `POST /api/memory-cards/{id}/versions` stores `cardFile` as the newest version. The check (`utils/memory_cards.py`) only refuses unreadable zips, unsafe paths, symlinks and too much data. It doesn't look at what the files are.
- **256 MiB limit,** for the zip and for what it unpacks to.
- **Every version is a whole copy.** An upload isn't compared with the last one, and no clean-up of old versions was seen in the code read. One zip of everything would be stored again each time a Memory is made.
- **RomM's web pages don't show it.** The **Memory cards** tab is on a system's page only when that system has a streaming emulator that uses memory cards, and it lists only that emulator's (`views/Gallery/Platform.vue`). Ours has the emulator `analogue-pocket`, so it can't be seen, renamed or deleted there. `GET /api/memory-cards` lists it and `GET /api/memory-cards/{id}/content` downloads it.
- **Not its intended use.** A later RomM could check the contents.

**Tried on the maintainer's RomM server, 2026-12-25:** the 58 files of one cartridge (14.9 MB, 2.2 MB zipped) were uploaded as a memory card with the emulator `analogue-pocket`, and came back identical.

The plugin keeps system saves in RomM memory cards ([system-saves.md](system-saves.md)). For Memories, one would hold every Memory, cartridges included, with no matching. The cost is that RomM shows a zip, not each game's Memories with their pictures.

## Matching a Memory to its game

- **Cores:** the folder gives the core, and the header gives the game's full file name. The Memory's own file name can't be relied on: it cuts the game's name to 39 characters (`Tactics Ogre - The Knight of Lodis (U) [!]` lost its `[!]`). The manifest records where each game was copied, so a Memory belongs to the game on that core's platform whose file has that name.
- **Two games with one file name** on a platform, in different folders, can't be told apart by the name.
- **A renamed game** leaves its older Memories under the old name, so they're uploaded before the rename, and old names aren't tracked ([decision](#decision-back-up-cores-memories)).
- **Games the plugin didn't copy** have no match and are left alone.
- **Cartridges:** see below.

## Cartridge Memories

The card has 29, all with the ID `20FC2FDF`. Their thumbnails show *Shantae Advance: Risky Revolution*, which the maintainer confirmed.

- **Nothing in the file names the game,** only the ID and the thumbnail. The Pocket's own files in `System/` don't hold the ID either.
- **The ID is the Pocket's cartridge signature: the CRC32 of the ROM's first 512 bytes.** [pocket-library-toolkit](https://github.com/g026r/pocket-library-toolkit/blob/HEAD/docs/list.md) worked this out for the Pocket's `list.bin`. Three GBA ROMs on the card (Metroid Fusion, Castlevania: Aria of Sorrow, Kirby & the Amazing Mirror) give the signatures it lists. The Shantae ID itself wasn't checked, for want of a dump.
- **It isn't the ROM's CRC32,** so RomM's `crc_hash` can't match it, and nor can a hash database. Hasheous has no `20FC2FDF`. No-Intro gives the released Shantae cartridge the CRC32 `31265C5D`.
- **Matching it to RomM:** the plugin works out the signature of each game on that system, once, and remembers it. RomM's file download takes `Range` ([romm-api.md](romm-api.md)), so an unzipped ROM costs a 512-byte request, and a game already on the card costs none. A zipped ROM needs enough of the zip to unpack its first 512 bytes.
- **Limits,** by the same project: some Game Gear and Master System games share a signature, so a match with two games has to be left alone. TurboGrafx-16 and Lynx signatures don't follow the rule. Different versions of a game may share one too.
- **The `.sav` is the cartridge's save at that moment.** The oldest and newest `.sta` were checked, and each holds the same 32 KB as its `.sav`. The 29 have 20 different saves. A `.sav` is a plain save, so unlike a `.sta` it could be of use elsewhere.
- **Dates can be wrong.** 19 of the 29 are dated early 2020, before the Pocket was sold, so its clock wasn't set. The date in a name can't be used to order Memories.
- **If no game in RomM matches,** the Memory is left alone.

## Decision: cartridge Memories aren't supported

Decided by the maintainer on 2026-12-25. Backing them up is technically possible, but making it usable asks too much of the player.

**Why**

- **Nothing says which game a Memory is from.** It has only the cartridge's signature, the CRC32 of the ROM's first 512 bytes. RomM, Hasheous and No-Intro list checksums of whole ROMs, so none of them can turn a signature into a game.
- **Each way around that has a cost:**

| Way | Why not |
|---|---|
| Work out the signature of every ROM in RomM | A lot of work for the plugin, and it only helps when the cartridge's game is in RomM too. |
| Upload a zip as a RomM memory card, with no matching | It works, but RomM's web pages don't show it. The player couldn't see, rename or delete their backup. |
| Have the player link each cartridge to a game | A manual step for each cartridge, by an ID that means nothing to them, and the game has to be in RomM. |

**What would change this**

- RomM, Analogue or a third party offers a list that maps cartridge signatures to games. [pocket-library-toolkit](https://github.com/g026r/pocket-library-toolkit/tree/HEAD/docs/signatures) has a start, with 115 Game Boy Advance games, but not Shantae.
- Or this project makes that list itself, from the first 512 bytes of every ROM. That's possible, but the project needs more users and support before it's worth taking on.

**Until then,** players can copy `Memories/Save States/` off the card themselves.

## Decision: back up cores' Memories

Decided by the maintainer on 2026-12-25. The design is in the spec, [10.8](../Architecture.md#108-memories).

- **What:** Memories made by cores, for the games the plugin copied or for every game RomM has, as the setting says. Each is uploaded to its game's states in RomM, with its picture.
- **One way:** the plugin doesn't put a Memory back on the card, and never changes or deletes one. Restoring is on the spec's Later list. One deleted on the Pocket stays in RomM. One deleted in RomM comes back with the next sync, while it's still on the Pocket.
- **Matching:** by the game's full file name in the Memory's header, first among the games the plugin copied, then, when everything is backed up, by searching RomM. The game must also be on the core's system. If the core is uninstalled, the name alone decides. A Memory that fits more than one game is skipped and the log says so.
- **Setting:** in **Sync settings**, off by default. "**Memories:** Don't back up / Back up synced games / Back up everything", with the description "Copies the save states you make on the Pocket to their games in RomM. (Memories of cartridges aren't included)."
- **When:** on Sync now, right after saves, before any game is renamed, removed or copied. Memories made under a game's old name are then uploaded before the rename. Old names aren't tracked, so a Memory whose upload fails in the sync that renames its game is never backed up. That's accepted.
- **Only what's missing:** a sync asks RomM for all the user's states in one request, and uploads only the Memories that aren't among them, by file name and then by hash (`content_hash`, the file's MD5), since RomM's States tab can rename a state. A state whose file RomM has lost doesn't count. Nothing is recorded on the Pocket. One that fails is logged, and the rest go on. If a game was deleted from RomM, the rest of its Memories are skipped and the log says the game wasn't found.
- **Which Pocket:** each upload names the Pocket's RomM device (`device_id`, which needs `devices.write`), so RomM records where it came from.
- **Label:** each uploaded state gets the label `Analogue Pocket`. RomM's labels are plain text with no value (at most 20 of 255 characters each), and setting them replaces the ones already there. The date a Memory was made isn't added: its file name starts with it.
- **Log:** one line for each game, not each Memory.
- **"Last played"** changes in RomM with each upload, so the first backup makes every game with Memories look just played. That's accepted, and [Saves](../../Saves.md#memories) says so.
- **Release:** a small milestone of its own between Neo Geo and M5, released as v0.4.0.

## Still to find out, for cores' Memories

- How games made of several files, or loaded by an instance JSON, are named.
- Whether the Pocket lists a `.sta` that was copied back, or keeps an index elsewhere.
- Whether a Memory still loads after the core is updated.
