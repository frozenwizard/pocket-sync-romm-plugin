# System saves

**Status:** research notes, 2026-12-30. Which Pocket cores keep one save file for every game of a system, and how RomM memory cards can hold it. [Architecture §10.9](../Architecture.md#109-system-saves) is the design. Read from source and docs, except where Neo Geo's file is, which was read off a Pocket's card. Only the upload was tried on a RomM server.

## Summary

- Most cores keep one save for each game, which save sync covers. A few keep one file, or two, that every game of the system shares: a **system save**.
- Four systems the plugin syncs have one: Neo Geo, Game.com, Atari 7800 and Atari 2600.
- RomM's save channels can't hold one, since a channel belongs to one game's file. **RomM memory cards** can: they belong to a user, not a game, and take any zip.
- A core's `data.json` doesn't reliably say which saves are shared, so the plugin needs a table checked by hand.

## Which cores share a save

Found by reading the save slots in `data.json` of the newest release of all 613 cores in the openFPGA library, then the docs of the unclear ones.

**On systems the plugin syncs**

| Core | File | Size | What it holds |
|---|---|---|---|
| Mazamars312.NeoGeo 0.8.1 | `backup.bak` | 64 KB | The MVS board's backup RAM: settings, high scores and bookkeeping |
| jakesjews.GameCom 0.3.4 | `gamecom.sav` | 8 KB | Every game's saves, as on the real console |
| Miasmark.7800 3.0.0 | `hsc.sav` | 2 KB | The high score cartridge's memory |
| Miasmark.7800 3.0.0 | `savekey.sav` | 32 KB | The SaveKey's memory |
| Miasmark.2600 1.1.0 | `savekey.sav` | 32 KB | The SaveKey's memory |
| Miasmark.2600 1.1.0 | `fa2.sav` | 256 bytes | Star Castle Arcade's high scores |

**On systems, or kinds of game, it doesn't sync yet**

| Core | File | Notes |
|---|---|---|
| mmnbass.Jaguar 0.3.0 | `MemoryTrack.flash`, `JaguarCD.eeprom` | Jaguar CD games only; a cartridge's save is its own. In the core's folder |
| uniplexed.NeoMillieCD 0.6.3 | `uni-bioscd.sav` | One for all Neo Geo CD discs |
| maxhoov.CDi 0.1.0 | `nvram.sav` | One for all discs, though its slot is marked as one for each game |
| Sega CD cores | One for each BIOS file's name | |
| uniplexed.MillieX68000 0.5.1 | `sram.sav` | The computer's settings. frazilpop.X68000 keeps one for each game |

**Don't have one:** every other system the plugin syncs, and PlayStation, Saturn, Dreamcast, 3DO and PC Engine CD. The PlayStation core makes a memory card for each game, which its discs share. The Saturn core makes a file for each disc; its versions up to 0.1.7 shared one between all games. The N64 core's Controller Pak (`.mpk`) is one for each game too, and isn't synced today.

### Why a table

- A save slot with a fixed `filename`, and without bit 2 of `parameters` (named after the game), usually means one shared file.
- It isn't proof. N-Gage's instance JSONs give each game another name, CD-i sets bit 2 and shares its file all the same, and slots holding settings look alike (`touch-points.bin`, `palram.bin`).

### Where the files are

- Bit 1 of `parameters` puts a slot's file in the core's own folder. It's clear for all six files of the synced systems, so by Analogue's docs they're in `Saves/<platform>/common/`. Game.com's README says so too.
- **Neo Geo's is in `common` too.** On a Pocket's card with Mazamars312.NeoGeo 0.8.1, read 2026-12-30, `Saves/ng/common/backup.bak` was written in the same second as the save of the last game played. NeoMillie, whose slot has the same settings, documents that path too, so the two cores would share the file.
  - The `backup.bak` in `Saves/ng/Mazamars312.NeoGeo/` isn't a save. It was still identical to the one in the core's release zip, though a game had been played since it was put there.
  - A game's own save is in `Saves/ng/Mazamars312.NeoGeo/` because it's named after the game's instance JSON, and goes where the JSON is.

### Blank files

A core can have the Pocket save a file no game has used, filled with one repeated byte (`FF`, or `00` from 7800 versions before 2.0.8).

| Core | Blank? | From |
|---|---|---|
| Miasmark.2600 | Often: both files are always written, and the SaveKey is off by default | `core_top.v` gives both sizes as constants |
| Miasmark.7800 | `savekey.sav` often. `hsc.sav` is only written with the high score cartridge's firmware | `core_top.v` |
| jakesjews.GameCom | Not known. The file is always written, but the console's BIOS may set it up at the first start | `core_top.v` |
| Mazamars312.NeoGeo | No: the shipped file starts with the BIOS's `BACKUP RAM OK !` mark | The release zip |

The maintainer decided to back blank ones up like any other: a blank save is valid.

## RomM memory cards

There since RomM 5.3.0, so every server the plugin accepts has them. The calls are in [romm-api.md](romm-api.md#memory-cards).

- **Made for streaming.** RomM uses them for the emulators it streams (PCSX2, Dolphin). Its docs don't mention other uses. The code takes any emulator name and doesn't look at what a zip's files are. A later RomM could.
- **What one holds:** a name (up to 255 characters, not unique), an emulator (up to 50), a system, whether it's public, and its versions. The emulator and system are fixed once it's made. There are no notes, tags or device.
- **Every upload is a new version,** even one identical to the last. RomM never deletes old ones, and only the whole RomM memory card can be deleted. So the plugin compares before it uploads.
- **Comparing needs no download:** RomM gives each version's hash, which can be worked out from the files ([romm-api.md](romm-api.md#memory-cards)).
- **RomM's web pages don't show ours.** The **Memory cards** tab is only on systems streamed with memory card sync, and lists only that emulator's. `GET /api/memory-cards` lists them, and works in a browser signed in to RomM.
- **RomM's page can't put an old version back,** and a RomM memory card holds no conflict check: the last upload wins.

**Tried on the maintainer's RomM server, 2026-12-25:** a zip of 58 files, uploaded as a RomM memory card with the emulator `analogue-pocket`, came back identical ([memories.md](memories.md#without-matching-games-a-memory-card)).

## Putting one back by hand

1. In a browser signed in to RomM, open `<RomM's address>/api/memory-cards/<id>/content`. RomM accepts the browser's session there (`HybridAuthBackend`, `backend/handler/auth/hybrid_auth.py`), and sends the newest version. `/api/memory-cards/<id>/versions` lists older ones, and `/api/memory-cards/versions/<version id>/content` downloads one.
2. Unzip it, and copy the file over the Pocket's.

The zip holds the files without their folders. With them, a player could drop a `Saves` folder onto the card, and on a Mac that can replace the card's whole `Saves` folder, and every save in it.

## Sources

- `data.json` in the newest release of each core in the [openFPGA library](https://openfpga-library.github.io/analogue-pocket/), read 2026-12-30.
- Core docs and source: `Miasmark/openFPGA-2600`, `Miasmark/openFPGA-7800`, `jakesjews/Analogue_Pocket_GameCom`, `Mazamars312/Analogue_Pocket_Neogeo`, `uniplexed/neomillie`, `mmnbass/openfpga-Jaguar`, `defgenx/openfpga-Saturn`, `GuardianSoul/openfpga-PlayStation`.
- RomM 5.5.2 and `master` on 2026-12-30: `backend/endpoints/memory_cards.py`, `backend/utils/memory_cards.py`, `backend/models/assets.py`, `backend/handler/filesystem/assets_handler.py`, `frontend/src/views/Gallery/Platform.vue`.
