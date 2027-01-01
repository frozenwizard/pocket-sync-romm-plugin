//! The messages exchanged with Pocket Sync, and the questions in them.

mod problems;
mod strings;

use extism_pdk::{FromBytes, Json, ToBytes};
pub use problems::{backup_problem, file_error, staging_problem};

use crate::card::{MemoriesSetting, Setting, SystemSavesSetting};
use crate::removal::OnPocket;
use serde::{Deserialize, Serialize};
pub use strings::{Key, Strings};

/// A question for Pocket Sync to show, or `Exit` to end the run.
#[derive(Clone, Debug, PartialEq, Serialize, ToBytes)]
#[encoding(Json)]
pub enum PluginMessage {
    /// Answered with one of the buttons in `choices`.
    Choice {
        name: String,
        query: String,
        choices: Vec<String>,
    },
    /// Answered by typing.
    Text {
        name: String,
        query: String,
    },
    Exit,
}

impl PluginMessage {
    /// The question's name, which comes back with its answer. `Exit` asks nothing.
    pub fn name(&self) -> Option<&str> {
        match self {
            PluginMessage::Choice { name, .. } | PluginMessage::Text { name, .. } => Some(name),
            PluginMessage::Exit => None,
        }
    }
}

/// Pocket Sync's reply to a question: the answer, or `Kill`. `Kill` only arrives while a question is
/// waiting; Pocket Sync's Stop sends nothing and cuts the plugin off, even mid-call.
#[derive(Debug, Deserialize, FromBytes)]
#[encoding(Json)]
pub enum HostMessage {
    Answer { name: String, value: String },
    Kill,
}

// The questions' names.
pub const SERVER: &str = "server";
pub const BAD_SERVER: &str = "bad-server";
pub const CONNECT: &str = "connect";
pub const OPTIONS: &str = "options";
pub const UNPAIR: &str = "unpair";
pub const NEW_DEVICE: &str = "new-device";
pub const UNPAIR_NEW_DEVICE: &str = "unpair-new-device";
pub const MENU: &str = "menu";
pub const SETTINGS: &str = "settings";
pub const SYNC_SETTINGS: &str = "sync-settings";
pub const GAME_SETTINGS: &str = "game-settings";
pub const SERVER_SETTINGS: &str = "server-settings";
pub const SERVER_FROM_SETTINGS: &str = "server-from-settings";
pub const BAD_SERVER_FROM_SETTINGS: &str = "bad-server-from-settings";
pub const UNPAIR_FROM_SETTINGS: &str = "unpair-from-settings";
pub const GAMES_WITHOUT_CORE: &str = "games-without-core";
pub const UNLISTED_ZIPS: &str = "unlisted-zips";
pub const BIOS_FILES: &str = "bios-files";
pub const SAVES: &str = "saves";
pub const SYSTEM_SAVES: &str = "system-saves";
pub const MEMORIES: &str = "memories";
pub const COLLECTION: &str = "collection";
pub const CONFIRM_SYNC: &str = "confirm-sync";
pub const REPAIR: &str = "repair";
/// The start of a save conflict question's name, which ends with the game's RomM ID:
/// `save-conflict:1234` (Architecture §12).
pub const SAVE_CONFLICT: &str = "save-conflict";

/// The buttons of a `Choice` question.
pub trait Choices: Copy + 'static {
    /// Every button, in the order shown.
    const ALL: &'static [Self];

    /// The button's label.
    fn label(self) -> Key;
}

/// The button labelled `value` in `strings`' language. Pocket Sync sends back the label, not the
/// button.
pub fn chosen<C: Choices>(strings: &Strings, value: &str) -> Option<C> {
    labelled(
        strings,
        C::ALL.iter().map(|&choice| (choice, choice.label())),
        value,
    )
}

/// The one of `buttons`, each with its label, labelled `value` in `strings`' language.
fn labelled<B>(
    strings: &Strings,
    buttons: impl IntoIterator<Item = (B, Key)>,
    value: &str,
) -> Option<B> {
    buttons
        .into_iter()
        .find(|&(_, label)| strings.get(label) == value)
        .map(|(button, _)| button)
}

/// A `Choice` question named `name`, with a button for each of `C`.
fn choice<C: Choices>(strings: &Strings, name: &str, query: String) -> PluginMessage {
    question(
        strings,
        name,
        query,
        C::ALL.iter().map(|choice| choice.label()),
    )
}

/// A `Choice` question named `name`, with a button labelled with each of `labels`.
fn question(
    strings: &Strings,
    name: &str,
    query: String,
    labels: impl IntoIterator<Item = Key>,
) -> PluginMessage {
    PluginMessage::Choice {
        name: name.into(),
        query,
        choices: labels
            .into_iter()
            .map(|label| strings.get(label).into())
            .collect(),
    }
}

/// Asks for the RomM server's address. `current` is the one it replaces, if there is one.
pub fn server(strings: &Strings, current: Option<&str>) -> PluginMessage {
    address_question(strings, SERVER, current)
}

/// Asks for the RomM server's new address from Server settings, as `server` does. Its own name
/// takes Cancel, after an answer that isn't an address, back to Server settings.
pub fn server_from_settings(strings: &Strings, current: Option<&str>) -> PluginMessage {
    address_question(strings, SERVER_FROM_SETTINGS, current)
}

/// The question named `name` asking for the RomM server's address, replacing `current` if there
/// is one.
fn address_question(strings: &Strings, name: &str, current: Option<&str>) -> PluginMessage {
    let query = match current {
        Some(current) => strings.fill(Key::ChangeServerQuery, &[("host", current)]),
        None => strings.get(Key::ServerQuery).into(),
    };
    PluginMessage::Text {
        name: name.into(),
        query,
    }
}

/// A button on the question after an answer that isn't a server address. Pocket Sync's `Text`
/// question has no buttons, so this is how the address question is left without an answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BadServerChoice {
    TryAgain,
    Cancel,
}

impl Choices for BadServerChoice {
    const ALL: &'static [Self] = &[BadServerChoice::TryAgain, BadServerChoice::Cancel];

    fn label(self) -> Key {
        match self {
            BadServerChoice::TryAgain => Key::TryAgain,
            BadServerChoice::Cancel => Key::Cancel,
        }
    }
}

/// Says the answer to the address question isn't a server address, and offers to try again.
pub fn bad_server(strings: &Strings) -> PluginMessage {
    choice::<BadServerChoice>(strings, BAD_SERVER, strings.get(Key::BadHost).into())
}

/// `bad_server`, after an answer to the address question asked from Server settings.
pub fn bad_server_from_settings(strings: &Strings) -> PluginMessage {
    let query = strings.get(Key::BadHost).into();
    choice::<BadServerChoice>(strings, BAD_SERVER_FROM_SETTINGS, query)
}

/// A button on the first question once the server's address is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConnectChoice {
    Connect,
    Options,
    Exit,
}

impl Choices for ConnectChoice {
    const ALL: &'static [Self] = &[
        ConnectChoice::Connect,
        ConnectChoice::Options,
        ConnectChoice::Exit,
    ];

    fn label(self) -> Key {
        match self {
            ConnectChoice::Connect => Key::Connect,
            ConnectChoice::Options => Key::Options,
            ConnectChoice::Exit => Key::Exit,
        }
    }
}

/// Offers to connect to the server at `host`.
pub fn connect(strings: &Strings, host: &str) -> PluginMessage {
    let query = strings.fill(Key::ConnectQuery, &[("host", host)]);
    choice::<ConnectChoice>(strings, CONNECT, query)
}

