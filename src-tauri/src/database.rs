pub(crate) mod backup;
mod compatibility;
mod games;
mod launch_profiles;
mod library_organization;
mod migrations;
mod modding;
mod sessions;
mod settings;
pub(crate) use games::{
    GAME_COLUMNS, game_from_row, required_name, snapshot_and_close_sessions_for_game,
};
pub(crate) use launch_profiles::{LaunchOverrides, LaunchProfiles};
pub(crate) use library_organization::{CreatedCollection, LibraryOrganization, PlayStatus};
use migrations::migrate;
pub(crate) use modding::{
    GameModding, MAX_PROFILE_NAME_CHARS, ModProfile, ModProfileSwap, ProfileMod, StagingKind,
    SwapPhase,
};
pub(crate) use sessions::GameSession;
#[cfg(test)]
pub(crate) use sessions::RunningGamePresence;

use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const THEME_KEY: &str = "theme";
const STEAM_LIBRARY_POLL_MINUTES_KEY: &str = "steam_library_poll_minutes";
const DOWNLOAD_BANDWIDTH_LIMIT_KEY: &str = "download_bandwidth_limit_bytes_per_second";
const DEFAULT_STEAM_LIBRARY_POLL_MINUTES: u32 = 30;
const MIN_STEAM_LIBRARY_POLL_MINUTES: u32 = 5;
const MAX_STEAM_LIBRARY_POLL_MINUTES: u32 = 120;
pub(crate) const SCHEMA_VERSION: i64 = 52;
pub(crate) const DATABASE_FILE_NAME: &str = "legio.sqlite3";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SteamLaunchConfig {
    pub arguments: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct NativeLaunchConfig {
    pub arguments: Vec<String>,
    pub working_directory: Option<String>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsRenderer {
    #[default]
    RunnerDefault,
    WineD3d,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum WaylandMode {
    #[default]
    RunnerDefault,
    Disabled,
    Native,
}

/// Persisted defaults for Linux compatibility launches.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CompatibilityDefaults {
    pub runner_path: Option<String>,
    /// Root directory where generated per-game prefixes are stored.
    pub prefix_root: Option<String>,
    pub arguments_before: Vec<String>,
    pub arguments_after: Vec<String>,
    /// Legacy persisted field; global working directories are intentionally ignored.
    pub working_directory: Option<String>,
    pub environment: BTreeMap<String, String>,
    pub dll_overrides: BTreeMap<String, String>,
    pub graphics_renderer: GraphicsRenderer,
    pub wayland: WaylandMode,
    pub debug_logging: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct LinuxPerformance {
    pub game_mode: bool,
    pub mangohud: bool,
    pub gamescope: Option<GamescopeConfig>,
    /// Command prefix placed directly before the game command.
    pub wrapper: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct GamescopeConfig {
    pub width: Option<u16>,
    pub height: Option<u16>,
    pub fps: Option<u16>,
}

impl LinuxPerformance {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self
            .wrapper
            .first()
            .is_some_and(|program| program.trim().is_empty())
        {
            return Err("Custom wrapper command needs a program name".to_owned());
        }
        if self
            .wrapper
            .iter()
            .any(|argument| argument.chars().any(char::is_control))
        {
            return Err("Custom wrapper command cannot contain control characters".to_owned());
        }
        if let Some(config) = &self.gamescope {
            if config.width.is_some() != config.height.is_some()
                || config
                    .width
                    .is_some_and(|value| !(64..=8192).contains(&value))
                || config
                    .height
                    .is_some_and(|value| !(64..=8192).contains(&value))
            {
                return Err(
                    "Gamescope resolution needs both dimensions between 64 and 8192".to_owned(),
                );
            }
            if config.fps.is_some_and(|value| !(1..=360).contains(&value)) {
                return Err("Gamescope frame limit must be between 1 and 360 FPS".to_owned());
            }
        }
        Ok(())
    }
}

/// Per-game compatibility values. `None` inherits the global default; an empty
/// string or argument list clears an inherited scalar or list. Nonempty
/// environment and DLL maps replace matching keys and retain other default
/// keys; an empty map clears the full inherited map.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GameCompatibilityOverrides {
    pub launch_via_steam: Option<bool>,
    pub runner_path: Option<String>,
    /// Exact prefix directory for this game, overriding the global prefix root.
    pub prefix_path: Option<String>,
    pub arguments_before: Option<Vec<String>>,
    pub arguments_after: Option<Vec<String>>,
    pub working_directory: Option<String>,
    pub environment: Option<BTreeMap<String, String>>,
    pub dll_overrides: Option<BTreeMap<String, String>>,
    pub graphics_renderer: Option<GraphicsRenderer>,
    pub wayland: Option<WaylandMode>,
    pub debug_logging: Option<bool>,
    pub online_fix: Option<bool>,
    pub linux_performance: LinuxPerformance,
}

/// Compatibility values after applying a game's overrides to global defaults.
/// Prefixes use the global root unless `prefix_path` names a game-specific path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct EffectiveCompatibilityConfig {
    pub runner_path: Option<String>,
    pub prefix_root: Option<String>,
    pub prefix_path: Option<String>,
    pub arguments_before: Vec<String>,
    pub arguments_after: Vec<String>,
    pub working_directory: Option<String>,
    pub environment: BTreeMap<String, String>,
    pub dll_overrides: BTreeMap<String, String>,
    pub graphics_renderer: GraphicsRenderer,
    pub wayland: WaylandMode,
    pub debug_logging: bool,
    pub online_fix: bool,
    pub linux_performance: LinuxPerformance,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedCompatibilityOptions {
    pub runner: String,
    pub version: String,
    pub launch_via_steam: bool,
    pub graphics_renderer: GraphicsRenderer,
    pub wayland: WaylandMode,
    pub debug_logging: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[serde(
        alias = "eggplant",
        alias = "ocean",
        alias = "forest",
        alias = "amber",
        alias = "custom"
    )]
    System,
    Dark,
    Light,
    Bronze,
    Crimson,
    Steel,
    Emerald,
    Sand,
    Midnight,
    Violet,
    Contrast,
    Oled,
    Frost,
}

impl Theme {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "system" | "eggplant" | "ocean" | "forest" | "amber" | "custom" => Ok(Self::System),
            "dark" => Ok(Self::Dark),
            "light" => Ok(Self::Light),
            "bronze" => Ok(Self::Bronze),
            "crimson" => Ok(Self::Crimson),
            "steel" => Ok(Self::Steel),
            "emerald" => Ok(Self::Emerald),
            "sand" => Ok(Self::Sand),
            "midnight" => Ok(Self::Midnight),
            "violet" => Ok(Self::Violet),
            "contrast" => Ok(Self::Contrast),
            "oled" => Ok(Self::Oled),
            "frost" => Ok(Self::Frost),
            _ => Err(format!("stored theme is invalid: {value}")),
        }
    }

    fn as_str(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Bronze => "bronze",
            Self::Crimson => "crimson",
            Self::Steel => "steel",
            Self::Emerald => "emerald",
            Self::Sand => "sand",
            Self::Midnight => "midnight",
            Self::Violet => "violet",
            Self::Contrast => "contrast",
            Self::Oled => "oled",
            Self::Frost => "frost",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub discord_presence: crate::discord_presence::PresenceSettings,
    #[serde(default = "default_true")]
    pub onboarding_completed: bool,
    pub theme: Theme,
    #[serde(default)]
    pub appearance: crate::appearance::Appearance,
    #[serde(default)]
    pub language: crate::locale::LanguagePreference,
    #[serde(default = "default_steam_library_poll_minutes")]
    pub steam_library_poll_minutes: u32,
    #[serde(default = "default_true")]
    pub sync_steam_games: bool,
    #[serde(default)]
    pub store_sort: crate::catalog::CatalogSort,
    #[serde(default)]
    pub store_availability: crate::catalog::CatalogAvailability,
    #[serde(default)]
    pub download_path: Option<String>,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default = "default_true")]
    pub hide_on_game_start: bool,
    #[serde(default)]
    pub launch_on_system_start: bool,
    #[serde(default)]
    pub launch_minimized: bool,
    #[serde(default)]
    pub launch_in_library: bool,
    #[serde(default = "default_true")]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub library_portrait: bool,
    #[serde(default)]
    pub library_view: LibraryViewPreferences,
    #[serde(default)]
    pub automatic_game_updates: bool,
    #[serde(default = "default_true")]
    pub download_while_playing: bool,
    #[serde(default = "default_true")]
    pub download_notifications: bool,
    #[serde(default = "default_true")]
    pub verify_verified_downloads: bool,
    #[serde(default)]
    pub diagnostics_enabled: bool,
    #[serde(default)]
    pub application_logging_enabled: bool,
    #[serde(default)]
    pub defer_extraction_while_playing: bool,
    #[serde(default)]
    pub thunderstore_links_enabled: bool,
    #[serde(default = "default_true")]
    pub automatic_update_check: bool,
    #[serde(default)]
    pub preview_updates: bool,
    #[serde(default)]
    pub last_seen_version: Option<String>,
    #[serde(default)]
    pub pending_update_notes: Option<PendingUpdateNotes>,
}

/// Release notes kept across the restart that installs their version.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PendingUpdateNotes {
    pub version: String,
    pub notes: String,
}

const MAX_UPDATE_NOTES_CHARS: usize = 20_000;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum LibraryViewMode {
    #[default]
    Grid,
    List,
    Shelves,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum LibrarySortKey {
    #[default]
    Name,
    Playtime,
    LastPlayed,
    Added,
    Origin,
}

pub const MIN_LIBRARY_COVER_SCALE: u8 = 70;
pub const MAX_LIBRARY_COVER_SCALE: u8 = 150;

/// Library layout, sort and filters. Fields that are no longer used, such as the old collection filter, are ignored on load.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct LibraryViewPreferences {
    pub mode: LibraryViewMode,
    pub sort: LibrarySortKey,
    pub descending: bool,
    /// Grid tile width as a percentage of the default width.
    pub cover_scale: u8,
    pub favorites_only: bool,
    pub play_status: Option<PlayStatus>,
}

