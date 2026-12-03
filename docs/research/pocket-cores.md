# Pocket cores and platforms

Status: research notes, 2026-12-02. What a Pocket's cores say about the games they play, and how RomM's systems map to the Pocket's platforms.

## Summary

- Each core lives in `Cores/<author>.<core>/`. Its `core.json` lists the platforms it plays, and its `data.json` lists its data slots: the game, the BIOS, saves, and so on.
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

Others: 0 user-reloadable, 2 save named after slot 0, 3 read-only, 5 fill new save memory, 6 reset while loading, 7 restart, 8 full reload, 9 remember the browsed file.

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

- Arcade, Neo Geo (`ng`) and CD systems (`pcecd`, `megacd`, `ngcd`, `playstation`, `saturn`, `cdi`): Architecture §2 leaves them out.
- Computers that load disks and tapes: C64, VIC-20, MSX, Amstrad CPC, ZX Spectrum, Atari ST, Amiga, BBC Micro, PC/XT, Macintosh, X68000.
- Super Game Boy (`sgb`): its own platform. Game Boy games go to `gb`.
- GameKing (`game_king`) and GameTank (`gametank`): RomM has no system for them.
- Ports and players (`doom`, `quake`, `mp3player` and the like): not games from a library.
