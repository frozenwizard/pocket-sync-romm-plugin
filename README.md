# RomM Sync

A [Pocket Sync](https://github.com/neil-morrison44/pocket-sync) plugin that syncs games and saves between a [RomM](https://github.com/rommapp/romm) library and an Analogue Pocket.

- **Games** in one RomM collection, copied to the Pocket for the cores installed on it, updated or renamed as RomM's copies change, and removed, after asking, when they leave the collection.
- **BIOS files** those games need, from RomM's firmware.
- **Saves**, synced both ways.
- **System saves**, the save files that every game of a system shares, such as Neo Geo's `backup.bak`, backed up to RomM.
- **Memories**, the save states you make on the Pocket, backed up to RomM when you turn it on.

## Install

You need **RomM 5.5 or newer**. In Pocket Sync, choose **Plugins → Add Plugin via URL** and enter `https://github.com/frozenwizard/pocket-sync-romm-plugin`. Then press play on RomM Sync and answer its questions. [Installation and settings](docs/Installation.md) has every step.

## Docs

| Page | What's in it |
|---|---|
| [Installation and settings](docs/Installation.md) | Setting up, every setting and its options, and what the plugin can access |
| [Saves](docs/Saves.md) | Game saves, system saves and Memories, and [putting a system save back](docs/Saves.md#putting-a-system-save-back) |
| [Cores](docs/Cores.md) | Which cores games are copied for, and how Neo Geo differs |
| [Architecture](docs/developer/Architecture.md) | The design |
| [Contributing](CONTRIBUTING.md) | Building, testing and releasing the plugin |
