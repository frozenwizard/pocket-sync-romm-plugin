//! Backing up Memories in a sync: which ones RomM doesn't have, which games they're of, and
//! uploading them. See Architecture.md, section 10.8.

use std::collections::{BTreeMap, HashMap};

use super::summary::MemoriesCount;
use super::{
    Copying, MEMORIES_PERMISSIONS, end_line, list_failed, log_section, names, request_error,
};
use crate::card::{
    Card, CoreMemories, MemoriesSetting, MemoryFile, UnlistedMemories, without_extension,
};
use crate::hash::{self, same_md5};
use crate::manifest::Manifest;
use crate::memories::{Fit, Header, ManifestGames, Stored, fit_in_romm, picture, search_term};
use crate::platforms;
use crate::pocket_sync::PocketSync;
use crate::romm::pairing::Permission;
use crate::romm::states::{self, State, Upload};
use crate::romm::{self, ListError};
use crate::ui::{self, Key, PluginMessage, Strings};

/// The permissions finding other games in RomM needs (Architecture §8).
const SEARCH_PERMISSIONS: &[Permission] = &[Permission::PlatformsRead, Permission::RomsRead];

/// A game's file as Memories name it, and the platforms it can be on (`Header::platforms`).
type Named = (String, Option<Vec<String>>);

/// A Memory to back up, with what its header says.
struct ToBackUp {
    file: MemoryFile,
    header: Header,
}

/// A game's Memories to back up.
struct OfGame {
    name: String,
    memories: Vec<ToBackUp>,
}

/// What became of a Memory's upload.
enum Uploaded {
    Done,
    /// It's backed up, but couldn't be labelled, for this reason.
    NotLabelled(String),
    /// RomM no longer has its game.
    GameGone,
    /// It isn't backed up, which this line says why.
    Failed(String),
}

/// Why no more Memories are backed up.
enum Stop {
    /// RomM rejects the sign-in, so the sync ends too.
    Rejected,
    /// Pairing didn't grant the permissions Memories need.
    NotAllowed,
}

/// Backs up the Memories on `card` that RomM at `copying` doesn't have (Architecture §10.8): those
/// `setting` says, of the games in `manifest` or of every game RomM has. Nothing on the card
/// changes, and what can't be backed up is logged and left for the next sync. Returns how many of
/// them RomM has now, or `None` when they aren't backed up. The error is the
/// question the sync ends with, when RomM rejects the sign-in.
pub fn back_up(
    strings: &Strings,
    card: &Card,
    copying: &Copying,
    manifest: &Manifest,
    setting: MemoriesSetting,
    pocket_sync: &mut impl PocketSync,
) -> Result<Option<MemoriesCount>, PluginMessage> {
    if setting == MemoriesSetting::Off {
        return Ok(None);
    }
    let CoreMemories { files, unlisted } = card.memories();
    if !files.is_empty() || !unlisted.is_empty() {
        log_section(strings, Key::SectionBackingUpMemories, pocket_sync);
    }
    for memories in &unlisted {
        log_unlisted(strings, memories, pocket_sync);
    }
    if files.is_empty() {
        return Ok(Some(MemoriesCount::default()));
    }
    let total = files.len();
    let counted = |uploaded: usize, in_romm: usize| {
        Some(MemoriesCount {
            uploaded,
            in_romm,
            not_backed_up: total - uploaded - in_romm,
        })
    };
    let host = copying.host;
    let count = total.to_string();
    let values = [("count", count.as_str()), ("host", host)];
    pocket_sync.log(&strings.fill(Key::ReadingStates, &values));
    let states = match states::states(pocket_sync, copying.base, copying.sign_in) {
        Ok(states) => states,
        Err(ListError::Request(error)) => {
            let reason = request_error(strings, host, error);
            pocket_sync.log(&ui::with_reason(strings, Key::StatesUnread, &[], &reason));
            return Ok(counted(0, 0));
        }
        Err(ListError::Rejected) => {
            stopped(strings, host, Stop::Rejected, pocket_sync)?;
            return Ok(counted(0, 0));
        }
        Err(ListError::NotAllowed) => {
            stopped(strings, host, Stop::NotAllowed, pocket_sync)?;
            return Ok(counted(0, 0));
        }
    };
    let mut backup = Backup {
        strings,
        card,
        copying,
        states,
        names_device: true,
        in_romm: 0,
        uploaded: 0,
    };
    let everything = setting == MemoriesSetting::Everything;
    let left_out = match backup.run(files, manifest, everything, pocket_sync) {
        Ok(left_out) => left_out,
        Err(stop) => {
            stopped(strings, host, stop, pocket_sync)?;
            return Ok(counted(backup.uploaded, backup.in_romm));
        }
    };
    if !left_out.is_empty() {
        log_left_out(strings, &left_out, pocket_sync);
    }
    if backup.in_romm > 0 {
        let count = backup.in_romm.to_string();
        pocket_sync.log(&strings.fill(Key::MemoriesInRomm, &[("count", &count)]));
    }
    Ok(counted(backup.uploaded, backup.in_romm))
}