/// A button in Options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OptionsChoice {
    ChangeServer,
    Unpair,
    Back,
}

impl Choices for OptionsChoice {
    const ALL: &'static [Self] = &[
        OptionsChoice::ChangeServer,
        OptionsChoice::Unpair,
        OptionsChoice::Back,
    ];

    fn label(self) -> Key {
        match self {
            OptionsChoice::ChangeServer => Key::ChangeServer,
            OptionsChoice::Unpair => Key::Unpair,
            OptionsChoice::Back => Key::Back,
        }
    }
}

pub fn options(strings: &Strings) -> PluginMessage {
    choice::<OptionsChoice>(strings, OPTIONS, strings.get(Key::OptionsQuery).into())
}

/// A button on the question asked before unpairing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UnpairChoice {
    Unpair,
    Cancel,
}

impl Choices for UnpairChoice {
    const ALL: &'static [Self] = &[UnpairChoice::Unpair, UnpairChoice::Cancel];

    fn label(self) -> Key {
        match self {
            UnpairChoice::Unpair => Key::Unpair,
            UnpairChoice::Cancel => Key::Cancel,
        }
    }
}

/// Asks before unpairing the Pocket from Options, saying what it removes: the games and BIOS
/// files `on_pocket` counts, or none when it's `None`, since the manifest can't be read.
pub fn unpair(strings: &Strings, on_pocket: Option<OnPocket>) -> PluginMessage {
    unpair_question(strings, UNPAIR, on_pocket)
}

/// The question asked before unpairing, named `name`, saying what it removes as `unpair` does.
/// It's asked from Options, Settings and the new-device question under a name for each, since
/// Cancel goes back to each.
fn unpair_question(strings: &Strings, name: &str, on_pocket: Option<OnPocket>) -> PluginMessage {
    let query = match on_pocket {
        None => strings.get(Key::UnpairQueryManifestUnreadable).into(),
        Some(OnPocket {
            games: 0,
            bios_files: 0,
        }) => strings.get(Key::UnpairQuery).into(),
        Some(OnPocket { games, bios_files }) => {
            let (games, bios_files) = (games.to_string(), bios_files.to_string());
            let counts = [
                ("games", games.as_str()),
                ("bios_files", bios_files.as_str()),
            ];
            strings.fill(Key::UnpairQueryWithFiles, &counts)
        }
    };
    choice::<UnpairChoice>(strings, name, query)
}

/// A button on the question asked when pairing gives the Pocket a new device, and when Sync now
/// finds the manifest's games recorded with another device (Architecture §13, rule 8).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NewDeviceChoice {
    PairAsNewDevice,
    Unpair,
    Cancel,
}

impl Choices for NewDeviceChoice {
    const ALL: &'static [Self] = &[
        NewDeviceChoice::PairAsNewDevice,
        NewDeviceChoice::Unpair,
        NewDeviceChoice::Cancel,
    ];

    fn label(self) -> Key {
        match self {
            NewDeviceChoice::PairAsNewDevice => Key::PairAsNewDevice,
            NewDeviceChoice::Unpair => Key::Unpair,
            NewDeviceChoice::Cancel => Key::Cancel,
        }
    }
}

/// Says pairing with the server at `host` gave the Pocket a new device, and asks what to do with it.
pub fn new_device(strings: &Strings, host: &str) -> PluginMessage {
    let query = strings.fill(Key::NewDeviceQuery, &[("host", host)]);
    choice::<NewDeviceChoice>(strings, NEW_DEVICE, query)
}

/// Says the games and BIOS files RomM Sync put on the Pocket were recorded with another device
/// than the one it's paired with on the server at `host`, and asks what to do, with the new-device
/// question's name and buttons: it's the same question, found by Sync now (Architecture §13, rule
/// 8).
pub fn other_device_records(strings: &Strings, host: &str) -> PluginMessage {
    let query = strings.fill(Key::OtherDeviceRecordsQuery, &[("host", host)]);
    choice::<NewDeviceChoice>(strings, NEW_DEVICE, query)
}

/// Asks before unpairing the Pocket from the new-device question, saying what it removes as
/// `unpair` does.
pub fn unpair_new_device(strings: &Strings, on_pocket: Option<OnPocket>) -> PluginMessage {
    unpair_question(strings, UNPAIR_NEW_DEVICE, on_pocket)
}

/// A button on the menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuChoice {
    SyncNow,
    Settings,
    Exit,
}

impl Choices for MenuChoice {
    const ALL: &'static [Self] = &[MenuChoice::SyncNow, MenuChoice::Settings, MenuChoice::Exit];

    fn label(self) -> Key {
        match self {
            MenuChoice::SyncNow => Key::SyncNow,
            MenuChoice::Settings => Key::Settings,
            MenuChoice::Exit => Key::Exit,
        }
    }
}

pub fn menu(strings: &Strings) -> PluginMessage {
    choice::<MenuChoice>(strings, MENU, strings.get(Key::MenuQuery).into())
}

/// A button on the question asked before a sync removes games (Architecture §5.2, step 5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConfirmSyncChoice {
    Sync,
    /// Writes what the sync does to the log, and asks again.
    ShowDetails,
    Cancel,
}

impl Choices for ConfirmSyncChoice {
    const ALL: &'static [Self] = &[
        ConfirmSyncChoice::Sync,
        ConfirmSyncChoice::ShowDetails,
        ConfirmSyncChoice::Cancel,
    ];

    fn label(self) -> Key {
        match self {
            ConfirmSyncChoice::Sync => Key::Sync,
            ConfirmSyncChoice::ShowDetails => Key::ShowDetails,
            ConfirmSyncChoice::Cancel => Key::Cancel,
        }
    }
}

/// What a sync that removes games does, for the question asked first.
pub struct SyncSummary<'a> {
    /// The Pocket collection's name.
    pub collection: &'a str,
    /// How many games it removes.
    pub removing: usize,
    /// How many new games it copies.
    pub games: usize,
    /// How many games it updates, a new file replacing the old one.
    pub updates: usize,
    /// How many games it renames, as RomM renamed their files.
    pub renames: usize,
    /// How many BIOS files it copies.
    pub bios_files: usize,
    /// How much it downloads, in words.
    pub size: String,
}

/// Asks before a sync removes games from the Pocket, saying what it does (Architecture §5.2, step
/// 5; §13, rule 5).
pub fn confirm_sync(strings: &Strings, summary: &SyncSummary) -> PluginMessage {
    let removing = summary.removing.to_string();
    let (games, bios_files) = (summary.games.to_string(), summary.bios_files.to_string());
    let (updates, renames) = (summary.updates.to_string(), summary.renames.to_string());
    let values = [
        ("collection", summary.collection),
        ("count", &removing),
        ("games", &games),
        ("updates", &updates),
        ("renames", &renames),
        ("bios_files", &bios_files),
        ("size", &summary.size),
    ];
    let key = match summary.games + summary.updates + summary.renames + summary.bios_files {
        0 => Key::ConfirmSyncQuery,
        _ => Key::ConfirmSyncQueryWithChanges,
    };
    choice::<ConfirmSyncChoice>(strings, CONFIRM_SYNC, strings.fill(key, &values))
}

/// A button on a save conflict question (Architecture §5.4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SaveConflictChoice {
    KeepPockets,
    UseRomms,
    SkipForNow,
    /// Keep Pocket's, for this game and every save conflict left in this sync.
    KeepPocketsForAll,
    /// Use RomM's, for this game and every save conflict left in this sync.
    UseRommsForAll,
}

