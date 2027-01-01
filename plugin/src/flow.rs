//! The state machine: what each answer leads to, and which question comes next.
//! See Architecture.md, section 12.

mod memories;
mod summary;
mod system_saves;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use self::summary::{BiosCount, GamesCount, MemoriesCount, SavesCount, Summary, SystemSavesCount};
use crate::bios::{self, NotFound};
use crate::card::{
    self, AssetPath, BiosFile, Card, FileError, FileMove, InstanceJsonProblem, InstanceJsons,
    IoProblem, MemoriesSetting, NEO_GEO_CORE, NEO_GEO_PLATFORM, PocketCollection, PocketId,
    PocketIdError, Recovered, RejectedInstanceJson, SaveMove, Setting, SystemSavesSetting,
    Unreadable, UnreadableCore,
};
use crate::choose::neo_geo::{NoInstanceJsons, SetChoice, choose_sets};
use crate::choose::{self, Choice, ROMM_REGION_ORDER, Skip, Unpack};
use crate::clock;
use crate::hash::{Fingerprint, same_md5};
use crate::manifest::{
    self, BiosRecord, DeviceMatch, FileRecord, GameRecord, Manifest, SaveMoved, SaveRecord, Source,
};
use crate::plan::{self, OnCard, Plan, SetCopyKind, SetPlan};
use crate::platforms::{self, Platforms};
use crate::pocket_sync::PocketSync;
use crate::removal::{self, OnPocket};
use crate::repair::{self, Dropped};
use crate::romm::pairing::{self, Paired, Permission, Poll, StartError};
use crate::romm::snapshots;
use crate::romm::{
    self, BaseUrl, Collection, ConnectError, CreateError, DeleteDeviceError, Firmware, Game,
    GameFile, ListError, RequestError, SignIn, SignInCheck,
};
use crate::saves::{
    self, Change, Keep, RecordChange, SaveConflict, SaveError, SaveGame, SaveSync, Synced,
};
use crate::staging::Staging;
use crate::store::Backups;
use crate::system_saves::{CoreToBackUp, cores_to_back_up};
use crate::transfer::{self, Copier, CopyError, Destination, GameError, SetError, Stop};
use crate::ui::{
    self, BadServerChoice, CollectionChoice, ConfirmSyncChoice, ConnectChoice, HostMessage, Key,
    ListChoice, MemoriesChoice, MenuChoice, NewDeviceChoice, OptionsChoice, PluginMessage,
    RepairChoice, SaveConflictChoice, ServerSettingsChoice, SettingChoice, SettingsChoice,
    SettingsList, Strings, SyncSummary, SystemSavesChoice, UnpairChoice,
};

/// The permissions syncing games needs (Architecture §8).
const GAMES_PERMISSIONS: &[Permission] = &[
    Permission::PlatformsRead,
    Permission::RomsRead,
    Permission::CollectionsRead,
];

/// The permissions copying BIOS files needs: reading RomM's firmware, and its systems to match a
/// BIOS file by name (Architecture §9.5).
const BIOS_PERMISSIONS: &[Permission] = &[Permission::FirmwareRead, Permission::PlatformsRead];

/// The permissions syncing saves needs (Architecture §8).
const SAVES_PERMISSIONS: &[Permission] = &[
    Permission::AssetsRead,
    Permission::AssetsWrite,
    Permission::DevicesRead,
    Permission::DevicesWrite,
];

/// The permissions backing up Memories needs (Architecture §8).
const MEMORIES_PERMISSIONS: &[Permission] = &[Permission::AssetsRead, Permission::AssetsWrite];

/// What the plugin can't do without some permissions: the log line saying it's off, and the
/// permissions it needs (Architecture §8).
const FEATURES: [(Key, &[Permission]); 4] = [
    (Key::GamesOff, GAMES_PERMISSIONS),
    (Key::BiosOff, BIOS_PERMISSIONS),
    (Key::CollectionOff, &[Permission::CollectionsWrite]),
    (Key::SavesNotAllowed, SAVES_PERMISSIONS),
];

/// The collection the collection question offers first, made in RomM when the user has none
/// (Architecture §5.1, step 7).
const ANALOGUE_POCKET: &str = "Analogue Pocket";

/// What a run remembers between calls. Later phases add the plan, pending conflicts and claimed
/// requests.
pub struct Run {
    strings: Strings,
    card: Card,
    /// `host/tmp/` on the computer, where downloads are checked before they're copied to the card.
    staging: Staging,
    /// `host/backups/` on the computer, where save sync backs up the saves it replaces or deletes.
    backups: Backups,
    /// The Pocket's ID, read when the run started.
    pocket_id: PocketId,
    /// The question waiting for its answer, asked again when an answer doesn't fit it.
    asked: PluginMessage,
    /// What the new-device questions are about, kept while the new-device question, or the Unpair
    /// question asked from it, waits.
    new_device: Option<NewDevice>,
    /// The collections the collection question offers, kept while it waits.
    collections: Option<OfferedCollections>,
    /// The sync the question asked before removing games is about, kept while it waits.
    planned: Option<PlannedSync>,
    /// The save conflicts still to ask about, and the sync they're part of, kept while a save
    /// conflict question waits.
    conflicts: Option<Conflicts>,
}

/// The collections the collection question offers, and where it was asked.
struct OfferedCollections {
    /// The server they're on.
    host: String,
    asked_from: AskedFrom,
    /// The user's collection named "Analogue Pocket", when there is one.
    analogue_pocket: Option<Collection>,
    /// The user's other collections, by name, and their buttons' labels.
    others: Vec<Collection>,
    labels: Vec<String>,
    /// The page shown, counted from 0.
    page: usize,
    /// The name of the collection the Pocket mirrors now, when there is one.
    now: Option<String>,
}

/// The RomM user the Pocket's device belongs to, whose collections the collection question offers.
#[derive(Clone, Copy)]
enum DeviceUser {
    /// Not read yet: the collection question reads the Pocket's device first.
    ToRead,
    /// Read already, as Connect's sign-in check does: `None` when pairing didn't grant
    /// `devices.read`, so every collection the sign-in can see is offered.
    Read(Option<u64>),
}

/// Where the collection question was asked: what Back, and choosing a collection, lead to.
#[derive(Clone, Copy)]
enum AskedFrom {
    /// Connecting, when the Pocket has no collection yet.
    Connect,
    /// Server settings, to change it.
    ServerSettings,
    /// Sync now, when the collection is gone from RomM.
    SyncNow,
}

impl AskedFrom {
    /// The question after going back without choosing a collection, for the server at `host`.
    fn back(self, run: &Run, host: &str, pocket_sync: &mut impl PocketSync) -> PluginMessage {
        match self {
            AskedFrom::Connect => ui::connect(&run.strings, host),
            AskedFrom::ServerSettings => server_settings(run, pocket_sync),
            AskedFrom::SyncNow => ui::menu(&run.strings),
        }
    }

    /// The question after a collection is chosen.
    fn chosen(self, run: &Run, pocket_sync: &mut impl PocketSync) -> PluginMessage {
        match self {
            AskedFrom::ServerSettings => server_settings(run, pocket_sync),
            AskedFrom::Connect | AskedFrom::SyncNow => ui::menu(&run.strings),
        }
    }
}

/// Where Unpair goes back to when it doesn't unpair the Pocket.
#[derive(Clone, Copy)]
enum BackTo {
    Options,
    /// Server settings. But when the server can't be used, or RomM rejects the sign-in, it goes to
    /// the first question instead: the log then says to check the address in Options or to connect
    /// again, and only the first question reaches both.
    ServerSettings,
    /// The menu, from the new-device question Sync now asks. When the server can't be used, or
    /// RomM rejects the sign-in, it goes to the first question instead, as from Server settings.
    Menu,
}

impl BackTo {
    /// The question to go back to.
    fn question(self, run: &Run, pocket_sync: &mut impl PocketSync) -> PluginMessage {
        match self {
            BackTo::Options => ui::options(&run.strings),
            BackTo::ServerSettings => server_settings(run, pocket_sync),
            BackTo::Menu => ui::menu(&run.strings),
        }
    }

    /// The question to go back to when the server can't be used or RomM rejects the sign-in, for
    /// the server at `host`.
    fn question_to_fix(self, strings: &Strings, host: &str) -> PluginMessage {
        match self {
            BackTo::Options => ui::options(strings),
            BackTo::ServerSettings | BackTo::Menu => ui::connect(strings, host),
        }
    }
}

/// What the new-device questions are about: a device the Pocket's games and BIOS files weren't
/// recorded with (Architecture §13, rule 8).
enum NewDevice {
    /// Pairing with the server at `host` gave the Pocket a new device, not yet saved. Its sign-in is
    /// only ever sent to `host`.
    Paired { host: String, paired: Paired },
    /// Sync now, or Repair as `mode` says, found the manifest's games and BIOS files recorded with
    /// another device than the one in `server.json`, on the server at `host`.
    Recorded { host: String, mode: Mode },
}

impl NewDevice {
    /// The new-device question about it.
    fn question(&self, strings: &Strings) -> PluginMessage {
        match self {
            NewDevice::Paired { host, .. } => ui::new_device(strings, host),
            NewDevice::Recorded { host, .. } => ui::other_device_records(strings, host),
        }
    }
}

/// Checks the card is a Pocket's and gives the Pocket an ID if it has none, then returns the run,
/// shown in `locale`, with downloads kept in `staging` and save backups in `backups`, and its first
/// question. There's no run when the first question is `Exit`.
pub fn start(
    locale: &str,
    card: Card,
    staging: Staging,
    backups: Backups,
    pocket_sync: &mut impl PocketSync,
) -> (Option<Run>, PluginMessage) {
    // A run that was stopped may have left downloads behind.
    staging.empty();
    let strings = Strings::new(locale);
    let Some(pocket_id) = check_card(&strings, &card, pocket_sync) else {
        return (None, PluginMessage::Exit);
    };
    let mut run = Run {
        strings,
        card,
        staging,
        backups,
        pocket_id,
        asked: PluginMessage::Exit,
        new_device: None,
        collections: None,
        planned: None,
        conflicts: None,
    };
    let question = server_question(&run, pocket_sync);
    run.asked = question.clone();
    let run = (question != PluginMessage::Exit).then_some(run);
    (run, question)
}

/// Acts on Pocket Sync's reply and returns the next question.
pub fn handle(
    message: HostMessage,
    run: &mut Run,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let question = match message {
        HostMessage::Kill => PluginMessage::Exit,
        HostMessage::Answer { name, value } if run.asked.name() == Some(name.as_str()) => {
            answer(run, &name, &value, pocket_sync).unwrap_or_else(|| run.asked.clone())
        }
        // An answer to a question that isn't waiting is ignored.
        HostMessage::Answer { .. } => run.asked.clone(),
    };
    // Leaving the new-device questions drops the pairing they're about.
    if !matches!(
        question.name(),
        Some(ui::NEW_DEVICE | ui::UNPAIR_NEW_DEVICE)
    ) {
        run.new_device = None;
    }
    // Leaving the collection question drops the collections it offers.
    if question.name() != Some(ui::COLLECTION) {
        run.collections = None;
    }
    // Leaving the question asked before removing games drops the sync it's about: the next Sync
    // now plans afresh.
    if question.name() != Some(ui::CONFIRM_SYNC) {
        run.planned = None;
    }
    // Leaving the save conflict questions drops the conflicts left, and the sync they're part of:
    // the next sync asks again.
    if !question.name().is_some_and(ui::is_save_conflict) {
        run.conflicts = None;
    }
    run.asked = question.clone();
    question
}

/// Checks `card` is a Pocket's, removes leftover `.part` files, and returns the Pocket's ID, giving
/// it one if it has none. `None`, once the log says why, when the card can't be used.
fn check_card(
    strings: &Strings,
    card: &Card,
    pocket_sync: &mut impl PocketSync,
) -> Option<PocketId> {
    if !card.is_pocket_card() {
        pocket_sync.log(strings.get(Key::NotAPocketCard));
        return None;
    }
    card.remove_leftover_parts();
    match card.pocket_id() {
        Ok(pocket_id) => Some(pocket_id),
        Err(error) => {
            let (key, error) = match error {
                PocketIdError::Unreadable(error) => (Key::PocketIdUnreadable, error),
                PocketIdError::Mismatch(error) => (Key::PocketIdMismatch, error),
                PocketIdError::NotSaved(error) => (Key::PocketIdNotSaved, error),
            };
            log_file_error(strings, key, &[], &error, pocket_sync);
            None
        }
    }
}

/// The next question after `value` answered the question named `name`, or `None` when `value` isn't
/// one of its choices.
fn answer(
    run: &mut Run,
    name: &str,
    value: &str,
    pocket_sync: &mut impl PocketSync,
) -> Option<PluginMessage> {
    let strings = &run.strings;
    let question = match name {
        ui::SERVER => use_host(run, value, ui::bad_server, pocket_sync),
        ui::SERVER_FROM_SETTINGS => use_host(run, value, ui::bad_server_from_settings, pocket_sync),
        ui::BAD_SERVER_FROM_SETTINGS => match ui::chosen(strings, value)? {
            BadServerChoice::TryAgain => match saved_host(run, pocket_sync) {
                Ok(host) => ui::server_from_settings(strings, host.as_deref()),
                Err(end) => end,
            },
            BadServerChoice::Cancel => server_settings(run, pocket_sync),
        },
        ui::BAD_SERVER => match ui::chosen(strings, value)? {
            BadServerChoice::TryAgain => match saved_host(run, pocket_sync) {
                Ok(host) => ui::server(strings, host.as_deref()),
                Err(end) => end,
            },
            // Back to Options when an address is being changed; with none yet, there's nothing to
            // go back to.
            BadServerChoice::Cancel => match saved_host(run, pocket_sync) {
                Ok(Some(_)) => ui::options(strings),
                Ok(None) => PluginMessage::Exit,
                Err(end) => end,
            },
        },
        ui::CONNECT => match ui::chosen(strings, value)? {
            ConnectChoice::Connect => match saved_host(run, pocket_sync) {
                Ok(Some(host)) => connect(run, &host, pocket_sync),
                Ok(None) => ui::server(strings, None),
                Err(end) => end,
            },
            ConnectChoice::Options => ui::options(strings),
            ConnectChoice::Exit => PluginMessage::Exit,
        },
        ui::OPTIONS => match ui::chosen(strings, value)? {
            OptionsChoice::ChangeServer => match saved_host(run, pocket_sync) {
                Ok(host) => ui::server(strings, host.as_deref()),
                Err(end) => end,
            },
            OptionsChoice::Unpair => match saved_sign_in(run, pocket_sync) {
                Ok(Some(_)) => ask_to_unpair(run, ui::unpair, pocket_sync),
                Ok(None) => not_paired(strings, pocket_sync),
                Err(end) => end,
            },
            OptionsChoice::Back => server_question(run, pocket_sync),
        },
        ui::UNPAIR => match ui::chosen(strings, value)? {
            UnpairChoice::Unpair => unpair(run, BackTo::Options, pocket_sync),
            UnpairChoice::Cancel => ui::options(strings),
        },
        ui::NEW_DEVICE => match ui::chosen(strings, value)? {
            NewDeviceChoice::PairAsNewDevice => match run.new_device.take()? {
                NewDevice::Paired { host, paired } => {
                    save_pairing(run, &host, &paired, true, pocket_sync)
                }
                NewDevice::Recorded { mode, .. } => clear_records_and_sync(run, mode, pocket_sync),
            },
            NewDeviceChoice::Unpair => ask_to_unpair(run, ui::unpair_new_device, pocket_sync),
            NewDeviceChoice::Cancel => match run.new_device.as_ref()? {
                NewDevice::Paired { .. } => {
                    pocket_sync.log(strings.get(Key::NewDeviceCancelled));
                    server_question(run, pocket_sync)
                }
                NewDevice::Recorded { .. } => {
                    pocket_sync.log(strings.get(Key::OtherDeviceRecordsCancelled));
                    ui::menu(strings)
                }
            },
        },
        ui::UNPAIR_NEW_DEVICE => {
            let held = run.new_device.as_ref()?;
            match ui::chosen(strings, value)? {
                UnpairChoice::Unpair => match held {
                    NewDevice::Paired { host, paired } => {
                        unpair_with(run, host, &paired.sign_in, BackTo::Options, pocket_sync)
                    }
                    NewDevice::Recorded { .. } => unpair(run, BackTo::Menu, pocket_sync),
                },
                UnpairChoice::Cancel => held.question(strings),
            }
        }
        ui::MENU => match ui::chosen(strings, value)? {
            MenuChoice::SyncNow => sync_now(run, Mode::SyncNow, pocket_sync),
            MenuChoice::Settings => ui::settings(strings),
            MenuChoice::Exit => PluginMessage::Exit,
        },
        ui::SETTINGS => match ui::chosen(strings, value)? {
            SettingsChoice::SyncSettings => ui::settings_list(strings, SettingsList::SyncSettings),
            SettingsChoice::ServerSettings => server_settings(run, pocket_sync),
            SettingsChoice::Back => ui::menu(strings),
        },
        name if let Some(list) = ui::list_asked(name) => {
            match ui::chosen_in_list(strings, list, value)? {
                ListChoice::Games => ui::settings_list(strings, SettingsList::Games),
                ListChoice::Change(setting) => match run.card.setting(setting) {
                    Ok(on) => ui::setting(strings, setting, on),
                    Err(error) => server_file_unreadable(strings, error, pocket_sync),
                },
                ListChoice::SystemSaves => match run.card.system_saves_setting() {
                    Ok(setting) => ui::system_saves(strings, setting),
                    Err(error) => server_file_unreadable(strings, error, pocket_sync),
                },
                ListChoice::Memories => match run.card.memories_setting() {
                    Ok(setting) => ui::memories(strings, setting),
                    Err(error) => server_file_unreadable(strings, error, pocket_sync),
                },
                ListChoice::Back => match list {
                    SettingsList::SyncSettings => ui::settings(strings),
                    SettingsList::Games => ui::settings_list(strings, SettingsList::SyncSettings),
                },
            }
        }
        ui::SERVER_SETTINGS => match ui::chosen(strings, value)? {
            ServerSettingsChoice::ChangeCollection => match saved_server(run, pocket_sync) {
                Ok(Some((host, sign_in))) => {
                    let (user, asked_from) = (DeviceUser::ToRead, AskedFrom::ServerSettings);
                    ask_for_collection(run, &host, &sign_in, user, asked_from, pocket_sync)
                }
                Ok(None) => {
                    pocket_sync.log(strings.get(Key::NotPaired));
                    server_settings(run, pocket_sync)
                }
                Err(end) => end,
            },
            ServerSettingsChoice::ChangeServer => match saved_host(run, pocket_sync) {
                Ok(host) => ui::server_from_settings(strings, host.as_deref()),
                Err(end) => end,
            },
            ServerSettingsChoice::Repair => ui::repair(strings),
            ServerSettingsChoice::Unpair => match saved_sign_in(run, pocket_sync) {
                Ok(Some(_)) => ask_to_unpair(run, ui::unpair_from_settings, pocket_sync),
                Ok(None) => {
                    pocket_sync.log(strings.get(Key::NotPaired));
                    server_settings(run, pocket_sync)
                }
                Err(end) => end,
            },
            ServerSettingsChoice::Back => ui::settings(strings),
        },
        ui::REPAIR => match ui::chosen(strings, value)? {
            RepairChoice::Repair => sync_now(run, Mode::Repair, pocket_sync),
            RepairChoice::Back => server_settings(run, pocket_sync),
        },
        ui::UNPAIR_FROM_SETTINGS => match ui::chosen(strings, value)? {
            UnpairChoice::Unpair => unpair(run, BackTo::ServerSettings, pocket_sync),
            UnpairChoice::Cancel => server_settings(run, pocket_sync),
        },
        ui::COLLECTION => {
            let offered = run.collections.as_ref()?;
            let chosen = ui::chosen_collection(strings, &offered.labels, offered.page, value)?;
            match chosen {
                CollectionChoice::UseAnaloguePocket => use_analogue_pocket(run, pocket_sync),
                CollectionChoice::Collection(index) => {
                    let chosen = offered.others[index].clone();
                    choose_collection(run, chosen, pocket_sync)
                }
                CollectionChoice::Previous => turn_page(run, false),
                CollectionChoice::More => turn_page(run, true),
                CollectionChoice::Back => {
                    let (asked_from, host) = (offered.asked_from, offered.host.clone());
                    asked_from.back(run, &host, pocket_sync)
                }
            }
        }
        ui::CONFIRM_SYNC => match ui::chosen(strings, value)? {
            ConfirmSyncChoice::Sync => {
                let planned = run.planned.take()?;
                transfer(run, planned, pocket_sync)
            }
            ConfirmSyncChoice::ShowDetails => {
                run.planned.as_ref()?.log_details(strings, pocket_sync);
                run.asked.clone()
            }
            ConfirmSyncChoice::Cancel => {
                pocket_sync.log(strings.get(Key::SyncCancelled));
                ui::menu(strings)
            }
        },
        name if ui::is_save_conflict(name) => {
            let more = run.conflicts.as_ref()?.pending.len() > 1;
            let choice = ui::chosen_conflict(strings, value, more)?;
            answer_conflict(run, choice, pocket_sync)?
        }
        name if let Some(setting) = ui::setting_asked(name) => {
            match ui::chosen_setting(strings, setting, value)? {
                SettingChoice::Set(on) => change_setting(run, setting, on, pocket_sync),
                SettingChoice::Back => ui::settings_list(strings, ui::listed_in(setting)),
            }
        }
        ui::SYSTEM_SAVES => match ui::chosen(strings, value)? {
            SystemSavesChoice::Set(setting) => {
                change_system_saves_setting(run, setting, pocket_sync)
            }
            SystemSavesChoice::Back => ui::settings_list(strings, SettingsList::SyncSettings),
        },
        ui::MEMORIES => match ui::chosen(strings, value)? {
            MemoriesChoice::Set(setting) => change_memories_setting(run, setting, pocket_sync),
            MemoriesChoice::Back => ui::settings_list(strings, SettingsList::SyncSettings),
        },
        _ => return None,
    };
    Some(question)
}

/// Server settings, with the server's address and the Pocket collection read from `server.json`
/// (Architecture §5.5). `Exit`, once the log says why, when it can't be read.
fn server_settings(run: &Run, pocket_sync: &mut impl PocketSync) -> PluginMessage {
    let host = match saved_host(run, pocket_sync) {
        Ok(host) => host,
        Err(end) => return end,
    };
    let collection = match run.card.pocket_collection() {
        Ok(collection) => collection,
        Err(error) => return server_file_unreadable(&run.strings, error, pocket_sync),
    };
    let collection = collection
        .as_ref()
        .map(|collection| collection.name.as_str());
    ui::server_settings(&run.strings, host.as_deref(), collection)
}

/// Asks which of the user's collections the Pocket mirrors, `asked_from` Connect, Server settings
/// or Sync now, reading them from the server at `host` with `sign_in` (Architecture §5.1, step 7).
/// Only the user's own regular collections are offered, the user being the Pocket's device's, read
/// first unless `user` holds it already, and unless pairing didn't grant `devices.read`: then
/// every collection the user can see is. When they can't be read, says why and goes back where the
/// question was asked, or to Connect, which pairs again, when RomM rejects the sign-in.
fn ask_for_collection(
    run: &mut Run,
    host: &str,
    sign_in: &SignIn,
    user: DeviceUser,
    asked_from: AskedFrom,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let Some(base) = romm::base_url(host) else {
        pocket_sync.log(&strings.fill(Key::BadSavedHost, &[("host", host)]));
        return ui::connect(strings, host);
    };
    // Logged first: when the server can't be reached, Extism ends the call before anything else is.
    pocket_sync.log(&strings.fill(Key::ReadingCollections, &[("host", host)]));
    let user = match user {
        DeviceUser::Read(user) => user,
        DeviceUser::ToRead => match romm::signed_in_user(pocket_sync, &base, sign_in) {
            Ok(user) => user,
            Err(error) => return collections_unread(run, host, error, asked_from, pocket_sync),
        },
    };
    if user.is_none() {
        let needs = ("permissions", Permission::DevicesRead.name());
        pocket_sync.log(&strings.fill(Key::AllCollectionsListed, &[needs]));
    }
    let listed = match romm::collections(pocket_sync, &base, sign_in) {
        Ok(listed) => listed,
        Err(error) => return collections_unread(run, host, error, asked_from, pocket_sync),
    };
    let now = match run.card.pocket_collection() {
        Ok(now) => now.map(|now| now.name).filter(|name| !name.is_empty()),
        Err(error) => return server_file_unreadable(strings, error, pocket_sync),
    };
    let mut others: Vec<Collection> = listed
        .into_iter()
        .filter(|collection| user.is_none() || collection.user_id == user)
        .collect();
    // The user's own, found as RomM finds a name already taken: whatever its capitals. Without the
    // user, only a private one is surely theirs, since only its owner can see it; a public one
    // stays in the list, for the user to pick if it's theirs.
    let analogue_pocket = others
        .iter()
        .position(|collection| {
            let named = collection
                .name
                .trim_end()
                .eq_ignore_ascii_case(ANALOGUE_POCKET);
            named && (user.is_some() || !collection.is_public)
        })
        .map(|at| others.remove(at));
    others.sort_by_key(|collection| collection.name.to_lowercase());
    let named: Vec<(u64, &str)> = others
        .iter()
        .map(|collection| (collection.id, collection.name.as_str()))
        .collect();
    let labels = ui::collection_labels(strings, &named);
    let question = ui::collection(strings, now.as_deref(), &labels, 0);
    run.collections = Some(OfferedCollections {
        host: host.into(),
        asked_from,
        analogue_pocket,
        others,
        labels,
        page: 0,
        now,
    });
    question
}

/// Says why the user's collections couldn't be read, then goes back where the collection question
/// was asked, `asked_from`, or to Connect, which pairs again, when RomM rejects the sign-in.
fn collections_unread(
    run: &Run,
    host: &str,
    error: ListError,
    asked_from: AskedFrom,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    match error {
        ListError::Rejected => return list_failed(strings, host, error, pocket_sync),
        ListError::NotAllowed => {
            let needs = names(GAMES_PERMISSIONS);
            pocket_sync.log(&strings.fill(Key::GamesOff, &[("permissions", &needs)]));
        }
        ListError::Request(error) => pocket_sync.log(&failed_request_line(strings, host, error)),
    }
    asked_from.back(run, host, pocket_sync)
}

/// The collections the collection question offers, held in `Run::collections`.
fn offered_collections(run: &Run) -> &OfferedCollections {
    run.collections
        .as_ref()
        .expect("held while the collection question waits")
}

/// The collection question again, on the next page, or the one before.
fn turn_page(run: &mut Run, forward: bool) -> PluginMessage {
    let offered = run
        .collections
        .as_mut()
        .expect("held while the collection question waits");
    offered.page = match forward {
        true => offered.page + 1,
        false => offered.page.saturating_sub(1),
    };
    ui::collection(
        &run.strings,
        offered.now.as_deref(),
        &offered.labels,
        offered.page,
    )
}

/// Uses the user's collection named "Analogue Pocket", making it in RomM first when there's none.
/// When RomM says the user has one after all, as when it's public and the plugin can't tell whose
/// it is, reads the collections again. When it can't be made, says why and asks again.
fn use_analogue_pocket(run: &mut Run, pocket_sync: &mut impl PocketSync) -> PluginMessage {
    let strings = &run.strings;
    if let Some(existing) = &offered_collections(run).analogue_pocket {
        return choose_collection(run, existing.clone(), pocket_sync);
    }
    let (host, sign_in) = match saved_server(run, pocket_sync) {
        Ok(Some(saved)) => saved,
        Ok(None) => {
            pocket_sync.log(strings.get(Key::NotPaired));
            return server_question(run, pocket_sync);
        }
        Err(end) => return end,
    };
    let Some(base) = romm::base_url(&host) else {
        pocket_sync.log(&strings.fill(Key::BadSavedHost, &[("host", &host)]));
        return ui::connect(strings, &host);
    };
    let values = [("collection", ANALOGUE_POCKET), ("host", host.as_str())];
    pocket_sync.log(&strings.fill(Key::CreatingCollection, &values));
    match romm::create_collection(pocket_sync, &base, &sign_in, ANALOGUE_POCKET) {
        Ok(created) => choose_collection(run, created, pocket_sync),
        Err(CreateError::NameTaken) => {
            pocket_sync.log(&strings.fill(Key::CollectionExists, &values));
            // The device is read again, with the sign-in just read: `server.json` may have changed.
            let (user, asked_from) = (DeviceUser::ToRead, offered_collections(run).asked_from);
            ask_for_collection(run, &host, &sign_in, user, asked_from, pocket_sync)
        }
        Err(CreateError::Refused(ListError::NotAllowed)) => {
            let needs = ("permissions", Permission::CollectionsWrite.name());
            pocket_sync.log(&strings.fill(Key::CollectionOff, &[needs]));
            run.asked.clone()
        }
        Err(CreateError::Refused(ListError::Rejected)) => {
            list_failed(strings, &host, ListError::Rejected, pocket_sync)
        }
        Err(CreateError::Refused(ListError::Request(error))) => {
            pocket_sync.log(&failed_request_line(strings, &host, error));
            run.asked.clone()
        }
    }
}

/// Saves `chosen` as the Pocket collection, says so, and goes on from where the collection
/// question was asked. Ends the run when `server.json` can't be written.
fn choose_collection(
    run: &Run,
    chosen: Collection,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let pocket_collection = PocketCollection {
        id: chosen.id,
        name: chosen.name,
    };
    if let Err(error) = run.card.save_pocket_collection(&pocket_collection) {
        return end_run(strings, Key::CollectionNotSaved, &error, pocket_sync);
    }
    let collection = ("collection", pocket_collection.name.as_str());
    pocket_sync.log(&strings.fill(Key::CollectionChosen, &[collection]));
    offered_collections(run).asked_from.chosen(run, pocket_sync)
}

/// The menu, or first the collection question when the Pocket has no collection yet (Architecture
/// §5.1, step 7), on the server at `host` with `sign_in`, whose device belongs to `user`.
fn menu_or_collection(
    run: &mut Run,
    host: &str,
    sign_in: &SignIn,
    user: DeviceUser,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    match run.card.pocket_collection() {
        Ok(Some(_)) => ui::menu(&run.strings),
        Ok(None) => ask_for_collection(run, host, sign_in, user, AskedFrom::Connect, pocket_sync),
        Err(error) => server_file_unreadable(&run.strings, error, pocket_sync),
    }
}

/// Saves `setting` as `on` in `server.json`, keeping the rest of the file, says so, and shows the
/// question with its button again. A setting is only written when it changes, so one the file
/// leaves out keeps following its usual value.
fn change_setting(
    run: &Run,
    setting: Setting,
    on: bool,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    match run.card.setting(setting) {
        Ok(now) if now == on => return ui::settings_list(strings, ui::listed_in(setting)),
        Ok(_) => {}
        Err(error) => return server_file_unreadable(strings, error, pocket_sync),
    }
    let line = ui::setting_line(strings, Key::SettingSaved, setting, on);
    log_setting_saved(
        strings,
        run.card.save_setting(setting, on),
        &line,
        pocket_sync,
    );
    ui::settings_list(strings, ui::listed_in(setting))
}

/// Logs `line`, which says a setting's new value, when `saved` says it's saved, or why it isn't.
fn log_setting_saved(
    strings: &Strings,
    saved: Result<(), FileError>,
    line: &str,
    pocket_sync: &mut impl PocketSync,
) {
    match saved {
        Ok(()) => pocket_sync.log(line),
        Err(error) => {
            log_file_error(strings, Key::SettingNotSaved, &[], &error, pocket_sync);
        }
    }
}

/// Saves how to back up system saves, as `change_setting` saves a setting.
fn change_system_saves_setting(
    run: &Run,
    setting: SystemSavesSetting,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let list = ui::settings_list(strings, SettingsList::SyncSettings);
    match run.card.system_saves_setting() {
        Ok(now) if now == setting => return list,
        Ok(_) => {}
        Err(error) => return server_file_unreadable(strings, error, pocket_sync),
    }
    let line = ui::system_saves_saved(strings, setting);
    let saved = run.card.save_system_saves_setting(setting);
    log_setting_saved(strings, saved, &line, pocket_sync);
    list
}

/// Saves whose Memories to back up, as `change_setting` saves a setting.
fn change_memories_setting(
    run: &Run,
    setting: MemoriesSetting,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let list = ui::settings_list(strings, SettingsList::SyncSettings);
    match run.card.memories_setting() {
        Ok(now) if now == setting => return list,
        Ok(_) => {}
        Err(error) => return server_file_unreadable(strings, error, pocket_sync),
    }
    let line = ui::memories_line(strings, Key::SettingSaved, setting);
    let saved = run.card.save_memories_setting(setting);
    log_setting_saved(strings, saved, &line, pocket_sync);
    list
}

/// Offers to connect to the saved server, or asks for its address when there isn't one yet.
fn server_question(run: &Run, pocket_sync: &mut impl PocketSync) -> PluginMessage {
    match saved_host(run, pocket_sync) {
        Ok(Some(host)) => ui::connect(&run.strings, &host),
        Ok(None) => ui::server(&run.strings, None),
        Err(end) => end,
    }
}

/// The server's address in `romm-sync/server.json`, read each time so edits made while the plugin
/// waits are used. `None` when there's no file or no address in it. A file that can't be read is
/// logged and ends the run (the error is `Exit`): asking for the address instead would lead to
/// replacing a file that may hold the sign-in.
fn saved_host(
    run: &Run,
    pocket_sync: &mut impl PocketSync,
) -> Result<Option<String>, PluginMessage> {
    run.card
        .server_host()
        .map_err(|error| server_file_unreadable(&run.strings, error, pocket_sync))
}

/// The sign-in in `romm-sync/server.json`, read each time like the address. A file that can't be
/// read is logged and ends the run (the error is `Exit`).
fn saved_sign_in(
    run: &Run,
    pocket_sync: &mut impl PocketSync,
) -> Result<Option<SignIn>, PluginMessage> {
    run.card
        .sign_in()
        .map_err(|error| server_file_unreadable(&run.strings, error, pocket_sync))
}

/// RomM's ID for the Pocket's device in `romm-sync/server.json`, read each time like the address,
/// with or without a sign-in. A file that can't be read is logged and ends the run (the error is
/// `Exit`).
fn saved_device_id(
    run: &Run,
    pocket_sync: &mut impl PocketSync,
) -> Result<Option<String>, PluginMessage> {
    run.card
        .romm_device_id()
        .map_err(|error| server_file_unreadable(&run.strings, error, pocket_sync))
}

/// The address and sign-in in `server.json`, read each time like the address. `None` unless both
/// are there. A file that can't be read is logged and ends the run (the error is `Exit`).
fn saved_server(
    run: &Run,
    pocket_sync: &mut impl PocketSync,
) -> Result<Option<(String, SignIn)>, PluginMessage> {
    let host = saved_host(run, pocket_sync)?;
    let sign_in = saved_sign_in(run, pocket_sync)?;
    Ok(host.zip(sign_in))
}

/// Setting `setting`, as `server.json` saves it, for a sync, which says so with `key`'s line when
/// it isn't the usual value (Architecture §5.5). The error is the question the run ends with, when
/// `server.json` can't be read.
fn sync_setting(
    run: &Run,
    setting: Setting,
    key: Key,
    pocket_sync: &mut impl PocketSync,
) -> Result<bool, PluginMessage> {
    let on = match run.card.setting(setting) {
        Ok(on) => on,
        Err(error) => return Err(server_file_unreadable(&run.strings, error, pocket_sync)),
    };
    if on != setting.usual() {
        pocket_sync.log(&ui::setting_line(&run.strings, key, setting, on));
    }
    Ok(on)
}

/// Says `server.json` can't be read and why, and ends the run.
fn server_file_unreadable(
    strings: &Strings,
    error: FileError,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    end_run(strings, Key::ServerFileUnreadable, &error, pocket_sync)
}

/// Logs `key`'s line, saying why the file behind it can't be read or written as its `{reason}`,
/// and ends the run.
fn end_run(
    strings: &Strings,
    key: Key,
    error: &FileError,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    log_file_error(strings, key, &[], error, pocket_sync);
    PluginMessage::Exit
}

/// A log line that stands alone between headings. Pocket Sync shows an empty line with no height, so
/// this one holds a space that isn't dropped.
const BLANK_LINE: &str = "\u{a0}";

/// Logs the heading `title` that a sync, Repair or Unpair starts under, between two rules below a
/// blank line, so it's easy to find in a log that holds earlier ones: the plugin can't clear it. The rules are part of each
/// heading's text, fitted to its width in Pocket Sync's proportional font.
fn log_start(strings: &Strings, title: Key, pocket_sync: &mut impl PocketSync) {
    pocket_sync.log(BLANK_LINE);
    pocket_sync.log(strings.get(title));
}

/// Logs the heading `title` of a part of a sync, below a blank line.
fn log_section(strings: &Strings, title: Key, pocket_sync: &mut impl PocketSync) {
    pocket_sync.log(BLANK_LINE);
    let title = [("title", strings.get(title))];
    pocket_sync.log(&strings.fill(Key::SectionLine, &title));
}

/// Logs `title` as a heading.
fn log_heading(strings: &Strings, title: Key, pocket_sync: &mut impl PocketSync) {
    let title = [("title", strings.get(title))];
    pocket_sync.log(&strings.fill(Key::HeadingLine, &title));
}

/// Ends the open log line saying something is under way: with ✅ when it was `done`, or ❌
/// (Architecture §12).
fn end_line(strings: &Strings, done: bool, pocket_sync: &mut impl PocketSync) {
    let mark = match done {
        true => Key::EndDone,
        false => Key::EndFailed,
    };
    pocket_sync.write(&format!("{}\n", strings.get(mark)));
}

/// Logs `key`'s line, filled with `values`, saying why the file behind it can't be read or
/// written as its `{reason}`.
fn log_file_error(
    strings: &Strings,
    key: Key,
    values: &[(&str, &str)],
    error: &FileError,
    pocket_sync: &mut impl PocketSync,
) {
    let reason = ui::file_error(strings, error);
    pocket_sync.log(&ui::with_reason(strings, key, values, &reason));
}

/// Saves the address the user typed and connects to it. An answer that isn't an address, an empty
/// one included, offers Try again and Cancel, with `bad_address`, which knows where Cancel goes.
fn use_host(
    run: &mut Run,
    typed: &str,
    bad_address: fn(&Strings) -> PluginMessage,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let host = typed.trim();
    if romm::base_url(host).is_none() {
        return bad_address(strings);
    }
    if let Err(error) = run.card.save_server_host(host) {
        return end_run(strings, Key::ServerFileNotSaved, &error, pocket_sync);
    }
    connect(run, host, pocket_sync)
}

/// Checks the server at `host` is RomM `romm::minimum_version()` or newer and signs in, pairing
/// the Pocket if needed,
/// then shows the menu, or asks first when pairing gave the Pocket a new device. Otherwise says why
/// and offers to connect again.
fn connect(run: &mut Run, host: &str, pocket_sync: &mut impl PocketSync) -> PluginMessage {
    match check_server(&run.strings, host, pocket_sync) {
        Some(base) => sign_in(run, host, &base, pocket_sync),
        None => ui::connect(&run.strings, host),
    }
}

/// Checks the server at `host` is RomM `romm::minimum_version()` or newer, and returns the URL its
/// paths join onto. `None` once the log says why it can't be used.
fn check_server(
    strings: &Strings,
    host: &str,
    pocket_sync: &mut impl PocketSync,
) -> Option<BaseUrl> {
    // Logged first: when the server can't be reached, Extism ends the call before anything else is.
    pocket_sync.log(&strings.fill(Key::Connecting, &[("host", host)]));
    let Some(base) = romm::base_url(host) else {
        pocket_sync.log(&strings.fill(Key::BadSavedHost, &[("host", host)]));
        return None;
    };
    match romm::connect(pocket_sync, &base) {
        Ok(version) => {
            pocket_sync.log(&strings.fill(Key::Connected, &[("version", &version)]));
            Some(base)
        }
        Err(error) => {
            pocket_sync.log(&match error {
                ConnectError::Request(error) => failed_request_line(strings, host, error),
                ConnectError::NotRomm(status) => strings.fill(
                    Key::NotRomm,
                    &[("host", host), ("status", &status.to_string())],
                ),
                ConnectError::TooOld(version) => strings.fill(
                    Key::RommTooOld,
                    &[
                        ("host", host),
                        ("version", &version),
                        ("minimum", &romm::minimum_version()),
                    ],
                ),
            });
            None
        }
    }
}

/// Checks RomM still accepts the sign-in in `server.json`, pairing the Pocket when there's none or
/// RomM rejects it, then shows the menu, or asks first when pairing gave the Pocket a new device.
/// The sign-in is kept when the address changes, so a server that moved needs no pairing, and a
/// different server rejects it.
fn sign_in(
    run: &mut Run,
    host: &str,
    base: &BaseUrl,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let saved = match saved_sign_in(run, pocket_sync) {
        Ok(saved) => saved,
        Err(end) => return end,
    };
    if let Some(saved) = saved {
        match romm::check_sign_in(pocket_sync, base, &saved) {
            Ok(SignInCheck::Accepted { user }) => {
                pocket_sync.log(strings.get(Key::SignedIn));
                return menu_or_collection(run, host, &saved, DeviceUser::Read(user), pocket_sync);
            }
            Ok(SignInCheck::Rejected) => pocket_sync.log(strings.get(Key::SignInRejected)),
            Err(error) => return request_failed(strings, host, error, pocket_sync),
        }
    }
    pair(run, host, base, pocket_sync)
}

/// Pairs the Pocket with RomM: opens RomM's approval page and polls until the user approves or
/// denies it, or the code expires. Pocket Sync's Stop is the only way out while it polls. Saves
/// the sign-in and shows the menu, unless pairing gave the Pocket a different device from the one
/// in `server.json`: then it asks first, and saves nothing until the answer.
fn pair(
    run: &mut Run,
    host: &str,
    base: &BaseUrl,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let pending = match pairing::start(pocket_sync, base, run.pocket_id) {
        Ok(pending) => pending,
        Err(StartError::Busy) => {
            pocket_sync.log(strings.get(Key::PairingBusy));
            return ui::connect(strings, host);
        }
        Err(StartError::Request(error)) => {
            return request_failed(strings, host, error, pocket_sync);
        }
    };
    let code = ("code", pending.user_code.as_str());
    // Logged before the page is opened: when the browser can't open it, Pocket Sync ends the call.
    pocket_sync.log(&strings.fill(Key::Pairing, &[code]));
    let url = ("url", pending.approval_url.as_str());
    pocket_sync.log(&strings.fill(Key::PairingLink, &[url]));
    pocket_sync.open_url(&pending.approval_url);

    let mut interval = pairing::POLL_INTERVAL;
    let mut waited = Duration::ZERO;
    let expired = || strings.fill(Key::PairingExpired, &[code]);
    // Ends with the sign-in, or with the log line saying why there's none.
    let outcome = loop {
        pocket_sync.wait(interval);
        waited += interval;
        match pairing::poll(pocket_sync, base, &pending) {
            Ok(Poll::Approved(paired)) => break Ok(paired),
            Ok(Poll::Waiting) => {}
            Ok(Poll::TooFast) => interval += pairing::BACKOFF,
            Ok(Poll::Denied) => break Err(strings.get(Key::PairingDenied).into()),
            Ok(Poll::Expired) => break Err(expired()),
            Err(error) => break Err(failed_request_line(strings, host, error)),
        }
        // RomM stops waiting then too, so this only matters if it never says so.
        if waited >= pending.expires_in {
            break Err(expired());
        }
    };
    let paired = match outcome {
        Ok(paired) => paired,
        Err(reason) => {
            pocket_sync.log(&reason);
            return ui::connect(strings, host);
        }
    };

    // Read before saving, which replaces it.
    let saved = match saved_device_id(run, pocket_sync) {
        Ok(saved) => saved,
        Err(end) => return end,
    };
    if saved.is_some_and(|device_id| device_id != paired.sign_in.device_id()) {
        run.new_device = Some(NewDevice::Paired {
            host: host.into(),
            paired,
        });
        return ui::new_device(strings, host);
    }
    save_pairing(run, host, &paired, false, pocket_sync)
}

/// Saves the sign-in pairing with the server at `host` gave, says which features the permissions
/// granted leave off, and shows the menu, asking for a collection first when there's none. A
/// `new_device` starts fresh (Architecture §13, rule 8): the manifest's records and the collection,
/// which may be another server's, are cleared first, so a cut-off run never syncs them with the
/// new sign-in.
fn save_pairing(
    run: &mut Run,
    host: &str,
    paired: &Paired,
    new_device: bool,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    if new_device {
        if let Err(error) = clear_records(run, paired.sign_in.device_id(), pocket_sync) {
            return end_run(strings, Key::RecordsNotCleared, &error, pocket_sync);
        }
        if let Err(error) = run.card.forget_pocket_collection() {
            return end_run(strings, Key::SignInNotSaved, &error, pocket_sync);
        }
    }
    if let Err(error) = run.card.save_sign_in(&paired.sign_in) {
        return end_run(strings, Key::SignInNotSaved, &error, pocket_sync);
    }
    pocket_sync.log(strings.get(Key::Paired));
    log_missing_permissions(strings, &paired.permissions, pocket_sync);
    menu_or_collection(run, host, &paired.sign_in, DeviceUser::ToRead, pocket_sync)
}

/// Unpairs the Pocket with the address and sign-in in `server.json`, read again since the file may
/// have changed while the plugin waited for the answer.
fn unpair(run: &Run, back_to: BackTo, pocket_sync: &mut impl PocketSync) -> PluginMessage {
    match saved_server(run, pocket_sync) {
        Ok(Some((host, sign_in))) => unpair_with(run, &host, &sign_in, back_to, pocket_sync),
        Ok(None) => {
            pocket_sync.log(run.strings.get(Key::NotPaired));
            back_to.question(run, pocket_sync)
        }
        Err(end) => end,
    }
}

/// Clears the manifest's game and BIOS file records and moves it to RomM device `device_id`: Pair
/// as new device (Architecture §13, rule 8). The files stay on the Pocket, no longer managed, and
/// the backup holding the old records goes too. A manifest that can't be read is replaced by an
/// empty one, once the log says why; a backup that can't be read is left for the user to fix or
/// delete. With no manifest, or no records, there's nothing to clear: Sync now moves a manifest
/// without records to the Pocket's device. The error says why it can't be saved.
fn clear_records(
    run: &Run,
    device_id: &str,
    pocket_sync: &mut impl PocketSync,
) -> Result<(), FileError> {
    let strings = &run.strings;
    let mut manifest = match manifest::load(&run.card) {
        Ok(Some(recovered)) => recovered.into_inner(),
        Ok(None) => return Ok(()),
        Err(unreadable) => {
            let (key, error) = match unreadable {
                Unreadable::File(error) => (Key::ManifestReplaced, error),
                Unreadable::Backup(error) => (Key::ManifestBackupLeft, error),
            };
            log_file_error(strings, key, &[], &error, pocket_sync);
            // Neither is kept as the backup: `write_with_backup` keeps only a file it can read.
            return manifest::save(&run.card, &mut Manifest::new(device_id));
        }
    };
    if manifest.is_empty() {
        return Ok(());
    }
    manifest.clear(device_id);
    manifest::save_cleared(&run.card, &mut manifest)?;
    pocket_sync.log(strings.get(Key::RecordsCleared));
    Ok(())
}

/// Pair as new device, on the question Sync now and Repair ask about another device's records:
/// clears them for the device in `server.json`, then syncs as `mode` says.
fn clear_records_and_sync(
    run: &mut Run,
    mode: Mode,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let sign_in = match saved_sign_in(run, pocket_sync) {
        Ok(Some(sign_in)) => sign_in,
        Ok(None) => {
            pocket_sync.log(strings.get(Key::NotPaired));
            return server_question(run, pocket_sync);
        }
        Err(end) => return end,
    };
    if let Err(error) = clear_records(run, sign_in.device_id(), pocket_sync) {
        log_file_error(strings, Key::ManifestNotSaved, &[], &error, pocket_sync);
        return ui::menu(strings);
    }
    sync_now(run, mode, pocket_sync)
}

/// Asks before unpairing, with `question`, saying how many games and BIOS files it removes. Only
/// the manifest itself counts, never its backup, which Unpair deletes unread. When the manifest
/// can't be read, the log says why first, and the question says they stay.
fn ask_to_unpair(
    run: &Run,
    question: fn(&Strings, Option<OnPocket>) -> PluginMessage,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    let on_pocket = match manifest::load_without_backup(&run.card) {
        Ok(Some(manifest)) => Some(removal::on_pocket(&run.card, &manifest)),
        Ok(None) => Some(OnPocket::default()),
        Err(error) => {
            let key = Key::ManifestUnreadableAtUnpair;
            log_file_error(strings, key, &[], &error, pocket_sync);
            None
        }
    };
    question(strings, on_pocket)
}

/// Removes the games and BIOS files the manifest records, by the paths it records, and the leftovers
/// of cut-off copies, then deletes the manifest and its backup, for Unpair (Architecture §5.5). A
/// file that can't be deleted is logged and stays, and so does every file when the manifest can't
/// be read: the question already said why, so the log only says they stay. A manifest that can't be deleted is logged too, and the next Sync now
/// asks about it.
fn remove_from_pocket(run: &Run, pocket_sync: &mut impl PocketSync) {
    let strings = &run.strings;
    let manifest = match manifest::load_without_backup(&run.card) {
        Ok(manifest) => manifest,
        Err(_) => {
            pocket_sync.log(strings.get(Key::FilesLeftOnPocket));
            None
        }
    };
    run.card.remove_leftover_game_parts();
    if let Some(manifest) = manifest
        && !manifest.is_empty()
    {
        pocket_sync.log(strings.get(Key::RemovingFiles));
        let removed = removal::remove_all(&run.card, &manifest);
        for (path, error) in &removed.failed {
            log_file_error(
                strings,
                Key::FileNotRemoved,
                &[("path", path)],
                error,
                pocket_sync,
            );
        }
        log_not_in_assets(strings, &removed.not_in_assets, pocket_sync);
        let (games, bios_files) = (removed.games.to_string(), removed.bios_files.to_string());
        pocket_sync.log(&strings.fill(Key::GamesRemoved, &[("count", &games)]));
        pocket_sync.log(&strings.fill(Key::BiosRemoved, &[("count", &bios_files)]));
    }
    if let Err(error) = manifest::delete(&run.card) {
        log_file_error(strings, Key::ManifestNotDeleted, &[], &error, pocket_sync);
    }
}

/// Unpairs the Pocket with `sign_in`: checks the server at `host`, deletes the Pocket's device in
/// RomM, then the games and BIOS files the plugin put on the Pocket, the manifest, and the RomM
/// address and sign-in on the Pocket, and asks for a server's address. The Pocket keeps its ID and
/// its saves. When RomM doesn't delete the device, says why, changes nothing on the Pocket, and
/// goes back as `back_to` says. Takes the sign-in rather than reading it, so one pairing just
/// returned, not yet saved, works too.
fn unpair_with(
    run: &Run,
    host: &str,
    sign_in: &SignIn,
    back_to: BackTo,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let strings = &run.strings;
    log_start(strings, Key::StartingUnpair, pocket_sync);
    let Some(base) = check_server(strings, host, pocket_sync) else {
        return back_to.question_to_fix(strings, host);
    };
    pocket_sync.log(strings.get(Key::Unpairing));
    if let Err(error) = romm::delete_device(pocket_sync, &base, sign_in) {
        let needs = ("permissions", Permission::DevicesWrite.name());
        let rejected = error == DeleteDeviceError::Rejected;
        pocket_sync.log(&match error {
            DeleteDeviceError::Rejected => strings.get(Key::UnpairRejected).into(),
            DeleteDeviceError::NotAllowed => strings.fill(Key::UnpairNotAllowed, &[needs]),
            DeleteDeviceError::NoDevice => strings.get(Key::UnpairNoDevice).into(),
            DeleteDeviceError::Request(error) => failed_request_line(strings, host, error),
        });
        return match rejected {
            true => back_to.question_to_fix(strings, host),
            false => back_to.question(run, pocket_sync),
        };
    }
    // Before server.json goes: a run cut off in between keeps the sign-in, so the next Connect pairs
    // again, finds a new device, and offers Unpair again.
    remove_from_pocket(run, pocket_sync);
    if let Err(error) = run.card.delete_server_file() {
        return end_run(strings, Key::ServerFileNotDeleted, &error, pocket_sync);
    }
    pocket_sync.log(strings.get(Key::Unpaired));
    pocket_sync.log(strings.get(Key::UnpairComplete));
    ui::server(strings, None)
}

/// How a sync goes: as Sync now, which never reads the card's files, or as Repair, which reads them
/// back to check them (Architecture §5.5).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    SyncNow,
    Repair,
}

impl Mode {
    /// The heading a sync starts under.
    fn start(self) -> Key {
        match self {
            Mode::SyncNow => Key::StartingSync,
            Mode::Repair => Key::StartingRepair,
        }
    }

    /// The heading that says a sync ran to its end.
    fn complete(self) -> Key {
        match self {
            Mode::SyncNow => Key::SyncComplete,
            Mode::Repair => Key::RepairComplete,
        }
    }
}

/// The card as a sync plans it: Repair reads files back, Sync now never does.
struct CardFiles<'a> {
    card: &'a Card,
    mode: Mode,
}

impl OnCard for CardFiles<'_> {
    fn has(&self, path: &str) -> bool {
        self.card.has(path)
    }

    fn reads_back(&self) -> bool {
        self.mode == Mode::Repair
    }

    fn md5(&self, path: &str, size: u64) -> Result<Option<String>, FileError> {
        self.card.md5_if_size(path, size)
    }
}

/// Opens the manifest, reads the cores, checks the server, then plans the sync of the Pocket
/// collection against the manifest and the card, saying why for each game it skips, syncs the saves
/// of the games staying on the Pocket, and carries it out, asking first when it removes games.
/// Repair, as `mode` says, reads the card's files back as it plans, drops records that can't be
/// right, and cleans up after stopped syncs once the sync goes ahead. Shows the menu again, or goes
/// back to Connect when the Pocket isn't paired, the server can't be used or RomM rejects the
/// sign-in, here or while saves sync.
fn sync_now(run: &mut Run, mode: Mode, pocket_sync: &mut impl PocketSync) -> PluginMessage {
    log_start(&run.strings, mode.start(), pocket_sync);
    let (host, sign_in) = match saved_server(run, pocket_sync) {
        Ok(Some(saved)) => saved,
        Ok(None) => {
            pocket_sync.log(run.strings.get(Key::NotPaired));
            return server_question(run, pocket_sync);
        }
        Err(end) => return end,
    };
    // The card's files come first (Architecture §5.2, step 1). Planning reads the manifest.
    let (mut manifest, on_card) = match open_manifest(run, &host, &sign_in, mode, pocket_sync) {
        Ok(opened) => opened,
        Err(question) => return question,
    };
    let strings = &run.strings;
    let (platforms, bios_files) = match installed_platforms(run, pocket_sync) {
        Ok(installed) => installed,
        Err(end) => return end,
    };
    let unzipping = Key::UnzippingUnlistedZips;
    let unzip_unlisted = match sync_setting(run, Setting::UnlistedZips, unzipping, pocket_sync) {
        Ok(unzip_unlisted) => unzip_unlisted,
        Err(end) => return end,
    };
    let copy_bios = match sync_setting(run, Setting::BiosFiles, Key::NotCopyingBios, pocket_sync) {
        Ok(copy_bios) => copy_bios,
        Err(end) => return end,
    };
    let saves_on = match sync_setting(run, Setting::Saves, Key::NotSyncingSaves, pocket_sync) {
        Ok(saves_on) => saves_on,
        Err(end) => return end,
    };
    let system_saves_setting = match run.card.system_saves_setting() {
        Ok(system_saves_setting) => system_saves_setting,
        Err(error) => return server_file_unreadable(strings, error, pocket_sync),
    };
    let memories_setting = match run.card.memories_setting() {
        Ok(memories_setting) => memories_setting,
        Err(error) => return server_file_unreadable(strings, error, pocket_sync),
    };
    let saved_collection = match run.card.pocket_collection() {
        Ok(saved_collection) => saved_collection,
        Err(error) => return server_file_unreadable(strings, error, pocket_sync),
    };
    let Some(base) = check_server(strings, &host, pocket_sync) else {
        return ui::connect(strings, &host);
    };
    let Some(saved_collection) = saved_collection else {
        return ask_for_collection(
            run,
            &host,
            &sign_in,
            DeviceUser::ToRead,
            AskedFrom::SyncNow,
            pocket_sync,
        );
    };
    let saved_name = ("collection", saved_collection.name.as_str());
    // Logged first: when the server can't be reached, Extism ends the call before anything else is.
    log_section(strings, Key::SectionCheckingGames, pocket_sync);
    pocket_sync.log(&strings.fill(Key::ReadingCollection, &[saved_name, ("host", &host)]));
    let read = romm::collection(pocket_sync, &base, &sign_in, saved_collection.id);
    let pocket_collection = match read {
        Ok(Some(pocket_collection)) => pocket_collection,
        Ok(None) => {
            pocket_sync.log(&strings.fill(Key::CollectionGone, &[saved_name, ("host", &host)]));
            return ask_for_collection(
                run,
                &host,
                &sign_in,
                DeviceUser::ToRead,
                AskedFrom::SyncNow,
                pocket_sync,
            );
        }
        Err(error) => return list_failed(strings, &host, error, pocket_sync),
    };
    if pocket_collection.name != saved_collection.name {
        // Renamed in RomM. Saving the new name is only for the log, so it's no loss if it fails.
        let renamed = PocketCollection {
            id: pocket_collection.id,
            name: pocket_collection.name.clone(),
        };
        let _ = run.card.save_pocket_collection(&renamed);
    }
    let collection = ("collection", pocket_collection.name.as_str());
    let listed = romm::collection_games(pocket_sync, &base, &sign_in, pocket_collection.id);
    let games = match listed {
        Ok(games) => games,
        Err(error) => return list_failed(strings, &host, error, pocket_sync),
    };
    let count = games.len().to_string();
    pocket_sync.log(&strings.fill(Key::CollectionGames, &[collection, ("count", &count)]));
    let region_order = romm::region_order(pocket_sync, &base).unwrap_or_else(|error| {
        let order = ROMM_REGION_ORDER.join(", ");
        let reason = request_error(strings, &host, error);
        let values = [("order", order.as_str())];
        pocket_sync.log(&ui::with_reason(
            strings,
            Key::RegionOrderUnread,
            &values,
            &reason,
        ));
        ROMM_REGION_ORDER.map(String::from).to_vec()
    });
    let card_files = CardFiles {
        card: &run.card,
        mode,
    };
    // Repair's corrections to the records, kept in memory, and logged once the sync goes ahead.
    let dropped = match mode {
        Mode::Repair => {
            let mut dropped = repair::drop_bad_records(&mut manifest);
            dropped.extend(repair::keep_one_per_path(&mut manifest, &card_files));
            dropped
        }
        Mode::SyncNow => Vec::new(),
    };
    let system_saves = cores_to_back_up(&manifest, &games);
    let recorded_file = |id| manifest.game(id)?.file();
    let chosen = choose::choose(
        &games,
        &platforms,
        &region_order,
        unzip_unlisted,
        recorded_file,
    );
    let mut chosen_sets =
        choose_neo_geo_games(&run.card, strings, &games, unzip_unlisted, pocket_sync);
    let in_collection = games.iter().map(|game| game.id).collect();
    // Removed before anything is copied or renamed, which frees their paths.
    let removing = plan::removals(&manifest, &in_collection);
    // The games whose RomM file changed under the same ID. Their Pocket channel was on the old
    // contents, so their save goes to a new one only once the new file is on the Pocket (§10.1):
    // after the transfer when it copies it, or at a later sync.
    let changed_in_romm: BTreeSet<u64> = games
        .iter()
        .filter_map(|game| {
            let file = manifest.game(game.id)?.channel_file()?;
            let now = game.files.iter().find(|now| now.id == file.romm_file_id)?;
            (CopiedFrom::recorded(file) != CopiedFrom::in_romm(now)).then_some(game.id)
        })
        .collect();
    // The Neo Geo games whose program RomM has no hash of now, whatever it had when the game was copied: RomM
    // finds its channels by the hash it has now (§10.1).
    let not_hashed_in_romm: BTreeSet<u64> = games
        .iter()
        .filter(|game| {
            let record = manifest.game(game.id).filter(|record| record.is_neo_geo());
            let recorded = record
                .and_then(GameRecord::channel_file)
                .filter(|file| file.source == Source::File);
            let now =
                recorded.and_then(|file| game.files.iter().find(|now| now.id == file.romm_file_id));
            now.is_some_and(|now| now.md5_hash.is_none())
        })
        .map(|game| game.id)
        .collect();
    let mut to_copy = Vec::new();
    let mut sets = Vec::new();
    let mut renames = Vec::new();
    let mut adopts = Vec::new();
    let mut on_pocket = 0;
    let mut in_the_way = 0;
    // The platforms of the games on the Pocket once this sync is done, whose BIOS files it needs.
    // Games it removes don't count (Architecture §9.5, step 1).
    let mut games_platforms = BTreeSet::new();
    // The RomM systems of the Neo Geo games among them, by RomM's ID, each with its folder's name:
    // their BIOS files may come from the `neogeo.zip` there.
    let mut neo_geo_systems = BTreeMap::new();
    for (game, chosen) in games.into_iter().zip(chosen) {
        if let Some(chosen_set) = chosen_sets.remove(&game.id) {
            let choice = match chosen_set {
                Ok(choice) => choice,
                Err(skip) => {
                    pocket_sync.log(&skip_line(strings, &game, &skip));
                    continue;
                }
            };
            let (id, records) = (game.id, &mut manifest);
            sets.push((id, choice.clone()));
            let folder = game.platform_fs_slug.as_ref().unwrap_or(&game.system);
            let system = game.platform_id.map(|id| (id, folder.clone()));
            let planned = plan_neo_geo_game(
                strings,
                game,
                choice,
                records,
                &removing,
                &card_files,
                pocket_sync,
            );
            let skipped = matches!(planned, SetPlanned::InTheWay | SetPlanned::Skipped);
            match planned {
                SetPlanned::Files { adopt, copy } => {
                    adopts.extend(adopt);
                    to_copy.extend(copy.map(|copy| *copy));
                }
                SetPlanned::Rename { rename, copy } => {
                    renames.push(rename);
                    to_copy.extend(copy.map(|copy| *copy));
                }
                SetPlanned::OnPocket => on_pocket += 1,
                SetPlanned::InTheWay => in_the_way += 1,
                SetPlanned::Skipped => {}
            }
            // One skipped stays on the Pocket as it is, if it's there.
            if skipped && manifest.game(id).is_none() {
                continue;
            }
            games_platforms.insert(NEO_GEO_PLATFORM.to_string());
            neo_geo_systems.extend(system);
            continue;
        }
        let choice = match chosen {
            Ok(choice) => choice,
            Err(skip) => {
                pocket_sync.log(&skip_line(strings, &game, &skip));
                continue;
            }
        };
        let name = game.log_name();
        // A game already on the Pocket stays in its folder, and keeps the platform it's recorded
        // for, which isn't the one it would go to now if a core that comes first was installed.
        let recorded = manifest.game(game.id).and_then(|record| {
            let at = AssetPath::new(&record.file()?.path)?;
            Some((at.folder().to_string(), record.platform.clone()))
        });
        let (choice, platform) = match recorded {
            Some((folder, platform)) => (choice.in_folder(&folder), platform),
            None => {
                let platform = choice.platform.to_string();
                (choice, platform)
            }
        };
        if let Some(record) = manifest.game_mut(game.id)
            && record.name != name
        {
            record.name = name.clone();
        }
        let stays = manifest
            .game(game.id)
            .is_some_and(|record| record.is_on_card(|path| run.card.has(path)));
        let plan = plan::plan(game.id, &choice, &manifest, &removing, &card_files);
        if stays || matches!(plan, Plan::Add | Plan::ReAdd | Plan::Adopt(_)) {
            games_platforms.insert(platform.clone());
        }
        match plan {
            Plan::OnPocket => {
                on_pocket += 1;
                // Renamed in RomM without changing its name on the card, as a zip is when the file
                // inside keeps its name.
                if let Some(file) = manifest.game_mut(game.id).and_then(GameRecord::file_mut)
                    && file.romm_file_id == choice.file.id
                    && file.romm_file_name != choice.file.name
                {
                    file.romm_file_name = choice.file.name.clone();
                }
            }
            Plan::Rename { from, to } => renames.push(ToRename {
                game_id: game.id,
                name,
                rename: Rename::File {
                    from,
                    to,
                    romm_file_name: choice.file.name,
                },
            }),
            Plan::RenameBlocked(path) => {
                let values = [("game", name.as_str()), ("path", path.as_str())];
                pocket_sync.log(&strings.fill(Key::RenameBlocked, &values));
            }
            Plan::NotInAssets(path) => {
                pocket_sync.log(&strings.fill(Key::NotInAssets, &[("path", &path)]));
            }
            Plan::InTheWay => {
                in_the_way += 1;
                let values = [("game", name.as_str()), ("path", choice.path.as_str())];
                pocket_sync.log(&strings.fill(Key::InTheWay, &values));
            }
            Plan::SamePath(other) => log_same_path(strings, &manifest, &name, other, pocket_sync),
            Plan::Add => to_copy.push(ToCopy::new(game, choice, CopyKind::Add, platform)),
            Plan::ReAdd => to_copy.push(ToCopy::new(game, choice, CopyKind::ReAdd, platform)),
            Plan::Update(at) => {
                to_copy.push(ToCopy::new(game, choice, CopyKind::Update(at), platform));
            }
            Plan::Replace(old) => {
                to_copy.push(ToCopy::new(game, choice, CopyKind::Replace(old), platform));
            }
            Plan::Damaged(at) => {
                to_copy.push(ToCopy::new(game, choice, CopyKind::Repair(at), platform));
            }
            Plan::Adopt(path) => {
                adopts.extend(to_adopt(&manifest, &game, &choice, &platform, &path, None));
            }
            Plan::AdoptReplacing(old) => {
                let path = &choice.path;
                adopts.extend(to_adopt(
                    &manifest,
                    &game,
                    &choice,
                    &platform,
                    path,
                    Some(old),
                ));
            }
            Plan::NoHash => {
                let values = [("game", name.as_str()), ("path", choice.path.as_str())];
                pocket_sync.log(&strings.fill(Key::NoHash, &values));
            }
            Plan::NotReadBack(path, error) => {
                let values = [("game", name.as_str()), ("path", path.as_str())];
                log_file_error(strings, Key::NotReadBack, &values, &error, pocket_sync);
            }
        }
    }
    if on_pocket > 0 {
        let count = on_pocket.to_string();
        pocket_sync.log(&strings.fill(Key::GamesOnPocket, &[("count", &count)]));
    }
    // Repair would adopt those identical to RomM's, as a stopped sync leaves them.
    if mode == Mode::SyncNow && in_the_way > 0 {
        let count = in_the_way.to_string();
        let line = ui::repair_line(strings, Key::InTheWayRepair, &[("count", &count)]);
        pocket_sync.log(&line);
    }
    let copying = Copying {
        host: &host,
        base: &base,
        sign_in: &sign_in,
    };
    let mut summary = Summary::default();
    let bios = match copy_bios {
        true => {
            let needed = bios::needed(&bios_files, &games_platforms);
            summary.bios = Some(BiosCount::before(&run.card, &needed));
            let matched = match_bios_files(
                run,
                &copying,
                &manifest,
                &needed,
                &neo_geo_systems,
                &card_files,
                pocket_sync,
            );
            match matched {
                Ok(matched) => matched,
                Err(end) => return end,
            }
        }
        false => BiosPlanned::default(),
    };
    let mut planned = PlannedSync {
        mode,
        counted: summary,
        system_saves_setting,
        system_saves,
        memories_setting,
        collection: pocket_collection.name,
        host,
        base,
        sign_in,
        dropped,
        games_before: recorded_files(&manifest),
        saves_stopped: false,
        held: BTreeMap::new(),
        manifest,
        on_card,
        removing,
        renames,
        adopts,
        bios_adopts: bios.adopts,
        bios_files: bios.to_copy,
        games: to_copy,
        chosen_sets: sets,
    };
    // Before the question about removing games, and the transfer (Architecture §5.2, step 4), on
    // the files the games were copied from, a game being removed included: its save is synced one
    // last time (§10.6).
    let removing = &planned.removing;
    // No games when saves are skipped in Settings; the sync then leaves them alone after the
    // transfer too.
    let mut games = Vec::new();
    if saves_on {
        for id in &changed_in_romm {
            let name = planned
                .manifest
                .game(*id)
                .map_or("", |game| game.name.as_str());
            pocket_sync.log(&strings.fill(Key::SaveWaitsForFile, &[("game", name)]));
        }
        games = save_games(&planned.manifest, |id| !changed_in_romm.contains(&id));
        for game in &mut games {
            game.file_not_hashed |= not_hashed_in_romm.contains(&game.game_id);
        }
    }
    let to_sync = SavesToSync {
        games,
        sharing: saves::sharing(&planned.manifest, |id| removing.contains(&id)),
        removing,
    };
    let copying = Copying {
        host: &planned.host,
        base: &planned.base,
        sign_in: &planned.sign_in,
    };
    let (manifest, on_card) = (&mut planned.manifest, &mut planned.on_card);
    let pass = match sync_saves(run, &copying, manifest, on_card, to_sync, pocket_sync) {
        Ok(pass) => pass,
        Err(end) => return end,
    };
    planned.counted.saves = saves_on.then_some(pass.counted);
    planned.saves_stopped = !pass.go_on || !saves_on;
    // Held until their saves are synced one last time (§9.3, Hold), unless saves are skipped. A Neo
    // Geo game recorded without its instance JSON, as a build from before saves synced did, or
    // without its program, as Repair does when it can't copy it, has no save the plugin can sync,
    // so nothing holds it.
    if saves_on {
        let saveless = |id| {
            let record = planned.manifest.game(id);
            record.is_some_and(|record| {
                let syncs = record.save_named_after().is_some() && record.channel_file().is_some();
                record.is_neo_geo() && !syncs
            })
        };
        planned.held = (planned.removing.iter())
            .filter(|&&id| !pass.settled.contains(&id) && !saveless(id))
            .map(|&id| match pass.conflicted.contains(&id) {
                true => (id, Hold::Conflict),
                false => (id, Hold::NotSynced),
            })
            .collect();
    }
    let then = AfterConflicts::Transfer(Box::new(planned));
    ask_or_go_on(run, pass.conflicts, then, pocket_sync)
}

/// The files of each Neo Geo game in `games`, or why it's skipped, by the game's ID. The Neo Geo
/// core's instance JSONs, which they're chosen by, are read from `card` only when there are any.
/// `unzip_unlisted` is as `choose_sets` takes it.
fn choose_neo_geo_games(
    card: &Card,
    strings: &Strings,
    games: &[Game],
    unzip_unlisted: bool,
    pocket_sync: &mut impl PocketSync,
) -> HashMap<u64, Result<SetChoice, Skip>> {
    let neo_geo: Vec<&Game> = games
        .iter()
        .filter(|game| platforms::is_neo_geo(&game.system))
        .collect();
    if neo_geo.is_empty() {
        return HashMap::new();
    }
    let instance_jsons = neo_geo_instance_jsons(card, strings, pocket_sync);
    let instance_jsons = instance_jsons.as_ref().map_err(|why| *why);
    let chosen = choose_sets(neo_geo.iter().copied(), instance_jsons, unzip_unlisted);
    neo_geo.iter().map(|game| game.id).zip(chosen).collect()
}

/// What a sync does with a Neo Geo game.
enum SetPlanned {
    /// Repair records some of its files as they are, and the rest are copied.
    Files {
        adopt: Option<ToAdopt>,
        copy: Option<Box<ToCopy>>,
    },
    /// `copy` goes to its new folder once it's renamed.
    Rename {
        rename: ToRename,
        copy: Option<Box<ToCopy>>,
    },
    OnPocket,
    /// Nothing, as the log says: something is where one of its files goes.
    InTheWay,
    /// Nothing, as the log says.
    Skipped,
}

/// Plans Neo Geo game `game`, chosen as `choice`, and says why when it's skipped. Its record in
/// `manifest`, if any, gets RomM's name for it. `removing` and `card` are as `plan::plan_set` takes
/// them.
fn plan_neo_geo_game(
    strings: &Strings,
    game: Game,
    choice: SetChoice,
    manifest: &mut Manifest,
    removing: &BTreeSet<u64>,
    card: &CardFiles,
    pocket_sync: &mut impl PocketSync,
) -> SetPlanned {
    let name = game.log_name();
    if let Some(record) = manifest.game_mut(game.id) {
        record.name = name.clone();
    }
    let to_copy = |game, files: Vec<Choice>, kind| {
        (!files.is_empty()).then(|| Box::new(ToCopy::set(game, files, kind)))
    };
    match plan::plan_set(game.id, &choice, manifest, removing, card) {
        SetPlan::Files { copy, kind, adopt } => {
            let adopt = (!adopt.is_empty()).then(|| adopt_set(manifest, &game, &adopt));
            let copy = to_copy(game, copy, kind);
            return SetPlanned::Files { adopt, copy };
        }
        SetPlan::Rename { moves, moved, copy } => {
            let folder = choice.folder_path;
            let rename = ToRename {
                game_id: game.id,
                name,
                rename: Rename::Set {
                    moves,
                    moved,
                    folder,
                },
            };
            let copy = to_copy(game, copy, SetCopyKind::Repair);
            return SetPlanned::Rename { rename, copy };
        }
        SetPlan::RenameBlocked(path) => {
            let values = [("game", name.as_str()), ("path", path.as_str())];
            pocket_sync.log(&strings.fill(Key::FolderRenameBlocked, &values));
        }
        SetPlan::OnPocket => return SetPlanned::OnPocket,
        SetPlan::InTheWay(path) => {
            let values = [("game", name.as_str()), ("path", path.as_str())];
            pocket_sync.log(&strings.fill(Key::InTheWay, &values));
            return SetPlanned::InTheWay;
        }
        SetPlan::NoHash(path) => {
            let values = [("game", name.as_str()), ("path", path.as_str())];
            pocket_sync.log(&strings.fill(Key::NoHash, &values));
        }
        SetPlan::NotReadBack(path, error) => {
            let values = [("game", name.as_str()), ("path", path.as_str())];
            log_file_error(strings, Key::NotReadBack, &values, &error, pocket_sync);
        }
        SetPlan::SamePath(other) => log_same_path(strings, manifest, &name, other, pocket_sync),
        SetPlan::NotInAssets(path) => {
            pocket_sync.log(&strings.fill(Key::NotInAssets, &[("path", &path)]));
        }
    }
    SetPlanned::Skipped
}

/// Says game `name` is skipped since game `other` of `manifest` is where it would go.
fn log_same_path(
    strings: &Strings,
    manifest: &Manifest,
    name: &str,
    other: u64,
    pocket_sync: &mut impl PocketSync,
) {
    let first = manifest
        .game(other)
        .map_or("", |record| record.name.as_str());
    pocket_sync.log(&strings.fill(Key::SamePath, &[("game", name), ("first", first)]));
}

/// Save conflicts to ask about, one at a time, and the sync to go on with once they're answered.
struct Conflicts {
    /// The first is the one asked about.
    pending: VecDeque<SaveConflict>,
    then: AfterConflicts,
}

/// What a sync does once its save conflicts are answered.
enum AfterConflicts {
    /// They were found before the transfer: it asks before removing games, or transfers
    /// (Architecture §5.2, steps 5 and 6).
    Transfer(Box<PlannedSync>),
    /// They were the new games', found after the transfer: it finishes.
    Finish(Box<Finishing>),
}

impl AfterConflicts {
    /// The RomM server the sync is with, the manifest it's working on, and the manifest as the
    /// card holds it, which each save change is written to at once.
    fn parts(&mut self) -> (Copying<'_>, &mut Manifest, &mut Option<Manifest>) {
        let (host, base, sign_in, manifest, on_card) = match self {
            AfterConflicts::Transfer(planned) => (
                &planned.host,
                &planned.base,
                &planned.sign_in,
                &mut planned.manifest,
                &mut planned.on_card,
            ),
            AfterConflicts::Finish(finishing) => (
                &finishing.host,
                &finishing.base,
                &finishing.sign_in,
                &mut finishing.manifest,
                &mut finishing.on_card,
            ),
        };
        let copying = Copying {
            host,
            base,
            sign_in,
        };
        (copying, manifest, on_card)
    }

    /// What the sync has done so far.
    fn summary(&mut self) -> &mut Summary {
        match self {
            AfterConflicts::Transfer(planned) => &mut planned.counted,
            AfterConflicts::Finish(finishing) => &mut finishing.summary,
        }
    }
}

/// A sync whose transfer is done, waiting on the new games' save conflicts before it finishes.
struct Finishing {
    mode: Mode,
    summary: Summary,
    host: String,
    base: BaseUrl,
    sign_in: SignIn,
    manifest: Manifest,
    on_card: Option<Manifest>,
}

/// Asks about the first of `conflicts`, keeping the rest and `then`, or, with none, goes on with
/// `then`.
fn ask_or_go_on(
    run: &mut Run,
    conflicts: VecDeque<SaveConflict>,
    then: AfterConflicts,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let Some(first) = conflicts.front() else {
        return go_on(run, then, pocket_sync);
    };
    let question = conflict_question(&run.strings, first, conflicts.len() > 1);
    run.conflicts = Some(Conflicts {
        pending: conflicts,
        then,
    });
    question
}

/// Goes on with a sync once its save conflicts are answered: backs up system saves and Memories,
/// then asks before removing games, or transfers, or, after the transfer, shows the menu.
fn go_on(run: &mut Run, then: AfterConflicts, pocket_sync: &mut impl PocketSync) -> PluginMessage {
    let mut planned = match then {
        AfterConflicts::Transfer(planned) => *planned,
        AfterConflicts::Finish(finishing) => {
            return finish(run, finishing.mode, &finishing.summary, pocket_sync);
        }
    };
    // While a system whose last game is leaving still has it (§10.9).
    planned.counted.system_saves = match back_up_system_saves(run, &planned, pocket_sync) {
        Ok(counted) => counted,
        Err(end) => return end,
    };
    // While the games still have the names their Memories were made under (§10.8).
    planned.counted.memories = match back_up_memories(run, &planned, pocket_sync) {
        Ok(counted) => counted,
        Err(end) => return end,
    };
    hold_games(&run.strings, &mut planned, pocket_sync);
    if planned.removing.is_empty() {
        return transfer(run, planned, pocket_sync);
    }
    let summary = planned.summary(&run.strings, &planned.collection);
    let question = ui::confirm_sync(&run.strings, &summary);
    run.planned = Some(planned);
    question
}

/// Ends a sync that ran to its end, even if the log says why some of it couldn't be done: says it's
/// complete, below its `summary`, and shows the menu. One that stopped before says why instead.
fn finish(
    run: &Run,
    mode: Mode,
    summary: &Summary,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    summary.log(&run.strings, &run.card, pocket_sync);
    pocket_sync.log(run.strings.get(mode.complete()));
    ui::menu(&run.strings)
}

/// Backs up the system saves `planned` says to, and returns how that went, for the summary. The
/// error is the question the sync ends with.
fn back_up_system_saves(
    run: &Run,
    planned: &PlannedSync,
    pocket_sync: &mut impl PocketSync,
) -> Result<Option<SystemSavesCount>, PluginMessage> {
    let copying = Copying {
        host: &planned.host,
        base: &planned.base,
        sign_in: &planned.sign_in,
    };
    system_saves::back_up(
        &run.strings,
        &run.card,
        &copying,
        &snapshots::pocket_label(run.pocket_id),
        planned.system_saves_setting,
        &planned.system_saves,
        pocket_sync,
    )
}

/// Backs up the Memories `planned` says to, and returns how that went, for the summary. The error is the question the sync ends with.
fn back_up_memories(
    run: &Run,
    planned: &PlannedSync,
    pocket_sync: &mut impl PocketSync,
) -> Result<Option<MemoriesCount>, PluginMessage> {
    let copying = Copying {
        host: &planned.host,
        base: &planned.base,
        sign_in: &planned.sign_in,
    };
    memories::back_up(
        &run.strings,
        &run.card,
        &copying,
        &planned.manifest,
        planned.memories_setting,
        pocket_sync,
    )
}

/// Why a game being removed stays on the Pocket for now (Architecture §9.3, Hold).
enum Hold {
    /// Its save conflict isn't settled.
    Conflict,
    /// Its save's last sync failed, or saves stopped syncing before it.
    NotSynced,
}

/// Keeps the games of `planned` whose saves weren't synced one last time on the Pocket, out of the
/// games it removes, saying so for each: they're removed by the sync that syncs them (Architecture
/// §9.3, Hold). A path such a game holds stays taken, so a game planned to go there isn't copied
/// or renamed there, nor recorded there by Repair.
fn hold_games(strings: &Strings, planned: &mut PlannedSync, pocket_sync: &mut impl PocketSync) {
    let mut held_paths = Vec::new();
    for (id, hold) in &planned.held {
        if !planned.removing.remove(id) {
            continue;
        }
        let Some(record) = planned.manifest.game(*id) else {
            continue;
        };
        let key = match hold {
            Hold::Conflict => Key::GameHeld,
            Hold::NotSynced => Key::GameHeldUnsynced,
        };
        pocket_sync.log(&strings.fill(key, &[("game", &record.name)]));
        for file in &record.files {
            held_paths.push((file.path.clone(), record.name.clone()));
        }
    }
    let holder = |path: &str| {
        let held = held_paths
            .iter()
            .find(|(held, _)| card::same_path(held, path));
        held.map(|(path, name)| (path.clone(), name.clone()))
    };
    let mut blocked = Vec::new();
    planned.games.retain(|copy| {
        let mut choices = copy.choices().iter();
        match choices.find_map(|choice| holder(&choice.path)) {
            Some(held) => {
                blocked.push((copy.game.log_name(), held));
                false
            }
            None => true,
        }
    });
    planned.renames.retain(
        |rename| match rename.targets().into_iter().find_map(holder) {
            Some(held) => {
                blocked.push((rename.name.clone(), held));
                false
            }
            None => true,
        },
    );
    planned.adopts.retain(|adopt| {
        let mut files = adopt.record.files.iter();
        match files.find_map(|file| holder(&file.path)) {
            Some(held) => {
                blocked.push((adopt.record.name.clone(), held));
                false
            }
            None => true,
        }
    });
    for (game, (path, held)) in blocked {
        let values = [("game", game.as_str()), ("held", &held), ("path", &path)];
        pocket_sync.log(&strings.fill(Key::HeldPathTaken, &values));
    }
}

/// The question about save conflict `conflict`, with the buttons for all the rest when `more`
/// conflicts follow (Architecture §5.4).
fn conflict_question(strings: &Strings, conflict: &SaveConflict, more: bool) -> PluginMessage {
    let size = save_size_text(strings, conflict.pocket_size.unwrap_or(0));
    let pocket = match conflict.sides.pocket {
        Change::Changed => strings.fill(Key::SaveConflictPocketChanged, &[("size", &size)]),
        Change::Deleted => strings.get(Key::SaveConflictPocketDeleted).into(),
        Change::New => strings.fill(Key::SaveConflictPocketNew, &[("size", &size)]),
    };
    let created_at = conflict
        .current
        .as_ref()
        .map_or("", |current| &current.created_at);
    let time = romm_time(strings, created_at);
    let romm = match conflict.sides.romm {
        Change::Changed => strings.fill(Key::SaveConflictRommChanged, &[("time", &time)]),
        Change::Deleted => strings.get(Key::SaveConflictRommDeleted).into(),
        Change::New => strings.fill(Key::SaveConflictRommNew, &[("time", &time)]),
    };
    let game = &conflict.game;
    ui::save_conflict(strings, game.game_id, &game.name, &pocket, &romm, more)
}

/// `created_at`, a time RomM wrote as RFC 3339, to the minute: `2026-11-17 21:40 UTC`. RomM writes
/// UTC; any other time is shown as RomM wrote it, rather than labelled UTC.
fn romm_time(strings: &Strings, created_at: &str) -> String {
    let utc = created_at.ends_with('Z') || created_at.ends_with("+00:00");
    match (utc, created_at.get(..10), created_at.get(11..16)) {
        (true, Some(date), Some(time)) => {
            strings.fill(Key::SaveConflictTime, &[("date", date), ("time", time)])
        }
        _ => created_at.replacen('T', " ", 1),
    }
}

/// A save's size, `bytes`, in words, counting a KB as 1024 bytes, as save sizes are powers of two:
/// a 32768-byte save is `32 KB`.
fn save_size_text(strings: &Strings, bytes: u64) -> String {
    let size = bytes.div_ceil(1024).to_string();
    strings.fill(Key::SizeKb, &[("size", &size)])
}

/// Acts on `choice`, the answer to the save conflict question waiting: keeps the copy it says, for
/// this conflict or, for all the rest, every one left, or skips it for now. Then asks about the next,
/// or goes on with the sync. `None` when no conflicts wait.
fn answer_conflict(
    run: &mut Run,
    choice: SaveConflictChoice,
    pocket_sync: &mut impl PocketSync,
) -> Option<PluginMessage> {
    let mut conflicts = run.conflicts.take()?;
    while let Some(conflict) = conflicts.pending.pop_front() {
        let Some(keep) = choice.keep() else {
            log_conflicts_left(&run.strings, [&conflict], pocket_sync);
            break;
        };
        let resolved = resolve_conflict(run, &mut conflicts.then, &conflict, keep, pocket_sync);
        let go_on = match resolved {
            Ok(Resolved { go_on, settled }) => {
                if settled && let AfterConflicts::Transfer(planned) = &mut conflicts.then {
                    planned.held.remove(&conflict.game.game_id);
                }
                go_on
            }
            Err(end) => return Some(end),
        };
        match go_on {
            true => {}
            // Saves stopped syncing: the rest come back next sync.
            false => {
                log_conflicts_left(&run.strings, &conflicts.pending, pocket_sync);
                conflicts.pending.clear();
                if let AfterConflicts::Transfer(planned) = &mut conflicts.then {
                    planned.saves_stopped = true;
                }
            }
        }
        if !choice.for_all() {
            break;
        }
    }
    Some(ask_or_go_on(
        run,
        conflicts.pending,
        conflicts.then,
        pocket_sync,
    ))
}

impl SaveConflictChoice {
    /// The copy it keeps, or `None` to skip for now.
    fn keep(self) -> Option<Keep> {
        match self {
            SaveConflictChoice::KeepPockets | SaveConflictChoice::KeepPocketsForAll => {
                Some(Keep::Pockets)
            }
            SaveConflictChoice::UseRomms | SaveConflictChoice::UseRommsForAll => Some(Keep::Romms),
            SaveConflictChoice::SkipForNow => None,
        }
    }

    /// Whether it answers every conflict left too.
    fn for_all(self) -> bool {
        matches!(
            self,
            SaveConflictChoice::KeepPocketsForAll | SaveConflictChoice::UseRommsForAll
        )
    }
}

/// Says each of `conflicts` is left as it is, and the next sync asks again.
fn log_conflicts_left<'a>(
    strings: &Strings,
    conflicts: impl IntoIterator<Item = &'a SaveConflict>,
    pocket_sync: &mut impl PocketSync,
) {
    for conflict in conflicts {
        let name = [("game", conflict.game.name.as_str())];
        pocket_sync.log(&strings.fill(Key::SaveConflictSkipped, &name));
    }
}

/// Keeps the copy `keep` says of `conflict`'s save, and the other too, then records it in the
/// manifest of the sync `then` (Architecture §10.5). The question may have waited a long while, so
/// the log names the server first, in case it's no longer there and the call ends. The error is the
/// question the sync ends with, when RomM rejects the sign-in.
fn resolve_conflict(
    run: &Run,
    then: &mut AfterConflicts,
    conflict: &SaveConflict,
    keep: Keep,
    pocket_sync: &mut impl PocketSync,
) -> Result<Resolved, PluginMessage> {
    let strings = &run.strings;
    let (copying, manifest, on_card) = then.parts();
    let sync = SaveSync {
        card: &run.card,
        backups: &run.backups,
        base: copying.base,
        sign_in: copying.sign_in,
        pocket: run.pocket_id,
        label: snapshots::pocket_label(run.pocket_id),
        now: clock::now,
    };
    let game = &conflict.game;
    let values = [("game", game.name.as_str()), ("host", copying.host)];
    pocket_sync.log(&strings.fill(Key::AnsweringConflict, &values));
    let outcome = match saves::resolve(&sync, pocket_sync, conflict, keep) {
        Ok(outcome) => outcome,
        Err(error) => {
            let go_on = save_failed(strings, copying.host, game, error, pocket_sync)?;
            let settled = false;
            return Ok(Resolved { go_on, settled });
        }
    };
    log_synced(strings, game, &outcome.synced, pocket_sync);
    let settled = outcome.synced.settles_conflict();
    let go_on = keep_record(
        run,
        manifest,
        on_card,
        game.game_id,
        outcome.record,
        pocket_sync,
    );
    if let Some(saves) = &mut then.summary().saves {
        saves.answer(&outcome.synced);
    }
    Ok(Resolved { go_on, settled })
}

/// What answering a save conflict did.
struct Resolved {
    /// Whether saves go on syncing: not once RomM refuses them, or the manifest can't be written.
    go_on: bool,
    /// Whether the conflict is settled, so a game held back by it can go.
    settled: bool,
}

/// Acts on `error`, why `game`'s save wasn't synced with RomM at `host`: logs why, and returns
/// whether saves go on syncing, not once RomM refuses them. The error is the question the sync ends
/// with, when RomM rejects the sign-in.
fn save_failed(
    strings: &Strings,
    host: &str,
    game: &SaveGame,
    error: SaveError,
    pocket_sync: &mut impl PocketSync,
) -> Result<bool, PluginMessage> {
    match error {
        SaveError::Romm(ListError::Rejected) => {
            Err(list_failed(strings, host, ListError::Rejected, pocket_sync))
        }
        SaveError::Romm(ListError::NotAllowed) => {
            log_saves_not_allowed(strings, pocket_sync);
            Ok(false)
        }
        error => {
            log_save_error(strings, host, game, error, pocket_sync);
            Ok(true)
        }
    }
}

/// Records game `game_id`'s save record as `change` says, written to the card at once
/// (`record_save`). Returns whether saves go on syncing: not when the manifest can't be written.
fn keep_record(
    run: &Run,
    manifest: &mut Manifest,
    on_card: &mut Option<Manifest>,
    game_id: u64,
    change: RecordChange,
    pocket_sync: &mut impl PocketSync,
) -> bool {
    let save = match change {
        RecordChange::Keep => return true,
        RecordChange::Set(save) => Some(save),
        RecordChange::Drop => None,
    };
    record_save(run, manifest, on_card, game_id, save, pocket_sync)
}

/// Repair's clean-up, once the sync goes ahead: deletes the leftovers of stopped copies anywhere in
/// `Assets/` (Architecture §13, rule 2), and says which records it dropped from the manifest while
/// planning: those with a path that can't be one of the plugin's files, and of several games at
/// one path, all but one.
fn clean_up(run: &Run, dropped: Vec<Dropped>, pocket_sync: &mut impl PocketSync) {
    let strings = &run.strings;
    let leftovers = run.card.remove_leftover_game_parts();
    if leftovers > 0 || !dropped.is_empty() {
        log_section(strings, Key::SectionCleaningUp, pocket_sync);
    }
    if leftovers > 0 {
        let count = leftovers.to_string();
        pocket_sync.log(&strings.fill(Key::LeftoverPartsRemoved, &[("count", &count)]));
    }
    for dropped in dropped {
        pocket_sync.log(&match dropped {
            Dropped::NotInAssets { game, path } => {
                strings.fill(Key::RecordDropped, &[("game", &game), ("path", &path)])
            }
            Dropped::BiosNotInAssets(path) => {
                strings.fill(Key::BiosRecordDropped, &[("path", &path)])
            }
            Dropped::SamePath { game, path, kept } => strings.fill(
                Key::SharedRecordDropped,
                &[("game", &game), ("path", &path), ("kept", &kept)],
            ),
        });
    }
}

/// A sync Sync now or Repair planned: what it removes, renames, records and copies, and where
/// from. Kept in `Run` while the question asked before removing games waits.
struct PlannedSync {
    mode: Mode,
    host: String,
    base: BaseUrl,
    sign_in: SignIn,
    /// Repair: the records it dropped from the manifest, to say once the sync goes ahead.
    dropped: Vec<Dropped>,
    /// The Pocket collection's name, for the question asked before removing games.
    collection: String,
    /// The RomM file each game in the manifest was copied from before the transfer, by the game's
    /// ID. The games the transfer copies or adopts, and those it puts another or a changed RomM
    /// file of on the Pocket, have their saves synced once they're on the Pocket (Architecture
    /// §5.2, step 7).
    games_before: HashMap<u64, CopiedFrom>,
    /// Whether saves stopped syncing before the transfer, as when RomM refuses them or the manifest
    /// can't be written, or are skipped in Settings, so they aren't synced after it either.
    saves_stopped: bool,
    /// What it has done so far.
    counted: Summary,
    /// How to back up system saves, once the save conflicts are answered (Architecture §10.9).
    system_saves_setting: SystemSavesSetting,
    /// The cores whose system saves are backed up, by the games on the Pocket before the transfer.
    system_saves: Vec<CoreToBackUp>,
    /// Whose Memories to back up, once the save conflicts are answered (Architecture §10.8).
    memories_setting: MemoriesSetting,
    /// The games being removed whose saves weren't synced one last time, and why. Those still
    /// unsynced when the sync goes on, their save conflicts unsettled, stay on the Pocket, and are
    /// removed by the sync that syncs them (Architecture §9.3, Hold).
    held: BTreeMap<u64, Hold>,
    /// The manifest, with what RomM changed about games without changing them on the card already
    /// refreshed in it, and the records Repair drops already dropped.
    manifest: Manifest,
    /// The manifest as the card holds it, `None` when it holds none. The manifest is saved when
    /// the sync finishes, only when it differs.
    on_card: Option<Manifest>,
    /// The games the manifest records that the collection no longer has.
    removing: BTreeSet<u64>,
    renames: Vec<ToRename>,
    /// Repair: the games whose files on the Pocket are identical to RomM's, to record without
    /// copying them.
    adopts: Vec<ToAdopt>,
    /// Repair: the BIOS files on the Pocket identical to RomM's, to record without copying them.
    bios_adopts: Vec<BiosToAdopt>,
    bios_files: Vec<BiosToCopy>,
    games: Vec<ToCopy>,
    /// The Neo Geo games chosen, by ID, whose records follow what they're chosen as.
    chosen_sets: Vec<(u64, SetChoice)>,
}

/// A game to copy onto the Pocket.
struct ToCopy {
    game: Game,
    copy: GameCopy,
}

/// What's copied of a game, and how.
enum GameCopy {
    /// Its one file, chosen as `choice`, copied as `kind` says.
    File {
        choice: Box<Choice>,
        kind: CopyKind,
        /// The Pocket platform it's recorded for.
        platform: String,
    },
    /// These files of a Neo Geo game, copied as `kind` says.
    Set {
        files: Vec<Choice>,
        kind: SetCopyKind,
    },
}

/// How a game is copied onto the Pocket.
enum CopyKind {
    /// A first copy: `Plan::Add`.
    Add,
    /// A copy again of a game whose file is gone: `Plan::ReAdd`.
    ReAdd,
    /// Over the managed file at this path, keeping its name: `Plan::Update`.
    Update(AssetPath),
    /// A copy under its own name, then the managed file at this path, its old one, deleted:
    /// `Plan::Replace`.
    Replace(AssetPath),
    /// Over the damaged managed file at this path, keeping its name: `Plan::Damaged`, for Repair.
    Repair(AssetPath),
}

impl CopyKind {
    /// The managed file it's written over, if any.
    fn over(&self) -> Option<&AssetPath> {
        match self {
            CopyKind::Update(at) | CopyKind::Repair(at) => Some(at),
            CopyKind::Add | CopyKind::ReAdd | CopyKind::Replace(_) => None,
        }
    }
}

impl ToCopy {
    fn new(game: Game, choice: Choice, kind: CopyKind, platform: String) -> Self {
        let copy = GameCopy::File {
            choice: Box::new(choice),
            kind,
            platform,
        };
        ToCopy { game, copy }
    }

    /// Files `files` of Neo Geo game `game`, copied as `kind` says.
    fn set(game: Game, files: Vec<Choice>, kind: SetCopyKind) -> Self {
        let copy = GameCopy::Set { files, kind };
        ToCopy { game, copy }
    }

    /// The files it copies.
    fn choices(&self) -> &[Choice] {
        match &self.copy {
            GameCopy::File { choice, .. } => std::slice::from_ref(choice.as_ref()),
            GameCopy::Set { files, .. } => files,
        }
    }

    /// How much it downloads: a zip several of its files come out of only once.
    fn download_size(&self) -> u64 {
        let mut counted = BTreeSet::new();
        let choices = self.choices().iter();
        let files = choices.filter(|choice| counted.insert(choice.file.id));
        files.map(|choice| choice.file.size).sum()
    }

    /// Whether it replaces a file already on the Pocket.
    fn updates(&self) -> bool {
        match &self.copy {
            GameCopy::File { kind, .. } => !matches!(kind, CopyKind::Add | CopyKind::ReAdd),
            GameCopy::Set { kind, .. } => {
                matches!(kind, SetCopyKind::Update | SetCopyKind::Repair)
            }
        }
    }
}

/// A game RomM renamed, to rename on the Pocket.
struct ToRename {
    game_id: u64,
    /// The game's name, for the log.
    name: String,
    rename: Rename,
}

/// What's renamed of a game.
enum Rename {
    /// Its one file, with its saves: `Plan::Rename`.
    File {
        /// Its path on the card now, and the one it's renamed to.
        from: AssetPath,
        to: AssetPath,
        /// RomM's new name for its file, for the manifest.
        romm_file_name: String,
    },
    /// A Neo Geo game's folder: `SetPlan::Rename`.
    Set {
        moves: Vec<FileMove>,
        /// Repair: those a stopped sync moved already, to record.
        moved: Vec<FileMove>,
        /// The folder they're moved to.
        folder: String,
    },
}

impl ToRename {
    /// The paths its files are renamed to.
    fn targets(&self) -> Vec<&str> {
        match &self.rename {
            Rename::File { to, .. } => vec![to.as_str()],
            Rename::Set { moves, .. } => moves.iter().map(|moved| moved.to.as_str()).collect(),
        }
    }
}

impl Rename {
    /// What the log says of it.
    fn lines(&self) -> RenameLines<'_> {
        match self {
            Rename::File { to, .. } => RenameLines {
                renaming: Key::RenamingGame,
                blocked: Key::RenameBlocked,
                path: to.as_str(),
            },
            Rename::Set { folder, .. } => RenameLines {
                renaming: Key::RenamingFolder,
                blocked: Key::FolderRenameBlocked,
                path: folder,
            },
        }
    }

    /// Renames it on `card`. The error says at which new path it failed, and why.
    fn on_card(&self, card: &Card) -> Result<(), (String, FileError)> {
        match self {
            Rename::File { from, to, .. } => card
                .rename_managed(from, to)
                .map_err(|error| (to.as_str().into(), error)),
            Rename::Set { moves, moved, .. } => card.rename_set(moves, moved),
        }
    }
}

/// What the log says of a rename.
struct RenameLines<'a> {
    /// The line saying it's under way.
    renaming: Key,
    /// The line saying something is already at its new path.
    blocked: Key,
    /// The game's new file or folder, for `renaming`.
    path: &'a str,
}

/// A game whose file on the Pocket is identical to RomM's, recorded as `record` without copying it:
/// `Plan::Adopt` and `Plan::AdoptReplacing`, for Repair.
struct ToAdopt {
    game_id: u64,
    record: GameRecord,
    adopted: Adopted,
}

/// What Repair adopts of a game.
enum Adopted {
    /// Its one file.
    File {
        /// The managed file it replaces, its old one, to delete with its saves moved: a stopped
        /// replace.
        replacing: Option<AssetPath>,
    },
    /// These files of a Neo Geo game, by name. Its record may hold others.
    Set(Vec<String>),
}

/// A BIOS file to copy onto the Pocket from `source`, as `kind` says.
struct BiosToCopy {
    bios: BiosFile,
    kind: BiosCopy,
    source: BiosSource,
}

/// Where in RomM's firmware a BIOS file is.
enum BiosSource {
    /// This file, as it is.
    File(Firmware),
    /// In `zip`, which every BIOS file from it shares, as `dump`.
    Zipped {
        zip: Rc<NeoGeoZip>,
        dump: Fingerprint,
    },
}

/// The `neogeo.zip` the Neo Geo's BIOS files come out of.
struct NeoGeoZip {
    firmware: Firmware,
    /// The folder name of the RomM system it's on, for the log.
    system: String,
}

impl BiosSource {
    /// The RomM file it's in.
    fn firmware(&self) -> &Firmware {
        match self {
            BiosSource::File(firmware) => firmware,
            BiosSource::Zipped { zip, .. } => &zip.firmware,
        }
    }

    /// The size and MD5 the BIOS file has. `None` when RomM has no MD5 for it.
    fn fingerprint(&self) -> Option<Fingerprint> {
        match self {
            BiosSource::File(firmware) => firmware.fingerprint(),
            BiosSource::Zipped { dump, .. } => Some(dump.clone()),
        }
    }

    /// What the log calls it for BIOS file `bios`: RomM's name for its file, or
    /// `neogeo.zip/sfix.sfix` for one in the zip.
    fn name(&self, bios: &BiosFile) -> String {
        let file_name = &self.firmware().file_name;
        match self {
            BiosSource::File(_) => file_name.clone(),
            BiosSource::Zipped { .. } => format!("{file_name}/{}", bios.name),
        }
    }
}

/// How a BIOS file is copied onto the Pocket.
enum BiosCopy {
    /// A first copy: `bios::Plan::Add`.
    Add,
    /// A copy again of a BIOS file that's gone: `bios::Plan::ReAdd`.
    ReAdd,
    /// Over the damaged managed file at this path: `bios::Plan::Damaged`, for Repair.
    Repair(AssetPath),
}

/// A BIOS file on the Pocket identical to RomM's firmware file, recorded at `path` as `record`
/// without copying it: Repair.
struct BiosToAdopt {
    path: String,
    record: BiosRecord,
}

/// What a sync does with the BIOS files the games need.
#[derive(Default)]
struct BiosPlanned {
    to_copy: Vec<BiosToCopy>,
    /// Repair: those to record without copying.
    adopts: Vec<BiosToAdopt>,
}

/// What still has to be found in RomM's firmware for a BIOS file the games need.
enum ToMatch {
    /// The file to copy, as this says.
    Copy(BiosCopy),
    /// Repair: RomM's copy, to replace the plugin's damaged copy at this path, unless that's
    /// identical to it already.
    Damaged(AssetPath),
    /// Repair: RomM's copy, to adopt the file the manifest doesn't record at its path when it's
    /// identical.
    Unrecorded,
}

impl PlannedSync {
    /// What it does, for the question asked before it removes games. `collection` is the Pocket
    /// collection's name.
    fn summary<'a>(&self, strings: &Strings, collection: &'a str) -> SyncSummary<'a> {
        let updates = self
            .games
            .iter()
            .filter(|to_copy| to_copy.updates())
            .count();
        SyncSummary {
            collection,
            removing: self.removing.len(),
            games: self.games.len() - updates,
            updates,
            renames: self.renames.len(),
            bios_files: self.bios_files.len(),
            size: size_text(
                strings,
                total_size(&self.games) + bios_size(&self.bios_files),
            ),
        }
    }

    /// Writes what it removes and copies to the log: Show details.
    fn log_details(&self, strings: &Strings, pocket_sync: &mut impl PocketSync) {
        let removing: Vec<&str> = self
            .removing
            .iter()
            .filter_map(|&id| self.manifest.game(id))
            .map(|record| record.name.as_str())
            .collect();
        let game_names = removing.join(", ");
        pocket_sync.log(&strings.fill(Key::DetailsRemoving, &[("game_names", &game_names)]));
        let mut log_names = |key, names: Vec<String>| {
            if !names.is_empty() {
                let game_names = names.join(", ");
                pocket_sync.log(&strings.fill(key, &[("game_names", &game_names)]));
            }
        };
        let renaming = self.renames.iter().map(|to_rename| to_rename.name.clone());
        log_names(Key::DetailsRenaming, renaming.collect());
        let (updating, copying): (Vec<&ToCopy>, _) =
            self.games.iter().partition(|to_copy| to_copy.updates());
        let names = |games: Vec<&ToCopy>| {
            games
                .iter()
                .map(|to_copy| to_copy.game.log_name())
                .collect()
        };
        log_names(Key::DetailsUpdating, names(updating));
        log_names(Key::DetailsCopying, names(copying));
        if !self.bios_files.is_empty() {
            let paths: Vec<&str> = self
                .bios_files
                .iter()
                .map(|to_copy| to_copy.bios.path.as_str())
                .collect();
            let paths = paths.join(", ");
            pocket_sync.log(&strings.fill(Key::DetailsBios, &[("paths", &paths)]));
        }
    }
}

/// Carries out `planned`: for Repair, cleans up after stopped syncs; removes the games the
/// collection no longer has, renames those RomM renamed, records the files Repair adopts, then
/// copies the BIOS files, then the games, updated ones included (Architecture §5.2, step 6), through
/// `host/tmp/`, which is emptied at the end. The manifest's game and BIOS file records are saved
/// once, when the transfer finishes: a sync stopped partway saves only the save records written as
/// saves synced, and Repair records what it copied. Then the saves of the games just put on the
/// Pocket are synced (step 7). Ends with the menu, or with the question a stopped sync ends with.
fn transfer(
    run: &mut Run,
    planned: PlannedSync,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    let PlannedSync {
        mode,
        collection: _,
        system_saves_setting: _,
        system_saves: _,
        memories_setting: _,
        counted: mut summary,
        host,
        base,
        sign_in,
        dropped,
        games_before,
        saves_stopped,
        held: _,
        mut manifest,
        on_card,
        removing,
        renames,
        adopts,
        bios_adopts,
        bios_files,
        mut games,
        chosen_sets,
    } = planned;
    if mode == Mode::Repair {
        clean_up(run, dropped, pocket_sync);
    }
    if !removing.is_empty() {
        remove_games(run, &mut manifest, &removing, pocket_sync);
    }
    if !renames.is_empty() {
        rename_games(run, &mut manifest, &renames, pocket_sync);
    }
    // Files that were to follow a Neo Geo game to its new folder, which it wasn't moved to: the log
    // said why.
    games.retain(|copy| !left_behind(&run.card, &manifest, copy));
    record_adopted(run, &mut manifest, adopts, bios_adopts, pocket_sync);
    let progress = |done: u64, size: u64| downloaded_line(&run.strings, done, size);
    let copier = Copier {
        base: &base,
        sign_in: &sign_in,
        staging: &run.staging,
        card: &run.card,
        progress: &progress,
    };
    // Before any game, so a core has its BIOS file however far the games get (Architecture §9.5).
    let bios_copied = copy_bios_files(run, &host, &copier, &mut manifest, &bios_files, pocket_sync);
    let mut copied = BTreeSet::new();
    let stopped = match bios_copied {
        Some(end) => Some(end),
        None => {
            let copied = &mut copied;
            copy_games(
                run,
                &host,
                &copier,
                &mut manifest,
                &games,
                copied,
                pocket_sync,
            )
        }
    };
    // Each file's download is deleted once it's copied; this catches any that couldn't be.
    run.staging.empty();
    if let Some(end) = stopped {
        pocket_sync.log(&ui::repair_line(&run.strings, Key::SyncNotRecorded, &[]));
        return end;
    }
    follow_romm_files(&mut manifest, &chosen_sets);
    follow_instance_jsons(run, &mut manifest, &chosen_sets, pocket_sync);
    let recorded = match on_card.as_ref() == Some(&manifest) {
        true => true,
        false => save_manifest(run, &mut manifest, Key::ManifestNotSavedAtEnd, pocket_sync),
    };
    // Only once the card records the games: a save record written for a game it doesn't record
    // would be lost.
    if !recorded {
        return ui::menu(&run.strings);
    }
    summary.games = GamesCount::by_platform(on_card.as_ref(), &manifest, &copied);
    if saves_stopped {
        return finish(run, mode, &summary, pocket_sync);
    }
    // The saves of the games just put on the Pocket (Architecture §5.2, step 7): a save a removed
    // game left, one RomM has from before, or the save of a game now on another or a changed RomM
    // file, which goes to a Pocket channel on that file.
    let copied_now = recorded_files(&manifest);
    let none_removed = BTreeSet::new();
    let new_games = SavesToSync {
        games: save_games(&manifest, |id| games_before.get(&id) != copied_now.get(&id)),
        sharing: saves::sharing(&manifest, |_| false),
        removing: &none_removed,
    };
    let mut on_card = Some(manifest.clone());
    let copying = Copying {
        host: &host,
        base: &base,
        sign_in: &sign_in,
    };
    let synced = sync_saves(
        run,
        &copying,
        &mut manifest,
        &mut on_card,
        new_games,
        pocket_sync,
    );
    let pass = match synced {
        Ok(pass) => pass,
        Err(end) => return end,
    };
    if let Some(saves) = &mut summary.saves {
        saves.merge(pass.counted);
    }
    let finishing = Finishing {
        mode,
        summary,
        host,
        base,
        sign_in,
        manifest,
        on_card,
    };
    let then = AfterConflicts::Finish(Box::new(finishing));
    ask_or_go_on(run, pass.conflicts, then, pocket_sync)
}

/// A RomM file as far as a Pocket channel follows it: RomM keys a channel to a file's contents, or
/// its name and size when it has no hash (Architecture §10.1). Two are the same when they have the
/// same ID and contents.
struct CopiedFrom {
    id: u64,
    md5: Option<String>,
    size: u64,
    name: String,
}

impl CopiedFrom {
    /// The RomM file `file` records a game was copied from.
    fn recorded(file: &FileRecord) -> Self {
        CopiedFrom {
            id: file.romm_file_id,
            md5: file.romm_file_md5.clone(),
            size: file.romm_file_size,
            name: file.romm_file_name.clone(),
        }
    }

    /// RomM's file `file` as RomM has it now.
    fn in_romm(file: &GameFile) -> Self {
        CopiedFrom {
            id: file.id,
            md5: file.md5_hash.clone(),
            size: file.file_size_bytes,
            name: file.file_name.clone(),
        }
    }
}

impl PartialEq for CopiedFrom {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && match (&self.md5, &other.md5) {
                // A hashed file renamed keeps its channel.
                (Some(md5), Some(other)) => same_md5(md5, other),
                _ => self.size == other.size && self.name == other.name,
            }
    }
}

/// The RomM file each game in `manifest` was copied from, by the game's ID.
fn recorded_files(manifest: &Manifest) -> HashMap<u64, CopiedFrom> {
    manifest
        .games_by_id()
        .filter_map(|(id, record)| Some((id, CopiedFrom::recorded(record.channel_file()?))))
        .collect()
}

/// The games of `manifest` whose saves a sync syncs, as `syncs` says of each ID, with their save
/// records, each on the RomM file it was copied from, whose Pocket channel holds its save
/// (Architecture §10.1). A game recorded outside `Assets/` has no save the plugin touches.
fn save_games(manifest: &Manifest, syncs: impl Fn(u64) -> bool) -> Vec<SaveGame> {
    manifest
        .games_by_id()
        .filter(|&(id, _)| syncs(id))
        .filter_map(|(id, record)| {
            let file = record.channel_file()?;
            let neo_geo = record.is_neo_geo();
            Some(SaveGame {
                game_id: id,
                name: record.name.clone(),
                path: record.save_named_after()?,
                file_id: file.romm_file_id,
                // A zip has a name of its own. When RomM knows it by the biggest file inside
                // instead, a clone's zip can share that: rare, and accepted (Architecture §10.1).
                file_not_hashed: neo_geo
                    && file.source == Source::File
                    && file.romm_file_md5.is_none(),
                core: neo_geo.then_some(NEO_GEO_CORE),
                record: record.save().cloned(),
            })
        })
        .collect()
}

/// The games whose saves a pass of save sync syncs.
struct SavesToSync<'a> {
    games: Vec<SaveGame>,
    /// The games whose save is another game's too, each with the other's name (`saves::sharing`).
    sharing: HashMap<u64, String>,
    /// The games being removed: this is their save's last sync (Architecture §10.6).
    removing: &'a BTreeSet<u64>,
}

/// What a pass of save sync left: the save conflicts to ask about, and whether saves go on syncing.
struct SavesPass {
    /// What it did, for the sync's summary.
    counted: SavesCount,
    conflicts: VecDeque<SaveConflict>,
    /// The games with a save conflict, asked about or not, as when saves stopped first.
    conflicted: BTreeSet<u64>,
    /// The games whose save needs nothing more this sync: synced, or one that can't be, as the log
    /// says. Not those with a save conflict, nor those whose sync failed or was never reached.
    settled: BTreeSet<u64>,
    go_on: bool,
}

impl SavesPass {
    /// A pass that found no save conflicts, after which saves go on syncing as `go_on` says, with
    /// the games `settled` needing nothing more.
    fn without_conflicts(go_on: bool, settled: BTreeSet<u64>) -> Self {
        SavesPass {
            counted: SavesCount::default(),
            conflicts: VecDeque::new(),
            conflicted: BTreeSet::new(),
            settled,
            go_on,
        }
    }
}

/// Syncs the saves of `to_sync`'s games with RomM at `copying` (Architecture §10). Each change to a
/// save record goes in `manifest`, and in `on_card`, the manifest as the card holds it, which is
/// written at once, so a run cut off later never mistakes the plugin's own upload for a change in
/// RomM, and the sync's other changes are still written only when it finishes (§7.1). A game whose
/// save is another game's too, or whose file RomM can mistake for another's, is skipped. Returns the
/// save conflicts to ask about, and whether saves go on syncing: not once RomM refuses them, can't
/// list them, or the manifest can't be written, when no conflicts are returned either. The error is
/// the question the sync ends with, when RomM rejects the sign-in.
fn sync_saves(
    run: &Run,
    copying: &Copying,
    manifest: &mut Manifest,
    on_card: &mut Option<Manifest>,
    to_sync: SavesToSync,
    pocket_sync: &mut impl PocketSync,
) -> Result<SavesPass, PluginMessage> {
    let strings = &run.strings;
    let host = copying.host;
    let SavesToSync {
        games,
        sharing,
        removing,
    } = to_sync;
    if !games.is_empty() {
        log_section(strings, Key::SectionSyncingSaves, pocket_sync);
    }
    let (shared, games): (Vec<SaveGame>, Vec<SaveGame>) = games
        .into_iter()
        .partition(|game| sharing.contains_key(&game.game_id));
    let mut settled: BTreeSet<u64> = shared.iter().map(|game| game.game_id).collect();
    let (not_hashed, games): (Vec<SaveGame>, Vec<SaveGame>) =
        games.into_iter().partition(|game| game.file_not_hashed);
    for game in &not_hashed {
        pocket_sync.log(&strings.fill(Key::SaveFileNotHashed, &[("game", &game.name)]));
        settled.insert(game.game_id);
    }
    for game in &shared {
        let other = sharing.get(&game.game_id).map_or("", String::as_str);
        let path = game.save_path();
        let values = [
            ("game", game.name.as_str()),
            ("path", &path),
            ("other", other),
        ];
        pocket_sync.log(&strings.fill(Key::SaveShared, &values));
    }
    if games.is_empty() {
        return Ok(SavesPass::without_conflicts(true, settled));
    }
    let count = games.len().to_string();
    pocket_sync.log(&strings.fill(Key::ReadingSaves, &[("count", &count), ("host", host)]));
    let file_ids: BTreeSet<u64> = games.iter().map(|game| game.file_id).collect();
    let file_ids: Vec<u64> = file_ids.into_iter().collect();
    let (base, sign_in) = (copying.base, copying.sign_in);
    let listing = match snapshots::channels_on_files(pocket_sync, base, sign_in, &file_ids) {
        Ok(listing) => listing,
        Err(ListError::Rejected) => {
            return Err(list_failed(strings, host, ListError::Rejected, pocket_sync));
        }
        // Not until the sign-in allows saves, so they can't be synced, as the log says.
        Err(ListError::NotAllowed) => {
            log_saves_not_allowed(strings, pocket_sync);
            settled.extend(games.iter().map(|game| game.game_id));
            return Ok(SavesPass::without_conflicts(false, settled));
        }
        Err(ListError::Request(error)) => {
            let reason = request_error(strings, host, error);
            pocket_sync.log(&ui::with_reason(strings, Key::SavesUnread, &[], &reason));
            return Ok(SavesPass::without_conflicts(false, settled));
        }
    };
    let sync = SaveSync {
        card: &run.card,
        backups: &run.backups,
        base,
        sign_in,
        pocket: run.pocket_id,
        label: snapshots::pocket_label(run.pocket_id),
        now: clock::now,
    };
    let mut counted = SavesCount::default();
    let mut go_on = true;
    let mut conflicts = VecDeque::new();
    let mut conflicted = BTreeSet::new();
    for game in &games {
        let name = ("game", game.name.as_str());
        if listing.unknown_files.contains(&game.file_id) {
            let key = match removing.contains(&game.game_id) {
                true => Key::SaveFileGoneLeaving,
                false => Key::SaveFileGone,
            };
            pocket_sync.log(&strings.fill(key, &[name]));
            counted.not_synced += 1;
            settled.insert(game.game_id);
            continue;
        }
        let outcome = match saves::sync_save(&sync, pocket_sync, &listing, game) {
            Ok(outcome) => outcome,
            Err(error) => {
                counted.not_synced += 1;
                match save_failed(strings, host, game, error, pocket_sync)? {
                    true => continue,
                    false => {
                        go_on = false;
                        break;
                    }
                }
            }
        };
        log_synced(strings, game, &outcome.synced, pocket_sync);
        counted.add(&outcome.synced);
        let record = outcome.record;
        match outcome.synced {
            Synced::Conflict(conflict) => {
                conflicted.insert(game.game_id);
                conflicts.push_back(*conflict);
            }
            _ => {
                settled.insert(game.game_id);
            }
        }
        if !keep_record(run, manifest, on_card, game.game_id, record, pocket_sync) {
            go_on = false;
            break;
        }
    }
    if !go_on {
        // Not asked about once saves stop: the next sync asks.
        log_conflicts_left(strings, &conflicts, pocket_sync);
        conflicts.clear();
    }
    Ok(SavesPass {
        counted,
        conflicts,
        conflicted,
        settled,
        go_on,
    })
}

/// Records `save` as game `game_id`'s save record, or drops it when it's `None`, in `manifest`
/// and in `on_card`, the manifest as the card holds it, which is written at once (Architecture
/// §7.1). `on_card` takes the change only once it's written, so the write when the sync finishes
/// still sees what the card lacks. With no manifest on the card, which then records no games,
/// there's nothing to write yet. Returns whether it was written: when it wasn't, the log says why,
/// and the next sync finds the same save on both sides and records it.
fn record_save(
    run: &Run,
    manifest: &mut Manifest,
    on_card: &mut Option<Manifest>,
    game_id: u64,
    save: Option<SaveRecord>,
    pocket_sync: &mut impl PocketSync,
) -> bool {
    manifest.set_save(game_id, save.clone());
    let Some(on_card) = on_card else {
        return true;
    };
    let mut written = on_card.clone();
    written.set_save(game_id, save);
    let saved = save_manifest(run, &mut written, Key::SaveNotRecorded, pocket_sync);
    if saved {
        *on_card = written;
        manifest.take_revision(on_card);
    }
    saved
}

/// Says syncing saves is off, and the permissions it needs.
fn log_saves_not_allowed(strings: &Strings, pocket_sync: &mut impl PocketSync) {
    let needs = names(SAVES_PERMISSIONS);
    pocket_sync.log(&strings.fill(Key::SavesNotAllowed, &[("permissions", &needs)]));
}

/// Says what became of `game`'s save, unless nothing did.
fn log_synced(
    strings: &Strings,
    game: &SaveGame,
    synced: &Synced,
    pocket_sync: &mut impl PocketSync,
) {
    let name = ("game", game.name.as_str());
    let save_path = game.save_path();
    let path = ("path", save_path.as_str());
    let line = match synced {
        Synced::Nothing => return,
        Synced::Uploaded => strings.fill(Key::SaveUploaded, &[name]),
        Synced::AlreadyInRomm => strings.fill(Key::SaveAlreadyInRomm, &[name]),
        Synced::Downloaded(None) => strings.fill(Key::SaveDownloaded, &[name]),
        Synced::Downloaded(Some(backup)) => {
            let backup = backup_text(backup);
            strings.fill(Key::SaveDownloadedBackedUp, &[name, ("backup", &backup)])
        }
        Synced::Deleted(backup) => {
            let backup = backup_text(backup);
            strings.fill(Key::SaveDeleted, &[name, ("backup", &backup)])
        }
        Synced::RecordDropped => strings.fill(Key::SaveRecordDropped, &[name]),
        Synced::Identical => strings.fill(Key::SaveIdentical, &[name]),
        Synced::NotAFile => strings.fill(Key::SaveNotAFile, &[name, path]),
        Synced::NotPocketSave => strings.fill(Key::SaveNotPocketSave, &[name]),
        // A question about it follows.
        Synced::Conflict(_) => return,
        Synced::KeptPockets { pinned: true } => strings.fill(Key::SaveKeptPockets, &[name]),
        Synced::KeptPockets { pinned: false } => strings.fill(Key::SaveUploaded, &[name]),
        Synced::KeptDeletion => strings.fill(Key::SaveKeptDeletion, &[name]),
        Synced::UsedRomms {
            backup: Some(backup),
            pinned,
        } => {
            let key = match pinned {
                true => Key::SaveUsedRomms,
                false => Key::SaveUsedRommsBackedUp,
            };
            let backup = backup.display().to_string();
            strings.fill(key, &[name, ("backup", &backup)])
        }
        Synced::UsedRomms { backup: None, .. } => strings.fill(Key::SaveDownloaded, &[name]),
        Synced::UsedRommsDeletion { backup, pinned } => {
            let key = match pinned {
                true => Key::SaveUsedRommsDeletion,
                false => Key::SaveDeleted,
            };
            let backup = backup.display().to_string();
            strings.fill(key, &[name, ("backup", &backup)])
        }
        Synced::ChangedAgain => strings.fill(Key::SaveChangedAgain, &[name]),
        Synced::PocketsBecameCurrent => strings.fill(Key::SavePocketsBecameCurrent, &[name]),
        Synced::PocketChanged => strings.fill(Key::SavePocketChanged, &[name]),
        Synced::LooksLikeZip => strings.fill(Key::SaveLooksLikeZip, &[name]),
        Synced::WrongDownload => strings.fill(Key::SaveDownloadWrongHash, &[name]),
        Synced::GoneFromRomm => strings.fill(Key::SaveGoneFromRomm, &[name]),
    };
    pocket_sync.log(&line);
}

/// Where backup `path` is, for the log: inside RomM Sync's folder on the computer, which Pocket
/// Sync gives the plugin as `host/`, so the user looks for `backups/saves/…` there.
fn backup_text(path: &std::path::Path) -> String {
    path.strip_prefix("host")
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Says why `game`'s save wasn't synced, when RomM at `host` still accepts the sign-in.
fn log_save_error(
    strings: &Strings,
    host: &str,
    game: &SaveGame,
    error: SaveError,
    pocket_sync: &mut impl PocketSync,
) {
    let name = [("game", game.name.as_str())];
    let (key, reason) = match error {
        SaveError::Card(error) => (Key::SaveNotSynced, ui::file_error(strings, &error)),
        SaveError::Backup(problem) => (Key::SaveNotBackedUp, ui::backup_problem(strings, problem)),
        SaveError::Romm(ListError::Request(error)) => {
            (Key::SaveNotSynced, request_error(strings, host, error))
        }
        // `save_failed` says why for these, and stops.
        SaveError::Romm(ListError::Rejected | ListError::NotAllowed) => return,
    };
    pocket_sync.log(&ui::with_reason(strings, key, &name, &reason));
}

/// Repair's record of `game`, chosen as `choice` for `platform`, whose file at `path` is identical
/// to RomM's already, replacing its old file at `replacing` when a replace was stopped. `None` when
/// RomM gives nothing to record it by.
fn to_adopt(
    manifest: &Manifest,
    game: &Game,
    choice: &Choice,
    platform: &str,
    path: &str,
    replacing: Option<AssetPath>,
) -> Option<ToAdopt> {
    let added_at = manifest
        .game(game.id)
        .map_or_else(clock::now, |record| record.added_at.clone());
    let destination = Destination {
        over: None,
        platform,
        added_at: &added_at,
    };
    Some(ToAdopt {
        game_id: game.id,
        record: transfer::adopted(game, choice, path, &destination)?,
        adopted: Adopted::File { replacing },
    })
}

/// Whether `copy` is of a Neo Geo game that still has files on the card in another folder than the
/// one it's copied to, by its record in `manifest`: copied there, they'd be apart.
fn left_behind(card: &Card, manifest: &Manifest, copy: &ToCopy) -> bool {
    let GameCopy::Set { files, .. } = &copy.copy else {
        return false;
    };
    let folder = |path: &str| path.rsplit_once('/').map(|(folder, _)| folder.to_owned());
    let to = files.first().and_then(|file| folder(&file.path));
    let record = manifest.game(copy.game.id);
    record.is_some_and(|record| {
        let mut files = record.files.iter();
        files.any(|file| folder(&file.path) != to && card.has(&file.path))
    })
}

/// Repair's record of Neo Geo game `game`, whose files `files` are on the card already, identical to
/// RomM's.
fn adopt_set(manifest: &Manifest, game: &Game, files: &[Choice]) -> ToAdopt {
    let recorded = manifest.game(game.id);
    let added_at = recorded.map_or_else(clock::now, |record| record.added_at.clone());
    ToAdopt {
        game_id: game.id,
        record: transfer::adopted_set(game, files, recorded, &added_at),
        adopted: Adopted::Set(
            files
                .iter()
                .map(|choice| choice.name().to_owned())
                .collect(),
        ),
    }
}

/// Records the games of `adopts` and the BIOS files of `bios_adopts`, whose files on the Pocket are
/// identical to RomM's, in `manifest`, without copying them: Repair.
fn record_adopted(
    run: &Run,
    manifest: &mut Manifest,
    adopts: Vec<ToAdopt>,
    bios_adopts: Vec<BiosToAdopt>,
    pocket_sync: &mut impl PocketSync,
) {
    let strings = &run.strings;
    if !adopts.is_empty() || !bios_adopts.is_empty() {
        log_section(strings, Key::SectionRecordingFiles, pocket_sync);
    }
    for ToAdopt {
        game_id,
        record,
        adopted,
    } in adopts
    {
        // Its first file's path, or, of a Neo Geo game, the folder all its files are in.
        let name = ("game", record.name.as_str());
        let path = record.files.first().map_or("", |file| file.path.as_str());
        match &adopted {
            Adopted::Set(files) => {
                let folder = card::folder(path);
                let files = files.join(", ");
                let values = [name, ("path", folder), ("files", &files)];
                pocket_sync.log(&strings.fill(Key::AdoptedFiles, &values));
            }
            Adopted::File {
                replacing: Some(old),
            } => {
                let values = [name, ("path", path), ("old", old.as_str())];
                pocket_sync.log(&strings.fill(Key::AdoptedReplacing, &values));
                replaced(run, &record.name, old, pocket_sync);
            }
            Adopted::File { replacing: None } => {
                pocket_sync.log(&strings.fill(Key::Adopted, &[name, ("path", path)]));
            }
        }
        record_with_saves(run, manifest, game_id, record, pocket_sync);
    }
    for BiosToAdopt { path, record } in bios_adopts {
        let values = [("path", path.as_str()), ("file", &record.romm_file_name)];
        pocket_sync.log(&strings.fill(Key::BiosAdopted, &values));
        manifest.record_bios_file(&path, record);
    }
}

/// Removes the games of `removing` from the Pocket and from `manifest`.
fn remove_games(
    run: &Run,
    manifest: &mut Manifest,
    removing: &BTreeSet<u64>,
    pocket_sync: &mut impl PocketSync,
) {
    let strings = &run.strings;
    log_section(strings, Key::SectionRemovingGames, pocket_sync);
    let mut removed = 0;
    for &id in removing {
        let Some(name) = manifest.game(id).map(|record| record.name.clone()) else {
            continue;
        };
        pocket_sync.write(&strings.fill(Key::RemovingGame, &[("game", &name)]));
        let game = removal::remove_game(&run.card, manifest, id);
        // Done only when the game is gone: one with a file that couldn't be deleted, or is outside
        // `Assets/`, stays.
        end_line(strings, game.games == 1, pocket_sync);
        for (path, error) in &game.failed {
            let values = [("game", name.as_str()), ("path", path.as_str())];
            log_file_error(strings, Key::GameNotRemoved, &values, error, pocket_sync);
        }
        // A file outside `Assets/` keeps the game, and so does the line saying why.
        for path in &game.not_in_assets {
            let values = [("game", name.as_str()), ("path", path.as_str())];
            pocket_sync.log(&ui::repair_line(strings, Key::NotInAssetsKept, &values));
        }
        removed += game.games;
    }
    let (removed, total) = (removed.to_string(), removing.len().to_string());
    let values = [("removed", removed.as_str()), ("total", total.as_str())];
    pocket_sync.log(&strings.fill(Key::GamesRemovedOf, &values));
}

/// Renames the games of `renames` on the Pocket, with their saves, and in `manifest`. Nothing at a
/// new name is ever replaced: that game keeps its old name, and the next sync tries again.
fn rename_games(
    run: &Run,
    manifest: &mut Manifest,
    renames: &[ToRename],
    pocket_sync: &mut impl PocketSync,
) {
    let strings = &run.strings;
    log_section(strings, Key::SectionRenamingGames, pocket_sync);
    let mut renamed = 0;
    for to_rename in renames {
        let (game, rename) = (("game", to_rename.name.as_str()), &to_rename.rename);
        let lines = rename.lines();
        pocket_sync.write(&strings.fill(lines.renaming, &[game, ("path", lines.path)]));
        let done = rename.on_card(&run.card);
        end_line(strings, done.is_ok(), pocket_sync);
        match done {
            Ok(()) => {
                record_rename(run, manifest, to_rename, pocket_sync);
                renamed += 1;
            }
            Err((path, FileError::Io(IoProblem::Exists))) => {
                pocket_sync.log(&strings.fill(lines.blocked, &[game, ("path", &path)]));
            }
            Err((_, error)) => {
                log_file_error(strings, Key::GameNotRenamed, &[game], &error, pocket_sync);
            }
        }
    }
    let (renamed, total) = (renamed.to_string(), renames.len().to_string());
    let values = [("renamed", renamed.as_str()), ("total", total.as_str())];
    pocket_sync.log(&strings.fill(Key::GamesRenamed, &values));
}

/// Records `to_rename`, just renamed on the card, in `manifest`, moving its saves first.
fn record_rename(
    run: &Run,
    manifest: &mut Manifest,
    to_rename: &ToRename,
    pocket_sync: &mut impl PocketSync,
) {
    let record = manifest.game_mut(to_rename.game_id);
    match &to_rename.rename {
        Rename::File {
            from,
            to,
            romm_file_name,
        } => {
            let save = move_saves(run, &to_rename.name, from, to, pocket_sync);
            if let Some(record) = record {
                record.record_rename(to, romm_file_name, save);
            }
        }
        Rename::Set { moves, moved, .. } => {
            if let Some(record) = record {
                record.record_moves(&[moves.as_slice(), moved].concat());
            }
        }
    }
}

/// Records each file of `chosen_sets`, the Neo Geo games chosen by ID, as RomM has it now when its
/// contents are the same, since the game's Pocket channel is on RomM's file (Architecture §10.1).
fn follow_romm_files(manifest: &mut Manifest, chosen_sets: &[(u64, SetChoice)]) {
    for (id, choice) in chosen_sets {
        let Some(record) = manifest.game_mut(*id) else {
            continue;
        };
        for file in &mut record.files {
            if let Some(chosen) = choice.file_named(card::file_name(&file.path))
                && !plan::set_file_changed(chosen, file)
            {
                file.follow_romm_file(&chosen.file, chosen.source());
            }
        }
    }
}

/// Records the instance JSON the core loads each of `chosen_sets` with, the Neo Geo games chosen by
/// ID, once they're on the Pocket in their choice's folder. A game's save moves with it when that
/// changed (Architecture §10.1).
fn follow_instance_jsons(
    run: &Run,
    manifest: &mut Manifest,
    chosen_sets: &[(u64, SetChoice)],
    pocket_sync: &mut impl PocketSync,
) {
    for (id, choice) in chosen_sets {
        let Some(record) = manifest.game_mut(*id) else {
            continue;
        };
        // One RomM renamed that couldn't be moved is still loaded with its old instance JSON.
        let in_folder =
            |file: &FileRecord| card::same_path(card::folder(&file.path), &choice.folder_path);
        let Some(to) = AssetPath::new(&choice.instance_json) else {
            continue;
        };
        let from = record.save_named_after();
        if !record.files.iter().all(in_folder) || from.as_ref() == Some(&to) {
            continue;
        }
        let save = match from {
            Some(from) => move_saves(run, &record.name, &from, &to, pocket_sync),
            None => SaveMoved::WithGame,
        };
        record.record_instance_json(&to, save);
    }
}

/// The kinds of save the Pocket's cores keep beside a game: its save, and a Game Boy Advance
/// cartridge's clock.
const SAVE_EXTENSIONS: [&str; 2] = [card::SAVE_EXTENSION, "rtc"];

/// Moves the saves of game `name`, renamed on the Pocket from `from` to `to`, so its core still
/// finds them. A save that can't be moved stays, and the log says so. Returns what became of its
/// save (`.sav`), which its save record follows; its clock has no record.
fn move_saves(
    run: &Run,
    name: &str,
    from: &AssetPath,
    to: &AssetPath,
    pocket_sync: &mut impl PocketSync,
) -> SaveMoved {
    let strings = &run.strings;
    let mut save = SaveMoved::WithGame;
    for extension in SAVE_EXTENSIONS {
        let (old_save, new_save) = (from.save(extension), to.save(extension));
        let values = [("game", name), ("from", &old_save), ("path", &new_save)];
        let moved = match run.card.move_save(from, to, extension) {
            Ok(SaveMove::Moved) => {
                pocket_sync.log(&strings.fill(Key::SaveMoved, &values));
                SaveMoved::WithGame
            }
            Ok(SaveMove::NothingToMove) => SaveMoved::WithGame,
            Ok(SaveMove::NewNameTaken) => {
                pocket_sync.log(&strings.fill(Key::SaveNameTaken, &values));
                SaveMoved::NotFollowed
            }
            Ok(SaveMove::InTheWay) => {
                pocket_sync.log(&strings.fill(Key::SaveInTheWay, &values));
                SaveMoved::NotFollowed
            }
            Err(error) => {
                log_file_error(strings, Key::SaveNotMoved, &values, &error, pocket_sync);
                SaveMoved::NotFollowed
            }
        };
        if extension == card::SAVE_EXTENSION {
            save = moved;
        }
    }
    save
}

/// Records game `game_id` as `record`, just copied or adopted, in `manifest`, keeping the save
/// record it had. A game the manifest had under another name gets its saves moved from that name
/// first, so its core still finds them, and its save record follows them: a Replace, or a Re-add or
/// adoption after RomM renamed its file (Architecture §9.3).
fn record_with_saves(
    run: &Run,
    manifest: &mut Manifest,
    game_id: u64,
    record: GameRecord,
    pocket_sync: &mut impl PocketSync,
) {
    // A Neo Geo game's are moved once it's copied (`follow_instance_jsons`).
    let old = manifest
        .game(game_id)
        .and_then(GameRecord::save_named_after);
    let save = match (old, record.save_named_after()) {
        (Some(old), Some(new)) => move_saves(run, &record.name, &old, &new, pocket_sync),
        _ => SaveMoved::WithGame,
    };
    manifest.record_keeping_save(game_id, record, save);
}

/// Says each of `paths`, which the manifest records outside `Assets/`, is left alone.
fn log_not_in_assets(strings: &Strings, paths: &[String], pocket_sync: &mut impl PocketSync) {
    for path in paths {
        pocket_sync.log(&strings.fill(Key::NotInAssets, &[("path", path)]));
    }
}

/// The RomM server games are copied from, and the sign-in that downloads them.
struct Copying<'a> {
    host: &'a str,
    base: &'a BaseUrl,
    sign_in: &'a SignIn,
}

/// Matches each BIOS file of `needed` that isn't on the Pocket to RomM's firmware file to copy it
/// from, before anything is downloaded, so the log says what's copied, how big, and what RomM
/// doesn't have. Repair, reading the card's files back through `card`, also matches the plugin's
/// damaged copies, to copy again unless they're identical to RomM's already, and files the manifest
/// doesn't record, to adopt those identical to RomM's. RomM's firmware is read only when one of
/// these needs it, and its systems only when one of those has to be matched by name. The error is
/// the question Sync now ends with, when RomM stops accepting the sign-in; when RomM's firmware
/// can't be read otherwise, no BIOS files are copied, and the games are. A Neo Geo BIOS file RomM
/// has no copy of comes out of the `neogeo.zip` on one of `neo_geo_systems`, the RomM systems the
/// Pocket's Neo Geo games are on.
fn match_bios_files(
    run: &Run,
    copying: &Copying,
    manifest: &Manifest,
    needed: &[&BiosFile],
    neo_geo_systems: &BTreeMap<u64, String>,
    card: &CardFiles,
    pocket_sync: &mut impl PocketSync,
) -> Result<BiosPlanned, PluginMessage> {
    let strings = &run.strings;
    if !needed.is_empty() {
        log_section(strings, Key::SectionCheckingBios, pocket_sync);
    }
    let mut on_pocket = 0;
    let mut missing = 0;
    let mut to_match = Vec::new();
    for bios in needed {
        let path = bios.path.as_str();
        let kind = match bios::plan(path, manifest, card) {
            bios::Plan::OnPocket => {
                on_pocket += 1;
                continue;
            }
            bios::Plan::Add => ToMatch::Copy(BiosCopy::Add),
            bios::Plan::ReAdd => ToMatch::Copy(BiosCopy::ReAdd),
            bios::Plan::Damaged => match AssetPath::new(path) {
                Some(at) => ToMatch::Damaged(at),
                // A core's BIOS file is always in `Assets/`.
                None => continue,
            },
            // On the Pocket, as Sync now counts it, whether it's adopted or not.
            bios::Plan::Unrecorded => {
                on_pocket += 1;
                ToMatch::Unrecorded
            }
            bios::Plan::NotReadBack(error) => {
                let values = [("path", path)];
                log_file_error(strings, Key::BiosNotReadBack, &values, &error, pocket_sync);
                continue;
            }
        };
        missing += usize::from(matches!(kind, ToMatch::Copy(_)));
        to_match.push((*bios, kind));
    }
    if on_pocket > 0 {
        let count = on_pocket.to_string();
        pocket_sync.log(&strings.fill(Key::BiosOnPocket, &[("count", &count)]));
    }
    if missing > 0 {
        let count = missing.to_string();
        pocket_sync.log(&strings.fill(Key::BiosMissing, &[("count", &count)]));
    }
    if to_match.is_empty() {
        return Ok(BiosPlanned::default());
    }
    let (host, base, sign_in) = (copying.host, copying.base, copying.sign_in);
    let firmware = match romm::firmware(pocket_sync, base, sign_in) {
        Ok(firmware) => firmware,
        Err(error) => match firmware_unread(strings, host, error, pocket_sync) {
            Some(end) => return Err(end),
            None => return Ok(BiosPlanned::default()),
        },
    };
    // RomM's systems, read only for the BIOS files found by name. `None` when they can't be read:
    // those BIOS files are skipped, and the ones found by SHA-1 are still copied.
    let by_name: Vec<&str> = to_match
        .iter()
        .filter(|(bios, _)| !bios::is_known(bios))
        .map(|(bios, _)| bios.path.as_str())
        .collect();
    let systems = match by_name.is_empty() {
        true => Some(HashMap::new()),
        false => match romm::systems(pocket_sync, base, sign_in) {
            Ok(systems) => Some(systems.into_iter().map(|s| (s.id, s.slug)).collect()),
            Err(error) => {
                let reason = match error {
                    ListError::Rejected => {
                        return Err(list_failed(strings, host, error, pocket_sync));
                    }
                    ListError::NotAllowed => {
                        let needs = ("permissions", Permission::PlatformsRead.name());
                        strings.fill(Key::PermissionNeeded, &[needs])
                    }
                    ListError::Request(error) => request_error(strings, host, error),
                };
                let paths = by_name.join(", ");
                let values = [("paths", paths.as_str())];
                pocket_sync.log(&ui::with_reason(
                    strings,
                    Key::SystemsUnread,
                    &values,
                    &reason,
                ));
                None
            }
        },
    };
    let no_systems = HashMap::new();
    let neo_geo_zip = bios::neo_geo_zip(&firmware, neo_geo_systems).map(|zip| {
        Rc::new(NeoGeoZip {
            firmware: zip.clone(),
            system: neo_geo_systems[&zip.platform_id].clone(),
        })
    });
    let mut not_in_romm = Vec::new();
    let mut no_neo_geo_zip = Vec::new();
    let mut planned = BiosPlanned::default();
    for (bios, kind) in to_match {
        let path = bios.path.as_str();
        // Without RomM's systems, it's been said why a BIOS file found by name is skipped.
        if systems.is_none() && !bios::is_known(bios) {
            continue;
        }
        let systems = systems.as_ref().unwrap_or(&no_systems);
        let is_neo_geo = bios::in_neo_geo_zip(bios).is_some();
        let found = bios_source(bios, &firmware, systems, neo_geo_zip.as_ref());
        // A file the manifest doesn't record, which RomM has no copy of, is left as Sync now
        // leaves it.
        if found.is_err() && matches!(kind, ToMatch::Unrecorded) {
            continue;
        }
        let source = match found {
            Ok(source) => source,
            Err(NotFound::NotInRomm) => {
                match is_neo_geo {
                    true => no_neo_geo_zip.push(path),
                    false => not_in_romm.push(path),
                }
                continue;
            }
            Err(NotFound::NotKnown(names)) => {
                let values = [("path", path), ("files", &names.join(", "))];
                pocket_sync.log(&strings.fill(Key::BiosNotKnown, &values));
                if is_neo_geo {
                    no_neo_geo_zip.push(path);
                }
                continue;
            }
            Err(NotFound::Several(names)) => {
                let values = [("path", path), ("files", &names.join(", "))];
                pocket_sync.log(&strings.fill(Key::SeveralBios, &values));
                continue;
            }
        };
        let expected = source.fingerprint();
        let romm_name = source.name(bios);
        let values = [("path", path), ("file", romm_name.as_str())];
        // Whether the file at its path is identical to RomM's, which is then recorded as it is.
        let identical = match (&kind, &expected) {
            (ToMatch::Copy(_), _) | (ToMatch::Damaged(_), None) => false,
            (ToMatch::Unrecorded, None) => {
                pocket_sync.log(&strings.fill(Key::BiosNoHash, &values));
                continue;
            }
            (_, Some(expected)) => match card.holds(path, expected) {
                Ok(identical) => identical,
                Err(error) => {
                    let values = [("path", path)];
                    log_file_error(strings, Key::BiosNotReadBack, &values, &error, pocket_sync);
                    continue;
                }
            },
        };
        if identical {
            if let Some(expected) = expected {
                let record = transfer::bios_record(source.firmware(), expected);
                let path = path.to_string();
                planned.adopts.push(BiosToAdopt { path, record });
            }
            continue;
        }
        let kind = match kind {
            ToMatch::Copy(copy) => copy,
            ToMatch::Damaged(at) => BiosCopy::Repair(at),
            ToMatch::Unrecorded => {
                pocket_sync.log(&strings.fill(Key::BiosInTheWay, &values));
                continue;
            }
        };
        planned.to_copy.push(BiosToCopy {
            bios: bios.clone(),
            kind,
            source,
        });
    }
    if !no_neo_geo_zip.is_empty() {
        let paths = no_neo_geo_zip.join(", ");
        let system = neo_geo_systems.values().next().map_or("", String::as_str);
        let values = [("paths", paths.as_str()), ("system", system)];
        pocket_sync.log(&strings.fill(Key::NoNeoGeoZip, &values));
    }
    if !not_in_romm.is_empty() {
        let paths = not_in_romm.join(", ");
        pocket_sync.log(&strings.fill(Key::BiosNotInRomm, &[("paths", &paths)]));
    }
    if !planned.to_copy.is_empty() {
        let count = planned.to_copy.len().to_string();
        let size = size_text(strings, bios_size(&planned.to_copy));
        pocket_sync.log(&strings.fill(Key::BiosToCopy, &[("count", &count), ("size", &size)]));
    }
    Ok(planned)
}

/// Where in `firmware`, RomM's, BIOS file `bios` is: the file `bios::find` gives, or else, for one of
/// the Neo Geo's, `zip`.
fn bios_source(
    bios: &BiosFile,
    firmware: &[Firmware],
    systems: &HashMap<u64, String>,
    zip: Option<&Rc<NeoGeoZip>>,
) -> Result<BiosSource, NotFound> {
    let missing = match bios::find(bios, firmware, systems) {
        Ok(file) => return Ok(BiosSource::File(file.clone())),
        Err(missing) => missing,
    };
    match (zip, bios::in_neo_geo_zip(bios)) {
        (Some(zip), Some(dump)) => {
            let zip = Rc::clone(zip);
            Ok(BiosSource::Zipped { zip, dump })
        }
        _ => Err(missing),
    }
}

/// Copies each BIOS file of `to_copy` from RomM's firmware at `host` with `copier`, and records it
/// in `manifest`. `None` to go on to the games, as when a BIOS file can't be copied; otherwise the
/// question the sync ends with, stopped, when RomM stops accepting the sign-in, or the card or the
/// computer can't keep a file.
fn copy_bios_files(
    run: &Run,
    host: &str,
    copier: &Copier,
    manifest: &mut Manifest,
    to_copy: &[BiosToCopy],
    pocket_sync: &mut impl PocketSync,
) -> Option<PluginMessage> {
    if to_copy.is_empty() {
        return None;
    }
    let strings = &run.strings;
    log_section(strings, Key::SectionCopyingBios, pocket_sync);
    let mut copied = 0;
    // The `neogeo.zip` they come out of, once it's downloaded for the first of them, or why it
    // couldn't be: it's asked for once.
    let mut downloaded = None;
    let mut not_downloaded: Option<String> = None;
    // The question the sync ends with, once the summary is logged.
    let mut end = None;
    for BiosToCopy { bios, kind, source } in to_copy {
        let path = bios.path.as_str();
        if let (BiosSource::Zipped { .. }, Some(reason)) = (source, &not_downloaded) {
            let key = Key::BiosNotCopied;
            pocket_sync.log(&ui::with_reason(strings, key, &[("path", path)], reason));
            continue;
        }
        let romm_name = source.name(bios);
        let values = [("path", path), ("file", romm_name.as_str())];
        let over = match kind {
            BiosCopy::Add => None,
            BiosCopy::ReAdd => {
                pocket_sync.log(&strings.fill(Key::BiosReAdding, &[("path", path)]));
                None
            }
            BiosCopy::Repair(at) => {
                pocket_sync.write(&strings.fill(Key::BiosRepairing, &values));
                Some(at)
            }
        };
        // Left open: the copy's outcome ends it.
        if over.is_none() {
            pocket_sync.write(&strings.fill(Key::CopyingBios, &values));
        }
        let copied_file = match source {
            BiosSource::File(file) => {
                transfer::copy_bios_file(pocket_sync, copier, bios, file, over)
            }
            BiosSource::Zipped { zip, dump } => {
                let ready = match downloaded.take() {
                    Some(ready) => Ok(ready),
                    None => transfer::download_bios_zip(pocket_sync, copier, &zip.firmware),
                };
                ready.and_then(|ready| {
                    let ready = downloaded.insert(ready);
                    transfer::copy_zipped_bios_file(copier, ready, bios, dump, over)
                })
            }
        };
        end_line(strings, copied_file.is_ok(), pocket_sync);
        match copied_file {
            Ok(record) => {
                manifest.record_bios_file(path, record);
                copied += 1;
            }
            Err(CopyError::Game(error)) => {
                if let (
                    BiosSource::Zipped { zip, .. },
                    GameError::NotInZip(_) | GameError::WrongMember(_),
                ) = (source, &error)
                {
                    let (file, system) = (zip.firmware.file_name.as_str(), zip.system.as_str());
                    let values = [("path", path), ("file", file), ("system", system)];
                    pocket_sync.log(&strings.fill(Key::NotInNeoGeoZip, &values));
                    continue;
                }
                let reason = copy_error_reason(strings, host, error);
                let values = [("path", path)];
                pocket_sync.log(&ui::with_reason(
                    strings,
                    Key::BiosNotCopied,
                    &values,
                    &reason,
                ));
                if matches!(source, BiosSource::Zipped { .. }) && downloaded.is_none() {
                    not_downloaded = Some(reason);
                }
            }
            Err(CopyError::Stop(stop)) => {
                match stop_reason(strings, stop) {
                    Err(ListError::NotAllowed) => log_bios_off(strings, pocket_sync),
                    Err(refused) => end = Some(list_failed(strings, host, refused, pocket_sync)),
                    Ok(reason) => {
                        let key = Key::BiosCopyingStopped;
                        pocket_sync.log(&ui::with_reason(strings, key, &[], &reason));
                        end = Some(ui::menu(strings));
                    }
                }
                break;
            }
        }
    }
    log_copied(strings, Key::BiosCopied, copied, to_copy.len(), pocket_sync);
    end
}

/// Why copying stopped, for the `{reason}` of the line saying so: the card's problem, or the
/// computer's with a download. A sign-in RomM refused is given back, for the caller to say as it
/// says a refused request.
fn stop_reason(strings: &Strings, stop: Stop) -> Result<String, ListError> {
    match stop {
        Stop::Refused(refused) => Err(refused),
        Stop::Card(error) => Ok(ui::file_error(strings, &error)),
        Stop::Staging(problem) => Ok(ui::staging_problem(strings, problem)),
    }
}

/// The log line saying `done` bytes of a file of `size` bytes are downloaded.
fn downloaded_line(strings: &Strings, done: u64, size: u64) -> String {
    let (done, size) = (size_text(strings, done), size_text(strings, size));
    strings.fill(Key::Downloaded, &[("done", &done), ("size", &size)])
}

/// Logs `key`'s line saying `copied` of `total` files were copied.
fn log_copied(
    strings: &Strings,
    key: Key,
    copied: usize,
    total: usize,
    pocket_sync: &mut impl PocketSync,
) {
    let (copied, total) = (copied.to_string(), total.to_string());
    pocket_sync.log(&strings.fill(key, &[("copied", &copied), ("total", &total)]));
}

/// Says why RomM's firmware couldn't be read for the BIOS files. Goes back to Connect, which pairs
/// again, when RomM rejects the sign-in; otherwise `None`, and Sync now goes on to the games.
fn firmware_unread(
    strings: &Strings,
    host: &str,
    error: ListError,
    pocket_sync: &mut impl PocketSync,
) -> Option<PluginMessage> {
    match error {
        ListError::Rejected => return Some(list_failed(strings, host, error, pocket_sync)),
        ListError::NotAllowed => log_bios_off(strings, pocket_sync),
        ListError::Request(error) => {
            let reason = request_error(strings, host, error);
            pocket_sync.log(&ui::with_reason(strings, Key::FirmwareUnread, &[], &reason));
        }
    }
    None
}

/// Says copying BIOS files is off, and the permissions it needs.
fn log_bios_off(strings: &Strings, pocket_sync: &mut impl PocketSync) {
    let needs = names(BIOS_PERMISSIONS);
    pocket_sync.log(&strings.fill(Key::BiosOff, &[("permissions", &needs)]));
}

/// Copies each game of `to_copy` from RomM at `host` onto the Pocket with `copier`, and records it
/// in `manifest`, and in `copied`, by ID. `None` once each has been tried, some perhaps failing; otherwise the question the
/// sync ends with, stopped: the menu when the card or the computer can't keep a file, or Connect
/// when RomM rejected the sign-in.
fn copy_games(
    run: &Run,
    host: &str,
    copier: &Copier,
    manifest: &mut Manifest,
    to_copy: &[ToCopy],
    copied: &mut BTreeSet<u64>,
    pocket_sync: &mut impl PocketSync,
) -> Option<PluginMessage> {
    let strings = &run.strings;
    log_section(strings, Key::SectionCopyingGames, pocket_sync);
    if to_copy.is_empty() {
        pocket_sync.log(strings.get(Key::NothingToCopy));
        return None;
    }
    let count = to_copy.len().to_string();
    let size = size_text(strings, total_size(to_copy));
    pocket_sync.log(&strings.fill(Key::GamesToCopy, &[("count", &count), ("size", &size)]));
    for (index, game_to_copy) in to_copy.iter().enumerate() {
        let ToCopy { game, copy } = game_to_copy;
        let name = game.log_name();
        log_copying(strings, &name, copy, pocket_sync);
        let recorded = manifest.game(game.id);
        let first_added = recorded.map(|record| record.added_at.clone());
        let added_at = first_added.unwrap_or_else(clock::now);
        let copied_game = match copy {
            GameCopy::File {
                choice,
                kind,
                platform,
            } => {
                let destination = Destination {
                    over: kind.over(),
                    platform,
                    added_at: &added_at,
                };
                transfer::copy_game(pocket_sync, copier, game, choice, recorded, &destination)
            }
            GameCopy::Set { files, .. } => {
                let copied =
                    transfer::copy_set(pocket_sync, copier, game, files, recorded, &added_at);
                copied.map_err(|SetError { error, replaced }| {
                    if let Some(record) = replaced {
                        record_with_saves(run, manifest, game.id, *record, pocket_sync);
                    }
                    error
                })
            }
        };
        end_line(strings, copied_game.is_ok(), pocket_sync);
        match copied_game {
            Ok(record) => {
                if let GameCopy::File { choice, kind, .. } = copy {
                    // Only now is it known where a game from a zip RomM didn't list went.
                    if let (Unpack::UnlistedByExtension { .. }, None, Some(file)) =
                        (&choice.unpack, kind.over(), record.file())
                    {
                        let values = [("game", name.as_str()), ("path", file.path.as_str())];
                        pocket_sync.log(&strings.fill(Key::UnzippedTo, &values));
                    }
                    if let CopyKind::Replace(old) = kind {
                        replaced(run, &name, old, pocket_sync);
                    }
                }
                record_with_saves(run, manifest, game.id, record, pocket_sync);
                copied.insert(game.id);
            }
            Err(CopyError::Game(error)) => {
                log_copy_error(strings, host, &name, game_to_copy, error, pocket_sync);
            }
            Err(CopyError::Stop(stop)) => {
                let reason = match stop_reason(strings, stop) {
                    Ok(reason) => reason,
                    Err(refused) => return Some(list_failed(strings, host, refused, pocket_sync)),
                };
                let left = &to_copy[index..];
                let count = left.len().to_string();
                let size = size_text(strings, total_size(left));
                let values = [("count", count.as_str()), ("size", size.as_str())];
                pocket_sync.log(&ui::with_reason(
                    strings,
                    Key::CopyingStopped,
                    &values,
                    &reason,
                ));
                return Some(ui::menu(strings));
            }
        }
    }
    log_copied(
        strings,
        Key::GamesCopied,
        copied.len(),
        to_copy.len(),
        pocket_sync,
    );
    None
}

/// Says game `name` is being copied as `copy`, before its download. The line is left open: the
/// copy's outcome ends it.
fn log_copying(strings: &Strings, name: &str, copy: &GameCopy, pocket_sync: &mut impl PocketSync) {
    let game = ("game", name);
    let (choice, kind) = match copy {
        GameCopy::File { choice, kind, .. } => (choice, kind),
        GameCopy::Set { files, kind } => {
            let names: Vec<&str> = files.iter().map(Choice::name).collect();
            let names = names.join(", ");
            let names = ("files", names.as_str());
            // They all go into the game's folder.
            let folder = files.first().and_then(|file| file.path.rsplit_once('/'));
            let path = ("path", folder.map_or("", |(folder, _)| folder));
            if *kind == SetCopyKind::ReAdd {
                pocket_sync.log(&strings.fill(Key::ReAddingFiles, &[game, names]));
            }
            pocket_sync.write(&match kind {
                SetCopyKind::Update => strings.fill(Key::UpdatingFiles, &[game, path, names]),
                SetCopyKind::Repair => strings.fill(Key::RepairingFiles, &[game, path, names]),
                SetCopyKind::Add | SetCopyKind::ReAdd => match files.first() {
                    Some(file) if file.file.is_zip() => {
                        let zip = ("zip", file.file.name.as_str());
                        strings.fill(Key::CopyingGameFromZip, &[game, path, zip])
                    }
                    _ => strings.fill(Key::CopyingGame, &[game, path]),
                },
            });
            return;
        }
    };
    match kind {
        CopyKind::Add => {}
        CopyKind::ReAdd => pocket_sync.log(&strings.fill(Key::ReAdding, &[game])),
        CopyKind::Update(at) => {
            pocket_sync.write(&strings.fill(Key::Updating, &[game, ("path", at.as_str())]));
        }
        CopyKind::Replace(old) => {
            let file = ("file", choice.file.name.as_str());
            let values = [game, file, ("path", old.as_str())];
            pocket_sync.log(&strings.fill(Key::Replacing, &values));
        }
        CopyKind::Repair(at) => {
            pocket_sync.write(&strings.fill(Key::Repairing, &[game, ("path", at.as_str())]));
        }
    }
    if kind.over().is_none() {
        pocket_sync.write(&copying_line(strings, name, choice));
    }
}

/// Finishes replacing game `name`'s old file at `old`, its new one copied already: deletes the old
/// one. One that can't be deleted stays, and the log says so. Its saves move when the game is
/// recorded (`record_with_saves`).
fn replaced(run: &Run, name: &str, old: &AssetPath, pocket_sync: &mut impl PocketSync) {
    let strings = &run.strings;
    if let Err(error) = run.card.delete_managed(old.as_str()) {
        let values = [("game", name), ("path", old.as_str())];
        log_file_error(
            strings,
            Key::OldFileNotRemoved,
            &values,
            &error,
            pocket_sync,
        );
    }
}

/// How much the games of `to_copy` download.
fn total_size(to_copy: &[ToCopy]) -> u64 {
    to_copy.iter().map(ToCopy::download_size).sum()
}

/// How much the BIOS files of `to_copy` download. The `neogeo.zip` several come out of is
/// downloaded once.
fn bios_size(to_copy: &[BiosToCopy]) -> u64 {
    let zipped = |to_copy: &&BiosToCopy| matches!(to_copy.source, BiosSource::Zipped { .. });
    let whole = to_copy.iter().filter(|to_copy| !zipped(to_copy));
    whole
        .chain(to_copy.iter().find(zipped))
        .map(|to_copy| to_copy.source.firmware().file_size_bytes)
        .sum()
}

/// Saves `manifest`, or logs `key`'s line, which may point to Repair, saying why it can't be saved
/// as its `{reason}`. Whether it was saved.
fn save_manifest(
    run: &Run,
    manifest: &mut Manifest,
    key: Key,
    pocket_sync: &mut impl PocketSync,
) -> bool {
    let Err(error) = manifest::save(&run.card, manifest) else {
        return true;
    };
    let (strings, reason) = (&run.strings, ui::file_error(&run.strings, &error));
    let buttons = ui::repair_buttons(strings);
    pocket_sync.log(&ui::with_reason(strings, key, &buttons, &reason));
    false
}

/// Says why game `name`, to be copied as `to_copy`, wasn't copied or updated.
fn log_copy_error(
    strings: &Strings,
    host: &str,
    name: &str,
    to_copy: &ToCopy,
    error: GameError,
    pocket_sync: &mut impl PocketSync,
) {
    let key = match to_copy.updates() {
        true => Key::GameNotUpdated,
        false => Key::GameNotCopied,
    };
    let reason = copy_error_reason(strings, host, error);
    pocket_sync.log(&ui::with_reason(strings, key, &[("game", name)], &reason));
}

/// Why a game or BIOS file wasn't copied, for the log.
fn copy_error_reason(strings: &Strings, host: &str, error: GameError) -> String {
    match error {
        GameError::Download(error) => request_error(strings, host, error),
        GameError::FileGone => strings.get(Key::FileGoneFromRomm).into(),
        GameError::WrongSize { expected, got } => {
            let (expected, got) = (expected.to_string(), got.to_string());
            let values = [("expected", expected.as_str()), ("got", got.as_str())];
            strings.fill(Key::DownloadWrongSize, &values)
        }
        GameError::WrongHash => strings.get(Key::DownloadWrongHash).into(),
        GameError::ZipUnreadable => strings.get(Key::GameZipUnreadable).into(),
        GameError::NotDarksoft => strings.get(Key::ZipNotDarksoft).into(),
        GameError::NotInZip(file) => strings.fill(Key::NotInZip, &[("file", &file)]),
        GameError::WrongMember(file) => strings.fill(Key::WrongMember, &[("file", &file)]),
        GameError::NoFileInZip(extensions) => {
            let extensions = platforms::dotted(&extensions);
            strings.fill(Key::NoFileInZip, &[("extensions", &extensions)])
        }
        GameError::SeveralInZip(names) => {
            strings.fill(Key::SeveralInZip, &[("files", &names.join(", "))])
        }
        GameError::InTheWay(path) => strings.fill(Key::FileInTheWay, &[("path", &path)]),
        GameError::NotWritten(error) => ui::file_error(strings, &error),
    }
}

/// The log line saying game `name` is being copied as `choice`, logged before its download.
fn copying_line(strings: &Strings, name: &str, choice: &Choice) -> String {
    let (game, path) = (("game", name), ("path", choice.path.as_str()));
    let zip = ("zip", choice.file.name.as_str());
    match &choice.unpack {
        Unpack::No => strings.fill(Key::CopyingGame, &[game, path]),
        Unpack::Listed(_) | Unpack::UnlistedNamed(_) => {
            strings.fill(Key::CopyingGameFromZip, &[game, path, zip])
        }
        Unpack::UnlistedByExtension { .. } => {
            strings.fill(Key::CopyingGameFromUnlistedZip, &[game, zip])
        }
    }
}

/// `bytes` for the log, in whole megabytes, or in kilobytes under one: `180 MB`, `24 KB`.
fn size_text(strings: &Strings, bytes: u64) -> String {
    let (key, size) = if bytes >= 1_000_000 {
        (Key::SizeMb, bytes.saturating_add(500_000) / 1_000_000)
    } else {
        (Key::SizeKb, bytes.div_ceil(1000))
    };
    strings.fill(key, &[("size", &size.to_string())])
}

/// The log line saying why `game` is skipped.
fn skip_line(strings: &Strings, game: &Game, skip: &Skip) -> String {
    let name = game.log_name();
    let line = |key, values: &[(&str, &str)]| {
        let mut all = vec![("game", name.as_str())];
        all.extend_from_slice(values);
        strings.fill(key, &all)
    };
    match skip {
        Skip::Physical => line(Key::GamePhysical, &[]),
        Skip::Missing => line(Key::GameMissing, &[]),
        Skip::NotSynced => line(Key::SystemNotSynced, &[("system", &game.system)]),
        Skip::NoCore(platform) => line(Key::NoCore, &[("platform", platform)]),
        Skip::NoFile(extensions) => {
            let extensions = platforms::dotted(extensions);
            line(Key::NoGameFile, &[("extensions", &extensions)])
        }
        Skip::ZipNotListed => {
            // Points to the buttons in Settings that look inside such zips: the setting is in Sync
            // settings' Games.
            let sync_settings = strings.get(Key::SyncSettings);
            let games = strings.get(Key::Games);
            let setting = strings.get(ui::setting_name(Setting::UnlistedZips));
            let choice = strings.get(ui::setting_button(Setting::UnlistedZips, true));
            let values = [
                ("sync_settings", sync_settings),
                ("games", games),
                ("setting", setting),
                ("choice", choice),
            ];
            line(Key::ZipNotListed, &values)
        }
        Skip::SeveralFiles(names) => line(Key::SeveralGameFiles, &[("files", &names.join(", "))]),
        Skip::UnusableName => line(Key::UnusableName, &[]),
        Skip::SamePath(first) => line(Key::SamePath, &[("first", first)]),
        Skip::NoNeoGeoCore => line(Key::NoNeoGeoCore, &[("core", NEO_GEO_CORE)]),
        Skip::NeoGeoCoreUnread => line(Key::NeoGeoCoreUnread, &[]),
        Skip::NotDarksoft => line(Key::NotDarksoft, &[]),
        Skip::NoInstanceJson(folder) => line(Key::NoInstanceJson, &[("folder", folder)]),
        Skip::SetLacksFiles(files) => line(Key::SetLacksFiles, &[("files", &files.join(", "))]),
    }
}

/// The Neo Geo core's instance JSONs on `card`, or why there are none. Each one that's rejected is
/// logged and left out, and when they can't be read at all, the log says why.
fn neo_geo_instance_jsons(
    card: &Card,
    strings: &Strings,
    pocket_sync: &mut impl PocketSync,
) -> Result<InstanceJsons, NoInstanceJsons> {
    let found = card.instance_jsons().map_err(|error| {
        let key = Key::InstanceJsonsUnreadable;
        log_file_error(strings, key, &[], &error, pocket_sync);
        NoInstanceJsons::Unread
    })?;
    let found = found.ok_or(NoInstanceJsons::NoCore)?;
    for rejected in &found.rejected {
        log_rejected_instance_json(strings, rejected, pocket_sync);
    }
    Ok(found)
}

/// Says why one of the Neo Geo core's instance JSONs is left out.
fn log_rejected_instance_json(
    strings: &Strings,
    rejected: &RejectedInstanceJson,
    pocket_sync: &mut impl PocketSync,
) {
    let core = ("core", NEO_GEO_CORE);
    match rejected {
        RejectedInstanceJson::Entry(error) => {
            let key = Key::InstanceJsonEntryUnreadable;
            log_file_error(strings, key, &[core], error, pocket_sync);
        }
        RejectedInstanceJson::Name(file) => {
            let key = Key::InstanceJsonNameUnreadable;
            pocket_sync.log(&strings.fill(key, &[core, ("file", file)]));
        }
        RejectedInstanceJson::File { file, problem } => {
            let file = ("file", file.as_str());
            match problem {
                InstanceJsonProblem::Unreadable(error) => {
                    let key = Key::InstanceJsonUnreadable;
                    log_file_error(strings, key, &[core, file], error, pocket_sync);
                }
                InstanceJsonProblem::NotPlain(name) => {
                    let values = [core, file, ("name", name)];
                    pocket_sync.log(&strings.fill(Key::InstanceJsonNotPlain, &values));
                }
                InstanceJsonProblem::NoFiles => {
                    pocket_sync.log(&strings.fill(Key::InstanceJsonNoFiles, &[core, file]));
                }
            }
        }
    }
}

/// The Pocket platforms the Pocket's cores play, logged, and the BIOS files the cores name: each
/// core that can't be read is logged and skipped, then the platforms they play that games are
/// synced to. The error is `Exit`, once the log says why, when `server.json` can't be read.
fn installed_platforms(
    run: &Run,
    pocket_sync: &mut impl PocketSync,
) -> Result<(Platforms, Vec<BiosFile>), PluginMessage> {
    let strings = &run.strings;
    let copy_without_core = run
        .card
        .setting(Setting::GamesWithoutCore)
        .map_err(|error| server_file_unreadable(strings, error, pocket_sync))?;
    let read = run.card.cores().unwrap_or_else(|error| {
        log_file_error(strings, Key::CoresUnreadable, &[], &error, pocket_sync);
        Vec::new()
    });
    let mut cores = Vec::new();
    for core in read {
        match core {
            Ok(core) => cores.push(core),
            Err(unreadable) => log_unreadable_core(strings, unreadable, pocket_sync),
        }
    }
    let platforms = Platforms::new(&cores, copy_without_core);
    let played: Vec<_> = platforms.played().iter().map(ToString::to_string).collect();
    if played.is_empty() {
        pocket_sync.log(strings.get(Key::NoPocketPlatforms));
    } else {
        let played = played.join(", ");
        pocket_sync.log(&strings.fill(Key::PocketPlatforms, &[("platforms", &played)]));
    }
    if copy_without_core {
        let key = Key::CopyingWithoutCore;
        pocket_sync.log(&ui::setting_line(
            strings,
            key,
            Setting::GamesWithoutCore,
            true,
        ));
    }
    let bios_files = cores.into_iter().flat_map(|core| core.bios_files).collect();
    Ok((platforms, bios_files))
}

/// Says why a core is skipped.
fn log_unreadable_core(
    strings: &Strings,
    unreadable: UnreadableCore,
    pocket_sync: &mut impl PocketSync,
) {
    match unreadable {
        UnreadableCore::Entry(error) => {
            log_file_error(strings, Key::CoreEntryUnreadable, &[], &error, pocket_sync);
        }
        UnreadableCore::Name(name) => {
            pocket_sync.log(&strings.fill(Key::CoreNameUnreadable, &[("core", &name)]));
        }
        UnreadableCore::File {
            folder,
            file,
            error,
        } => {
            let place = [("core", folder.as_str()), ("file", file)];
            let Some(error) = error else {
                pocket_sync.log(&strings.fill(Key::CoreFileMissing, &place));
                return;
            };
            log_file_error(strings, Key::CoreUnreadable, &place, &error, pocket_sync);
        }
    }
}

/// The manifest, for a sync, as `mode` says, with `sign_in`'s device on the server at `host`, and
/// the copy the card holds, `None` when it holds none: the sync saves the manifest when it finishes,
/// when it differs. A Pocket without one gets one then, so the card says which device its games are
/// recorded with. The error is the question to ask instead: the menu, once the log says why, when
/// it can't be read, and the new-device question when it holds another device's games
/// (Architecture §13, rule 8).
fn open_manifest(
    run: &mut Run,
    host: &str,
    sign_in: &SignIn,
    mode: Mode,
    pocket_sync: &mut impl PocketSync,
) -> Result<(Manifest, Option<Manifest>), PluginMessage> {
    let strings = &run.strings;
    let device_id = sign_in.device_id();
    let on_card = match manifest::load(&run.card) {
        Ok(Some(Recovered::File(manifest))) => Some(manifest),
        Ok(Some(Recovered::Backup(manifest, broken))) => {
            match broken {
                Some(error) => {
                    let key = Key::ManifestFromBackupUnreadable;
                    log_file_error(strings, key, &[], &error, pocket_sync);
                }
                None => pocket_sync.log(strings.get(Key::ManifestFromBackup)),
            }
            Some(manifest)
        }
        Ok(None) => None,
        Err(unreadable) => {
            let (key, error) = match unreadable {
                Unreadable::File(error) => (Key::ManifestUnreadable, error),
                Unreadable::Backup(error) => (Key::ManifestBackupUnreadable, error),
            };
            log_file_error(strings, key, &[], &error, pocket_sync);
            return Err(ui::menu(strings));
        }
    };
    let mut manifest = on_card.clone().unwrap_or_else(|| Manifest::new(device_id));
    if manifest.match_device(device_id) == DeviceMatch::Other {
        let host = host.into();
        let recorded = NewDevice::Recorded { host, mode };
        let question = recorded.question(strings);
        run.new_device = Some(recorded);
        return Err(question);
    }
    Ok((manifest, on_card))
}

/// Says why RomM at `host` didn't list what Sync now asked for. Goes back to Connect, which pairs
/// again, when RomM rejects the sign-in, and to the menu when pairing didn't grant the permissions.
fn list_failed(
    strings: &Strings,
    host: &str,
    error: ListError,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    match error {
        ListError::Rejected => {
            pocket_sync.log(strings.get(Key::SignInRejected));
            ui::connect(strings, host)
        }
        ListError::NotAllowed => {
            let needs = names(GAMES_PERMISSIONS);
            pocket_sync.log(&strings.fill(Key::GamesOff, &[("permissions", &needs)]));
            ui::menu(strings)
        }
        ListError::Request(error) => request_failed(strings, host, error, pocket_sync),
    }
}

/// Says the Pocket isn't paired, so there's nothing to unpair, and goes back to Options.
fn not_paired(strings: &Strings, pocket_sync: &mut impl PocketSync) -> PluginMessage {
    pocket_sync.log(strings.get(Key::NotPaired));
    ui::options(strings)
}

/// Says which permissions pairing didn't grant, and which features are off without them.
fn log_missing_permissions(
    strings: &Strings,
    granted: &[Permission],
    pocket_sync: &mut impl PocketSync,
) {
    let missing = pairing::missing(granted);
    if missing.is_empty() {
        return;
    }
    let listed = names(&missing);
    pocket_sync.log(&strings.fill(Key::PermissionsMissing, &[("permissions", &listed)]));
    for (off, needs) in FEATURES {
        if needs.iter().any(|needed| missing.contains(needed)) {
            pocket_sync.log(&strings.fill(off, &[("permissions", &names(needs))]));
        }
    }
}

/// The names of `permissions` in RomM's API, as a list.
fn names(permissions: &[Permission]) -> String {
    let names: Vec<_> = permissions
        .iter()
        .map(|permission| permission.name())
        .collect();
    names.join(", ")
}

/// Says why a request to RomM at `host` failed, and offers to connect again.
fn request_failed(
    strings: &Strings,
    host: &str,
    error: RequestError,
    pocket_sync: &mut impl PocketSync,
) -> PluginMessage {
    pocket_sync.log(&failed_request_line(strings, host, error));
    ui::connect(strings, host)
}

/// The log line saying a request to RomM at `host` failed, and why: `request_error` marked ❌.
fn failed_request_line(strings: &Strings, host: &str, error: RequestError) -> String {
    let line = request_error(strings, host, error);
    strings.fill(Key::MarkedFailed, &[("line", &line)])
}

/// Why a request to RomM at `host` failed, unmarked, for another line's `{reason}`.
fn request_error(strings: &Strings, host: &str, error: RequestError) -> String {
    match error {
        RequestError::NoResponse => strings.fill(Key::NoResponse, &[("host", host)]),
        RequestError::Unexpected(status) => strings.fill(
            Key::UnexpectedAnswer,
            &[("host", host), ("status", &status.to_string())],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card;
    use crate::card::{FormatProblem, test_json};
    use crate::pocket_sync::FakePocketSync;
    use crate::romm::pairing::{
        BACKOFF, POLL_INTERVAL, read_only_permissions, test_init_response, test_token_response,
    };
    use crate::romm::snapshots::{TestSave, test_channel_json, test_snapshot_json};
    use crate::romm::{test_error_response, test_sign_in};
    use extism_pdk::json::json;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    const HOST: &str = "https://romm.example.com";
    const HEARTBEAT: &str = "https://romm.example.com/api/heartbeat";
    const DEVICE: &str = "https://romm.example.com/api/devices/c1a2";
    const OLD_DEVICE: &str = "https://romm.example.com/api/devices/b7e9";
    const INIT: &str = "https://romm.example.com/api/auth/device/init";
    const TOKEN: &str = "https://romm.example.com/api/auth/device/token";
    const APPROVAL: &str = "https://romm.example.com/pair/device?user_code=FDF64KC5";
    const CODE: (&str, &str) = ("code", "FDF64KC5");

    fn english() -> Strings {
        Strings::new("en-US")
    }

    fn heartbeat(version: &str) -> String {
        format!(r#"{{"SYSTEM": {{"VERSION": "{version}"}}}}"#)
    }

    /// A Pocket card whose `server.json` holds `HOST`, and collection 7, Analogue Pocket, as the
    /// Pocket collection.
    fn card_with_server() -> TempDir {
        let root = card::test_card();
        let card = Card::new(root.path());
        card.save_server_host(HOST).unwrap();
        let pocket_collection = PocketCollection {
            id: 7,
            name: "Analogue Pocket".into(),
        };
        card.save_pocket_collection(&pocket_collection).unwrap();
        root
    }

    /// The sign-in `signed_in_card` saves.
    fn card_sign_in() -> SignIn {
        test_sign_in("rmm_saved")
    }

    /// A Pocket card whose `server.json` holds `HOST` and a sign-in.
    fn signed_in_card() -> TempDir {
        let root = card_with_server();
        Card::new(root.path())
            .save_sign_in(&card_sign_in())
            .unwrap();
        root
    }

    /// RomM 5.5.0 at `host`. The test adds its other answers.
    fn romm(host: &str) -> FakePocketSync {
        let mut pocket_sync = FakePocketSync::default();
        let heartbeat_url = format!("{host}/api/heartbeat");
        pocket_sync.respond("GET", &heartbeat_url, 200, heartbeat("5.5.0"));
        pocket_sync
    }

    /// RomM 5.5.0 at `host`, accepting the saved sign-in.
    fn romm_at(host: &str) -> FakePocketSync {
        let mut pocket_sync = romm(host);
        let device = format!("{host}/api/devices/c1a2");
        pocket_sync.respond("GET", &device, 200, r#"{"id": "c1a2", "user_id": 1}"#);
        pocket_sync
    }

    /// RomM 5.5.0 at `HOST`, ready to start pairing. The test queues its answers to polls.
    fn romm_to_pair() -> FakePocketSync {
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("POST", INIT, 201, test_init_response());
        pocket_sync
    }

    /// Queues RomM's answers to the next two polls: still waiting, then approved with
    /// `permissions`.
    fn approve(pocket_sync: &mut FakePocketSync, permissions: &[Permission]) {
        let pending = test_error_response("authorization_pending");
        pocket_sync.respond("POST", TOKEN, 400, &pending);
        pocket_sync.respond("POST", TOKEN, 200, test_token_response(permissions));
    }

    /// The sign-in `test_token_response` hands over.
    fn paired_sign_in() -> SignIn {
        test_sign_in("rmm_paired")
    }

    /// A sign-in for a device RomM no longer has.
    fn old_sign_in() -> SignIn {
        SignIn::new("rmm_old".into(), "b7e9".into()).unwrap()
    }

    /// A Pocket card whose `server.json` holds `HOST` and `old_sign_in`.
    fn card_with_a_deleted_device() -> TempDir {
        let root = card_with_server();
        Card::new(root.path()).save_sign_in(&old_sign_in()).unwrap();
        root
    }

    /// RomM 5.5.0 at `HOST`, rejecting `old_sign_in` and pairing the Pocket as a new device.
    fn romm_with_a_new_device() -> FakePocketSync {
        let mut pocket_sync = romm_to_pair();
        let rejected = test_error_response("Not authenticated");
        pocket_sync.respond("GET", OLD_DEVICE, 401, &rejected);
        approve(&mut pocket_sync, &Permission::ALL);
        pocket_sync
    }

    /// Checks `line` is in the log `lines`.
    fn assert_logged(lines: &[String], line: &str) {
        let count = line.split('\n').count();
        let logged = lines.windows(count).any(|logged| logged.join("\n") == line);
        assert!(logged, "{line:?} isn't logged in {lines:#?}");
    }

    /// The summary's lines about saves, `uploaded` and `downloaded`, with `conflicts` left.
    fn saves_summary(uploaded: usize, downloaded: usize, conflicts: usize) -> String {
        format!(
            "Save Upload Results:\n    \
             Uploaded to RomM: {uploaded}\n    \
             Copied from RomM: {downloaded}\n    \
             Deleted from the Pocket: 0\n    \
             Conflicts left: {conflicts}\n    \
             Couldn't be synced: 0"
        )
    }

    /// The log line of the heading `title`.
    fn heading(title: &str) -> String {
        format!("──────── {title} ────────")
    }

    /// The log lines a run starts under or ends with: the heading `title` between two rules.
    fn framed(title: &str) -> [String; 3] {
        let keys = [
            Key::StartingSync,
            Key::SyncComplete,
            Key::StartingRepair,
            Key::RepairComplete,
            Key::StartingUnpair,
            Key::UnpairComplete,
        ];
        let headings = keys.map(|key| english().get(key).to_string());
        let heading = headings.iter().find(|heading| heading.contains(title));
        let lines: Vec<String> = heading
            .expect("a heading")
            .lines()
            .map(Into::into)
            .collect();
        lines.try_into().expect("a heading between two rules")
    }

    /// Checks that the log `lines` have the heading `start` below a blank line, and end with the
    /// heading `end`, each between two rules.
    fn assert_headed(lines: &[String], start: &str, end: &str) {
        let [above, start, below] = framed(start);
        let start = [BLANK_LINE.to_string(), above, start, below];
        let started = lines.windows(4).filter(|lines| **lines == start).count();
        assert_eq!(started, 1, "{lines:#?}");
        assert!(lines.ends_with(&framed(end)), "{lines:#?}");
    }

    /// Checks that the log `lines` don't say a sync is complete.
    fn assert_not_complete(lines: &[String]) {
        let complete = lines.iter().any(|line| line.contains("Sync Complete"));
        assert!(!complete, "{lines:#?}");
    }

    /// Checks `line`, a line with its `{reason}` still to fill, is in the log `lines` with a reason,
    /// for a reason the system gives.
    fn assert_logged_with_reason(lines: &[String], line: &str) {
        let (before, after) = line.split_once("{reason}").expect("a line with a reason");
        let logged = lines.iter().any(|logged| {
            logged.len() > before.len() + after.len()
                && logged.starts_with(before)
                && logged.ends_with(after)
        });
        assert!(logged, "{line:?} isn't logged in {lines:#?}");
    }

    /// `line`, saying why a request failed, as the log says it on its own: marked ❌.
    fn marked_failed(line: String) -> String {
        english().fill(Key::MarkedFailed, &[("line", &line)])
    }

    /// Checks no line holds a token or the code pairing polls with.
    fn assert_no_secrets(lines: &[String]) {
        for line in lines {
            assert!(!line.contains("rmm_"), "{line}");
            assert!(!line.contains("dddd"), "{line}");
        }
    }

    /// Pocket Sync's reply giving `value` as the answer to the question named `name`.
    fn answer_to(name: &str, value: &str) -> HostMessage {
        HostMessage::Answer {
            name: name.into(),
            value: value.into(),
        }
    }

    /// `host/tmp/` for a run on the card at `root`: in the test's folder, beside the card's own
    /// folders.
    fn staging(root: &TempDir) -> Staging {
        Staging::new(root.path().join("host/tmp"))
    }

    fn backups(root: &TempDir) -> Backups {
        Backups::new(root.path().join("host/backups"))
    }

    /// Starts a run on the card at `root`, then gives each answer in turn to the question waiting.
    /// Returns the last question.
    fn play(root: &TempDir, pocket_sync: &mut FakePocketSync, answers: &[&str]) -> PluginMessage {
        let (mut run, mut question) = start(
            "en-US",
            Card::new(root.path()),
            staging(root),
            backups(root),
            pocket_sync,
        );
        for value in answers {
            let run = run.as_mut().expect("a run is going");
            let name = question.name().expect("a question is waiting");
            question = handle(answer_to(name, value), run, pocket_sync);
        }
        question
    }

    /// A run started on the card at `root`, waiting for its first answer.
    fn started(root: &TempDir, pocket_sync: &mut FakePocketSync) -> Run {
        let (run, _) = start(
            "en-US",
            Card::new(root.path()),
            staging(root),
            backups(root),
            pocket_sync,
        );
        run.expect("a run is going")
    }

    #[test]
    fn a_new_pocket_gets_an_id_and_is_asked_for_the_server() {
        let root = card::test_card();
        let mut pocket_sync = FakePocketSync::default();
        let question = play(&root, &mut pocket_sync, &[]);
        assert_eq!(question, ui::server(&english(), None));
        // Checked before anything that would write it.
        assert!(root.path().join("romm-sync/device.json").is_file());
        assert_eq!(pocket_sync.lines, Vec::<String>::new());
    }

    #[test]
    fn a_run_starts_by_removing_leftover_part_files() {
        let root = card_with_server();
        let part = root.path().join("romm-sync/server.json.part");
        fs::write(&part, "{").unwrap();
        play(&root, &mut FakePocketSync::default(), &[]);
        assert!(!part.exists());
    }

    #[test]
    fn a_run_starts_by_emptying_the_downloads_a_stopped_run_left_on_the_computer() {
        let root = card_with_server();
        let left = root.path().join("host/tmp/12");
        fs::create_dir_all(&left).unwrap();
        fs::write(left.join("download"), "half a game").unwrap();
        play(&root, &mut FakePocketSync::default(), &[]);
        assert!(!root.path().join("host/tmp").exists());
    }

    #[test]
    fn a_pocket_with_a_server_is_offered_connect_and_options() {
        let mut pocket_sync = FakePocketSync::default();
        let question = play(&card_with_server(), &mut pocket_sync, &[]);
        assert_eq!(question, ui::connect(&english(), HOST));
    }

    #[test]
    fn a_card_that_isnt_a_pockets_ends_the_run() {
        let root = tempfile::tempdir().unwrap();
        let mut pocket_sync = FakePocketSync::default();
        assert_eq!(play(&root, &mut pocket_sync, &[]), PluginMessage::Exit);
        assert_eq!(pocket_sync.lines, [english().get(Key::NotAPocketCard)]);
        assert!(!root.path().join("romm-sync").exists());
    }

    #[test]
    fn an_unreadable_pocket_id_ends_the_run() {
        let root = card::test_card();
        fs::create_dir(root.path().join("romm-sync")).unwrap();
        fs::write(root.path().join("romm-sync/device.json"), "{").unwrap();
        let mut pocket_sync = FakePocketSync::default();
        assert_eq!(play(&root, &mut pocket_sync, &[]), PluginMessage::Exit);
        let mismatch = english().fill(Key::PocketIdMismatch, &[("reason", &ends_early())]);
        assert_eq!(pocket_sync.lines, [mismatch]);
    }

    #[test]
    fn an_unreadable_server_json_ends_the_run_and_is_kept() {
        let root = card::test_card();
        fs::create_dir(root.path().join("romm-sync")).unwrap();
        let server_file = root.path().join("romm-sync/server.json");
        fs::write(&server_file, "{").unwrap();
        let mut pocket_sync = FakePocketSync::default();
        assert_eq!(play(&root, &mut pocket_sync, &[]), PluginMessage::Exit);
        let reason = ("reason", ends_early());
        let unreadable = english().fill(Key::ServerFileUnreadable, &[(reason.0, &reason.1)]);
        assert_eq!(pocket_sync.lines, [unreadable]);
        assert_eq!(fs::read_to_string(&server_file).unwrap(), "{");
    }

    #[test]
    fn server_json_broken_while_the_plugin_waits_ends_the_run() {
        let root = card_with_server();
        let mut pocket_sync = FakePocketSync::default();
        let mut run = started(&root, &mut pocket_sync);
        fs::write(root.path().join("romm-sync/server.json"), "{").unwrap();
        let connect = answer_to(ui::CONNECT, "Connect");
        assert_eq!(
            handle(connect, &mut run, &mut pocket_sync),
            PluginMessage::Exit
        );
        let reason = ends_early();
        let unreadable = english().fill(Key::ServerFileUnreadable, &[("reason", &reason)]);
        assert_eq!(pocket_sync.lines[0], unreadable);
    }

    #[test]
    fn a_saved_address_that_cant_be_used_is_logged() {
        let root = card::test_card();
        fs::create_dir(root.path().join("romm-sync")).unwrap();
        let server_file = root.path().join("romm-sync/server.json");
        fs::write(&server_file, r#"{"host": "romm.example.com"}"#).unwrap();
        let mut pocket_sync = FakePocketSync::default();
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::connect(&english(), "romm.example.com"));
        let bad = english().fill(Key::BadSavedHost, &[("host", "romm.example.com")]);
        assert_eq!(pocket_sync.lines[1], bad);
    }

    #[test]
    fn a_typed_address_is_saved_and_connected_to() {
        let root = card::test_card();
        let mut pocket_sync = romm_to_pair();
        approve(&mut pocket_sync, &Permission::ALL);
        pocket_sync.respond("GET", DEVICE, 200, r#"{"id": "c1a2", "user_id": 1}"#);
        pocket_sync.respond("GET", COLLECTIONS, 200, MY_COLLECTIONS);
        let question = play(&root, &mut pocket_sync, &[" https://romm.example.com "]);
        // A new Pocket is asked for its collection once it's paired.
        assert_eq!(question, collection_question(None, &["Favourites"]));
        assert_eq!(Card::new(root.path()).server_host(), Ok(Some(HOST.into())));
        assert_eq!(
            pocket_sync.lines[..2],
            [
                "Connecting to https://romm.example.com…",
                "Connected to RomM 5.5.0."
            ]
        );
    }

    #[test]
    fn an_answer_that_isnt_an_address_offers_try_again() {
        let root = card::test_card();
        let mut pocket_sync = FakePocketSync::default();
        for typed in ["romm.example.com", "", "https://:8080"] {
            let question = play(&root, &mut pocket_sync, &[typed]);
            assert_eq!(question, ui::bad_server(&english()), "{typed:?}");
        }
        assert_eq!(Card::new(root.path()).server_host(), Ok(None));
        let question = play(&root, &mut pocket_sync, &["romm.example.com", "Try again"]);
        assert_eq!(question, ui::server(&english(), None));
    }

    #[test]
    fn cancel_on_first_setup_ends_the_run() {
        let root = card::test_card();
        let mut pocket_sync = FakePocketSync::default();
        let question = play(&root, &mut pocket_sync, &["", "Cancel"]);
        assert_eq!(question, PluginMessage::Exit);
    }

    #[test]
    fn cancel_keeps_the_address_when_changing_it() {
        let root = card_with_server();
        let mut pocket_sync = FakePocketSync::default();
        let change = ["Options", "Change server address", "", "Cancel"];
        assert_eq!(
            play(&root, &mut pocket_sync, &change),
            ui::options(&english())
        );
        assert_eq!(Card::new(root.path()).server_host(), Ok(Some(HOST.into())));
        let again = ["Options", "Change server address", "", "Try again"];
        assert_eq!(
            play(&root, &mut pocket_sync, &again),
            ui::server(&english(), Some(HOST))
        );
    }

    #[test]
    fn connect_checks_the_server_and_the_saved_sign_in() {
        let mut pocket_sync = romm_at(HOST);
        let question = play(&signed_in_card(), &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::menu(&english()));
        assert_eq!(
            pocket_sync.lines,
            [
                "Connecting to https://romm.example.com…",
                "Connected to RomM 5.5.0.",
                "Signed in."
            ]
        );
        assert_eq!(
            pocket_sync.sent[1].headers,
            [("Authorization", "Bearer rmm_saved".to_string())]
        );
    }

    #[test]
    fn the_sign_in_check_accepts_a_403_and_fails_on_other_answers() {
        let status = [("host", HOST), ("status", "500")];
        let unexpected = marked_failed(english().fill(Key::UnexpectedAnswer, &status));
        for (status, question, line) in [
            (
                403,
                ui::menu(&english()),
                english().get(Key::SignedIn).to_string(),
            ),
            (500, ui::connect(&english(), HOST), unexpected),
        ] {
            let mut pocket_sync = romm(HOST);
            pocket_sync.respond("GET", DEVICE, status, test_error_response("Forbidden"));
            assert_eq!(
                play(&signed_in_card(), &mut pocket_sync, &["Connect"]),
                question
            );
            assert_eq!(pocket_sync.lines.last(), Some(&line));
        }
    }

    #[test]
    fn a_pocket_without_a_sign_in_pairs_on_connect() {
        let root = card_with_server();
        let mut pocket_sync = romm_to_pair();
        approve(&mut pocket_sync, &Permission::ALL);
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::menu(&english()));

        let card = Card::new(root.path());
        let init = pocket_sync.sent[1].json();
        let pocket_id = card.pocket_id().unwrap().to_string();
        assert_eq!(init["client_device_identifier"], pocket_id.as_str());
        assert_eq!(pocket_sync.opened, [APPROVAL]);
        assert_eq!(pocket_sync.waited, POLL_INTERVAL * 2);
        assert_eq!(card.sign_in(), Ok(Some(paired_sign_in())));
        assert_eq!(card.server_host(), Ok(Some(HOST.into())));
        assert_eq!(
            pocket_sync.lines[2..],
            [
                english().fill(Key::Pairing, &[CODE]),
                english().fill(Key::PairingLink, &[("url", APPROVAL)]),
                english().get(Key::Paired).to_string()
            ]
        );
        assert_no_secrets(&pocket_sync.lines);
    }

    #[test]
    fn a_sign_in_romm_rejects_is_replaced_by_pairing_again() {
        let root = signed_in_card();
        let mut pocket_sync = romm_to_pair();
        pocket_sync.respond("GET", DEVICE, 401, test_error_response("Not authenticated"));
        approve(&mut pocket_sync, &Permission::ALL);
        // RomM gives back the same device, so there's nothing to ask.
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::menu(&english()));
        assert_eq!(pocket_sync.lines[2], english().get(Key::SignInRejected));
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(paired_sign_in())));
        assert_no_secrets(&pocket_sync.lines);
    }

    #[test]
    fn a_new_device_is_asked_about_before_anything_is_saved() {
        let root = card_with_a_deleted_device();
        let mut pocket_sync = romm_with_a_new_device();
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::new_device(&english(), HOST));
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(old_sign_in())));
        assert_eq!(
            pocket_sync.lines[2..],
            [
                english().get(Key::SignInRejected).to_string(),
                english().fill(Key::Pairing, &[CODE]),
                english().fill(Key::PairingLink, &[("url", APPROVAL)]),
            ]
        );
        assert_no_secrets(&pocket_sync.lines);
    }

    #[test]
    fn a_device_id_without_a_sign_in_is_compared_too() {
        let root = card_with_server();
        let server_file = root.path().join("romm-sync/server.json");
        let file = format!(r#"{{"host": "{HOST}", "romm_device_id": "b7e9"}}"#);
        fs::write(&server_file, file).unwrap();
        let mut pocket_sync = romm_to_pair();
        approve(&mut pocket_sync, &Permission::ALL);
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::new_device(&english(), HOST));
        let card = Card::new(root.path());
        assert_eq!(card.romm_device_id(), Ok(Some("b7e9".into())));
    }

    #[test]
    fn pair_as_new_device_saves_the_new_sign_in() {
        let root = card_with_a_deleted_device();
        let mut pocket_sync = romm_with_a_new_device();
        let mut run = started(&root, &mut pocket_sync);
        let connect = answer_to(ui::CONNECT, "Connect");
        assert_eq!(
            handle(connect, &mut run, &mut pocket_sync),
            ui::new_device(&english(), HOST)
        );
        // The new device's collections may be another server's, so the Pocket's is asked again.
        pocket_sync.respond("GET", DEVICE, 200, r#"{"id": "c1a2", "user_id": 1}"#);
        pocket_sync.respond("GET", COLLECTIONS, 200, MY_COLLECTIONS);
        let pair = answer_to(ui::NEW_DEVICE, "Pair as new device");
        let labels = vec!["Favourites".to_string()];
        assert_eq!(
            handle(pair, &mut run, &mut pocket_sync),
            ui::collection(&english(), None, &labels, 0)
        );
        let card = Card::new(root.path());
        assert_eq!(card.sign_in(), Ok(Some(paired_sign_in())));
        assert_eq!(card.pocket_collection(), Ok(None));
        assert_logged(&pocket_sync.lines, english().get(Key::Paired));
    }

    #[test]
    fn pair_as_new_device_clears_the_old_devices_records_and_leaves_their_files() {
        let root = card_with_a_deleted_device();
        put_tetris_and_its_bios_file(&root, "b7e9");
        let mut pocket_sync = romm_with_a_new_device();
        pocket_sync.respond("GET", DEVICE, 200, r#"{"id": "c1a2", "user_id": 1}"#);
        pocket_sync.respond("GET", COLLECTIONS, 200, MY_COLLECTIONS);
        play(&root, &mut pocket_sync, &["Connect", "Pair as new device"]);
        assert_eq!(
            test_json::read(&manifest_file(&root, "")),
            json!({
                "schema": 1, "revision": 5, "romm_device_id": "c1a2", "games": {}, "bios_files": {}
            })
        );
        // The backup held the old records, which it would bring back.
        assert!(!manifest_file(&root, ".bak").exists());
        assert!(root.path().join(TETRIS_PATH).is_file());
        assert!(root.path().join(DMG_BIOS_PATH).is_file());
        assert_logged(&pocket_sync.lines, english().get(Key::RecordsCleared));
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(paired_sign_in())));
    }

    #[test]
    fn pair_as_new_device_replaces_a_manifest_it_cant_read() {
        let root = card_with_a_deleted_device();
        test_json::write_text(&manifest_file(&root, ""), "{");
        let mut pocket_sync = romm_with_a_new_device();
        pocket_sync.respond("GET", DEVICE, 200, r#"{"id": "c1a2", "user_id": 1}"#);
        pocket_sync.respond("GET", COLLECTIONS, 200, MY_COLLECTIONS);
        play(&root, &mut pocket_sync, &["Connect", "Pair as new device"]);
        assert_eq!(
            test_json::read(&manifest_file(&root, "")),
            json!({
                "schema": 1, "revision": 1, "romm_device_id": "c1a2", "games": {}, "bios_files": {}
            })
        );
        let replaced = english().fill(Key::ManifestReplaced, &[("reason", &ends_early())]);
        assert_logged(&pocket_sync.lines, &replaced);
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(paired_sign_in())));
    }

    #[test]
    fn pair_as_new_device_leaves_a_backup_it_cant_read_for_the_user() {
        let root = card_with_a_deleted_device();
        test_json::write_text(&manifest_file(&root, ".bak"), "{");
        let mut pocket_sync = romm_with_a_new_device();
        pocket_sync.respond("GET", DEVICE, 200, r#"{"id": "c1a2", "user_id": 1}"#);
        pocket_sync.respond("GET", COLLECTIONS, 200, MY_COLLECTIONS);
        play(&root, &mut pocket_sync, &["Connect", "Pair as new device"]);
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert_eq!(manifest["romm_device_id"], "c1a2");
        assert_eq!(
            fs::read_to_string(manifest_file(&root, ".bak")).unwrap(),
            "{"
        );
        let left = english().fill(Key::ManifestBackupLeft, &[("reason", &ends_early())]);
        assert_logged(&pocket_sync.lines, &left);
    }

    #[test]
    fn unpair_from_the_new_device_question_deletes_the_new_device() {
        let root = card_with_a_deleted_device();
        let mut pocket_sync = romm_with_a_new_device();
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        let question = play(&root, &mut pocket_sync, &["Connect", "Unpair", "Unpair"]);
        assert_eq!(question, ui::server(&english(), None));
        assert!(!root.path().join("romm-sync/server.json").exists());
        let deleted = pocket_sync.sent.last().unwrap();
        assert_eq!((deleted.method, deleted.url.as_str()), ("DELETE", DEVICE));
        assert_eq!(
            deleted.headers,
            [("Authorization", "Bearer rmm_paired".to_string())]
        );
        let unpaired = english().get(Key::Unpaired).to_string();
        assert_logged(&pocket_sync.lines, &unpaired);
        assert_headed(&pocket_sync.lines, "Unpairing", "Unpair Complete");
        assert_no_secrets(&pocket_sync.lines);
    }

    #[test]
    fn unpair_from_the_new_device_question_asks_first() {
        let root = card_with_a_deleted_device();
        let mut pocket_sync = romm_with_a_new_device();
        let asked = play(&root, &mut pocket_sync, &["Connect", "Unpair"]);
        assert_eq!(
            asked,
            ui::unpair_new_device(&english(), Some(OnPocket::default()))
        );
        let mut pocket_sync = romm_with_a_new_device();
        let question = play(&root, &mut pocket_sync, &["Connect", "Unpair", "Cancel"]);
        assert_eq!(question, ui::new_device(&english(), HOST));
        assert!(pocket_sync.sent.iter().all(|sent| sent.method != "DELETE"));
    }

    #[test]
    fn cancel_on_the_new_device_question_saves_nothing() {
        let root = card_with_a_deleted_device();
        let mut pocket_sync = romm_with_a_new_device();
        let question = play(&root, &mut pocket_sync, &["Connect", "Cancel"]);
        assert_eq!(question, ui::connect(&english(), HOST));
        let cancelled = english().get(Key::NewDeviceCancelled).to_string();
        assert_eq!(pocket_sync.lines.last(), Some(&cancelled));
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(old_sign_in())));
    }

    #[test]
    fn when_romm_doesnt_delete_the_new_device_nothing_changes_on_the_pocket() {
        let root = card_with_a_deleted_device();
        let mut pocket_sync = romm_with_a_new_device();
        let forbidden = test_error_response("Forbidden");
        pocket_sync.respond("DELETE", DEVICE, 403, &forbidden);
        let question = play(&root, &mut pocket_sync, &["Connect", "Unpair", "Unpair"]);
        assert_eq!(question, ui::options(&english()));
        let needs = ("permissions", "devices.write");
        let not_allowed = english().fill(Key::UnpairNotAllowed, &[needs]);
        assert_eq!(pocket_sync.lines.last(), Some(&not_allowed));
        let card = Card::new(root.path());
        assert_eq!(card.sign_in(), Ok(Some(old_sign_in())));
        assert_eq!(card.server_host(), Ok(Some(HOST.into())));
    }

    #[test]
    fn the_new_devices_sign_in_is_dropped_once_its_questions_are_left() {
        let root = card_with_a_deleted_device();
        let mut pocket_sync = romm_with_a_new_device();
        let mut run = started(&root, &mut pocket_sync);
        for (name, value, held) in [
            (ui::CONNECT, "Connect", true),
            (ui::NEW_DEVICE, "Unpair", true),
            (ui::UNPAIR_NEW_DEVICE, "Cancel", true),
            (ui::NEW_DEVICE, "Cancel", false),
        ] {
            handle(answer_to(name, value), &mut run, &mut pocket_sync);
            assert_eq!(run.new_device.is_some(), held, "{value} to {name}");
        }
    }

    #[test]
    fn an_answer_to_the_new_device_question_without_its_device_asks_again() {
        let strings = english();
        let asked = ui::new_device(&strings, HOST);
        let mut run = Run {
            asked: asked.clone(),
            strings,
            card: Card::new("unused"),
            staging: Staging::new("unused"),
            backups: Backups::new("unused"),
            pocket_id: PocketId::parse("6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71").unwrap(),
            new_device: None,
            collections: None,
            planned: None,
            conflicts: None,
        };
        let mut pocket_sync = FakePocketSync::default();
        for value in ["Pair as new device", "Cancel"] {
            let answer = answer_to(ui::NEW_DEVICE, value);
            assert_eq!(handle(answer, &mut run, &mut pocket_sync), asked, "{value}");
        }
    }

    #[test]
    fn pairing_that_isnt_approved_offers_connect_again() {
        for (answer, reason) in [
            (
                "access_denied",
                english().get(Key::PairingDenied).to_string(),
            ),
            (
                "expired_token",
                english().fill(Key::PairingExpired, &[CODE]),
            ),
        ] {
            let root = card_with_server();
            let mut pocket_sync = romm_to_pair();
            pocket_sync.respond("POST", TOKEN, 400, test_error_response(answer));
            let question = play(&root, &mut pocket_sync, &["Connect"]);
            assert_eq!(question, ui::connect(&english(), HOST));
            assert_eq!(pocket_sync.lines.last(), Some(&reason));
            assert_eq!(Card::new(root.path()).sign_in(), Ok(None));
        }
    }

    #[test]
    fn pairing_stops_waiting_when_the_code_expires() {
        let mut pocket_sync = romm_to_pair();
        pocket_sync.respond("POST", TOKEN, 400, test_error_response("slow_down"));
        let question = play(&card_with_server(), &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::connect(&english(), HOST));

        let expires_in = Duration::from_secs(600);
        let waited = pocket_sync.waited;
        assert!(
            waited >= expires_in && waited < expires_in + POLL_INTERVAL,
            "{waited:?}"
        );
        let expired = english().fill(Key::PairingExpired, &[CODE]);
        assert_eq!(pocket_sync.lines.last(), Some(&expired));
    }

    #[test]
    fn pairing_waits_longer_when_romm_has_had_too_many_polls() {
        let mut pocket_sync = romm_to_pair();
        let too_many = test_error_response("Too many polling attempts.");
        pocket_sync.respond("POST", TOKEN, 429, &too_many);
        approve(&mut pocket_sync, &Permission::ALL);
        let question = play(&card_with_server(), &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::menu(&english()));
        // The 429, then two polls each waiting longer.
        assert_eq!(pocket_sync.waited, POLL_INTERVAL * 3 + BACKOFF * 2);
    }

    #[test]
    fn missing_permissions_are_logged_with_the_features_they_turn_off() {
        let mut pocket_sync = romm_to_pair();
        approve(&mut pocket_sync, &read_only_permissions());
        let question = play(&card_with_server(), &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::menu(&english()));
        assert_eq!(
            pocket_sync.lines[5..],
            [
                "⚠️ RomM didn't allow everything RomM Sync asked for. Missing: collections.write, devices.write, assets.write.",
                "⏭️ Creating the Analogue Pocket collection is off: it needs collections.write.",
                "⏭️ Syncing saves is off: it needs assets.read, assets.write, devices.read, devices.write.",
            ]
        );
    }

    #[test]
    fn pairing_that_cant_start_offers_connect_again() {
        let status = [("host", HOST), ("status", "500")];
        let unexpected = marked_failed(english().fill(Key::UnexpectedAnswer, &status));
        for (status, reason) in [
            (429, english().get(Key::PairingBusy).to_string()),
            (500, unexpected),
        ] {
            let mut pocket_sync = romm(HOST);
            let too_many = test_error_response("Too many authorize attempts.");
            pocket_sync.respond("POST", INIT, status, &too_many);
            let question = play(&card_with_server(), &mut pocket_sync, &["Connect"]);
            assert_eq!(question, ui::connect(&english(), HOST));
            assert_eq!(pocket_sync.lines.last(), Some(&reason));
            assert!(pocket_sync.opened.is_empty());
        }
    }

    #[test]
    fn a_sign_in_that_cant_be_saved_ends_the_run() {
        let root = card_with_server();
        // A folder where the file being written goes.
        fs::create_dir(root.path().join("romm-sync/server.json.part")).unwrap();
        let mut pocket_sync = romm_to_pair();
        approve(&mut pocket_sync, &Permission::ALL);
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        assert_eq!(question, PluginMessage::Exit);
        assert_logged_with_reason(&pocket_sync.lines, english().get(Key::SignInNotSaved));
        assert_no_secrets(&pocket_sync.lines);
    }

    #[test]
    fn a_server_that_cant_be_used_is_offered_again() {
        let too_old = english().fill(
            Key::RommTooOld,
            &[("host", HOST), ("version", "5.4.2"), ("minimum", "5.5")],
        );
        let not_romm = english().fill(Key::NotRomm, &[("host", HOST), ("status", "404")]);
        for (status, body, reason) in [
            (200, heartbeat("5.4.2"), too_old),
            (404, "Not Found".to_string(), not_romm),
        ] {
            let mut pocket_sync = FakePocketSync::default();
            pocket_sync.respond("GET", HEARTBEAT, status, &body);
            let question = play(&card_with_server(), &mut pocket_sync, &["Connect"]);
            assert_eq!(question, ui::connect(&english(), HOST));
            assert_eq!(pocket_sync.lines[1], reason);
        }
    }

    #[test]
    fn edits_to_server_json_are_used_on_connect() {
        let root = signed_in_card();
        let other = "http://192.168.1.5:8080";
        let mut pocket_sync = romm_at(other);
        let mut run = started(&root, &mut pocket_sync);
        Card::new(root.path()).save_server_host(other).unwrap();
        let connect = answer_to(ui::CONNECT, "Connect");
        assert_eq!(
            handle(connect, &mut run, &mut pocket_sync),
            ui::menu(&english())
        );
    }

    #[test]
    fn options_change_the_server_address_and_keep_the_sign_in() {
        let root = signed_in_card();
        let other = "http://192.168.1.5:8080";
        let mut pocket_sync = romm_at(other);
        let asked = play(
            &root,
            &mut pocket_sync,
            &["Options", "Change server address"],
        );
        assert_eq!(asked, ui::server(&english(), Some(HOST)));

        let answers = ["Options", "Change server address", other];
        assert_eq!(
            play(&root, &mut pocket_sync, &answers),
            ui::menu(&english())
        );
        let card = Card::new(root.path());
        assert_eq!(card.server_host(), Ok(Some(other.into())));
        // A server that moved accepts it, so there's no pairing again.
        assert_eq!(card.sign_in(), Ok(Some(card_sign_in())));
        assert_eq!(pocket_sync.opened, Vec::<String>::new());
    }

    #[test]
    fn server_settings_change_the_server_address_as_options_do() {
        let root = signed_in_card();
        let other = "http://192.168.1.5:8080";
        let mut pocket_sync = romm_at(HOST);
        let heartbeat_url = format!("{other}/api/heartbeat");
        pocket_sync.respond("GET", &heartbeat_url, 200, heartbeat("5.5.0"));
        let device = format!("{other}/api/devices/c1a2");
        pocket_sync.respond("GET", &device, 200, r#"{"id": "c1a2", "user_id": 1}"#);
        let answers = [
            "Connect",
            "Settings",
            "Server settings",
            "Change server address",
        ];
        let asked = play(&root, &mut pocket_sync, &answers);
        assert_eq!(asked, ui::server_from_settings(&english(), Some(HOST)));
        // Cancel, after an answer that isn't an address, goes back to Server settings.
        let not_an_address = [&answers[..], &["romm"]].concat();
        let question = play(&root, &mut pocket_sync, &not_an_address);
        assert_eq!(question, ui::bad_server_from_settings(&english()));
        let cancelled = [&not_an_address[..], &["Cancel"]].concat();
        let question = play(&root, &mut pocket_sync, &cancelled);
        assert_eq!(question, server_settings_with("Analogue Pocket"));
        let again = [&not_an_address[..], &["Try again"]].concat();
        let question = play(&root, &mut pocket_sync, &again);
        assert_eq!(question, ui::server_from_settings(&english(), Some(HOST)));
        assert_eq!(Card::new(root.path()).server_host(), Ok(Some(HOST.into())));

        let changed = [&answers[..], &[other]].concat();
        assert_eq!(
            play(&root, &mut pocket_sync, &changed),
            ui::menu(&english())
        );
        let card = Card::new(root.path());
        assert_eq!(card.server_host(), Ok(Some(other.into())));
        assert_eq!(card.sign_in(), Ok(Some(card_sign_in())));
    }

    #[test]
    fn unpair_deletes_the_device_in_romm_and_server_json_on_the_card() {
        let root = signed_in_card();
        let pocket_id = Card::new(root.path()).pocket_id().unwrap();
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        let question = play(&root, &mut pocket_sync, &["Options", "Unpair", "Unpair"]);
        assert_eq!(question, ui::server(&english(), None));

        let card = Card::new(root.path());
        assert!(!root.path().join("romm-sync/server.json").exists());
        assert_eq!(card.pocket_id().unwrap(), pocket_id);
        let deleted = pocket_sync.sent.last().unwrap();
        assert_eq!((deleted.method, deleted.url.as_str()), ("DELETE", DEVICE));
        assert_eq!(
            deleted.headers,
            [("Authorization", "Bearer rmm_saved".to_string())]
        );
        assert_headed(&pocket_sync.lines, "Unpairing", "Unpair Complete");
        assert_eq!(
            pocket_sync.lines[6..8],
            [english().get(Key::Unpairing), english().get(Key::Unpaired),]
        );
        assert_no_secrets(&pocket_sync.lines);
    }

    #[test]
    fn unpair_asks_first_and_cancel_changes_nothing() {
        let root = signed_in_card();
        let mut pocket_sync = FakePocketSync::default();
        let asked = play(&root, &mut pocket_sync, &["Options", "Unpair"]);
        assert_eq!(asked, ui::unpair(&english(), Some(OnPocket::default())));
        let question = play(&root, &mut pocket_sync, &["Options", "Unpair", "Cancel"]);
        assert_eq!(question, ui::options(&english()));
        assert!(pocket_sync.sent.is_empty());
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(card_sign_in())));
    }

    /// Puts Tetris and the Game Boy boot ROM on the card at `root` as RomM Sync does, recorded in
    /// a manifest, and its backup, for RomM device `device_id`.
    fn put_tetris_and_its_bios_file(root: &TempDir, device_id: &str) {
        // Written over what an earlier run of the test left, which `Card::write_game` wouldn't do.
        for (path, bytes) in [(TETRIS_PATH, TETRIS_BYTES), (DMG_BIOS_PATH, DMG_BOOT)] {
            let file = root.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        let tetris_md5 = crate::hash::md5(TETRIS_BYTES);
        let tetris = json!({
            "path": TETRIS_PATH, "size": TETRIS_BYTES.len(), "md5": tetris_md5,
            "romm_file_id": 31, "romm_file_name": "Tetris (World).gb",
            "romm_file_size": TETRIS_BYTES.len(), "romm_file_md5": tetris_md5, "source": "file"
        });
        let game = json!({
            "name": "Tetris", "platform": "gb", "files": [tetris], "added_at": "2026-11-18T09:05:00Z"
        });
        let bios_md5 = crate::hash::md5(DMG_BOOT);
        let bios = json!({
            "size": DMG_BOOT.len(), "md5": bios_md5, "romm_firmware_id": 6,
            "romm_file_name": "gb_bios.bin", "romm_file_md5": bios_md5
        });
        let manifest = json!({
            "schema": 1, "revision": 4, "romm_device_id": device_id,
            "games": {"12": game}, "bios_files": {DMG_BIOS_PATH: bios}
        });
        test_json::write(&manifest_file(root, ""), &manifest);
        test_json::write(&manifest_file(root, ".bak"), &manifest);
    }

    /// What unpairing a Pocket with Tetris and its BIOS file on it removes.
    const TETRIS_AND_ITS_BIOS_FILE: OnPocket = OnPocket {
        games: 1,
        bios_files: 1,
    };

    /// The lines saying how many games and BIOS files were removed.
    fn removed(games: &str, bios_files: &str) -> [String; 2] {
        [
            english().fill(Key::GamesRemoved, &[("count", games)]),
            english().fill(Key::BiosRemoved, &[("count", bios_files)]),
        ]
    }

    #[test]
    fn unpair_says_how_many_games_and_bios_files_it_removes() {
        let root = signed_in_card();
        put_tetris_and_its_bios_file(&root, "c1a2");
        let mut pocket_sync = FakePocketSync::default();
        let asked = play(&root, &mut pocket_sync, &["Options", "Unpair"]);
        assert_eq!(
            asked,
            ui::unpair(&english(), Some(TETRIS_AND_ITS_BIOS_FILE))
        );
        let PluginMessage::Choice { query, .. } = asked else {
            panic!("{asked:?}");
        };
        assert!(query.contains("(games: 1, BIOS files: 1)"), "{query}");
    }

    #[test]
    fn unpair_removes_the_games_and_bios_files_it_put_on_the_pocket_and_their_record() {
        let root = signed_in_card();
        put_tetris_and_its_bios_file(&root, "c1a2");
        let save = root.path().join(TETRIS_SAVE_PATH);
        test_json::write_text(&save, "a save");
        // Left by cut-off writes: a game copy, and the manifest's.
        let part = root
            .path()
            .join("Assets/gba/common/Metroid.gba.romm-sync.part");
        test_json::write_text(&part, "half a game");
        test_json::write_text(&manifest_file(&root, ".tmp"), "{");
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        let question = play(&root, &mut pocket_sync, &["Options", "Unpair", "Unpair"]);
        assert_eq!(question, ui::server(&english(), None));
        assert!(!root.path().join(TETRIS_PATH).exists());
        assert!(!root.path().join(DMG_BIOS_PATH).exists());
        assert!(save.is_file());
        assert!(!part.exists());
        assert!(!manifest_file(&root, "").exists());
        assert!(!manifest_file(&root, ".bak").exists());
        assert!(!manifest_file(&root, ".tmp").exists());
        assert!(!test_json::file(&root, "server.json").exists());
        let [games, bios_files] = removed("1", "1");
        assert_eq!(
            pocket_sync.lines[6..11],
            [
                english().get(Key::Unpairing).to_string(),
                english().get(Key::RemovingFiles).to_string(),
                games,
                bios_files,
                english().get(Key::Unpaired).to_string(),
            ]
        );
    }

    #[test]
    fn unpair_removes_a_file_even_when_it_changed_since_it_was_put_on_the_pocket() {
        let root = signed_in_card();
        put_tetris_and_its_bios_file(&root, "c1a2");
        // A patched Tetris, still where the manifest records it.
        fs::write(root.path().join(TETRIS_PATH), b"a patched game").unwrap();
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        play(&root, &mut pocket_sync, &["Options", "Unpair", "Unpair"]);
        assert!(!root.path().join(TETRIS_PATH).exists());
        let [games, _] = removed("1", "1");
        assert_logged(&pocket_sync.lines, &games);
    }

    #[test]
    fn unpair_with_a_manifest_it_cant_read_leaves_the_files_and_deletes_it() {
        let root = signed_in_card();
        put_tetris_and_its_bios_file(&root, "c1a2");
        test_json::write_text(&manifest_file(&root, ""), "{");
        test_json::write_text(&manifest_file(&root, ".bak"), "{");
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        let question = play(&root, &mut pocket_sync, &["Options", "Unpair", "Unpair"]);
        assert_eq!(question, ui::server(&english(), None));
        // Said once, before the question, which says the files stay; then only that they did.
        let reason = ends_early();
        let unreadable = english().fill(Key::ManifestUnreadableAtUnpair, &[("reason", &reason)]);
        let left = english().get(Key::FilesLeftOnPocket).to_string();
        assert_eq!(pocket_sync.lines[..1], [unreadable]);
        assert_eq!(
            pocket_sync.lines[7..9],
            [english().get(Key::Unpairing), &left]
        );
        assert!(root.path().join(TETRIS_PATH).is_file());
        assert!(root.path().join(DMG_BIOS_PATH).is_file());
        assert!(!manifest_file(&root, "").exists());
        assert!(!manifest_file(&root, ".bak").exists());
        assert!(!test_json::file(&root, "server.json").exists());
    }

    #[test]
    fn unpair_never_uses_the_manifests_backup() {
        let root = signed_in_card();
        put_tetris_and_its_bios_file(&root, "c1a2");
        fs::remove_file(manifest_file(&root, "")).unwrap();
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        let asked = play(&root, &mut pocket_sync, &["Options", "Unpair"]);
        assert_eq!(asked, ui::unpair(&english(), Some(OnPocket::default())));
        play(&root, &mut pocket_sync, &["Options", "Unpair", "Unpair"]);
        assert!(root.path().join(TETRIS_PATH).is_file());
        assert!(!manifest_file(&root, ".bak").exists());
    }

    #[test]
    fn a_pocket_without_a_sign_in_isnt_paired() {
        let mut pocket_sync = FakePocketSync::default();
        let question = play(
            &card_with_server(),
            &mut pocket_sync,
            &["Options", "Unpair"],
        );
        assert_eq!(question, ui::options(&english()));
        assert_eq!(pocket_sync.lines, [english().get(Key::NotPaired)]);
    }

    #[test]
    fn when_romm_doesnt_delete_the_device_nothing_changes_on_the_pocket() {
        let status = [("host", HOST), ("status", "500")];
        let unexpected = marked_failed(english().fill(Key::UnexpectedAnswer, &status));
        for (status, reason) in [
            (401, english().get(Key::UnpairRejected).to_string()),
            (
                403,
                english().fill(Key::UnpairNotAllowed, &[("permissions", "devices.write")]),
            ),
            (404, english().get(Key::UnpairNoDevice).to_string()),
            (500, unexpected),
        ] {
            let root = signed_in_card();
            put_tetris_and_its_bios_file(&root, "c1a2");
            let mut pocket_sync = romm(HOST);
            pocket_sync.respond("DELETE", DEVICE, status, test_error_response("x"));
            let question = play(&root, &mut pocket_sync, &["Options", "Unpair", "Unpair"]);
            assert_eq!(question, ui::options(&english()), "{status}");
            assert_eq!(pocket_sync.lines.last(), Some(&reason));
            let card = Card::new(root.path());
            assert_eq!(card.sign_in(), Ok(Some(card_sign_in())));
            assert_eq!(card.server_host(), Ok(Some(HOST.into())));
            assert!(card.has(TETRIS_PATH) && card.has(DMG_BIOS_PATH));
            assert!(manifest_file(&root, "").is_file());
        }
    }

    #[test]
    fn unpair_needs_the_server_to_answer_as_romm() {
        let root = signed_in_card();
        let mut pocket_sync = FakePocketSync::default();
        pocket_sync.respond("GET", HEARTBEAT, 404, "Not Found");
        let question = play(&root, &mut pocket_sync, &["Options", "Unpair", "Unpair"]);
        assert_eq!(question, ui::options(&english()));
        let not_romm = english().fill(Key::NotRomm, &[("host", HOST), ("status", "404")]);
        assert_eq!(pocket_sync.lines.last(), Some(&not_romm));
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(card_sign_in())));
    }

    #[test]
    fn back_leaves_options() {
        let mut pocket_sync = FakePocketSync::default();
        let question = play(&card_with_server(), &mut pocket_sync, &["Options", "Back"]);
        assert_eq!(question, ui::connect(&english(), HOST));
    }

    #[test]
    fn exit_ends_the_run() {
        let mut pocket_sync = FakePocketSync::default();
        let question = play(&card_with_server(), &mut pocket_sync, &["Exit"]);
        assert_eq!(question, PluginMessage::Exit);
    }

    #[test]
    fn kill_ends_the_run() {
        let root = card_with_server();
        let mut pocket_sync = FakePocketSync::default();
        let mut run = started(&root, &mut pocket_sync);
        assert_eq!(
            handle(HostMessage::Kill, &mut run, &mut pocket_sync),
            PluginMessage::Exit
        );
    }

    /// Gives `value` as the answer to question `name` while the menu is waiting. Returns the next
    /// question and the log.
    fn at_menu(name: &str, value: &str) -> (PluginMessage, Vec<String>) {
        let strings = english();
        let mut run = Run {
            asked: ui::menu(&strings),
            strings,
            card: Card::new("unused"),
            staging: Staging::new("unused"),
            backups: Backups::new("unused"),
            pocket_id: PocketId::parse("6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71").unwrap(),
            new_device: None,
            collections: None,
            planned: None,
            conflicts: None,
        };
        let mut pocket_sync = FakePocketSync::default();
        let question = handle(answer_to(name, value), &mut run, &mut pocket_sync);
        (question, pocket_sync.lines)
    }

    const COLLECTION_URL: &str = "https://romm.example.com/api/collections/7";
    const COLLECTIONS: &str = "https://romm.example.com/api/collections";
    const CREATE_COLLECTION: &str =
        "https://romm.example.com/api/collections?is_public=false&is_favorite=false";
    /// The user's collections, user 1's, and another user's public one.
    const MY_COLLECTIONS: &str = r#"[
        {"id": 7, "name": "Analogue Pocket", "user_id": 1},
        {"id": 3, "name": "Favourites", "user_id": 1},
        {"id": 9, "name": "Their RPGs", "user_id": 2}
    ]"#;
    const CONFIG: &str = "https://romm.example.com/api/config";
    const REGION_CONFIG: &str = r#"{"SCAN_REGION_PRIORITY": ["us", "wor", "ss", "eu", "jp"]}"#;
    const TETRIS_FILE: &str =
        "https://romm.example.com/api/roms/12/content/Tetris%20(World).gb?file_ids=31";
    /// Tetris's file, as small as its listing says: 15 bytes with MD5 d9bc4267….
    const TETRIS_BYTES: &[u8] = b"a Game Boy game";
    const TETRIS_PATH: &str = "Assets/gb/common/Tetris (World).gb";
    /// RomM's channels on Tetris's file.
    const TETRIS_CHANNELS: &str = "https://romm.example.com/api/channels?rom_file_id=31";
    /// Where Tetris's save is when Tetris is `TETRIS_PATH`.
    const TETRIS_SAVE_PATH: &str = "Saves/gb/common/Tetris (World).sav";
    const GAMES: &str = "https://romm.example.com/api/roms?collection_id=7&with_files=true\
        &with_provider_metadata=false&with_char_index=false&with_filter_values=false\
        &with_rom_id_index=false&order_by=id&order_dir=asc&limit=200&offset=0";

    /// RomM at `HOST`, accepting the saved sign-in, with Tetris and its manual in collection 7,
    /// Analogue Pocket. The test adds RomM's config.
    fn romm_listing() -> FakePocketSync {
        let mut pocket_sync = romm_listing_games();
        // The listing has no Pocket channels on Tetris's file, but asked for by its ID, the one a
        // save record names is there, holding the save the record says the Pocket holds.
        pocket_sync.respond("GET", TETRIS_CHANNELS, 200, "[]");
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let recorded = json!([tetris_channel(31, Some(current))]);
        pocket_sync.respond("GET", &recorded_channel_url(), 200, recorded.to_string());
        // Pong, which tests remove, has its save synced one last time on its file, 140.
        no_channels_on(&mut pocket_sync, 140);
        let both = "https://romm.example.com/api/channels?rom_file_id=31&rom_file_id=140";
        pocket_sync.respond("GET", both, 200, "[]");
        pocket_sync
    }

    /// `romm_listing`, without its answers about saves.
    fn romm_listing_games() -> FakePocketSync {
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        let games = r#"{"items": [{"id": 12, "name": "Tetris", "platform_slug": "gb",
            "is_physical": false, "missing_from_fs": false, "files": [
            {"id": 31, "file_name": "Tetris (World).gb", "file_size_bytes": 15,
             "md5_hash": "d9bc4267452b61761144c7c847c9ab22", "category": null, "archive_members": null},
            {"id": 32, "file_name": "Tetris Manual.pdf", "file_size_bytes": 1048576,
             "md5_hash": null, "category": "manual", "archive_members": null}
        ]}]}"#;
        pocket_sync.respond("GET", GAMES, 200, games);
        pocket_sync
    }

    /// RomM as `romm_with_collection` has it, with Tetris's save in its Pocket channel, whose
    /// current snapshot is `current`, and RomM answering `channels_status` and `channels` when
    /// asked for the channels on Tetris's file.
    fn romm_with_tetris_save(
        current: extism_pdk::json::Value,
        channels: &str,
        channels_status: u16,
    ) -> FakePocketSync {
        romm_with_tetris_save_on(31, current, channels, channels_status)
    }

    /// `romm_with_tetris_save`, with Tetris's Pocket channel on RomM file `file_id`.
    fn romm_with_tetris_save_on(
        file_id: u64,
        current: extism_pdk::json::Value,
        channels: &str,
        channels_status: u16,
    ) -> FakePocketSync {
        let mut pocket_sync = romm_listing_games();
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        pocket_sync.respond("GET", TETRIS_FILE, 206, TETRIS_BYTES);
        pocket_sync.respond("GET", TETRIS_CHANNELS, channels_status, channels);
        let recorded = json!([tetris_channel(file_id, Some(current))]);
        pocket_sync.respond("GET", &recorded_channel_url(), 200, recorded.to_string());
        pocket_sync
    }

    /// Tetris on the Pocket, with its save `contents`, and its save record saying the Pocket holds
    /// snapshot 991 of its Pocket channel, whose save is `progress`.
    fn card_with_tetris_save(contents: &str) -> TempDir {
        let root = card_with_tetris_recorded(|game| {
            game["save"] = tetris_save_record(TETRIS_SAVE_PATH, 31);
        });
        test_json::write_text(&root.path().join(TETRIS_SAVE_PATH), contents);
        root
    }

    /// Starts a run on the Pocket at `root` and syncs it with RomM as `pocket_sync` has it, and
    /// returns the question it ends with.
    fn synced_with(root: &TempDir, pocket_sync: &mut FakePocketSync) -> PluginMessage {
        play(root, pocket_sync, &["Connect", "Sync now"])
    }

    #[test]
    fn sync_now_uploads_a_save_changed_on_the_pocket_and_records_it_at_once() {
        let root = card_with_tetris_save("more progress");
        let mut pocket_sync = romm_with_collection();
        let more = crate::hash::md5(b"more progress");
        let answer = snapshot_json(1004, Some(&more));
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer.to_string());
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let push = pocket_sync
            .sent
            .iter()
            .find(|sent| sent.url == SNAPSHOTS)
            .unwrap();
        let manifest: extism_pdk::json::Value =
            extism_pdk::json::from_slice(&push.form_part("manifest")).unwrap();
        assert_eq!(manifest["channel_id"], TETRIS_CHANNEL);
        assert_eq!(manifest["expected_current_id"], 991);
        let mut expected = tetris_save_record(TETRIS_SAVE_PATH, 31);
        expected["base_md5"] = json!(more);
        expected["romm_content_hash"] = json!(more);
        expected["romm_snapshot_id"] = json!(1004);
        assert_eq!(tetris_record(&root)["save"], expected);
        let lines = &pocket_sync.lines;
        let reading = [("count", "1"), ("host", HOST)];
        assert_logged(lines, &english().fill(Key::ReadingSaves, &reading));
        assert_logged(
            lines,
            &english().fill(Key::SaveUploaded, &[("game", "Tetris")]),
        );
        assert_logged(lines, &saves_summary(1, 0, 0));
    }

    #[test]
    fn sync_now_copies_a_save_changed_in_romm_to_the_pocket_after_backing_up_the_pockets() {
        let root = card_with_tetris_save("progress");
        let romm_progress = crate::hash::md5(b"romm progress");
        let current = snapshot_json(1004, Some(&romm_progress));
        let mut pocket_sync = romm_with_tetris_save(current.clone(), "[]", 200);
        let content = "https://romm.example.com/api/saves/1104/content";
        pocket_sync.respond("GET", content, 200, "romm progress");
        let hold = "https://romm.example.com/api/snapshots/1004?hold=true";
        pocket_sync.respond("GET", hold, 200, current.to_string());
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let save = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(save, "romm progress");
        let pocket_id = Card::new(root.path()).pocket_id().unwrap();
        let folder = format!("host/backups/saves/{pocket_id}/gb/Tetris (World)");
        let backups: Vec<_> = fs::read_dir(root.path().join(&folder)).unwrap().collect();
        let backup = backups[0].as_ref().unwrap().path();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "progress");
        let tetris_save = &tetris_record(&root)["save"];
        assert_eq!(tetris_save["romm_snapshot_id"], 1004);
        assert_eq!(tetris_save["base_md5"], json!(romm_progress));
        let backup = backup.display().to_string();
        let downloaded = [("game", "Tetris"), ("backup", backup.as_str())];
        let downloaded = english().fill(Key::SaveDownloadedBackedUp, &downloaded);
        assert_logged(&pocket_sync.lines, &downloaded);
    }

    /// Tetris's save, `more progress` on the Pocket and `romm progress` in RomM's snapshot 1004,
    /// both changed since the Pocket synced snapshot 991.
    fn tetris_save_conflict() -> (TempDir, FakePocketSync) {
        let root = card_with_tetris_save("more progress");
        let current = snapshot_json(1004, Some(&crate::hash::md5(b"romm progress")));
        (root, romm_with_tetris_save(current, "[]", 200))
    }

    const PIN_1004: &str = "https://romm.example.com/api/snapshots/1004";

    #[test]
    fn a_save_conflict_is_asked_about_saying_how_each_copy_changed() {
        let (root, mut pocket_sync) = tetris_save_conflict();
        let question = synced_with(&root, &mut pocket_sync);
        let expected = PluginMessage::Choice {
            name: "save-conflict:12".into(),
            query: "Tetris's save changed on the Pocket and in RomM since the last sync.\n\
                Pocket: changed (1 KB)\n\
                RomM: changed 2026-11-17 21:40 UTC\n\
                The copy you don't choose is kept too: in RomM, or backed up on this computer."
                .into(),
            choices: vec![
                "Keep Pocket's".into(),
                "Use RomM's".into(),
                "Skip for now".into(),
            ],
        };
        assert_eq!(question, expected);
        // Nothing changed before the answer.
        let save = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(save, "more progress");
        assert!(pocket_sync.sent.iter().all(|sent| sent.method == "GET"));
    }

    #[test]
    fn keep_pockets_pins_romms_copy_then_uploads_the_pockets_and_the_sync_goes_on() {
        let (root, mut pocket_sync) = tetris_save_conflict();
        // Pong goes, so the question about removing games follows, once its save is synced one last
        // time.
        put_game(&root, 40, "Pong", PONG_PATH);
        let both = "https://romm.example.com/api/channels?rom_file_id=31&rom_file_id=140";
        pocket_sync.respond("GET", both, 200, "[]");
        let more = crate::hash::md5(b"more progress");
        let pinned = snapshot_json(1004, Some(&crate::hash::md5(b"romm progress")));
        pocket_sync.respond("PATCH", PIN_1004, 200, pinned.to_string());
        let answer = snapshot_json(1005, Some(&more)).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer);
        let answers = ["Connect", "Sync now", "Keep Pocket's"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(
            question.name(),
            Some(ui::CONFIRM_SYNC),
            "{:#?}",
            pocket_sync.lines
        );
        let sent = &pocket_sync.sent;
        let pin = sent.iter().position(|sent| sent.method == "PATCH").unwrap();
        let push = sent.iter().position(|sent| sent.url == SNAPSHOTS).unwrap();
        assert!(
            pin < push,
            "RomM's copy is pinned before the Pocket's goes over it"
        );
        let manifest: extism_pdk::json::Value =
            extism_pdk::json::from_slice(&sent[push].form_part("manifest")).unwrap();
        assert_eq!(manifest["expected_current_id"], 1004);
        assert_eq!(manifest["channel_id"], TETRIS_CHANNEL);
        let tetris_save = &tetris_record(&root)["save"];
        assert_eq!(tetris_save["romm_snapshot_id"], 1005);
        assert_eq!(tetris_save["base_md5"], json!(more));
        let kept = english().fill(Key::SaveKeptPockets, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &kept);
        let answering = [("game", "Tetris"), ("host", HOST)];
        let answering = english().fill(Key::AnsweringConflict, &answering);
        assert_logged(&pocket_sync.lines, &answering);
    }

    #[test]
    fn use_romms_keeps_the_pockets_copy_as_a_pinned_branch_and_a_backup() {
        let (root, mut pocket_sync) = tetris_save_conflict();
        let content = "https://romm.example.com/api/saves/1104/content";
        pocket_sync.respond("GET", content, 200, "romm progress");
        let romm_progress = crate::hash::md5(b"romm progress");
        let branch = json!({
            "current": snapshot_json(1004, Some(&romm_progress)),
            "branch": snapshot_json(1005, Some(&crate::hash::md5(b"more progress"))),
            "reason": "moved"
        });
        pocket_sync.respond("POST", SNAPSHOTS, 409, branch.to_string());
        let pin = "https://romm.example.com/api/snapshots/1005";
        pocket_sync.respond("PATCH", pin, 200, branch["branch"].to_string());
        let hold = "https://romm.example.com/api/snapshots/1004?hold=true";
        let held = snapshot_json(1004, Some(&romm_progress));
        pocket_sync.respond("GET", hold, 200, held.to_string());
        let answers = ["Connect", "Sync now", "Use RomM's"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let save = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(save, "romm progress");
        let push = pocket_sync
            .sent
            .iter()
            .find(|sent| sent.url == SNAPSHOTS)
            .unwrap();
        let manifest: extism_pdk::json::Value =
            extism_pdk::json::from_slice(&push.form_part("manifest")).unwrap();
        // On the snapshot the Pocket last synced, so RomM keeps it as a branch.
        assert_eq!(manifest["expected_current_id"], 991);
        assert!(pocket_sync.sent.iter().any(|sent| sent.url == pin));
        let pocket_id = Card::new(root.path()).pocket_id().unwrap();
        let folder = format!("host/backups/saves/{pocket_id}/gb/Tetris (World)");
        let backups: Vec<_> = fs::read_dir(root.path().join(&folder)).unwrap().collect();
        let backup = backups[0].as_ref().unwrap().path();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "more progress");
        let tetris_save = &tetris_record(&root)["save"];
        assert_eq!(tetris_save["romm_snapshot_id"], 1004);
        assert_eq!(tetris_save["base_md5"], json!(romm_progress));
        let backup = backup.display().to_string();
        let used = [("game", "Tetris"), ("backup", backup.as_str())];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::SaveUsedRomms, &used),
        );
        assert_logged(&pocket_sync.lines, &saves_summary(0, 1, 0));
    }

    #[test]
    fn skip_for_now_changes_nothing_and_the_sync_goes_on() {
        let (root, mut pocket_sync) = tetris_save_conflict();
        let answers = ["Connect", "Sync now", "Skip for now"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let save = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(save, "more progress");
        assert!(pocket_sync.sent.iter().all(|sent| sent.method == "GET"));
        assert_eq!(
            tetris_record(&root)["save"],
            tetris_save_record(TETRIS_SAVE_PATH, 31)
        );
        let skipped = english().fill(Key::SaveConflictSkipped, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &skipped);
        assert_logged(&pocket_sync.lines, &saves_summary(0, 0, 1));
    }

    #[test]
    fn a_saves_size_counts_1024_bytes_a_kb() {
        assert_eq!(save_size_text(&english(), 32_768), "32 KB");
        assert_eq!(save_size_text(&english(), 131_072), "128 KB");
        assert_eq!(save_size_text(&english(), 8), "1 KB");
    }

    #[test]
    fn romms_time_is_labelled_utc_only_when_it_is() {
        let english = english();
        assert_eq!(
            romm_time(&english, "2026-11-17T21:40:00+00:00"),
            "2026-11-17 21:40 UTC"
        );
        assert_eq!(
            romm_time(&english, "2026-11-17T22:40:00+01:00"),
            "2026-11-17 22:40:00+01:00"
        );
    }

    #[test]
    fn an_answer_for_all_the_rest_answers_every_save_conflict_left() {
        // Two games whose saves were deleted on the Pocket and changed in RomM. Keep Pocket's then
        // pins RomM's copies, and the saves stay deleted.
        let root = card_with_tetris_recorded(|game| {
            game["save"] = tetris_save_record(TETRIS_SAVE_PATH, 31);
        });
        put_game(&root, 40, "Pong", PONG_PATH);
        let manifest_path = manifest_file(&root, "");
        let mut on_card = test_json::read(&manifest_path);
        on_card["games"]["40"]["save"] = tetris_save_record("Saves/gb/common/Pong.sav", 140);
        test_json::write(&manifest_path, &on_card);
        let mut run = started(&root, &mut FakePocketSync::default());
        let manifest = manifest::load(&run.card).unwrap().unwrap().into_inner();
        let conflict = |game_id: u64, name: &str, path: &str, file_id: u64| SaveConflict {
            game: SaveGame {
                game_id,
                name: name.into(),
                path: AssetPath::new(path).unwrap(),
                file_id,
                file_not_hashed: false,
                core: None,
                record: manifest.game(game_id).unwrap().save().cloned(),
            },
            sides: saves::Conflict {
                pocket: Change::Deleted,
                romm: Change::Changed,
            },
            pocket_size: None,
            channel_id: Some(TETRIS_CHANNEL.into()),
            current: extism_pdk::json::from_value(snapshot_json(1004, Some("x"))).ok(),
            channel_record: manifest.game(game_id).unwrap().save().cloned(),
            branch: None,
        };
        let pending = VecDeque::from([
            conflict(12, "Tetris", TETRIS_PATH, 31),
            conflict(40, "Pong", PONG_PATH, 140),
        ]);
        let then = AfterConflicts::Finish(Box::new(Finishing {
            mode: Mode::SyncNow,
            summary: Summary::default(),
            host: HOST.into(),
            base: romm::base_url(HOST).unwrap(),
            sign_in: card_sign_in(),
            on_card: Some(manifest.clone()),
            manifest,
        }));
        let mut pocket_sync = FakePocketSync::default();
        let pinned = snapshot_json(1004, Some("x")).to_string();
        pocket_sync.respond("PATCH", PIN_1004, 200, pinned);
        let question = ask_or_go_on(&mut run, pending, then, &mut pocket_sync);
        assert_eq!(question.name(), Some("save-conflict:12"));
        let PluginMessage::Choice { choices, .. } = &question else {
            panic!("{question:?}");
        };
        assert_eq!(choices.len(), 5, "{choices:?}");
        run.asked = question;
        let answer = answer_to("save-conflict:12", "Keep Pocket's for all the rest");
        let question = handle(answer, &mut run, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let pins = pocket_sync
            .sent
            .iter()
            .filter(|sent| sent.url == PIN_1004)
            .count();
        assert_eq!(pins, 2);
        let on_card = test_json::read(&manifest_path);
        for game in ["12", "40"] {
            assert_eq!(
                on_card["games"][game]["save"]["romm_snapshot_id"], 1004,
                "{game}"
            );
        }
        for game in ["Tetris", "Pong"] {
            let kept = english().fill(Key::SaveKeptDeletion, &[("game", game)]);
            assert_logged(&pocket_sync.lines, &kept);
        }
    }

    #[test]
    fn a_save_synced_before_the_question_about_removing_games_stays_recorded_when_its_cancelled() {
        let root = card_with_tetris_save("more progress");
        put_game(&root, 40, "Pong", PONG_PATH);
        let mut pocket_sync = romm_with_collection();
        let more = crate::hash::md5(b"more progress");
        let answer = snapshot_json(1004, Some(&more)).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer);
        let answers = ["Connect", "Sync now", "Cancel"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert_eq!(manifest["games"]["12"]["save"]["romm_snapshot_id"], 1004);
        // The removal was cancelled, so Pong stays recorded, and on the Pocket.
        assert!(manifest["games"]["40"].is_object());
        assert!(root.path().join(PONG_PATH).exists());
    }

    #[test]
    fn a_save_left_on_the_pocket_is_uploaded_once_its_game_is_copied() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        // Left by Tetris when it was removed from the Pocket before.
        test_json::write_text(&root.path().join(TETRIS_SAVE_PATH), "progress");
        let mut pocket_sync = romm_with_collection();
        let answer = new_channel_snapshot().to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer);
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert_pushed_to_a_new_channel_on_tetris_file(&pocket_sync);
        let sent = &pocket_sync.sent;
        let push = sent.iter().position(|sent| sent.url == SNAPSHOTS);
        let download = sent.iter().position(|sent| sent.url == TETRIS_FILE);
        assert!(download < push, "the game first, then its save");
        assert_eq!(tetris_record(&root)["save"], new_channel_save_record());
    }

    #[test]
    fn games_sharing_a_save_on_the_pocket_have_it_skipped() {
        let root = card_with_tetris_save("progress");
        put_game(
            &root,
            50,
            "Tetris DX",
            "Assets/gb/common/Tetris (World).gbc",
        );
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        // Both games stay in the collection; the Game Boy core doesn't take Tetris DX's file.
        let games = json!({"items": [
            {"id": 12, "name": "Tetris", "platform_slug": "gb", "is_physical": false,
             "missing_from_fs": false, "files": [{"id": 31, "file_name": "Tetris (World).gb",
             "file_size_bytes": 15, "md5_hash": "d9bc4267452b61761144c7c847c9ab22",
             "category": null, "archive_members": null}]},
            {"id": 50, "name": "Tetris DX", "platform_slug": "gb", "is_physical": false,
             "missing_from_fs": false, "files": [{"id": 150, "file_name": "Tetris (World).gbc",
             "file_size_bytes": 9, "md5_hash": null, "category": null, "archive_members": null}]}
        ]});
        pocket_sync.respond("GET", GAMES, 200, games.to_string());
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        synced_with(&root, &mut pocket_sync);
        let shared = [
            ("game", "Tetris"),
            ("path", TETRIS_SAVE_PATH),
            ("other", "Tetris DX"),
        ];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::SaveShared, &shared),
        );
        assert_no_saves_read(&pocket_sync);
    }

    #[test]
    fn a_save_change_the_manifest_cant_record_stops_saves_and_is_tried_again_at_the_end() {
        let root = card_with_tetris_save("more progress");
        // Something in the way of the manifest's new copy, so it can't be written.
        fs::create_dir_all(manifest_file(&root, ".tmp")).unwrap();
        let mut pocket_sync = romm_with_collection();
        let more = crate::hash::md5(b"more progress");
        let answer = snapshot_json(1004, Some(&more)).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer);
        synced_with(&root, &mut pocket_sync);
        let lines = &pocket_sync.lines;
        assert_logged_with_reason(lines, english().get(Key::SaveNotRecorded));
        assert_not_complete(&pocket_sync.lines);
        let not_saved = ui::repair_line(&english(), Key::ManifestNotSavedAtEnd, &[]);
        assert_logged_with_reason(lines, &not_saved);
        // The card still records the snapshot the Pocket held before.
        assert_eq!(tetris_record(&root)["save"]["romm_snapshot_id"], 991);
    }

    #[test]
    fn repair_cancelled_after_saves_synced_writes_only_their_records() {
        let root = card_with_tetris_save("more progress");
        put_game(&root, 40, "Pong", PONG_PATH);
        // A record Repair drops, and keeps only once the sync goes ahead.
        let manifest_path = manifest_file(&root, "");
        let mut on_card = test_json::read(&manifest_path);
        on_card["games"]["77"] = on_card["games"]["40"].clone();
        on_card["games"]["77"]["files"][0]["path"] = json!("Saves/gb/common/Elsewhere.gb");
        test_json::write(&manifest_path, &on_card);
        let mut pocket_sync = romm_with_collection();
        let more = crate::hash::md5(b"more progress");
        let answer = snapshot_json(1004, Some(&more)).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer);
        let answers = [
            "Connect",
            "Settings",
            "Server settings",
            "Repair",
            "Repair",
            "Cancel",
        ];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let on_card = test_json::read(&manifest_path);
        assert_eq!(on_card["games"]["12"]["save"]["romm_snapshot_id"], 1004);
        assert!(on_card["games"]["77"].is_object());
        assert!(on_card["games"]["40"].is_object());
    }

    #[test]
    fn saves_romm_cant_list_are_skipped_and_the_games_sync() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let failed = test_error_response("Internal Server Error");
        let mut pocket_sync = romm_with_tetris_save(current, &failed, 500);
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert!(root.path().join(TETRIS_PATH).exists());
        assert_logged_with_reason(&pocket_sync.lines, english().get(Key::SavesUnread));
    }

    #[test]
    fn a_save_whose_file_romm_no_longer_has_is_skipped() {
        let root = card_with_tetris_save("progress");
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let gone = test_error_response("Not found");
        let mut pocket_sync = romm_with_tetris_save(current, &gone, 404);
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let skipped = english().fill(Key::SaveFileGone, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &skipped);
    }

    /// RomM at `HOST` with collection 7 now empty, so Tetris leaves the Pocket, with its Pocket
    /// channel's current snapshot `current`, and RomM answering `channels_status` and `channels`
    /// when asked for the channels on Tetris's file.
    fn romm_without_tetris(
        current: extism_pdk::json::Value,
        channels: &str,
        channels_status: u16,
    ) -> FakePocketSync {
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        pocket_sync.respond("GET", GAMES, 200, r#"{"items": []}"#);
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        pocket_sync.respond("GET", TETRIS_CHANNELS, channels_status, channels);
        let recorded = json!([tetris_channel(31, Some(current))]);
        pocket_sync.respond("GET", &recorded_channel_url(), 200, recorded.to_string());
        pocket_sync
    }

    #[test]
    fn a_leaving_games_save_is_synced_one_last_time_and_stays_on_the_pocket() {
        let root = card_with_tetris_save("more progress");
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let mut pocket_sync = romm_without_tetris(current, "[]", 200);
        let more = crate::hash::md5(b"more progress");
        let answer = snapshot_json(1004, Some(&more)).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer);
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        // Synced before the game is removed.
        let uploaded = english().fill(Key::SaveUploaded, &[("game", "Tetris")]);
        let removing = done(english().fill(Key::RemovingGame, &[("game", "Tetris")]));
        let lines = &pocket_sync.lines;
        let at = |line: &String| lines.iter().position(|logged| logged == line);
        assert!(
            at(&uploaded).is_some() && at(&uploaded) < at(&removing),
            "{lines:#?}"
        );
        assert!(!root.path().join(TETRIS_PATH).exists());
        let save = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(save, "more progress");
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert!(manifest["games"].get("12").is_none(), "{manifest}");
    }

    #[test]
    fn a_leaving_game_whose_file_romm_no_longer_has_goes_and_leaves_its_save() {
        let root = card_with_tetris_save("more progress");
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let gone = test_error_response("Not found");
        let mut pocket_sync = romm_without_tetris(current, &gone, 404);
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let cant = english().fill(Key::SaveFileGoneLeaving, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &cant);
        assert!(!root.path().join(TETRIS_PATH).exists());
        assert!(root.path().join(TETRIS_SAVE_PATH).exists());
    }

    #[test]
    fn a_leaving_game_whose_save_conflict_is_skipped_stays_on_the_pocket_for_now() {
        let root = card_with_tetris_save("more progress");
        let current = snapshot_json(1004, Some(&crate::hash::md5(b"romm progress")));
        let mut pocket_sync = romm_without_tetris(current, "[]", 200);
        let answers = ["Connect", "Sync now", "Skip for now"];
        let question = play(&root, &mut pocket_sync, &answers);
        // Nothing else leaves, so there's no question about removing games.
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert!(root.path().join(TETRIS_PATH).exists());
        assert!(tetris_record(&root).is_object());
        let held = english().fill(Key::GameHeld, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &held);
    }

    #[test]
    fn a_leaving_game_goes_once_its_save_conflict_is_settled() {
        let root = card_with_tetris_save("more progress");
        let romm_progress = crate::hash::md5(b"romm progress");
        let current = snapshot_json(1004, Some(&romm_progress));
        let mut pocket_sync = romm_without_tetris(current, "[]", 200);
        let pinned = snapshot_json(1004, Some(&romm_progress)).to_string();
        pocket_sync.respond("PATCH", PIN_1004, 200, pinned);
        let more = crate::hash::md5(b"more progress");
        let answer = snapshot_json(1005, Some(&more)).to_string();
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer);
        let answers = ["Connect", "Sync now", "Keep Pocket's"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(
            question.name(),
            Some(ui::CONFIRM_SYNC),
            "{:#?}",
            pocket_sync.lines
        );
        let held = english().fill(Key::GameHeld, &[("game", "Tetris")]);
        assert!(!pocket_sync.lines.contains(&held));
    }

    #[test]
    fn a_leaving_game_whose_last_save_sync_fails_stays_on_the_pocket_for_now() {
        let root = card_with_tetris_save("more progress");
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let mut pocket_sync = romm_without_tetris(current, "[]", 200);
        pocket_sync.respond("POST", SNAPSHOTS, 500, test_error_response("x"));
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert!(root.path().join(TETRIS_PATH).exists());
        assert!(tetris_record(&root).is_object());
        let held = english().fill(Key::GameHeldUnsynced, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &held);
    }

    #[test]
    fn a_game_held_on_the_pocket_keeps_its_path_from_a_new_game() {
        let root = card_with_tetris_save("more progress");
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        // Tetris left the collection, and a new dump of it, another game in RomM whose file has
        // Tetris's name, came in.
        let games = r#"{"items": [{"id": 13, "name": "Tetris (new dump)", "platform_slug": "gb",
            "is_physical": false, "missing_from_fs": false, "files": [
            {"id": 33, "file_name": "Tetris (World).gb", "file_size_bytes": 15,
             "md5_hash": "d9bc4267452b61761144c7c847c9ab22", "category": null,
             "archive_members": null}
        ]}]}"#;
        pocket_sync.respond("GET", GAMES, 200, games);
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        pocket_sync.respond("GET", TETRIS_CHANNELS, 200, "[]");
        let current = snapshot_json(1004, Some(&crate::hash::md5(b"romm progress")));
        let recorded = json!([tetris_channel(31, Some(current))]);
        pocket_sync.respond("GET", &recorded_channel_url(), 200, recorded.to_string());
        let answers = ["Connect", "Sync now", "Skip for now"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let held = [
            ("game", "Tetris (new dump)"),
            ("held", "Tetris"),
            ("path", TETRIS_PATH),
        ];
        let taken = english().fill(Key::HeldPathTaken, &held);
        assert_logged(&pocket_sync.lines, &taken);
        assert!(
            !pocket_sync
                .sent
                .iter()
                .any(|sent| sent.url.contains("/roms/13/"))
        );
        let on_pocket = fs::read(root.path().join(TETRIS_PATH)).unwrap();
        assert_eq!(on_pocket, TETRIS_ON_POCKET);
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert!(manifest["games"].get("13").is_none(), "{manifest}");
    }

    #[test]
    fn a_save_deleted_on_the_pocket_comes_back_when_its_game_is_removed_and_added_back() {
        // Deleted on the Pocket, with RomM's copy unchanged.
        let root = card_with_tetris_recorded(|game| {
            game["save"] = tetris_save_record(TETRIS_SAVE_PATH, 31);
        });
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let mut pocket_sync = romm_without_tetris(current.clone(), "[]", 200);
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        // The last sync leaves the deletion as it is, and the record goes with the game.
        assert!(!root.path().join(TETRIS_SAVE_PATH).exists());
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert!(manifest["games"].get("12").is_none(), "{manifest}");
        // Back in the collection, Tetris finds RomM's copy as a save never synced, in the Pocket
        // channel labelled `analogue-pocket-6f1c5d0e` after this Pocket's ID.
        let device = json!({"schema": 1, "pocket_id": "6f1c5d0e-2b7a-4c1e-9a3d-0e5f8b2c4d71",
            "last_synced_at": null});
        test_json::write(&test_json::file(&root, "device.json"), &device);
        let listed = json!([tetris_channel(31, Some(current.clone()))]).to_string();
        let mut pocket_sync = romm_with_tetris_save(current.clone(), &listed, 200);
        let content = "https://romm.example.com/api/saves/1091/content";
        pocket_sync.respond("GET", content, 200, "progress");
        let hold = "https://romm.example.com/api/snapshots/991?hold=true";
        pocket_sync.respond("GET", hold, 200, current.to_string());
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        let save = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(save, "progress");
        assert_eq!(tetris_record(&root)["save"]["romm_snapshot_id"], 991);
    }

    /// Turns syncing saves off in the card at `root`'s `server.json`, as Settings does.
    fn skip_saves(root: &TempDir) {
        Card::new(root.path())
            .save_setting(Setting::Saves, false)
            .unwrap();
    }

    #[test]
    fn saves_skipped_in_settings_are_left_alone_and_the_games_sync() {
        let root = card_with_tetris_save("more progress");
        skip_saves(&root);
        let mut pocket_sync = romm_with_collection();
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert_no_saves_read(&pocket_sync);
        assert_headed(&pocket_sync.lines, "Starting Sync", "Sync Complete");
        assert_eq!(
            tetris_record(&root)["save"],
            tetris_save_record(TETRIS_SAVE_PATH, 31)
        );
        let key = Key::NotSyncingSaves;
        let skipped = ui::setting_line(&english(), key, Setting::Saves, false);
        assert_logged(&pocket_sync.lines, &skipped);
    }

    /// Puts a Memory of Tetris on the card at `root`, made when its file was `game_file`, and backed
    /// up as `setting` says.
    fn put_tetris_memory(root: &TempDir, game_file: &str, setting: MemoriesSetting) {
        let header = crate::memories::test_header("Fixture.gb", "1.0.0", game_file.as_bytes());
        let name = "20261225_120000_USR_00000000_Tetris (World).sta";
        let folder = root.path().join("Memories/Save States/Fixture.gb");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(name), header).unwrap();
        Card::new(root.path())
            .save_memories_setting(setting)
            .unwrap();
    }

    const STATES: &str = "https://romm.example.com/api/states";
    const TETRIS_MEMORY: &str = "https://romm.example.com/api/states?rom_id=12\
        &emulator=analogue-pocket&core=Fixture.gb&core_version=1.0.0&device_id=c1a2";

    #[test]
    fn a_leaving_games_memories_are_backed_up_even_with_saves_skipped() {
        let root = card_with_tetris_save("more progress");
        skip_saves(&root);
        put_tetris_memory(&root, "Tetris (World).gb", MemoriesSetting::SyncedGames);
        let mut pocket_sync = romm_without_tetris(snapshot_json(991, None), "[]", 200);
        take_tetris_memory(&mut pocket_sync);
        play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        assert_backed_up_before(&pocket_sync.lines, "Removing Tetris");
        assert_logged(
            &pocket_sync.lines,
            "Memories:\n    Backed up to RomM: 1\n    Already in RomM: 0\n    Not backed up: 0",
        );
    }

    /// Has RomM take a Memory of Tetris, having no states yet.
    fn take_tetris_memory(pocket_sync: &mut FakePocketSync) {
        pocket_sync.respond("GET", STATES, 200, "[]");
        let taken = crate::romm::states::test_state_json(7, "Tetris.sta", "").to_string();
        pocket_sync.respond("POST", TETRIS_MEMORY, 200, taken);
        pocket_sync.respond("PUT", &format!("{STATES}/7/labels"), 200, "{}");
    }

    /// Checks that `lines` say Tetris's Memories were backed up before the line starting `then`.
    fn assert_backed_up_before(lines: &[String], then: &str) {
        let line = |start: &str| lines.iter().position(|line| line.starts_with(start));
        let backed_up = line("Backing up Tetris").expect("a backup");
        assert!(lines[backed_up].ends_with("✅"), "{lines:#?}");
        assert!(Some(backed_up) < line(then), "{lines:#?}");
    }

    #[test]
    fn a_games_memories_are_backed_up_before_its_file_is_renamed() {
        let root = card_with_tetris_under_its_old_name();
        put_tetris_memory(&root, "Tetris.gb", MemoriesSetting::SyncedGames);
        let mut pocket_sync = romm_with_collection();
        take_tetris_memory(&mut pocket_sync);
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_backed_up_before(&pocket_sync.lines, "Renaming Tetris");
    }

    #[test]
    fn save_conflicts_are_asked_about_before_memories_are_backed_up() {
        let (root, mut pocket_sync) = tetris_save_conflict();
        put_tetris_memory(&root, "Tetris (World).gb", MemoriesSetting::SyncedGames);
        take_tetris_memory(&mut pocket_sync);
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question.name(), Some("save-conflict:12"));
        let sent = &pocket_sync.sent;
        assert!(!sent.iter().any(|sent| sent.url.contains("api/states")));

        play(
            &root,
            &mut pocket_sync,
            &["Connect", "Sync now", "Skip for now"],
        );
        let backed_up = |line: &String| line.starts_with("Backing up Tetris");
        assert!(
            pocket_sync.lines.iter().any(backed_up),
            "{:#?}",
            pocket_sync.lines
        );
    }

    #[test]
    fn memories_arent_read_unless_settings_say_so() {
        let root = card_with_tetris_save("progress");
        skip_saves(&root);
        put_tetris_memory(&root, "Tetris (World).gb", MemoriesSetting::Off);
        let mut pocket_sync = romm_with_collection();
        synced_with(&root, &mut pocket_sync);
        let sent = &pocket_sync.sent;
        assert!(!sent.iter().any(|sent| sent.url.contains("api/states")));
    }

    /// Checks that Sync now asked RomM for no saves.
    fn assert_no_saves_read(pocket_sync: &FakePocketSync) {
        let sent = &pocket_sync.sent;
        assert!(!sent.iter().any(|sent| sent.url.contains("api/channels")));
    }

    #[test]
    fn a_game_added_while_saves_are_skipped_gets_no_save_from_romm() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        skip_saves(&root);
        let current = snapshot_json(1004, Some(&crate::hash::md5(b"romm progress")));
        let listed = json!([tetris_channel(31, Some(current.clone()))]).to_string();
        let mut pocket_sync = romm_with_tetris_save(current, &listed, 200);
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert!(downloaded_tetris(&pocket_sync));
        assert_no_saves_read(&pocket_sync);
        assert!(!root.path().join(TETRIS_SAVE_PATH).exists());
    }

    #[test]
    fn saves_synced_again_carry_on_from_their_records() {
        let (root, mut pocket_sync) = tetris_save_conflict();
        skip_saves(&root);
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert_no_saves_read(&pocket_sync);
        let card = Card::new(root.path());
        card.save_setting(Setting::Saves, true).unwrap();
        // Both copies changed since the record, while saves were skipped.
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question.name(), Some("save-conflict:12"), "{question:?}");
    }

    #[test]
    fn a_game_leaving_while_saves_are_skipped_goes_with_its_save_unsynced() {
        let root = card_with_tetris_save("more progress");
        skip_saves(&root);
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let mut pocket_sync = romm_without_tetris(current, "[]", 200);
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert_no_saves_read(&pocket_sync);
        assert!(!root.path().join(TETRIS_PATH).exists());
        let save = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(save, "more progress");
    }

    #[test]
    fn a_game_being_removed_doesnt_keep_a_save_it_shares_from_syncing() {
        let root = card_with_tetris_save("progress");
        // Tetris DX is no longer in the collection, so it goes, and Tetris's save is its own.
        put_game(
            &root,
            50,
            "Tetris DX",
            "Assets/gb/common/Tetris (World).gbc",
        );
        let mut pocket_sync = romm_with_collection();
        synced_with(&root, &mut pocket_sync);
        let shared = |game, other| {
            let values = [("game", game), ("path", TETRIS_SAVE_PATH), ("other", other)];
            english().fill(Key::SaveShared, &values)
        };
        let lines = &pocket_sync.lines;
        assert!(
            !lines.contains(&shared("Tetris", "Tetris DX")),
            "{lines:#?}"
        );
        assert!(
            pocket_sync
                .sent
                .iter()
                .any(|sent| sent.url == recorded_channel_url())
        );
        // Tetris DX's own last sync is skipped: its save is Tetris's too.
        assert_logged(lines, &shared("Tetris DX", "Tetris"));
    }

    #[test]
    fn sync_now_without_permission_for_saves_still_syncs_games() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let forbidden = test_error_response("Forbidden");
        let mut pocket_sync = romm_with_tetris_save(current, &forbidden, 403);
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert!(root.path().join(TETRIS_PATH).exists());
        let needs = names(SAVES_PERMISSIONS);
        let off = english().fill(Key::SavesNotAllowed, &[("permissions", &needs)]);
        assert_logged(&pocket_sync.lines, &off);
    }

    #[test]
    fn a_sign_in_romm_rejects_while_saves_sync_offers_connect() {
        let root = card_with_tetris_save("progress");
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let rejected = test_error_response("Not authenticated");
        let mut pocket_sync = romm_with_tetris_save(current, &rejected, 401);
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::connect(&english(), HOST));
        assert_logged(&pocket_sync.lines, english().get(Key::SignInRejected));
    }

    /// The Pocket channel Tetris's save records name.
    const TETRIS_CHANNEL: &str = "0193b8e2-7c4a-7d10-9f3e-5a2b8c1d4e6f";
    /// The MD5 of `progress`, the save tests put on the Pocket for Tetris.
    const PROGRESS_MD5: &str = "3c709b10a5d47ba33d85337dd9110917";

    /// Has RomM list no channels on its file `file_id`.
    fn no_channels_on(pocket_sync: &mut FakePocketSync, file_id: u64) {
        let url = format!("https://romm.example.com/api/channels?rom_file_id={file_id}");
        pocket_sync.respond("GET", &url, 200, "[]");
    }

    fn recorded_channel_url() -> String {
        format!("https://romm.example.com/api/channels?channel_id={TETRIS_CHANNEL}")
    }

    /// RomM's snapshot `id`, with a save of MD5 `md5` when it has one.
    fn snapshot_json(id: u64, md5: Option<&str>) -> extism_pdk::json::Value {
        // The size of `progress`, the save tests put on the Pocket for Tetris.
        let save = md5.map(|md5| TestSave {
            card_name: "Tetris (World).sav",
            size: 8,
            md5,
        });
        test_snapshot_json(id, TETRIS_CHANNEL, 12, save)
    }

    /// Tetris's Pocket channel on RomM file `file_id`, with current snapshot `current`.
    fn tetris_channel(
        file_id: u64,
        current: Option<extism_pdk::json::Value>,
    ) -> extism_pdk::json::Value {
        let (label, made) = ("analogue-pocket-6f1c5d0e", "2026-11-17T09:00:00+00:00");
        test_channel_json(TETRIS_CHANNEL, label, 12, Some(file_id), made, current)
    }

    /// `romm_listing`, with RomM's config giving its usual region order, and Tetris's file.
    fn romm_with_collection() -> FakePocketSync {
        let mut pocket_sync = romm_listing();
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        pocket_sync.respond("GET", TETRIS_FILE, 206, TETRIS_BYTES);
        pocket_sync
    }

    /// The line saying Tetris is being copied to the Pocket, left open for the copy's mark.
    fn copying_tetris() -> String {
        let path = ("path", TETRIS_PATH);
        english().fill(Key::CopyingGame, &[("game", "Tetris"), path])
    }

    /// The line saying Tetris was copied to the Pocket.
    fn copied_tetris() -> String {
        done(copying_tetris())
    }

    /// `line`, saying something was under way, ended with ✅: it was done.
    fn done(line: String) -> String {
        line + english().get(Key::EndDone)
    }

    /// `line`, saying something was under way, ended with ❌: it failed.
    fn failed(line: String) -> String {
        line + english().get(Key::EndFailed)
    }

    #[test]
    fn sync_now_logs_the_games_in_the_pocket_collection() {
        let mut pocket_sync = romm_with_collection();
        let question = play(
            &signed_in_card(),
            &mut pocket_sync,
            &["Connect", "Sync now"],
        );
        assert_eq!(question, ui::menu(&english()));
        let count = english().fill(
            Key::CollectionGames,
            &[("collection", "Analogue Pocket"), ("count", "1")],
        );
        let at = pocket_sync.lines.iter().position(|line| *line == count);
        assert!(at.is_some(), "{:#?}", pocket_sync.lines);
        assert_eq!(pocket_sync.sent.last().unwrap().url, CONFIG);
        assert_no_secrets(&pocket_sync.lines);
    }

    #[test]
    fn sync_now_asks_for_another_collection_when_the_pocket_collection_is_gone() {
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 404, test_error_response("Not found"));
        pocket_sync.respond("GET", COLLECTIONS, 200, MY_COLLECTIONS);
        let root = signed_in_card();
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let labels = vec!["Favourites".to_string()];
        let now = Some("Analogue Pocket");
        assert_eq!(question, ui::collection(&english(), now, &labels, 0));
        let gone = english().fill(
            Key::CollectionGone,
            &[("collection", "Analogue Pocket"), ("host", HOST)],
        );
        assert_logged(&pocket_sync.lines, &gone);
        // Back goes to the menu, and the saved collection is left for the next sync to report.
        let answers = ["Connect", "Sync now", "Back"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()));
    }

    #[test]
    fn sync_now_checks_the_server_first() {
        let mut pocket_sync = romm_at(HOST);
        // The heartbeat answers Connect, then Sync now.
        pocket_sync.respond("GET", HEARTBEAT, 404, "Not Found");
        let question = play(
            &signed_in_card(),
            &mut pocket_sync,
            &["Connect", "Sync now"],
        );
        assert_eq!(question, ui::connect(&english(), HOST));
        let not_romm = english().fill(Key::NotRomm, &[("host", HOST), ("status", "404")]);
        assert_eq!(pocket_sync.lines.last(), Some(&not_romm));
        assert!(
            pocket_sync
                .sent
                .iter()
                .all(|sent| sent.url != COLLECTION_URL)
        );
    }

    #[test]
    fn sync_now_with_a_rejected_sign_in_offers_connect_to_pair_again() {
        let mut pocket_sync = romm_at(HOST);
        let rejected = test_error_response("Not authenticated");
        pocket_sync.respond("GET", COLLECTION_URL, 401, &rejected);
        let question = play(
            &signed_in_card(),
            &mut pocket_sync,
            &["Connect", "Sync now"],
        );
        assert_eq!(question, ui::connect(&english(), HOST));
        let line = english().get(Key::SignInRejected).to_string();
        assert_eq!(pocket_sync.lines.last(), Some(&line));
    }

    #[test]
    fn sync_now_without_permission_to_read_games_says_syncing_games_is_off() {
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 403, test_error_response("Forbidden"));
        let question = play(
            &signed_in_card(),
            &mut pocket_sync,
            &["Connect", "Sync now"],
        );
        assert_eq!(question, ui::menu(&english()));
        let needs = ("permissions", "platforms.read, roms.read, collections.read");
        let off = english().fill(Key::GamesOff, &[needs]);
        assert_eq!(pocket_sync.lines.last(), Some(&off));
    }

    /// The log's reason for a file that's only `{`.
    fn ends_early() -> String {
        let problem = FormatProblem::EndsEarly;
        let error = FileError::Format {
            problem,
            line: 1,
            column: 1,
        };
        ui::file_error(&english(), &error)
    }

    const POCKET_COLLECTION: &str = r#"{"id": 7, "name": "Analogue Pocket", "user_id": 1}"#;

    /// The manifest, or its backup (`.bak`), on the card at `root`.
    fn manifest_file(root: &TempDir, suffix: &str) -> PathBuf {
        test_json::file(root, &format!("manifest.json{suffix}"))
    }

    /// Answers Connect, then Sync now, on the card at `root`, with Tetris in the Pocket collection.
    /// Returns the last question and what Pocket Sync saw.
    fn sync_now_on(root: &TempDir) -> (PluginMessage, FakePocketSync) {
        let mut pocket_sync = romm_with_collection();
        let question = play(root, &mut pocket_sync, &["Connect", "Sync now"]);
        (question, pocket_sync)
    }

    #[test]
    fn sync_now_gives_a_pocket_without_a_manifest_one_for_its_device() {
        let root = signed_in_card();
        let (question, _) = sync_now_on(&root);
        assert_eq!(question, ui::menu(&english()));
        assert_eq!(
            test_json::read(&manifest_file(&root, "")),
            json!({
                "schema": 1, "revision": 1, "romm_device_id": "c1a2", "games": {}, "bios_files": {}
            })
        );
    }

    #[test]
    fn sync_now_moves_a_manifest_without_games_to_the_pockets_device() {
        let root = signed_in_card();
        let before = json!({"schema": 1, "revision": 4, "romm_device_id": "b7e9", "games": {}});
        test_json::write(&manifest_file(&root, ""), &before);
        sync_now_on(&root);
        assert_eq!(
            test_json::read(&manifest_file(&root, "")),
            json!({
                "schema": 1, "revision": 5, "romm_device_id": "c1a2", "games": {}, "bios_files": {}
            })
        );
    }

    #[test]
    fn sync_now_asks_about_another_devices_games_before_asking_romm_and_leaves_them_alone() {
        let root = signed_in_card();
        put_tetris_and_its_bios_file(&root, "b7e9");
        let before = test_json::read(&manifest_file(&root, ""));
        let (question, pocket_sync) = sync_now_on(&root);
        assert_eq!(question, ui::other_device_records(&english(), HOST));
        // Only Connect's heartbeat and sign-in check.
        assert_eq!(pocket_sync.sent.len(), 2);
        assert_eq!(test_json::read(&manifest_file(&root, "")), before);
    }

    /// Answers Connect, Sync now, then `answers`, on the card at `root` holding Tetris and its BIOS
    /// file recorded with another device, `b7e9`. Returns the last question and what Pocket Sync
    /// saw.
    fn at_other_device_records(
        root: &TempDir,
        answers: &[&str],
    ) -> (PluginMessage, FakePocketSync) {
        put_tetris_and_its_bios_file(root, "b7e9");
        let mut pocket_sync = romm_with_collection();
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        let mut all = vec!["Connect", "Sync now"];
        all.extend_from_slice(answers);
        let question = play(root, &mut pocket_sync, &all);
        (question, pocket_sync)
    }

    #[test]
    fn pair_as_new_device_on_sync_nows_question_clears_the_records_and_syncs() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        let (question, pocket_sync) = at_other_device_records(&root, &["Pair as new device"]);
        assert_eq!(question, ui::menu(&english()));
        assert_logged(&pocket_sync.lines, english().get(Key::RecordsCleared));
        // Its file is no longer managed, so it's in the way until Repair adopts it.
        let in_the_way =
            english().fill(Key::InTheWay, &[("game", "Tetris"), ("path", TETRIS_PATH)]);
        assert_logged(&pocket_sync.lines, &in_the_way);
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert_eq!(manifest["romm_device_id"], "c1a2");
        assert_eq!(manifest["games"], json!({}));
        assert!(root.path().join(TETRIS_PATH).is_file());
    }

    #[test]
    fn cancel_on_sync_nows_question_goes_back_to_the_menu_and_changes_nothing() {
        let root = signed_in_card();
        let (question, pocket_sync) = at_other_device_records(&root, &["Cancel"]);
        assert_eq!(question, ui::menu(&english()));
        let cancelled = english().get(Key::OtherDeviceRecordsCancelled).to_string();
        assert_eq!(pocket_sync.lines.last(), Some(&cancelled));
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert_eq!(manifest["romm_device_id"], "b7e9");
    }

    #[test]
    fn unpair_on_sync_nows_question_asks_first_and_unpairs_with_the_saved_sign_in() {
        let root = signed_in_card();
        let (asked, _) = at_other_device_records(&root, &["Unpair"]);
        let counted = Some(TETRIS_AND_ITS_BIOS_FILE);
        assert_eq!(asked, ui::unpair_new_device(&english(), counted));
        let (question, _) = at_other_device_records(&root, &["Unpair", "Cancel"]);
        assert_eq!(question, ui::other_device_records(&english(), HOST));
        let (question, pocket_sync) = at_other_device_records(&root, &["Unpair", "Unpair"]);
        assert_eq!(question, ui::server(&english(), None));
        let deleted = pocket_sync.sent.last().unwrap();
        assert_eq!((deleted.method, deleted.url.as_str()), ("DELETE", DEVICE));
        assert_eq!(
            deleted.headers,
            [("Authorization", "Bearer rmm_saved".to_string())]
        );
        assert!(!root.path().join(TETRIS_PATH).exists());
        assert!(!manifest_file(&root, "").exists());
    }

    #[test]
    fn unpair_on_sync_nows_question_that_romm_refuses_goes_back_to_the_menu() {
        let root = signed_in_card();
        put_tetris_and_its_bios_file(&root, "b7e9");
        let mut pocket_sync = romm_with_collection();
        pocket_sync.respond("DELETE", DEVICE, 403, test_error_response("Forbidden"));
        let answers = ["Connect", "Sync now", "Unpair", "Unpair"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()));
        assert!(root.path().join(TETRIS_PATH).is_file());
    }

    #[test]
    fn sync_now_stops_at_a_manifest_it_cant_read_before_asking_romm_and_leaves_it_alone() {
        let root = signed_in_card();
        test_json::write_text(&manifest_file(&root, ""), "{");
        let (question, pocket_sync) = sync_now_on(&root);
        assert_eq!(question, ui::menu(&english()));
        let lines = &pocket_sync.lines;
        let unreadable = english().fill(Key::ManifestUnreadable, &[("reason", &ends_early())]);
        assert_eq!(lines.last(), Some(&unreadable));
        assert!(
            pocket_sync
                .sent
                .iter()
                .all(|sent| sent.url != COLLECTION_URL)
        );
        assert_eq!(fs::read_to_string(manifest_file(&root, "")).unwrap(), "{");
        assert!(!manifest_file(&root, ".bak").exists());
    }

    #[test]
    fn sync_now_names_the_backup_when_its_the_file_it_cant_read() {
        let root = signed_in_card();
        test_json::write_text(&manifest_file(&root, ".bak"), "{");
        let (_, pocket_sync) = sync_now_on(&root);
        let lines = &pocket_sync.lines;
        let reason = ends_early();
        let unreadable = english().fill(Key::ManifestBackupUnreadable, &[("reason", &reason)]);
        assert_eq!(lines.last(), Some(&unreadable));
        assert!(!manifest_file(&root, "").exists());
    }

    #[test]
    fn sync_now_uses_the_manifests_backup_when_it_cant_read_the_manifest() {
        let root = signed_in_card();
        test_json::write_text(&manifest_file(&root, ""), "{");
        let backup = json!({"schema": 1, "revision": 3, "romm_device_id": "c1a2", "games": {}});
        test_json::write(&manifest_file(&root, ".bak"), &backup);
        let (question, pocket_sync) = sync_now_on(&root);
        assert_eq!(question, ui::menu(&english()));
        let lines = &pocket_sync.lines;
        let reason = ends_early();
        let key = Key::ManifestFromBackupUnreadable;
        assert_logged(lines, &english().fill(key, &[("reason", &reason)]));
    }

    /// Installs a core for `platform` on the card at `root`, its game slot taking `extensions`.
    fn install_core(root: &TempDir, platform: &str, extensions: &[&str]) {
        install_core_needing(root, platform, extensions, &[]);
    }

    /// Installs a core for `platform` on the card at `root`, its game slot taking `extensions`,
    /// needing the BIOS files `bios_files` in `Assets/<platform>/common/`.
    fn install_core_needing(
        root: &TempDir,
        platform: &str,
        extensions: &[&str],
        bios_files: &[&str],
    ) {
        let folder = root.path().join(format!("Cores/Fixture.{platform}"));
        let core = json!({"core": {"metadata": {"platform_ids": [platform]}}});
        test_json::write(&folder.join("core.json"), &core);
        let mut slots =
            vec![json!({"name": "Cartridge", "parameters": 1, "extensions": extensions})];
        for name in bios_files {
            slots.push(json!({"name": "BIOS", "filename": name, "parameters": 137}));
        }
        let data = json!({"data": {"data_slots": slots}});
        test_json::write(&folder.join("data.json"), &data);
    }

    #[test]
    fn sync_now_logs_the_platforms_the_pockets_cores_play_and_where_each_game_goes() {
        let root = signed_in_card();
        install_core(&root, "gba", &["gba"]);
        install_core(&root, "gb", &["gb"]);
        let (_, pocket_sync) = sync_now_on(&root);
        let platforms = ("platforms", "gb (.gb), gba (.gba)");
        let line = english().fill(Key::PocketPlatforms, &[platforms]);
        assert_logged(&pocket_sync.lines, &line);
        assert_logged(&pocket_sync.lines, &copied_tetris());
    }

    #[test]
    fn sync_now_skips_a_game_whose_platform_has_no_core() {
        let root = signed_in_card();
        let (question, pocket_sync) = sync_now_on(&root);
        assert_eq!(question, ui::menu(&english()));
        let none = english().get(Key::NoPocketPlatforms).to_string();
        assert_logged(&pocket_sync.lines, &none);
        let no_core = english().fill(Key::NoCore, &[("game", "Tetris"), ("platform", "gb")]);
        assert_logged(&pocket_sync.lines, &no_core);
    }

    #[test]
    fn sync_now_copies_games_without_a_core_when_server_json_says_so() {
        let root = signed_in_card();
        let server = test_json::file(&root, "server.json");
        let mut file = test_json::read(&server);
        file["copy_games_without_core"] = json!(true);
        test_json::write(&server, &file);
        let (_, pocket_sync) = sync_now_on(&root);
        let key = Key::CopyingWithoutCore;
        let copying = ui::setting_line(&english(), key, Setting::GamesWithoutCore, true);
        assert_eq!(
            copying,
            "Games for platforms without a core on this Pocket are copied too, as set in \
             Settings (Games without a core: copied anyway)."
        );
        assert_logged(&pocket_sync.lines, &copying);
        assert_logged(&pocket_sync.lines, &copied_tetris());
    }

    #[test]
    fn sync_now_skips_a_core_it_cant_read_and_carries_on() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        test_json::write_text(&root.path().join("Cores/Broken.Core/core.json"), "{");
        let (question, pocket_sync) = sync_now_on(&root);
        assert_eq!(question, ui::menu(&english()));
        let reason = ends_early();
        let place = [
            ("core", "Broken.Core"),
            ("file", "core.json"),
            ("reason", &reason),
        ];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::CoreUnreadable, &place),
        );
        assert_logged(&pocket_sync.lines, &copied_tetris());
    }

    #[test]
    fn sync_now_skips_a_core_missing_a_file() {
        let root = signed_in_card();
        fs::create_dir(root.path().join("Cores/Empty.Core")).unwrap();
        let (_, pocket_sync) = sync_now_on(&root);
        let place = [("core", "Empty.Core"), ("file", "core.json")];
        let missing = english().fill(Key::CoreFileMissing, &place);
        assert_logged(&pocket_sync.lines, &missing);
    }

    #[test]
    fn sync_now_uses_romms_usual_region_order_when_it_cant_read_romms() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        let mut pocket_sync = romm_listing();
        pocket_sync.respond("GET", CONFIG, 500, "oops");
        pocket_sync.respond("GET", TETRIS_FILE, 206, TETRIS_BYTES);
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let status = [("host", HOST), ("status", "500")];
        let reason = english().fill(Key::UnexpectedAnswer, &status);
        let order = ("order", "us, wor, ss, eu, jp");
        let unread = english().fill(Key::RegionOrderUnread, &[order, ("reason", &reason)]);
        let lines = &pocket_sync.lines;
        assert_logged(lines, &unread);
        assert_logged(lines, &copied_tetris());
    }

    /// Answers Connect, then Sync now, on the card at `root`, whose Pocket has a Game Boy core,
    /// with Tetris in the Pocket collection.
    fn sync_with_a_game_boy_core(root: &TempDir) -> FakePocketSync {
        install_core(root, "gb", &["gb"]);
        sync_now_on(root).1
    }

    #[test]
    fn sync_now_copies_a_new_game_to_the_pocket_and_records_it() {
        let root = signed_in_card();
        let pocket_sync = sync_with_a_game_boy_core(&root);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        let tetris = &test_json::read(&manifest_file(&root, ""))["games"]["12"];
        assert_eq!(tetris["files"][0]["path"], TETRIS_PATH);
        assert_eq!(tetris["files"][0]["romm_file_id"], 31);
        // Rewriting device.json every sync could cost the Pocket its ID, so it's left alone.
        let device = test_json::read(&test_json::file(&root, "device.json"));
        assert!(device["last_synced_at"].is_null(), "{device}");
        let english = english();
        let to_copy = english.fill(Key::GamesToCopy, &[("count", "1"), ("size", "1 KB")]);
        let copied = english.fill(Key::GamesCopied, &[("copied", "1"), ("total", "1")]);
        let lines = &pocket_sync.lines;
        assert_logged(lines, &to_copy);
        assert_logged(lines, &copied);
        // Downloaded in `host/tmp/`, which the sync leaves empty.
        assert!(!root.path().join("host/tmp").exists());
    }

    #[test]
    fn sync_now_stops_copying_when_the_computer_cant_keep_downloads() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        // A file where `host/tmp/` should be.
        fs::create_dir_all(root.path().join("host")).unwrap();
        fs::write(root.path().join("host/tmp"), "").unwrap();
        let (question, pocket_sync) = sync_now_on(&root);
        assert_eq!(question, ui::menu(&english()));
        let lines = &pocket_sync.lines;
        let stopped = english().fill(Key::CopyingStopped, &[("count", "1"), ("size", "1 KB")]);
        assert_logged_with_reason(lines, &stopped);
        assert_not_complete(&pocket_sync.lines);
        let not_recorded = ui::repair_line(&english(), Key::SyncNotRecorded, &[]);
        assert_eq!(lines.last(), Some(&not_recorded));
        assert!(!root.path().join(TETRIS_PATH).exists());
        // Nothing was downloaded.
        assert!(pocket_sync.sent.iter().all(|sent| sent.url != TETRIS_FILE));
    }

    #[test]
    fn how_much_of_a_file_is_downloaded_is_logged_in_megabytes() {
        let line = downloaded_line(&english(), 32 * 1024 * 1024, 70_000_000);
        assert_eq!(line, "34 MB of 70 MB downloaded");
    }

    #[test]
    fn sync_now_leaves_a_game_already_on_the_pocket_alone() {
        let root = signed_in_card();
        sync_with_a_game_boy_core(&root);
        let pocket_sync = sync_now_on(&root).1;
        let on_pocket = english().fill(Key::GamesOnPocket, &[("count", "1")]);
        let nothing = english().get(Key::NothingToCopy).to_string();
        let lines = &pocket_sync.lines;
        assert_logged(lines, &on_pocket);
        assert_logged(lines, &nothing);
        assert!(pocket_sync.sent.iter().all(|sent| sent.url != TETRIS_FILE));
    }

    #[test]
    fn sync_now_copies_a_game_deleted_from_the_pocket_again() {
        let root = signed_in_card();
        sync_with_a_game_boy_core(&root);
        let added_at = |root: &TempDir| {
            test_json::read(&manifest_file(root, ""))["games"]["12"]["added_at"].clone()
        };
        let first_added = added_at(&root);
        fs::remove_file(root.path().join(TETRIS_PATH)).unwrap();
        let pocket_sync = sync_now_on(&root).1;
        let re_adding = english().fill(Key::ReAdding, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &re_adding);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        assert_eq!(added_at(&root), first_added);
    }

    #[test]
    fn a_game_copied_again_keeps_its_save_record() {
        let save = tetris_save_record(TETRIS_SAVE_PATH, 31);
        let root = card_with_tetris_recorded(|game| game["save"] = save.clone());
        fs::remove_file(root.path().join(TETRIS_PATH)).unwrap();
        let pocket_sync = synced(&root);
        let re_adding = english().fill(Key::ReAdding, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &re_adding);
        assert_eq!(tetris_record(&root)["save"], save);
    }

    #[test]
    fn a_game_copied_again_under_a_new_name_takes_its_saves_and_record_with_it() {
        let root = card_with_tetris_under_its_old_name();
        let old_clock = root.path().join("Saves/gb/common/Tetris.rtc");
        test_json::write_text(&old_clock, "clock");
        // Deleted from the Pocket, while RomM renamed its file.
        fs::remove_file(root.path().join(OLD_TETRIS)).unwrap();
        let pocket_sync = synced(&root);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        let save = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(save, "progress");
        let clock = root.path().join("Saves/gb/common/Tetris (World).rtc");
        assert_eq!(fs::read_to_string(clock).unwrap(), "clock");
        assert!(!root.path().join(OLD_TETRIS_SAVE_PATH).exists());
        let save_record = tetris_save_record(TETRIS_SAVE_PATH, 31);
        assert_eq!(tetris_record(&root)["save"], save_record);
        let moved = [
            ("game", "Tetris"),
            ("from", OLD_TETRIS_SAVE_PATH),
            ("path", TETRIS_SAVE_PATH),
        ];
        assert_logged(&pocket_sync.lines, &english().fill(Key::SaveMoved, &moved));
    }

    #[test]
    fn sync_now_never_replaces_a_file_it_didnt_put_on_the_pocket() {
        let root = signed_in_card();
        let theirs = root.path().join(TETRIS_PATH);
        fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        fs::write(&theirs, "the user's own copy").unwrap();
        let pocket_sync = sync_with_a_game_boy_core(&root);
        let in_the_way =
            english().fill(Key::InTheWay, &[("game", "Tetris"), ("path", TETRIS_PATH)]);
        assert_logged(&pocket_sync.lines, &in_the_way);
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "the user's own copy");
        assert!(pocket_sync.sent.iter().all(|sent| sent.url != TETRIS_FILE));
    }

    /// RomM at `HOST` listing Tetris, whose file it answers with `status`.
    fn romm_answering_tetris_with(status: u16) -> FakePocketSync {
        let mut pocket_sync = romm_listing();
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        pocket_sync.respond("GET", TETRIS_FILE, status, test_error_response("x"));
        pocket_sync
    }

    #[test]
    fn sync_now_says_why_a_game_wasnt_copied_and_carries_on() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        let mut pocket_sync = romm_answering_tetris_with(404);
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question, ui::menu(&english()));
        // The copy's line ends with ❌, and the next says why, on one line.
        let english = english();
        let gone = ("reason", english.get(Key::FileGoneFromRomm));
        let not_copied = english.fill(Key::GameNotCopied, &[("game", "Tetris"), gone]);
        let lines = &pocket_sync.lines;
        let at = lines
            .iter()
            .position(|line| *line == failed(copying_tetris()));
        assert_eq!(
            lines[at.expect("the copy's line is logged") + 1],
            not_copied
        );
        assert!(!root.path().join(TETRIS_PATH).exists());
        assert_eq!(
            test_json::read(&manifest_file(&root, ""))["games"],
            json!({})
        );
    }

    #[test]
    fn sync_now_stops_copying_when_romm_rejects_the_sign_in() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        let mut pocket_sync = romm_answering_tetris_with(401);
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question, ui::connect(&english(), HOST));
        let lines = &pocket_sync.lines;
        assert_logged(lines, english().get(Key::SignInRejected));
        assert_not_complete(&pocket_sync.lines);
        let not_recorded = ui::repair_line(&english(), Key::SyncNotRecorded, &[]);
        assert_eq!(lines.last(), Some(&not_recorded));
        // A stopped sync writes nothing, not even a first manifest.
        assert!(!manifest_file(&root, "").exists());
    }

    /// Turns on looking inside zips RomM didn't list the contents of, in `server.json`.
    fn look_inside_unlisted_zips(root: &TempDir) {
        let server = test_json::file(root, "server.json");
        let mut file = test_json::read(&server);
        file["unzip_unlisted_zips"] = json!(true);
        test_json::write(&server, &file);
    }

    #[test]
    fn sync_now_looks_inside_zips_romm_didnt_list_when_server_json_says_so() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        look_inside_unlisted_zips(&root);
        let zip = transfer::test_zip(&[("Tetris (World).gb", TETRIS_BYTES)]);
        let tetris_zip = json!({
            "id": 33, "file_name": "Tetris (World).zip", "file_size_bytes": zip.len(),
            "md5_hash": "", "category": null, "archive_members": null
        });
        let tetris = json!({
            "id": 12, "name": "Tetris", "platform_slug": "gb", "is_physical": false,
            "missing_from_fs": false, "files": [tetris_zip]
        });
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        pocket_sync.respond("GET", GAMES, 200, json!({"items": [tetris]}).to_string());
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        let url = "https://romm.example.com/api/roms/12/content/Tetris%20(World).zip?file_ids=33";
        pocket_sync.respond("GET", url, 200, &zip);
        no_channels_on(&mut pocket_sync, 33);
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let key = Key::UnzippingUnlistedZips;
        let unzipping = ui::setting_line(&english(), key, Setting::UnlistedZips, true);
        assert_logged(&pocket_sync.lines, &unzipping);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        let went = english().fill(
            Key::UnzippedTo,
            &[("game", "Tetris"), ("path", TETRIS_PATH)],
        );
        assert_logged(&pocket_sync.lines, &went);
    }

    /// Syncs Tetris onto the card at `root` from RomM's `Tetris.zip` holding `files`, the biggest
    /// first, which RomM listed when it's `listed`. Returns how many times the zip was downloaded.
    fn sync_tetris_zip(root: &TempDir, files: &[(&str, &[u8])], listed: bool) -> usize {
        let zip = transfer::test_zip(files);
        let md5 = crate::hash::md5;
        let members = files.iter().map(
            |(name, bytes)| json!({"name": name, "size": bytes.len(), "md5_hash": md5(bytes)}),
        );
        let members: Vec<_> = members.collect();
        // RomM hashes every file in a zip it lists. It doesn't list one in the game's own folder,
        // and hashes only the biggest file in it.
        let hash = match listed {
            true => md5(&files
                .iter()
                .flat_map(|(_, bytes)| *bytes)
                .copied()
                .collect::<Vec<_>>()),
            false => md5(files[0].1),
        };
        let tetris_zip = json!({
            "id": 33, "file_name": "Tetris.zip", "file_size_bytes": zip.len(), "md5_hash": hash,
            "category": "game", "is_top_level": true, "archive_members": listed.then_some(members)
        });
        let mut pocket_sync = romm_with_tetris_files(json!([tetris_zip]));
        let url = "https://romm.example.com/api/roms/12/content/Tetris.zip?file_ids=33";
        pocket_sync.respond("GET", url, 200, &zip);
        no_channels_on(&mut pocket_sync, 33);
        play(root, &mut pocket_sync, &["Connect", "Sync now"]);
        times_sent(&pocket_sync, url)
    }

    /// RomM at `HOST` with Tetris in the Pocket collection, whose files are `files`.
    fn romm_with_tetris_files(files: extism_pdk::json::Value) -> FakePocketSync {
        let tetris = json!({
            "id": 12, "name": "Tetris", "platform_slug": "gb", "is_physical": false,
            "missing_from_fs": false, "files": files
        });
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        pocket_sync.respond("GET", GAMES, 200, json!({"items": [tetris]}).to_string());
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        pocket_sync
    }

    #[test]
    fn a_game_stays_the_same_when_its_zip_gets_another_file() {
        let europe = ("Tetris (Europe).gb", TETRIS_BYTES);
        let usa: (&str, &[u8]) = ("Tetris (USA).gb", b"the USA's game!");
        for (listed, name) in [(true, "Tetris (Europe).gb"), (false, "Tetris.gb")] {
            let root = signed_in_card();
            install_core(&root, "gb", &["gb"]);
            look_inside_unlisted_zips(&root);
            assert_eq!(sync_tetris_zip(&root, &[europe], listed), 1);
            // The changed zip is recorded, so it's downloaded only once more.
            assert_eq!(sync_tetris_zip(&root, &[europe, usa], listed), 1);
            assert_eq!(sync_tetris_zip(&root, &[europe, usa], listed), 0);
            let held = fs::read(root.path().join("Assets/gb/common").join(name)).unwrap();
            assert_eq!(held, TETRIS_BYTES, "{name}");
        }
    }

    #[test]
    fn a_game_stays_the_same_when_its_zip_is_unpacked_in_romm() {
        let europe: (&str, &[u8]) = ("Tetris (Europe).gb", TETRIS_BYTES);
        let usa: (&str, &[u8]) = ("Tetris (USA).gb", b"the USA's game!");
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        skip_saves(&root);
        sync_tetris_zip(&root, &[europe], true);
        let saves = root.path().join("Saves/gb/common");
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("Tetris (Europe).sav"), "progress").unwrap();
        // The files are RomM's own now, with new IDs.
        let loose = |id: u64, (name, bytes): (&str, &[u8])| {
            json!({
                "id": id, "file_name": name, "file_size_bytes": bytes.len(),
                "md5_hash": crate::hash::md5(bytes), "category": "game", "is_top_level": true,
                "archive_members": null
            })
        };
        let files = json!([loose(41, europe), loose(42, usa)]);
        let content = "https://romm.example.com/api/roms/12/content";
        let europe_url = format!("{content}/Tetris%20(Europe).gb?file_ids=41");
        let usa_url = format!("{content}/Tetris%20(USA).gb?file_ids=42");
        let sync = || {
            let mut pocket_sync = romm_with_tetris_files(files.clone());
            pocket_sync.respond("GET", &europe_url, 200, europe.1);
            pocket_sync.respond("GET", &usa_url, 200, usa.1);
            play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
            [&europe_url, &usa_url].map(|url| times_sent(&pocket_sync, url))
        };
        // Europe's new file is recorded, so it's downloaded only once.
        assert_eq!(sync(), [1, 0]);
        assert_eq!(sync(), [0, 0]);
        let games = root.path().join("Assets/gb/common");
        assert_eq!(fs::read(games.join(europe.0)).unwrap(), TETRIS_BYTES);
        assert!(!games.join(usa.0).exists());
        assert!(saves.join("Tetris (Europe).sav").exists());
    }

    const FIRMWARE: &str = "https://romm.example.com/api/firmware";
    const SYSTEMS: &str = "https://romm.example.com/api/platforms";
    /// RomM's copy of the Game Boy boot ROM, as small as its listing says.
    const DMG_BOOT: &[u8] = b"a Game Boy boot ROM";
    const DMG_BOOT_FILE: &str = "https://romm.example.com/api/firmware/6/content/gb_bios.bin";
    const DMG_BIOS_PATH: &str = "Assets/gb/common/dmg_bios.bin";

    /// RomM's firmware file `id` on RomM system 3, `gb`, named `name`, holding `bytes` that have
    /// SHA-1 `sha1`.
    fn firmware_file(id: u64, name: &str, bytes: &[u8], sha1: &str) -> extism_pdk::json::Value {
        json!({
            "id": id, "platform_id": 3, "file_name": name, "file_size_bytes": bytes.len(),
            "md5_hash": crate::hash::md5(bytes), "sha1_hash": sha1
        })
    }

    /// RomM at `HOST` with Tetris in the Pocket collection, and the Game Boy boot ROM in its
    /// firmware as `gb_bios.bin`.
    fn romm_with_firmware() -> FakePocketSync {
        romm_downloading_firmware_as(DMG_BOOT)
    }

    /// `romm_with_firmware`, answering the boot ROM's download with `bytes`.
    fn romm_downloading_firmware_as(bytes: &[u8]) -> FakePocketSync {
        let mut pocket_sync = romm_with_collection();
        let sha1 = "4ed31ec6b0b175bb109c0eb5fd3d193da823339f";
        let firmware = json!([firmware_file(6, "gb_bios.bin", DMG_BOOT, sha1)]);
        pocket_sync.respond("GET", FIRMWARE, 200, firmware.to_string());
        pocket_sync.respond("GET", DMG_BOOT_FILE, 200, bytes);
        pocket_sync
    }

    /// The line saying `count` BIOS files of `total` were copied.
    fn bios_copied(copied: &str, total: &str) -> String {
        english().fill(Key::BiosCopied, &[("copied", copied), ("total", total)])
    }

    /// Where in `pocket_sync`'s requests the first to `url` is.
    fn sent_at(pocket_sync: &FakePocketSync, url: &str) -> usize {
        let at = pocket_sync.sent.iter().position(|sent| sent.url == url);
        at.unwrap_or_else(|| panic!("{url} wasn't requested"))
    }

    #[test]
    fn sync_now_copies_the_bios_files_the_games_need_before_the_games() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        // No game in the collection is for this core, so its BIOS file isn't needed.
        install_core_needing(&root, "gba", &["gba"], &["gba_bios.bin"]);
        let mut pocket_sync = romm_with_firmware();
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question, ui::menu(&english()));
        assert_eq!(fs::read(root.path().join(DMG_BIOS_PATH)).unwrap(), DMG_BOOT);
        assert!(!root.path().join("Assets/gba/common/gba_bios.bin").exists());
        let recorded = &test_json::read(&manifest_file(&root, ""))["bios_files"][DMG_BIOS_PATH];
        assert_eq!(recorded["romm_firmware_id"], 6);
        assert_eq!(recorded["romm_file_name"], "gb_bios.bin");
        let lines = &pocket_sync.lines;
        let bios = "BIOS files:\n    Copied: 1\n    Already on the Pocket: 0\n    Not copied: 0";
        assert_logged(lines, bios);
        let missing = english().fill(Key::BiosMissing, &[("count", "1")]);
        assert_logged(lines, &missing);
        let to_copy = english().fill(Key::BiosToCopy, &[("count", "1"), ("size", "1 KB")]);
        assert_logged(lines, &to_copy);
        let copying = [("path", DMG_BIOS_PATH), ("file", "gb_bios.bin")];
        assert_logged(lines, &done(english().fill(Key::CopyingBios, &copying)));
        assert_logged(lines, &bios_copied("1", "1"));
        assert!(sent_at(&pocket_sync, DMG_BOOT_FILE) < sent_at(&pocket_sync, TETRIS_FILE));
        // The BIOS file is known, so RomM's systems aren't needed to find it.
        assert!(pocket_sync.sent.iter().all(|sent| sent.url != SYSTEMS));
        assert_no_secrets(lines);
    }

    #[test]
    fn sync_now_copies_the_bios_file_of_a_game_already_on_the_pocket() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        let server = test_json::file(&root, "server.json");
        let mut file = test_json::read(&server);
        file["copy_bios_files"] = json!(false);
        test_json::write(&server, &file);
        let (_, pocket_sync) = sync_now_on(&root);
        let key = Key::NotCopyingBios;
        let not_copying = ui::setting_line(&english(), key, Setting::BiosFiles, false);
        assert_logged(&pocket_sync.lines, &not_copying);
        assert!(!root.path().join(DMG_BIOS_PATH).exists());
        file["copy_bios_files"] = json!(true);
        test_json::write(&server, &file);
        let mut pocket_sync = romm_with_firmware();
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(fs::read(root.path().join(DMG_BIOS_PATH)).unwrap(), DMG_BOOT);
        assert_logged(&pocket_sync.lines, english().get(Key::NothingToCopy));
    }

    #[test]
    fn sync_now_copies_a_bios_file_deleted_from_the_pocket_again() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        play(&root, &mut romm_with_firmware(), &["Connect", "Sync now"]);
        fs::remove_file(root.path().join(DMG_BIOS_PATH)).unwrap();
        let mut pocket_sync = romm_with_firmware();
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let re_adding = english().fill(Key::BiosReAdding, &[("path", DMG_BIOS_PATH)]);
        assert_logged(&pocket_sync.lines, &re_adding);
        assert_eq!(fs::read(root.path().join(DMG_BIOS_PATH)).unwrap(), DMG_BOOT);
    }

    #[test]
    fn sync_now_leaves_a_bios_file_on_the_pocket_alone_without_asking_romm() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        let theirs = root.path().join(DMG_BIOS_PATH);
        fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        fs::write(&theirs, "the user's own BIOS").unwrap();
        // RomM has no firmware to give: asking for it would fail the test.
        let (_, pocket_sync) = sync_now_on(&root);
        let on_pocket = english().fill(Key::BiosOnPocket, &[("count", "1")]);
        assert_logged(&pocket_sync.lines, &on_pocket);
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "the user's own BIOS");
        assert_logged(&pocket_sync.lines, &copied_tetris());
    }

    #[test]
    fn sync_now_says_which_bios_files_romm_has_no_copy_of_and_copies_the_games() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        let mut pocket_sync = romm_with_collection();
        pocket_sync.respond("GET", FIRMWARE, 200, "[]");
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let lines = &pocket_sync.lines;
        let none = english().fill(Key::BiosNotInRomm, &[("paths", DMG_BIOS_PATH)]);
        assert_logged(lines, &none);
        // Nothing to copy, so no count of what was.
        assert!(!lines.contains(&bios_copied("0", "1")), "{lines:#?}");
        assert_logged(lines, &copied_tetris());
    }

    #[test]
    fn sync_now_copies_the_bios_files_of_the_platform_a_game_is_on_not_where_it_would_go_now() {
        let root = signed_in_card();
        // The Color game went to jotego's platform; janisc's core, installed since, comes first.
        install_core_needing(&root, "jtngpc", &["ngc"], &["ngpc.rom"]);
        install_core_needing(&root, "ngpc", &["ngc"], &["boot0.rom"]);
        let game_path = "Assets/jtngpc/common/Puzzle Link (Japan).ngc";
        test_json::write_text(&root.path().join(game_path), "a Neo Geo Pocket Color game");
        let file = json!({
            "path": game_path, "size": 27, "md5": "x", "romm_file_id": 41,
            "romm_file_name": "Puzzle Link (Japan).ngc", "romm_file_size": 27,
            "romm_file_md5": null, "source": "file"
        });
        let game =
            json!({"name": "Puzzle Link", "platform": "jtngpc", "files": [file], "added_at": "x"});
        let manifest = json!({"romm_device_id": "c1a2", "games": {"40": game}});
        test_json::write(&manifest_file(&root, ""), &manifest);
        let puzzle_link = json!({
            "id": 40, "name": "Puzzle Link", "platform_slug": "neo-geo-pocket-color",
            "is_physical": false, "missing_from_fs": false, "files": [{
                "id": 41, "file_name": "Puzzle Link (Japan).ngc", "file_size_bytes": 27,
                "md5_hash": null, "category": null, "archive_members": null
            }]
        });
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        pocket_sync.respond(
            "GET",
            GAMES,
            200,
            json!({"items": [puzzle_link]}).to_string(),
        );
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        let ngpc_bios: &[u8] = b"a Neo Geo Pocket Color BIOS";
        let sha1 = "edc13192054a59be49c6d55f83b70e2510968e86";
        let listed = json!([firmware_file(12, "ngpcbios.rom", ngpc_bios, sha1)]);
        pocket_sync.respond("GET", FIRMWARE, 200, listed.to_string());
        let url = "https://romm.example.com/api/firmware/12/content/ngpcbios.rom";
        pocket_sync.respond("GET", url, 200, ngpc_bios);
        no_channels_on(&mut pocket_sync, 41);
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let copied = fs::read(root.path().join("Assets/jtngpc/common/ngpc.rom"));
        assert_eq!(copied.unwrap(), ngpc_bios);
        assert!(!root.path().join("Assets/ngpc/common/boot0.rom").exists());
    }

    #[test]
    fn sync_now_copies_the_known_bios_files_when_it_cant_read_romms_systems() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin", "gb_extra.bin"]);
        let mut pocket_sync = romm_with_firmware();
        pocket_sync.respond("GET", SYSTEMS, 500, "oops");
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(fs::read(root.path().join(DMG_BIOS_PATH)).unwrap(), DMG_BOOT);
        let lines = &pocket_sync.lines;
        let status = [("host", HOST), ("status", "500")];
        let reason = english().fill(Key::UnexpectedAnswer, &status);
        let paths = ("paths", "Assets/gb/common/gb_extra.bin");
        let unread = english().fill(Key::SystemsUnread, &[paths, ("reason", &reason)]);
        assert_logged(lines, &unread);
        assert!(
            !lines
                .iter()
                .any(|line| line == english().get(Key::FirmwareUnread))
        );
        assert_logged(lines, &bios_copied("1", "1"));
    }

    #[test]
    fn sync_now_still_says_what_romm_lacks_and_what_was_copied_when_it_refuses_a_bios_file() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin", "lost.bin"]);
        let mut pocket_sync = romm_with_collection();
        let sha1 = "4ed31ec6b0b175bb109c0eb5fd3d193da823339f";
        let listed = json!([firmware_file(6, "gb_bios.bin", DMG_BOOT, sha1)]);
        pocket_sync.respond("GET", FIRMWARE, 200, listed.to_string());
        pocket_sync.respond("GET", SYSTEMS, 200, r#"[{"id": 3, "slug": "gb"}]"#);
        pocket_sync.respond("GET", DMG_BOOT_FILE, 403, test_error_response("Forbidden"));
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let lines = &pocket_sync.lines;
        let lost = ("paths", "Assets/gb/common/lost.bin");
        assert_logged(lines, &english().fill(Key::BiosNotInRomm, &[lost]));
        let needs = ("permissions", "firmware.read, platforms.read");
        assert_logged(lines, &english().fill(Key::BiosOff, &[needs]));
        assert_logged(lines, &bios_copied("0", "1"));
        assert_logged(lines, &copied_tetris());
    }

    #[test]
    fn sync_now_never_copies_another_dump_with_a_known_bios_files_name() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        let mut pocket_sync = romm_with_collection();
        let other = firmware_file(6, "dmg_bios.bin", b"a bad dump", "0123");
        pocket_sync.respond("GET", FIRMWARE, 200, json!([other]).to_string());
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let values = [("path", DMG_BIOS_PATH), ("files", "dmg_bios.bin")];
        let not_known = english().fill(Key::BiosNotKnown, &values);
        assert_logged(&pocket_sync.lines, &not_known);
        assert!(!root.path().join(DMG_BIOS_PATH).exists());
    }

    #[test]
    fn sync_now_finds_a_bios_file_it_doesnt_know_by_name_on_a_system_for_its_platform() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["gb_extra.bin"]);
        let mut pocket_sync = romm_with_collection();
        let extra = firmware_file(8, "GB_EXTRA.BIN", DMG_BOOT, "0123");
        pocket_sync.respond("GET", FIRMWARE, 200, json!([extra]).to_string());
        pocket_sync.respond("GET", SYSTEMS, 200, r#"[{"id": 3, "slug": "gb"}]"#);
        let url = "https://romm.example.com/api/firmware/8/content/GB_EXTRA.BIN";
        pocket_sync.respond("GET", url, 200, DMG_BOOT);
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let path = root.path().join("Assets/gb/common/gb_extra.bin");
        assert_eq!(fs::read(path).unwrap(), DMG_BOOT);
    }

    #[test]
    fn sync_now_copies_the_games_when_romm_wont_list_its_firmware() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        let mut pocket_sync = romm_with_collection();
        pocket_sync.respond("GET", FIRMWARE, 403, test_error_response("Forbidden"));
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let needs = ("permissions", "firmware.read, platforms.read");
        assert_logged(&pocket_sync.lines, &english().fill(Key::BiosOff, &[needs]));
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
    }

    #[test]
    fn sync_now_says_why_a_bios_file_wasnt_copied_and_copies_the_games() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        let mut pocket_sync = romm_downloading_firmware_as(b"a cut-off ROM");
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let lines = &pocket_sync.lines;
        let sizes = [("expected", "19"), ("got", "13")];
        let reason = english().fill(Key::DownloadWrongSize, &sizes);
        let copying = [("path", DMG_BIOS_PATH), ("file", "gb_bios.bin")];
        let copying = failed(english().fill(Key::CopyingBios, &copying));
        let at = lines.iter().position(|line| *line == copying);
        let values = [("path", DMG_BIOS_PATH), ("reason", &reason)];
        let not_copied = english().fill(Key::BiosNotCopied, &values);
        assert_eq!(
            lines[at.expect("the copy's line ends with ❌") + 1],
            not_copied
        );
        assert!(!root.path().join(DMG_BIOS_PATH).exists());
        assert_logged(lines, &copied_tetris());
    }

    /// Connects the signed-in Pocket at `root` to RomM, opens Settings, then gives `answers`.
    /// Returns the last question and what Pocket Sync saw.
    fn in_settings(root: &TempDir, answers: &[&str]) -> (PluginMessage, FakePocketSync) {
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        let mut all = vec!["Connect", "Settings"];
        all.extend_from_slice(answers);
        let question = play(root, &mut pocket_sync, &all);
        (question, pocket_sync)
    }

    /// `in_settings`, opening Sync settings first.
    fn in_sync_settings(root: &TempDir, answers: &[&str]) -> (PluginMessage, FakePocketSync) {
        in_settings(root, &[&["Sync settings"], answers].concat())
    }

    /// `in_settings`, opening Sync settings, then Games, first.
    fn in_games(root: &TempDir, answers: &[&str]) -> (PluginMessage, FakePocketSync) {
        in_sync_settings(root, &[&["Games"], answers].concat())
    }

    /// `in_settings`, opening Server settings first.
    fn in_server_settings(root: &TempDir, answers: &[&str]) -> (PluginMessage, FakePocketSync) {
        in_settings(root, &[&["Server settings"], answers].concat())
    }

    /// Sync settings.
    fn sync_settings() -> PluginMessage {
        ui::settings_list(&english(), SettingsList::SyncSettings)
    }

    /// Games, in Sync settings.
    fn games() -> PluginMessage {
        ui::settings_list(&english(), SettingsList::Games)
    }

    /// Server settings for a signed-in card at `HOST`, mirroring `collection`.
    fn server_settings_with(collection: &str) -> PluginMessage {
        ui::server_settings(&english(), Some(HOST), Some(collection))
    }

    /// A signed-in Pocket card with no Pocket collection yet.
    fn card_without_a_collection() -> TempDir {
        let root = signed_in_card();
        Card::new(root.path()).forget_pocket_collection().unwrap();
        root
    }

    /// RomM at `HOST`, accepting the saved sign-in, whose user, 1, has `collections`.
    fn romm_with_my(collections: &str) -> FakePocketSync {
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTIONS, 200, collections);
        pocket_sync
    }

    /// The collection question on its first page, offering `labels`, the Pocket mirroring `now`.
    fn collection_question(now: Option<&str>, labels: &[&str]) -> PluginMessage {
        let labels: Vec<String> = labels.iter().map(|label| label.to_string()).collect();
        ui::collection(&english(), now, &labels, 0)
    }

    const USE_ANALOGUE_POCKET: &str = "Use \"Analogue Pocket\"";

    #[test]
    fn connect_asks_for_one_of_the_users_own_collections_when_the_pocket_has_none() {
        let mut pocket_sync = romm_with_my(MY_COLLECTIONS);
        let question = play(&card_without_a_collection(), &mut pocket_sync, &["Connect"]);
        assert_eq!(question, collection_question(None, &["Favourites"]));
        let reading = english().fill(Key::ReadingCollections, &[("host", HOST)]);
        assert_logged(&pocket_sync.lines, &reading);
    }

    #[test]
    fn a_chosen_collection_is_saved_and_the_menu_shown() {
        let root = card_without_a_collection();
        let mut pocket_sync = romm_with_my(MY_COLLECTIONS);
        let question = play(&root, &mut pocket_sync, &["Connect", "Favourites"]);
        assert_eq!(question, ui::menu(&english()));
        let favourites = PocketCollection {
            id: 3,
            name: "Favourites".into(),
        };
        let card = Card::new(root.path());
        assert_eq!(card.pocket_collection(), Ok(Some(favourites)));
        assert_eq!(card.sign_in(), Ok(Some(card_sign_in())));
        let chosen = english().fill(Key::CollectionChosen, &[("collection", "Favourites")]);
        assert_eq!(pocket_sync.lines.last(), Some(&chosen));
    }

    #[test]
    fn connect_reads_the_pockets_device_once_for_the_sign_in_and_the_collections() {
        let root = card_without_a_collection();
        let mut pocket_sync = romm_with_my(MY_COLLECTIONS);
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        assert_eq!(question, collection_question(None, &["Favourites"]));
        let reads = pocket_sync.sent.iter().filter(|sent| sent.url == DEVICE);
        assert_eq!(reads.count(), 1);
    }

    #[test]
    fn use_analogue_pocket_takes_the_users_own_without_making_another() {
        let root = card_without_a_collection();
        let mut pocket_sync = romm_with_my(MY_COLLECTIONS);
        play(&root, &mut pocket_sync, &["Connect", USE_ANALOGUE_POCKET]);
        let saved = Card::new(root.path()).pocket_collection().unwrap().unwrap();
        assert_eq!(saved.id, 7);
        assert!(pocket_sync.sent.iter().all(|sent| sent.method != "POST"));
    }

    #[test]
    fn use_analogue_pocket_makes_it_in_romm_when_the_user_has_none() {
        let root = card_without_a_collection();
        // Another user's "Analogue Pocket" isn't the user's.
        let theirs = r#"[{"id": 9, "name": "Analogue Pocket", "user_id": 2}]"#;
        let mut pocket_sync = romm_with_my(theirs);
        let created = r#"{"id": 11, "name": "Analogue Pocket", "user_id": 1}"#;
        pocket_sync.respond("POST", CREATE_COLLECTION, 200, created);
        let question = play(&root, &mut pocket_sync, &["Connect", USE_ANALOGUE_POCKET]);
        assert_eq!(question, ui::menu(&english()));
        let saved = Card::new(root.path()).pocket_collection().unwrap().unwrap();
        assert_eq!(saved.id, 11);
        let values = [("collection", "Analogue Pocket"), ("host", HOST)];
        let creating = english().fill(Key::CreatingCollection, &values);
        assert_logged(&pocket_sync.lines, &creating);
    }

    #[test]
    fn use_analogue_pocket_takes_the_users_own_whatever_its_capitals() {
        let root = card_without_a_collection();
        let mut pocket_sync =
            romm_with_my(r#"[{"id": 8, "name": "analogue pocket", "user_id": 1}]"#);
        play(&root, &mut pocket_sync, &["Connect", USE_ANALOGUE_POCKET]);
        let saved = Card::new(root.path()).pocket_collection().unwrap().unwrap();
        assert_eq!(saved.id, 8);
        assert!(pocket_sync.sent.iter().all(|sent| sent.method != "POST"));
    }

    #[test]
    fn without_devices_read_a_public_analogue_pocket_isnt_taken_for_the_users_own() {
        let root = card_without_a_collection();
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("GET", DEVICE, 403, test_error_response("Forbidden"));
        let visible = r#"[
            {"id": 9, "name": "Analogue Pocket", "user_id": 2, "is_public": true},
            {"id": 3, "name": "Favourites", "user_id": 1, "is_public": false}
        ]"#;
        pocket_sync.respond("GET", COLLECTIONS, 200, visible);
        let created = r#"{"id": 11, "name": "Analogue Pocket", "user_id": 1}"#;
        pocket_sync.respond("POST", CREATE_COLLECTION, 200, created);
        // Only its owner can see a private one, but a public one may be anyone's, so it's listed.
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        let listed = collection_question(None, &["Analogue Pocket", "Favourites"]);
        assert_eq!(question, listed);
        play(&root, &mut pocket_sync, &["Connect", USE_ANALOGUE_POCKET]);
        let saved = Card::new(root.path()).pocket_collection().unwrap().unwrap();
        assert_eq!(saved.id, 11);
    }

    #[test]
    fn when_romm_says_the_user_has_analogue_pocket_already_the_collections_are_read_again() {
        let root = card_without_a_collection();
        let mut pocket_sync = romm_with_my("[]");
        // Made since the list was read.
        let mine = r#"[{"id": 8, "name": "ANALOGUE POCKET", "user_id": 1}]"#;
        pocket_sync.respond("GET", COLLECTIONS, 200, mine);
        pocket_sync.respond(
            "POST",
            CREATE_COLLECTION,
            409,
            test_error_response("Exists"),
        );
        let question = play(&root, &mut pocket_sync, &["Connect", USE_ANALOGUE_POCKET]);
        assert_eq!(question, collection_question(None, &[]));
        let values = [("host", HOST), ("collection", "Analogue Pocket")];
        let exists = english().fill(Key::CollectionExists, &values);
        assert_logged(&pocket_sync.lines, &exists);
        let answers = ["Connect", USE_ANALOGUE_POCKET, USE_ANALOGUE_POCKET];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()));
        let saved = Card::new(root.path()).pocket_collection().unwrap().unwrap();
        assert_eq!(saved.id, 8);
    }

    #[test]
    fn collections_romm_wont_list_are_said_and_left_for_where_the_question_was_asked() {
        let status = [("host", HOST), ("status", "500")];
        let unexpected = marked_failed(english().fill(Key::UnexpectedAnswer, &status));
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTIONS, 500, "oops");
        let root = signed_in_card();
        let answers = [
            "Connect",
            "Settings",
            "Server settings",
            "Change collection",
        ];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, server_settings_with("Analogue Pocket"));
        assert_eq!(pocket_sync.lines.last(), Some(&unexpected));

        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTIONS, 500, "oops");
        let question = play(&card_without_a_collection(), &mut pocket_sync, &["Connect"]);
        assert_eq!(question, ui::connect(&english(), HOST));
        assert_eq!(pocket_sync.lines.last(), Some(&unexpected));
    }

    #[test]
    fn an_analogue_pocket_collection_romm_wont_make_is_said_and_asked_again() {
        let root = card_without_a_collection();
        let mut pocket_sync = romm_with_my("[]");
        pocket_sync.respond(
            "POST",
            CREATE_COLLECTION,
            403,
            test_error_response("Forbidden"),
        );
        let question = play(&root, &mut pocket_sync, &["Connect", USE_ANALOGUE_POCKET]);
        assert_eq!(question, collection_question(None, &[]));
        let needs = ("permissions", "collections.write");
        let off = english().fill(Key::CollectionOff, &[needs]);
        assert_eq!(pocket_sync.lines.last(), Some(&off));
        assert_eq!(Card::new(root.path()).pocket_collection(), Ok(None));
    }

    #[test]
    fn many_collections_are_offered_eight_a_page() {
        let root = card_without_a_collection();
        let mine: Vec<_> = (0..10)
            .map(|index| json!({"id": 20 + index, "name": format!("Shelf {index}"), "user_id": 1}))
            .collect();
        let mut pocket_sync = romm_with_my(&json!(mine).to_string());
        let labels: Vec<String> = (0..10).map(|index| format!("Shelf {index}")).collect();
        let question = play(&root, &mut pocket_sync, &["Connect", "More…"]);
        assert_eq!(question, ui::collection(&english(), None, &labels, 1));
        let question = play(&root, &mut pocket_sync, &["Connect", "More…", "Previous"]);
        assert_eq!(question, ui::collection(&english(), None, &labels, 0));
        play(&root, &mut pocket_sync, &["Connect", "More…", "Shelf 9"]);
        let saved = Card::new(root.path()).pocket_collection().unwrap().unwrap();
        assert_eq!(saved.id, 29);
    }

    #[test]
    fn back_on_the_first_collection_question_saves_nothing() {
        let root = card_without_a_collection();
        let mut pocket_sync = romm_with_my(MY_COLLECTIONS);
        let question = play(&root, &mut pocket_sync, &["Connect", "Back"]);
        assert_eq!(question, ui::connect(&english(), HOST));
        assert_eq!(Card::new(root.path()).pocket_collection(), Ok(None));
    }

    #[test]
    fn without_devices_read_every_collection_the_user_can_see_is_offered() {
        let root = card_without_a_collection();
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("GET", DEVICE, 403, test_error_response("Forbidden"));
        pocket_sync.respond("GET", COLLECTIONS, 200, MY_COLLECTIONS);
        let question = play(&root, &mut pocket_sync, &["Connect"]);
        assert_eq!(
            question,
            collection_question(None, &["Favourites", "Their RPGs"])
        );
        let needs = ("permissions", "devices.read");
        let all = english().fill(Key::AllCollectionsListed, &[needs]);
        assert_logged(&pocket_sync.lines, &all);
    }

    #[test]
    fn change_collection_in_server_settings_says_the_one_mirrored_and_comes_back_to_them() {
        let root = signed_in_card();
        let mut pocket_sync = romm_with_my(MY_COLLECTIONS);
        let answers = [
            "Connect",
            "Settings",
            "Server settings",
            "Change collection",
        ];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(
            question,
            collection_question(Some("Analogue Pocket"), &["Favourites"])
        );
        let question = play(&root, &mut pocket_sync, &[&answers[..], &["Back"]].concat());
        assert_eq!(question, server_settings_with("Analogue Pocket"));
        let question = play(
            &root,
            &mut pocket_sync,
            &[&answers[..], &["Favourites"]].concat(),
        );
        assert_eq!(question, server_settings_with("Favourites"));
        let saved = Card::new(root.path()).pocket_collection().unwrap().unwrap();
        assert_eq!(saved.id, 3);
    }

    #[test]
    fn sync_now_keeps_the_name_a_collection_was_renamed_to_in_romm() {
        let root = signed_in_card();
        let mut pocket_sync = romm_with_collection();
        let renamed = r#"{"id": 7, "name": "Pocket games", "user_id": 1}"#;
        pocket_sync.respond("GET", COLLECTION_URL, 200, renamed);
        // The first answer was queued by `romm_with_collection`; the renamed one comes next.
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let saved = Card::new(root.path()).pocket_collection().unwrap().unwrap();
        assert_eq!((saved.id, saved.name.as_str()), (7, "Pocket games"));
        let count = english().fill(
            Key::CollectionGames,
            &[("collection", "Pocket games"), ("count", "1")],
        );
        assert_logged(&pocket_sync.lines, &count);
    }

    #[test]
    fn settings_lead_to_sync_settings_and_server_settings_and_back_leads_out() {
        let root = signed_in_card();
        assert_eq!(in_settings(&root, &[]).0, ui::settings(&english()));
        assert_eq!(in_sync_settings(&root, &[]).0, sync_settings());
        assert_eq!(in_games(&root, &[]).0, games());
        assert_eq!(
            in_server_settings(&root, &[]).0,
            server_settings_with("Analogue Pocket")
        );
        assert_eq!(in_games(&root, &["Back"]).0, sync_settings());
        assert_eq!(
            in_sync_settings(&root, &["Back"]).0,
            ui::settings(&english())
        );
        assert_eq!(
            in_server_settings(&root, &["Back"]).0,
            ui::settings(&english())
        );
        assert_eq!(in_settings(&root, &["Back"]).0, ui::menu(&english()));
    }

    #[test]
    fn a_setting_is_asked_with_its_value_then_saved_keeping_the_rest_of_server_json() {
        let root = signed_in_card();
        let (asked, _) = in_sync_settings(&root, &["BIOS files"]);
        assert_eq!(asked, ui::setting(&english(), Setting::BiosFiles, true));
        let (question, pocket_sync) = in_sync_settings(&root, &["BIOS files", "Skip them"]);
        assert_eq!(question, sync_settings());
        let saved = english().fill(
            Key::SettingSaved,
            &[("setting", "BIOS files"), ("state", "skipped")],
        );
        assert_eq!(pocket_sync.lines.last(), Some(&saved));
        let card = Card::new(root.path());
        assert_eq!(card.setting(Setting::BiosFiles), Ok(false));
        // Saves, left out of `server.json`, are synced as usual.
        assert_eq!(card.setting(Setting::Saves), Ok(true));
        assert_eq!(card.sign_in(), Ok(Some(card_sign_in())));
        assert_eq!(card.server_host(), Ok(Some(HOST.into())));
        // Each button sets its value rather than flipping it, so Copy them is how it's undone.
        let (question, _) = in_sync_settings(&root, &["BIOS files", "Copy them"]);
        assert_eq!(question, sync_settings());
        assert_eq!(card.setting(Setting::BiosFiles), Ok(true));
    }

    #[test]
    fn how_to_back_up_system_saves_is_asked_with_its_value_then_saved() {
        let root = signed_in_card();
        let card = Card::new(root.path());
        let (asked, _) = in_sync_settings(&root, &["System saves"]);
        let overwrite = SystemSavesSetting::Overwrite;
        assert_eq!(asked, ui::system_saves(&english(), overwrite));

        let server = test_json::file(&root, "server.json");
        let before = test_json::read(&server);
        for answer in ["Write to a single backup", "Back"] {
            let (question, _) = in_sync_settings(&root, &["System saves", answer]);
            assert_eq!(question, sync_settings());
            assert_eq!(test_json::read(&server), before);
        }

        for (label, setting) in [
            (
                "Create new backup every time",
                SystemSavesSetting::CreateNew,
            ),
            ("Do not back up", SystemSavesSetting::Off),
            ("Write to a single backup", overwrite),
        ] {
            let (question, pocket_sync) = in_sync_settings(&root, &["System saves", label]);
            assert_eq!(question, sync_settings());
            let saved = format!("✅ System saves: now set to \"{label}\".");
            assert_eq!(pocket_sync.lines.last().unwrap(), &saved);
            assert_eq!(card.system_saves_setting(), Ok(setting));
            assert_eq!(card.sign_in(), Ok(Some(card_sign_in())));
        }
    }

    #[test]
    fn whose_memories_to_back_up_is_asked_with_its_value_then_saved() {
        let root = signed_in_card();
        let card = Card::new(root.path());
        let (asked, _) = in_sync_settings(&root, &["Memories"]);
        assert_eq!(asked, ui::memories(&english(), MemoriesSetting::Off));

        let server = test_json::file(&root, "server.json");
        let before = test_json::read(&server);
        let answers = [&["Memories", "Don't back up"], &["Memories", "Back"]];
        for answers in answers {
            assert_eq!(in_sync_settings(&root, answers).0, sync_settings());
            assert_eq!(test_json::read(&server), before);
        }

        let (question, pocket_sync) = in_sync_settings(&root, &["Memories", "Back up everything"]);
        assert_eq!(question, sync_settings());
        let saved = "✅ Memories: now everything backed up.";
        assert_eq!(pocket_sync.lines.last().unwrap(), saved);
        assert_eq!(card.memories_setting(), Ok(MemoriesSetting::Everything));
        assert_eq!(card.sign_in(), Ok(Some(card_sign_in())));
    }

    #[test]
    fn choosing_the_value_a_setting_already_has_changes_nothing() {
        let root = signed_in_card();
        let server = test_json::file(&root, "server.json");
        let before = test_json::read(&server);
        let (question, pocket_sync) = in_sync_settings(&root, &["BIOS files", "Copy them"]);
        assert_eq!(question, sync_settings());
        // Left out, it keeps following its usual value.
        assert_eq!(test_json::read(&server), before);
        let saved = |line: &String| line.starts_with("BIOS files: now");
        assert!(
            !pocket_sync.lines.iter().any(saved),
            "{:#?}",
            pocket_sync.lines
        );
    }

    #[test]
    fn a_game_in_a_zip_romm_didnt_list_points_to_the_settings_button_that_looks_inside() {
        let tetris = Game {
            id: 12,
            name: Some("Tetris".into()),
            system: "gb".into(),
            is_physical: false,
            missing_from_fs: false,
            platform_id: None,
            platform_fs_slug: None,
            fs_name: None,
            has_multiple_files: false,
            files: vec![],
        };
        let line = skip_line(&english(), &tetris, &Skip::ZipNotListed);
        let advice =
            "choose Sync settings, Games, Zips RomM didn't list, then Look inside, in Settings.";
        assert!(line.ends_with(advice), "{line}");
    }

    #[test]
    fn a_skipped_neo_geo_game_says_why_and_names_its_folder() {
        let clone = Game {
            id: 7,
            name: Some("Super Baseball 2020".into()),
            system: "neogeoaes".into(),
            is_physical: false,
            missing_from_fs: false,
            platform_id: None,
            platform_fs_slug: None,
            fs_name: Some("2020bba".into()),
            has_multiple_files: true,
            files: vec![],
        };
        for (skip, why) in [
            (
                Skip::NoNeoGeoCore,
                "Neo Geo games need the Mazamars312.NeoGeo core, which isn't on this Pocket.",
            ),
            (
                Skip::NeoGeoCoreUnread,
                "the Neo Geo core's files on the card can't be read.",
            ),
            (
                Skip::NotDarksoft,
                "it isn't in Darksoft's format, a folder or zip of files such as prom and crom0, the \
                 only one the Neo Geo core takes.",
            ),
            (
                Skip::NoInstanceJson("2020bba".into()),
                "the Neo Geo core has no instance JSON for 2020bba.",
            ),
            (
                Skip::SetLacksFiles(vec!["prom".into(), "crom0".into()]),
                "it has no prom, crom0, which the Neo Geo core needs.",
            ),
        ] {
            assert_eq!(
                skip_line(&english(), &clone, &skip),
                format!("⏭️ Super Baseball 2020 (2020bba): skipped, {why}")
            );
        }
    }

    #[test]
    fn each_rejected_instance_json_is_logged_and_the_others_are_used() {
        let root = card::test_card();
        std::fs::create_dir(root.path().join("Cores/Mazamars312.NeoGeo")).unwrap();
        let write = |file: &str, text: &str| {
            let folder = root.path().join("Assets/ng/Mazamars312.NeoGeo");
            test_json::write_text(&folder.join(file), text);
        };
        let instance = |folder: &str, slots: &str| {
            format!(r#"{{"instance": {{"data_path": "{folder}", "data_slots": [{slots}]}}}}"#)
        };
        let prom = r#"{"id": 4, "filename": "prom"}"#;
        write("Broken.json", "{");
        write("Climbs.json", &instance("../common", prom));
        write("Empty.json", &instance("mslug", ""));
        write("Metal Slug 2.json", &instance("mslug2", prom));
        let mut pocket_sync = FakePocketSync::default();
        let card = Card::new(root.path());
        let found = neo_geo_instance_jsons(&card, &english(), &mut pocket_sync).unwrap();
        assert!(found.for_folder("mslug2").is_some());
        let at = "⏭️ Assets/ng/Mazamars312.NeoGeo";
        assert_eq!(
            pocket_sync.lines,
            [
                format!(
                    "{at}/Broken.json on the card can't be read: the file ends early, at line 1, \
                     column 1. RomM Sync skips that instance JSON."
                ),
                format!(
                    "{at}/Climbs.json on the card names \"../common\", which isn't a file or \
                     folder name the card can hold, so RomM Sync skips that instance JSON."
                ),
                format!(
                    "{at}/Empty.json on the card lists no files, so RomM Sync skips that \
                     instance JSON."
                ),
            ]
        );
    }

    const MSLUG2: &str = "Assets/ng/common/mslug2";
    /// Metal Slug 2's files, as small as RomM's listing says, each with its RomM file ID.
    const MSLUG2_FILES: [(&str, u64, &[u8]); 2] =
        [("prom", 71, b"the program"), ("crom0", 72, b"the sprites")];

    /// A signed-in card with the Neo Geo core, whose one instance JSON loads `MSLUG2_FILES`.
    fn card_with_neo_geo() -> TempDir {
        let root = signed_in_card();
        fs::create_dir_all(root.path().join("Cores/Mazamars312.NeoGeo")).unwrap();
        put_instance_json(&root, "mslug2", &["prom", "crom0"]);
        root
    }

    /// Writes the Neo Geo core's instance JSON loading `files` from the folder `folder`.
    fn put_instance_json(root: &TempDir, folder: &str, files: &[&str]) {
        let slots: Vec<_> = files
            .iter()
            .map(|name| json!({"id": 4, "filename": name}))
            .collect();
        let instance = json!({"instance": {"data_path": folder, "data_slots": slots}});
        let file = format!("Assets/ng/Mazamars312.NeoGeo/{folder}.json");
        test_json::write(&root.path().join(file), &instance);
    }

    /// RomM with `games` in the Pocket collection.
    fn romm_with_games(games: &extism_pdk::json::Value) -> FakePocketSync {
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        let games = json!({"items": games}).to_string();
        pocket_sync.respond("GET", GAMES, 200, games);
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        // Metal Slug 2 has no save: neither its prom nor its zip has a channel.
        no_channels_on(&mut pocket_sync, 71);
        no_channels_on(&mut pocket_sync, 74);
        pocket_sync
    }

    /// RomM with Metal Slug 2, a Darksoft set, in the Pocket collection. Its `fpga` isn't one the
    /// core loads. The test adds its downloads.
    fn romm_listing_metal_slug() -> FakePocketSync {
        romm_listing_metal_slug_as("mslug2", &MSLUG2_FILES)
    }

    /// `romm_listing_metal_slug`, its folder being `folder` and holding `files`, and `fpga`.
    fn romm_listing_metal_slug_as(folder: &str, files: &[(&str, u64, &[u8])]) -> FakePocketSync {
        let fpga: (&str, u64, &[u8]) = ("fpga", 73, b"for the Darksoft cartridge");
        let files: Vec<_> = files
            .iter()
            .chain([&fpga])
            .map(|(name, id, bytes)| {
                json!({"id": id, "file_name": name, "file_size_bytes": bytes.len(),
                "md5_hash": crate::hash::md5(bytes), "category": "game", "is_top_level": true,
                "archive_members": null})
            })
            .collect();
        romm_with_games(
            &json!([{"id": 40, "name": "Metal Slug 2", "platform_slug": "neogeoaes",
            "platform_id": 42, "platform_fs_slug": "neogeomvs",
            "is_physical": false, "missing_from_fs": false, "fs_name": folder,
            "has_multiple_files": true, "files": files}]),
        )
    }

    /// Has RomM send `bytes` as Metal Slug 2's file `name`.
    fn send_metal_slug_file(pocket_sync: &mut FakePocketSync, name: &str, bytes: &[u8]) {
        let (_, id, _) = MSLUG2_FILES
            .into_iter()
            .find(|file| file.0 == name)
            .unwrap();
        let url = format!("https://romm.example.com/api/roms/40/content/{name}?file_ids={id}");
        pocket_sync.respond("GET", &url, 206, bytes);
    }

    /// `romm_listing_metal_slug`, sending each of its files.
    fn romm_with_metal_slug() -> FakePocketSync {
        let mut pocket_sync = romm_listing_metal_slug();
        for (name, _, bytes) in MSLUG2_FILES {
            send_metal_slug_file(&mut pocket_sync, name, bytes);
        }
        pocket_sync
    }

    /// Answers `answers` after Connect, and checks they end at the menu.
    fn ends_at_menu(root: &TempDir, pocket_sync: &mut FakePocketSync, answers: &[&str]) {
        let answers = [&["Connect"], answers].concat();
        let question = play(root, pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
    }

    /// A card with Metal Slug 2 copied to it.
    fn card_with_metal_slug() -> TempDir {
        let root = card_with_neo_geo();
        ends_at_menu(&root, &mut romm_with_metal_slug(), &["Sync now"]);
        root
    }

    /// The names of the files in Metal Slug 2's folder on the card at `root`; `None` without it.
    fn metal_slug_folder(root: &TempDir) -> Option<Vec<String>> {
        let entries = fs::read_dir(root.path().join(MSLUG2)).ok()?;
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.collect();
        names.sort();
        Some(names)
    }

    /// The manifest's record of Metal Slug 2 on the card at `root`, null without one.
    fn metal_slug_record(root: &TempDir) -> extism_pdk::json::Value {
        test_json::read(&manifest_file(root, ""))["games"]["40"].clone()
    }

    #[test]
    fn sync_now_copies_the_files_of_a_neo_geo_game_its_core_loads() {
        let root = card_with_neo_geo();
        let mut pocket_sync = romm_with_metal_slug();
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root).unwrap(), ["crom0", "prom"]);
        for (name, _, bytes) in MSLUG2_FILES {
            let file = root.path().join(MSLUG2).join(name);
            assert_eq!(fs::read(file).unwrap(), bytes);
        }
        let line = "Copying Metal Slug 2 (mslug2) to Assets/ng/common/mslug2…";
        assert_logged(&pocket_sync.lines, &done(line.into()));
        let record = metal_slug_record(&root);
        assert_eq!(record["platform"], "ng");
        assert_eq!(record["files"].as_array().unwrap().len(), 2);
        assert_eq!(record["files"][1]["path"], format!("{MSLUG2}/crom0"));
        assert_eq!(record["files"][1]["romm_file_id"], 72);
        // On the Pocket now, so the next sync downloads nothing.
        ends_at_menu(&root, &mut romm_listing_metal_slug(), &["Sync now"]);
        assert_eq!(metal_slug_record(&root), record);
    }

    #[test]
    fn a_neo_geo_games_deleted_file_is_copied_again_without_the_others() {
        let root = card_with_metal_slug();
        let before = metal_slug_record(&root);
        fs::remove_file(root.path().join(MSLUG2).join("crom0")).unwrap();
        let mut pocket_sync = romm_listing_metal_slug();
        send_metal_slug_file(&mut pocket_sync, "crom0", b"the sprites");
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root).unwrap(), ["crom0", "prom"]);
        assert_eq!(metal_slug_record(&root), before);
        let line = "Files of Metal Slug 2 (mslug2) were deleted from the Pocket, so they're \
                    copied again: crom0.";
        assert_logged(&pocket_sync.lines, line);
    }

    #[test]
    fn a_neo_geo_game_with_a_bad_download_leaves_nothing_on_the_card() {
        let root = card_with_neo_geo();
        let mut pocket_sync = romm_listing_metal_slug();
        send_metal_slug_file(&mut pocket_sync, "prom", b"the program");
        send_metal_slug_file(&mut pocket_sync, "crom0", b"the SPRITES");
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root), None);
        assert!(metal_slug_record(&root).is_null());
    }

    #[test]
    fn a_neo_geo_file_that_cant_be_written_takes_back_those_written_before_it() {
        let root = card_with_neo_geo();
        // A folder where the second file's part goes stops it being written.
        let blocked = root.path().join(MSLUG2).join("crom0.romm-sync.part/kept");
        fs::create_dir_all(blocked).unwrap();
        let mut pocket_sync = romm_with_metal_slug();
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        let left = metal_slug_folder(&root).unwrap();
        assert_eq!(left, ["crom0.romm-sync.part"], "{:#?}", pocket_sync.lines);
        assert!(metal_slug_record(&root).is_null());
    }

    #[test]
    fn a_neo_geo_game_with_a_file_in_the_way_is_skipped_whole() {
        let root = card_with_neo_geo();
        put_file(&root, &format!("{MSLUG2}/crom0"), b"the user's");
        let mut pocket_sync = romm_listing_metal_slug();
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let path = format!("{MSLUG2}/crom0");
        let values = [("game", "Metal Slug 2 (mslug2)"), ("path", path.as_str())];
        assert_logged(&pocket_sync.lines, &english().fill(Key::InTheWay, &values));
        assert_eq!(metal_slug_folder(&root).unwrap(), ["crom0"]);
        assert_eq!(fs::read(root.path().join(path)).unwrap(), b"the user's");
    }

    #[test]
    fn a_neo_geo_folder_already_there_with_other_files_doesnt_stop_the_game() {
        let root = card_with_neo_geo();
        put_file(&root, &format!("{MSLUG2}/notes.txt"), b"notes");
        ends_at_menu(&root, &mut romm_with_metal_slug(), &["Sync now"]);
        let all = ["crom0", "notes.txt", "prom"];
        assert_eq!(metal_slug_folder(&root).unwrap(), all);
    }

    #[test]
    fn a_neo_geo_game_taken_out_of_the_collection_goes_with_its_empty_folder() {
        for (kept, left) in [(false, None), (true, Some(vec!["notes.txt".to_string()]))] {
            let root = card_with_metal_slug();
            if kept {
                put_file(&root, &format!("{MSLUG2}/notes.txt"), b"notes");
            }
            let mut pocket_sync = romm_with_games(&json!([]));
            ends_at_menu(&root, &mut pocket_sync, &["Sync now", "Sync"]);
            assert_eq!(metal_slug_folder(&root), left);
            assert!(root.path().join("Assets/ng/common").is_dir());
            assert!(metal_slug_record(&root).is_null());
        }
    }

    #[test]
    fn a_neo_geo_game_stays_when_its_core_is_gone() {
        let root = card_with_metal_slug();
        let before = metal_slug_record(&root);
        fs::remove_dir(root.path().join("Cores/Mazamars312.NeoGeo")).unwrap();
        fs::remove_file(root.path().join(MSLUG2).join("crom0")).unwrap();
        let mut pocket_sync = romm_listing_metal_slug();
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root).unwrap(), ["prom"]);
        assert_eq!(metal_slug_record(&root), before);
        let game = ("game", "Metal Slug 2 (mslug2)");
        let core = ("core", NEO_GEO_CORE);
        let line = english().fill(Key::NoNeoGeoCore, &[game, core]);
        assert_logged(&pocket_sync.lines, &line);
    }

    /// Metal Slug 2's files with a new `crom0`.
    const NEW_SPRITES: [(&str, u64, &[u8]); 2] = [
        ("prom", 71, b"the program"),
        ("crom0", 72, b"better sprites"),
    ];

    /// What's in Metal Slug 2's file `name` on the card at `root`.
    fn metal_slug_file(root: &TempDir, name: &str) -> String {
        fs::read_to_string(root.path().join(MSLUG2).join(name)).unwrap()
    }

    #[test]
    fn a_neo_geo_games_file_changed_in_romm_is_copied_over_the_old_one() {
        let root = card_with_metal_slug();
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2", &NEW_SPRITES);
        send_metal_slug_file(&mut pocket_sync, "crom0", b"better sprites");
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_file(&root, "crom0"), "better sprites");
        assert_eq!(metal_slug_file(&root, "prom"), "the program");
        let md5 = crate::hash::md5(b"better sprites");
        let record = metal_slug_record(&root);
        assert_eq!(record["files"][1]["romm_file_md5"], md5);
        let line = "Metal Slug 2 (mslug2): RomM's files changed, so these are copied to \
                    Assets/ng/common/mslug2: crom0…";
        assert_logged(&pocket_sync.lines, &done(line.into()));
        // RomM's files now, so the next sync downloads nothing.
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2", &NEW_SPRITES);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_record(&root), record);
    }

    #[test]
    fn a_file_the_neo_geo_core_loads_now_is_copied_and_one_it_no_longer_loads_stays() {
        let root = card_with_metal_slug();
        put_instance_json(&root, "mslug2", &["prom", "fpga"]);
        let mut pocket_sync = romm_listing_metal_slug();
        let url = "https://romm.example.com/api/roms/40/content/fpga?file_ids=73";
        pocket_sync.respond("GET", url, 206, "for the Darksoft cartridge");
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let all = ["crom0", "fpga", "prom"];
        assert_eq!(metal_slug_folder(&root).unwrap(), all);
        let record = metal_slug_record(&root);
        assert_eq!(record["files"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn a_neo_geo_update_that_fails_partway_records_the_files_it_replaced() {
        let root = card_with_metal_slug();
        let both: [(&str, u64, &[u8]); 2] = [
            ("prom", 71, b"new program"),
            ("crom0", 72, b"better sprites"),
        ];
        // A folder where the second file's part goes stops it being written.
        let blocked = root.path().join(MSLUG2).join("crom0.romm-sync.part/kept");
        fs::create_dir_all(&blocked).unwrap();
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2", &both);
        for (name, _, bytes) in both {
            send_metal_slug_file(&mut pocket_sync, name, bytes);
        }
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(metal_slug_file(&root, "prom"), "new program");
        assert_eq!(metal_slug_file(&root, "crom0"), "the sprites");
        // The next sync copies only the rest.
        fs::remove_dir_all(blocked.parent().unwrap()).unwrap();
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2", &both);
        send_metal_slug_file(&mut pocket_sync, "crom0", b"better sprites");
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_file(&root, "crom0"), "better sprites");
    }

    #[test]
    fn a_neo_geo_game_whose_folder_romm_renamed_moves_without_a_download() {
        let root = card_with_metal_slug();
        put_instance_json(&root, "mslug2a", &["prom", "crom0"]);
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root), None);
        let moved = "Assets/ng/common/mslug2a";
        for (name, _, bytes) in MSLUG2_FILES {
            assert_eq!(fs::read(root.path().join(moved).join(name)).unwrap(), bytes);
        }
        let record = metal_slug_record(&root);
        assert_eq!(record["name"], "Metal Slug 2 (mslug2a)");
        assert_eq!(record["files"][0]["path"], format!("{moved}/prom"));
        assert_eq!(record["files"][1]["path"], format!("{moved}/crom0"));
        let line = "Moving Metal Slug 2 (mslug2a) to Assets/ng/common/mslug2a, its folder's new \
                    name in RomM…";
        assert_logged(&pocket_sync.lines, &done(line.into()));
    }

    #[test]
    fn a_neo_geo_game_moving_never_claims_a_file_of_the_users_in_its_new_folder() {
        let root = card_with_metal_slug();
        // crom0 is gone from the card, and the core doesn't load it from the new folder, where the
        // user has a file with its name.
        fs::remove_file(root.path().join(MSLUG2).join("crom0")).unwrap();
        put_instance_json(&root, "mslug2a", &["prom"]);
        let users = "Assets/ng/common/mslug2a/crom0";
        put_file(&root, users, b"the user's");
        // Sync now can't tell it from one a stopped sync moved. Repair can.
        let before = metal_slug_record(&root)["files"].clone();
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_record(&root)["files"], before);
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        repair_neo_geo(&root, &mut pocket_sync);
        let files = metal_slug_record(&root)["files"].clone();
        assert_eq!(files.as_array().unwrap().len(), 1);
        assert_eq!(files[0]["path"], "Assets/ng/common/mslug2a/prom");
        // Removing the game leaves it.
        ends_at_menu(
            &root,
            &mut romm_with_games(&json!([])),
            &["Sync now", "Sync"],
        );
        assert_eq!(fs::read(root.path().join(users)).unwrap(), b"the user's");
    }

    #[test]
    fn a_neo_geo_game_moved_by_a_stopped_sync_isnt_downloaded_again() {
        let root = card_with_metal_slug();
        let before = metal_slug_record(&root)["files"].clone();
        put_instance_json(&root, "mslug2a", &["prom", "crom0"]);
        // Moved, but the sync stopped before recording it.
        let moved = root.path().join("Assets/ng/common/mslug2a");
        fs::rename(root.path().join(MSLUG2), &moved).unwrap();
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root), None);
        assert_eq!(metal_slug_record(&root)["files"], before);
        let path = ("path", "Assets/ng/common/mslug2a/prom");
        let values = [("game", "Metal Slug 2 (mslug2a)"), path];
        assert_logged(&pocket_sync.lines, &english().fill(Key::InTheWay, &values));
        // With no file in either folder, it's copied to the new one.
        fs::remove_dir_all(&moved).unwrap();
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        for (name, _, bytes) in MSLUG2_FILES {
            send_metal_slug_file(&mut pocket_sync, name, bytes);
        }
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let files = metal_slug_record(&root)["files"].clone();
        assert_eq!(files.as_array().unwrap().len(), 2);
        assert_eq!(files[0]["path"], "Assets/ng/common/mslug2a/prom");
    }

    #[test]
    fn a_neo_geo_game_stays_in_its_folder_when_something_is_in_the_new_one() {
        let root = card_with_metal_slug();
        let before = metal_slug_record(&root)["files"].clone();
        put_instance_json(&root, "mslug2a", &["prom", "crom0"]);
        let path = "Assets/ng/common/mslug2a/crom0";
        put_file(&root, path, b"the user's");
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root).unwrap(), ["crom0", "prom"]);
        assert_eq!(metal_slug_record(&root)["files"], before);
        assert_eq!(fs::read(root.path().join(path)).unwrap(), b"the user's");
        let values = [("game", "Metal Slug 2 (mslug2a)"), ("path", path)];
        let line = english().fill(Key::FolderRenameBlocked, &values);
        assert_logged(&pocket_sync.lines, &line);
    }

    /// Metal Slug 2's files zipped, in a folder, with a file the core doesn't load.
    fn metal_slug_zip(files: &[(&str, u64, &[u8])]) -> Vec<u8> {
        let named = |name: &str| format!("mslug2/{name}");
        let files: Vec<_> = files
            .iter()
            .map(|(name, _, bytes)| (named(name), *bytes))
            .collect();
        let mut files: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(name, bytes)| (name.as_str(), *bytes))
            .collect();
        files.push(("mslug2/readme.txt", b"hello"));
        transfer::test_zip(&files)
    }

    /// RomM with Metal Slug 2 as the zip `bytes`, whose contents it lists as `members`.
    fn romm_listing_zipped_metal_slug(
        bytes: &[u8],
        members: extism_pdk::json::Value,
    ) -> FakePocketSync {
        // RomM's hash for a zip is over the files inside, so it's never the zip's own.
        let file = json!({"id": 74, "file_name": "mslug2.zip", "file_size_bytes": bytes.len(),
            "md5_hash": crate::hash::md5(&[bytes, b"inside"].concat()), "category": "game",
            "is_top_level": true, "archive_members": members});
        romm_with_games(
            &json!([{"id": 40, "name": "Metal Slug 2", "platform_slug": "neogeoaes",
            "platform_id": 42, "platform_fs_slug": "neogeomvs",
            "is_physical": false, "missing_from_fs": false, "fs_name": "mslug2.zip",
            "has_multiple_files": false, "files": [file]}]),
        )
    }

    /// RomM's listing of `metal_slug_zip`.
    fn metal_slug_members(files: &[(&str, u64, &[u8])]) -> extism_pdk::json::Value {
        let members = files.iter().map(|(name, _, bytes)| {
            json!({"name": format!("mslug2/{name}"), "size": bytes.len(),
                "md5_hash": crate::hash::md5(bytes)})
        });
        members.collect::<Vec<_>>().into()
    }

    const MSLUG2_ZIP_URL: &str =
        "https://romm.example.com/api/roms/40/content/mslug2.zip?file_ids=74";

    #[test]
    fn a_zipped_neo_geo_game_is_downloaded_once_updated_and_repaired() {
        let root = card_with_neo_geo();
        let (zip, members) = (
            metal_slug_zip(&MSLUG2_FILES),
            metal_slug_members(&MSLUG2_FILES),
        );
        let mut pocket_sync = romm_listing_zipped_metal_slug(&zip, members.clone());
        pocket_sync.respond("GET", MSLUG2_ZIP_URL, 206, zip.as_slice());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(times_sent(&pocket_sync, MSLUG2_ZIP_URL), 1);
        assert_eq!(metal_slug_folder(&root).unwrap(), ["crom0", "prom"]);
        assert_eq!(metal_slug_file(&root, "crom0"), "the sprites");
        let line = "Copying Metal Slug 2 (mslug2.zip) to Assets/ng/common/mslug2, unzipped from mslug2.zip…";
        assert_logged(&pocket_sync.lines, &done(line.into()));
        let record = metal_slug_record(&root);
        assert_eq!(record["files"][0]["source"], "zip-member");
        assert_eq!(record["files"][0]["romm_file_id"], 74);
        // On the Pocket now, so nothing is downloaded.
        let mut pocket_sync = romm_listing_zipped_metal_slug(&zip, members.clone());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_record(&root), record);
        // Repair records what's identical to the files RomM listed, without downloading.
        forget_games(&root);
        let mut pocket_sync = romm_listing_zipped_metal_slug(&zip, members);
        repair_neo_geo(&root, &mut pocket_sync);
        assert_eq!(metal_slug_record(&root)["files"], record["files"]);
        let (zip, members) = (
            metal_slug_zip(&NEW_SPRITES),
            metal_slug_members(&NEW_SPRITES),
        );
        let mut pocket_sync = romm_listing_zipped_metal_slug(&zip, members);
        pocket_sync.respond("GET", MSLUG2_ZIP_URL, 206, zip.as_slice());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_file(&root, "crom0"), "better sprites");
        // prom didn't change, so it isn't copied again.
        let values = [
            ("game", "Metal Slug 2 (mslug2.zip)"),
            ("path", MSLUG2),
            ("files", "crom0"),
        ];
        let line = done(english().fill(Key::UpdatingFiles, &values));
        assert_logged(&pocket_sync.lines, &line);
    }

    #[test]
    fn a_neo_geo_zip_whose_other_files_changed_isnt_downloaded_again() {
        let root = card_with_neo_geo();
        let (mut zip, members) = (
            metal_slug_zip(&MSLUG2_FILES),
            metal_slug_members(&MSLUG2_FILES),
        );
        let mut pocket_sync = romm_listing_zipped_metal_slug(&zip, members.clone());
        pocket_sync.respond("GET", MSLUG2_ZIP_URL, 206, zip.as_slice());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        // Another size and hash, as with a new readme: a download fails the test.
        zip.push(0);
        let mut pocket_sync = romm_listing_zipped_metal_slug(&zip, members.clone());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        repair_neo_geo(&root, &mut romm_listing_zipped_metal_slug(&zip, members));
        // Nor when RomM has the same files as a folder.
        ends_at_menu(&root, &mut romm_listing_metal_slug(), &["Sync now"]);
        // The record follows, so its save goes to the file RomM has now.
        let record = metal_slug_record(&root);
        assert_eq!(record["files"][0]["romm_file_id"], 71);
        assert_eq!(record["files"][0]["source"], "file");
    }

    #[test]
    fn a_neo_geo_zip_romm_didnt_list_is_looked_inside_when_set() {
        let root = card_with_neo_geo();
        let zip = metal_slug_zip(&MSLUG2_FILES);
        let mut pocket_sync = romm_listing_zipped_metal_slug(&zip, json!(null));
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root), None);
        look_inside_unlisted_zips(&root);
        // One without a file the core loads leaves the card as it was, and the log names the file.
        let lacking = metal_slug_zip(&MSLUG2_FILES[..1]);
        let mut pocket_sync = romm_listing_zipped_metal_slug(&lacking, json!(null));
        pocket_sync.respond("GET", MSLUG2_ZIP_URL, 206, lacking.as_slice());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root), None);
        let reason = english().fill(Key::NotInZip, &[("file", "crom0")]);
        let values = [
            ("game", "Metal Slug 2 (mslug2.zip)"),
            ("reason", reason.as_str()),
        ];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::GameNotCopied, &values),
        );
        // Nor is a MAME zip copied.
        let mame = metal_slug_zip(&[("241-p1.p1", 0, b"MAME's program")]);
        let mut pocket_sync = romm_listing_zipped_metal_slug(&mame, json!(null));
        pocket_sync.respond("GET", MSLUG2_ZIP_URL, 206, mame.as_slice());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root), None);
        let strings = english();
        let reason = ("reason", strings.get(Key::ZipNotDarksoft));
        let values = [("game", "Metal Slug 2 (mslug2.zip)"), reason];
        assert_logged(
            &pocket_sync.lines,
            &strings.fill(Key::GameNotCopied, &values),
        );
        let mut pocket_sync = romm_listing_zipped_metal_slug(&zip, json!(null));
        pocket_sync.respond("GET", MSLUG2_ZIP_URL, 206, zip.as_slice());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_folder(&root).unwrap(), ["crom0", "prom"]);
    }

    /// How many times `url` was requested.
    fn times_sent(pocket_sync: &FakePocketSync, url: &str) -> usize {
        pocket_sync
            .sent
            .iter()
            .filter(|sent| sent.url == url)
            .count()
    }

    /// Where the core keeps Metal Slug 2's save, named after its instance JSON, which tests name
    /// after its folder.
    const MSLUG2_SAVE: &str = "Saves/ng/Mazamars312.NeoGeo/mslug2.sav";

    /// Has RomM take a push of save `contents` as snapshot 1004, and gives the push's manifest from
    /// a sync of the card at `root`.
    fn pushed_neo_geo_save(
        root: &TempDir,
        pocket_sync: &mut FakePocketSync,
        contents: &[u8],
    ) -> extism_pdk::json::Value {
        let answer = snapshot_json(1004, Some(&crate::hash::md5(contents)));
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer.to_string());
        ends_at_menu(root, pocket_sync, &["Sync now"]);
        let mut sent = pocket_sync.sent.iter();
        let push = sent.find(|sent| sent.url == SNAPSHOTS);
        let push = push.unwrap_or_else(|| panic!("nothing pushed: {:#?}", pocket_sync.lines));
        extism_pdk::json::from_slice(&push.form_part("manifest")).unwrap()
    }

    /// Where Neo Geo's core keeps its system save.
    const NEO_GEO_SYSTEM_SAVE: &str = "Saves/ng/common/backup.bak";

    const ROMM_MEMORY_CARDS: &str = "https://romm.example.com/api/memory-cards";

    /// Has RomM take a RomM memory card for the Pocket with the card at `root`, which has none yet,
    /// as 7.
    fn take_romm_memory_card(root: &TempDir, pocket_sync: &mut FakePocketSync) {
        let label = snapshots::pocket_label(Card::new(root.path()).pocket_id().unwrap());
        let listed = format!("{ROMM_MEMORY_CARDS}?emulator={label}");
        pocket_sync.respond("GET", &listed, 200, "[]");
        let made = crate::romm::memory_cards::test_memory_card_json(7, "new").to_string();
        pocket_sync.respond("POST", ROMM_MEMORY_CARDS, 200, made);
        pocket_sync.respond(
            "POST",
            &format!("{ROMM_MEMORY_CARDS}/7/versions"),
            200,
            "{}",
        );
    }

    /// The summary's lines about system saves, with `uploaded` of them backed up.
    fn system_saves_summary(uploaded: usize) -> String {
        format!(
            "System saves:\n    \
             Backed up to RomM: {uploaded}\n    \
             Already in RomM: 0\n    \
             Not backed up: 0"
        )
    }

    #[test]
    fn neo_geos_system_save_goes_to_a_romm_memory_card_on_its_games_system() {
        let root = card_with_metal_slug();
        // It's a save of its own: one for each game can be off.
        skip_saves(&root);
        test_json::write_text(&root.path().join(NEO_GEO_SYSTEM_SAVE), "scores");
        let mut pocket_sync = romm_listing_metal_slug();
        take_romm_memory_card(&root, &mut pocket_sync);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let mut sent = pocket_sync.sent.iter();
        let made = sent.find(|sent| sent.method == "POST" && sent.url == ROMM_MEMORY_CARDS);
        let made = made.expect("a RomM memory card is made").json();
        assert_eq!(made["name"], "Mazamars312.NeoGeo");
        assert_eq!(made["platform_id"], 42);
        assert_eq!(times_sent(&pocket_sync, SNAPSHOTS), 0);
        assert_logged(
            &pocket_sync.lines,
            "Backing up Neo Geo's system save to RomM… ✅",
        );
        assert_logged(&pocket_sync.lines, &system_saves_summary(1));
        let on_pocket = fs::read_to_string(root.path().join(NEO_GEO_SYSTEM_SAVE)).unwrap();
        assert_eq!(on_pocket, "scores");
    }

    #[test]
    fn a_systems_save_is_backed_up_before_its_last_game_is_removed() {
        let root = card_with_metal_slug();
        test_json::write_text(&root.path().join(NEO_GEO_SYSTEM_SAVE), "scores");
        let mut pocket_sync = romm_with_games(&json!([]));
        take_romm_memory_card(&root, &mut pocket_sync);
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question.name(), Some(ui::CONFIRM_SYNC));
        assert_logged(
            &pocket_sync.lines,
            "Backing up Neo Geo's system save to RomM… ✅",
        );
        // None of its games is in the collection to say which system it goes under.
        let mut sent = pocket_sync.sent.iter();
        let made = sent.find(|sent| sent.method == "POST" && sent.url == ROMM_MEMORY_CARDS);
        assert!(made.unwrap().json()["platform_id"].is_null());

        // Gone from the Pocket, the system isn't backed up any more.
        ends_at_menu(&root, &mut pocket_sync, &["Sync now", "Sync"]);
        let mut pocket_sync = romm_with_games(&json!([]));
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_logged(&pocket_sync.lines, &system_saves_summary(0));
    }

    #[test]
    fn a_system_whose_first_game_is_copied_waits_for_the_next_sync() {
        let root = card_with_neo_geo();
        test_json::write_text(&root.path().join(NEO_GEO_SYSTEM_SAVE), "scores");
        let mut pocket_sync = romm_with_metal_slug();
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_logged(&pocket_sync.lines, &system_saves_summary(0));
    }

    #[test]
    fn system_saves_turned_off_are_left_out_of_a_sync_and_its_summary() {
        let root = card_with_metal_slug();
        test_json::write_text(&root.path().join(NEO_GEO_SYSTEM_SAVE), "scores");
        Card::new(root.path())
            .save_system_saves_setting(SystemSavesSetting::Off)
            .unwrap();
        let mut pocket_sync = romm_listing_metal_slug();
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert!(!pocket_sync.lines.contains(&"System saves:".to_string()));
    }

    #[test]
    fn a_neo_geo_games_save_goes_to_its_programs_channel_naming_the_core() {
        let root = card_with_metal_slug();
        test_json::write_text(&root.path().join(MSLUG2_SAVE), "memory card");
        // Every game's system save, which isn't one game's.
        let system_save = root.path().join(NEO_GEO_SYSTEM_SAVE);
        test_json::write_text(&system_save, "scores");
        Card::new(root.path())
            .save_system_saves_setting(SystemSavesSetting::Off)
            .unwrap();
        let mut pocket_sync = romm_listing_metal_slug();
        let manifest = pushed_neo_geo_save(&root, &mut pocket_sync, b"memory card");
        assert_eq!(manifest["rom_file_id"], 71);
        assert_eq!(manifest["emulator"], "analogue-pocket");
        assert_eq!(manifest["core"], "Mazamars312.NeoGeo");
        assert_eq!(times_sent(&pocket_sync, SNAPSHOTS), 1);
        let record = metal_slug_record(&root);
        assert_eq!(record["save"]["path"], MSLUG2_SAVE);
        assert_eq!(record["save"]["romm_file_id"], 71);
        assert_eq!(fs::read_to_string(system_save).unwrap(), "scores");
    }

    #[test]
    fn a_neo_geo_games_last_save_sync_needs_no_core() {
        let root = card_with_metal_slug();
        test_json::write_text(&root.path().join(MSLUG2_SAVE), "memory card");
        fs::remove_dir_all(root.path().join("Cores/Mazamars312.NeoGeo")).unwrap();
        let mut pocket_sync = romm_with_games(&json!([]));
        let answer = snapshot_json(1004, Some(&crate::hash::md5(b"memory card")));
        pocket_sync.respond("POST", SNAPSHOTS, 201, answer.to_string());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now", "Sync"]);
        assert_eq!(times_sent(&pocket_sync, SNAPSHOTS), 1);
        assert!(metal_slug_record(&root).is_null());
        assert!(root.path().join(MSLUG2_SAVE).exists());
    }

    #[test]
    fn a_neo_geo_save_follows_its_game_to_the_new_folders_instance_json() {
        let root = card_with_metal_slug();
        test_json::write_text(&root.path().join(MSLUG2_SAVE), "memory card");
        pushed_neo_geo_save(&root, &mut romm_listing_metal_slug(), b"memory card");
        put_instance_json(&root, "mslug2a", &["prom", "crom0"]);
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        let current = snapshot_json(1004, Some(&crate::hash::md5(b"memory card")));
        let channel = json!([tetris_channel(71, Some(current))]);
        pocket_sync.respond("GET", &recorded_channel_url(), 200, channel.to_string());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let new = "Saves/ng/Mazamars312.NeoGeo/mslug2a.sav";
        assert_eq!(
            fs::read_to_string(root.path().join(new)).unwrap(),
            "memory card"
        );
        assert!(!root.path().join(MSLUG2_SAVE).exists());
        assert_eq!(metal_slug_record(&root)["save"]["path"], new);
    }

    #[test]
    fn a_neo_geo_save_isnt_synced_when_romm_has_no_hash_of_its_program() {
        let root = card_with_neo_geo();
        let mut pocket_sync = romm_listing_metal_slug_unhashed();
        for (name, _, bytes) in MSLUG2_FILES {
            send_metal_slug_file(&mut pocket_sync, name, bytes);
        }
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_metal_slug_save_not_synced(&root);
        // Nor does it hold the game on the Pocket.
        let mut pocket_sync = romm_with_games(&json!([]));
        ends_at_menu(&root, &mut pocket_sync, &["Sync now", "Sync"]);
        assert!(metal_slug_record(&root).is_null());
    }

    #[test]
    fn a_neo_geo_save_isnt_synced_once_romm_loses_its_programs_hash() {
        let root = card_with_metal_slug();
        assert_metal_slug_save_not_synced(&root);
    }

    #[test]
    fn a_neo_geo_game_recorded_without_its_program_isnt_held_for_its_save() {
        let root = card_with_metal_slug();
        let file = manifest_file(&root, "");
        let mut manifest = test_json::read(&file);
        let files = manifest["games"]["40"]["files"].as_array_mut().unwrap();
        files.retain(|file| file["path"] != "Assets/ng/common/mslug2/prom");
        assert_eq!(files.len(), 1);
        test_json::write(&file, &manifest);
        let mut pocket_sync = romm_with_games(&json!([]));
        ends_at_menu(&root, &mut pocket_sync, &["Sync now", "Sync"]);
        assert!(metal_slug_record(&root).is_null());
    }

    /// Syncs a save of Metal Slug 2, recorded on the card at `root`, with RomM having no hash of its
    /// files: nothing is pushed, since RomM has no answer for that, and the log says why.
    fn assert_metal_slug_save_not_synced(root: &TempDir) {
        test_json::write_text(&root.path().join(MSLUG2_SAVE), "memory card");
        let mut pocket_sync = romm_listing_metal_slug_unhashed();
        ends_at_menu(root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(times_sent(&pocket_sync, SNAPSHOTS), 0);
        let game = [("game", "Metal Slug 2 (mslug2)")];
        let line = english().fill(Key::SaveFileNotHashed, &game);
        assert_logged(&pocket_sync.lines, &line);
    }

    /// `romm_listing_metal_slug`, with RomM having no hash of its files.
    fn romm_listing_metal_slug_unhashed() -> FakePocketSync {
        let files = MSLUG2_FILES.map(|(name, id, bytes)| {
            json!({"id": id, "file_name": name, "file_size_bytes": bytes.len(),
                    "md5_hash": null, "category": "game", "is_top_level": true,
                    "archive_members": null})
        });
        romm_with_games(
            &json!([{"id": 40, "name": "Metal Slug 2", "platform_slug": "neogeoaes",
                "platform_id": 42, "platform_fs_slug": "neogeomvs",
                "is_physical": false, "missing_from_fs": false, "fs_name": "mslug2",
                "has_multiple_files": true, "files": files}]),
        )
    }

    /// Forgets every game the card at `root` records, as a first sync stopped before recording what it
    /// copied leaves it.
    fn forget_games(root: &TempDir) {
        let file = manifest_file(root, "");
        let mut manifest = test_json::read(&file);
        manifest["games"] = json!({});
        test_json::write(&file, &manifest);
    }

    /// Repairs the card at `root` with RomM answering as `pocket_sync` does, ending at the menu.
    fn repair_neo_geo(root: &TempDir, pocket_sync: &mut FakePocketSync) {
        let question = repair_with(root, pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
    }

    #[test]
    fn repair_finishes_a_neo_geo_game_a_stopped_sync_copied_partway() {
        let root = card_with_metal_slug();
        let whole = metal_slug_record(&root)["files"].clone();
        forget_games(&root);
        fs::remove_file(root.path().join(MSLUG2).join("crom0")).unwrap();
        // Sync now skips it, and points to Repair.
        let mut pocket_sync = romm_listing_metal_slug();
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let line = ui::repair_line(&english(), Key::InTheWayRepair, &[("count", "1")]);
        assert_logged(&pocket_sync.lines, &line);
        // Repair records prom as it is, and downloads only crom0.
        let mut pocket_sync = romm_listing_metal_slug();
        send_metal_slug_file(&mut pocket_sync, "crom0", b"the sprites");
        repair_neo_geo(&root, &mut pocket_sync);
        assert_eq!(metal_slug_record(&root)["files"], whole);
        assert_eq!(metal_slug_file(&root, "crom0"), "the sprites");
        let values = [
            ("game", "Metal Slug 2 (mslug2)"),
            ("path", MSLUG2),
            ("files", "prom"),
        ];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::AdoptedFiles, &values),
        );
    }

    #[test]
    fn repair_leaves_a_neo_geo_folder_alone_when_one_of_its_files_differs() {
        let root = card_with_neo_geo();
        put_file(&root, &format!("{MSLUG2}/prom"), b"the program");
        put_file(&root, &format!("{MSLUG2}/crom0"), b"the SPRITES");
        let mut pocket_sync = romm_listing_metal_slug();
        repair_neo_geo(&root, &mut pocket_sync);
        assert!(metal_slug_record(&root).is_null());
        assert_eq!(metal_slug_file(&root, "crom0"), "the SPRITES");
        let path = format!("{MSLUG2}/crom0");
        let values = [("game", "Metal Slug 2 (mslug2)"), ("path", path.as_str())];
        assert_logged(&pocket_sync.lines, &english().fill(Key::InTheWay, &values));
    }

    #[test]
    fn repair_copies_a_damaged_neo_geo_file_again_and_only_that_one() {
        let root = card_with_metal_slug();
        let before = metal_slug_record(&root);
        put_file(&root, &format!("{MSLUG2}/crom0"), b"the SPRITES");
        // Sync now doesn't read files back, so it doesn't notice.
        ends_at_menu(&root, &mut romm_listing_metal_slug(), &["Sync now"]);
        let mut pocket_sync = romm_listing_metal_slug();
        send_metal_slug_file(&mut pocket_sync, "crom0", b"the sprites");
        repair_neo_geo(&root, &mut pocket_sync);
        assert_eq!(metal_slug_file(&root, "crom0"), "the sprites");
        assert_eq!(metal_slug_record(&root), before);
        let values = [
            ("game", "Metal Slug 2 (mslug2)"),
            ("path", MSLUG2),
            ("files", "crom0"),
        ];
        let line = done(english().fill(Key::RepairingFiles, &values));
        assert_logged(&pocket_sync.lines, &line);
    }

    #[test]
    fn repair_records_what_a_stopped_neo_geo_update_copied() {
        let root = card_with_metal_slug();
        // crom0 was replaced and fpga, which the core loads now, was added.
        put_instance_json(&root, "mslug2", &["prom", "crom0", "fpga"]);
        put_file(&root, &format!("{MSLUG2}/crom0"), b"better sprites");
        put_file(
            &root,
            &format!("{MSLUG2}/fpga"),
            b"for the Darksoft cartridge",
        );
        // Nothing is downloaded.
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2", &NEW_SPRITES);
        repair_neo_geo(&root, &mut pocket_sync);
        let record = metal_slug_record(&root);
        assert_eq!(record["files"].as_array().unwrap().len(), 3);
        let md5 = crate::hash::md5(b"better sprites");
        assert_eq!(record["files"][1]["md5"], md5);
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2", &NEW_SPRITES);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_record(&root), record);
    }

    #[test]
    fn repair_finishes_a_neo_geo_move_a_stopped_sync_left_partway_or_unrecorded() {
        for moved in [&["prom"][..], &["prom", "crom0"]] {
            let root = card_with_metal_slug();
            put_instance_json(&root, "mslug2a", &["prom", "crom0"]);
            let new = root.path().join("Assets/ng/common/mslug2a");
            fs::create_dir(&new).unwrap();
            for name in moved {
                fs::rename(root.path().join(MSLUG2).join(name), new.join(name)).unwrap();
            }
            // Sync now leaves it, rather than download to the old folder what's in the new one.
            let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
            ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
            assert!(!root.path().join(MSLUG2).join("prom").exists());
            let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
            repair_neo_geo(&root, &mut pocket_sync);
            assert_eq!(metal_slug_folder(&root), None, "{moved:?}");
            let record = metal_slug_record(&root);
            for (index, (name, _, bytes)) in MSLUG2_FILES.into_iter().enumerate() {
                assert_eq!(fs::read(new.join(name)).unwrap(), bytes);
                let path = format!("Assets/ng/common/mslug2a/{name}");
                assert_eq!(record["files"][index]["path"], path);
            }
        }
    }

    /// `card_with_metal_slug`, whose folder RomM renamed to `mslug2a`, with the files `moved` there by
    /// a sync that stopped before recording it. The core loads `loaded` from it.
    fn card_with_metal_slug_moving(moved: &[&str], loaded: &[&str]) -> (TempDir, PathBuf) {
        let root = card_with_metal_slug();
        put_instance_json(&root, "mslug2a", loaded);
        let new = root.path().join("Assets/ng/common/mslug2a");
        fs::create_dir(&new).unwrap();
        for name in moved {
            fs::rename(root.path().join(MSLUG2).join(name), new.join(name)).unwrap();
        }
        (root, new)
    }

    #[test]
    fn repair_copies_what_a_stopped_neo_geo_move_lacks_to_the_new_folder() {
        // Gone from both folders, or damaged in the old one.
        for damaged in [false, true] {
            let (root, new) = card_with_metal_slug_moving(&["prom"], &["prom", "crom0"]);
            let old = root.path().join(MSLUG2).join("crom0");
            match damaged {
                true => fs::write(&old, b"the SPRITES").unwrap(),
                false => fs::remove_file(&old).unwrap(),
            }
            let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
            send_metal_slug_file(&mut pocket_sync, "crom0", b"the sprites");
            repair_neo_geo(&root, &mut pocket_sync);
            assert_eq!(metal_slug_folder(&root), None);
            assert_eq!(fs::read(new.join("crom0")).unwrap(), b"the sprites");
            let record = metal_slug_record(&root);
            assert_eq!(record["files"].as_array().unwrap().len(), 2);
            // It's whole: nothing is left for the next sync.
            let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
            ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
            assert_eq!(metal_slug_record(&root), record);
        }
    }

    #[test]
    fn repair_leaves_a_neo_geo_game_whose_moved_file_was_damaged_and_names_it() {
        let (root, new) = card_with_metal_slug_moving(&["prom", "crom0"], &["prom", "crom0"]);
        fs::write(new.join("crom0"), b"the SPRITES").unwrap();
        let before = metal_slug_record(&root)["files"].clone();
        // Nothing is downloaded.
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        repair_neo_geo(&root, &mut pocket_sync);
        assert_eq!(metal_slug_record(&root)["files"], before);
        assert!(!root.path().join(MSLUG2).join("crom0").exists());
        let path = ("path", "Assets/ng/common/mslug2a/crom0");
        let values = [("game", "Metal Slug 2 (mslug2a)"), path];
        assert_logged(&pocket_sync.lines, &english().fill(Key::InTheWay, &values));
        // Once it's deleted, Repair finishes the game.
        fs::remove_file(new.join("crom0")).unwrap();
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        send_metal_slug_file(&mut pocket_sync, "crom0", b"the sprites");
        repair_neo_geo(&root, &mut pocket_sync);
        assert_eq!(fs::read(new.join("crom0")).unwrap(), b"the sprites");
    }

    #[test]
    fn a_stopped_neo_geo_move_never_forgets_a_file_the_core_no_longer_loads() {
        let (root, new) = card_with_metal_slug_moving(&["crom0"], &["prom"]);
        let before = metal_slug_record(&root)["files"].clone();
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(metal_slug_record(&root)["files"], before);
        let mut pocket_sync = romm_listing_metal_slug_as("mslug2a", &MSLUG2_FILES);
        repair_neo_geo(&root, &mut pocket_sync);
        let files = metal_slug_record(&root)["files"].clone();
        assert_eq!(files.as_array().unwrap().len(), 2);
        // Removing the game takes both.
        let mut pocket_sync = romm_with_games(&json!([]));
        ends_at_menu(&root, &mut pocket_sync, &["Sync now", "Sync"]);
        assert!(!new.exists());
    }

    /// `card_with_metal_slug`, whose core needs two of the Neo Geo's BIOS files.
    fn card_needing_neo_geo_bios() -> TempDir {
        let root = card_with_metal_slug();
        let core = root.path().join("Cores/Mazamars312.NeoGeo");
        let metadata = json!({"core": {"metadata": {"platform_ids": ["ng"]}}});
        test_json::write(&core.join("core.json"), &metadata);
        let slots = ["uni-bios_4_0.rom", "sfix.sfix"]
            .map(|name| json!({"name": "BIOS", "filename": name, "parameters": 0}));
        let data = json!({"data": {"data_slots": slots}});
        test_json::write(&core.join("data.json"), &data);
        root
    }

    #[test]
    fn neo_geo_bios_files_come_from_the_zip_on_the_games_system_downloaded_once() {
        let root = card_needing_neo_geo_bios();
        let zip = transfer::test_zip(&[("sfix.sfix", b"another dump")]);
        let on_system = |id: u64, system: u64| {
            let mut file = firmware_file(id, "neogeo.zip", &zip, "a");
            file["platform_id"] = json!(system);
            file
        };
        // The one under system 11, such as arcade, isn't looked at.
        let firmware = json!([on_system(20, 11), on_system(21, 42)]);
        let mut pocket_sync = romm_listing_metal_slug();
        pocket_sync.respond("GET", FIRMWARE, 200, firmware.to_string());
        // Answered once: asking again fails the test.
        let url = "https://romm.example.com/api/firmware/21/content/neogeo.zip";
        pocket_sync.respond("GET", url, 206, zip);
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let is_zip = |url: &str| url.ends_with("/neogeo.zip");
        let downloads = pocket_sync.sent.iter().filter(|sent| is_zip(&sent.url));
        assert_eq!(downloads.count(), 1);
        for (name, source) in [
            ("uni-bios_4_0.rom", "neogeo.zip/uni-bios_4_0.rom"),
            ("sfix.sfix", "neogeo.zip/sfix.sfix"),
        ] {
            let path = format!("Assets/ng/common/{name}");
            let copying = [("path", path.as_str()), ("file", source)];
            let line = failed(english().fill(Key::CopyingBios, &copying));
            assert_logged(&pocket_sync.lines, &line);
            // This zip has neither dump the core takes.
            let (file, system) = (("file", "neogeo.zip"), ("system", "neogeomvs"));
            let values = [("path", path.as_str()), file, system];
            assert_logged(
                &pocket_sync.lines,
                &english().fill(Key::NotInNeoGeoZip, &values),
            );
            assert!(!root.path().join(path).exists());
        }
        assert_logged(&pocket_sync.lines, &bios_copied("0", "2"));
    }

    #[test]
    fn a_neo_geo_zip_that_cant_be_downloaded_is_asked_for_once() {
        let root = card_needing_neo_geo_bios();
        let mut zip = firmware_file(21, "neogeo.zip", b"a zip", "a");
        zip["platform_id"] = json!(42);
        let mut pocket_sync = romm_listing_metal_slug();
        pocket_sync.respond("GET", FIRMWARE, 200, json!([zip]).to_string());
        // Not the file RomM listed.
        let url = "https://romm.example.com/api/firmware/21/content/neogeo.zip";
        pocket_sync.respond("GET", url, 206, "A ZIP");
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        assert_eq!(times_sent(&pocket_sync, url), 1);
        let reason = english().get(Key::DownloadWrongHash).to_string();
        for name in ["uni-bios_4_0.rom", "sfix.sfix"] {
            let path = format!("Assets/ng/common/{name}");
            let values = [("path", path.as_str()), ("reason", reason.as_str())];
            assert_logged(
                &pocket_sync.lines,
                &english().fill(Key::BiosNotCopied, &values),
            );
        }
    }

    #[test]
    fn a_neo_geo_bios_file_romm_has_another_dump_of_needs_the_zip_too() {
        let root = card_needing_neo_geo_bios();
        put_file(&root, "Assets/ng/common/uni-bios_4_0.rom", b"the user's");
        let other = json!([firmware_file(22, "sfix.sfix", b"another dump", "a")]);
        let mut pocket_sync = romm_listing_metal_slug();
        pocket_sync.respond("GET", FIRMWARE, 200, other.to_string());
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let path = "Assets/ng/common/sfix.sfix";
        let not_known =
            english().fill(Key::BiosNotKnown, &[("path", path), ("files", "sfix.sfix")]);
        assert_logged(&pocket_sync.lines, &not_known);
        let values = [("paths", path), ("system", "neogeomvs")];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::NoNeoGeoZip, &values),
        );
    }

    #[test]
    fn without_a_neo_geo_zip_the_log_says_where_to_upload_it() {
        let root = card_needing_neo_geo_bios();
        let mut pocket_sync = romm_listing_metal_slug();
        pocket_sync.respond("GET", FIRMWARE, 200, "[]");
        ends_at_menu(&root, &mut pocket_sync, &["Sync now"]);
        let paths = "Assets/ng/common/uni-bios_4_0.rom, Assets/ng/common/sfix.sfix";
        let values = [("paths", paths), ("system", "neogeomvs")];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::NoNeoGeoZip, &values),
        );
    }

    #[test]
    fn unpair_removes_a_neo_geo_game_with_its_folder() {
        let root = card_with_metal_slug();
        let mut pocket_sync = romm(HOST);
        pocket_sync.respond("DELETE", DEVICE, 204, "");
        play(&root, &mut pocket_sync, &["Options", "Unpair", "Unpair"]);
        assert_eq!(metal_slug_folder(&root), None);
        assert!(root.path().join("Assets/ng/Mazamars312.NeoGeo").is_dir());
    }

    #[test]
    fn a_neo_geo_core_that_cant_be_read_is_logged() {
        let root = card::test_card();
        std::fs::create_dir(root.path().join("Cores/Mazamars312.NeoGeo")).unwrap();
        let folder = root.path().join("Assets/ng/Mazamars312.NeoGeo");
        test_json::write_text(&folder, "a file");
        let mut pocket_sync = FakePocketSync::default();
        let card = Card::new(root.path());
        let found = neo_geo_instance_jsons(&card, &english(), &mut pocket_sync);
        assert_eq!(found, Err(NoInstanceJsons::Unread));
        let [line] = &pocket_sync.lines[..] else {
            panic!("{:#?}", pocket_sync.lines);
        };
        let start = "❌ The Neo Geo core's files on the card can't be read: ";
        assert!(line.starts_with(start), "{line}");
        assert!(line.ends_with("RomM Sync skips Neo Geo games."), "{line}");
    }

    #[test]
    fn each_setting_is_saved_in_its_own_field() {
        let root = signed_in_card();
        let (question, _) = in_games(&root, &["Games without a core", "Copy anyway"]);
        assert_eq!(question, games());
        in_games(&root, &["Zips RomM didn't list", "Look inside"]);
        let server = test_json::read(&test_json::file(&root, "server.json"));
        assert_eq!(server["copy_games_without_core"], true);
        assert_eq!(server["unzip_unlisted_zips"], true);
        assert!(server["copy_bios_files"].is_null(), "{server}");
    }

    #[test]
    fn back_leaves_a_setting_as_it_was_and_goes_back_to_the_list_with_its_button() {
        let root = signed_in_card();
        let (question, _) = in_games(&root, &["Games without a core", "Back"]);
        assert_eq!(question, games());
        let server = test_json::read(&test_json::file(&root, "server.json"));
        assert!(server["copy_games_without_core"].is_null(), "{server}");
        let (question, _) = in_sync_settings(&root, &["Saves", "Back"]);
        assert_eq!(question, sync_settings());
    }

    #[test]
    fn unpair_in_server_settings_asks_first_and_cancel_goes_back_to_them() {
        let root = signed_in_card();
        let (asked, _) = in_server_settings(&root, &["Unpair"]);
        let nothing = Some(OnPocket::default());
        assert_eq!(asked, ui::unpair_from_settings(&english(), nothing));
        let (question, pocket_sync) = in_server_settings(&root, &["Unpair", "Cancel"]);
        assert_eq!(question, server_settings_with("Analogue Pocket"));
        assert!(pocket_sync.sent.iter().all(|sent| sent.method != "DELETE"));
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(card_sign_in())));
    }

    #[test]
    fn unpair_in_server_settings_unpairs_as_options_does() {
        let root = signed_in_card();
        let (question, pocket_sync) = in_server_settings(&root, &["Unpair", "Unpair"]);
        assert_eq!(question, ui::server(&english(), None));
        assert!(!root.path().join("romm-sync/server.json").exists());
        assert_logged(&pocket_sync.lines, english().get(Key::Unpaired));
    }

    #[test]
    fn unpair_in_server_settings_that_romm_refuses_goes_back_to_them() {
        let root = signed_in_card();
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("DELETE", DEVICE, 403, test_error_response("Forbidden"));
        let answers = ["Connect", "Settings", "Server settings", "Unpair", "Unpair"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, server_settings_with("Analogue Pocket"));
        let needs = ("permissions", "devices.write");
        let not_allowed = english().fill(Key::UnpairNotAllowed, &[needs]);
        assert_eq!(pocket_sync.lines.last(), Some(&not_allowed));
        assert_eq!(Card::new(root.path()).sign_in(), Ok(Some(card_sign_in())));
    }

    // The log says to check the address in Options, or to connect and pair again, and only the
    // first question reaches both.
    #[test]
    fn unpair_in_server_settings_goes_to_the_first_question_for_a_server_or_sign_in_problem() {
        let root = signed_in_card();
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("DELETE", DEVICE, 401, test_error_response("x"));
        let answers = ["Connect", "Settings", "Server settings", "Unpair", "Unpair"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::connect(&english(), HOST));
        let rejected = english().get(Key::UnpairRejected).to_string();
        assert_eq!(pocket_sync.lines.last(), Some(&rejected));

        let mut pocket_sync = romm_at(HOST);
        // The heartbeat answers Connect, then Unpair.
        pocket_sync.respond("GET", HEARTBEAT, 404, "Not Found");
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::connect(&english(), HOST));
        let not_romm = english().fill(Key::NotRomm, &[("host", HOST), ("status", "404")]);
        assert_eq!(pocket_sync.lines.last(), Some(&not_romm));
        assert!(pocket_sync.sent.iter().all(|sent| sent.method != "DELETE"));
    }

    #[test]
    fn unpair_in_server_settings_of_a_pocket_no_longer_paired_goes_back_to_them() {
        let root = signed_in_card();
        let mut pocket_sync = romm_at(HOST);
        let mut run = started(&root, &mut pocket_sync);
        for value in ["Connect", "Settings", "Server settings", "Unpair"] {
            let name = run.asked.name().unwrap().to_string();
            handle(answer_to(&name, value), &mut run, &mut pocket_sync);
        }
        // The sign-in is gone from server.json while the question waits.
        test_json::write(
            &test_json::file(&root, "server.json"),
            &json!({"host": HOST, "collection": {"id": 7, "name": "Analogue Pocket"}}),
        );
        let question = handle(
            answer_to(ui::UNPAIR_FROM_SETTINGS, "Unpair"),
            &mut run,
            &mut pocket_sync,
        );
        assert_eq!(question, server_settings_with("Analogue Pocket"));
        let not_paired = english().get(Key::NotPaired).to_string();
        assert_eq!(pocket_sync.lines.last(), Some(&not_paired));
    }

    #[cfg(unix)]
    #[test]
    fn a_setting_that_cant_be_saved_is_logged_and_left_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let root = signed_in_card();
        // Its ID first, since a run would write it there.
        Card::new(root.path()).pocket_id().unwrap();
        let folder = root.path().join("romm-sync");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let (question, pocket_sync) = in_sync_settings(&root, &["BIOS files", "Skip them"]);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(question, sync_settings());
        assert_eq!(Card::new(root.path()).setting(Setting::BiosFiles), Ok(true));
        let english = english();
        let reason = ("reason", english.get(Key::NotAllowed));
        let not_saved = english.fill(Key::SettingNotSaved, &[reason]);
        assert_logged(&pocket_sync.lines, &not_saved);
    }

    #[test]
    fn exit_on_the_menu_ends_the_run() {
        let exit = english().get(Key::Exit).to_string();
        assert_eq!(at_menu(ui::MENU, &exit), (PluginMessage::Exit, vec![]));
    }

    #[test]
    fn unexpected_answers_ask_the_question_again() {
        assert_eq!(at_menu(ui::MENU, "Nope"), (ui::menu(&english()), vec![]));
        // A menu label sent to a question that isn't waiting is ignored too.
        let exit = english().get(Key::Exit).to_string();
        assert_eq!(at_menu(ui::CONNECT, &exit), (ui::menu(&english()), vec![]));
    }

    const PONG_PATH: &str = "Assets/gb/common/Pong.gb";

    /// Puts game `id`, named `name`, at `path` on the card at `root`, as RomM Sync does, recorded
    /// in the manifest for RomM device `c1a2`, which is started when there's none.
    fn put_game(root: &TempDir, id: u64, name: &str, path: &str) {
        let file = root.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, name).unwrap();
        let manifest_path = manifest_file(root, "");
        let mut manifest = match manifest_path.exists() {
            true => test_json::read(&manifest_path),
            false => json!({"schema": 1, "romm_device_id": "c1a2", "games": {}}),
        };
        let md5 = crate::hash::md5(name.as_bytes());
        let record = json!({
            "path": path, "size": name.len(), "md5": md5, "romm_file_id": id + 100,
            "romm_file_name": format!("{name}.gb"), "romm_file_size": name.len(),
            "romm_file_md5": md5, "source": "file"
        });
        manifest["games"][id.to_string()] = json!({
            "name": name, "platform": "gb", "files": [record], "added_at": "2026-11-18T09:05:00Z"
        });
        test_json::write(&manifest_path, &manifest);
    }

    /// What a sync removing Pong, which the Pocket collection no longer has, does.
    fn removing_pong() -> SyncSummary<'static> {
        SyncSummary {
            collection: "Analogue Pocket",
            removing: 1,
            games: 1,
            updates: 0,
            renames: 0,
            bios_files: 0,
            size: "1 KB".into(),
        }
    }

    /// A card with a Game Boy core, and Pong, which the Pocket collection no longer has.
    fn card_with_pong() -> TempDir {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        put_game(&root, 40, "Pong", PONG_PATH);
        root
    }

    #[test]
    fn a_sync_and_repair_start_and_end_with_their_headings() {
        let root = card_with_tetris_recorded(|_| {});
        let pocket_sync = synced(&root);
        assert_headed(&pocket_sync.lines, "Starting Sync", "Sync Complete");
        let pocket_sync = repaired(&root);
        assert_headed(&pocket_sync.lines, "Starting Repair", "Repair Complete");
    }

    /// The summary's lines about games: its heading, then `rows`, each with how many were added,
    /// updated, unchanged and removed.
    fn games_summary(rows: &[([usize; 4], &str)]) -> String {
        let mut lines = vec!["Games:\nAdded\tUpdated\tUnchanged\tRemoved  \tPlatform".to_string()];
        lines.extend(
            rows.iter()
                .map(|([added, updated, unchanged, removed], platform)| {
                    format!("{added}\t\t{updated}\t\t{unchanged}\t\t\t{removed}\t\t\t{platform}")
                }),
        );
        lines.join("\n")
    }

    #[test]
    fn a_sync_ends_with_a_summary_of_what_it_did() {
        let root = card_with_pong();
        let mut pocket_sync = romm_with_collection();
        play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        let added_and_removed = [([1, 0, 0, 1], "gb"), ([1, 0, 0, 1], "Total")];
        assert_logged(&pocket_sync.lines, &heading("Summary"));
        assert_logged(&pocket_sync.lines, &games_summary(&added_and_removed));
        assert_logged(&pocket_sync.lines, &saves_summary(0, 0, 0));
        let bios = "BIOS files:\n    Copied: 0\n    Already on the Pocket: 0\n    Not copied: 0";
        assert_logged(&pocket_sync.lines, bios);
        // Off in Settings, as it is until it's turned on.
        assert!(!pocket_sync.lines.contains(&"Memories:".to_string()));

        let unchanged = [([0, 0, 1, 0], "gb"), ([0, 0, 1, 0], "Total")];
        assert_logged(&synced(&root).lines, &games_summary(&unchanged));

        // Deleted by hand, so it's copied again.
        fs::remove_file(root.path().join(TETRIS_PATH)).unwrap();
        let updated = [([0, 1, 0, 0], "gb"), ([0, 1, 0, 0], "Total")];
        assert_logged(&synced(&root).lines, &games_summary(&updated));
    }

    /// The headings of the parts of a sync in the log `lines`, each below a blank line.
    fn sections(lines: &[String]) -> Vec<&str> {
        let titles = lines.windows(2).filter_map(|lines| {
            let title = lines[1].strip_prefix("──── ")?.strip_suffix(" ────")?;
            assert_eq!(lines[0], BLANK_LINE, "{title}");
            Some(title)
        });
        titles.collect()
    }

    #[test]
    fn each_part_of_a_sync_that_has_something_to_do_has_a_heading() {
        let root = card_with_pong();
        put_tetris_memory(&root, "Not copied.gb", MemoriesSetting::SyncedGames);
        let mut pocket_sync = romm_with_collection();
        pocket_sync.respond("GET", STATES, 200, "[]");
        play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        let parts = [
            "Checking games",
            "Syncing saves",
            "Backing up Memories",
            "Removing games",
            "Copying games",
            "Syncing saves",
        ];
        assert_eq!(sections(&pocket_sync.lines), parts);
        let parts = [
            "Checking games",
            "Syncing saves",
            "Backing up Memories",
            "Copying games",
        ];
        let mut pocket_sync = romm_with_collection();
        pocket_sync.respond("GET", STATES, 200, "[]");
        play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(sections(&pocket_sync.lines), parts);
    }

    #[test]
    fn a_renamed_game_counts_as_updated_and_a_cancelled_sync_has_no_summary() {
        let root = card_with_tetris_under_its_old_name();
        let updated = [([0, 1, 0, 0], "gb"), ([0, 1, 0, 0], "Total")];
        assert_logged(&synced(&root).lines, &games_summary(&updated));

        let root = card_with_pong();
        let mut pocket_sync = romm_with_collection();
        play(&root, &mut pocket_sync, &["Connect", "Sync now", "Cancel"]);
        assert!(!pocket_sync.lines.contains(&heading("Summary")));
    }

    #[test]
    fn a_sync_that_removes_games_asks_first_and_cancel_changes_nothing() {
        let root = card_with_pong();
        let mut pocket_sync = romm_with_collection();
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question, ui::confirm_sync(&english(), &removing_pong()));
        let PluginMessage::Choice { query, .. } = &question else {
            panic!("{question:?}");
        };
        assert_eq!(
            query,
            "The Analogue Pocket collection no longer has some of the games RomM Sync put on this \
             Pocket, so this sync removes them from the Pocket (games: 1).\n\
             Their saves stay on the Pocket.\n\
             It also makes the other changes RomM asks for (new games: 1, updated: 0, renamed: 0, \
             BIOS files: 0, 1 KB to download).\n\
             Show details lists them in the log."
        );
        // Nothing is downloaded before the answer.
        assert!(pocket_sync.sent.iter().all(|sent| sent.url != TETRIS_FILE));
        let answers = ["Connect", "Sync now", "Cancel"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()));
        assert_logged(&pocket_sync.lines, english().get(Key::SyncCancelled));
        assert_not_complete(&pocket_sync.lines);
        assert!(root.path().join(PONG_PATH).exists());
        assert!(!root.path().join(TETRIS_PATH).exists());
        assert!(test_json::read(&manifest_file(&root, ""))["games"]["40"].is_object());
    }

    // Its record's file is outside Assets/, so it isn't RomM Sync's to delete, and the game stays.
    #[test]
    fn a_game_with_a_file_outside_assets_isnt_removed_and_its_line_ends_with_a_cross() {
        let outside = "Saves/gb/common/Pong.gb";
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        put_game(&root, 40, "Pong", outside);
        // Otherwise Pong would stay for its save's last sync, which needs its file in Assets/.
        skip_saves(&root);
        let mut pocket_sync = romm_with_collection();
        play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        let lines = &pocket_sync.lines;
        let removing = failed(english().fill(Key::RemovingGame, &[("game", "Pong")]));
        let at = lines.iter().position(|line| *line == removing);
        let values = [("game", "Pong"), ("path", outside)];
        let kept = ui::repair_line(&english(), Key::NotInAssetsKept, &values);
        assert_eq!(
            lines[at.expect("the removal's line ends with ❌") + 1],
            kept
        );
        assert!(root.path().join(outside).exists());
        let games = &test_json::read(&manifest_file(&root, ""))["games"];
        assert!(games["40"].is_object(), "{games}");
    }

    #[test]
    fn sync_on_the_question_removes_the_games_first_then_copies() {
        let root = card_with_pong();
        let mut pocket_sync = romm_with_collection();
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        assert_eq!(question, ui::menu(&english()));
        assert!(!root.path().join(PONG_PATH).exists());
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        let games = &test_json::read(&manifest_file(&root, ""))["games"];
        assert!(games["40"].is_null() && games["12"].is_object(), "{games}");
        let lines = &pocket_sync.lines;
        let at = |line: &str| lines.iter().position(|logged| logged == line);
        let removing = done(english().fill(Key::RemovingGame, &[("game", "Pong")]));
        assert!(at(&removing) < at(&copied_tetris()), "{lines:#?}");
        let removed = [("removed", "1"), ("total", "1")];
        assert_logged(lines, &english().fill(Key::GamesRemovedOf, &removed));
    }

    #[test]
    fn show_details_lists_what_the_sync_removes_and_copies_and_asks_again() {
        let root = card_with_pong();
        let mut pocket_sync = romm_with_collection();
        let answers = ["Connect", "Sync now", "Show details"];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::confirm_sync(&english(), &removing_pong()));
        let removing = english().fill(Key::DetailsRemoving, &[("game_names", "Pong")]);
        assert_logged(&pocket_sync.lines, &removing);
        let copying = english().fill(Key::DetailsCopying, &[("game_names", "Tetris")]);
        assert_logged(&pocket_sync.lines, &copying);
        assert!(root.path().join(PONG_PATH).exists());
        let answers = ["Connect", "Sync now", "Show details", "Sync"];
        let question = play(&root, &mut romm_with_collection(), &answers);
        assert_eq!(question, ui::menu(&english()));
        assert!(!root.path().join(PONG_PATH).exists());
    }

    #[test]
    fn a_new_game_goes_where_a_game_this_sync_removes_was() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        // RomM gave Tetris a new ID, and the old one left the collection.
        put_game(&root, 40, "Tetris (old)", TETRIS_PATH);
        let mut pocket_sync = romm_with_collection();
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now", "Sync"]);
        assert_eq!(question, ui::menu(&english()));
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        let games = &test_json::read(&manifest_file(&root, ""))["games"];
        assert!(games["40"].is_null(), "{games}");
        assert_eq!(games["12"]["files"][0]["path"], TETRIS_PATH);
    }

    #[test]
    fn a_path_a_game_staying_on_the_pocket_holds_is_never_taken() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        put_game(&root, 50, "Tetris DX", TETRIS_PATH);
        let mut pocket_sync = romm_at(HOST);
        pocket_sync.respond("GET", COLLECTION_URL, 200, POCKET_COLLECTION);
        // Tetris DX is still in the collection, though RomM can't find its file, so it stays.
        let games = r#"{"items": [{"id": 12, "name": "Tetris", "platform_slug": "gb",
            "is_physical": false, "missing_from_fs": false, "files": [
            {"id": 31, "file_name": "Tetris (World).gb", "file_size_bytes": 15,
             "md5_hash": "d9bc4267452b61761144c7c847c9ab22", "category": null, "archive_members": null}
        ]}, {"id": 50, "name": "Tetris DX", "platform_slug": "gb",
            "is_physical": false, "missing_from_fs": true, "files": []}]}"#;
        pocket_sync.respond("GET", GAMES, 200, games);
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        // Tetris DX's save is synced on the file it was copied from.
        no_channels_on(&mut pocket_sync, 150);
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question, ui::menu(&english()));
        let same_path = [("game", "Tetris"), ("first", "Tetris DX")];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::SamePath, &same_path),
        );
        let kept = fs::read_to_string(root.path().join(TETRIS_PATH)).unwrap();
        assert_eq!(kept, "Tetris DX");
        assert!(pocket_sync.sent.iter().all(|sent| sent.url != TETRIS_FILE));
    }

    /// What Sync now leaves on the Pocket as Tetris when it's already there.
    const TETRIS_ON_POCKET: &[u8] = b"the Tetris on the Pocket";

    /// Puts Tetris on the card at `root`, with a Game Boy core, as RomM Sync copied it from RomM's
    /// file 31, recorded in a manifest for device `c1a2` as `change` leaves the record of it.
    fn card_with_tetris_recorded(change: impl FnOnce(&mut extism_pdk::json::Value)) -> TempDir {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        let md5 = crate::hash::md5(TETRIS_BYTES);
        let mut game = json!({
            "name": "Tetris", "platform": "gb", "added_at": "2026-11-18T09:05:00Z",
            "files": [{
                "path": TETRIS_PATH, "size": 15, "md5": md5, "romm_file_id": 31,
                "romm_file_name": "Tetris (World).gb", "romm_file_size": 15, "romm_file_md5": md5,
                "source": "file"
            }]
        });
        change(&mut game);
        let file = root.path().join(game["files"][0]["path"].as_str().unwrap());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, TETRIS_ON_POCKET).unwrap();
        let manifest = json!({"schema": 1, "romm_device_id": "c1a2", "games": {"12": game}});
        test_json::write(&manifest_file(&root, ""), &manifest);
        root
    }

    /// Syncs the card at `root` with Tetris in the Pocket collection, ending at the menu, and
    /// returns what Pocket Sync saw.
    fn synced(root: &TempDir) -> FakePocketSync {
        let mut pocket_sync = romm_with_collection();
        let question = play(root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        pocket_sync
    }

    /// The manifest's record of Tetris on the card at `root`.
    fn tetris_record(root: &TempDir) -> extism_pdk::json::Value {
        test_json::read(&manifest_file(root, ""))["games"]["12"].clone()
    }

    /// A record of Tetris's save at `path`, synced in its Pocket channel on RomM's file `file_id`.
    fn tetris_save_record(path: &str, file_id: u64) -> extism_pdk::json::Value {
        json!({
            "path": path, "base_md5": PROGRESS_MD5, "romm_channel_id": TETRIS_CHANNEL,
            "romm_file_id": file_id, "romm_snapshot_id": 991, "romm_content_hash": PROGRESS_MD5
        })
    }

    fn downloaded_tetris(pocket_sync: &FakePocketSync) -> bool {
        pocket_sync.sent.iter().any(|sent| sent.url == TETRIS_FILE)
    }

    #[test]
    fn a_game_whose_file_changed_in_romm_is_updated_in_place() {
        let save = tetris_save_record(TETRIS_SAVE_PATH, 31);
        let root = card_with_tetris_recorded(|game| {
            game["files"][0]["romm_file_md5"] = json!("0".repeat(32));
            game["save"] = save.clone();
        });
        let pocket_sync = synced(&root);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        let tetris = tetris_record(&root);
        let md5 = crate::hash::md5(TETRIS_BYTES);
        assert_eq!(tetris["files"][0]["romm_file_md5"], md5.as_str());
        assert_eq!(tetris["added_at"], "2026-11-18T09:05:00Z");
        assert_eq!(tetris["save"], save);
        let updating = [("game", "Tetris"), ("path", TETRIS_PATH)];
        assert_logged(
            &pocket_sync.lines,
            &done(english().fill(Key::Updating, &updating)),
        );
    }

    #[test]
    fn a_save_follows_a_file_romm_changed_in_place_only_once_the_new_file_is_on_the_pocket() {
        let root = card_with_tetris_recorded(|game| {
            game["files"][0]["romm_file_md5"] = json!("0".repeat(32));
            game["save"] = tetris_save_record(TETRIS_SAVE_PATH, 31);
        });
        test_json::write_text(&root.path().join(TETRIS_SAVE_PATH), "progress");
        let mut pocket_sync = romm_listing_games();
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        pocket_sync.respond("GET", TETRIS_FILE, 206, TETRIS_BYTES);
        pocket_sync.respond("GET", TETRIS_CHANNELS, 200, "[]");
        // Keyed to the file's old contents, the recorded channel is on no file now.
        let mut moved = tetris_channel(31, Some(snapshot_json(991, Some(PROGRESS_MD5))));
        moved["rom_file_id"] = extism_pdk::json::Value::Null;
        let moved = json!([moved]).to_string();
        pocket_sync.respond("GET", &recorded_channel_url(), 200, moved);
        pocket_sync.respond("POST", SNAPSHOTS, 201, new_channel_snapshot().to_string());
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert_saves_read_once_after_the_download(&pocket_sync);
        assert_pushed_to_a_new_channel_on_tetris_file(&pocket_sync);
        assert_eq!(tetris_record(&root)["save"], new_channel_save_record());
    }

    /// Checks that Sync now read Tetris's save from RomM only once its file was downloaded, and
    /// read saves once.
    fn assert_saves_read_once_after_the_download(pocket_sync: &FakePocketSync) {
        let sent = &pocket_sync.sent;
        let download = sent.iter().position(|sent| sent.url == TETRIS_FILE);
        let save_calls = sent
            .iter()
            .position(|sent| sent.url.contains("api/channels"));
        let download = download.expect("Tetris is downloaded");
        let save_calls = save_calls.expect("its save is synced");
        assert!(
            download < save_calls,
            "its save waits until the new file is on the Pocket"
        );
        let strings = english();
        let reading = strings.get(Key::ReadingSaves).split('{').next().unwrap();
        let reads = pocket_sync
            .lines
            .iter()
            .filter(|line| line.starts_with(reading));
        assert_eq!(reads.count(), 1, "{:#?}", pocket_sync.lines);
    }

    #[test]
    fn a_re_added_games_save_follows_a_file_romm_changed_in_place_once_its_on_the_pocket() {
        let root = card_with_tetris_recorded(|game| {
            game["files"][0]["romm_file_md5"] = json!("0".repeat(32));
            game["save"] = tetris_save_record(TETRIS_SAVE_PATH, 31);
        });
        fs::remove_file(root.path().join(TETRIS_PATH)).unwrap();
        test_json::write_text(&root.path().join(TETRIS_SAVE_PATH), "progress");
        let mut pocket_sync = romm_listing_games();
        pocket_sync.respond("GET", CONFIG, 200, REGION_CONFIG);
        pocket_sync.respond("GET", TETRIS_FILE, 206, TETRIS_BYTES);
        pocket_sync.respond("GET", TETRIS_CHANNELS, 200, "[]");
        let mut moved = tetris_channel(31, Some(snapshot_json(991, Some(PROGRESS_MD5))));
        moved["rom_file_id"] = extism_pdk::json::Value::Null;
        let moved = json!([moved]).to_string();
        pocket_sync.respond("GET", &recorded_channel_url(), 200, moved);
        pocket_sync.respond("POST", SNAPSHOTS, 201, new_channel_snapshot().to_string());
        let question = synced_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert_saves_read_once_after_the_download(&pocket_sync);
        assert_pushed_to_a_new_channel_on_tetris_file(&pocket_sync);
    }

    #[test]
    fn a_save_waits_for_a_file_romm_changed_in_place_that_isnt_copied() {
        let root = card_with_tetris_recorded(|game| {
            game["files"][0]["romm_file_md5"] = json!("0".repeat(32));
            game["save"] = tetris_save_record(TETRIS_SAVE_PATH, 31);
        });
        fs::remove_dir_all(root.path().join("Cores/Fixture.gb")).unwrap();
        install_core(&root, "gba", &["gba"]);
        test_json::write_text(&root.path().join(TETRIS_SAVE_PATH), "progress");
        let pocket_sync = synced(&root);
        assert!(!downloaded_tetris(&pocket_sync));
        let sent = &pocket_sync.sent;
        assert!(!sent.iter().any(|sent| sent.url.contains("api/channels")));
        let waits = english().fill(Key::SaveWaitsForFile, &[("game", "Tetris")]);
        assert_logged(&pocket_sync.lines, &waits);
        let save = tetris_save_record(TETRIS_SAVE_PATH, 31);
        assert_eq!(tetris_record(&root)["save"], save);
    }

    const OLD_TETRIS: &str = "Assets/gb/common/Tetris.gb";

    /// Where Tetris's save is when Tetris is `OLD_TETRIS`.
    const OLD_TETRIS_SAVE_PATH: &str = "Saves/gb/common/Tetris.sav";

    /// A card with Tetris on it as `OLD_TETRIS`, copied from RomM's file 31 when it had that name,
    /// and its synced save.
    fn card_with_tetris_under_its_old_name() -> TempDir {
        let root = card_with_tetris_recorded(|game| {
            game["files"][0]["path"] = json!(OLD_TETRIS);
            game["files"][0]["romm_file_name"] = json!("Tetris.gb");
            game["save"] = tetris_save_record(OLD_TETRIS_SAVE_PATH, 31);
        });
        test_json::write_text(&root.path().join(OLD_TETRIS_SAVE_PATH), "progress");
        root
    }

    #[test]
    fn a_file_renamed_in_romm_is_renamed_on_the_pocket_with_its_save() {
        let root = card_with_tetris_under_its_old_name();
        let pocket_sync = synced(&root);
        assert!(!root.path().join(OLD_TETRIS).exists());
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_ON_POCKET
        );
        let save = root.path().join(TETRIS_SAVE_PATH);
        assert_eq!(fs::read_to_string(save).unwrap(), "progress");
        assert!(!root.path().join(OLD_TETRIS_SAVE_PATH).exists());
        let tetris = tetris_record(&root);
        let file = &tetris["files"][0];
        assert_eq!(file["path"], TETRIS_PATH);
        assert_eq!(file["romm_file_name"], "Tetris (World).gb");
        let save_record = tetris_save_record(TETRIS_SAVE_PATH, 31);
        assert_eq!(tetris["save"], save_record);
        assert!(!downloaded_tetris(&pocket_sync));
        let renamed = [("renamed", "1"), ("total", "1")];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::GamesRenamed, &renamed),
        );
    }

    #[test]
    fn a_rename_never_replaces_what_is_at_the_new_name() {
        let root = card_with_tetris_under_its_old_name();
        test_json::write_text(&root.path().join(TETRIS_PATH), "the user's own");
        let pocket_sync = synced(&root);
        assert!(root.path().join(OLD_TETRIS).exists());
        let kept = fs::read_to_string(root.path().join(TETRIS_PATH)).unwrap();
        assert_eq!(kept, "the user's own");
        let tetris = tetris_record(&root);
        let file = &tetris["files"][0];
        assert_eq!(
            (&file["path"], &file["romm_file_name"]),
            (&json!(OLD_TETRIS), &json!("Tetris.gb"))
        );
        assert_eq!(tetris["save"], tetris_save_record(OLD_TETRIS_SAVE_PATH, 31));
        let blocked = [("game", "Tetris"), ("path", TETRIS_PATH)];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::RenameBlocked, &blocked),
        );
    }

    // The card won't let the file be renamed: its line ends with ❌, and the next says why.
    #[cfg(unix)]
    #[test]
    fn a_rename_the_card_refuses_ends_its_line_with_a_cross() {
        use std::os::unix::fs::PermissionsExt;
        let root = card_with_tetris_under_its_old_name();
        let folder = root.path().join("Assets/gb/common");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let pocket_sync = synced(&root);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(root.path().join(OLD_TETRIS).exists());
        let renaming = [("game", "Tetris"), ("path", TETRIS_PATH)];
        let renaming = failed(english().fill(Key::RenamingGame, &renaming));
        let lines = &pocket_sync.lines;
        let at = lines.iter().position(|line| *line == renaming);
        let english = english();
        let reason = ("reason", english.get(Key::NotAllowed));
        let not_renamed = english.fill(Key::GameNotRenamed, &[("game", "Tetris"), reason]);
        assert_eq!(
            lines[at.expect("the rename's line ends with ❌") + 1],
            not_renamed
        );
    }

    #[test]
    fn a_renamed_games_save_record_is_dropped_when_another_save_is_at_its_new_name() {
        let root = card_with_tetris_under_its_old_name();
        test_json::write_text(&root.path().join(TETRIS_SAVE_PATH), "other progress");
        let pocket_sync = synced(&root);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_ON_POCKET
        );
        let kept = fs::read_to_string(root.path().join(OLD_TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(kept, "progress");
        // The core reads the other save from now on, which is never uploaded as Tetris's without
        // asking.
        assert_eq!(tetris_record(&root).get("save"), None);
        let in_the_way = [
            ("game", "Tetris"),
            ("from", OLD_TETRIS_SAVE_PATH),
            ("path", TETRIS_SAVE_PATH),
        ];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::SaveInTheWay, &in_the_way),
        );
    }

    #[test]
    fn a_renamed_games_deleted_save_record_is_dropped_when_another_save_is_at_its_new_name() {
        let root = card_with_tetris_under_its_old_name();
        // Deleted on the Pocket, while a removed game left a save at Tetris's new name.
        fs::remove_file(root.path().join(OLD_TETRIS_SAVE_PATH)).unwrap();
        test_json::write_text(&root.path().join(TETRIS_SAVE_PATH), "other progress");
        let pocket_sync = synced(&root);
        let other = fs::read_to_string(root.path().join(TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(other, "other progress");
        assert_eq!(tetris_record(&root).get("save"), None);
        let taken = [
            ("game", "Tetris"),
            ("from", OLD_TETRIS_SAVE_PATH),
            ("path", TETRIS_SAVE_PATH),
        ];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::SaveNameTaken, &taken),
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_renamed_games_save_record_is_dropped_when_its_save_cant_be_moved() {
        use std::os::unix::fs::PermissionsExt;
        let root = card_with_tetris_under_its_old_name();
        let saves = root.path().join("Saves/gb/common");
        fs::set_permissions(&saves, fs::Permissions::from_mode(0o555)).unwrap();
        let pocket_sync = synced(&root);
        fs::set_permissions(&saves, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_ON_POCKET
        );
        let kept = fs::read_to_string(root.path().join(OLD_TETRIS_SAVE_PATH)).unwrap();
        assert_eq!(kept, "progress");
        // So RomM's copy comes down to the new name, rather than counting as deleted there.
        assert_eq!(tetris_record(&root).get("save"), None);
        let not_moved = [
            ("game", "Tetris"),
            ("from", OLD_TETRIS_SAVE_PATH),
            ("path", TETRIS_SAVE_PATH),
        ];
        assert_logged_with_reason(
            &pocket_sync.lines,
            &english().fill(Key::SaveNotMoved, &not_moved),
        );
    }

    #[test]
    fn another_file_in_romm_for_a_game_replaces_its_old_one_and_its_save_follows() {
        const BETA: &str = "Assets/gb/common/Tetris (Beta).gb";
        let root = card_with_tetris_recorded(|game| {
            game["files"][0]["path"] = json!(BETA);
            game["files"][0]["romm_file_id"] = json!(30);
            game["files"][0]["romm_file_name"] = json!("Tetris (Beta).gb");
            game["save"] = tetris_save_record("Saves/gb/common/Tetris (Beta).sav", 30);
        });
        test_json::write_text(
            &root.path().join("Saves/gb/common/Tetris (Beta).sav"),
            "progress",
        );
        let mut pocket_sync = romm_with_beta_channel();
        pocket_sync.respond("POST", SNAPSHOTS, 201, new_channel_snapshot().to_string());
        let question = play(&root, &mut pocket_sync, &["Connect", "Sync now"]);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert_pushed_to_a_new_channel_on_tetris_file(&pocket_sync);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        assert!(!root.path().join(BETA).exists());
        let save = root.path().join(TETRIS_SAVE_PATH);
        assert_eq!(fs::read_to_string(save).unwrap(), "progress");
        let tetris = tetris_record(&root);
        let file = &tetris["files"][0];
        assert_eq!(
            (&file["path"], &file["romm_file_id"]),
            (&json!(TETRIS_PATH), &json!(31))
        );
        // The old file's Pocket channel is no longer the game's, so the save went to a new one on
        // RomM's file for it now (Architecture §10.1), and its record followed it to its new name.
        assert_eq!(tetris["save"], new_channel_save_record());
    }

    const SNAPSHOTS: &str = "https://romm.example.com/api/snapshots";
    /// The Pocket channel a push for Tetris makes, when it has none on RomM's file.
    const NEW_CHANNEL: &str = "0194c7a1-5b2d-7e3f-8a4b-6c5d7e8f9a0b";

    /// RomM's answer to a push of `progress` that made a new Pocket channel on Tetris's file.
    fn new_channel_snapshot() -> extism_pdk::json::Value {
        let mut snapshot = snapshot_json(1004, Some(PROGRESS_MD5));
        snapshot["channel_id"] = json!(NEW_CHANNEL);
        snapshot
    }

    /// Tetris's save record once `progress` is pushed to a new Pocket channel on its file, 31.
    fn new_channel_save_record() -> extism_pdk::json::Value {
        let mut record = tetris_save_record(TETRIS_SAVE_PATH, 31);
        record["romm_channel_id"] = json!(NEW_CHANNEL);
        record["romm_snapshot_id"] = json!(1004);
        record
    }

    /// RomM as `romm_with_collection` has it, but with Tetris's Pocket channel on file 30, the
    /// Beta it was copied from, holding `progress`: its save is synced there before the transfer,
    /// and on a new Pocket channel on file 31 after it.
    fn romm_with_beta_channel() -> FakePocketSync {
        let current = snapshot_json(991, Some(PROGRESS_MD5));
        let mut pocket_sync = romm_with_tetris_save_on(30, current, "[]", 200);
        no_channels_on(&mut pocket_sync, 30);
        pocket_sync
    }

    /// Checks Tetris's save was pushed to RomM to make a new Pocket channel on Tetris's file.
    fn assert_pushed_to_a_new_channel_on_tetris_file(pocket_sync: &FakePocketSync) {
        let push = pocket_sync
            .sent
            .iter()
            .find(|sent| sent.url == SNAPSHOTS)
            .unwrap();
        let manifest: extism_pdk::json::Value =
            extism_pdk::json::from_slice(&push.form_part("manifest")).unwrap();
        assert_eq!(manifest["rom_file_id"], 31);
        assert_eq!(manifest.get("channel_id"), None);
        assert_eq!(
            manifest["expected_current_id"],
            extism_pdk::json::Value::Null
        );
        assert_eq!(push.form_part("save"), b"progress");
    }

    #[test]
    fn a_game_renamed_in_romm_has_its_record_refreshed_without_touching_the_card() {
        let root = card_with_tetris_recorded(|game| game["name"] = json!("Tetris (old name)"));
        let pocket_sync = synced(&root);
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert_eq!(manifest["games"]["12"]["name"], "Tetris");
        assert_eq!(manifest["revision"], 1);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_ON_POCKET
        );
        assert!(!downloaded_tetris(&pocket_sync));
    }

    #[test]
    fn a_game_stays_in_the_folder_it_was_copied_to() {
        // Copied for the Game Boy Color's platform, before the Game Boy core came first.
        const GBC_TETRIS: &str = "Assets/gbc/common/Tetris (World).gb";
        let root = card_with_tetris_recorded(|game| {
            game["platform"] = json!("gbc");
            game["files"][0]["path"] = json!(GBC_TETRIS);
            game["files"][0]["romm_file_md5"] = json!("0".repeat(32));
        });
        synced(&root);
        assert_eq!(
            fs::read(root.path().join(GBC_TETRIS)).unwrap(),
            TETRIS_BYTES
        );
        assert!(!root.path().join(TETRIS_PATH).exists());
        let tetris = tetris_record(&root);
        assert_eq!(
            (&tetris["platform"], &tetris["files"][0]["path"]),
            (&json!("gbc"), &json!(GBC_TETRIS))
        );
    }

    /// Answers Connect, then Settings, Repair, and Repair on the question asked first, on the card at
    /// `root`, with RomM answering as `pocket_sync` does. Returns the last question.
    fn repair_with(root: &TempDir, pocket_sync: &mut FakePocketSync) -> PluginMessage {
        play(
            root,
            pocket_sync,
            &["Connect", "Settings", "Server settings", "Repair", "Repair"],
        )
    }

    /// Repairs the card at `root` with Tetris in the Pocket collection, ending at the menu, and
    /// returns what Pocket Sync saw.
    fn repaired(root: &TempDir) -> FakePocketSync {
        let mut pocket_sync = romm_with_collection();
        let question = repair_with(root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        pocket_sync
    }

    /// Writes `bytes` at `path` on the card at `root`, as a file RomM Sync doesn't record.
    fn put_file(root: &TempDir, path: &str, bytes: &[u8]) {
        let file = root.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }

    #[test]
    fn repair_says_what_it_does_first_and_back_goes_to_server_settings() {
        let root = signed_in_card();
        let (question, _) = in_server_settings(&root, &["Repair"]);
        assert_eq!(question, ui::repair(&english()));
        let PluginMessage::Choice { choices, .. } = &question else {
            panic!("{question:?}");
        };
        assert_eq!(choices, &["Repair", "Back"]);
        let (question, _) = in_server_settings(&root, &["Repair", "Back"]);
        assert_eq!(question, server_settings_with("Analogue Pocket"));
        assert!(!manifest_file(&root, "").exists());
    }

    #[test]
    fn a_sync_writes_the_manifest_once_when_it_finishes() {
        let root = signed_in_card();
        sync_with_a_game_boy_core(&root);
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert_eq!(manifest["revision"], 1);
        assert!(manifest["games"]["12"].is_object());
        // A sync that changes nothing leaves it as it is.
        sync_now_on(&root);
        assert_eq!(test_json::read(&manifest_file(&root, ""))["revision"], 1);
    }

    #[test]
    fn repair_records_a_game_a_stopped_sync_copied_without_copying_it_again() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        put_file(&root, TETRIS_PATH, TETRIS_BYTES);
        let pocket_sync = sync_now_on(&root).1;
        let to_repair = ui::repair_line(&english(), Key::InTheWayRepair, &[("count", "1")]);
        assert_logged(&pocket_sync.lines, &to_repair);
        assert!(!downloaded_tetris(&pocket_sync));
        let pocket_sync = repaired(&root);
        let adopted = [("game", "Tetris"), ("path", TETRIS_PATH)];
        assert_logged(&pocket_sync.lines, &english().fill(Key::Adopted, &adopted));
        assert!(!pocket_sync.lines.contains(&to_repair));
        assert!(!downloaded_tetris(&pocket_sync));
        let tetris = &tetris_record(&root)["files"][0];
        assert_eq!(tetris["path"], TETRIS_PATH);
        assert_eq!(tetris["md5"], crate::hash::md5(TETRIS_BYTES));
        assert_eq!(tetris["romm_file_id"], 31);
        let pocket_sync = sync_now_on(&root).1;
        let on_pocket = english().fill(Key::GamesOnPocket, &[("count", "1")]);
        assert_logged(&pocket_sync.lines, &on_pocket);
    }

    #[test]
    fn repair_leaves_a_different_file_at_a_games_path_alone() {
        let root = signed_in_card();
        install_core(&root, "gb", &["gb"]);
        put_file(&root, TETRIS_PATH, b"the user's own copy");
        let pocket_sync = repaired(&root);
        let in_the_way = [("game", "Tetris"), ("path", TETRIS_PATH)];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::InTheWay, &in_the_way),
        );
        let theirs = fs::read(root.path().join(TETRIS_PATH)).unwrap();
        assert_eq!(theirs, b"the user's own copy");
        assert!(!downloaded_tetris(&pocket_sync));
        assert_eq!(
            test_json::read(&manifest_file(&root, ""))["games"],
            json!({})
        );
    }

    #[test]
    fn repair_copies_a_damaged_game_again_and_then_leaves_it_alone() {
        // What's on the Pocket isn't the file recorded.
        let save = tetris_save_record(TETRIS_SAVE_PATH, 31);
        let root = card_with_tetris_recorded(|game| game["save"] = save.clone());
        let pocket_sync = repaired(&root);
        let repairing = [("game", "Tetris"), ("path", TETRIS_PATH)];
        assert_logged(
            &pocket_sync.lines,
            &done(english().fill(Key::Repairing, &repairing)),
        );
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
        assert_eq!(tetris_record(&root)["added_at"], "2026-11-18T09:05:00Z");
        assert_eq!(tetris_record(&root)["save"], save);
        let pocket_sync = repaired(&root);
        assert!(!downloaded_tetris(&pocket_sync));
    }

    #[test]
    fn repair_adopting_a_games_file_at_its_own_path_keeps_its_save_record() {
        // An update stopped before recording it: the file is RomM's now, not the one recorded.
        let save = tetris_save_record(TETRIS_SAVE_PATH, 31);
        let root = card_with_tetris_recorded(|game| {
            game["files"][0]["size"] = json!(TETRIS_ON_POCKET.len());
            game["files"][0]["md5"] = json!(crate::hash::md5(TETRIS_ON_POCKET));
            game["save"] = save.clone();
        });
        put_file(&root, TETRIS_PATH, TETRIS_BYTES);
        let pocket_sync = repaired(&root);
        let adopted = [("game", "Tetris"), ("path", TETRIS_PATH)];
        assert_logged(&pocket_sync.lines, &english().fill(Key::Adopted, &adopted));
        assert!(!downloaded_tetris(&pocket_sync));
        let tetris = tetris_record(&root);
        assert_eq!(tetris["files"][0]["md5"], crate::hash::md5(TETRIS_BYTES));
        assert_eq!(tetris["save"], save);
    }

    #[test]
    fn repair_deletes_the_leftovers_of_stopped_copies() {
        let root = signed_in_card();
        let part = root.path().join("Assets/gb/common/Pong.gb.romm-sync.part");
        test_json::write_text(&part, "half a game");
        let pocket_sync = repaired(&root);
        assert!(!part.exists());
        let removed = english().fill(Key::LeftoverPartsRemoved, &[("count", "1")]);
        assert_logged(&pocket_sync.lines, &removed);
    }

    #[test]
    fn repair_drops_a_record_outside_assets_and_leaves_its_file() {
        let outside = "romm-sync/notes.gb";
        let root = card_with_tetris_recorded(|game| {
            game["files"][0]["path"] = json!(outside);
        });
        let pocket_sync = repaired(&root);
        let dropped = [("game", "Tetris"), ("path", outside)];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::RecordDropped, &dropped),
        );
        let left = fs::read(root.path().join(outside)).unwrap();
        assert_eq!(left, TETRIS_ON_POCKET);
        assert_eq!(tetris_record(&root)["files"][0]["path"], TETRIS_PATH);
        assert_eq!(
            fs::read(root.path().join(TETRIS_PATH)).unwrap(),
            TETRIS_BYTES
        );
    }

    #[test]
    fn repair_records_a_bios_file_identical_to_romms_without_copying_it() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        put_file(&root, DMG_BIOS_PATH, DMG_BOOT);
        let mut pocket_sync = romm_with_firmware();
        assert_eq!(repair_with(&root, &mut pocket_sync), ui::menu(&english()));
        let adopted = [("path", DMG_BIOS_PATH), ("file", "gb_bios.bin")];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::BiosAdopted, &adopted),
        );
        assert!(
            pocket_sync
                .sent
                .iter()
                .all(|sent| sent.url != DMG_BOOT_FILE)
        );
        let recorded = &test_json::read(&manifest_file(&root, ""))["bios_files"][DMG_BIOS_PATH];
        assert_eq!(recorded["md5"], crate::hash::md5(DMG_BOOT));
        assert_eq!(recorded["romm_firmware_id"], 6);
    }

    #[test]
    fn repair_leaves_a_bios_file_it_didnt_put_there_when_it_isnt_romms() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        put_file(&root, DMG_BIOS_PATH, b"the user's own BIOS");
        let mut pocket_sync = romm_with_firmware();
        assert_eq!(repair_with(&root, &mut pocket_sync), ui::menu(&english()));
        let in_the_way = [("path", DMG_BIOS_PATH), ("file", "gb_bios.bin")];
        assert_logged(
            &pocket_sync.lines,
            &english().fill(Key::BiosInTheWay, &in_the_way),
        );
        let theirs = fs::read(root.path().join(DMG_BIOS_PATH)).unwrap();
        assert_eq!(theirs, b"the user's own BIOS");
        assert!(
            pocket_sync
                .sent
                .iter()
                .all(|sent| sent.url != DMG_BOOT_FILE)
        );
        let manifest = test_json::read(&manifest_file(&root, ""));
        assert!(
            manifest["bios_files"][DMG_BIOS_PATH].is_null(),
            "{manifest}"
        );
    }

    #[test]
    fn repair_copies_a_damaged_bios_file_again() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        put_tetris_and_its_bios_file(&root, "c1a2");
        fs::write(root.path().join(DMG_BIOS_PATH), "a damaged boot ROM").unwrap();
        let mut pocket_sync = romm_with_firmware();
        assert_eq!(repair_with(&root, &mut pocket_sync), ui::menu(&english()));
        assert_eq!(fs::read(root.path().join(DMG_BIOS_PATH)).unwrap(), DMG_BOOT);
        let repairing = [("path", DMG_BIOS_PATH), ("file", "gb_bios.bin")];
        assert_logged(
            &pocket_sync.lines,
            &done(english().fill(Key::BiosRepairing, &repairing)),
        );
        // Tetris, read back, is the file it copied, so it's left alone.
        assert!(!downloaded_tetris(&pocket_sync));
    }

    #[test]
    fn repair_finishes_a_replace_stopped_before_it_deleted_the_old_file() {
        const BETA: &str = "Assets/gb/common/Tetris (Beta).gb";
        let root = card_with_tetris_recorded(|game| {
            let file = &mut game["files"][0];
            file["path"] = json!(BETA);
            file["size"] = json!(TETRIS_ON_POCKET.len());
            file["md5"] = json!(crate::hash::md5(TETRIS_ON_POCKET));
            file["romm_file_id"] = json!(30);
            file["romm_file_name"] = json!("Tetris (Beta).gb");
            game["save"] = tetris_save_record("Saves/gb/common/Tetris (Beta).sav", 30);
        });
        put_file(&root, TETRIS_PATH, TETRIS_BYTES);
        test_json::write_text(
            &root.path().join("Saves/gb/common/Tetris (Beta).sav"),
            "progress",
        );
        let mut pocket_sync = romm_with_beta_channel();
        pocket_sync.respond("POST", SNAPSHOTS, 201, new_channel_snapshot().to_string());
        let question = repair_with(&root, &mut pocket_sync);
        assert_eq!(question, ui::menu(&english()), "{:#?}", pocket_sync.lines);
        assert_pushed_to_a_new_channel_on_tetris_file(&pocket_sync);
        let adopted = [("game", "Tetris"), ("path", TETRIS_PATH), ("old", BETA)];
        let adopted = english().fill(Key::AdoptedReplacing, &adopted);
        assert_logged(&pocket_sync.lines, &adopted);
        assert!(!downloaded_tetris(&pocket_sync));
        assert!(!root.path().join(BETA).exists());
        let save = root.path().join(TETRIS_SAVE_PATH);
        assert_eq!(fs::read_to_string(save).unwrap(), "progress");
        let tetris = tetris_record(&root);
        let file = &tetris["files"][0];
        assert_eq!(
            (&file["path"], &file["romm_file_id"]),
            (&json!(TETRIS_PATH), &json!(31))
        );
        assert_eq!(tetris["save"], new_channel_save_record());
    }

    #[test]
    fn repair_changes_nothing_on_the_pocket_until_the_sync_goes_ahead() {
        let root = card_with_pong();
        let part = root.path().join("Assets/gb/common/Pong.gb.romm-sync.part");
        test_json::write_text(&part, "half a game");
        let mut pocket_sync = romm_with_collection();
        let answers = [
            "Connect",
            "Settings",
            "Server settings",
            "Repair",
            "Repair",
            "Cancel",
        ];
        let question = play(&root, &mut pocket_sync, &answers);
        assert_eq!(question, ui::menu(&english()));
        assert!(part.exists());
        let removed = english().fill(Key::LeftoverPartsRemoved, &[("count", "1")]);
        assert!(!pocket_sync.lines.contains(&removed));
        let mut pocket_sync = romm_with_collection();
        let answers = [
            "Connect",
            "Settings",
            "Server settings",
            "Repair",
            "Repair",
            "Sync",
        ];
        assert_eq!(
            play(&root, &mut pocket_sync, &answers),
            ui::menu(&english())
        );
        assert!(!part.exists());
        assert_logged(&pocket_sync.lines, &removed);
    }

    #[test]
    fn repair_counts_a_bios_file_romm_has_no_copy_of_as_on_the_pocket() {
        let root = signed_in_card();
        install_core_needing(&root, "gb", &["gb"], &["dmg_bios.bin"]);
        put_file(&root, DMG_BIOS_PATH, b"the user's own BIOS");
        let mut pocket_sync = romm_with_collection();
        pocket_sync.respond("GET", FIRMWARE, 200, "[]");
        assert_eq!(repair_with(&root, &mut pocket_sync), ui::menu(&english()));
        let on_pocket = english().fill(Key::BiosOnPocket, &[("count", "1")]);
        assert_logged(&pocket_sync.lines, &on_pocket);
        let not_in_romm = english().fill(Key::BiosNotInRomm, &[("paths", DMG_BIOS_PATH)]);
        assert!(!pocket_sync.lines.contains(&not_in_romm));
    }
}
