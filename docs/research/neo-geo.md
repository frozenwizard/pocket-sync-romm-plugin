# Neo Geo

Status: research notes, 2026-12-24. How the Pocket's Neo Geo cores load games, BIOS files and saves, how RomM holds Neo Geo games, and what that means for syncing them. [Architecture §9.6](../Architecture.md#96-neo-geo-games) is the design.

## Summary

- The Pocket's Neo Geo cores (platform `ng`) load a game from a folder of decrypted files in Darksoft's layout, `Assets/ng/common/<set>/`, with fixed names: `prom`, `srom`, `m1rom`, `vroma0`, `crom0`, and `prom1` in some games. No conversion is needed for a Darksoft set.
- Each game is picked through an **instance JSON** that the core comes with: its `data_path` is the game's folder, its `data_slots` the files to load, and its `memory_writes` hardware settings some games need. The plugin reads them and never writes one.
- RomM holds a Darksoft set as one game made of several files, each downloadable on its own and hashed. A MAME zip is a different format the cores can't load.
- The three BIOS files (`uni-bios_4_0.rom`, `000-lo.lo`, `sfix.sfix`) usually exist in RomM only inside MAME's `neogeo.zip`.
- The plugin supports only Mazamars312.NeoGeo for now. The other two cores load games from the same folders, so supporting one later moves no games.
- Each game's memory card save is named after its instance JSON. The backup RAM, `backup.bak`, is one file every game shares.

## The cores