impl SaveConflictChoice {
    /// The buttons about this game alone, shown when no other conflicts follow.
    const FOR_THIS_GAME: &'static [Self] = &[
        SaveConflictChoice::KeepPockets,
        SaveConflictChoice::UseRomms,
        SaveConflictChoice::SkipForNow,
    ];
}

impl Choices for SaveConflictChoice {
    const ALL: &'static [Self] = &[
        SaveConflictChoice::KeepPockets,
        SaveConflictChoice::UseRomms,
        SaveConflictChoice::SkipForNow,
        SaveConflictChoice::KeepPocketsForAll,
        SaveConflictChoice::UseRommsForAll,
    ];

    fn label(self) -> Key {
        match self {
            SaveConflictChoice::KeepPockets => Key::KeepPockets,
            SaveConflictChoice::UseRomms => Key::UseRomms,
            SaveConflictChoice::SkipForNow => Key::SkipForNow,
            SaveConflictChoice::KeepPocketsForAll => Key::KeepPocketsForAll,
            SaveConflictChoice::UseRommsForAll => Key::UseRommsForAll,
        }
    }
}

/// Whether `name` is a save conflict question's.
pub fn is_save_conflict(name: &str) -> bool {
    name.strip_prefix(SAVE_CONFLICT)
        .is_some_and(|rest| rest.starts_with(':'))
}

/// Asks which copy of game `game_id`'s save to keep, naming the game `name`, when both changed
/// since the last sync, saying how: `pocket` and `romm`, in words (Architecture §5.4). The buttons
/// for all the rest are there only when `more` conflicts follow.
pub fn save_conflict(
    strings: &Strings,
    game_id: u64,
    name: &str,
    pocket: &str,
    romm: &str,
    more: bool,
) -> PluginMessage {
    let values = [("game", name), ("pocket", pocket), ("romm", romm)];
    let query = strings.fill(Key::SaveConflictQuery, &values);
    let labels = conflict_buttons(more).iter().map(|choice| choice.label());
    question(
        strings,
        &format!("{SAVE_CONFLICT}:{game_id}"),
        query,
        labels,
    )
}

/// The button labelled `value` on a save conflict question, among those it shows when `more`
/// conflicts follow, or not (Architecture §12: an answer that matches none of its buttons gets the
/// same question again).
pub fn chosen_conflict(strings: &Strings, value: &str, more: bool) -> Option<SaveConflictChoice> {
    let buttons = conflict_buttons(more);
    labelled(
        strings,
        buttons.iter().map(|&choice| (choice, choice.label())),
        value,
    )
}

/// The buttons of a save conflict question: those for all the rest too when `more` conflicts follow.
fn conflict_buttons(more: bool) -> &'static [SaveConflictChoice] {
    match more {
        true => SaveConflictChoice::ALL,
        false => SaveConflictChoice::FOR_THIS_GAME,
    }
}

/// How many collections the collection question offers at once.
pub const COLLECTIONS_PER_PAGE: usize = 8;

/// A button on the collection question.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CollectionChoice {
    /// Uses the user's collection named "Analogue Pocket", made when there's none.
    UseAnaloguePocket,
    /// Uses the collection at this place in the list offered, counted from the first page.
    Collection(usize),
    Previous,
    More,
    Back,
}

/// The buttons of the collection question on page `page`, counted from 0, of the collections
/// labelled `labels`, each with its label: Use "Analogue Pocket", the page's collections, Previous
/// and More… when there are pages before and after it, and Back.
fn collection_buttons(
    strings: &Strings,
    labels: &[String],
    page: usize,
) -> Vec<(CollectionChoice, String)> {
    let label = |key| strings.get(key).to_string();
    let start = page * COLLECTIONS_PER_PAGE;
    let end = (start + COLLECTIONS_PER_PAGE).min(labels.len());
    let mut buttons = vec![(
        CollectionChoice::UseAnaloguePocket,
        label(Key::UseAnaloguePocket),
    )];
    let shown =
        (start..end).map(|index| (CollectionChoice::Collection(index), labels[index].clone()));
    buttons.extend(shown);
    if page > 0 {
        buttons.push((CollectionChoice::Previous, label(Key::PreviousCollections)));
    }
    if end < labels.len() {
        buttons.push((CollectionChoice::More, label(Key::MoreCollections)));
    }
    buttons.push((CollectionChoice::Back, label(Key::Back)));
    buttons
}

/// How many pages the collection question has for `count` collections: at least one.
pub fn collection_pages(count: usize) -> usize {
    count.div_ceil(COLLECTIONS_PER_PAGE).max(1)
}

/// Asks which collection the Pocket mirrors, offering page `page`, counted from 0, of the
/// collections labelled `labels`. `now` is the one it mirrors now, when there is one.
pub fn collection(
    strings: &Strings,
    now: Option<&str>,
    labels: &[String],
    page: usize,
) -> PluginMessage {
    let mut sentences = vec![strings.get(Key::CollectionQuery).to_string()];
    if let Some(now) = now {
        sentences.push(strings.fill(Key::CollectionNow, &[("collection", now)]));
    }
    let pages = collection_pages(labels.len());
    if pages > 1 {
        let (page, pages) = ((page + 1).to_string(), pages.to_string());
        sentences.push(strings.fill(Key::CollectionPage, &[("page", &page), ("pages", &pages)]));
    }
    PluginMessage::Choice {
        name: COLLECTION.into(),
        query: sentences.join("\n"),
        choices: collection_buttons(strings, labels, page)
            .into_iter()
            .map(|(_, label)| label)
            .collect(),
    }
}

/// The button labelled `value` on page `page` of the collection question offering the collections
/// labelled `labels`.
pub fn chosen_collection(
    strings: &Strings,
    labels: &[String],
    page: usize,
    value: &str,
) -> Option<CollectionChoice> {
    collection_buttons(strings, labels, page)
        .into_iter()
        .find(|(_, label)| label == value)
        .map(|(choice, _)| choice)
}

/// The buttons' labels for `collections`, each an ID and a name, on the collection question: its
/// name, or, when that's empty, another's too, or one of the question's own labels, its name and ID
/// (`Favourites (#3)`, or `(#3)` with no name), since Pocket Sync sends back only the label.
pub fn collection_labels(strings: &Strings, collections: &[(u64, &str)]) -> Vec<String> {
    let own = [
        Key::UseAnaloguePocket,
        Key::PreviousCollections,
        Key::MoreCollections,
        Key::Back,
    ]
    .map(|key| strings.get(key));
    collections
        .iter()
        .map(|&(id, name)| {
            let shared = collections
                .iter()
                .filter(|(_, other)| *other == name)
                .count()
                > 1;
            if !(name.is_empty() || shared || own.contains(&name)) {
                return name.to_string();
            }
            let (id, shown) = (id.to_string(), name.trim_start());
            match shown.is_empty() {
                true => strings.fill(Key::UnnamedCollection, &[("id", &id)]),
                false => strings.fill(Key::CollectionWithId, &[("collection", shown), ("id", &id)]),
            }
        })
        .collect()
}

/// A button in Settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingsChoice {
    /// The settings that choose what a sync does.
    SyncSettings,
    /// The server and collection the Pocket syncs with: Change collection, Change server address,
    /// Repair and Unpair.
    ServerSettings,
    Back,
}

