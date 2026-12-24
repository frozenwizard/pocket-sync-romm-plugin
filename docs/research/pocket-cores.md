# Pocket cores and platforms

Status: research notes, 2026-12-02; BIOS files added 2026-12-06; saves added 2026-12-19. What a Pocket's cores say about the games they play and the BIOS files they need, and how RomM's systems map to the Pocket's platforms.

## Summary

- Each core lives in `Cores/<author>.<core>/`. Its `core.json` lists the platforms it plays, and its `data.json` lists its data slots: the game, the BIOS, saves, and so on.
- A BIOS file's slot has a fixed `filename`. The cores name them differently from RomM, so the plugin finds the ones it knows by SHA-1 ([BIOS files](#bios-files)).
- A platform is the Pocket's ID for a kind of game, such as `gba`. Games common to every core of a platform go in `Assets/<platform>/common/`, and saves in `Saves/<platform>/common/`.
- The game's slot is the one with no fixed `filename` that isn't `nonvolatile`, core-specific or an instance JSON. Its `extensions` are the files the core takes.
- Cores write these files loosely. Numbers come as `129` or `"0x109"`, fields as `null`, with tabs, and ColecoVision's cartridge slot lists no extensions at all. So the plugin reads only the fields it needs, and keeps its own extensions for each platform.

## `core.json`

