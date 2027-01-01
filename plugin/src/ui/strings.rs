//! Every string the user sees, looked up in the bundled `locales/<lang>/index.json` files. They follow
//! Pocket Sync's layout, so its translators and tools (inlang, Fink) work here too.

use std::collections::HashMap;

use extism_pdk::json::{self, Value};

/// The bundled translations, by language tag. English has every string; the others may leave some out
/// or empty, and those show in English.
pub(super) const LOCALES: &[(&str, &str)] = &[(
    "en",
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/locales/en/index.json"
    )),
)];

/// Declares `Key`, one variant per string, with its path in the locale files. One table keeps the
/// variants, their paths and the test list of every key from drifting apart.
macro_rules! keys {
    ($($key:ident => $path:literal,)*) => {
        /// A string the user sees.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub enum Key {
            $($key,)*
        }

        impl Key {
            #[cfg(test)]
            pub(super) const ALL: &'static [Key] = &[$(Key::$key,)*];

            /// Its path in the locale files.
            fn path(self) -> &'static str {
                match self {
                    $(Key::$key => $path,)*
                }
            }
        }
    };
}

keys! {
    ServerQuery => "server.query",
    ChangeServerQuery => "server.change_query",
    BadHost => "bad_server.query",
    TryAgain => "bad_server.try_again",
    Cancel => "bad_server.cancel",
    ConnectQuery => "connect.query",
    Connect => "connect.connect",
    Options => "connect.options",
    OptionsQuery => "options.query",
    ChangeServer => "options.change_server",
    Unpair => "options.unpair",
    Back => "options.back",
    UnpairQuery => "unpair.query",
    UnpairQueryWithFiles => "unpair.query_with_files",
    UnpairQueryManifestUnreadable => "unpair.query_manifest_unreadable",
    NewDeviceQuery => "new_device.query",
    OtherDeviceRecordsQuery => "new_device.other_device_records_query",
    PairAsNewDevice => "new_device.pair",
    MenuQuery => "menu.query",
    SyncNow => "menu.sync_now",
    ConfirmSyncQuery => "confirm_sync.query",
    ConfirmSyncQueryWithChanges => "confirm_sync.query_with_changes",
    Sync => "confirm_sync.sync",
    ShowDetails => "confirm_sync.show_details",
    Settings => "menu.settings",
    Exit => "menu.exit",
    SettingsMainQuery => "settings.main_query",
    SyncSettings => "settings.sync_settings",
    ServerSettings => "settings.server_settings",
    SettingUsualValue => "settings.usual_value",
    SettingOtherValue => "settings.other_value",
    SettingThreeValues => "settings.three_values",
    SettingCurrentValue => "settings.current_value",
    SettingDetail => "settings.detail",
    SystemSavesName => "settings.system_saves.name",
    SystemSavesPurpose => "settings.system_saves.purpose",
    SystemSavesDetails => "settings.system_saves.details",
    SystemSavesOverwrite => "settings.system_saves.overwrite",
    SystemSavesCreateNew => "settings.system_saves.create_new",
    SystemSavesOff => "settings.system_saves.off",
    SystemSavesNowOverwrite => "settings.system_saves.now_overwrite",
    SystemSavesNowCreateNew => "settings.system_saves.now_create_new",
    SystemSavesNowOff => "settings.system_saves.now_off",
    MemoriesName => "settings.memories.name",
    MemoriesPurpose => "settings.memories.purpose",
    MemoriesDetails => "settings.memories.details",
    MemoriesOff => "settings.memories.off",
    MemoriesSynced => "settings.memories.synced",
    MemoriesEverything => "settings.memories.everything",
    MemoriesNowOff => "settings.memories.now_off",
    MemoriesNowSynced => "settings.memories.now_synced",
    MemoriesNowEverything => "settings.memories.now_everything",
    Games => "settings.games",
    ChangeCollection => "settings.change_collection",
    Repair => "settings.repair",
    RepairQuery => "repair.query",
    ServerValue => "settings.server",
    CollectionValue => "settings.collection",
    NoCollectionChosen => "settings.no_collection",
    CollectionQuery => "collection.query",
    CollectionNow => "collection.now",
    CollectionPage => "collection.page",
    UseAnaloguePocket => "collection.use_analogue_pocket",
    MoreCollections => "collection.more",
    PreviousCollections => "collection.previous",
    CollectionWithId => "collection.with_id",
    UnnamedCollection => "collection.unnamed",
    WithoutCoreName => "settings.games_without_core.name",
    WithoutCorePurpose => "settings.games_without_core.purpose",
    WithoutCoreDetails => "settings.games_without_core.details",
    WithoutCoreOn => "settings.games_without_core.on",
    WithoutCoreOff => "settings.games_without_core.off",
    WithoutCoreNowOn => "settings.games_without_core.now_on",
    WithoutCoreNowOff => "settings.games_without_core.now_off",
    UnlistedZipsName => "settings.unlisted_zips.name",
    UnlistedZipsPurpose => "settings.unlisted_zips.purpose",
    UnlistedZipsDetails => "settings.unlisted_zips.details",
    UnlistedZipsOn => "settings.unlisted_zips.on",
    UnlistedZipsOff => "settings.unlisted_zips.off",
    UnlistedZipsNowOn => "settings.unlisted_zips.now_on",
    UnlistedZipsNowOff => "settings.unlisted_zips.now_off",
    BiosFilesName => "settings.bios_files.name",
    BiosFilesPurpose => "settings.bios_files.purpose",
    BiosFilesDetails => "settings.bios_files.details",
    BiosFilesOn => "settings.bios_files.on",
    BiosFilesOff => "settings.bios_files.off",
    BiosFilesNowOn => "settings.bios_files.now_on",
    BiosFilesNowOff => "settings.bios_files.now_off",
    SavesName => "settings.saves.name",
    SavesPurpose => "settings.saves.purpose",
    SavesDetails => "settings.saves.details",
    SavesOn => "settings.saves.on",
    SavesOff => "settings.saves.off",
    SavesNowOn => "settings.saves.now_on",
    SavesNowOff => "settings.saves.now_off",
    HeadingLine => "headings.line",
    SectionLine => "headings.section",
    StartingSync => "headings.starting_sync",
    SyncComplete => "headings.sync_complete",
    StartingRepair => "headings.starting_repair",
    RepairComplete => "headings.repair_complete",
    StartingUnpair => "headings.unpairing",
    UnpairComplete => "headings.unpair_complete",
    Summary => "headings.summary",
    SectionCheckingGames => "sections.checking_games",
    SectionCheckingBios => "sections.checking_bios",
    SectionSyncingSaves => "sections.syncing_saves",
    SectionBackingUpSystemSaves => "sections.backing_up_system_saves",
    SectionBackingUpMemories => "sections.backing_up_memories",
    SectionCleaningUp => "sections.cleaning_up",
    SectionRemovingGames => "sections.removing_games",
    SectionRenamingGames => "sections.renaming_games",
    SectionRecordingFiles => "sections.recording_files",
    SectionCopyingBios => "sections.copying_bios",
    SectionCopyingGames => "sections.copying_games",
    SummaryGames => "summary.games",
    SummaryPlatform => "summary.platform",
    SummaryTotal => "summary.total",
    SummaryBios => "summary.bios",
    SummarySaves => "summary.saves",
    SummarySystemSaves => "summary.system_saves",
    SummaryMemories => "summary.memories",
    NeoGeo => "systems.neo_geo",
    GameCom => "systems.game_com",
    Atari7800 => "systems.atari_7800",
    Atari2600 => "systems.atari_2600",
    SettingSaved => "log.setting_saved",
    SystemSavesSettingSaved => "log.system_saves_setting_saved",
    SettingNotSaved => "log.setting_not_saved",
    NotAPocketCard => "log.not_a_pocket_card",
    PocketIdUnreadable => "log.pocket_id_unreadable",
    PocketIdMismatch => "log.pocket_id_mismatch",
    PocketIdNotSaved => "log.pocket_id_not_saved",
    ServerFileUnreadable => "log.server_file_unreadable",
    ServerFileNotSaved => "log.server_file_not_saved",
    BadSavedHost => "log.bad_saved_host",
    Connecting => "log.connecting",
    Connected => "log.connected",
    NoResponse => "log.no_response",
    NotRomm => "log.not_romm",
    RommTooOld => "log.romm_too_old",
    UnexpectedAnswer => "log.unexpected_answer",
    SignedIn => "log.signed_in",
    SignInRejected => "log.sign_in_rejected",
    Pairing => "log.pairing",
    PairingLink => "log.pairing_link",
    PairingDenied => "log.pairing_denied",
    PairingExpired => "log.pairing_expired",
    PairingBusy => "log.pairing_busy",
    Paired => "log.paired",
    NewDeviceCancelled => "log.new_device_cancelled",
    OtherDeviceRecordsCancelled => "log.other_device_records_cancelled",
    RecordsCleared => "log.records_cleared",
    ManifestReplaced => "log.manifest_replaced",
    ManifestBackupLeft => "log.manifest_backup_left",
    RecordsNotCleared => "log.records_not_cleared",
    SignInNotSaved => "log.sign_in_not_saved",
    PermissionsMissing => "log.permissions_missing",
    GamesOff => "log.games_off",
    CollectionOff => "log.collection_off",
    SavesNotAllowed => "log.saves_not_allowed",
    BiosOff => "log.bios_off",
    NotPaired => "log.not_paired",
    Unpairing => "log.unpairing",
    Unpaired => "log.unpaired",
    UnpairRejected => "log.unpair_rejected",
    UnpairNotAllowed => "log.unpair_not_allowed",
    UnpairNoDevice => "log.unpair_no_device",
    ManifestUnreadableAtUnpair => "log.manifest_unreadable_at_unpair",
    FilesLeftOnPocket => "log.files_left_on_pocket",
    RemovingFiles => "log.removing_files",
    FileNotRemoved => "log.file_not_removed",
    GamesRemoved => "log.games_removed",
    NotInAssets => "log.not_in_assets",
    NotInAssetsKept => "log.not_in_assets_kept",
    BiosRemoved => "log.bios_removed",
    ManifestNotDeleted => "log.manifest_not_deleted",
    ServerFileNotDeleted => "log.server_file_not_deleted",
    ReadingCollection => "log.reading_collection",
    CollectionGone => "log.collection_gone",
    CollectionGames => "log.collection_games",
    ReadingCollections => "log.reading_collections",
    AllCollectionsListed => "log.all_collections_listed",
    CreatingCollection => "log.creating_collection",
    CollectionChosen => "log.collection_chosen",
    CollectionNotSaved => "log.collection_not_saved",
    CollectionExists => "log.collection_exists",
    ManifestUnreadable => "log.manifest_unreadable",
    ManifestBackupUnreadable => "log.manifest_backup_unreadable",
    ManifestFromBackup => "log.manifest_from_backup",
    ManifestFromBackupUnreadable => "log.manifest_from_backup_unreadable",
    ManifestNotSaved => "log.manifest_not_saved",
    CoresUnreadable => "log.cores_unreadable",
    CoreEntryUnreadable => "log.core_entry_unreadable",
    CoreNameUnreadable => "log.core_name_unreadable",
    CoreFileMissing => "log.core_file_missing",
    CoreUnreadable => "log.core_unreadable",
    InstanceJsonsUnreadable => "log.instance_jsons_unreadable",
    InstanceJsonEntryUnreadable => "log.instance_json_entry_unreadable",
    InstanceJsonNameUnreadable => "log.instance_json_name_unreadable",
    InstanceJsonUnreadable => "log.instance_json_unreadable",
    InstanceJsonNotPlain => "log.instance_json_not_plain",
    InstanceJsonNoFiles => "log.instance_json_no_files",
    PocketPlatforms => "log.pocket_platforms",
    NoPocketPlatforms => "log.no_pocket_platforms",
    CopyingWithoutCore => "log.copying_without_core",
    UnzippingUnlistedZips => "log.unzipping_unlisted_zips",
    NotCopyingBios => "log.not_copying_bios",
    NotSyncingSaves => "log.not_syncing_saves",
    SystemNotSynced => "log.system_not_synced",
    NoCore => "log.no_core",
    RegionOrderUnread => "log.region_order_unread",
    GamePhysical => "log.game_physical",
    GameMissing => "log.game_missing",
    NoGameFile => "log.no_game_file",
    ZipNotListed => "log.zip_not_listed",
    SeveralGameFiles => "log.several_game_files",
    UnusableName => "log.unusable_name",
    SamePath => "log.same_path",
    NoNeoGeoCore => "log.no_neo_geo_core",
    NeoGeoCoreUnread => "log.neo_geo_core_unread",
    NotDarksoft => "log.not_darksoft",
    NoInstanceJson => "log.no_instance_json",
    SetLacksFiles => "log.set_lacks_files",
    InTheWay => "log.in_the_way",
    DetailsRemoving => "log.details_removing",
    DetailsCopying => "log.details_copying",
    DetailsUpdating => "log.details_updating",
    DetailsRenaming => "log.details_renaming",
    DetailsBios => "log.details_bios",
    SyncCancelled => "log.sync_cancelled",
    RemovingGame => "log.removing_game",
    GameNotRemoved => "log.game_not_removed",
    GamesRemovedOf => "log.games_removed_of",
    RenamingGame => "log.renaming_game",
    RenameBlocked => "log.rename_blocked",
    GameNotRenamed => "log.game_not_renamed",
    GamesRenamed => "log.games_renamed",
    SaveMoved => "log.save_moved",
    SaveInTheWay => "log.save_in_the_way",
    SaveNameTaken => "log.save_name_taken",
    SaveNotMoved => "log.save_not_moved",
    Updating => "log.updating",
    Replacing => "log.replacing",
    GameNotUpdated => "log.game_not_updated",
    OldFileNotRemoved => "log.old_file_not_removed",
    GamesOnPocket => "log.games_on_pocket",
    NothingToCopy => "log.nothing_to_copy",
    GamesToCopy => "log.games_to_copy",
    Downloaded => "log.downloaded",
    EndDone => "log.end_done",
    EndFailed => "log.end_failed",
    MarkedFailed => "log.marked_failed",
    ReAdding => "log.re_adding",
    ReAddingFiles => "log.re_adding_files",
    UpdatingFiles => "log.updating_files",
    RepairingFiles => "log.repairing_files",
    AdoptedFiles => "log.adopted_files",
    RenamingFolder => "log.renaming_folder",
    FolderRenameBlocked => "log.folder_rename_blocked",
    CopyingGame => "log.copying_game",
    CopyingGameFromZip => "log.copying_game_from_zip",
    CopyingGameFromUnlistedZip => "log.copying_game_from_unlisted_zip",
    UnzippedTo => "log.unzipped_to",
    GameNotCopied => "log.game_not_copied",
    FileGoneFromRomm => "log.file_gone_from_romm",
    DownloadWrongSize => "log.download_wrong_size",
    DownloadWrongHash => "log.download_wrong_hash",
    GameZipUnreadable => "log.game_zip_unreadable",
    ZipNotDarksoft => "log.zip_not_darksoft",
    NotInZip => "log.not_in_zip",
    WrongMember => "log.wrong_member",
    NoFileInZip => "log.no_file_in_zip",
    SeveralInZip => "log.several_in_zip",
    FileInTheWay => "log.file_in_the_way",
    CopyingStopped => "log.copying_stopped",
    ManifestNotSavedAtEnd => "log.manifest_not_saved_at_end",
    SyncNotRecorded => "log.sync_not_recorded",
    InTheWayRepair => "log.in_the_way_repair",
    LeftoverPartsRemoved => "log.leftover_parts_removed",
    RecordDropped => "log.record_dropped",
    BiosRecordDropped => "log.bios_record_dropped",
    SharedRecordDropped => "log.shared_record_dropped",
    Adopted => "log.adopted",
    AdoptedReplacing => "log.adopted_replacing",
    NoHash => "log.no_hash",
    NotReadBack => "log.not_read_back",
    Repairing => "log.repairing",
    BiosAdopted => "log.bios_adopted",
    BiosNoHash => "log.bios_no_hash",
    BiosInTheWay => "log.bios_in_the_way",
    BiosNotReadBack => "log.bios_not_read_back",
    BiosRepairing => "log.bios_repairing",
    GamesCopied => "log.games_copied",
    BiosOnPocket => "log.bios_on_pocket",
    BiosMissing => "log.bios_missing",
    FirmwareUnread => "log.firmware_unread",
    SystemsUnread => "log.systems_unread",
    PermissionNeeded => "log.permission_needed",
    BiosNotKnown => "log.bios_not_known",
    SeveralBios => "log.several_bios",
    BiosToCopy => "log.bios_to_copy",
    BiosReAdding => "log.bios_re_adding",
    CopyingBios => "log.copying_bios",
    BiosNotCopied => "log.bios_not_copied",
    BiosCopyingStopped => "log.bios_copying_stopped",
    BiosNotInRomm => "log.bios_not_in_romm",
    NoNeoGeoZip => "log.no_neo_geo_zip",
    NotInNeoGeoZip => "log.not_in_neo_geo_zip",
    BiosCopied => "log.bios_copied",
    ReadingRommMemoryCards => "log.reading_romm_memory_cards",
    RommMemoryCardsUnread => "log.romm_memory_cards_unread",
    SystemSavesNotAllowed => "log.system_saves_not_allowed",
    SystemSaveUnread => "log.system_save_unread",
    BackingUpSystemSave => "log.backing_up_system_save",
    SystemSaveNotBackedUp => "log.system_save_not_backed_up",
    SystemSaveDownload => "log.system_save_download",
    SystemSavesInRomm => "log.system_saves_in_romm",
    ReadingStates => "log.reading_states",
    StatesUnread => "log.states_unread",
    MemoriesNotAllowed => "log.memories_not_allowed",
    MemoriesUnlisted => "log.memories_unlisted",
    MemoryNameNotText => "log.memory_name_not_text",
    MemoryUnread => "log.memory_unread",
    MemoryNamesNoGame => "log.memory_names_no_game",
    LookingForGames => "log.looking_for_games",
    MemoriesFitSeveral => "log.memories_fit_several",
    MemoriesGameNotFound => "log.memories_game_not_found",
    MemoriesNotSearched => "log.memories_not_searched",
    BackingUpMemories => "log.backing_up_memories",
    MemoryNotUploaded => "log.memory_not_uploaded",
    MemoriesPartlyBackedUp => "log.memories_partly_backed_up",
    MemoriesNotLabelled => "log.memories_not_labelled",
    MemoriesLeftOut => "log.memories_left_out",
    MemoriesLeftOutGame => "log.memories_left_out_game",
    MemoriesInRomm => "log.memories_in_romm",
    ReadingSaves => "log.reading_saves",
    SavesUnread => "log.saves_unread",
    SaveShared => "log.save_shared",
    SaveFileNotHashed => "log.save_file_not_hashed",
    SaveFileGone => "log.save_file_gone",
    SaveWaitsForFile => "log.save_waits_for_file",
    SaveFileGoneLeaving => "log.save_file_gone_leaving",
    GameHeld => "log.game_held",
    GameHeldUnsynced => "log.game_held_unsynced",
    HeldPathTaken => "log.held_path_taken",
    SaveUploaded => "log.save_uploaded",
    SaveAlreadyInRomm => "log.save_already_in_romm",
    SaveDownloaded => "log.save_downloaded",
    SaveDownloadedBackedUp => "log.save_downloaded_backed_up",
    SaveDeleted => "log.save_deleted",
    SaveRecordDropped => "log.save_record_dropped",
    SaveIdentical => "log.save_identical",
    SaveNotAFile => "log.save_not_a_file",
    SaveNotPocketSave => "log.save_not_pocket_save",
    SaveKeptPockets => "log.save_kept_pockets",
    SaveKeptDeletion => "log.save_kept_deletion",
    SaveUsedRomms => "log.save_used_romms",
    SaveUsedRommsBackedUp => "log.save_used_romms_backed_up",
    SaveUsedRommsDeletion => "log.save_used_romms_deletion",
    SaveChangedAgain => "log.save_changed_again",
    SavePocketsBecameCurrent => "log.save_pockets_became_current",
    SavePocketChanged => "log.save_pocket_changed",
    AnsweringConflict => "log.answering_conflict",
    SaveConflictSkipped => "log.save_conflict_skipped",
    SaveConflictQuery => "save_conflict.query",
    SaveConflictPocketChanged => "save_conflict.pocket_changed",
    SaveConflictPocketDeleted => "save_conflict.pocket_deleted",
    SaveConflictPocketNew => "save_conflict.pocket_new",
    SaveConflictRommChanged => "save_conflict.romm_changed",
    SaveConflictRommDeleted => "save_conflict.romm_deleted",
    SaveConflictRommNew => "save_conflict.romm_new",
    SaveConflictTime => "save_conflict.time",
    KeepPockets => "save_conflict.keep_pockets",
    UseRomms => "save_conflict.use_romms",
    SkipForNow => "save_conflict.skip",
    KeepPocketsForAll => "save_conflict.keep_pockets_for_all",
    UseRommsForAll => "save_conflict.use_romms_for_all",
    SaveLooksLikeZip => "log.save_looks_like_zip",
    SaveDownloadWrongHash => "log.save_download_wrong_hash",
    SaveGoneFromRomm => "log.save_gone_from_romm",
    SaveNotSynced => "log.save_not_synced",
    SaveNotBackedUp => "log.save_not_backed_up",
    SaveNotRecorded => "log.save_not_recorded",
    SizeMb => "size.mb",
    SizeKb => "size.kb",
    NotJson => "problem.not_json",
    EndsEarly => "problem.ends_early",
    NotObject => "problem.not_object",
    FieldMissing => "problem.field_missing",
    BadValue => "problem.bad_value",
    NotFound => "problem.not_found",
    NotAllowed => "problem.not_allowed",
    CardFull => "problem.card_full",
    CardReadOnly => "problem.card_read_only",
    Exists => "problem.exists",
    WrongSizeWritten => "problem.wrong_size_written",
    SystemError => "problem.system_error",
    UnknownError => "problem.unknown_error",
    ComputerFull => "problem.computer_full",
    ComputerNotAllowed => "problem.computer_not_allowed",
    ComputerError => "problem.computer_error",
    ComputerUnknownError => "problem.computer_unknown_error",
    BackupFull => "problem.backup_full",
    BackupNotAllowed => "problem.backup_not_allowed",
    BackupError => "problem.backup_error",
    BackupUnknownError => "problem.backup_unknown_error",
    NoRun => "error.no_run",
}