impl Choices for SettingsChoice {
    const ALL: &'static [Self] = &[
        SettingsChoice::SyncSettings,
        SettingsChoice::ServerSettings,
        SettingsChoice::Back,
    ];

    fn label(self) -> Key {
        match self {
            SettingsChoice::SyncSettings => Key::SyncSettings,
            SettingsChoice::ServerSettings => Key::ServerSettings,
            SettingsChoice::Back => Key::Back,
        }
    }
}

/// Settings (Architecture §5.5).
pub fn settings(strings: &Strings) -> PluginMessage {
    let query = strings.get(Key::SettingsMainQuery).into();
    choice::<SettingsChoice>(strings, SETTINGS, query)
}

/// A button in Server settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ServerSettingsChoice {
    /// Asks which collection the Pocket mirrors.
    ChangeCollection,
    /// Asks for the server's new address.
    ChangeServer,
    /// Asks before checking every game and BIOS file on the Pocket.
    Repair,
    Unpair,
    Back,
}

impl Choices for ServerSettingsChoice {
    const ALL: &'static [Self] = &[
        ServerSettingsChoice::ChangeCollection,
        ServerSettingsChoice::ChangeServer,
        ServerSettingsChoice::Repair,
        ServerSettingsChoice::Unpair,
        ServerSettingsChoice::Back,
    ];

    fn label(self) -> Key {
        match self {
            ServerSettingsChoice::ChangeCollection => Key::ChangeCollection,
            ServerSettingsChoice::ChangeServer => Key::ChangeServer,
            ServerSettingsChoice::Repair => Key::Repair,
            ServerSettingsChoice::Unpair => Key::Unpair,
            ServerSettingsChoice::Back => Key::Back,
        }
    }
}

/// Server settings, saying the server's address, `host`, and the collection the Pocket mirrors,
/// `collection`, when there are ones, each on its own line.
pub fn server_settings(
    strings: &Strings,
    host: Option<&str>,
    collection: Option<&str>,
) -> PluginMessage {
    let mut values = Vec::new();
    if let Some(host) = host {
        values.push(strings.fill(Key::ServerValue, &[("host", host)]));
    }
    let collection = collection.unwrap_or(strings.get(Key::NoCollectionChosen));
    values.push(strings.fill(Key::CollectionValue, &[("collection", collection)]));
    choice::<ServerSettingsChoice>(strings, SERVER_SETTINGS, values.join("\n"))
}

/// A question in Settings with settings' buttons, and only buttons.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingsList {
    /// BIOS files, Saves, System saves and Memories, and Games for the game settings.
    SyncSettings,
    /// The settings about which games are copied.
    Games,
}

impl SettingsList {
    /// Every list.
    pub const ALL: [SettingsList; 2] = [SettingsList::SyncSettings, SettingsList::Games];

    /// The question's name.
    fn name(self) -> &'static str {
        match self {
            SettingsList::SyncSettings => SYNC_SETTINGS,
            SettingsList::Games => GAME_SETTINGS,
        }
    }
}

/// A button on Sync settings or Games.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ListChoice {
    /// Games, on Sync settings.
    Games,
    /// Asks for this setting's value.
    Change(Setting),
    /// Asks how to back up system saves, on Sync settings.
    SystemSaves,
    /// Asks whose Memories to back up, on Sync settings.
    Memories,
    Back,
}

impl ListChoice {
    /// The button's label.
    fn label(self) -> Key {
        match self {
            ListChoice::Games => Key::Games,
            ListChoice::Change(setting) => setting_name(setting),
            ListChoice::SystemSaves => Key::SystemSavesName,
            ListChoice::Memories => Key::MemoriesName,
            ListChoice::Back => Key::Back,
        }
    }
}

/// The buttons of `list`, in the order shown: Games on Sync settings, a button for each setting
/// listed in it, in `Setting::ALL`'s order, System saves and Memories on Sync settings, then Back.
fn list_buttons(list: SettingsList) -> Vec<ListChoice> {
    let mut buttons = match list {
        SettingsList::SyncSettings => vec![ListChoice::Games],
        SettingsList::Games => vec![],
    };
    let settings = Setting::ALL.into_iter();
    let listed = settings.filter(|&setting| listed_in(setting) == list);
    buttons.extend(listed.map(ListChoice::Change));
    if list == SettingsList::SyncSettings {
        buttons.extend([ListChoice::SystemSaves, ListChoice::Memories]);
    }
    buttons.push(ListChoice::Back);
    buttons
}

/// The question in Settings with `setting`'s button.
pub fn listed_in(setting: Setting) -> SettingsList {
    setting_question(setting).list
}

/// `list`: only its buttons, since each setting's own question says its values.
pub fn settings_list(strings: &Strings, list: SettingsList) -> PluginMessage {
    let labels = list_buttons(list).into_iter().map(ListChoice::label);
    question(strings, list.name(), String::new(), labels)
}

/// The list whose question is named `name`, if it's one of Settings' lists.
pub fn list_asked(name: &str) -> Option<SettingsList> {
    SettingsList::ALL
        .into_iter()
        .find(|list| list.name() == name)
}

/// The button labelled `value` on `list`, in `strings`' language.
pub fn chosen_in_list(strings: &Strings, list: SettingsList, value: &str) -> Option<ListChoice> {
    let buttons = list_buttons(list);
    labelled(
        strings,
        buttons.into_iter().map(|choice| (choice, choice.label())),
        value,
    )
}

/// The log lines that say why something went wrong as their `{reason}`, on the same line
/// (Architecture §12). Only these are given a reason, so a test can check every language keeps
/// `{reason}` in them.
pub const REASON_LINES: &[Key] = &[
    Key::SettingNotSaved,
    Key::PocketIdUnreadable,
    Key::PocketIdMismatch,
    Key::PocketIdNotSaved,
    Key::ServerFileUnreadable,
    Key::ServerFileNotSaved,
    Key::ServerFileNotDeleted,
    Key::ManifestReplaced,
    Key::ManifestBackupLeft,
    Key::RecordsNotCleared,
    Key::SignInNotSaved,
    Key::ManifestUnreadableAtUnpair,
    Key::FileNotRemoved,
    Key::ManifestNotDeleted,
    Key::CollectionNotSaved,
    Key::ManifestUnreadable,
    Key::ManifestBackupUnreadable,
    Key::ManifestFromBackupUnreadable,
    Key::ManifestNotSaved,
    Key::CoresUnreadable,
    Key::CoreEntryUnreadable,
    Key::CoreUnreadable,
    Key::InstanceJsonsUnreadable,
    Key::InstanceJsonEntryUnreadable,
    Key::InstanceJsonUnreadable,
    Key::RegionOrderUnread,
    Key::GameNotRemoved,
    Key::GameNotRenamed,
    Key::SaveNotMoved,
    Key::GameNotUpdated,
    Key::OldFileNotRemoved,
    Key::GameNotCopied,
    Key::CopyingStopped,
    Key::ManifestNotSavedAtEnd,
    Key::NotReadBack,
    Key::BiosNotReadBack,
    Key::FirmwareUnread,
    Key::SystemsUnread,
    Key::BiosNotCopied,
    Key::BiosCopyingStopped,
    Key::SavesUnread,
    Key::RommMemoryCardsUnread,
    Key::SystemSaveUnread,
    Key::SystemSaveNotBackedUp,
    Key::StatesUnread,
    Key::MemoriesUnlisted,
    Key::MemoryUnread,
    Key::MemoriesNotSearched,
    Key::MemoryNotUploaded,
    Key::MemoriesNotLabelled,
    Key::SaveNotSynced,
    Key::SaveNotBackedUp,
    Key::SaveNotRecorded,
];