/// Says which games' Memories were left out because the plugin didn't copy the games, with how many
/// each has.
fn log_left_out(
    strings: &Strings,
    left_out: &BTreeMap<String, usize>,
    pocket_sync: &mut impl PocketSync,
) {
    let games = left_out.iter().map(|(game, count)| {
        let values = [("game", game.as_str()), ("count", &count.to_string())];
        strings.fill(Key::MemoriesLeftOutGame, &values)
    });
    let games = games.collect::<Vec<_>>().join("\n");
    let count = left_out.values().sum::<usize>().to_string();
    let values = [
        ("count", count.as_str()),
        ("games", &games),
        ("everything", strings.get(Key::MemoriesEverything)),
    ];
    pocket_sync.log(&strings.fill(Key::MemoriesLeftOut, &values));
}

/// Says why no more Memories are backed up. The error is the question the sync ends with; without
/// one it goes on.
fn stopped(
    strings: &Strings,
    host: &str,
    stop: Stop,
    pocket_sync: &mut impl PocketSync,
) -> Result<(), PluginMessage> {
    match stop {
        Stop::Rejected => Err(list_failed(strings, host, ListError::Rejected, pocket_sync)),
        Stop::NotAllowed => {
            let needs = names(MEMORIES_PERMISSIONS);
            pocket_sync.log(&strings.fill(Key::MemoriesNotAllowed, &[("permissions", &needs)]));
            Ok(())
        }
    }
}

/// A sync's backup of Memories, under way.
struct Backup<'a> {
    strings: &'a Strings,
    card: &'a Card,
    copying: &'a Copying<'a>,
    /// The states RomM had when it started.
    states: Vec<State>,
    /// Whether uploads name the Pocket's device: until RomM refuses that.
    names_device: bool,
    /// How many Memories RomM had already.
    in_romm: usize,
    /// How many it uploaded.
    uploaded: usize,
}

