# Cores

RomM Sync copies a game when the Pocket has a core for its system. It skips the rest, unless [**Games without a core**](Installation.md#sync-settings) is set to **Copy anyway**. [Architecture §9.1](developer/Architecture.md#91-systems) lists the systems it knows.

Most systems need nothing else. Neo Geo does.

## Neo Geo

- **Core:** only [Mazamars312's Neo Geo core](https://github.com/Mazamars312/Analogue_Pocket_Neogeo), `Mazamars312.NeoGeo`, is supported. Install it in Pocket Sync first.
- **Games** have to be in Darksoft's format, each a folder or a zip holding files such as `prom`, `crom0` and `srom`. These are skipped:
  - MAME sets.
  - A zip whose contents RomM didn't list, unless [**Zips RomM didn't list**](Installation.md#sync-settings) is set to **Look inside**.
  - A game the core has no instance JSON for: that's the file, which comes with the core, that tells it how to load the game.
- **BIOS files** usually come out of `neogeo.zip`. Upload it to the firmware of the RomM system your Darksoft games are in. If RomM's firmware has them as separate files, those are used first.
- **Saves:** each game's memory card save syncs. For a game in a folder, RomM needs a hash of its `prom` file to tell its save from other games', so without one the save isn't synced, and the log says so.
- **`backup.bak`**, which every game shares, is a [system save](Saves.md#system-saves), so it's backed up but never brought back. Games only use it in MVS mode, so it doesn't change while **MVS/AES** is off in the core's settings.
- **The Pocket's list of games** shows every game the core knows, not only those on the card. The list comes from the core's own files, which the plugin never changes.