/// `key`'s line pointing to Repair, with `{repair}` and `{server_settings}` filled with the
/// buttons that reach it, and its other placeholders with `values`.
pub fn repair_line(strings: &Strings, key: Key, values: &[(&str, &str)]) -> String {
    strings.fill(key, &[&repair_buttons(strings)[..], values].concat())
}

/// The values a line pointing to Repair fills `{repair}` and `{server_settings}` with: the buttons
/// that reach it.
pub fn repair_buttons(strings: &Strings) -> [(&'static str, &str); 2] {
    [
        ("repair", strings.get(Key::Repair)),
        ("server_settings", strings.get(Key::ServerSettings)),
    ]
}

/// `key`'s line, one of `REASON_LINES`, filled with `values`, and with `reason` as its `{reason}`: a
/// problem and why it happened are one line (Architecture §12).
pub fn with_reason(strings: &Strings, key: Key, values: &[(&str, &str)], reason: &str) -> String {
    debug_assert!(REASON_LINES.contains(&key), "{key:?} isn't in REASON_LINES");
    let mut all = values.to_vec();
    all.push(("reason", reason));
    strings.fill(key, &all)
}

/// A setting's question, and how it and Settings put the setting into words. Each setting has its
/// own words, as a language may word them differently for games, zips and BIOS files.
struct SettingQuestion {
    /// The question's name.
    name: &'static str,
    /// The question in Settings with its button, which its answer goes back to.
    list: SettingsList,
    /// The setting's name, on its button in Sync settings or Games, and starting its question: `BIOS
    /// files`.
    setting: Key,
    /// What the setting is for, under its values on its question.
    purpose: Key,
    /// More about it, a sentence to a line, each shown as a bullet point under `purpose`.
    details: Key,
    /// The buttons that turn it on and off: `Copy them`, `Skip them`.
    on: Key,
    off: Key,
    /// Its value when it's on and off: `copied`, `skipped`.
    now_on: Key,
    now_off: Key,
}

fn setting_question(setting: Setting) -> SettingQuestion {
    match setting {
        Setting::GamesWithoutCore => SettingQuestion {
            name: GAMES_WITHOUT_CORE,
            list: SettingsList::Games,
            setting: Key::WithoutCoreName,
            purpose: Key::WithoutCorePurpose,
            details: Key::WithoutCoreDetails,
            on: Key::WithoutCoreOn,
            off: Key::WithoutCoreOff,
            now_on: Key::WithoutCoreNowOn,
            now_off: Key::WithoutCoreNowOff,
        },
        Setting::UnlistedZips => SettingQuestion {
            name: UNLISTED_ZIPS,
            list: SettingsList::Games,
            setting: Key::UnlistedZipsName,
            purpose: Key::UnlistedZipsPurpose,
            details: Key::UnlistedZipsDetails,
            on: Key::UnlistedZipsOn,
            off: Key::UnlistedZipsOff,
            now_on: Key::UnlistedZipsNowOn,
            now_off: Key::UnlistedZipsNowOff,
        },
        Setting::BiosFiles => SettingQuestion {
            name: BIOS_FILES,
            list: SettingsList::SyncSettings,
            setting: Key::BiosFilesName,
            purpose: Key::BiosFilesPurpose,
            details: Key::BiosFilesDetails,
            on: Key::BiosFilesOn,
            off: Key::BiosFilesOff,
            now_on: Key::BiosFilesNowOn,
            now_off: Key::BiosFilesNowOff,
        },
        Setting::Saves => SettingQuestion {
            name: SAVES,
            list: SettingsList::SyncSettings,
            setting: Key::SavesName,
            purpose: Key::SavesPurpose,
            details: Key::SavesDetails,
            on: Key::SavesOn,
            off: Key::SavesOff,
            now_on: Key::SavesNowOn,
            now_off: Key::SavesNowOff,
        },
    }
}

/// `setting`'s name, as Settings shows it: `BIOS files`.
pub fn setting_name(setting: Setting) -> Key {
    setting_question(setting).setting
}

/// The label of the button on `setting`'s question that turns it `on` or off: `Copy them`.
pub fn setting_button(setting: Setting, on: bool) -> Key {
    let question = setting_question(setting);
    match on {
        true => question.on,
        false => question.off,
    }
}

/// The word for `setting`'s value, `on` or off: `copied`, `skipped`.
fn setting_state(setting: Setting, on: bool) -> Key {
    let question = setting_question(setting);
    match on {
        true => question.now_on,
        false => question.now_off,
    }
}

/// The first line of `setting`'s question: its name and both its values, the usual one first and
/// the one it has, `on` or off, in brackets: `Saves: [synced]/skipped`.
fn setting_values(strings: &Strings, setting: Setting, on: bool) -> String {
    let usual = setting.usual();
    let key = match on == usual {
        true => Key::SettingUsualValue,
        false => Key::SettingOtherValue,
    };
    let values = [
        ("setting", strings.get(setting_name(setting))),
        ("usual", strings.get(setting_state(setting, usual))),
        ("other", strings.get(setting_state(setting, !usual))),
    ];
    strings.fill(key, &values)
}

/// `key`'s line about `setting`, `on` or off, filling `{setting}` with its name and `{state}` with
/// its value: `BIOS files: copied.`
pub fn setting_line(strings: &Strings, key: Key, setting: Setting, on: bool) -> String {
    let name = strings.get(setting_name(setting));
    let state = strings.get(setting_state(setting, on));
    strings.fill(key, &[("setting", name), ("state", state)])
}

/// A button on a setting's question.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingChoice {
    /// Turns it on or off.
    Set(bool),
    Back,
}

/// The buttons of `setting`'s question, in the order shown, each with its label. The setting's
/// usual value comes first.
fn setting_choices(setting: Setting) -> [(SettingChoice, Key); 3] {
    let usual = setting.usual();
    [
        (SettingChoice::Set(usual), setting_button(setting, usual)),
        (SettingChoice::Set(!usual), setting_button(setting, !usual)),
        (SettingChoice::Back, Key::Back),
    ]
}

/// Asks for `setting`'s value, saying it's now `on` or off, then, after a blank line, what it's
/// for, and more about it, each line a bullet point.
pub fn setting(strings: &Strings, setting: Setting, on: bool) -> PluginMessage {
    let question = setting_question(setting);
    let query = setting_query(
        strings,
        setting_values(strings, setting, on),
        question.purpose,
        question.details,
    );
    let labels = setting_choices(setting).map(|(_, label)| label);
    self::question(strings, question.name, query, labels)
}

/// What a setting's question says: its `values`, then, after a blank line, its `purpose`, and each
/// line of its `details` as a bullet point.
fn setting_query(strings: &Strings, values: String, purpose: Key, details: Key) -> String {
    let mut lines = vec![values, String::new(), strings.get(purpose).to_string()];
    let details = strings.get(details).lines();
    lines.extend(details.map(|line| strings.fill(Key::SettingDetail, &[("line", line)])));
    lines.join("\n")
}

/// The setting whose question is named `name`, if it's a setting's question.
pub fn setting_asked(name: &str) -> Option<Setting> {
    Setting::ALL
        .into_iter()
        .find(|&setting| setting_question(setting).name == name)
}