impl Backup<'_> {
    /// Backs up those of `files` RomM doesn't have. Without `everything`, returns the games whose
    /// Memories were left out because the manifest doesn't have them, by name, with how many each
    /// has.
    fn run(
        &mut self,
        files: Vec<MemoryFile>,
        manifest: &Manifest,
        everything: bool,
        pocket_sync: &mut impl PocketSync,
    ) -> Result<BTreeMap<String, usize>, Stop> {
        let on_pocket = ManifestGames::new(manifest);
        let is_on_card = |state: &State| files.iter().any(|file| file.name == state.file_name);
        // Otherwise no Memory needs its bytes compared, which means reading it whole.
        let may_be_renamed = !self.states.iter().all(is_on_card);
        let mut core_platforms = HashMap::new();
        let mut games: BTreeMap<u64, OfGame> = BTreeMap::new();
        let mut others: BTreeMap<Named, Vec<ToBackUp>> = BTreeMap::new();
        for file in files {
            if self.has(|state| state.file_name == file.name, pocket_sync)?
                || may_be_renamed && self.has_bytes_of(&file, pocket_sync)?
            {
                self.in_romm += 1;
                continue;
            }
            let Some(header) = self.header(&file, pocket_sync) else {
                continue;
            };
            // A core that can't be read is logged when the sync reads them all, and the header
            // says the platform then.
            let platforms = core_platforms
                .entry(file.core.clone())
                .or_insert_with(|| self.card.core_platforms(&file.core).ok().flatten());
            let platforms = header.platforms(platforms.clone());
            let memory = ToBackUp { file, header };
            match on_pocket.fit(&memory.header.game_file, platforms.as_deref()) {
                Fit::One(id) => {
                    let name = manifest.game(id).map(|game| game.name.as_str());
                    add(&mut games, id, name.unwrap_or_default(), [memory]);
                }
                Fit::None | Fit::Several => {
                    let named = (memory.header.game_file.clone(), platforms);
                    others.entry(named).or_default().push(memory);
                }
            }
        }
        if everything && !others.is_empty() {
            let count = others.len().to_string();
            let line = self
                .strings
                .fill(Key::LookingForGames, &[("count", &count)]);
            pocket_sync.log(&line);
        }
        let mut left_out = BTreeMap::new();
        let mut systems = None;
        for ((game_file, platforms), memories) in others {
            let count = memories.len();
            if on_pocket.fit(&game_file, platforms.as_deref()) == Fit::Several {
                self.log_left(Key::MemoriesFitSeveral, &game_file, count, pocket_sync);
            } else if !everything {
                let game = without_extension(&game_file).to_string();
                *left_out.entry(game).or_default() += count;
            } else {
                let platforms = platforms.as_deref();
                match self.find_in_romm(&game_file, platforms, &mut systems, pocket_sync) {
                    Ok(Found::One(id, name)) => add(&mut games, id, &name, memories),
                    Ok(Found::Several) => {
                        self.log_left(Key::MemoriesFitSeveral, &game_file, count, pocket_sync);
                    }
                    Ok(Found::None) => {
                        self.log_left(Key::MemoriesGameNotFound, &game_file, count, pocket_sync);
                    }
                    Err(ListError::Rejected) => return Err(Stop::Rejected),
                    Err(error) => {
                        let reason = self.list_error(error, SEARCH_PERMISSIONS);
                        let count = count.to_string();
                        let game = without_extension(&game_file);
                        let values = [("game", game), ("count", &count)];
                        let key = Key::MemoriesNotSearched;
                        pocket_sync.log(&ui::with_reason(self.strings, key, &values, &reason));
                    }
                }
            }
        }
        for (id, game) in games {
            self.back_up_game(id, game, pocket_sync)?;
        }
        Ok(left_out)
    }

    /// Whether RomM has the state `is_it` finds, file and all.
    fn has(
        &self,
        is_it: impl Fn(&State) -> bool,
        pocket_sync: &mut impl PocketSync,
    ) -> Result<bool, Stop> {
        let state_id = match Stored::of(&self.states, is_it) {
            Stored::Yes => return Ok(true),
            Stored::No => return Ok(false),
            Stored::Lost(state_id) => state_id,
        };
        let Copying { base, sign_in, .. } = self.copying;
        match states::is_stored(pocket_sync, base, sign_in, state_id) {
            Ok(stored) => Ok(stored),
            Err(ListError::Rejected) => Err(Stop::Rejected),
            // Uploading it says what's wrong.
            Err(_) => Ok(false),
        }
    }

    /// Whether RomM has a state with the bytes of `file`, as when it was renamed there.
    fn has_bytes_of(
        &self,
        file: &MemoryFile,
        pocket_sync: &mut impl PocketSync,
    ) -> Result<bool, Stop> {
        // One that can't be read is read again to upload it, and the log then says why it can't be.
        let Ok(contents) = self.card.memory_contents(file) else {
            return Ok(false);
        };
        let md5 = hash::md5(&contents);
        let same = |romms: &String| same_md5(romms, &md5);
        self.has(
            |state| state.content_hash.as_ref().is_some_and(same),
            pocket_sync,
        )
    }

    /// What `file`'s header says, or `None` once the log says why it can't be read.
    fn header(&self, file: &MemoryFile, pocket_sync: &mut impl PocketSync) -> Option<Header> {
        let path = file.path();
        let bytes = match self.card.memory_header(file) {
            Ok(bytes) => bytes,
            Err(error) => {
                super::log_file_error(
                    self.strings,
                    Key::MemoryUnread,
                    &[("path", &path)],
                    &error,
                    pocket_sync,
                );
                return None;
            }
        };
        let header = Header::parse(&bytes);
        if header.is_none() {
            pocket_sync.log(
                &self
                    .strings
                    .fill(Key::MemoryNamesNoGame, &[("path", &path)]),
            );
        }
        header
    }

    /// The game in RomM that Memories of `game_file` on `platforms` are of. `systems` keeps RomM's
    /// systems once they're read.
    fn find_in_romm(
        &self,
        game_file: &str,
        platforms: Option<&[String]>,
        systems: &mut Option<Vec<romm::System>>,
        pocket_sync: &mut impl PocketSync,
    ) -> Result<Found, ListError> {
        let Copying { base, sign_in, .. } = self.copying;
        let systems = match systems {
            Some(systems) => systems,
            None => systems.insert(romm::systems(pocket_sync, base, sign_in)?),
        };
        let playable = |system: &&romm::System| platforms::may_play(platforms, &system.slug);
        let ids: Vec<u64> = systems.iter().filter(playable).map(|s| s.id).collect();
        if ids.is_empty() {
            return Ok(Found::None);
        }
        let term = search_term(game_file);
        let mut games = romm::search_games(pocket_sync, base, sign_in, &ids, &term)?;
        // `_` may stand for a character the card can't hold, which the name in RomM still has.
        if term.contains('_') && fit_in_romm(game_file, &games) == Fit::None {
            let term = term.replace('_', " ");
            games = romm::search_games(pocket_sync, base, sign_in, &ids, &term)?;
        }
        Ok(match fit_in_romm(game_file, &games) {
            Fit::None => Found::None,
            Fit::Several => Found::Several,
            Fit::One(id) => {
                let game = games.iter().find(|game| game.id == id);
                Found::One(id, game.map(romm::Game::log_name).unwrap_or_default())
            }
        })
    }

    /// Uploads `game`'s Memories to the states of RomM's game `id`, on one log line and one for each
    /// problem.
    fn back_up_game(
        &mut self,
        id: u64,
        game: OfGame,
        pocket_sync: &mut impl PocketSync,
    ) -> Result<(), Stop> {
        let strings = self.strings;
        let OfGame { name, memories } = game;
        let name = ("game", name.as_str());
        let count = memories.len().to_string();
        pocket_sync.write(&strings.fill(Key::BackingUpMemories, &[name, ("count", &count)]));
        let mut done = 0;
        let mut game_gone = false;
        let mut stopped = None;
        let mut failed = Vec::new();
        let mut not_labelled = Vec::new();
        for memory in &memories {
            match self.upload(id, memory, pocket_sync) {
                Ok(Uploaded::Done) => done += 1,
                Ok(Uploaded::NotLabelled(reason)) => {
                    done += 1;
                    not_labelled.push(reason);
                }
                Ok(Uploaded::GameGone) => {
                    game_gone = true;
                    break;
                }
                Ok(Uploaded::Failed(line)) => failed.push(line),
                Err(stop) => {
                    stopped = Some(stop);
                    break;
                }
            }
        }
        self.uploaded += done;
        end_line(strings, done == memories.len(), pocket_sync);
        for line in &failed {
            pocket_sync.log(line);
        }
        if game_gone {
            let left = (memories.len() - done - failed.len()).to_string();
            pocket_sync.log(&strings.fill(Key::MemoriesGameNotFound, &[name, ("count", &left)]));
        } else if stopped.is_none() && done < memories.len() {
            let done = done.to_string();
            let values = [name, ("done", &done), ("count", &count)];
            pocket_sync.log(&strings.fill(Key::MemoriesPartlyBackedUp, &values));
        }
        if let Some(reason) = not_labelled.first() {
            let count = not_labelled.len().to_string();
            let values = [name, ("count", &count), ("label", states::LABEL)];
            let line = ui::with_reason(strings, Key::MemoriesNotLabelled, &values, reason);
            pocket_sync.log(&line);
        }
        stopped.map_or(Ok(()), Err)
    }

    /// Uploads `memory` to the states of RomM's game `game_id`, and labels it unless its state
    /// already has labels, which labelling would replace.
    fn upload(
        &mut self,
        game_id: u64,
        memory: &ToBackUp,
        pocket_sync: &mut impl PocketSync,
    ) -> Result<Uploaded, Stop> {
        let Copying { base, sign_in, .. } = self.copying;
        let path = memory.file.path();
        let values = [("path", path.as_str())];
        let contents = match self.card.memory_contents(&memory.file) {
            Ok(contents) => contents,
            Err(error) => {
                let reason = ui::file_error(self.strings, &error);
                let line = ui::with_reason(self.strings, Key::MemoryUnread, &values, &reason);
                return Ok(Uploaded::Failed(line));
            }
        };
        let picture = picture::png(&contents);
        let mut upload = Upload {
            game_id,
            file_name: &memory.file.name,
            contents: &contents,
            picture: picture.as_deref(),
            core: &memory.header.core,
            core_version: &memory.header.core_version,
            names_device: self.names_device,
        };
        let mut sent = states::upload(pocket_sync, base, sign_in, &upload);
        if sent == Err(ListError::NotAllowed) && self.names_device {
            // Perhaps only naming the device isn't allowed.
            self.names_device = false;
            upload.names_device = false;
            sent = states::upload(pocket_sync, base, sign_in, &upload);
        }
        let state = match sent {
            Ok(Some(state)) => state,
            Ok(None) => return Ok(Uploaded::GameGone),
            Err(ListError::Rejected) => return Err(Stop::Rejected),
            Err(ListError::NotAllowed) => return Err(Stop::NotAllowed),
            Err(error) => {
                let reason = self.list_error(error, MEMORIES_PERMISSIONS);
                let line = ui::with_reason(self.strings, Key::MemoryNotUploaded, &values, &reason);
                return Ok(Uploaded::Failed(line));
            }
        };
        if state.labels.is_some_and(|labels| !labels.is_empty()) {
            return Ok(Uploaded::Done);
        }
        match states::label(pocket_sync, base, sign_in, state.id) {
            Ok(()) => Ok(Uploaded::Done),
            Err(ListError::Rejected) => Err(Stop::Rejected),
            Err(error) => Ok(Uploaded::NotLabelled(
                self.list_error(error, MEMORIES_PERMISSIONS),
            )),
        }
    }

    /// Why a request that needs `permissions` failed, for another line's `{reason}`.
    fn list_error(&self, error: ListError, permissions: &[Permission]) -> String {
        match error {
            ListError::Request(error) => request_error(self.strings, self.copying.host, error),
            ListError::Rejected | ListError::NotAllowed => {
                let needs = names(permissions);
                self.strings
                    .fill(Key::PermissionNeeded, &[("permissions", &needs)])
            }
        }
    }

    /// Logs `key`'s line saying why the `count` Memories of `game_file` aren't backed up.
    fn log_left(&self, key: Key, game_file: &str, count: usize, pocket_sync: &mut impl PocketSync) {
        let game = without_extension(game_file);
        let values = [("game", game), ("count", &count.to_string())];
        pocket_sync.log(&self.strings.fill(key, &values));
    }
}

