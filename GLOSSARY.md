# RomM Sync

A Pocket Sync plugin that keeps an Analogue Pocket's games and saves in step with a RomM library.

## Language

### Devices

**Pocket**:
An Analogue Pocket and its SD card, treated as one thing. Its identity lives on the card, and RomM knows it as one device.
_Avoid_: card, SD card (as something separate from the Pocket)

**Computer**:
A machine running Pocket Sync with the Pocket's card attached. Any computer can sync the Pocket with no setup, because the RomM address and sign-in are on the card.
_Avoid_: host, desktop

### Pairing

**Pairing**:
Linking a Pocket to one user on one RomM server: a RomM user approves the Pocket on RomM's web page, and RomM gives back the Pocket's device and a sign-in for it. Pairing again with the same server and user gets the same device, while it exists, and a new sign-in.
_Avoid_: login, registration, linking

**Device**:
RomM's record of one Pocket for one RomM user, made when the Pocket pairs. Its ID is `romm_device_id` in `server.json`, and RomM picks it.
_Avoid_: client, registration

**Sign-in**:
What pairing gives the Pocket: a token, saved as `api_key` in `server.json`, that acts as the approving user, with the permissions they granted, on the Pocket's device only. It ends when it expires, is revoked, or its device is deleted.
_Avoid_: login, credentials, session

**Unpair**:
Undoing pairing: deleting the Pocket's device in RomM, which ends its sign-in, then removing the games and BIOS files RomM Sync put on the Pocket, its manifest and `server.json`. The Pocket keeps its ID and its saves.
_Avoid_: sign out, reset, forget

### What goes on the Pocket

**Game**:
One entry in the RomM library, made of one or more files. RomM's API calls it a "rom".
_Avoid_: ROM, rom, title

**System**:
A kind of console or handheld as RomM names it, such as `gba` or `tg16`. A game belongs to one.
_Avoid_: platform (the Pocket's word), console

**Platform**:
The Pocket's ID for a kind of game, such as `gba` or `pce`. A core plays it, and its games and saves live in `Assets/<platform>/` and `Saves/<platform>/`.
_Avoid_: system (RomM's word)

**Core**:
An emulator installed on the Pocket in `Cores/<author>.<core>/`, playing one or more platforms. Its `data.json` says which files it takes.
_Avoid_: emulator

**BIOS file**:
A file a core needs besides the game, such as a console's boot ROM, named by a fixed `filename` in the core's `data.json`. RomM keeps them as its systems' firmware.
_Avoid_: firmware (RomM's word, and Pocket Sync's word for the Pocket's own system software), BIOS on its own

**Instance JSON**:
A file a core comes with in `Assets/<platform>/<author>.<core>/`, one for each game it plays, naming the game's folder and the files to load from it. Neo Geo cores load every game through one, and name its save after it. The plugin only reads them.
_Avoid_: setup JSON, game JSON

**Darksoft set**:
A Neo Geo game as a folder of decrypted files with fixed names (`prom`, `srom`, `m1rom`, `vroma0`, `crom0`, sometimes `prom1`), the layout of Darksoft's packs and the one the Pocket's Neo Geo cores load. In RomM, a game made of several files, or a zip of them.
_Avoid_: romset, MAME set (a different format the cores can't load)

**Pocket collection**:
The one regular RomM collection a Pocket mirrors: the games in it are the games that belong on the Pocket. Games sent to the Pocket with Install on device are added to it.
_Avoid_: home collection, followed collections, device collection

**Install request**:
RomM's queued ask to put one game on one device, made with Install on device.
_Avoid_: install, push, send

**Claim**:
A Pocket taking its waiting install requests from RomM, so no other run handles them.
_Avoid_: fetch, accept

### Records

**Manifest**:
The record on the Pocket of every file the plugin put there, and the last-synced state of each save.
_Avoid_: index, database, state file

**Managed file**:
A file on the Pocket that the manifest records, at the path it records, in `Assets/`. The only kind of file the plugin replaces, renames or deletes, except a game's save: save sync replaces or deletes it at the game's save path once it's backed up, and it moves with the game when the game gets a new name.
_Avoid_: owned file, synced file

**Adopt**:
To record a file already on the Pocket, identical to RomM's copy, as a managed file without copying it again. Only Repair adopts.
_Avoid_: take over, import

**Repair**:
Sync now with checking turned on, from Settings' Server settings: it reads each game and BIOS file back from the Pocket, copies damaged ones again, adopts files identical to RomM's, and cleans up after syncs that were stopped partway.
_Avoid_: fix, verify, rescan, check (on its own)

### Saves

**Pocket save**:
A game's in-game save exactly as the Pocket's core wrote it. It belongs to one Pocket and is never shared with another Pocket.
_Avoid_: srm, save state (save states are Memories)

**Memory**:
A save state made on the Pocket, in its `Memories` folder. A core's Memory belongs to that core, and only it can load it. RomM calls its copy a state.
_Avoid_: save, snapshot, memory card (a Neo Geo save, and something else in RomM)

**System save**:
A save file every game of a system shares on the Pocket, such as Game.com's `gamecom.sav` or Neo Geo's `backup.bak`. One core writes it, and it belongs to one Pocket. The plugin only backs it up.
_Avoid_: shared save (carrying a game on with RomM's other clients), backup RAM, memory card

**RomM memory card**:
RomM's store for saves that belong to a user rather than to a game: a name, an emulator and versions, each a zip. The plugin backs a core's system saves up to one. Always named in full.
_Avoid_: memory card on its own (also a Neo Geo game's save), card (the SD card)

**Pocket channel**:
The RomM save channel that holds one game's saves from one Pocket and nothing else: on the RomM file the plugin copied, labelled after the Pocket's ID. A game whose RomM file changes gets a new one.
_Avoid_: Pocket slot, slot, autosave, save channel (unqualified)

**Snapshot**:
One version of a save in a Pocket channel, as RomM keeps it. The channel's newest is its current snapshot, and the manifest records the one the Pocket holds.
_Avoid_: version, save version

**Save conflict**:
A Pocket save and RomM's copy of it that have both changed since that Pocket last synced it. A deletion counts as a change.
_Avoid_: collision, mismatch