/// The button labelled `value` on `setting`'s question, in `strings`' language.
pub fn chosen_setting(strings: &Strings, setting: Setting, value: &str) -> Option<SettingChoice> {
    labelled(strings, setting_choices(setting), value)
}

/// A button on the question about how to back up system saves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SystemSavesChoice {
    Set(SystemSavesSetting),
    Back,
}

impl Choices for SystemSavesChoice {
    const ALL: &'static [Self] = &[
        SystemSavesChoice::Set(SystemSavesSetting::Overwrite),
        SystemSavesChoice::Set(SystemSavesSetting::CreateNew),
        SystemSavesChoice::Set(SystemSavesSetting::Off),
        SystemSavesChoice::Back,
    ];

    fn label(self) -> Key {
        match self {
            SystemSavesChoice::Set(SystemSavesSetting::Overwrite) => Key::SystemSavesOverwrite,
            SystemSavesChoice::Set(SystemSavesSetting::CreateNew) => Key::SystemSavesCreateNew,
            SystemSavesChoice::Set(SystemSavesSetting::Off) => Key::SystemSavesOff,
            SystemSavesChoice::Back => Key::Back,
        }
    }
}

/// The words for how system saves are backed up: `write to a single backup`.
fn system_saves_state(setting: SystemSavesSetting) -> Key {
    match setting {
        SystemSavesSetting::Overwrite => Key::SystemSavesNowOverwrite,
        SystemSavesSetting::CreateNew => Key::SystemSavesNowCreateNew,
        SystemSavesSetting::Off => Key::SystemSavesNowOff,
    }
}

/// The log line saying system saves are now backed up as `setting` says, naming its button: its
/// value doesn't read as a state, as `setting_line`'s do.
pub fn system_saves_saved(strings: &Strings, setting: SystemSavesSetting) -> String {
    let name = ("setting", strings.get(Key::SystemSavesName));
    let label = SystemSavesChoice::Set(setting).label();
    let values = [name, ("choice", strings.get(label))];
    strings.fill(Key::SystemSavesSettingSaved, &values)
}

/// Asks how to back up system saves, now `setting`, in the way `setting` asks for a setting's
/// value.
pub fn system_saves(strings: &Strings, setting: SystemSavesSetting) -> PluginMessage {
    let states = SystemSavesSetting::ALL.map(|value| (system_saves_state(value), value == setting));
    let values = three_values(strings, Key::SystemSavesName, states);
    let query = setting_query(
        strings,
        values,
        Key::SystemSavesPurpose,
        Key::SystemSavesDetails,
    );
    choice::<SystemSavesChoice>(strings, SYSTEM_SAVES, query)
}

/// A button on the question about whose Memories to back up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MemoriesChoice {
    Set(MemoriesSetting),
    Back,
}

impl Choices for MemoriesChoice {
    const ALL: &'static [Self] = &[
        MemoriesChoice::Set(MemoriesSetting::Off),
        MemoriesChoice::Set(MemoriesSetting::SyncedGames),
        MemoriesChoice::Set(MemoriesSetting::Everything),
        MemoriesChoice::Back,
    ];

    fn label(self) -> Key {
        match self {
            MemoriesChoice::Set(MemoriesSetting::Off) => Key::MemoriesOff,
            MemoriesChoice::Set(MemoriesSetting::SyncedGames) => Key::MemoriesSynced,
            MemoriesChoice::Set(MemoriesSetting::Everything) => Key::MemoriesEverything,
            MemoriesChoice::Back => Key::Back,
        }
    }
}

/// The words for whose Memories are backed up: `synced games backed up`.
fn memories_state(setting: MemoriesSetting) -> Key {
    match setting {
        MemoriesSetting::Off => Key::MemoriesNowOff,
        MemoriesSetting::SyncedGames => Key::MemoriesNowSynced,
        MemoriesSetting::Everything => Key::MemoriesNowEverything,
    }
}

/// `setting_line`, for whose Memories are backed up.
pub fn memories_line(strings: &Strings, key: Key, setting: MemoriesSetting) -> String {
    let name = ("setting", strings.get(Key::MemoriesName));
    let state = ("state", strings.get(memories_state(setting)));
    strings.fill(key, &[name, state])
}

/// Asks whose Memories to back up, now `setting`, in the way `setting` asks for a setting's value.
pub fn memories(strings: &Strings, setting: MemoriesSetting) -> PluginMessage {
    let states = MemoriesSetting::ALL.map(|value| (memories_state(value), value == setting));
    let values = three_values(strings, Key::MemoriesName, states);
    let query = setting_query(strings, values, Key::MemoriesPurpose, Key::MemoriesDetails);
    choice::<MemoriesChoice>(strings, MEMORIES, query)
}

/// The first line of the question of the setting `name`, which has three values: the words for
/// each, the one it has in brackets, as `setting_values` is for a setting that's on or off.
fn three_values(strings: &Strings, name: Key, states: [(Key, bool); 3]) -> String {
    let [first, second, third] = states.map(|(state, is_current)| {
        let state = strings.get(state);
        match is_current {
            true => strings.fill(Key::SettingCurrentValue, &[("value", state)]),
            false => state.into(),
        }
    });
    let values = [
        ("setting", strings.get(name)),
        ("first", &first),
        ("second", &second),
        ("third", &third),
    ];
    strings.fill(Key::SettingThreeValues, &values)
}

/// Asks before unpairing the Pocket from Server settings, saying what it removes as `unpair` does.
pub fn unpair_from_settings(strings: &Strings, on_pocket: Option<OnPocket>) -> PluginMessage {
    unpair_question(strings, UNPAIR_FROM_SETTINGS, on_pocket)
}

/// A button on the question asked before Repair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RepairChoice {
    Repair,
    Back,
}

impl Choices for RepairChoice {
    const ALL: &'static [Self] = &[RepairChoice::Repair, RepairChoice::Back];

    fn label(self) -> Key {
        match self {
            RepairChoice::Repair => Key::Repair,
            RepairChoice::Back => Key::Back,
        }
    }
}