/// The game in RomM that Memories are of.
enum Found {
    None,
    /// The one with this ID, and its name for the log.
    One(u64, String),
    Several,
}

/// Adds `memories` to those of game `id`, called `name`.
fn add(
    games: &mut BTreeMap<u64, OfGame>,
    id: u64,
    name: &str,
    memories: impl IntoIterator<Item = ToBackUp>,
) {
    let game = games.entry(id).or_insert_with(|| OfGame {
        name: name.into(),
        memories: Vec::new(),
    });
    game.memories.extend(memories);
}

/// Says why `memories` were left out.
fn log_unlisted(strings: &Strings, memories: &UnlistedMemories, pocket_sync: &mut impl PocketSync) {
    match memories {
        UnlistedMemories::Path { path, error } => {
            let values = [("path", path.as_str())];
            super::log_file_error(strings, Key::MemoriesUnlisted, &values, error, pocket_sync);
        }
        UnlistedMemories::Name(name) => {
            pocket_sync.log(&strings.fill(Key::MemoryNameNotText, &[("name", name)]));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use extism_pdk::json::{Value, json};
    use tempfile::TempDir;

    use super::*;
    use crate::card::test_card;
    use crate::manifest::{FileRecord, GameRecord, Source};
    use crate::memories::test_header;
    use crate::pocket_sync::FakePocketSync;
    use crate::romm::states::test_state_json;
    use crate::romm::{RequestError, test_sign_in};

    const HOST: &str = "https://romm.example.com";
    const CORE: &str = "Spiritualized.GBA";
    const GAME: &str = "Metroid Fusion (USA).gba";
    const FIRST: &str = "20230818_235949_USR_00000000_Metroid Fusion (USA).sta";
    const SECOND: &str = "20230819_101500_USR_00000000_Metroid Fusion (USA).sta";

    fn english() -> Strings {
        Strings::new("en-US")
    }

    /// The Memory `name` holds: its bytes differ by its name.
    fn contents(game_file: &str, name: &str) -> Vec<u8> {
        let header = test_header(CORE, "1.3.0", game_file.as_bytes());
        [header.as_slice(), name.as_bytes()].concat()
    }

    /// A card with the Memories `names` of `game_file`, whose core plays Game Boy Advance.
    fn card_with(game_file: &str, names: &[&str]) -> TempDir {
        let root = test_card();
        let core = json!({"core": {"metadata": {"platform_ids": ["gba"]}}});
        let core_file = root.path().join(format!("Cores/{CORE}/core.json"));
        crate::card::test_json::write(&core_file, &core);
        let folder = root.path().join("Memories/Save States").join(CORE);
        fs::create_dir_all(&folder).unwrap();
        for name in names {
            fs::write(folder.join(name), contents(game_file, name)).unwrap();
        }
        root
    }

    /// A manifest with Metroid Fusion, RomM's game 101.
    fn manifest() -> Manifest {
        let file = FileRecord {
            path: format!("Assets/gba/common/{GAME}"),
            size: 1,
            md5: String::new(),
            romm_file_id: 1,
            romm_file_name: GAME.into(),
            romm_file_size: 1,
            romm_file_md5: None,
            source: Source::File,
        };
        let game = GameRecord::new("Metroid Fusion".into(), "gba".into(), vec![file], "".into());
        let mut manifest = Manifest::new("c1a2");
        manifest.record(101, game);
        manifest
    }

    fn url(path: &str) -> String {
        format!("{HOST}/api/{path}")
    }

    fn upload_url(game_id: u64, device: &str) -> String {
        let query = "emulator=analogue-pocket&core=Spiritualized.GBA&core_version=1.3.0";
        url(&format!("states?rom_id={game_id}&{query}{device}"))
    }

    const SYNCED: MemoriesSetting = MemoriesSetting::SyncedGames;
    const ALL: MemoriesSetting = MemoriesSetting::Everything;

    const FROM_DEVICE: &str = "&device_id=c1a2";

    /// RomM holding `states`, and taking and labelling Memories of game 101 as state 7.
    fn romm(states: &[Value]) -> FakePocketSync {
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", &url("states"), 200, Value::from(states).to_string());
        let taken = test_state_json(7, FIRST, "").to_string();
        pocket_sync.respond("POST", &upload_url(101, FROM_DEVICE), 200, taken);
        pocket_sync.respond("PUT", &url("states/7/labels"), 200, "{}");
        pocket_sync
    }

    /// Backs up the Memories on `root` to `pocket_sync`'s RomM.
    fn backed_up(
        root: &TempDir,
        setting: MemoriesSetting,
        pocket_sync: &mut FakePocketSync,
    ) -> Result<(), PluginMessage> {
        let base = romm::base_url(HOST).unwrap();
        let copying = Copying {
            host: HOST,
            base: &base,
            sign_in: &test_sign_in("rmm_x"),
        };
        let card = Card::new(root.path());
        back_up(
            &english(),
            &card,
            &copying,
            &manifest(),
            setting,
            pocket_sync,
        )
        .map(drop)
    }

    /// What was sent to RomM, as each request's method and path, without its query.
    fn sent(pocket_sync: &FakePocketSync) -> Vec<String> {
        let path = |url: &str| {
            let path = url.strip_prefix(HOST).unwrap().split('?').next();
            path.unwrap().to_string()
        };
        let requests = pocket_sync.sent.iter();
        requests
            .map(|request| format!("{} {}", request.method, path(&request.url)))
            .collect()
    }

    fn assert_logged(pocket_sync: &FakePocketSync, key: Key, values: &[(&str, &str)]) {
        let line = english().fill(key, values);
        let lines = &pocket_sync.lines;
        assert!(
            lines.iter().any(|logged| logged.starts_with(&line)),
            "{line}\nin {lines:#?}"
        );
    }

    /// Checks that the log says `count` Memories were left out, of `games`, each with how many it
    /// has, and how to include them.
    fn assert_left_out(pocket_sync: &FakePocketSync, count: usize, games: &[&str]) {
        let mut expected = vec![format!(
            "⏭️ Memories skipped: {count}. RomM Sync didn't copy these games to this Pocket:"
        )];
        expected.extend(games.iter().map(|game| format!("    {game}")));
        expected.push(
            "To include them, add the games to RomM if they aren't there, and choose \"Back up \
             everything\" in Settings."
                .to_string(),
        );
        let log = pocket_sync.lines.join("\n");
        assert!(log.contains(&expected.join("\n")), "{log}");
    }

    const FUSION: (&str, &str) = ("game", "Metroid Fusion");

    #[test]
    fn a_memory_romm_doesnt_have_is_uploaded_to_its_game_and_labelled() {
        let root = card_with(GAME, &[FIRST]);
        let mut romm = romm(&[]);

        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));

        let expected = [
            "GET /api/states",
            "POST /api/states",
            "PUT /api/states/7/labels",
        ];
        assert_eq!(sent(&romm), expected);
        assert_eq!(romm.sent[1].form_part("stateFile"), contents(GAME, FIRST));
        let line = english().fill(Key::BackingUpMemories, &[FUSION, ("count", "1")]);
        assert_eq!(romm.lines.last(), Some(&format!("{line} ✅")));
    }

    #[test]
    fn a_memory_in_romm_by_name_or_by_its_bytes_isnt_uploaded() {
        let root = card_with(GAME, &[FIRST, SECOND]);
        let md5 = hash::md5(&contents(GAME, SECOND)).to_uppercase();
        let states = [
            test_state_json(1, FIRST, "another"),
            test_state_json(2, "before the last boss.sta", &md5),
            test_state_json(3, "of another Pocket.sta", "different"),
        ];
        let mut romm = romm(&states);

        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));

        assert_eq!(sent(&romm), ["GET /api/states"]);
        assert_logged(&romm, Key::MemoriesInRomm, &[("count", "2")]);
    }

    #[test]
    fn a_memory_whose_file_romm_noted_as_gone_is_uploaded_only_while_it_is() {
        let root = card_with(GAME, &[FIRST]);
        let mut state = test_state_json(3, FIRST, "");
        state["missing_from_fs"] = json!(true);

        let mut gone = romm(&[state.clone()]);
        gone.respond("GET", &url("states/3/content"), 404, "");
        assert_eq!(backed_up(&root, SYNCED, &mut gone), Ok(()));
        assert!(sent(&gone).contains(&"POST /api/states".into()));

        let mut back = romm(&[state]);
        back.respond("GET", &url("states/3/content"), 200, "memory");
        assert_eq!(backed_up(&root, SYNCED, &mut back), Ok(()));
        assert!(!sent(&back).contains(&"POST /api/states".into()));
    }

    #[test]
    fn a_state_that_has_labels_keeps_them() {
        let root = card_with(GAME, &[FIRST]);
        let mut romm = romm(&[]);
        let mut taken = test_state_json(7, FIRST, "");
        taken["labels"] = json!(["Before the boss"]);
        romm.respond_instead(
            "POST",
            &upload_url(101, FROM_DEVICE),
            200,
            taken.to_string(),
        );

        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));

        assert_eq!(sent(&romm), ["GET /api/states", "POST /api/states"]);
    }

    /// RomM with Kirby's Memories' game as `games`, on the systems it's asked for.
    fn romm_finding(games: &Value) -> FakePocketSync {
        let mut pocket_sync = romm(&[]);
        let systems = json!([
            {"id": 4, "slug": "gba"}, {"id": 5, "slug": "gb"}, {"id": 6, "slug": "arcade"}]);
        pocket_sync.respond("GET", &url("platforms"), 200, systems.to_string());
        let page = json!({ "items": games }).to_string();
        pocket_sync.respond("GET", &search_url("Kirby"), 200, page);
        let taken = test_state_json(7, FIRST, "").to_string();
        pocket_sync.respond("POST", &upload_url(202, FROM_DEVICE), 200, taken);
        pocket_sync
    }

    fn search_url(term: &str) -> String {
        url(&format!(
            "roms?platform_ids=4&search_term={term}&with_files=true&with_provider_metadata=false\
             &with_char_index=false&with_filter_values=false&with_rom_id_index=false&order_by=id\
             &order_dir=asc&limit=200&offset=0"
        ))
    }

    fn kirby(id: u64) -> Value {
        json!({
            "id": id, "name": "Kirby", "platform_slug": "gba", "is_physical": false,
            "missing_from_fs": false, "files": [{"id": 1, "file_name": "Kirby (USA).zip",
            "file_size_bytes": 1, "category": "game", "archive_members": null}]})
    }

    #[test]
    fn a_game_the_plugin_didnt_copy_is_left_out_or_found_in_romm() {
        let root = card_with("Kirby (USA).gba", &[FIRST, SECOND]);
        let mut romm = romm_finding(&json!([kirby(202)]));
        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));
        assert_left_out(&romm, 2, &["Kirby (USA): 2"]);
        assert_eq!(sent(&romm), ["GET /api/states"]);

        let mut romm = romm_finding(&json!([kirby(202)]));
        assert_eq!(backed_up(&root, ALL, &mut romm), Ok(()));
        let game = ("game", "Kirby");
        assert_logged(&romm, Key::BackingUpMemories, &[game, ("count", "2")]);
        let searches = sent(&romm)
            .iter()
            .filter(|sent| sent.ends_with("/roms"))
            .count();
        assert_eq!(searches, 1);
    }

    #[test]
    fn a_game_that_isnt_in_romm_or_is_there_twice_is_skipped() {
        let root = card_with("Kirby (USA).gba", &[FIRST, SECOND]);
        let values = [("game", "Kirby (USA)"), ("count", "2")];
        let mut romm = romm_finding(&json!([]));
        assert_eq!(backed_up(&root, ALL, &mut romm), Ok(()));
        assert_logged(&romm, Key::MemoriesGameNotFound, &values);

        let mut romm = romm_finding(&json!([kirby(202), kirby(203)]));
        assert_eq!(backed_up(&root, ALL, &mut romm), Ok(()));
        assert_logged(&romm, Key::MemoriesFitSeveral, &values);
    }

    #[test]
    fn a_game_whose_name_the_card_cant_hold_is_found_in_romm() {
        let root = card_with("Q_bert (USA).gba", &[FIRST]);
        let mut romm = romm_finding(&json!([]));
        let mut game = kirby(202);
        game["name"] = json!("Q*bert");
        game["files"][0]["file_name"] = json!("Q*bert (USA).gba");
        romm.respond("GET", &search_url("Q_bert"), 200, r#"{"items": []}"#);
        let found = json!({ "items": [game] }).to_string();
        romm.respond("GET", &search_url("Q+bert"), 200, found);
        assert_eq!(backed_up(&root, ALL, &mut romm), Ok(()));
        assert_logged(
            &romm,
            Key::BackingUpMemories,
            &[("game", "Q*bert"), ("count", "1")],
        );
    }

    #[test]
    fn a_failed_search_leaves_its_memories_for_the_next_sync() {
        let root = card_with("Kirby (USA).gba", &[FIRST]);
        let mut romm = romm_finding(&json!([]));
        romm.respond_instead("GET", &search_url("Kirby"), 500, "");
        assert_eq!(backed_up(&root, ALL, &mut romm), Ok(()));
        let reason = request_error(&english(), HOST, RequestError::Unexpected(500));
        let values = [("game", "Kirby (USA)"), ("count", "1"), ("reason", &reason)];
        assert_logged(&romm, Key::MemoriesNotSearched, &values);
    }

    #[test]
    fn the_rest_of_a_games_memories_are_skipped_once_romm_no_longer_has_it() {
        let root = card_with(GAME, &[FIRST, SECOND]);
        let mut romm = romm(&[]);
        romm.respond_instead("POST", &upload_url(101, FROM_DEVICE), 404, "");

        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));

        assert_eq!(sent(&romm), ["GET /api/states", "POST /api/states"]);
        let line = english().fill(Key::MemoriesGameNotFound, &[FUSION, ("count", "2")]);
        assert_eq!(romm.lines.last(), Some(&line));
    }

    #[test]
    fn a_memory_that_cant_be_uploaded_is_logged_and_the_rest_go_on() {
        let root = card_with(GAME, &[FIRST, SECOND]);
        let mut romm = romm(&[]);
        let post = upload_url(101, FROM_DEVICE);
        romm.respond_instead("POST", &post, 500, "");
        romm.respond(
            "POST",
            &post,
            200,
            test_state_json(7, SECOND, "").to_string(),
        );

        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));

        let reason = request_error(&english(), HOST, RequestError::Unexpected(500));
        let path = format!("Memories/Save States/{CORE}/{FIRST}");
        let values = [("path", path.as_str()), ("reason", &reason)];
        assert_logged(&romm, Key::MemoryNotUploaded, &values);
        let values = [FUSION, ("done", "1"), ("count", "2")];
        assert_logged(&romm, Key::MemoriesPartlyBackedUp, &values);
    }

    #[test]
    fn a_memory_that_cant_be_labelled_is_still_backed_up() {
        let root = card_with(GAME, &[FIRST]);
        let mut romm = romm(&[]);
        romm.respond_instead("PUT", &url("states/7/labels"), 500, "");

        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));

        let line = english().fill(Key::BackingUpMemories, &[FUSION, ("count", "1")]);
        assert!(romm.lines.contains(&format!("{line} ✅")));
        let label = ("label", "Analogue Pocket");
        assert_logged(
            &romm,
            Key::MemoriesNotLabelled,
            &[
                FUSION,
                ("count", "1"),
                label,
                (
                    "reason",
                    &request_error(&english(), HOST, RequestError::Unexpected(500)),
                ),
            ],
        );
    }

    #[test]
    fn without_permission_for_devices_memories_are_uploaded_without_the_pockets() {
        let root = card_with(GAME, &[FIRST, SECOND]);
        let mut romm = romm(&[]);
        romm.respond_instead("POST", &upload_url(101, FROM_DEVICE), 403, "");
        let taken = test_state_json(7, FIRST, "").to_string();
        romm.respond("POST", &upload_url(101, ""), 200, taken);

        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));

        let uploads = sent(&romm)
            .iter()
            .filter(|sent| *sent == "POST /api/states")
            .count();
        assert_eq!(uploads, 3);
        let line = english().fill(Key::BackingUpMemories, &[FUSION, ("count", "2")]);
        assert!(romm.lines.contains(&format!("{line} ✅")));
    }

    #[test]
    fn without_permission_for_memories_none_are_backed_up() {
        let root = card_with(GAME, &[FIRST, SECOND]);
        let needs = ("permissions", "assets.read, assets.write");
        let mut unread = romm(&[]);
        unread.respond_instead("GET", &url("states"), 403, "");
        assert_eq!(backed_up(&root, SYNCED, &mut unread), Ok(()));
        assert_logged(&unread, Key::MemoriesNotAllowed, &[needs]);

        let mut refused = romm(&[]);
        for device in [FROM_DEVICE, ""] {
            refused.respond_instead("POST", &upload_url(101, device), 403, "");
        }
        assert_eq!(backed_up(&root, SYNCED, &mut refused), Ok(()));
        assert_eq!(sent(&refused).len(), 3);
        assert_logged(&refused, Key::MemoriesNotAllowed, &[needs]);
    }

    #[test]
    fn the_games_left_out_are_listed_by_name_with_how_many_memories_each_has() {
        let root = card_with("Kirby (USA).gba", &[FIRST, SECOND]);
        let folder = root.path().join("Memories/Save States").join(CORE);
        let (name, game_file) = (
            "20230901_120000_USR_00000000_Doom (USA).sta",
            "Doom (USA).gba",
        );
        fs::write(folder.join(name), contents(game_file, name)).unwrap();
        let mut romm = romm(&[]);
        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));
        assert_left_out(&romm, 3, &["Doom (USA): 1", "Kirby (USA): 2"]);
    }

    #[test]
    fn a_renamed_memory_of_another_game_isnt_left_out() {
        let root = card_with("Kirby (USA).gba", &[FIRST, SECOND]);
        let md5 = hash::md5(&contents("Kirby (USA).gba", SECOND));
        let mut romm = romm(&[test_state_json(2, "renamed.sta", &md5)]);
        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));
        assert_left_out(&romm, 1, &["Kirby (USA): 1"]);
    }

    #[test]
    fn what_failed_before_romm_refused_is_still_logged() {
        let root = card_with(GAME, &[FIRST, SECOND]);
        let mut romm = romm(&[]);
        let post = upload_url(101, FROM_DEVICE);
        romm.respond_instead("POST", &post, 500, "");
        romm.respond("POST", &post, 401, "");

        assert!(backed_up(&root, SYNCED, &mut romm).is_err());

        let reason = request_error(&english(), HOST, RequestError::Unexpected(500));
        let path = format!("Memories/Save States/{CORE}/{FIRST}");
        let values = [("path", path.as_str()), ("reason", &reason)];
        assert_logged(&romm, Key::MemoryNotUploaded, &values);
    }

    #[test]
    fn a_rejected_sign_in_ends_the_sync() {
        let root = card_with(GAME, &[FIRST]);
        for (method, url) in [
            ("GET", url("states")),
            ("POST", upload_url(101, FROM_DEVICE)),
        ] {
            let mut romm = romm(&[]);
            romm.respond_instead(method, &url, 401, "");
            assert!(backed_up(&root, SYNCED, &mut romm).is_err());
        }
    }

    #[test]
    fn when_romms_states_cant_be_read_nothing_is_uploaded() {
        let root = card_with(GAME, &[FIRST]);
        let mut romm = romm(&[]);
        romm.respond_instead("GET", &url("states"), 500, "");
        assert_eq!(backed_up(&root, SYNCED, &mut romm), Ok(()));
        assert_eq!(sent(&romm), ["GET /api/states"]);
        let reason = request_error(&english(), HOST, RequestError::Unexpected(500));
        assert_logged(&romm, Key::StatesUnread, &[("reason", &reason)]);
    }

    #[test]
    fn a_memory_that_names_no_game_is_skipped() {
        let root = card_with("", &[FIRST]);
        let mut romm = romm(&[]);
        assert_eq!(backed_up(&root, ALL, &mut romm), Ok(()));
        assert_eq!(sent(&romm), ["GET /api/states"]);
        let path = format!("Memories/Save States/{CORE}/{FIRST}");
        assert_logged(&romm, Key::MemoryNamesNoGame, &[("path", &path)]);
    }

    #[test]
    fn memories_not_backed_up_arent_read() {
        let mut romm = romm(&[]);
        let root = card_with(GAME, &[FIRST]);
        assert_eq!(backed_up(&root, MemoriesSetting::Off, &mut romm), Ok(()));
        assert!(romm.sent.is_empty() && romm.lines.is_empty());
    }

    #[test]
    fn a_card_without_memories_asks_romm_for_nothing() {
        let mut romm = romm(&[]);
        assert_eq!(backed_up(&card_with(GAME, &[]), ALL, &mut romm), Ok(()));
        assert!(romm.sent.is_empty() && romm.lines.is_empty());
    }
}
