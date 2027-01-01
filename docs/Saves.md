# Saves

RomM Sync handles three kinds of save. [Sync settings](Installation.md#sync-settings) turns each on or off.

| Kind | What it is | Where it goes |
|---|---|---|
| [Game saves](#game-saves) | The save of one game | Synced both ways |
| [System saves](#system-saves) | A save file that every game of a system shares | Backed up to RomM only |
| [Memories](#memories) | The save states you make on the Pocket | Backed up to RomM only, when you turn it on |

## Game saves

Each game's save goes to its Pocket channel, a RomM save channel of this Pocket's alone. A save changed there in RomM, as when you restore an older one, comes back to the Pocket.

- **Sharing:** in v1, saves aren't shared with other Pockets, RomM's web player or other apps.
- **When both copies changed** since the last sync, the plugin asks which to keep. It keeps the other too: pinned in RomM, backed up on the computer, or both.
- **When a game leaves the collection,** its save stays on the Pocket.
- **Backups:** every save the plugin replaces or deletes on the Pocket is backed up first, in the plugin's folder of Pocket Sync's data, under `host/backups/saves/<Pocket ID>/<platform>/<save name>/`. Removing the plugin under **Plugins → Remove** deletes that folder too, so copy the backups somewhere else first.

## System saves

Some cores keep one save file for every game of their system. When one changes, a sync backs it up to a RomM memory card, which is private to your RomM user.

- **Which systems:** Neo Geo, Game.com, Atari 7800 and Atari 2600, each once RomM Sync has copied at least one of its games to this Pocket.
- **Which RomM memory card:** the **System saves** setting says:
  - **Write to a single backup** keeps one for each core, named after it, such as `jakesjews.GameCom`. RomM keeps its older versions.
  - **Create new backup every time** makes another whenever a save has changed, with the date and time in its name.
  - **Do not back up** turns it off.
- **Backup only:** the plugin never changes these files on the Pocket, or puts one back. You can do that by hand.

### Putting a system save back

RomM's web pages don't show these RomM memory cards, but your browser can download them:

1. Sign in to RomM in your browser, then open the address the log gives after **Download:** when it backs a system save up, `<your RomM server>/api/memory-cards/<number>/content`.
2. Unzip the download, and copy the file you want into its folder on the Pocket's SD card. This replaces the save of every game on that system, so keep a copy of the Pocket's file first.

| System | Files | Folder on the SD card |
|---|---|---|
| Neo Geo | `backup.bak` | `Saves/ng/common/`, not `Saves/ng/Mazamars312.NeoGeo/`, whose `backup.bak` is only the one that comes with the core |
| Game.com | `gamecom.sav` | `Saves/gamecom/common/` |
| Atari 7800 | `hsc.sav`, `savekey.sav` | `Saves/7800/common/` |
| Atari 2600 | `savekey.sav`, `fa2.sav` | `Saves/2600/common/` |

When you put an older version back, the next sync backs it up as the newest one.

**Without the log,** `<your RomM server>/api/memory-cards` lists your RomM memory cards, each with its number, `id`, and its `name`. If you've synced more than one Pocket, their names are the same: this Pocket's have an `emulator` of `analogue-pocket-` and the first 8 characters of the `pocket_id` in `romm-sync/device.json` on its SD card.

**For an older backup:**

- With **Write to a single backup**, that address downloads the newest version. `<your RomM server>/api/memory-cards/<number>/versions` lists them all, each with its `download_path`, which goes after your server's address.
- With **Create new backup every time**, each backup is a RomM memory card of its own: pick it by the date in its `name`.

## Memories

Each Memory RomM doesn't have is copied to its game's states there, with its picture and the label `Analogue Pocket`. The plugin never changes or deletes Memories on the Pocket, or puts one back.

- **Which games:** with **Back up synced games**, those RomM Sync copied. With **Back up everything**, every game RomM has, found by its file name. Memories of cartridges aren't included, since they don't say which game they're of.
- **Last played:** RomM shows a game as just played whenever one of its Memories is uploaded. So after the first backup, every game with Memories looks just played.
- **Deleted in RomM:** a state you delete there comes back with the next sync, while its Memory is still on the Pocket.