/// Asks before Repair, which reads every game and BIOS file on the Pocket back from the card, and
/// says what it does (Architecture §5.5).
pub fn repair(strings: &Strings) -> PluginMessage {
    choice::<RepairChoice>(strings, REPAIR, strings.get(Key::RepairQuery).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use extism_pdk::json::{from_str, json, to_value};
    use std::collections::BTreeSet;
    use std::fmt::Debug;

    // Pocket Sync has its own copies of these enums, so the JSON is pinned here.

    #[test]
    fn messages_are_sent_as_pocket_sync_reads_them() {
        let english = Strings::new("en-US");
        assert_eq!(
            to_value(menu(&english)).unwrap(),
            json!({"Choice": {
                "name": "menu",
                "query": "What would you like to do?",
                "choices": ["Sync now", "Settings", "Exit"],
            }})
        );
        assert_eq!(
            to_value(server(&english, None)).unwrap(),
            json!({"Text": {"name": "server", "query": english.get(Key::ServerQuery)}})
        );
        assert_eq!(to_value(PluginMessage::Exit).unwrap(), json!("Exit"));
    }

    #[test]
    fn pocket_sync_replies_parse() {
        let answer = from_str(r#"{"Answer":{"name":"menu","value":"Exit"}}"#).unwrap();
        assert!(matches!(
            answer,
            HostMessage::Answer { name, value } if name == "menu" && value == "Exit"
        ));
        let kill = from_str(r#""Kill""#).unwrap();
        assert!(matches!(kill, HostMessage::Kill));
    }

    #[test]
    fn the_current_address_is_in_the_change_question() {
        let english = Strings::new("en-US");
        let question = server(&english, Some("https://romm.example.com"));
        let PluginMessage::Text { query, .. } = question else {
            panic!("{question:?}");
        };
        assert!(query.contains("https://romm.example.com"), "{query}");
    }

    /// Checks each of `C`'s labels is matched back to its button.
    fn labels_find_their_choice<C: Choices + PartialEq + Debug>() {
        let english = Strings::new("en-US");
        for &choice in C::ALL {
            assert_eq!(
                chosen::<C>(&english, english.get(choice.label())),
                Some(choice)
            );
        }
        assert_eq!(chosen::<C>(&english, "Nope"), None);
    }

    #[test]
    fn answers_are_matched_to_their_choice() {
        labels_find_their_choice::<BadServerChoice>();
        labels_find_their_choice::<ConnectChoice>();
        labels_find_their_choice::<OptionsChoice>();
        labels_find_their_choice::<UnpairChoice>();
        labels_find_their_choice::<NewDeviceChoice>();
        labels_find_their_choice::<MenuChoice>();
        labels_find_their_choice::<SettingsChoice>();
        labels_find_their_choice::<ServerSettingsChoice>();
        labels_find_their_choice::<ConfirmSyncChoice>();
        labels_find_their_choice::<SaveConflictChoice>();
        let english = Strings::new("en-US");
        let for_all = english.get(Key::UseRommsForAll);
        assert_eq!(chosen_conflict(&english, for_all, false), None);
        let use_romms = Some(SaveConflictChoice::UseRommsForAll);
        assert_eq!(chosen_conflict(&english, for_all, true), use_romms);
        labels_find_their_choice::<RepairChoice>();
        labels_find_their_choice::<SystemSavesChoice>();
        labels_find_their_choice::<MemoriesChoice>();
        let english = Strings::new("en-US");
        for setting in Setting::ALL {
            for (choice, label) in setting_choices(setting) {
                let value = english.get(label);
                assert_eq!(chosen_setting(&english, setting, value), Some(choice));
            }
            assert_eq!(chosen_setting(&english, setting, "Nope"), None);
            let question = super::setting(&english, setting, true);
            assert_eq!(setting_asked(question.name().unwrap()), Some(setting));
        }
        assert_eq!(setting_asked(MENU), None);
        for list in SettingsList::ALL {
            for choice in list_buttons(list) {
                let value = english.get(choice.label());
                assert_eq!(chosen_in_list(&english, list, value), Some(choice));
            }
            assert_eq!(chosen_in_list(&english, list, "Nope"), None);
            let question = settings_list(&english, list);
            assert_eq!(list_asked(question.name().unwrap()), Some(list));
        }
        assert_eq!(list_asked(SETTINGS), None);
    }

    /// The labels of `question`'s buttons.
    fn buttons(question: PluginMessage) -> Vec<String> {
        match question {
            PluginMessage::Choice { choices, .. } => choices,
            question => panic!("{question:?}"),
        }
    }

    /// `question`'s query.
    fn query(question: PluginMessage) -> String {
        match question {
            PluginMessage::Choice { query, .. } => query,
            question => panic!("{question:?}"),
        }
    }

    #[test]
    fn settings_split_into_sync_settings_with_games_and_server_settings() {
        let english = Strings::new("en-US");
        let settings = super::settings(&english);
        assert_eq!(query(settings.clone()), "What would you like to change?");
        assert_eq!(
            buttons(settings),
            ["Sync settings", "Server settings", "Back"]
        );
        let sync_settings = settings_list(&english, SettingsList::SyncSettings);
        assert_eq!(
            buttons(sync_settings),
            [
                "Games",
                "BIOS files",
                "Saves",
                "System saves",
                "Memories",
                "Back"
            ]
        );
        let games = settings_list(&english, SettingsList::Games);
        assert_eq!(
            buttons(games),
            ["Games without a core", "Zips RomM didn't list", "Back"]
        );
        let server = server_settings(&english, Some("https://romm.example.com"), None);
        assert_eq!(
            buttons(server),
            [
                "Change collection",
                "Change server address",
                "Repair",
                "Unpair",
                "Back"
            ]
        );
    }

    #[test]
    fn every_setting_has_a_button_on_one_list_which_goes_back_to_it() {
        for setting in Setting::ALL {
            let on: Vec<_> = SettingsList::ALL
                .into_iter()
                .filter(|&list| list_buttons(list).contains(&ListChoice::Change(setting)))
                .collect();
            assert_eq!(on, [listed_in(setting)], "{setting:?}");
        }
    }

    #[test]
    fn setting_questions_say_both_values_what_its_for_and_details_and_put_the_usual_one_first() {
        let english = Strings::new("en-US");
        // Settings' lists are only buttons: each setting's question says its values.
        for list in SettingsList::ALL {
            assert_eq!(query(settings_list(&english, list)), "");
        }
        // Both values, the usual one first, the one the setting has in brackets, then what it's
        // for, then the details as bullet points.
        assert_eq!(
            query(super::setting(&english, Setting::BiosFiles, false)),
            "BIOS files: copied/[skipped]\n\
             \n\
             Sets whether a sync copies the BIOS files the Pocket's games need from RomM's \
             firmware.\n\
             • Some cores won't play a game without its BIOS file.\n\
             • Skipping leaves the ones already copied on the Pocket."
        );
        assert_eq!(
            query(super::system_saves(&english, SystemSavesSetting::Overwrite)),
            "System saves: [write to a single backup]/create new backup every time/do not back up\n\
             \n\
             Backs up the saves all of a system's games share, such as Game.com's, to RomM memory \
             cards.\n\
             • A single backup is one RomM memory card for each core, which keeps its older versions.\n\
             • Creating new makes another RomM memory card every time a save has changed.\n\
             • RomM Sync can't put these saves back on the Pocket. Its docs on GitHub say how to do \
             it by hand."
        );
        assert_eq!(
            query(super::memories(&english, MemoriesSetting::SyncedGames)),
            "Memories: not backed up/[synced games backed up]/everything backed up\n\
             \n\
             Copies the save states you make on the Pocket to their games in RomM. (Memories of \
             cartridges aren't included).\n\
             • Synced games are the ones RomM Sync copied to this Pocket.\n\
             • Everything adds the other games RomM has."
        );
        let zips = query(super::setting(&english, Setting::UnlistedZips, true));
        assert!(
            zips.starts_with("Zips RomM didn't list: skipped/[downloaded and looked inside]\n"),
            "{zips}"
        );
        let server = server_settings(&english, Some("https://romm.example.com"), Some("RPGs"));
        assert_eq!(
            query(server),
            "RomM server: https://romm.example.com\nCollection: RPGs"
        );
        assert_eq!(
            query(server_settings(&english, None, None)),
            "Collection: none chosen"
        );
        let choices = |setting| match super::setting(&english, setting, false) {
            PluginMessage::Choice { choices, .. } => choices,
            question => panic!("{question:?}"),
        };
        assert_eq!(
            choices(Setting::GamesWithoutCore),
            ["Skip them", "Copy anyway", "Back"]
        );
        assert_eq!(
            choices(Setting::BiosFiles),
            ["Copy them", "Skip them", "Back"]
        );
        assert_eq!(choices(Setting::Saves), ["Sync them", "Skip them", "Back"]);
    }

    /// The labels of `count` collections, `Collection 0`…, with IDs from 100.
    fn numbered(count: usize) -> Vec<String> {
        let names: Vec<String> = (0..count)
            .map(|index| format!("Collection {index}"))
            .collect();
        let collections: Vec<(u64, &str)> = (0..count)
            .map(|index| (100 + index as u64, names[index].as_str()))
            .collect();
        collection_labels(&Strings::new("en-US"), &collections)
    }

    #[test]
    fn the_collection_question_offers_eight_collections_a_page() {
        let english = Strings::new("en-US");
        let labels = numbered(10);
        let first = buttons(collection(&english, None, &labels, 0));
        assert_eq!(first[0], "Use \"Analogue Pocket\"");
        assert_eq!(first[1..9], labels[..8]);
        assert_eq!(first[9..], ["More…", "Back"]);
        let second = collection(&english, Some("Favourites"), &labels, 1);
        let PluginMessage::Choice { query, .. } = &second else {
            panic!("{second:?}");
        };
        assert!(
            query.ends_with("onto the Pocket.\nIt mirrors Favourites now.\nPage 2 of 2."),
            "{query}"
        );
        let second = buttons(second);
        assert_eq!(second[1..3], labels[8..]);
        assert_eq!(second[3..], ["Previous", "Back"]);
        let one_page = collection(&english, None, &numbered(8), 0);
        let PluginMessage::Choice { query, choices, .. } = one_page else {
            panic!("{one_page:?}");
        };
        assert!(!query.contains("Page"), "{query}");
        assert_eq!(choices.last().map(String::as_str), Some("Back"));
        assert_eq!(choices.len(), 10);
    }

    #[test]
    fn collection_answers_are_matched_on_the_page_shown() {
        let english = Strings::new("en-US");
        let labels = numbered(10);
        let chosen = |page, value| chosen_collection(&english, &labels, page, value);
        assert_eq!(
            chosen(0, "Collection 2"),
            Some(CollectionChoice::Collection(2))
        );
        assert_eq!(
            chosen(1, "Collection 9"),
            Some(CollectionChoice::Collection(9))
        );
        // A collection from another page isn't on this one.
        assert_eq!(chosen(0, "Collection 9"), None);
        assert_eq!(chosen(0, "More…"), Some(CollectionChoice::More));
        assert_eq!(chosen(1, "Previous"), Some(CollectionChoice::Previous));
        assert_eq!(chosen(1, "More…"), None);
        let use_pocket = "Use \"Analogue Pocket\"";
        assert_eq!(
            chosen(1, use_pocket),
            Some(CollectionChoice::UseAnaloguePocket)
        );
        assert_eq!(chosen(0, "Back"), Some(CollectionChoice::Back));
    }

    #[test]
    fn a_collection_named_like_another_button_or_collection_is_labelled_with_its_id() {
        let english = Strings::new("en-US");
        let collections = [
            (3, "Favourites"),
            (4, "Back"),
            (5, "RPGs"),
            (6, "RPGs"),
            (7, ""),
            (8, "More…"),
            (9, " Puzzles"),
            (10, " Puzzles"),
            (11, " "),
            (12, " "),
            (13, "{id}"),
            (14, "{id}"),
        ];
        assert_eq!(
            collection_labels(&english, &collections),
            [
                "Favourites",
                "Back (#4)",
                "RPGs (#5)",
                "RPGs (#6)",
                "(#7)",
                "More… (#8)",
                "Puzzles (#9)",
                "Puzzles (#10)",
                "(#11)",
                "(#12)",
                "{id} (#13)",
                "{id} (#14)"
            ]
        );
        let labels = collection_labels(&english, &collections);
        let choices = buttons(collection(&english, None, &labels, 0));
        let distinct: BTreeSet<_> = choices.iter().collect();
        assert_eq!(distinct.len(), choices.len(), "{choices:?}");
    }

    fn labels<C: Choices>() -> Vec<Key> {
        C::ALL.iter().map(|choice| choice.label()).collect()
    }

    // Otherwise pressing the second of two same-labelled buttons would run the first one's action.
    #[test]
    fn labels_differ_within_a_question_in_every_language() {
        let questions = [
            labels::<BadServerChoice>(),
            labels::<ConnectChoice>(),
            labels::<OptionsChoice>(),
            labels::<UnpairChoice>(),
            labels::<NewDeviceChoice>(),
            labels::<MenuChoice>(),
            labels::<SettingsChoice>(),
            labels::<ServerSettingsChoice>(),
            labels::<ConfirmSyncChoice>(),
            labels::<RepairChoice>(),
            labels::<SystemSavesChoice>(),
            labels::<MemoriesChoice>(),
        ];
        let questions = questions.into_iter().chain(Setting::ALL.map(|setting| {
            setting_choices(setting)
                .iter()
                .map(|&(_, label)| label)
                .collect()
        }));
        let lists = SettingsList::ALL.map(|list| {
            list_buttons(list)
                .into_iter()
                .map(ListChoice::label)
                .collect()
        });
        let questions = questions.chain(lists);
        let questions: Vec<Vec<Key>> = questions.collect();
        for (tag, _) in strings::LOCALES {
            let language = Strings::new(tag);
            for keys in &questions {
                let labels: BTreeSet<_> = keys.iter().map(|&key| language.get(key)).collect();
                assert_eq!(labels.len(), keys.len(), "{tag}: {labels:?}");
            }
        }
    }

    // A reason is filled into its line, so a line without `{reason}` would drop it.
    #[test]
    fn every_line_with_a_reason_keeps_its_reason_in_every_language() {
        for (tag, _) in strings::LOCALES {
            let language = Strings::new(tag);
            for &key in REASON_LINES {
                let line = language.get(key);
                assert!(line.contains("{reason}"), "{tag}: {key:?} = {line}");
            }
            // The mark a request failure is logged with keeps the failure.
            let marked = language.get(Key::MarkedFailed);
            assert!(marked.contains("{line}"), "{tag}: {marked}");
        }
        // Every line with a reason is listed, so it's checked above.
        let english = Strings::new("en-US");
        for &key in Key::ALL {
            if english.get(key).contains("{reason}") {
                assert!(REASON_LINES.contains(&key), "{key:?} isn't in REASON_LINES");
            }
        }
    }

    #[test]
    fn lines_pointing_to_repair_name_the_buttons_that_reach_it() {
        let english = Strings::new("en-US");
        for key in [
            Key::ManifestNotSavedAtEnd,
            Key::SyncNotRecorded,
            Key::InTheWayRepair,
        ] {
            let line = repair_line(
                &english,
                key,
                &[("count", "2"), ("reason", "the card is full")],
            );
            let buttons = "Repair, in Settings' Server settings, records";
            assert!(line.contains(buttons), "{line}");
            assert!(!line.contains('{'), "{line}");
        }
    }

    #[test]
    fn answers_are_matched_in_the_language_shown() {
        let locales = [
            (
                "en",
                r#"{"menu": {"sync_now": "Sync now", "settings": "Settings", "exit": "Exit"}}"#,
            ),
            ("de", r#"{"menu": {"exit": "Beenden"}}"#),
        ];
        let german = Strings::with_locales("de-DE", &locales);
        assert_eq!(chosen(&german, "Beenden"), Some(MenuChoice::Exit));
        assert_eq!(chosen::<MenuChoice>(&german, "Exit"), None);
        // Untranslated labels are shown, and matched, in English.
        assert_eq!(chosen(&german, "Settings"), Some(MenuChoice::Settings));
    }
}
