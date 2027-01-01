# Installation and settings

## What you need

- **RomM 5.5 or newer**, which keeps saves in the channels and snapshots the plugin syncs with. Connecting to an older server stops with a message saying so.
- **[Pocket Sync](https://github.com/neil-morrison44/pocket-sync)**, with your Pocket's SD card connected. Version 7.4.0 rejects every plugin address you type, so use 7.4.1 or newer.
- **The cores** for your games, installed on the Pocket. Neo Geo [needs a particular one](Cores.md#neo-geo).

## Install

1. In Pocket Sync, choose **Plugins → Add Plugin via URL** and enter `https://github.com/frozenwizard/pocket-sync-romm-plugin`.
2. Press play on RomM Sync.
3. Enter your RomM server's address, such as `https://romm.example.com` or `http://192.168.1.5:8080`.
4. Approve the Pocket on the RomM page that opens in your browser. If you leave a permission out, the features that need it are off, and the log says which.
5. Choose the RomM collection the Pocket mirrors: the games in it are the ones copied. **Use "Analogue Pocket"** makes a collection of that name if you don't have one.
6. Choose **Sync now**.

The SD card keeps the address, the sign-in and the collection, so the same Pocket needs no setup on another computer.

## Settings

Once you've connected, **Settings** in the menu has **Sync settings** and **Server settings**.

### Sync settings

| Setting | Options, the usual one first | What it does |
|---|---|---|
| **Games → Games without a core** | Skip them, Copy anyway | Whether to copy games no core on this Pocket plays, so they're ready when you install one |
| **Games → Zips RomM didn't list** | Skip them, Look inside | Whether to download zips RomM didn't list the contents of, and look for the games in them |
| **BIOS files** | Copy them, Skip them | Whether to copy the BIOS files your games need. Skipping leaves the ones already copied |
| **Saves** | Sync them, Skip them | Whether to sync [each game's save](Saves.md#game-saves). When skipped, the saves of games leaving the Pocket aren't synced one last time |
| **System saves** | Write to a single backup, Create new backup every time, Do not back up | How to back up [the saves all of a system's games share](Saves.md#system-saves) |
| **Memories** | Don't back up, Back up synced games, Back up everything | Which games' [save states](Saves.md#memories) to back up |

### Server settings

| Button | What it does |
|---|---|
| **Change collection** | Chooses another RomM collection. The next sync asks before it removes the old one's games |
| **Change server address** | For a RomM server that moved |
| **Repair** | A sync that also checks every game and BIOS file on the Pocket and replaces damaged ones. Use it after a sync was stopped, or if the card may be damaged |
| **Unpair** | Deletes the Pocket's device in RomM, and removes the server's address, the sign-in, and the games and BIOS files RomM Sync copied. Saves stay on the Pocket |

**Options**, on the first screen, has **Change server address** and **Unpair** too, so you can fix a wrong address without connecting.

### Editing the settings by hand

The settings are in `romm-sync/server.json` on the SD card. `host` is your RomM server's address, and the plugin asks for it if it's missing. For the rest, anything missing, or that isn't one of these values, means the usual one.

| Field | Values, the usual one first |
|---|---|
| `copy_games_without_core` | `false`, `true` |
| `unzip_unlisted_zips` | `false`, `true` |
| `copy_bios_files` | `true`, `false` |
| `sync_saves` | `true`, `false` |
| `back_up_system_saves` | `"overwrite"` (a single backup), `"new"` (a new one every time), `"off"` |
| `back_up_memories` | `"off"`, `"synced"`, `"all"` |

Leave the file's other fields as they are. One of them, `api_key`, is the plugin's sign-in, so don't share the file.

## What the plugin can access

- **Your RomM:** the sign-in on the SD card can read and change your games and saves. If you lose the card, revoke its token in RomM.
- **The network:** Pocket Sync lets the plugin reach any web address, since everyone's RomM server has its own. It only contacts the address you enter.