[Analogue's docs](https://www.analogue.co/developer/docs/core-definition-files/core-json). The plugin reads only `core.metadata.platform_ids`.

```json
{
  "core": {
    "magic": "APF_VER_1",
    "metadata": {
      "platform_ids": ["gb"],
      "shortname": "GB",
      "author": "Spiritualized",
      "version": "1.3.0"
    },
    "framework": { "target_product": "Analogue Pocket", "version_required": "1.1" },
    "cores": [{ "name": "default", "id": 0, "filename": "gb.rev" }]
  }
}
```

- `platform_ids` holds up to 4 platforms. An empty list means a standalone core.
- An early GB/GBC core listed `["gbc", "gb"]`; later releases split it into a GB core and a GBC core.

## `data.json`

[Analogue's docs](https://www.analogue.co/developer/docs/core-definition-files/data-json). Up to 32 `data_slots`. The fields the plugin reads:

| Field | Meaning |
|---|---|
| `filename` | A fixed file name, such as `dmg_bios.bin`: a BIOS or another file the user supplies once |
| `nonvolatile` | Written back when the core quits: a save, or a clock file such as mincer_ray's `.rtc` |
| `parameters` | A bitmap, written as a number or as text (`"0x109"`) |
| `extensions` | Up to 4 extensions, without a dot, as the core expects them on the card |

The bits of `parameters` that matter here:

| Bit | Set means |
|---|---|
| 1 | The file belongs to this core only, in `Assets/<platform>/<author>.<core>/`, not to the platform |
| 4 | The slot holds an instance JSON, which names other slots' files (first slot only) |
| 24–25 | The index in `platform_ids` of the platform whose folder the file is in |

Others: 0 user-reloadable, 2 save named after slot 0 ([Saves](#saves)), 3 read-only, 5 fill new save memory, 6 reset while loading, 7 restart, 8 full reload, 9 remember the browsed file.

### The game's slot

A slot holds the game when it has no fixed `filename`, isn't `nonvolatile`, and has bits 1 and 4 clear. Its platform is `platform_ids[bits 24–25]`. On the real cores this picks exactly the cartridge slot:

| Core | Platform | Game slot | Left out |
|---|---|---|---|
| Spiritualized.GB 1.3.0 | `gb` | Cartridge, `parameters: 129`, `gb` | BIOS (`dmg_bios.bin`), Save RAM (nonvolatile) |
| Spiritualized.GBC 1.3.0 | `gbc` | Cartridge, `gb`, `gbc` | BIOS (`gbc_bios.bin`), Save RAM |
| Spiritualized.GBA 1.2.0 | `gba` | Cartridge, `gba`, `rom` | BIOS (`gba_bios.bin`), Save RAM |
| mincer_ray.GBA 1.1.0 | `gba` | ROM, `parameters: "0x109"`, `gba` | BIOS, Save (`sav`, `srm`) and RTC (`rtc`), both nonvolatile |
| Spiritualized.Coleco | `coleco` | Cartridge, **no extensions** | BIOS (core-specific, `coleco.bin`), Save RAM |

Seen in real files: tabs, `"size_exact": null`, `id` and `parameters` as numbers or hex text, slots without `nonvolatile`.

### Saves

A save is a `nonvolatile` slot: the Pocket loads it with the game and writes it back "whenever the core is shutdown": Quit, power off or sleep. [Analogue's docs](https://www.analogue.co/developer/docs/core-definition-files/data-json) (2023-12-06) give its name and place:

- **Name.** With bit 2 set, "Filename cloned from slot 0, with this slot's extension appended", so a save is named after the game in slot 0. Read literally, that gives `Tetris (World).gb.sav`, but the save's extension takes the place of the game's: `Tetris (World).sav`. Pocket Sync looks for a dumped cartridge's save that way, at its `Assets/` path moved to `Saves/` with `.gb` or `.gbc` replaced by `.sav` (`src/jotai/games/selectors.ts`, `3dc2b76`). With bit 2 clear it's the slot's own `filename`.
- **Extension.** The save "will take on the extension of the first extension in the nonvolatile data slot's extension list", so `["sav", "srm"]` writes `.sav`.
- **Folder.** With bit 1 set, a core-specific save goes in `Saves/<platform>/<author>.<core>/`. Otherwise it goes in the platform's folder, `Saves/<platform>/common/` (the docs give only the core-specific path).

Every core in the openFPGA library inventory (`_data/cores/*.yml`, `main` on 2026-12-02, newest release of each) for the plugin's platforms has its game in slot 0, apart from obsidian.Vectrex, and each save slot has `sav` as its first extension and bit 1 clear. So a Pocket save is `Saves/<platform>/common/<file stem>.sav`, named after the game's file, as [Architecture §10.1](../Architecture.md#101-where-saves-live) has it. The inventory drops `nonvolatile` and bit 2, so the survey takes a slot without a fixed `filename` to be a save by its name ("Save", "Save RAM", "NVRAM"), and can't show that it's named after the game. Other slots without a fixed `filename` hold files written beside a game that aren't synced: mincer_ray.GBA's `.rtc` clock, BitBird.GBA's `.gbkstat` play time and clock, Mirlo64's `.mpk` Controller Pak, and palettes and borders.

### BIOS files

A slot names a BIOS file when it has a fixed `filename`, isn't `nonvolatile`, and has bit 4 clear. Its platform is `platform_ids[bits 24–25]`, as for games. The file goes in `Assets/<platform>/<author>.<core>/` when bit 1 is set, and in `Assets/<platform>/common/` otherwise. Not every fixed file is a BIOS file: jotego's cores also name `crtcfg.bin`, a CRT setting, but its slot's platform is their second one, `jtpatreon`, so taking only slots for a game's own platform leaves it out ([Architecture §9.5](../Architecture.md#95-bios-files)).

| Core | Platform | BIOS file | `parameters` | Required | Goes in |
|---|---|---|---|---|---|
| Spiritualized.GB 1.3.0 | `gb` | `dmg_bios.bin` | `137` | | `Assets/gb/common/` |
| Spiritualized.GBC 1.3.0 | `gbc` | `gbc_bios.bin` (2304 bytes) | | | `Assets/gbc/common/` |
| Spiritualized.GBA 1.2.0 | `gba` | `gba_bios.bin` | | | `Assets/gba/common/` |
| mincer_ray.GBA 1.1.0 | `gba` | `gba_bios.bin` | `"0x88"` | no | `Assets/gba/common/` |
| Spiritualized.Coleco | `coleco` | `coleco.bin` (8192 bytes) | `139` | yes | `Assets/coleco/Spiritualized.Coleco/` |
| janisc.NGPC 1.2.0 | `ngpc` | `boot0.rom` (Color BIOS), `boot1.rom` (mono BIOS), 64 KiB each | `"0x2"` | no | `Assets/ngpc/janisc.NGPC/` |
| jotego.jtngp `e379464` | `jtngp` | `ngp.rom`, slot "firmware" | `"0x108"` | yes | `Assets/jtngp/common/` |
| jotego.jtngpc `e379464` | `jtngpc` | `ngpc.rom`, slot "firmware" | `"0x108"` | yes | `Assets/jtngpc/common/` |

Sources: the fixtures in `plugin/tests/fixtures/card/Cores/` for Spiritualized.GB, Spiritualized.Coleco and mincer_ray.GBA; the READMEs of [openFPGA-GB-GBC](https://github.com/spiritualized1997/openFPGA-GB-GBC), [openFPGA-GBA](https://github.com/spiritualized1997/openFPGA-GBA) and [openFPGA-Coleco](https://github.com/spiritualized1997/openFPGA-Coleco); janisc's [`data.json`](https://github.com/janisc/openfpga-NGPC/blob/main/pkg/pocket/Cores/janisc.NGPC/data.json) and README; jotego's release zips in [jtbin](https://github.com/jotego/jtbin/tree/master/pocket/zips) (`jotego.jtngp.zip`, `jotego.jtngpc.zip`, 2026-12-04).

jotego's README says to make `ngp.rom` and `ngpc.rom` with the MRA tool, but each is the plain BIOS dump: the MRA (`mra/NeoGeo Pocket.mra` and `mra/_alternatives/_NeoGeo Pocket/NeoGeo Pocket Color.mra` in jtbin) builds ROM 0 from one part, `ngp_bios.ngp` or `ngpcbios.rom`, the whole of MAME's 64 KiB `maincpu` region. So a BIOS dump in RomM can be copied as it is.

#### Known BIOS files

RomM's names for these files often differ from the cores' (`gb_bios.bin` or `dmg_boot.bin` for `dmg_bios.bin`, `colecovision.rom` for `coleco.bin`), and RomM's known-BIOS list has no Neo Geo Pocket entry, so a user's file there is named as they uploaded it. The plugin therefore finds each BIOS file it knows by SHA-1, whatever RomM calls it. `KNOWN` in `plugin/src/bios.rs` holds these:

| Platform | BIOS file | Dump | SHA-1 | Source |
|---|---|---|---|---|
| `gb` | `dmg_bios.bin` | Game Boy boot ROM, 256 bytes | `4ed31ec6b0b175bb109c0eb5fd3d193da823339f` | RomM, `gb:dmg_boot.bin` |
| `gbc` | `gbc_bios.bin` | Game Boy Color boot ROM, 2304 bytes | `1293d68bf9643bc4f36954c1e80e38f39864528d` | RomM, `gbc:gbc_bios.bin` |
| `gba` | `gba_bios.bin` | Game Boy Advance BIOS, 16 KiB | `300c20df6731a33952ded8c436f7f186d25d3492` | RomM, `gba:gba_bios.bin` |
| `coleco` | `coleco.bin` | ColecoVision BIOS, 8 KiB | `45bedc4cbdeac66c7df59e9e599195c778d86a92` | RomM, `colecovision:colecovision.rom` |
| `ngpc` | `boot0.rom` | Neo Geo Pocket Color BIOS, 64 KiB | `edc13192054a59be49c6d55f83b70e2510968e86` | MAME, `ngpcbios.rom` |
| `ngpc` | `boot1.rom` | Neo Geo Pocket BIOS, 64 KiB | `2f6429b68446536d8b03f35d02f1e98beb6460a0` | MAME, `ngp_bios.ngp` |
| `jtngp` | `ngp.rom` | Neo Geo Pocket BIOS | as `boot1.rom` | MAME, `ngp_bios.ngp` |
| `jtngpc` | `ngpc.rom` | Neo Geo Pocket Color BIOS | as `boot0.rom` | MAME, `ngpcbios.rom` |

- **RomM:** `backend/models/fixtures/known_bios_files.json`, keyed `<system>:<file name>`, `master` on 2026-12-06. RomM checks a firmware file against it to set `is_verified`.
- **MAME:** `src/mame/snk/ngp.cpp`, `ROM_START(ngp)` and `ROM_START(ngpc)`, `master` on 2026-12-06. MAME gives CRC and SHA-1 only, which is why the table holds SHA-1s: RomM gives MD5, SHA-1 and CRC for every firmware file.

A core not in the table still gets its BIOS files, matched by name instead. Add a core's files here, and to `KNOWN`, once its BIOS slots and the dumps it takes are confirmed (Architecture §18, M5).

## RomM systems and Pocket platforms

From the [openFPGA library](https://github.com/openfpga-library/analogue-pocket) (`_data/cores/*.yml`, every core's `core.json` and `data.json`, 412 cores, `main` on 2026-12-03) and RomM's system names (`backend/utils/platform_slugs.py`, RomM `c9d06c8`). The plugin's table is `SYSTEMS` and `EXTENSIONS` in `plugin/src/platforms.rs`.

| RomM system | Pocket platform | Cores (examples) | Game extensions in their `data.json` |
|---|---|---|---|
| `gb` | `gb` | Spiritualized.GB, budude2.GB | gb (some also gbc, sgb) |
| `gbc` | `gbc` | Spiritualized.GBC, budude2.GBC | gb, gbc |
| `gba` | `gba` | Spiritualized.GBA, mincer_ray.GBA | gba, rom, bin |
| `nes`, `famicom`, `fds` | `nes` | Spiritualized.NES, agg23.NES | nes, fc, fds, nsf |
| `snes`, `sfam`, `satellaview` | `snes` | agg23.SNES | sfc, smc, bs |
| `n64` | `n64` | tortuga.Mirlo64 Enhanced | z64, bin |
| `nds` | `nds` | GuardianSoul.NintendoDS | nds, ndt |
| `virtualboy` | `virtualboy` | maxhoov.VirtualBoy | vb, vboy, bin |
| `pokemon-mini` | `poke_mini` | agg23.PokemonMini | min |
| `genesis` | `genesis` | Spiritualized.Genesis, ericlewis.Genesis | md, bin, gen, smd |
| `sega32` | `32x` | armyofgnomes.32X | 32x, md, bin, gen |
| `sms` | `sms` | Spiritualized.SMS | sms, sg |
| `gamegear` | `gg` | Spiritualized.GG | gg |
| `sg1000` | `sg1000` | Spiritualized.SG-1000 | sg |
| `tg16`, `supergrafx` | `pce` | agg23.PC Engine | pce, sgx |
| `neo-geo-pocket`, `neo-geo-pocket-color` | `ngpc`, else `jtngp` / `jtngpc` (the Color core plays mono games too) | janisc.NGPC; jotego.jtngp, jotego.jtngpc | ngp, ngc, npc |
| `wonderswan`, `wonderswan-color` | `wonderswan` | agg23.WonderSwan | ws, wsc |
| `atari2600` | `2600` | Spiritualized.2600 | a26, bin |
| `atari5200` | `5200` | danmorelle.Atari5200 | a52, bin, car, rom |
| `atari7800` | `7800` | Spiritualized.7800 | a78, a26, bin |
| `lynx` | `lynx` | budude2.Lynx | lnx, lyx |
| `jaguar` | `jaguar` | mmnbass.Jaguar | j64 |
| `colecovision` | `coleco` | Spiritualized.Coleco | none listed |
| `intellivision` | `intv` | Spiritualized.Intv | int, bin, rom, itv |
| `odyssey-2` | `odyssey2` | Spiritualized.Odyssey2 | bin |
| `vectrex` | `vectrex` | obsidian.Vectrex | vec |
| `fairchild-channel-f` | `channel_f` | Spiritualized.ChannelF | bin |
| `arcadia-2001` | `arcadia` | Spiritualized.Arcadia | bin |
| `adventure-vision` | `avision` | Spiritualized.Adventurevision | bin |
| `creativision` | `creativision` | Spiritualized.Creativision | bin, rom |
| `gamate` | `gamate` | Spiritualized.Gamate | bin, gml |
| `game-dot-com` | `gamecom` | jakesjews.GameCom | tgc, bin |
| `supervision` | `supervision` | Spiritualized.Supervision | bin, sv |
| `mega-duck-slash-cougar-boy` | `mega_duck` | Spiritualized.Megaduck | bin, md1, md2 |
| `astrocade` | `astrocade` | danmorelle.Astrocade | bin |
| `rca-studio-ii` | `studio2` | Spiritualized.Studio2 | bin |
| `vc-4000`, `interton-vc-4000` | `vc4000` | danmorelle.VC4000 | bin, rom |
| `videobrain` | `videobrain` | Spiritualized.VideoBrain | bin |
| `arduboy` | `arduboy` | agg23.Arduboy | hex |

### Usual extensions

`EXTENSIONS` in `plugin/src/platforms.rs` gives each platform the extensions the plugin uses when the installed cores list none, or no core plays the platform. They're the extensions its cores list in the table above, without those that aren't a dump of the system's own games, and ColecoVision's from MiSTer's core:

| Platform | Usual extensions | Left out of the cores' lists |
|---|---|---|
| `gb` | gb | gbc (Color games go to `gbc`), sgb, gbp |
| `gbc` | gbc, gb | |
| `gba` | gba | rom, bin, gbkstat (no dump set uses them) |
| `nes` | nes, fds | fc (rare), nsf (music) |
| `snes` | sfc, smc, bs | mk3sav (a cheat device's save) |
| `n64` | z64 | bin |
| `nds` | nds | ndt |
| `virtualboy` | vb | vboy, bin |
| `genesis` | md, gen, bin, smd | |
| `32x` | 32x | md, bin, gen (Genesis games) |
| `sms` | sms | sg (SG-1000 games go to `sg1000`) |
| `pce` | pce, sgx | |
| `ngpc`, `jtngp`, `jtngpc` | ngp, ngc | npc |
| `wonderswan` | ws, wsc | |
| `2600`, `5200`, `7800` | a26, a52, a78, each with bin | car, rom (5200); a26 (7800) |
| `lynx` | lnx | lyx |
| `coleco` | col, rom, bin | The core lists none. MiSTer's ColecoVision core loads these (`F,COLBINROM` in `ColecoVision.sv`) |
| `intv` | int, bin, rom | itv, cfg, ecs, intv |
| `gamecom` | tgc, bin | |
| `supervision` | sv, bin | |
| `mega_duck` | bin | md1, md2 |
| `gamate` | bin | gml |
| `arduboy` | hex | |
| The rest | as listed above | |

Not mapped:

- Arcade and CD systems (`pcecd`, `megacd`, `ngcd`, `playstation`, `saturn`, `cdi`): Architecture §2 leaves them out.
- obsidian.Vectrex 0.9.4 has an instance JSON in slot 0, to load a game with its screen overlay, and the game in slot 1. Its README says a `.vec` in `Assets/vectrex/common/`, where the plugin puts it, can be picked by hand instead, without the overlay. Not tested on a Pocket.
- Neo Geo (`ng`) isn't in this table: its games load through instance JSONs, as Darksoft sets only. See [neo-geo.md](neo-geo.md).
- Computers that load disks and tapes: C64, VIC-20, MSX, Amstrad CPC, ZX Spectrum, Atari ST, Amiga, BBC Micro, PC/XT, Macintosh, X68000.
- Super Game Boy (`sgb`): its own platform. Game Boy games go to `gb`.
- GameKing (`game_king`) and GameTank (`gametank`): RomM has no system for them.
- Ports and players (`doom`, `quake`, `mp3player` and the like): not games from a library.