/// The strings for one language.
pub struct Strings(HashMap<String, String>);

impl Strings {
    /// The strings for `locale`, such as `de-AT`. Each comes from the most specific bundled file that
    /// has it, so `de-AT` falls back to `de`, then English.
    pub fn new(locale: &str) -> Self {
        Self::with_locales(locale, LOCALES)
    }

    pub(super) fn with_locales(locale: &str, locales: &[(&str, &str)]) -> Self {
        let mut strings = HashMap::new();
        for tag in fallbacks(locale).iter().rev() {
            if let Some((_, file)) = locales.iter().find(|(t, _)| t == tag) {
                flatten(
                    "",
                    json::from_str(file).expect("locale files are JSON"),
                    &mut strings,
                );
            }
        }
        Strings(strings)
    }

    /// The string for `key`. Panics if English doesn't have it, which the tests rule out.
    pub fn get(&self, key: Key) -> &str {
        self.0
            .get(key.path())
            .unwrap_or_else(|| panic!("English has no {}", key.path()))
    }

    /// The string for `key`, with each `{name}` in it replaced by its value in `values`. It's
    /// filled in one pass, so a value holding a `{name}` of its own, such as a collection named
    /// `{host} games`, is never filled in too. A `{name}` with no value stays as it is.
    pub fn fill(&self, key: Key, values: &[(&str, &str)]) -> String {
        let mut rest = self.get(key);
        let mut filled = String::with_capacity(rest.len());
        while let Some(open) = rest.find('{') {
            filled.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let placeholder = after.find('}').and_then(|close| {
                let name = &after[..close];
                let value = values.iter().find(|(named, _)| *named == name)?.1;
                Some((value, close))
            });
            match placeholder {
                Some((value, close)) => {
                    filled.push_str(value);
                    rest = &after[close + 1..];
                }
                None => {
                    filled.push('{');
                    rest = after;
                }
            }
        }
        filled.push_str(rest);
        filled
    }
}

