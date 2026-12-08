//! The messages exchanged with Pocket Sync, and the questions in them.

mod problems;
mod strings;

use extism_pdk::{FromBytes, Json, ToBytes};
pub use problems::file_error;

use crate::card::Setting;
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
pub const UNPAIR_FROM_SETTINGS: &str = "unpair-from-settings";
pub const GAMES_WITHOUT_CORE: &str = "games-without-core";
pub const UNLISTED_ZIPS: &str = "unlisted-zips";
pub const BIOS_FILES: &str = "bios-files";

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
    let query = match current {
        Some(current) => strings.fill(Key::ChangeServerQuery, &[("host", current)]),
        None => strings.get(Key::ServerQuery).into(),
    };
    PluginMessage::Text {
        name: SERVER.into(),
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

/// Asks before unpairing the Pocket, saying what it removes.
pub fn unpair(strings: &Strings) -> PluginMessage {
    unpair_question(strings, UNPAIR)
}

/// The question asked before unpairing, named `name`. It's asked from Options, Settings and the
/// new-device question under a name for each, since Cancel goes back to each.
fn unpair_question(strings: &Strings, name: &str) -> PluginMessage {
    choice::<UnpairChoice>(strings, name, strings.get(Key::UnpairQuery).into())
}

/// A button on the question asked when pairing gives the Pocket a new device.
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

/// Asks before unpairing the Pocket from the new device pairing just gave it.
pub fn unpair_new_device(strings: &Strings) -> PluginMessage {
    unpair_question(strings, UNPAIR_NEW_DEVICE)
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

/// A button in Settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingsChoice {
    /// Asks for this setting's value.
    Change(Setting),
    Unpair,
    Back,
}

impl Choices for SettingsChoice {
    // A button for each setting, in `Setting::ALL`'s order, then Unpair and Back.
    const ALL: &'static [Self] = &{
        let settings = Setting::ALL;
        let mut all = [SettingsChoice::Back; Setting::ALL.len() + 2];
        let mut index = 0;
        while index < settings.len() {
            all[index] = SettingsChoice::Change(settings[index]);
            index += 1;
        }
        all[settings.len()] = SettingsChoice::Unpair;
        all
    };

    fn label(self) -> Key {
        match self {
            SettingsChoice::Change(setting) => setting_name(setting),
            SettingsChoice::Unpair => Key::Unpair,
            SettingsChoice::Back => Key::Back,
        }
    }
}

/// A setting's question, and how it and Settings put the setting into words. Each setting has its
/// own words, as a language may word them differently for games, zips and BIOS files.
struct SettingQuestion {
    /// The question's name.
    name: &'static str,
    /// The setting's name, on its button in Settings: `BIOS files`.
    setting: Key,
    /// The question, with the setting's value as `{now}`.
    query: Key,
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
            setting: Key::WithoutCoreName,
            query: Key::WithoutCoreQuery,
            on: Key::WithoutCoreOn,
            off: Key::WithoutCoreOff,
            now_on: Key::WithoutCoreNowOn,
            now_off: Key::WithoutCoreNowOff,
        },
        Setting::UnlistedZips => SettingQuestion {
            name: UNLISTED_ZIPS,
            setting: Key::UnlistedZipsName,
            query: Key::UnlistedZipsQuery,
            on: Key::UnlistedZipsOn,
            off: Key::UnlistedZipsOff,
            now_on: Key::UnlistedZipsNowOn,
            now_off: Key::UnlistedZipsNowOff,
        },
        Setting::BiosFiles => SettingQuestion {
            name: BIOS_FILES,
            setting: Key::BiosFilesName,
            query: Key::BiosFilesQuery,
            on: Key::BiosFilesOn,
            off: Key::BiosFilesOff,
            now_on: Key::BiosFilesNowOn,
            now_off: Key::BiosFilesNowOff,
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

/// `key`'s line about `setting`, `on` or off, filling `{setting}` with its name and `{state}` with
/// its value: `BIOS files: copied.`
pub fn setting_line(strings: &Strings, key: Key, setting: Setting, on: bool) -> String {
    let name = strings.get(setting_name(setting));
    let state = strings.get(setting_state(setting, on));
    strings.fill(key, &[("setting", name), ("state", state)])
}

/// Settings, saying each setting's value: `on` says whether a setting is on.
pub fn settings(strings: &Strings, on: impl Fn(Setting) -> bool) -> PluginMessage {
    let values: Vec<String> = Setting::ALL
        .iter()
        .map(|&setting| setting_line(strings, Key::SettingValue, setting, on(setting)))
        .collect();
    let values = values.join(strings.get(Key::SettingsSeparator));
    let query = strings.fill(Key::SettingsQuery, &[("values", &values)]);
    choice::<SettingsChoice>(strings, SETTINGS, query)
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

/// Asks for `setting`'s value, saying it's now `on` or off.
pub fn setting(strings: &Strings, setting: Setting, on: bool) -> PluginMessage {
    let question = setting_question(setting);
    let now = strings.get(setting_state(setting, on));
    let query = strings.fill(question.query, &[("now", now)]);
    let labels = setting_choices(setting).map(|(_, label)| label);
    self::question(strings, question.name, query, labels)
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

/// Asks before unpairing the Pocket from Settings.
pub fn unpair_from_settings(strings: &Strings) -> PluginMessage {
    unpair_question(strings, UNPAIR_FROM_SETTINGS)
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
    }

    #[test]
    fn settings_say_each_settings_value_and_its_question_puts_the_usual_one_first() {
        let english = Strings::new("en-US");
        let PluginMessage::Choice { query, .. } =
            settings(&english, |setting| setting == Setting::UnlistedZips)
        else {
            panic!("Settings is a choice");
        };
        assert_eq!(
            query,
            "What would you like to change? Games without a core: skipped. \
             Zips RomM didn't list: downloaded and looked inside. BIOS files: skipped."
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
        ];
        let questions = questions.into_iter().chain(Setting::ALL.map(|setting| {
            setting_choices(setting)
                .iter()
                .map(|&(_, label)| label)
                .collect()
        }));
        let questions: Vec<Vec<Key>> = questions.collect();
        for (tag, _) in strings::LOCALES {
            let language = Strings::new(tag);
            for keys in &questions {
                let labels: BTreeSet<_> = keys.iter().map(|&key| language.get(key)).collect();
                assert_eq!(labels.len(), keys.len(), "{tag}: {labels:?}");
            }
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