impl Default for LibraryViewPreferences {
    fn default() -> Self {
        Self {
            mode: LibraryViewMode::default(),
            sort: LibrarySortKey::default(),
            descending: false,
            cover_scale: 100,
            favorites_only: false,
            play_status: None,
        }
    }
}

fn validate_library_view(preferences: &LibraryViewPreferences) -> Result<(), String> {
    if !(MIN_LIBRARY_COVER_SCALE..=MAX_LIBRARY_COVER_SCALE).contains(&preferences.cover_scale) {
        return Err(format!(
            "Library cover size must be between {MIN_LIBRARY_COVER_SCALE} and {MAX_LIBRARY_COVER_SCALE} percent"
        ));
    }
    Ok(())
}

fn default_steam_library_poll_minutes() -> u32 {
    DEFAULT_STEAM_LIBRARY_POLL_MINUTES
}

fn validate_steam_library_poll_minutes(minutes: u32) -> Result<(), String> {
    if (MIN_STEAM_LIBRARY_POLL_MINUTES..=MAX_STEAM_LIBRARY_POLL_MINUTES).contains(&minutes) {
        Ok(())
    } else {
        Err(format!(
            "Steam library poll interval must be between {MIN_STEAM_LIBRARY_POLL_MINUTES} and {MAX_STEAM_LIBRARY_POLL_MINUTES} minutes"
        ))
    }
}

impl Settings {
    /// The directory that holds downloads and installs: the custom download path or the app data directory.
    pub(crate) fn storage_root(&self, data_dir: &Path) -> std::path::PathBuf {
        self.download_path
            .as_ref()
            .map_or_else(|| data_dir.to_path_buf(), std::path::PathBuf::from)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            discord_presence: crate::discord_presence::PresenceSettings::default(),
            onboarding_completed: false,
            theme: Theme::System,
            appearance: crate::appearance::Appearance::default(),
            language: crate::locale::LanguagePreference::System,
            steam_library_poll_minutes: DEFAULT_STEAM_LIBRARY_POLL_MINUTES,
            sync_steam_games: true,
            store_sort: crate::catalog::CatalogSort::default(),
            store_availability: crate::catalog::CatalogAvailability::default(),
            download_path: None,
            close_to_tray: true,
            hide_on_game_start: true,
            launch_on_system_start: false,
            launch_minimized: false,
            launch_in_library: false,
            sidebar_collapsed: true,
            library_portrait: false,
            library_view: LibraryViewPreferences::default(),
            automatic_game_updates: false,
            download_while_playing: true,
            download_notifications: true,
            verify_verified_downloads: true,
            diagnostics_enabled: false,
            application_logging_enabled: false,
            defer_extraction_while_playing: false,
            thunderstore_links_enabled: false,
            automatic_update_check: true,
            preview_updates: false,
            last_seen_version: None,
            pending_update_notes: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGameInput {
    pub name: String,
    pub steam_app_id: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateGameInput {
    pub id: String,
    pub steam_app_id: Option<u32>,
    pub automatic_name: Option<String>,
    pub name_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub id: String,
    pub steam_app_id: Option<u32>,
    pub automatic_name: Option<String>,
    pub name_override: Option<String>,
    pub name: String,
    pub steam_install_path: Option<String>,
    pub steam_account_id: Option<String>,
    pub executable_path: Option<String>,
    pub installation_root: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlaytimeSummary {
    pub game_id: String,
    pub total_milliseconds: i64,
    pub active_sessions: u32,
    pub last_played_at: Option<i64>,
}

pub struct DatabaseState {
    database: Result<std::sync::Arc<Database>, String>,
}

impl DatabaseState {
    pub fn new(data_dir: Result<std::path::PathBuf, tauri::Error>) -> Self {
        let database = data_dir
            .map_err(|error| format!("could not resolve the application data directory: {error}"))
            .and_then(|data_dir| Database::open(&data_dir).map(std::sync::Arc::new));

        Self { database }
    }

    /// A state whose database failed after opening, so the recovery screen can replace it.
    pub(crate) fn failed(error: String) -> Self {
        Self {
            database: Err(error),
        }
    }

    pub(crate) fn database(&self) -> Result<&Database, String> {
        self.database.as_deref().map_err(Clone::clone)
    }

    pub(crate) fn shared_database(&self) -> Result<std::sync::Arc<Database>, String> {
        self.database.as_ref().cloned().map_err(Clone::clone)
    }
}

#[cfg(test)]
pub(crate) fn close_test_database(state: &DatabaseState) {
    let database = state.shared_database().unwrap();
    let mut connection = database.connection.lock().unwrap();
    let opened = std::mem::replace(&mut *connection, Connection::open_in_memory().unwrap());
    opened.close().unwrap();
    database.invalidate_settings();
}

pub struct Database {
    connection: Mutex<Connection>,
    // Lock order: connection, then settings_cache. Never the reverse.
    settings_cache: Arc<Mutex<Option<Settings>>>,
    pub(crate) source_cache: Mutex<Option<crate::legio_source_cache::CachedSource>>,
    pub(crate) catalog_index: Mutex<crate::catalog::CatalogIndexCache>,
    downloads_changed: tokio::sync::watch::Sender<()>,
    library_changed: tokio::sync::watch::Sender<()>,
    suppress_download_events: Arc<std::sync::atomic::AtomicBool>,
}

impl Database {
    pub(crate) fn subscribe_downloads_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.downloads_changed.subscribe()
    }

    pub(crate) fn subscribe_library_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.library_changed.subscribe()
    }

    /// Opens an existing database without migrating or writing to it.
    pub(crate) fn open_read_only(data_dir: &Path) -> Result<Self, String> {
        let connection = Connection::open_with_flags(
            data_dir.join("legio.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|error| format!("could not open the local database: {error}"))?;
        Ok(Self {
            connection: Mutex::new(connection),
            settings_cache: Arc::new(Mutex::new(None)),
            source_cache: Mutex::new(None),
            catalog_index: Mutex::default(),
            downloads_changed: tokio::sync::watch::channel(()).0,
            library_changed: tokio::sync::watch::channel(()).0,
            suppress_download_events: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }

    pub(crate) fn storage_root(&self, data_dir: &Path) -> Result<std::path::PathBuf, String> {
        Ok(self.settings()?.storage_root(data_dir))
    }

    pub(crate) fn open(data_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(data_dir)
            .map_err(|error| format!("could not create application data directory: {error}"))?;
        let mut connection = Connection::open(data_dir.join(DATABASE_FILE_NAME))
            .map_err(|error| format!("could not open the local database: {error}"))?;

        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = NORMAL;
                 PRAGMA busy_timeout = 5000;",
            )
            .map_err(|error| format!("could not configure the local database: {error}"))?;
        backup::backup_before_migration(&connection, data_dir)?;
        migrate(&connection)?;
        settings::initialize_preferences(&connection)?;
        let downloads_changed = tokio::sync::watch::channel(()).0;
        // Covers every write to the table, whichever code path performs it.
        let notifier = downloads_changed.clone();
        let suppress_download_events = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let suppress_hook = Arc::clone(&suppress_download_events);
        let settings_cache = Arc::new(Mutex::new(None));
        let settings_cache_hook = Arc::clone(&settings_cache);
        let library_changed = tokio::sync::watch::channel(()).0;
        let library_notifier = library_changed.clone();
        connection
            .update_hook(Some(
                move |_: rusqlite::hooks::Action, _: &str, table: &str, _: i64| match table {
                    "downloads" => {
                        if !suppress_hook.load(std::sync::atomic::Ordering::Acquire) {
                            notifier.send_replace(());
                        }
                    }
                    "settings" => {
                        *settings_cache_hook
                            .lock()
                            .unwrap_or_else(|error| error.into_inner()) = None;
                        library_notifier.send_replace(());
                    }
                    // The tray menu lists recent games and is labelled in the saved language.
                    "games" | "game_sessions" | "hidden_games" => {
                        library_notifier.send_replace(());
                    }
                    _ => {}
                },
            ))
            .map_err(|error| format!("could not watch the local database: {error}"))?;
        let database = Self {
            connection: Mutex::new(connection),
            settings_cache,
            source_cache: Mutex::new(None),
            catalog_index: Mutex::default(),
            downloads_changed,
            library_changed,
            suppress_download_events,
        };
        database.recover_open_game_sessions()?;
        Ok(database)
    }

    pub(crate) fn with_connection<T>(
        &self,
        operation: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let connection = self.lock_connection()?;
        operation(&connection)
    }

    /// Like `with_connection`, but what `operation` commits survives a power loss.
    pub(crate) fn with_durable_connection<T>(
        &self,
        operation: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let connection = self.lock_connection()?;
        // SQLite rejects this change inside a transaction, so it surrounds the whole operation.
        connection
            .execute_batch("PRAGMA synchronous = FULL;")
            .map_err(database_error)?;
        let result = operation(&connection);
        // The result stands: staying on FULL only makes later writes slower.
        if let Err(error) = connection.execute_batch("PRAGMA synchronous = NORMAL;") {
            crate::application_log::failure("restore_database_sync", error);
        }
        result
    }

    /// Runs a download-progress write without triggering a full-list reload notification.
    pub(crate) fn with_quiet_downloads_connection<T>(
        &self,
        operation: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        struct SuppressGuard<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for SuppressGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let connection = self.lock_connection()?;
        self.suppress_download_events
            .store(true, std::sync::atomic::Ordering::Release);
        let _guard = SuppressGuard(&self.suppress_download_events);
        operation(&connection)
    }

    pub(crate) fn with_transaction<T>(
        &self,
        operation: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let connection = self.lock_connection()?;
        let transaction = connection.unchecked_transaction().map_err(database_error)?;
        let result = operation(&transaction)?;
        transaction.commit().map_err(database_error)?;
        Ok(result)
    }

    fn lock_connection(&self) -> Result<MutexGuard<'_, Connection>, String> {
        self.connection
            .lock()
            .map_err(|_| "local database lock was poisoned".to_owned())
    }

    fn settings_cache(&self) -> MutexGuard<'_, Option<Settings>> {
        // The cache holds plain data that is replaced whole, so a poisoned lock is still consistent.
        self.settings_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    fn invalidate_settings(&self) {
        *self.settings_cache() = None;
    }
}

pub(crate) fn now_milliseconds() -> Result<i64, String> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| format!("System clock is before the Unix epoch: {error}"))?;
    Ok(elapsed.as_millis().min(i64::MAX as u128) as i64)
}

pub(crate) fn now_seconds() -> Result<i64, String> {
    Ok(now_milliseconds()? / 1000)
}

fn encode_json<T: Serialize>(value: &T, label: &str) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| format!("could not encode {label}: {error}"))
}