/// The tags to look in, most specific first: `zh-Hans-CN` gives `zh-Hans-CN`, `zh-Hans`, `zh`, `en`.
/// Takes `_` as well as `-`.
fn fallbacks(locale: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut tag = locale.replace('_', "-");
    while !tag.is_empty() {
        tags.push(tag.clone());
        tag.truncate(tag.rfind('-').unwrap_or(0));
    }
    if !tags.iter().any(|tag| tag == "en") {
        tags.push("en".into());
    }
    tags
}

/// Adds the strings in `value` to `strings` under dotted paths, such as `menu.query`.
fn flatten(path: &str, value: Value, strings: &mut HashMap<String, String>) {
    match value {
        // Translation tools write untranslated strings as "", so it falls back like a missing one.
        Value::String(string) if string.is_empty() => {}
        Value::String(string) => {
            strings.insert(path.into(), string);
        }
        Value::Object(object) => {
            for (name, value) in object {
                let path = if path.is_empty() {
                    name
                } else {
                    format!("{path}.{name}")
                };
                flatten(&path, value, strings);
            }
        }
        // Locale files hold only objects and strings.
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_fall_back_to_shorter_tags_then_english() {
        assert_eq!(
            fallbacks("zh-Hans-CN"),
            ["zh-Hans-CN", "zh-Hans", "zh", "en"]
        );
        assert_eq!(fallbacks("en_US"), ["en-US", "en"]);
        assert_eq!(fallbacks("en"), ["en"]);
        assert_eq!(fallbacks(""), ["en"]);
    }

    #[test]
    fn each_string_comes_from_the_most_specific_file_that_has_it() {
        let locales = [
            ("en", r#"{"a": {"b": "color", "c": "gray"}}"#),
            ("en-GB", r#"{"a": {"b": "colour"}}"#),
        ];
        let british = Strings::with_locales("en-GB", &locales);
        assert_eq!((&*british.0["a.b"], &*british.0["a.c"]), ("colour", "gray"));
        let french = Strings::with_locales("fr-FR", &locales);
        assert_eq!(french.0["a.b"], "color");
    }

    #[test]
    fn empty_strings_fall_back_to_english() {
        let locales = [("en", r#"{"a": "Exit"}"#), ("de", r#"{"a": ""}"#)];
        assert_eq!(Strings::with_locales("de", &locales).0["a"], "Exit");
    }

    #[test]
    fn placeholders_are_filled_in() {
        let english = Strings::new("en");
        let line = english.fill(
            Key::RommTooOld,
            &[
                ("host", "https://romm.example.com"),
                ("version", "5.3.2"),
                ("minimum", "5.5"),
            ],
        );
        assert!(
            line.contains("https://romm.example.com")
                && line.contains("5.3.2")
                && line.contains("5.5"),
            "{line}"
        );
        assert!(!line.contains('{'), "{line}");
    }

    #[test]
    fn a_value_is_never_filled_in_again() {
        let english = Strings::new("en");
        let line = english.fill(
            Key::ReadingCollection,
            &[
                ("collection", "{host} games"),
                ("host", "https://romm.example.com"),
            ],
        );
        assert_eq!(
            line,
            "Reading the {host} games collection on https://romm.example.com…"
        );
        let unnamed = english.fill(Key::CollectionWithId, &[("id", "3")]);
        assert_eq!(unnamed, "{collection} (#3)");
    }

    // Every language falls back to English, so this is what keeps `get` from panicking.
    #[test]
    fn english_has_every_string() {
        let english = Strings::new("en");
        for key in Key::ALL {
            assert!(
                english.0.contains_key(key.path()),
                "{key:?} is missing or empty in English"
            );
        }
    }

    #[test]
    fn translations_only_have_strings_english_has() {
        let english = Strings::new("en");
        for (tag, file) in LOCALES {
            let mut strings = HashMap::new();
            flatten("", json::from_str(file).unwrap(), &mut strings);
            for path in strings.keys() {
                assert!(english.0.contains_key(path), "{tag}: {path}");
            }
        }
    }
}