| Core | Version | Instance JSONs | Notes |
|---|---|---|---|
| Mazamars312.NeoGeo | 0.8.1, 2023-01-17 (the last release) | 249, in `Assets/ng/Mazamars312.NeoGeo/` | [Analogue_Pocket_Neogeo](https://github.com/Mazamars312/Analogue_Pocket_Neogeo) |
| Mazamars312.NeoGeo_Analogizer | 0.8.1, 2024-03-24 | The same JSONs, in `Assets/ng/Mazamars312.NeoGeo_Analogizer/` | RndMnkIII's build for the Analogizer adapter |
| uniplexed.NeoMillie | 0.5.0, 2026-11-05 in the openFPGA library; `main` changing daily | 266, in `Assets/ng/uniplexed.NeoMillie/`, 86 clone sets in `_alternatives/` inside it | [neomillie](https://github.com/uniplexed/neomillie), from MiSTer's Neo Geo core. Also loads one file per game (`.neo`, `.mlz`) from its own folder |

Every one lists `ng` alone in `core.json`. The openFPGA library has no other `ng` core. uniplexed.NeoMillieCD plays Neo Geo CD (`ngcd`).

### `data.json`

The cartridge cores' slots are the same, apart from NeoMillie's game slot, which also takes `neo` and `mlz`:

| Slot | `id` | `filename` | `parameters` | Notes |
|---|---|---|---|---|
| Game JSON | 0 | | `0x1D3` (NeoMillie `0x0D3`) | Bit 4: an instance JSON; bit 1: in the core's folder |
| Memory Card | `0x101` | | 36 | Nonvolatile, `sav`, up to 8 KiB |
| Backup Ram | `0x102` | `backup.bak` | 32 | Nonvolatile, `bak`, up to 64 KiB |
| BIOS | 1 | `uni-bios_4_0.rom` | 65 (NeoMillie 577) | `Assets/ng/common/` |
| LO | 2 | `000-lo.lo` | 0 | `Assets/ng/common/` |
| SFIX | 9 | `sfix.sfix` | 0 | `Assets/ng/common/` |
| SROM, PROG, CROM, MROM, VROM, PROG1 | 3 to 8 | | 0 | Filled by the instance JSON. `size_maximum`: 512 KiB, 8 MiB + 1, 64 MiB + 1, 512 KiB, 16 MiB, 1 MiB |

The ROM slots have no fixed `filename` and aren't instance JSONs, so the plugin's rule for a game's slot ([pocket-cores.md](pocket-cores.md#the-games-slot)) would take their extensions (`srom`, `prom`, `crom0`…) as the platform's. Darksoft's files have no extension, so nothing would match: Neo Geo games are chosen through the instance JSONs instead.

## Instance JSONs

```json
{
  "instance": {
    "magic": "APF_VER_1",
    "variant_select": { "id": 777, "select": false },
    "data_path": "garou",
    "data_slots": [
      { "id": 3, "filename": "srom" },
      { "id": 4, "filename": "prom" },
      { "id": 5, "filename": "crom0" },
      { "id": 6, "filename": "m1rom" },
      { "id": 7, "filename": "vroma0" },
      { "id": 8, "filename": "prom1" }
    ],
    "memory_writes": [
      { "address": "0xf0000024", "data": "0x00000000" },
      { "address": "0xf000002C", "data": "0x00000002" },
      { "address": "0xf0000030", "data": "0x00000001" }
    ]
  }
}
```

- The file's name is what the Pocket lists: `Garou - Mark of the Wolves.json`.
- `data_path` is the game's folder in `Assets/ng/common/`, a set's short name of at most 8 letters, usually MAME's. Analogue's docs don't say what it's relative to; both cores' docs and a real card do. All 249 of Mazamars312's are plain names, each used once, with no `/`.
- `data_slots` name the files in that folder. All 249 of Mazamars312's list `srom`, `prom`, `crom0`, `m1rom` and `vroma0`, and 7 also `prom1`. NeoMillie writes the same slots (`tools/make_game_jsons.py`).
- `memory_writes` set the game's hardware: 36 of Mazamars312's have them. NeoMillie computes its own from MiSTer's `romsets.xml`. A JSON the plugin wrote from a set's files would get these wrong, so it writes none.
- The cores' lists hold every game they support, whether its folder is on the card or not. NeoMillie's zip leaves a script at the card's root that hides the JSONs of games without their files, moving them to `uniplexed-NeoMillie-hidden/`, outside `Assets/`.

## The Darksoft layout

| File | Holds |
|---|---|
| `prom` | The 68000's program |
| `prom1` | The rest of the program, in the games that have one (Garou, The King of Fighters 2003, Metal Slug 3) |
| `srom` | The text layer |
| `m1rom` | The Z80's sound program |
| `vroma0` | The sound samples |
| `crom0` | The sprites |

- The files are decrypted, unlike many of MAME's later sets. Neither core reads MAME zips. NeoMillie's converter makes Darksoft folders from them with lithogen, outside the Pocket.
- A set also holds `fpga`, 2 or 3 bytes, which no core loads. One library's `mslugx` held an extra `old_prom`.
- In a library of 217 sets checked on 2026-12-23, 213 had an instance JSON in Mazamars312's core. `rchase`, `vliner`, `xevious` and `zintrkcd` didn't, and `vliner` has no `vroma0`. The biggest set was 90 MB (`kof2000`, `kof2003`, `mslug3`), the biggest file 64 MB (`crom0`), and the 217 came to 6.3 GB.
- NeoMillie doesn't read a Darksoft set as a zip: it has to be unzipped into its folder.

## In RomM

- A Darksoft set is one game made of several files (`has_multiple_files: true`). `fs_name` is the set's folder (`2020bb`), and `files` lists each file at the top of it (`is_top_level`), category `game`, with its own ID, size, CRC, MD5 and SHA-1. Each downloads on its own with its ID in `file_ids`, so `Range` works ([romm-api.md](romm-api.md#game-files)).
- A MAME set is one zip (`2020bb.zip`), with `archive_members` listing MAME's chip files (`030-p1.p1`, `030-c1.c1`…). Many hold the BIOS files too, though not always UniBIOS 4.0.
- Both are on systems with the slug `neogeoaes` or `neogeomvs`. One server had a folder `neogeoaes` of MAME zips and a folder `neogeomvs` of Darksoft sets, both reported with the slug `neogeoaes` and told apart only by their `platform_id`. So the format is told from the files, not the system.
- RomM gives clones the same `name` (`2020bb`, `2020bba` and `2020bbh` are all "Super Baseball 2020"); their folders differ.
- A zipped Darksoft set (`mslug2.zip` holding `prom`, `crom0`…) is one file, with `archive_members` when RomM hashed it. None was seen on that server.

## BIOS files

| File | Size | SHA-1 | MD5 |
|---|---|---|---|
| `uni-bios_4_0.rom` | 131072 | `938a0bda7d9a357240718c2cec319878d36b8f72` | `4f0aeda8d2d145f596826b62d563c4ef` |
| `000-lo.lo` | 131072 | `5992277debadeb64d1c1c64b0a92d9293eaf7e4a` | `fc7599f3f871578fe9a0453662d1c966` |
| `sfix.sfix` | 131072 | `fd4a618cdcdbf849374f0a50dd8efe9dbab706c3` | `aa2b5d0eae4158ffc0d7d63481c7830b` |

- All three are in MAME's `neogeo.zip` (1859335 bytes in the copy checked), with other BIOS versions. MAME adds files to it over time, so the zip's own hash isn't a stable way to know it.
- RomM's list of known BIOS files (`backend/models/fixtures/known_bios_files.json`) has `arcade:neogeo.zip` and nothing for `neogeoaes` or `neogeomvs`. That list only sets RomM's `is_verified`.
- RomM's web player offers only the firmware of the game's own system (`frontend/src/views/Player/EmulatorJS.vue` asks with the game's `platform_id`), so people put `neogeo.zip` under their Neo Geo systems too. One server had three identical copies: under arcade and both Neo Geo systems.
- RomM lists no `archive_members` for firmware, so what a firmware zip holds is known only once it's downloaded.
- Outside arcade, RomM's known BIOS list has only separate files. Its other zips are `neocdz.zip` (Neo Geo CD) and `scummvm.zip`.

## Saves

| Save | File on the card |
|---|---|
| Memory card, one for each game | `Saves/ng/<author>.<core>/<instance JSON's name>.sav`; for a JSON in a folder inside the core's, the same folder in `Saves/` |
| Backup RAM, the MVS board's settings, high scores and bookkeeping, one for every game | `Saves/ng/common/backup.bak`, with both cores. The one Mazamars312's zip ships in `Saves/ng/Mazamars312.NeoGeo/` is never written ([system-saves.md](system-saves.md#where-the-files-are)) |

- The memory card slot's `parameters` are 36. Analogue's docs: bit 2 gives a "Filename cloned from slot 0, with this slot's extension"; slot 0 is the instance JSON. Bit 5 fills the memory with `0xFF` when there's no file. A card had `Saves/ng/Mazamars312.NeoGeo/Metal Slug 2.sav`. NeoMillie's manual puts a clone set's save in `_alternatives/`, as its JSON is.
- `backup.bak` has a fixed name, so every game loads the same file. A real MVS board keeps this memory on the motherboard, shared by every cartridge; the home AES has none and saves to memory cards. Both cores have an AES/MVS switch in their menu: in MVS mode games keep their settings and high scores in the backup RAM.
- RomM's channels can't hold a save that belongs to a system rather than a game: every channel is on a game's file or on a physical game, and the `detached_platform_id` filter lists only channels whose game was deleted (`backend/endpoints/channels.py` at 5.5.2). RomM's own memory cards can, which is where the plugin backs `backup.bak` up ([system-saves.md](system-saves.md)).
- NeoMillie's manual: saves from the other cartridge core don't load in it. A game played on both has two saves.
- The Pocket's Saturn cores (akoaysigod.Saturn, defgenx.Saturn) name their backup RAM after the game, with bit 2, so each game has its own copy. The Neo Geo cores could have; they don't.

## Sources

- Mazamars312.NeoGeo 0.8.1 release zip: `Cores/Mazamars312.NeoGeo/data.json`, `interact.json`, the 249 JSONs in `Assets/ng/Mazamars312.NeoGeo/`, `Saves/ng/Mazamars312.NeoGeo/backup.bak`.
- uniplexed/neomillie `main` on 2026-12-24: `docs/getting-started.md`, `docs/manual.md` (Cartridge games, Saves), `pocket/neogeo/data.json`, `tools/make_game_jsons.py`.
- [openFPGA cores inventory](https://github.com/openfpga-cores-inventory/analogue-pocket) `_data/cores/` on 2026-12-24.
- Analogue's [data.json](https://www.analogue.co/developer/docs/core-definition-files/data-json) and [instance JSON](https://www.analogue.co/developer/docs/core-definition-files/instance-json) docs.
- RomM 5.5.2: `backend/endpoints/channels.py`, `backend/models/channel.py`, `backend/endpoints/roms/__init__.py` (`POST /api/roms/physical` needs `roms.write`), `backend/endpoints/firmware.py` (uploads need `firmware.write`); `master` on 2026-12-24: `backend/models/fixtures/known_bios_files.json`, `frontend/src/utils/playerFirmware.ts`, `frontend/src/views/Player/EmulatorJS.vue`.
- A RomM 5.5.2 server's `GET /api/platforms`, `GET /api/firmware` and `GET /api/roms?platform_ids=…&with_files=true`, and the Darksoft folders it scans, on 2026-12-23.
