# RomM Sync

A [Pocket Sync](https://github.com/neil-morrison44/pocket-sync) plugin that syncs games and saves between a [RomM](https://github.com/rommapp/romm) library and an Analogue Pocket. The design is in [docs/Architecture.md](docs/Architecture.md).

It requires **RomM 5.5 or newer**, which keeps saves in the channels and snapshots the plugin syncs with. Connecting to an older server stops with a message saying so.

## What it syncs

- **Games** in one RomM collection, the Pocket collection, copied to the Pocket for the cores installed on it, updated or renamed as RomM's copies change, and removed, after asking, when they leave the collection. A removed game's save stays on the Pocket.
- **BIOS files** the Pocket's games need, from RomM's firmware.
- **Saves**, both ways: each game's save goes to its Pocket channel, a RomM save channel of this Pocket's alone, and a save changed there in RomM, as when you restore an older one, comes back to the Pocket. In v1 saves aren't shared with other Pockets, RomM's web player or other apps. When both copies changed since the last sync, the plugin asks which to keep, and keeps the other too: pinned in RomM, backed up on the computer, or both. Every save it replaces or deletes on the Pocket is backed up first, in the plugin's folder of Pocket Sync's data, under `host/backups/saves/<Pocket ID>/<platform>/<save name>/`. Removing the plugin under **Plugins → Remove** deletes that folder too, so copy the backups somewhere else first.
- **System saves**, the save files that every game of a system shares on the Pocket: Neo Geo's `backup.bak`, and those of the Game.com, Atari 7800 and Atari 2600 cores. When one changes, a sync backs it up to a RomM memory card, which is private to your RomM user.
  - **Which systems:** those with at least one game RomM Sync copied to this Pocket.
  - **Which RomM memory card:** in Settings, **Write to a single backup** keeps one for each core, named after it, such as `jakesjews.GameCom`. RomM keeps its older versions. **Create new backup every time** makes another whenever a save has changed, with the date and time in its name. **Do not back up** turns it off.
  - **Backup only:** the plugin never changes these files on the Pocket, or puts one back. You can [do that by hand](#putting-a-system-save-back).
- **Memories**, the save states you make on the Pocket, when you turn it on in Settings: each one RomM doesn't have is copied to its game's states there, with its picture and the label `Analogue Pocket`. They're only backed up: the plugin never changes or deletes them on the Pocket, or puts one back.
  - **Which games:** those RomM Sync copied, or every game RomM has, found by its file name. Memories of cartridges aren't included, since they don't say which game they're of.
  - **Last played:** RomM shows a game as just played whenever one of its Memories is uploaded. So after the first backup, every game with Memories looks just played.
  - **Deleted in RomM:** a state you delete there comes back with the next sync, while its Memory is still on the Pocket.

In Settings, **Sync settings** turns BIOS files, saves and system saves off and Memories on, and chooses what happens to games without a core and zips RomM didn't list. **Server settings** changes the collection or the server's address, runs Repair, and unpairs the Pocket.

The card holds the plugin's RomM sign-in, which can read and change your games and saves. If you lose the card, revoke its token in RomM.

## Neo Geo

Neo Geo games work differently from the rest:

- **Core:** only [Mazamars312's Neo Geo core](https://github.com/Mazamars312/Analogue_Pocket_Neogeo), `Mazamars312.NeoGeo`, is supported. Install it in Pocket Sync first.
- **Games** have to be in Darksoft's format, each a folder or a zip holding files such as `prom`, `crom0` and `srom`. A zip whose contents RomM didn't list is only copied when **Zips RomM didn't list** is set to **Look inside**. MAME sets are skipped. So is a game the core has no instance JSON for: that's the file, which comes with the core, that tells it how to load the game.
- **BIOS files** usually come out of `neogeo.zip`. Upload it to the firmware of the RomM system your Darksoft games are in. If RomM's firmware has them as separate files, those are used first.
- **Saves:** each game's memory card save syncs. The core's `backup.bak`, which every game shares, is a system save, so it's backed up but never brought back. Games only use it in MVS mode, so it doesn't change while **MVS/AES** is off in the core's settings. For a game in a folder, RomM needs a hash of its `prom` file to tell its save from other games', so without one the save isn't synced, and the log says so.
- **The Pocket's list of games** shows every game the core knows, not only those on the card. The list comes from the core's own files, which the plugin never changes.

## Putting a system save back

RomM's web pages don't show these RomM memory cards, but your browser can download them:

1. Sign in to RomM in your browser, then open the address the log gives after **Download:** when it backs a system save up, `<your RomM server>/api/memory-cards/<number>/content`. Without the log, `<your RomM server>/api/memory-cards` lists your RomM memory cards, each with its number, `id`, and its `name`. If you've synced more than one Pocket, their names are the same: this Pocket's have an `emulator` of `analogue-pocket-` and the first 8 characters of the `pocket_id` in `romm-sync/device.json` on its SD card.
2. That's the newest version in that RomM memory card. For an older one, `<your RomM server>/api/memory-cards/<number>/versions` lists them, each with its `download_path`, which goes after your server's address. With **Create new backup every time**, each backup is a RomM memory card of its own instead: pick it by the date in its `name`.
3. Unzip the download, and copy the file you want into its folder on the Pocket's SD card. This replaces the save of every game on that system, so keep a copy of the Pocket's file first.

| System | Files | Folder on the SD card |
|---|---|---|
| Neo Geo | `backup.bak` | `Saves/ng/common/`, not `Saves/ng/Mazamars312.NeoGeo/`, whose `backup.bak` is only the one that comes with the core |
| Game.com | `gamecom.sav` | `Saves/gamecom/common/` |
| Atari 7800 | `hsc.sav`, `savekey.sav` | `Saves/7800/common/` |
| Atari 2600 | `savekey.sav`, `fa2.sav` | `Saves/2600/common/` |

When you put an older version back, the next sync backs it up as the newest one.

## Layout

| Path | What it is |
|---|---|
| `plugin/` | The plugin crate, built to `plugin.wasm`, and its `plugin.json` |
| `docs/` | The design (`Architecture.md`), decision records (`adr/`), research notes (`research/`), and how to run the plugin locally (`running-locally.md`) |
| `test-pocket/` | A folder that stands in for a Pocket's SD card when you run the plugin locally |

## Build, test and run

[CONTRIBUTING.md](CONTRIBUTING.md) covers building the plugin and the checks every change passes. [docs/running-locally.md](docs/running-locally.md) covers running it in `demo_host` or Pocket Sync.

## Release

Publish a normal GitHub release, not a draft or a pre-release, tagged `v` and the version in `plugin/Cargo.toml`, such as `v0.1.0`. To change the version, edit `plugin/Cargo.toml` and build once, so `Cargo.lock` has it too. Pocket Sync only sees the latest release, and shows its tag as the version. In Pocket Sync, add the plugin under **Plugins → Add** with this repo's URL, `https://github.com/frozenwizard/pocket-sync-romm-plugin`.

`.github/workflows/add_to_release.yml` checks that the tag matches the version and runs CI's checks. Then it builds the plugin and attaches `plugin.wasm` and `plugin.json`, which is what Pocket Sync installs, with their checksums in `SHA256SUMS` and a build provenance attestation. Until it's done, or when it fails, the release has no files and Pocket Sync can't install it. When a job fails for a reason outside the code, such as GitHub having trouble, **Re-run failed jobs**. When the tag or the code was wrong, publishing the release again builds the same commit, since its tag still points there: delete the release and its tag, fix the problem, and publish the release again with its tag on the commit that fixes it. To check a download, run `gh attestation verify plugin.wasm --repo frozenwizard/pocket-sync-romm-plugin`, or `shasum -a 256 -c SHA256SUMS` in a folder holding all three files.

Releases before v1 are test releases ([Architecture §18](docs/Architecture.md#18-milestones)), and their notes say what doesn't work yet. The repo has to stay public: Pocket Sync downloads release files without its GitHub token, so it can't install from a private repo.
