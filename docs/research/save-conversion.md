# Converting saves between the Pocket and RomM

**Status:** research notes, 2026-12-13. Read from source, not run: RomM 5.5.2 (`rommapp/romm`, tag `5.5.2`), argosy-sigil `939434f` (2026-12-07; RomM's Docker image pins `a82df25`), RomP's `channels.rs`, Argosy's `docs/save-sync-flow.md`, Pocket Sync `3dc2b76`, and the Pocket cores named below. Nothing has been tried on a server or a Pocket. [save-compatibility.md](save-compatibility.md) (2026-11-18) still holds for the per-system layouts. This page replaces its sections "RomM's own save conversion (unreleased)" and "Converters and reports".

## Summary

- **RomM converts saves now.** RomM 5.5.0 (2026-12-06) shipped argosy-sigil's save conversion. `GET /api/saves/{id}/content?core=<layout>` returns a save converted for a libretro core or standalone emulator. It works for Game Boy, Game Boy Color, Game Boy Advance, Mega Drive, 32X, Master System and Game Gear, plus disc and newer systems the Pocket doesn't play. NES and SNES saves are served as stored, because every emulator reads the same bytes.
- **RomM has a neutral form per system.** A client can push a save as `neutral`, an emulator-free layout, and RomM converts it for any emulator that downloads it. For the Game Boy that is the cartridge RAM, plus a 48-byte clock on clock cartridges.
- **Nothing knows the Pocket's formats.** Not sigil, not RomM, not save-file-converter (its [issue #281](https://github.com/euan-forrester/save-file-converter/issues/281) is still open), not Pocket Sync. No other tool turned up.
- **So the split is clear.** The plugin would convert between the Pocket's layout and RomM's neutral form, and RomM would convert between the neutral form and every emulator. The per-system rules are small: [Pocket ↔ neutral](#pocket--neutral-per-system). This settles half of [Architecture open question 4](../Architecture.md#19-open-questions): convert in the plugin, to the neutral form, not to one libretro layout.
- **Few clients use it yet.** Argosy (Android) pushes neutral saves and converts on its side. RomP, RomM's web player and RetroArch's WebDAV sync only take saves their own emulator wrote. A Pocket save pushed as neutral wouldn't show up in RetroArch on its own.
- **RomM 5.5 also changed save sync.** Slots became channels and snapshots. That affects M4 whether or not the plugin converts: [What this means for M4](#what-this-means-for-m4).

## What RomM 5.5 offers

### Channels and snapshots

- A channel is one playthrough of one game. Each sync adds a snapshot to it, and RomM keeps the newest 10 plus pinned ones (`SNAPSHOT_RETENTION`). When two devices push to the same channel, the later push becomes a branch and gets `409` with the branch (release notes, `endpoints/snapshots.py:700`).
- Old slot uploads still work. `POST /api/saves?slot=X` files the save as the next snapshot in the channel labelled `X`. `autosave` and `default` map to the `default` channel (`handler/snapshots/legacy.py:21`). Existing slot saves were moved into channels when the server upgraded.
- **Breaking:** "A save or state that a snapshot holds is never rewritten. Legacy routes return 409" (5.5.0 notes, #5198).

### The neutral form

`NEUTRAL_FORMS` (`handler/snapshots/neutral.py:50`) gives the file names a neutral save may hold. A one-file (`SINGLE`) unit can also be named `{stem}.srm`.

| RomM system | Neutral members | Meaning (sigil's docs) |
|---|---|---|
| `gb`, `gbc` | `save.sram`, optional `clock.rtc` | Cartridge RAM at its real size. On a clock cartridge, a zip with the clock in the 48-byte VBA layout: current registers, valid at a UTC Unix time |
| `gba` | `save.sram`, optional `clock.rtc` | The save chip's bytes at the chip's size (512 B or 8 KB EEPROM, 32 KB SRAM, 64 or 128 KB flash). The clock is mGBA's 16 bytes |
| `genesis`, `sega32`, `sms`, `gamegear` | `save.sram` | The RAM as Genesis Plus GX or PicoDrive holds it: Mega Drive 8-bit RAM on odd bytes with filler on even ones. Trailing `0xFF` doesn't change the save's identity |
| `nes`, `famicom`, `snes`, `sfam` | `save.sram` | Battery RAM, the same in every emulator |
| `wonderswan`, `wonderswan-color`, `neo-geo-pocket`, `neo-geo-pocket-color`, `lynx` | `save.raw` | Defined, but sigil can't convert these yet |
| `tg16` | none | Not listed; RomM can't convert it |

RomM checks only the member names when a neutral save is pushed, not the bytes (`check_neutral_unit`, `neutral.py:80`; called at `endpoints/snapshots.py:723`).

### Converted downloads

`GET /api/saves/{id}/content` takes `core` (a sigil layout ID), `option` (repeatable), `profile` and `companion` (`endpoints/saves.py:854, 1084`).

- One file comes back raw, named by the `X-Save-Path` header. Several come back zipped.
- Systems sigil converts: `SIGIL_RESTORE_PLATFORM_SLUGS` (`adapters/services/sigil.py:47`). For systems served as stored (`NATIVE_SAVE_PLATFORM_SLUGS`, `:64`: NES, Famicom, SNES, SFAM), `core` is ignored. For a system sigil can't convert, such as `tg16` or `wonderswan`, a request with `core` gets `400` (`handler/snapshots/restore.py:41`).
- Sigil reads native saves as well as neutral ones. For the Game Boy: a raw `.srm`, a `.sav` with a 48- or 44-byte clock footer, or a zip of an emulator's `.srm` and `.rtc`. Any other trailer is taken as part of the RAM (`sync_gb.c:140`, `footer_of`). That includes the Pocket's 16-byte trailer.
- `GET /api/saves/layouts?platform=<slug>` lists the layout IDs for a system (`saves.py:757`).
- Conversion needs sigil installed on the server. The official image builds it in (`docker/Dockerfile:131-146`). Without it these routes return `503`; the heartbeat doesn't say whether conversion works. Clock and save-chip facts come from the ROM. The 5.5.0 notes say to run **Recalculate hashes** once after upgrading, or downloads aren't converted for other emulators.

Useful layout IDs for the Pocket (from sigil's `docs/platforms/*.md`):

| System | Ask RomM for | You get |
|---|---|---|
| GB, GBC | `vbam_standalone` | `{stem}.sav`: the RAM, then on a clock cartridge the clock as a 48-byte VBA footer (current registers and UTC time). Everything the Pocket's trailer holds, in one file |
| GBA | `mgba` (the libretro default) | The chip at its own size, no clock |
| Mega Drive, 32X | `genesis_plus_gx` | 8-bit RAM on odd bytes, trailing `0xFF` trimmed |
| Master System, Game Gear | `picodrive` | 32 KB, linear, padded with `0xFF`: already the Pocket's layout |

### Pushing a neutral save

`POST /api/snapshots` takes a `manifest` part and a `save` part. The manifest's `save` is `{hash, shape: SINGLE|MULTI, format: neutral|native}`, with `emulator`, `core`, the channel and the snapshot it expects as the current one. Legacy `POST /api/saves` uploads are always `native` (`handler/snapshots/bridge.py`).

### Who uses it

| Client | Pushes | Takes other emulators' saves? |
|---|---|---|
| Argosy (Android) | `neutral` for the systems sigil handles, built on the device with sigil | Yes: restores neutral saves with sigil, and moves saves between emulators through sigil |
| RomP | `native` | No: leaves a channel whose current save is neutral or another emulator's (`another_emulators`). Uses RomM's conversion only for memory cards |
| RomM web player | `native` (`snapshotSession.ts:203`) | No: downloads without `core` |
| RetroArch WebDAV sync | `native` | No: serves a channel's current save only to the core that wrote it, and never a neutral one (`snapshots_handler.py:470-506`, `may_load`) |
| Rommarch | Not checked; its source wasn't found this time | |

## What knows the Pocket's formats

| Tool | Pocket support |
|---|---|
| argosy-sigil 1.0 | None. No Pocket, MiSTer or openFPGA layout; "Pocket" appears only as Neo Geo Pocket and PocketStation |
| RomM 5.5 | None beyond sigil's |
| save-file-converter | None. Its README lists the Pocket's cores as a reference; issue #281 (2024) is open with no replies. Its MiSTer converters are the closest, but don't fit the Pocket's Game Boy trailer, NES file size or WonderSwan clock ([save-compatibility.md](save-compatibility.md#converters-and-reports)) |
| Pocket Sync | None. Its MiSTer save sync copies bytes unchanged; its only converter is for palettes |
| ChisKit, pocket-tools | Cartridge dumping, cartridge clock editing and cheats on the Pocket; nothing for emulators |

## Pocket ↔ neutral, per system

One save folder per platform (`Saves/<platform>/common/`) is shared by every core for that platform. The plugin can't tell which core wrote a save, only what the file looks like. The cores checked this time:

| Platform | Cores (newest release) | Save file |
|---|---|---|
| `gb`, `gbc` | budude2 1.4.0 (2026-04), groucho 1.6.2 (2026-12-03, a fork of budude2 with the same save handler), Spiritualized 1.3.0 (2022, closed source) | budude2 and groucho: the RAM at its real size, plus a 16-byte clock trailer on clock cartridges |
| `gba` | mincer_ray 1.1.0 (2026-11-28; only color changes since 1.0.1), Spiritualized 1.2.0, BitBird 0.5.0, florianalber GBAPlus 0.2.0, K3V 0.1.5 | mincer_ray: 64 KB, or 128 KB for FLASH1M, plus a separate 16-byte `.rtc` (`core_top.sv:1076`) |
| `genesis` | drizzt.MegaDrive 0.3.0, frazilpop 1.0.1 (2026-11-16), ericlewis 0.4.2, Spiritualized 1.0.8 | **Packed:** one byte per address in both drizzt (`cartridge.sv:249`) and frazilpop (`system.sv:773`). drizzt writes 64 KB; frazilpop writes **128 KB** in 16-bit words (`core_top.sv:536`) |
| `sms`, `gg` | drizzt 1.6.1 | 32 KB, linear |
| `nes` | agg23 1.0.1, groucho 1.2.0 (2026-11-29) | 256 KB for any battery game (groucho `nes_top.sv:536`); flash-save mappers smaller |
| `snes` | agg23 0.4.4 | The cartridge RAM |
| `pce` | agg23 1.0.1 | 2 KB backup RAM |
| `wonderswan` | agg23 1.0.1 | The save, plus 12 bytes of clock |
| `ngpc` | janisc 1.2.0 | Its own `NGPCSAV4` container |

| System | Pocket → neutral | Neutral → Pocket | Confidence |
|---|---|---|---|
| GB, GBC, no clock | `{stem}.srm` = the file as it is | The RAM as it is | high |
| GB, GBC, clock cartridge | Split off the 16-byte trailer; zip `save.sram` + `clock.rtc` ([clock](#game-boy-clock)) | Download as `vbam_standalone`, turn the 48-byte footer into the trailer. Without a clock in RomM's save, keep the card's trailer | medium: zone and byte order to confirm |
| GB MBC2 | 512 B, one cell per byte; sigil's neutral form is the same | Same | medium |
| GBA | Cut 64/128 KB to the chip's size. The chip comes from the ROM (`EEPROM_V`, `SRAM_V`, `FLASH_V`, `FLASH512_V`, `FLASH1M_V`; sigil's `gba.md`), which the plugin can read when it copies the game. Drop the `.rtc` | Pad the chip to 64 KB (128 KB for FLASH1M) with `0xFF`. Leave the `.rtc`: mincer starts from the Pocket's clock without one | medium-high |
| Mega Drive | Expand: `out[2i] = 0xFF`, `out[2i+1] = in[i]`, trim trailing `0xFF`. frazilpop: first check the byte order inside its 16-bit words and what its second 64 KB holds | Download as `genesis_plus_gx`, take the odd bytes, pad with `0xFF` to the size the card's file has (64 or 128 KB) | medium (drizzt), low (frazilpop) |
| Master System, Game Gear | As it is | Download as `picodrive` | high |
| NES | Cut to the battery RAM's size (usually 8 KB). RomM serves it as stored | As it is; RetroArch reads its own size from the front | medium-high |
| SNES | As it is | As it is | high |
| PC Engine | No neutral form and no conversion: push native, as it is | As it is | high |
| WonderSwan | `save.raw` without the 12-byte clock; the clock is lost | `save.raw` as it is; the Pocket restarts the clock | medium |
| Neo Geo Pocket | Incompatible | Incompatible | |
| Lynx | The Pocket core keeps no saves | | |

### Game Boy clock

budude2's trailer, from `save_handler.sv:103-146` and `mappers/mbc3.v:187-221`, 16 bytes after the RAM. The file is the RAM size plus 16, so its size modulo 512 is 16:

| Bytes | budude2 trailer | |
|---|---|---|
| 0–3 | u32 `t`: the Pocket's clock in epoch seconds when the save was written | |
| 4–9 | 48 bits: seconds `[5:0]`, minutes `[11:6]`, hours `[16:12]`, days `[26:17]` (wraps at 511), carry `[27]`, halt `[28]`, the rest 0 | |
| 10–15 | `0xFF` | |

Both fields are written as 16-bit words. The core sets `bridge_endian_little = 0` (`core_top.sv:228`), and `data_unloader.sv:198` byte-swaps each 32-bit word for that, which puts each 16-bit word low byte first in the file. So `t` and the 48-bit field are little-endian. That comes from following the data path, not from a file.

sigil's neutral clock (`clock_gb.h`, `SIGIL_GB_CLOCK_VBA`): ten u32 LE registers (current S, M, H, DL, DH, then the latched ones), then a u64 LE Unix time in UTC. DH is `days >> 8 | halt << 6 | carry << 7`. The latched registers are advisory, since a game latches before it reads.

- **Pocket → neutral:** current registers from bits 4–9, latched copies of the same, time = `t`.
- **Neutral → Pocket:** the reverse, with bytes 10–15 set to `0xFF`.
- **On load,** the Pocket catches up only when its clock is past `t` (`mbc3.v:212`). A `t` in the Pocket's future leaves the clock where it was instead of winding it back. It loads the clock only if the Pocket's own clock is valid (`rtc_loader.sv`).
- **The time zone is undocumented.** Analogue's docs give host command `0x0090` as "seconds elapsed since the epoch of 1970" and say nothing about the zone ([host-target commands](https://www.analogue.co/developer/docs/openfpga/host-target-commands)). If the Pocket counts local time as if it were UTC, a converted clock jumps by the zone offset each time it moves, and the jumps cancel over a round trip. Pocket Sync gives the plugin no zone, and neither does WASI. One way to measure it: the card's FAT file times are the Pocket's local time, so `t` minus the save's modified time, as the computer reads it, gives the offset, or about 0 if `t` is real UTC. That assumes the Pocket stamps save files with its clock, which needs checking.

## Options

1. **The plugin converts Pocket ↔ neutral (recommended).** About a dozen small rules, all shown above, in Rust inside the plugin. RomM does every emulator. A system gets shared once its rules are tested on a real Pocket, which matches [ADR 0001](../adr/0001-pocket-saves-stay-separate.md).
2. **Add Pocket layouts to sigil.** RomM would then convert for the Pocket on download with something like `core=analogue_pocket`. The push side doesn't change: RomM never turns a stored native save into a neutral one, and from the bytes alone sigil can't tell a packed Pocket Genesis save from an expanded one. So the plugin would still convert before pushing. Worth offering upstream later for downloads; it doesn't replace option 1.
3. **Run sigil inside the plugin**, compiled to `wasm32-wasip1`. Rejected: it has no Pocket layouts, would add a C toolchain to the build, and RomM already runs it on the server.
4. **Push Pocket saves as native into a channel other emulators use.** Rejected: sigil would read the Game Boy trailer as RAM and a packed Genesis save as expanded, so the bad bytes would reach other emulators.

## What this means for M4

- **ADR 0001 still holds for v1.** M4 can stay byte for byte, one Pocket slot per Pocket. Conversion stays a later, per-system step. This research answers the plugin-or-sigil part of open question 4 (the plugin, to the neutral form). It replaces "which Game Boy layout to write" with "ask RomM for `vbam_standalone`".
- **§10.7 needs rewording if the maintainer agrees:** a shared system's saves go into the game's `default` channel as `neutral` snapshots through `POST /api/snapshots`, and come back by downloading with `core=`. Not "`autosave` as `<rom stem>.srm` in libretro layout".
- **Shared saves need sigil installed on the server.** The plugin requires RomM 5.5 since M4, and `GET /api/saves/layouts` returning `503` tells it conversion is off.
- **Check M4 against RomM 5.5's channels first**, conversion or not. §8.2, §10.3 and §10.4 assume 5.4's slots. The Pocket slot becomes a channel named after it. A legacy write that would rewrite a save a snapshot holds now gets `409`. Find out how `overwrite=true` ("Keep Pocket's") and `POST /api/saves/{id}/downloaded` behave on 5.5 before building on them.
- **Sharing would still reach few clients today.** Argosy, yes. RomP, the web player and RetroArch's WebDAV sync wouldn't load a neutral Pocket save until they take other emulators' saves.

## To test on a real Pocket

1. Whether `t` is UTC or local time, and whether the Pocket stamps save files with its clock.
2. The trailer's byte order, from a Pokémon Gold/Silver/Crystal save written by budude2 or groucho.
3. frazilpop.Genesis: the byte order inside its 16-bit words, and what its second 64 KB holds.
4. Spiritualized GB/GBC, GBA and Genesis (closed source; Spiritualized cores were the examples in [pocket-cores.md](pocket-cores.md)): file sizes, and whether the GB core writes a clock.
5. Whether mincer_ray loads a 512 B or 8 KB EEPROM save as it is, or needs it padded to 64 KB.
6. On RomM 5.5: that a clock cartridge's save downloaded with `core=vbam_standalone` comes back with the 48-byte footer, after Recalculate hashes.

## Sources

- RomM 5.5.0 release notes; `backend/handler/snapshots/{neutral,legacy,bridge,restore}.py`, `backend/adapters/services/{sigil,sigil_restore}.py`, `backend/endpoints/{saves,snapshots,heartbeat}.py`, `backend/handler/database/snapshots_handler.py`, `frontend/src/utils/saveSync/`.
- argosy-sigil: `README.md`, `docs/platforms/{README,gb,gba,genesis,snes,fds,pce,wonderswan,ngp,lynx}.md`, `src/clock_gb.{c,h}`, `src/sync_gb.c`.
- RomP `crates/romp-app/src/channels.rs`; Argosy `docs/save-sync-flow.md`.
- Pocket cores: `budude2/openfpga-GBC` `864253c`, `GrouchoGlasses42/openfpga-GBC`, `mincer-ray/openfpga-GBA` v1.1.0, `drizzt/openfpga-MegaDrive` `c4aa2ad`, `Frazilpop/Genesis-Pocket` `b9fb12a`, `GrouchoGlasses42/openfpga-NES` `0d125cc`; core list from the [openFPGA cores inventory](https://openfpga-cores-inventory.github.io/analogue-pocket/).
- Analogue: [host-target commands](https://www.analogue.co/developer/docs/openfpga/host-target-commands) (clock), [data.json](https://www.analogue.co/developer/docs/core-definition-files/data-json) (save sizes).
- [save-file-converter](https://github.com/euan-forrester/save-file-converter) `cbb550b` and issue #281.