fn decode_json<T: for<'de> Deserialize<'de>>(value: &str, label: &str) -> Result<T, String> {
    serde_json::from_str(value).map_err(|error| format!("stored {label} is invalid: {error}"))
}

fn encode_optional_json<T: Serialize>(
    value: &Option<T>,
    label: &str,
) -> Result<Option<String>, String> {
    value
        .as_ref()
        .map(|item| encode_json(item, label))
        .transpose()
}

fn decode_optional_json<T: for<'de> Deserialize<'de>>(
    value: Option<String>,
    label: &str,
) -> Result<Option<T>, String> {
    value.map(|value| decode_json(&value, label)).transpose()
}

fn parse_game_id(value: &str) -> Result<String, String> {
    Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| "game id is invalid".to_owned())
}

fn parse_steam_id(value: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == value)
        .ok_or_else(|| "Steam ID is invalid".to_owned())
}

pub(crate) fn database_error(error: rusqlite::Error) -> String {
    format!("local database error: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn library_cover_scale_is_validated_on_save() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        for library_view in [
            LibraryViewPreferences {
                cover_scale: MIN_LIBRARY_COVER_SCALE - 1,
                ..LibraryViewPreferences::default()
            },
            LibraryViewPreferences {
                cover_scale: MAX_LIBRARY_COVER_SCALE + 1,
                ..LibraryViewPreferences::default()
            },
        ] {
            let settings = Settings {
                library_view,
                ..database.settings().unwrap()
            };
            assert!(database.save_settings(settings).is_err());
        }
        drop(database);
    }

    #[test]
    fn migration_40_adds_organization_and_keeps_games() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
        migrate(&connection).unwrap();
        connection
            .execute_batch(
                "DROP TABLE collection_games;
                 DROP TABLE collections;
                 DROP TRIGGER games_added_at;
                 ALTER TABLE games DROP COLUMN added_at;
                 ALTER TABLE games DROP COLUMN play_status;
                 ALTER TABLE games DROP COLUMN favorite;
                 INSERT INTO games (id, steam_app_id, automatic_name, name_override, steam_install_path)
                 VALUES ('00000000-0000-0000-0000-000000000001', 400, 'Portal', 'My Portal', '/steam/Portal');
                 INSERT INTO hidden_games (game_id) VALUES ('00000000-0000-0000-0000-000000000001');
                 PRAGMA user_version = 39;",
            )
            .unwrap();
        migrate(&connection).unwrap();
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let row: (String, Option<String>, bool, String, Option<i64>, bool) = connection
            .query_row(
                "SELECT automatic_name, name_override, favorite, play_status, added_at,
                        EXISTS(SELECT 1 FROM hidden_games WHERE game_id = games.id)
                 FROM games",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            row,
            (
                "Portal".to_owned(),
                Some("My Portal".to_owned()),
                false,
                "none".to_owned(),
                None,
                true
            )
        );
        connection
            .execute(
                "INSERT INTO games (id, name_override) VALUES ('00000000-0000-0000-0000-000000000002', 'New')",
                [],
            )
            .unwrap();
        let added_at: Option<i64> = connection
            .query_row(
                "SELECT added_at FROM games WHERE name_override = 'New'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(added_at.is_some_and(|value| value > 1_600_000_000_000));
        assert!(
            connection
                .execute("UPDATE games SET play_status = 'unknown'", [])
                .is_err()
        );
    }

    #[test]
    fn new_install_and_legacy_preferences_have_compatible_defaults() {
        assert!(!Settings::default().onboarding_completed);
        let existing: Settings =
            serde_json::from_value(serde_json::json!({"theme":"system"})).unwrap();
        assert_eq!(
            existing,
            Settings {
                onboarding_completed: true,
                ..Settings::default()
            }
        );
    }

    #[test]
    fn incomplete_onboarding_survives_steam_import_and_restart() {
        let root = TempDir::new();
        let state = DatabaseState::new(Ok(root.to_path_buf()));
        let database = state.database().unwrap();
        assert!(!database.settings().unwrap().onboarding_completed);
        database.with_connection(|connection| {
            connection.execute("INSERT INTO games (id, automatic_name) VALUES ('steam-imported', 'Portal')", [])
                .map(|_| ()).map_err(database_error)
        }).unwrap();
        drop(state);
        let state = DatabaseState::new(Ok(root.to_path_buf()));
        let database = state.database().unwrap();
        assert!(!database.settings().unwrap().onboarding_completed);
        let mut settings = database.settings().unwrap();
        settings.onboarding_completed = true;
        database.save_settings(settings).unwrap();
        drop(state);
        let state = DatabaseState::new(Ok(root.to_path_buf()));
        assert!(
            state
                .database()
                .unwrap()
                .settings()
                .unwrap()
                .onboarding_completed
        );
        drop(state);
    }

    #[test]
    fn failed_backup_blocks_the_pending_migration() {
        let directory = TempDir::new();
        let connection = Connection::open(directory.join(DATABASE_FILE_NAME)).unwrap();
        migrate(&connection).unwrap();
        connection
            .execute_batch(
                "ALTER TABLE downloads DROP COLUMN library_id;
                 PRAGMA user_version = 34;",
            )
            .unwrap();
        drop(connection);
        // A file where the backup folder belongs makes the backup fail.
        fs::write(backup::backup_directory(&directory), b"blocked").unwrap();
        let error = Database::open(&directory).err().unwrap();
        assert!(error.contains("backup"), "{error}");
        let connection = Connection::open(directory.join(DATABASE_FILE_NAME)).unwrap();
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 34);
        drop(connection);
    }

    #[test]
    fn cached_settings_follow_save_settings() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let mut settings = database.settings().unwrap();
        settings.theme = Theme::Light;
        settings.steam_library_poll_minutes = 60;
        settings.language = crate::locale::LanguagePreference::Italian;
        database.save_settings(settings.clone()).unwrap();
        assert_eq!(database.settings().unwrap(), settings);
        drop(database);
        let reopened = Database::open(&directory).unwrap();
        assert_eq!(reopened.settings().unwrap(), settings);
        drop(reopened);
    }

    #[test]
    fn frontend_contract_matches_backend() {
        let contract: serde_json::Value = serde_json::from_str(include_str!(
            "../../src/lib/services/settings-contract.json"
        ))
        .unwrap();
        // Through text so f32 defaults compare at their printed precision.
        let defaults: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&Settings::default()).unwrap()).unwrap();
        assert_eq!(contract["defaults"], defaults);
        let limits = &contract["limits"];
        let number = |value: &serde_json::Value| value.as_u64().unwrap() as usize;
        let range = |key: &str| (number(&limits[key]["min"]), number(&limits[key]["max"]));
        assert_eq!(
            range("steamLibraryPollMinutes"),
            (
                MIN_STEAM_LIBRARY_POLL_MINUTES as usize,
                MAX_STEAM_LIBRARY_POLL_MINUTES as usize
            )
        );
        assert_eq!(
            range("libraryCoverScale"),
            (
                MIN_LIBRARY_COVER_SCALE as usize,
                MAX_LIBRARY_COVER_SCALE as usize
            )
        );
        assert_eq!(
            number(&limits["collectionNameChars"]),
            library_organization::MAX_COLLECTION_NAME_CHARS
        );
        assert_eq!(
            number(&limits["launchProfileNameChars"]),
            launch_profiles::MAX_PROFILE_NAME_CHARS
        );
        assert_eq!(
            number(&limits["launchProfilesPerGame"]),
            launch_profiles::MAX_PROFILES_PER_GAME
        );
        assert_eq!(
            number(&limits["modProfileNameChars"]),
            MAX_PROFILE_NAME_CHARS
        );
        assert_eq!(number(&limits["updateNotesChars"]), MAX_UPDATE_NOTES_CHARS);
    }

    #[test]
    fn launch_minimized_follows_system_start() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let mut settings = database.settings().unwrap();
        settings.launch_on_system_start = false;
        settings.launch_minimized = true;
        assert!(!database.save_settings(settings).unwrap().launch_minimized);
    }

    #[test]
    fn cached_settings_follow_direct_writes() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let write = |sql: &str| {
            database
                .with_connection(|connection| connection.execute_batch(sql).map_err(database_error))
                .unwrap();
        };
        assert_eq!(database.settings().unwrap().theme, Theme::System);
        write("INSERT INTO settings (key, value) VALUES ('theme', 'dark')");
        assert_eq!(database.settings().unwrap().theme, Theme::Dark);
        write("INSERT INTO settings (key, value) VALUES ('steam_library_poll_minutes', '45')");
        assert_eq!(database.settings().unwrap().steam_library_poll_minutes, 45);
        write(
            r#"UPDATE settings SET value = '{"theme":"dark","language":"it"}' WHERE key = 'app_preferences'"#,
        );
        assert_eq!(
            database.settings().unwrap().language,
            crate::locale::LanguagePreference::Italian
        );
        write("UPDATE settings SET value = 'invalid JSON' WHERE key = 'app_preferences'");
        assert!(database.settings().is_err());
        drop(database);
    }

    #[test]
    fn failed_save_keeps_cached_settings() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let original = database.settings().unwrap();
        database
            .with_connection(|connection| {
                connection
                    .execute_batch(
                        "CREATE TRIGGER reject_settings BEFORE UPDATE ON settings
                         BEGIN SELECT RAISE(ABORT, 'rejected'); END;",
                    )
                    .map_err(database_error)
            })
            .unwrap();
        assert!(
            database
                .save_settings(Settings {
                    theme: Theme::Light,
                    ..original.clone()
                })
                .is_err()
        );
        assert_eq!(database.settings().unwrap(), original);
        drop(database);
    }

    #[test]
    fn named_palettes_round_trip_and_legacy_names_still_map_to_system() {
        for theme in [
            Theme::System,
            Theme::Dark,
            Theme::Light,
            Theme::Bronze,
            Theme::Crimson,
            Theme::Steel,
            Theme::Emerald,
            Theme::Sand,
            Theme::Midnight,
            Theme::Violet,
            Theme::Contrast,
            Theme::Oled,
            Theme::Frost,
        ] {
            assert_eq!(Theme::parse(theme.as_str()).unwrap(), theme);
            let encoded = serde_json::to_string(&theme).unwrap();
            assert_eq!(serde_json::from_str::<Theme>(&encoded).unwrap(), theme);
        }
        for legacy in ["eggplant", "ocean", "forest", "amber", "custom"] {
            assert_eq!(Theme::parse(legacy).unwrap(), Theme::System);
        }
        assert!(Theme::parse("neon").is_err());
    }

    #[test]
    fn discord_presence_ignores_legacy_ids_and_persists_the_toggle() {
        let old: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert!(old.discord_presence.enabled);
        assert_eq!(
            old.discord_presence,
            crate::discord_presence::PresenceSettings::default()
        );
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        assert!(database.settings().unwrap().discord_presence.enabled);
        database
            .save_settings(Settings {
                theme: Theme::Light,
                ..Settings::default()
            })
            .unwrap();
        database
            .with_connection(|connection| {
                connection.execute(
                    "UPDATE settings SET value = ?1 WHERE key = 'app_preferences'",
                    [r#"{"theme":"light","language":"it","discordPresence":{"enabled":false,"applicationId":"invalid"}}"#],
                ).map(|_| ()).map_err(database_error)
            })
            .unwrap();
        let mut settings = database.settings().unwrap();
        assert!(!settings.discord_presence.enabled);
        assert_eq!(settings.theme, Theme::Light);
        assert_eq!(
            settings.language,
            crate::locale::LanguagePreference::Italian
        );
        settings.discord_presence.enabled = true;
        database.save_settings(settings.clone()).unwrap();
        settings.discord_presence.enabled = false;
        database.save_settings(settings.clone()).unwrap();
        let stored: String = database
            .with_connection(|connection| {
                connection
                    .query_row(
                        "SELECT value FROM settings WHERE key = 'app_preferences'",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(database_error)
            })
            .unwrap();
        let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(
            stored["discordPresence"],
            serde_json::json!({ "enabled": false })
        );
        drop(database);
        let reopened = Database::open(&directory).unwrap();
        assert_eq!(reopened.settings().unwrap(), settings);
        drop(reopened);
    }

    #[test]
    fn manual_steam_launch_respects_platform_support_without_a_catalog_app_id() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Manual game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let saved = database.save_game_compatibility_overrides(
            &game.id,
            GameCompatibilityOverrides {
                launch_via_steam: Some(true),
                ..GameCompatibilityOverrides::default()
            },
        );
        #[cfg(target_os = "linux")]
        assert_eq!(saved.unwrap().launch_via_steam, Some(true));
        #[cfg(not(target_os = "linux"))]
        assert_eq!(
            saved.unwrap_err(),
            "Launch via Steam is available on Linux only"
        );
        assert_eq!(database.game(&game.id).unwrap().steam_app_id, None);
        drop(database);
    }

    #[test]
    fn migrates_v9_staged_download_for_finalization() {
        let connection = Connection::open_in_memory().unwrap();
        migrate(&connection).unwrap();
        connection.execute_batch("INSERT INTO downloads (id, steam_app_id, name, release_version, url, sha256, size_bytes, status, created_at, updated_at, staged_path) VALUES ('job', 42, 'Game', '1', 'https://example.test', 'hash', 4, 'staged', 1, 1, '/stage'); ALTER TABLE downloads DROP COLUMN source_verified; ALTER TABLE downloads DROP COLUMN queue_position; ALTER TABLE downloads DROP COLUMN install_token; ALTER TABLE downloads DROP COLUMN executable_relative; ALTER TABLE downloads DROP COLUMN final_path; DROP TABLE game_native_launch_config; DROP TABLE game_sessions; DROP TABLE game_compatibility_overrides; DROP TABLE compatibility_defaults; PRAGMA user_version = 9;").unwrap();
        migrate(&connection).unwrap();
        let row: (String, String, Option<String>) = connection
            .query_row(
                "SELECT status, staged_path, final_path FROM downloads WHERE id = 'job'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("staged".to_owned(), "/stage".to_owned(), None));
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn migration_21_adds_queue_position_without_changing_existing_downloads() {
        let connection = Connection::open_in_memory().unwrap();
        migrate(&connection).unwrap();
        connection
            .execute_batch(
                "INSERT INTO downloads (id, steam_app_id, name, release_version, url, sha256, size_bytes, status, created_at, updated_at)
                 VALUES ('job', 42, 'Game', '1', 'https://example.test', 'hash', 4, 'queued', 7, 7);
                 ALTER TABLE downloads DROP COLUMN queue_position;
                 PRAGMA user_version = 20;",
            )
            .unwrap();
        migrate(&connection).unwrap();
        let (created_at, queue_position): (i64, i64) = connection
            .query_row(
                "SELECT created_at, queue_position FROM downloads WHERE id = 'job'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((created_at, queue_position), (7, 0));
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn migration_38_raises_source_manifest_limit_and_keeps_rows() {
        let connection = Connection::open_in_memory().unwrap();
        migrate(&connection).unwrap();
        // Recreate the v37 table with the old 2 MiB limit.
        connection
            .execute_batch(
                "DROP TABLE download_sources;
                 CREATE TABLE download_sources (
                   id TEXT PRIMARY KEY,
                   url TEXT NOT NULL UNIQUE,
                   manifest BLOB NOT NULL CHECK (length(manifest) BETWEEN 1 AND 2097152),
                   fetched_at INTEGER NOT NULL CHECK (fetched_at >= 0),
                   warning TEXT,
                   url_sha256 TEXT
                 );
                 CREATE UNIQUE INDEX download_sources_hash ON download_sources(url_sha256);
                 INSERT INTO download_sources (id, url, manifest, fetched_at, warning, url_sha256)
                 VALUES ('s', 'https://example.test/a.json', x'7b7d', 5, 'warn', 'hash');
                 PRAGMA user_version = 37;",
            )
            .unwrap();
        let insert = "INSERT INTO download_sources (id, url, manifest, fetched_at) VALUES (?1, ?2, zeroblob(?3), 0)";
        assert!(
            connection
                .execute(
                    insert,
                    params!["big", "https://example.test/b.json", 3 * 1024 * 1024]
                )
                .is_err()
        );
        migrate(&connection).unwrap();
        let row: (Vec<u8>, i64, String, String) = connection
            .query_row(
                "SELECT manifest, fetched_at, warning, url_sha256 FROM download_sources WHERE id = 's'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(row, (b"{}".to_vec(), 5, "warn".into(), "hash".into()));
        connection
            .execute(
                insert,
                params!["big", "https://example.test/b.json", 3 * 1024 * 1024],
            )
            .unwrap();
        let limit = crate::source_catalog::MAX_CACHE_BYTES as i64;
        connection
            .execute(insert, params!["max", "https://example.test/c.json", limit])
            .unwrap();
        assert!(
            connection
                .execute(
                    insert,
                    params!["over", "https://example.test/d.json", limit + 1]
                )
                .is_err()
        );
        let index_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'download_sources_hash')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(index_exists);
    }

    #[test]
    fn migration_35_adds_an_empty_download_library() {
        let connection = Connection::open_in_memory().unwrap();
        migrate(&connection).unwrap();
        connection
            .execute_batch(
                "INSERT INTO downloads (id, steam_app_id, name, release_version, url, sha256, size_bytes, status, created_at, updated_at)
                 VALUES ('job', 42, 'Game', '1', 'https://example.test', 'hash', 4, 'failed', 7, 7);
                 ALTER TABLE downloads DROP COLUMN library_id;
                 PRAGMA user_version = 34;",
            )
            .unwrap();
        migrate(&connection).unwrap();
        let library: Option<String> = connection
            .query_row(
                "SELECT library_id FROM downloads WHERE id = 'job'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(library, None);
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn migration_11_adds_compatibility_storage_without_changing_existing_games() {
        let connection = Connection::open_in_memory().unwrap();
        migrate(&connection).unwrap();
        connection
            .execute_batch(
                "DROP TABLE game_compatibility_overrides;
                 DROP TABLE game_native_launch_config; DROP TABLE game_sessions;
                 DROP TABLE compatibility_defaults;
                 INSERT INTO games (id, name_override) VALUES ('00000000-0000-0000-0000-000000000001', 'Existing');
                 PRAGMA user_version = 10;",
            )
            .unwrap();
        migrate(&connection).unwrap();
        let game_name: String = connection
            .query_row(
                "SELECT name_override FROM games WHERE id = '00000000-0000-0000-0000-000000000001'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(game_name, "Existing");
        assert_eq!(version, SCHEMA_VERSION);
        let restored_tables: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN
                 ('compatibility_defaults', 'game_compatibility_overrides',
                  'game_native_launch_config', 'game_sessions')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(restored_tables, 4);
    }

    #[test]
    fn migrates_typed_options() {
        let connection = Connection::open_in_memory().unwrap();
        migrate(&connection).unwrap();
        connection
            .execute(
                "INSERT INTO games (id, name_override) VALUES (?1, 'Existing')",
                ["00000000-0000-0000-0000-000000000001"],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE compatibility_defaults SET arguments_before = '[\"--keep\"]'
                 WHERE id = 1",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO game_compatibility_overrides (game_id, arguments_before)
                 VALUES (?1, '[\"--game\"]')",
                ["00000000-0000-0000-0000-000000000001"],
            )
            .unwrap();
        connection
            .execute_batch(
                "ALTER TABLE compatibility_defaults DROP COLUMN graphics_renderer;
                 ALTER TABLE compatibility_defaults DROP COLUMN wayland;
                 ALTER TABLE compatibility_defaults DROP COLUMN debug_logging;
                 ALTER TABLE game_compatibility_overrides DROP COLUMN graphics_renderer;
                 ALTER TABLE game_compatibility_overrides DROP COLUMN wayland;
                 ALTER TABLE game_compatibility_overrides DROP COLUMN debug_logging;
                 PRAGMA user_version = 13;",
            )
            .unwrap();

        migrate(&connection).unwrap();
        let defaults: (String, String, String) = connection
            .query_row(
                "SELECT arguments_before, graphics_renderer, wayland
                 FROM compatibility_defaults WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        let overrides: (String, Option<String>) = connection
            .query_row(
                "SELECT arguments_before, graphics_renderer FROM game_compatibility_overrides
                 WHERE game_id = ?1",
                ["00000000-0000-0000-0000-000000000001"],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            defaults,
            (
                "[\"--keep\"]".to_owned(),
                "\"runner_default\"".to_owned(),
                "\"runner_default\"".to_owned(),
            )
        );
        assert_eq!(overrides, ("[\"--game\"]".to_owned(), None));
        let steam_columns: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('compatibility_defaults')
                 WHERE name IN ('steam_runtime', 'steam_overlay')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(steam_columns, 0);
        let debug_defaults: bool = connection
            .query_row(
                "SELECT debug_logging FROM compatibility_defaults WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let debug_override: Option<bool> = connection
            .query_row(
                "SELECT debug_logging FROM game_compatibility_overrides WHERE game_id = ?1",
                ["00000000-0000-0000-0000-000000000001"],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!debug_defaults);
        assert_eq!(debug_override, None);
    }

    #[test]
    fn typed_compatibility_enums_reject_unknown_values() {
        assert!(serde_json::from_str::<GraphicsRenderer>("\"vulkan\"").is_err());
        assert!(serde_json::from_str::<WaylandMode>("\"enabled\"").is_err());
    }

    #[test]
    fn migrates_v8_staged_download_database_without_losing_games() {
        let connection = Connection::open_in_memory().unwrap();
        migrate(&connection).unwrap();
        connection
            .execute_batch(
                "INSERT INTO games (id, name_override) VALUES ('manual', 'Manual game');
             ALTER TABLE downloads DROP COLUMN source_verified; ALTER TABLE downloads DROP COLUMN queue_position; ALTER TABLE downloads DROP COLUMN install_token;
             ALTER TABLE downloads DROP COLUMN executable_relative;
             ALTER TABLE downloads DROP COLUMN final_path;
             DROP TABLE game_compatibility_overrides;
             DROP TABLE game_native_launch_config; DROP TABLE game_sessions;
             DROP TABLE compatibility_defaults;
             DROP INDEX games_executable_path_idx;
             DROP TRIGGER IF EXISTS library_dirty_games_UPDATE; ALTER TABLE games DROP COLUMN executable_path;
             PRAGMA user_version = 8;",
            )
            .unwrap();
        migrate(&connection).unwrap();
        let game: (String, Option<String>) = connection
            .query_row(
                "SELECT name_override, executable_path FROM games WHERE id = 'manual'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(game, ("Manual game".to_owned(), None));
    }

    #[test]
    fn migrates_v1_without_replacing_user_data() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL); CREATE TABLE games (id TEXT PRIMARY KEY, steam_app_id INTEGER, automatic_name TEXT, name_override TEXT); INSERT INTO settings VALUES ('theme', 'light'); INSERT INTO games VALUES ('manual', 400, 'Portal', 'My Portal'); PRAGMA user_version = 1;").unwrap();
        migrate(&connection).unwrap();
        migrate(&connection).unwrap();
        let name: String = connection
            .query_row(
                "SELECT name_override FROM games WHERE id = 'manual'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(name, "My Portal");
        let theme: String = connection
            .query_row(
                "SELECT value FROM settings WHERE key = 'theme'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(theme, "light");
        connection
            .execute(
                "INSERT INTO catalog_games VALUES (400, 'Portal', 'portal', 100)",
                [],
            )
            .unwrap();
    }

    #[test]
    fn migrates_v2_preserving_duplicate_games_settings_and_catalog() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE games (id TEXT PRIMARY KEY NOT NULL, steam_app_id INTEGER, automatic_name TEXT, name_override TEXT);
             CREATE INDEX games_steam_app_id_idx ON games (steam_app_id);
             CREATE TABLE catalog_games (steam_app_id INTEGER PRIMARY KEY, name TEXT NOT NULL, search_name TEXT NOT NULL, fetched_at INTEGER NOT NULL);
             CREATE TABLE catalog_cache (provider TEXT PRIMARY KEY, query TEXT NOT NULL, fetched_at INTEGER NOT NULL, remote_count INTEGER NOT NULL);
             INSERT INTO settings VALUES ('theme', 'dark');
             INSERT INTO games VALUES ('first', 400, 'Portal', 'First copy'), ('second', 400, 'Portal', 'Second copy');
             INSERT INTO catalog_games VALUES (400, 'Portal', 'portal', 100);
             INSERT INTO catalog_cache VALUES ('hydra', 'portal', 100, 1);
             PRAGMA user_version = 2;"
        ).unwrap();
        migrate(&connection).unwrap();
        migrate(&connection).unwrap();
        let catalog_name: String = connection
            .query_row(
                "SELECT name FROM catalog_games WHERE steam_app_id = 400",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(catalog_name, "Portal");
        let cached_query: String = connection
            .query_row(
                "SELECT query FROM catalog_cache WHERE provider = 'hydra'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(cached_query, "portal");
        let database = Database {
            connection: Mutex::new(connection),
            settings_cache: Arc::new(Mutex::new(None)),
            source_cache: Mutex::new(None),
            catalog_index: Mutex::default(),
            downloads_changed: tokio::sync::watch::channel(()).0,
            library_changed: tokio::sync::watch::channel(()).0,
            suppress_download_events: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        assert_eq!(database.settings().unwrap().theme, Theme::Dark);
        assert_eq!(
            database.games().unwrap(),
            vec![
                Game {
                    id: "first".to_owned(),
                    steam_app_id: Some(400),
                    automatic_name: Some("Portal".to_owned()),
                    name_override: Some("First copy".to_owned()),
                    name: "First copy".to_owned(),
                    steam_install_path: None,
                    steam_account_id: None,
                    executable_path: None,
                    installation_root: None
                },
                Game {
                    id: "second".to_owned(),
                    steam_app_id: Some(400),
                    automatic_name: Some("Portal".to_owned()),
                    name_override: Some("Second copy".to_owned()),
                    name: "Second copy".to_owned(),
                    steam_install_path: None,
                    steam_account_id: None,
                    executable_path: None,
                    installation_root: None
                },
            ]
        );
    }

    #[test]
    fn prefix_paths_are_normalized_and_invalid_values_are_rejected_on_save() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let prefix = format!("{}/./", directory.display());
        let saved = database
            .save_compatibility_defaults(CompatibilityDefaults {
                prefix_root: Some(prefix),
                ..CompatibilityDefaults::default()
            })
            .unwrap();
        let canonical = fs::canonicalize(directory.path()).unwrap();
        assert_eq!(saved.prefix_root.as_deref(), canonical.to_str());
        assert!(
            database
                .save_compatibility_defaults(CompatibilityDefaults {
                    prefix_root: Some("relative/prefix".to_owned()),
                    ..CompatibilityDefaults::default()
                })
                .is_err()
        );
        assert_eq!(database.compatibility_defaults().unwrap(), saved);
        drop(database);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reserved_environment_and_invalid_dll_overrides_are_rejected_on_save() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Compatibility test".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let map = |key: &str, value: &str| BTreeMap::from([(key.to_owned(), value.to_owned())]);
        for defaults in [
            CompatibilityDefaults {
                environment: map("protonpath", "/opt/proton"),
                ..CompatibilityDefaults::default()
            },
            CompatibilityDefaults {
                environment: map("PROTON_USE_WINED3D", "1"),
                ..CompatibilityDefaults::default()
            },
            CompatibilityDefaults {
                dll_overrides: map("d3d11", "xyz"),
                ..CompatibilityDefaults::default()
            },
        ] {
            assert!(database.save_compatibility_defaults(defaults).is_err());
        }
        database
            .save_compatibility_defaults(CompatibilityDefaults {
                debug_logging: true,
                ..CompatibilityDefaults::default()
            })
            .unwrap();
        // The game inherits debug logging, which owns PROTON_LOG.
        assert!(
            database
                .save_game_compatibility_overrides(
                    &game.id,
                    GameCompatibilityOverrides {
                        environment: Some(map("PROTON_LOG", "1")),
                        ..GameCompatibilityOverrides::default()
                    },
                )
                .is_err()
        );
        database
            .save_game_compatibility_overrides(
                &game.id,
                GameCompatibilityOverrides {
                    environment: Some(map("PROTON_LOG", "1")),
                    debug_logging: Some(false),
                    ..GameCompatibilityOverrides::default()
                },
            )
            .unwrap();
    }

    #[test]
    fn rejects_duplicate_name_for_the_same_steam_app_id() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let first = database
            .create_game(CreateGameInput {
                name: "Portal".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap();
        let error = database
            .create_game(CreateGameInput {
                name: "portal".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap_err();
        assert!(error.contains("name is already used"));

        let second = database
            .create_game(CreateGameInput {
                name: "Portal".to_owned(),
                steam_app_id: Some(401),
            })
            .unwrap();
        let error = database
            .update_game(UpdateGameInput {
                id: second.id,
                steam_app_id: Some(400),
                automatic_name: None,
                name_override: Some("Portal".to_owned()),
            })
            .unwrap_err();
        assert!(error.contains("name is already used"));
        assert_eq!(database.game(&first.id).unwrap().name, "Portal");
        drop(database);
    }

    #[test]
    fn shared_app_id_keeps_names_settings_and_playtime_separate() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let first = database
            .create_game(CreateGameInput {
                name: "Original".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap();
        let second = database
            .create_game(CreateGameInput {
                name: "Moddato".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap();
        database
            .save_game_compatibility_overrides(
                &first.id,
                GameCompatibilityOverrides {
                    prefix_path: Some(
                        directory
                            .join("original-prefix")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        database
            .save_game_compatibility_overrides(
                &second.id,
                GameCompatibilityOverrides {
                    prefix_path: Some(
                        directory
                            .join("modded-prefix")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let session = database.start_game_session(&second.id, 1_000).unwrap();
        database.end_game_session(&session, 3_000).unwrap();

        assert_eq!(database.games().unwrap().len(), 2);
        assert_eq!(database.game(&first.id).unwrap().name, "Original");
        assert_eq!(database.game(&second.id).unwrap().name, "Moddato");
        assert_eq!(
            database
                .game_compatibility_overrides(&first.id)
                .unwrap()
                .prefix_path
                .as_deref(),
            directory.join("original-prefix").to_str()
        );
        assert_eq!(
            database
                .game_compatibility_overrides(&second.id)
                .unwrap()
                .prefix_path
                .as_deref(),
            directory.join("modded-prefix").to_str()
        );
        let summaries = database.playtime_summaries(4_000).unwrap();
        assert_eq!(
            summaries
                .iter()
                .find(|summary| summary.game_id == first.id)
                .unwrap()
                .last_played_at,
            None
        );
        assert_eq!(
            summaries
                .iter()
                .find(|summary| summary.game_id == second.id)
                .unwrap()
                .last_played_at,
            Some(1_000)
        );

        drop(database);
    }

    #[test]
    fn native_launch_config_persists_and_rejects_null_arguments() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        assert_eq!(
            database
                .native_launch_config(&Uuid::new_v4().to_string())
                .unwrap_err(),
            "game was not found"
        );
        let game = database
            .create_game(CreateGameInput {
                name: "Native test".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        assert_eq!(
            database.native_launch_config(&game.id).unwrap(),
            NativeLaunchConfig::default()
        );
        let config = NativeLaunchConfig {
            arguments: vec!["--profile".to_owned(), "Player One".to_owned()],
            working_directory: Some("C:\\Games\\Test".to_owned()),
            environment: BTreeMap::new(),
        };
        database
            .save_native_launch_config(&game.id, config.clone())
            .unwrap();
        assert!(
            database
                .save_native_launch_config(
                    &game.id,
                    NativeLaunchConfig {
                        arguments: vec!["bad\0argument".to_owned()],
                        working_directory: None,
                        environment: BTreeMap::new(),
                    }
                )
                .is_err()
        );
        drop(database);
        let database = Database::open(&directory).unwrap();
        assert_eq!(database.native_launch_config(&game.id).unwrap(), config);
        drop(database);
    }

    #[test]
    fn native_launch_config_rejects_invalid_environment() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Native environment".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        for (key, value) in [
            ("", "value"),
            ("A=B", "value"),
            ("A\0B", "value"),
            ("KEY", "va\0lue"),
            ("LEGIO_LAUNCH_TOKEN", "value"),
        ] {
            let error = database
                .save_native_launch_config(
                    &game.id,
                    NativeLaunchConfig {
                        arguments: Vec::new(),
                        working_directory: None,
                        environment: BTreeMap::from([(key.to_owned(), value.to_owned())]),
                    },
                )
                .unwrap_err();
            assert!(error.starts_with("Launch environment"), "{error}");
        }
        assert_eq!(
            database.native_launch_config(&game.id).unwrap(),
            NativeLaunchConfig::default()
        );
        drop(database);
    }

    #[test]
    fn game_lookup_rejects_invalid_and_missing_ids() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        assert_eq!(database.game("invalid").unwrap_err(), "game id is invalid");
        assert_eq!(
            database
                .game("9717c6f1-3d4b-49b5-903b-c07d898c333c")
                .unwrap_err(),
            "game was not found"
        );
        drop(database);
    }

    #[test]
    fn oversized_update_notes_are_rejected() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let oversized = Settings {
            pending_update_notes: Some(PendingUpdateNotes {
                version: "1.0.0".to_owned(),
                notes: "x".repeat(MAX_UPDATE_NOTES_CHARS + 1),
            }),
            ..Settings::default()
        };
        assert!(database.save_settings(oversized).is_err());
        drop(database);
    }

    #[test]
    fn persists_settings_and_enriched_manual_games_after_reopen() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        assert_eq!(database.settings().unwrap(), Settings::default());
        let settings = Settings {
            theme: Theme::Light,
            steam_library_poll_minutes: 15,
            library_portrait: true,
            library_view: LibraryViewPreferences {
                mode: LibraryViewMode::Shelves,
                sort: LibrarySortKey::LastPlayed,
                descending: true,
                cover_scale: 130,
                favorites_only: true,
                play_status: Some(PlayStatus::Playing),
            },
            sidebar_collapsed: false,
            sync_steam_games: false,
            store_sort: crate::catalog::CatalogSort::NameDesc,
            store_availability: crate::catalog::CatalogAvailability::Verified,
            verify_verified_downloads: false,
            ..Settings::default()
        };
        database.save_settings(settings.clone()).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "My manual title".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let enriched = database
            .update_game(UpdateGameInput {
                id: game.id.clone(),
                steam_app_id: Some(480),
                automatic_name: Some("Spacewar".to_owned()),
                name_override: game.name_override.clone(),
            })
            .unwrap();
        assert_eq!(enriched.name, "My manual title");

        drop(database);
        let reopened = Database::open(&directory).unwrap();
        assert_eq!(reopened.settings().unwrap(), settings);
        assert_eq!(reopened.games().unwrap(), vec![enriched]);
        drop(reopened);
    }

    #[test]
    fn download_bandwidth_limit_defaults_to_unlimited_and_survives_reopen() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        assert_eq!(database.download_bandwidth_limit().unwrap(), 0);

        database.save_download_bandwidth_limit(1_500_000).unwrap();
        assert_eq!(database.download_bandwidth_limit().unwrap(), 1_500_000);
        assert!(
            database
                .save_download_bandwidth_limit(i64::MAX as u64 + 1)
                .is_err()
        );

        drop(database);
        let reopened = Database::open(&directory).unwrap();
        assert_eq!(reopened.download_bandwidth_limit().unwrap(), 1_500_000);
        reopened.save_download_bandwidth_limit(0).unwrap();
        assert_eq!(reopened.download_bandwidth_limit().unwrap(), 0);
        drop(reopened);
    }

    #[test]
    fn editing_playtime_preserves_sessions_and_future_accumulation() {
        let directory =
            std::env::temp_dir().join(format!("legio-playtime-edit-{}", Uuid::new_v4()));
        let db = Database::open(&directory).unwrap();
        let game = db
            .create_game(CreateGameInput {
                name: "Game".into(),
                steam_app_id: None,
            })
            .unwrap();
        let session = db.start_game_session(&game.id, 1000).unwrap();
        db.end_game_session(&session, 11000).unwrap();
        db.set_playtime(&game.id, 5000, 11000).unwrap();
        assert_eq!(
            db.playtime_summaries(11000).unwrap()[0].total_milliseconds,
            5000
        );
        let session = db.start_game_session(&game.id, 12000).unwrap();
        assert!(db.set_playtime(&game.id, 0, 13000).is_err());
        db.end_game_session(&session, 15000).unwrap();
        assert_eq!(
            db.playtime_summaries(15000).unwrap()[0].total_milliseconds,
            8000
        );
        db.set_playtime(&game.id, 3600000, 15000).unwrap();
        assert_eq!(
            db.playtime_summaries(15000).unwrap()[0].total_milliseconds,
            3600000
        );
        assert!(db.set_playtime(&game.id, -1, 15000).is_err());
        let count: i64 = db
            .with_connection(|c| {
                c.query_row("SELECT COUNT(*) FROM game_sessions", [], |r| r.get(0))
                    .map_err(database_error)
            })
            .unwrap();
        assert_eq!(count, 2);
        drop(db);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn playtime_summaries_include_active_and_finished_sessions_per_game() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let first = database
            .create_game(CreateGameInput {
                name: "First game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let second = database
            .create_game(CreateGameInput {
                name: "Second game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let untouched = database
            .create_game(CreateGameInput {
                name: "Untouched game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();

        let session = database.start_game_session(&first.id, 1_000).unwrap();
        database.heartbeat_game_session(&session, 2_000).unwrap();
        database.end_game_session(&session, 3_000).unwrap();
        database.start_game_session(&first.id, 4_000).unwrap();
        database.start_game_session(&second.id, 4_500).unwrap();

        let summaries = database.playtime_summaries(10_000).unwrap();
        let first_summary = summaries
            .iter()
            .find(|item| item.game_id == first.id)
            .unwrap();
        let second_summary = summaries
            .iter()
            .find(|item| item.game_id == second.id)
            .unwrap();
        let untouched_summary = summaries
            .iter()
            .find(|item| item.game_id == untouched.id)
            .unwrap();
        assert_eq!(first_summary.total_milliseconds, 8_000);
        assert_eq!(first_summary.active_sessions, 1);
        assert_eq!(first_summary.last_played_at, Some(4_000));
        assert_eq!(second_summary.total_milliseconds, 5_500);
        assert_eq!(second_summary.active_sessions, 1);
        assert_eq!(second_summary.last_played_at, Some(4_500));
        assert_eq!(untouched_summary.total_milliseconds, 0);
        assert_eq!(untouched_summary.active_sessions, 0);
        assert_eq!(untouched_summary.last_played_at, None);

        drop(database);
    }

    #[test]
    fn clock_rollback_never_reopens_an_old_session() {
        let directory = TempDir::new();
        let db = Database::open(&directory).unwrap();
        let game = db
            .create_game(CreateGameInput {
                name: "Game".into(),
                steam_app_id: None,
            })
            .unwrap();
        let first = db.start_game_session(&game.id, 100_000).unwrap();
        db.heartbeat_game_session(&first, 90_000).unwrap();
        assert!(db.start_game_session(&game.id, 91_000).is_err());
        db.end_game_session(&first, 90_000).unwrap();
        let future = db.start_game_session(&game.id, i64::MAX - 1).unwrap();
        drop(db);
        let db = Database::open(&directory).unwrap();
        let second = db.start_game_session(&game.id, 92_000).unwrap();
        assert!(db.heartbeat_game_session(&first, 120_000).is_err());
        assert!(db.end_game_session(&future, 120_000).is_err());
        db.heartbeat_game_session(&second, 110_000).unwrap();
        db.end_game_session(&second, 105_000).unwrap();
        let summary = db.playtime_summaries(110_000).unwrap();
        assert_eq!(summary[0].total_milliseconds, 18_000);
        assert_eq!(summary[0].active_sessions, 0);
    }

    #[test]
    fn migration_closes_legacy_open_sessions_without_overlap() {
        let directory = TempDir::new();
        let db = Database::open(&directory).unwrap();
        let game = db
            .create_game(CreateGameInput {
                name: "Game".into(),
                steam_app_id: None,
            })
            .unwrap();
        db.with_connection(|connection| {
            connection
                .execute_batch("DROP INDEX game_sessions_one_open; PRAGMA user_version = 46;")
                .unwrap();
            connection
                .execute(
                    "INSERT INTO game_sessions(game_id, started_at, last_seen_at) VALUES
                (?1, 1000, 4000), (?1, 3000, 5000)",
                    [&game.id],
                )
                .unwrap();
            migrate(connection)
        })
        .unwrap();
        let summary = db.playtime_summaries(8000).unwrap();
        assert_eq!(summary[0].active_sessions, 0);
        assert_eq!(summary[0].total_milliseconds, 4000);
    }

    #[test]
    fn reopening_recovers_open_sessions_at_the_last_heartbeat() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Interrupted game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let session = database.start_game_session(&game.id, 1_000).unwrap();
        database.heartbeat_game_session(&session, 2_500).unwrap();
        drop(database);

        let reopened = Database::open(&directory).unwrap();
        let summaries = reopened.playtime_summaries(10_000).unwrap();
        assert_eq!(summaries[0].total_milliseconds, 1_500);
        assert_eq!(summaries[0].active_sessions, 0);
        let reason: String = reopened
            .with_connection(|connection| {
                connection
                    .query_row(
                        "SELECT end_reason FROM game_sessions WHERE game_id = ?1",
                        [&game.id],
                        |row| row.get(0),
                    )
                    .map_err(database_error)
            })
            .unwrap();
        assert_eq!(reason, "interrupted");
        drop(reopened);
    }

    #[test]
    fn compatibility_defaults_and_explicit_overrides_survive_reopen() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Compatibility test".to_owned(),
                steam_app_id: None,
            })
            .unwrap();

        let mut environment = BTreeMap::new();
        environment.insert("WINEDEBUG".to_owned(), "-all".to_owned());
        let defaults = CompatibilityDefaults {
            runner_path: Some("/opt/Proton 10.0".to_owned()),
            prefix_root: Some(directory.join("prefixes").to_string_lossy().into_owned()),
            arguments_before: vec!["-windowed".to_owned()],
            arguments_after: Vec::new(),
            working_directory: Some("/games/default".to_owned()),
            environment,
            dll_overrides: BTreeMap::new(),
            graphics_renderer: GraphicsRenderer::WineD3d,
            wayland: WaylandMode::Native,
            debug_logging: true,
        };
        assert_eq!(
            database
                .save_compatibility_defaults(defaults.clone())
                .unwrap(),
            defaults
        );

        let overrides = GameCompatibilityOverrides {
            arguments_before: Some(Vec::new()),
            environment: Some(BTreeMap::new()),
            graphics_renderer: Some(GraphicsRenderer::RunnerDefault),
            wayland: Some(WaylandMode::Disabled),
            debug_logging: Some(false),
            ..GameCompatibilityOverrides::default()
        };
        assert_eq!(
            database
                .save_game_compatibility_overrides(&game.id, overrides.clone())
                .unwrap(),
            overrides
        );
        drop(database);

        let reopened = Database::open(&directory).unwrap();
        assert_eq!(reopened.compatibility_defaults().unwrap(), defaults);
        let stored = reopened.game_compatibility_overrides(&game.id).unwrap();
        assert_eq!(stored, overrides);
        drop(reopened);
    }

    #[test]
    fn compatibility_override_save_rejects_unknown_game() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        assert_eq!(
            database
                .save_game_compatibility_overrides(
                    "00000000-0000-0000-0000-000000000001",
                    GameCompatibilityOverrides::default(),
                )
                .unwrap_err(),
            "game was not found"
        );
        assert_eq!(
            database
                .game_compatibility_overrides("00000000-0000-0000-0000-000000000001")
                .unwrap_err(),
            "game was not found"
        );
        drop(database);
    }

    #[test]
    fn effective_compatibility_config_merges_defaults_and_game_values() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Effective config".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let mut default_environment = BTreeMap::new();
        default_environment.insert("A".to_owned(), "default-a".to_owned());
        default_environment.insert("B".to_owned(), "default-b".to_owned());
        let mut default_dlls = BTreeMap::new();
        default_dlls.insert("d3d11".to_owned(), "native".to_owned());
        database
            .save_compatibility_defaults(CompatibilityDefaults {
                runner_path: Some("/opt/Proton 10.0".to_owned()),
                prefix_root: Some(directory.join("prefixes").to_string_lossy().into_owned()),
                arguments_before: vec!["default-before".to_owned()],
                arguments_after: vec!["default-after".to_owned()],
                working_directory: Some("/games/default".to_owned()),
                environment: default_environment,
                dll_overrides: default_dlls,
                graphics_renderer: GraphicsRenderer::WineD3d,
                wayland: WaylandMode::Native,
                debug_logging: true,
            })
            .unwrap();
        let mut environment = BTreeMap::new();
        environment.insert("B".to_owned(), "game-b".to_owned());
        environment.insert("C".to_owned(), "game-c".to_owned());
        let mut dlls = BTreeMap::new();
        dlls.insert("d3d11".to_owned(), "builtin".to_owned());
        dlls.insert("dxgi".to_owned(), "native".to_owned());
        database
            .save_game_compatibility_overrides(
                &game.id,
                GameCompatibilityOverrides {
                    runner_path: Some("/opt/Proton custom".to_owned()),
                    prefix_path: Some(
                        directory
                            .join("custom-prefix")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    arguments_before: Some(vec!["game-before".to_owned()]),
                    working_directory: Some(String::new()),
                    environment: Some(environment),
                    dll_overrides: Some(dlls),
                    wayland: Some(WaylandMode::Disabled),
                    debug_logging: Some(false),
                    ..GameCompatibilityOverrides::default()
                },
            )
            .unwrap();

        let effective = database.effective_compatibility_config(&game.id).unwrap();
        assert_eq!(effective.runner_path.as_deref(), Some("/opt/Proton custom"));
        assert_eq!(
            effective.prefix_root.as_deref(),
            directory.join("prefixes").to_str()
        );
        assert_eq!(
            effective.prefix_path.as_deref(),
            directory.join("custom-prefix").to_str()
        );
        assert_eq!(effective.arguments_before, vec!["game-before"]);
        assert_eq!(effective.arguments_after, vec!["default-after"]);
        assert_eq!(effective.working_directory, None);
        assert_eq!(
            effective.environment.get("A").map(String::as_str),
            Some("default-a")
        );
        assert_eq!(
            effective.environment.get("B").map(String::as_str),
            Some("game-b")
        );
        assert_eq!(
            effective.environment.get("C").map(String::as_str),
            Some("game-c")
        );
        assert_eq!(
            effective.dll_overrides.get("d3d11").map(String::as_str),
            Some("builtin")
        );
        assert_eq!(
            effective.dll_overrides.get("dxgi").map(String::as_str),
            Some("native")
        );
        assert_eq!(effective.graphics_renderer, GraphicsRenderer::WineD3d);
        assert_eq!(effective.wayland, WaylandMode::Disabled);
        drop(database);
    }

    #[test]
    fn effective_compatibility_config_empty_values_clear_defaults() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Clear config".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let mut default_environment = BTreeMap::new();
        default_environment.insert("A".to_owned(), "default".to_owned());
        let mut default_dlls = BTreeMap::new();
        default_dlls.insert("d3d11".to_owned(), "native".to_owned());
        database
            .save_compatibility_defaults(CompatibilityDefaults {
                runner_path: Some("/usr/bin/wine".to_owned()),
                prefix_root: Some(directory.join("prefixes").to_string_lossy().into_owned()),
                arguments_before: vec!["default".to_owned()],
                arguments_after: vec!["default".to_owned()],
                working_directory: Some("/games/default".to_owned()),
                environment: default_environment,
                dll_overrides: default_dlls,
                ..CompatibilityDefaults::default()
            })
            .unwrap();
        database
            .save_game_compatibility_overrides(
                &game.id,
                GameCompatibilityOverrides {
                    runner_path: Some(String::new()),
                    prefix_path: Some(String::new()),
                    arguments_before: Some(Vec::new()),
                    arguments_after: Some(Vec::new()),
                    working_directory: Some(String::new()),
                    environment: Some(BTreeMap::new()),
                    dll_overrides: Some(BTreeMap::new()),
                    ..GameCompatibilityOverrides::default()
                },
            )
            .unwrap();

        assert_eq!(
            database.effective_compatibility_config(&game.id).unwrap(),
            EffectiveCompatibilityConfig {
                runner_path: None,
                prefix_root: Some(directory.join("prefixes").to_string_lossy().into_owned()),
                prefix_path: None,
                arguments_before: Vec::new(),
                arguments_after: Vec::new(),
                working_directory: None,
                environment: BTreeMap::new(),
                dll_overrides: BTreeMap::new(),
                graphics_renderer: GraphicsRenderer::RunnerDefault,
                wayland: WaylandMode::RunnerDefault,
                debug_logging: false,
                online_fix: false,
                linux_performance: LinuxPerformance::default(),
            }
        );
        drop(database);
    }

    #[test]
    fn typed_compatibility_options_inherit_override_and_reset() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Typed options".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        database
            .save_compatibility_defaults(CompatibilityDefaults {
                graphics_renderer: GraphicsRenderer::WineD3d,
                wayland: WaylandMode::Native,
                debug_logging: true,
                ..CompatibilityDefaults::default()
            })
            .unwrap();
        assert_eq!(
            database.effective_compatibility_config(&game.id).unwrap(),
            EffectiveCompatibilityConfig {
                graphics_renderer: GraphicsRenderer::WineD3d,
                wayland: WaylandMode::Native,
                debug_logging: true,
                ..EffectiveCompatibilityConfig::default()
            }
        );
        database
            .save_game_compatibility_overrides(
                &game.id,
                GameCompatibilityOverrides {
                    wayland: Some(WaylandMode::Disabled),
                    debug_logging: Some(false),
                    online_fix: Some(true),
                    ..GameCompatibilityOverrides::default()
                },
            )
            .unwrap();
        let overridden = database.effective_compatibility_config(&game.id).unwrap();
        assert_eq!(overridden.graphics_renderer, GraphicsRenderer::WineD3d);
        assert_eq!(overridden.wayland, WaylandMode::Disabled);
        assert!(!overridden.debug_logging);
        assert!(overridden.online_fix);
        assert_eq!(
            database
                .game_compatibility_overrides(&game.id)
                .unwrap()
                .online_fix,
            Some(true)
        );

        database
            .save_game_compatibility_overrides(&game.id, GameCompatibilityOverrides::default())
            .unwrap();
        let reset = database.effective_compatibility_config(&game.id).unwrap();
        assert_eq!(reset.graphics_renderer, GraphicsRenderer::WineD3d);
        assert_eq!(reset.wayland, WaylandMode::Native);
        assert!(reset.debug_logging);
        assert!(!reset.online_fix);
        drop(database);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_performance_migration_preserves_overrides_and_validates_persisted_options() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Performance".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        database
            .save_game_compatibility_overrides(
                &game.id,
                GameCompatibilityOverrides {
                    graphics_renderer: Some(GraphicsRenderer::WineD3d),
                    ..GameCompatibilityOverrides::default()
                },
            )
            .unwrap();
        database.with_connection(|connection| {
            connection.execute_batch("ALTER TABLE game_compatibility_overrides DROP COLUMN linux_performance; PRAGMA user_version = 23;").map_err(database_error)
        }).unwrap();
        drop(database);
        let database = Database::open(&directory).unwrap();
        let mut overrides = database.game_compatibility_overrides(&game.id).unwrap();
        assert_eq!(overrides.graphics_renderer, Some(GraphicsRenderer::WineD3d));
        assert_eq!(overrides.linux_performance, LinuxPerformance::default());
        overrides.linux_performance = LinuxPerformance {
            game_mode: true,
            mangohud: true,
            gamescope: Some(GamescopeConfig {
                width: Some(1280),
                height: Some(720),
                fps: Some(123),
            }),
            wrapper: vec!["taskset".to_owned(), "-c".to_owned(), "0-7".to_owned()],
        };
        database
            .save_game_compatibility_overrides(&game.id, overrides.clone())
            .unwrap();
        drop(database);
        let database = Database::open(&directory).unwrap();
        assert_eq!(
            database.game_compatibility_overrides(&game.id).unwrap(),
            overrides
        );
        let mut invalid = overrides.clone();
        invalid.linux_performance.gamescope.as_mut().unwrap().width = Some(1);
        assert!(
            database
                .save_game_compatibility_overrides(&game.id, invalid)
                .is_err()
        );
        assert_eq!(
            database
                .effective_compatibility_config(&game.id)
                .unwrap()
                .linux_performance,
            overrides.linux_performance
        );
        drop(database);
    }

    #[test]
    fn rejects_updates_without_an_effective_name() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Manual".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let error = database
            .update_game(UpdateGameInput {
                id: game.id,
                steam_app_id: None,
                automatic_name: None,
                name_override: None,
            })
            .unwrap_err();
        assert_eq!(error, "a game needs an automatic name or a name override");
        drop(database);
    }

    #[test]
    fn steam_start_preference_defaults_on_and_persists() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Test game".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap();
        assert!(database.start_steam_before_launch(&game.id).unwrap());

        database
            .set_start_steam_before_launch(&game.id, false)
            .unwrap();
        drop(database);
        let reopened = Database::open(&directory).unwrap();
        assert!(!reopened.start_steam_before_launch(&game.id).unwrap());
        assert!(
            reopened
                .set_start_steam_before_launch(&uuid::Uuid::new_v4().to_string(), true)
                .is_err()
        );
    }

    #[test]
    fn account_selection_persists_and_app_id_change_clears_it() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Test game".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap();
        let selected = database
            .set_game_steam_account(&game.id, Some("76561198000000001"))
            .unwrap();
        assert_eq!(
            selected.steam_account_id.as_deref(),
            Some("76561198000000001")
        );
        assert_eq!(
            database
                .update_game(UpdateGameInput {
                    id: game.id.clone(),
                    steam_app_id: Some(400),
                    automatic_name: None,
                    name_override: Some("Renamed".to_owned()),
                })
                .unwrap()
                .steam_account_id,
            selected.steam_account_id
        );
        drop(database);
        let reopened = Database::open(&directory).unwrap();
        assert_eq!(
            reopened.games().unwrap()[0].steam_account_id.as_deref(),
            Some("76561198000000001")
        );
        assert_eq!(
            reopened
                .update_game(UpdateGameInput {
                    id: game.id,
                    steam_app_id: Some(401),
                    automatic_name: None,
                    name_override: Some("Renamed".to_owned()),
                })
                .unwrap()
                .steam_account_id,
            None
        );
        drop(reopened);
    }

    #[test]
    fn account_selection_rejects_invalid_ids_and_games_without_steam_app_id() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Test game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        for id in ["0", "01", "18446744073709551616", "x"] {
            assert_eq!(
                database
                    .set_game_steam_account(&game.id, Some(id))
                    .unwrap_err(),
                "Steam ID is invalid"
            );
        }
        assert_eq!(
            database
                .set_game_steam_account(&game.id, Some("76561198000000001"))
                .unwrap_err(),
            "game was not found or has no Steam App ID"
        );
        drop(database);
    }

    #[test]
    fn preserves_an_unsupported_newer_schema_for_recovery() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        database
            .save_settings(Settings {
                theme: Theme::Light,
                steam_library_poll_minutes: 15,
                ..Settings::default()
            })
            .unwrap();
        database
            .with_connection(|connection| {
                connection
                    .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                    .map_err(database_error)
            })
            .unwrap();
        drop(database);

        assert!(Database::open(&directory).is_err());

        let connection = Connection::open(directory.join("legio.sqlite3")).unwrap();
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION + 1);
        let theme: String = connection
            .query_row(
                "SELECT value FROM settings WHERE key = 'theme'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(theme, "light");
        drop(connection);
    }

    #[test]
    fn hidden_steam_games_stay_hidden_after_reopen_and_can_be_restored() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let steam = database
            .create_game(CreateGameInput {
                name: "Portal".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap();
        database
            .with_connection(|connection| {
                connection
                    .execute(
                        "UPDATE games SET steam_install_path = '/steam/Portal' WHERE id = ?1",
                        [&steam.id],
                    )
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        let steam = database.game(&steam.id).unwrap();
        let manual = database
            .create_game(CreateGameInput {
                name: "Manual".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        assert!(database.set_game_hidden(&manual.id, true).is_err());
        database.set_game_hidden(&steam.id, true).unwrap();
        assert_eq!(database.visible_games().unwrap(), vec![manual.clone()]);
        assert_eq!(
            database.games().unwrap(),
            vec![manual.clone(), steam.clone()]
        );
        assert_eq!(database.hidden_steam_games().unwrap(), vec![steam.clone()]);
        drop(database);

        let reopened = Database::open(&directory).unwrap();
        assert_eq!(reopened.hidden_steam_games().unwrap(), vec![steam.clone()]);
        reopened.set_game_hidden(&steam.id, false).unwrap();
        assert!(reopened.hidden_steam_games().unwrap().is_empty());
        assert_eq!(reopened.visible_games().unwrap(), vec![manual, steam]);
        drop(reopened);
    }

    #[test]
    fn synced_steam_games_cannot_be_removed_until_sync_is_disabled() {
        let directory = TempDir::new();
        let database = Database::open(&directory).unwrap();
        let metadata_only = database
            .create_game(CreateGameInput {
                name: "Metadata only".to_owned(),
                steam_app_id: Some(401),
            })
            .unwrap();
        database.remove_game(&metadata_only.id).unwrap();
        let steam = database
            .create_game(CreateGameInput {
                name: "Portal".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap();
        database
            .with_connection(|connection| {
                connection
                    .execute(
                        "UPDATE games SET steam_install_path = '/steam/Portal' WHERE id = ?1",
                        [&steam.id],
                    )
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        let steam = database.game(&steam.id).unwrap();
        assert!(database.remove_game(&steam.id).is_err());
        assert_eq!(database.game(&steam.id).unwrap(), steam);
        let mut settings = database.settings().unwrap();
        settings.sync_steam_games = false;
        database.save_settings(settings).unwrap();
        database.remove_game(&steam.id).unwrap();
        assert!(database.game(&steam.id).is_err());
        drop(database);
    }
}
