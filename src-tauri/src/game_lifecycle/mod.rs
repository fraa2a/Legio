#[cfg(target_os = "linux")]
mod compatibility_command;
mod monitor;
#[cfg(target_os = "linux")]
mod prefix;
mod steam_log;
mod strategy;
mod validation;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

#[cfg(target_os = "linux")]
use crate::compatibility_logs::{CompatibilityLog, CompatibilityLogState};
use crate::database::AppliedCompatibilityOptions;
use crate::database::{Database, DatabaseState};
use serde::Serialize;
use strategy::{LaunchStrategy, RunnerSource, StartAction};
use tauri::{AppHandle, Manager, Runtime};

use crate::{game_process, steam_process};

pub(crate) use validation::validate_launch_arguments;
#[cfg(target_os = "linux")]
pub(crate) use validation::{validate_launch_environment, validate_saved_compatibility};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GameStatus {
    Idle,
    Launching,
    Running,
}

impl GameStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Launching => "launching",
            Self::Running => "running",
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GameLaunchState {
    pub game_id: String,
    pub status: GameStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compatibility_options: Option<AppliedCompatibilityOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compatibility_log_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compatibility_log_error: Option<String>,
    pub compatibility_log_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner_exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steam_wait: Option<steam_process::SteamWait>,
}

struct Entry {
    app_id: Option<u32>,
    process_target: game_process::ProcessTarget,
    status: GameStatus,
    error: Option<String>,
    compatibility_options: Option<AppliedCompatibilityOptions>,
    #[cfg(target_os = "linux")]
    compatibility_log: Option<CompatibilityLogState>,
    #[cfg(target_os = "linux")]
    compatibility_log_error: Option<String>,
    runner_exit_code: Option<i32>,
    steam_wait: Option<steam_process::SteamWait>,
    cancel: Arc<AtomicBool>,
    prefix: Option<PathBuf>,
}

/// What the launch worker needs to follow a launch.
struct LaunchContext {
    strategy: LaunchStrategy,
    steam_log_path: Option<PathBuf>,
    session_database: Option<Arc<Database>>,
    #[cfg(target_os = "linux")]
    compatibility_log: Option<CompatibilityLog>,
}

impl LaunchContext {
    fn new(strategy: LaunchStrategy, session_database: Option<Arc<Database>>) -> Self {
        Self {
            strategy,
            steam_log_path: None,
            session_database,
            #[cfg(target_os = "linux")]
            compatibility_log: None,
        }
    }
}

/// The launch profile a launch uses. `LastUsed` resolves to the profile the
/// game last started with, or its base settings.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum LaunchProfileChoice {
    LastUsed,
    Base,
    Profile { id: String },
}

impl LaunchProfileChoice {
    pub(crate) fn resolve(
        self,
        database: &Database,
        game_id: &str,
    ) -> Result<Option<String>, String> {
        Ok(match self {
            Self::LastUsed => database.launch_profiles()?.last_used.get(game_id).cloned(),
            Self::Base => None,
            Self::Profile { id } => Some(id),
        })
    }
}

#[derive(Clone)]
pub(crate) struct GameLaunchManager {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
    operations: Arc<Mutex<()>>,
    transfers: Arc<Mutex<HashSet<String>>>,
    changes: tokio::sync::watch::Sender<()>,
    journal: Option<crate::launch_journal::LaunchJournal>,
    #[cfg(target_os = "linux")]
    compatibility_log_root: Option<Result<PathBuf, String>>,
}

pub(crate) struct TransferReservation {
    transfers: Arc<Mutex<HashSet<String>>>,
    game_id: String,
}

impl Drop for TransferReservation {
    fn drop(&mut self) {
        self.transfers
            .lock()
            // Removing this entry is safe even after a panic poisoned the lock; keeping it would block the item forever.
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.game_id);
    }
}

impl Default for GameLaunchManager {
    fn default() -> Self {
        Self {
            entries: Arc::default(),
            operations: Arc::default(),
            transfers: Arc::default(),
            changes: tokio::sync::watch::channel(()).0,
            journal: None,
            #[cfg(target_os = "linux")]
            compatibility_log_root: None,
        }
    }
}

impl GameLaunchManager {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_log_directory(directory: Result<PathBuf, String>) -> Self {
        Self {
            journal: Some(crate::launch_journal::LaunchJournal::new(directory.clone())),
            #[cfg(target_os = "linux")]
            compatibility_log_root: Some(directory),
            ..Self::default()
        }
    }

    pub(crate) fn subscribe_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.changes.subscribe()
    }

    pub(crate) fn operation(&self) -> Result<std::sync::MutexGuard<'_, ()>, String> {
        self.operations
            .lock()
            .map_err(|_| "Game operation lock was poisoned".to_owned())
    }

    pub(crate) fn reserve_transfer(&self, game_id: &str) -> Result<TransferReservation, String> {
        self.require_idle(game_id)?;
        self.transfers
            .lock()
            .map_err(|_| "Transfer reservation lock was poisoned".to_owned())?
            .insert(game_id.to_owned());
        Ok(TransferReservation {
            transfers: self.transfers.clone(),
            game_id: game_id.to_owned(),
        })
    }

    pub(crate) fn require_idle(&self, game_id: &str) -> Result<(), String> {
        if self
            .transfers
            .lock()
            .map_err(|_| "Transfer reservation lock was poisoned".to_owned())?
            .contains(game_id)
        {
            return Err("Wait for the game transfer to finish".to_owned());
        }
        if self
            .lock()?
            .get(game_id)
            .is_some_and(|entry| entry.status != GameStatus::Idle)
        {
            return Err("Stop the game before changing its installation".to_owned());
        }
        Ok(())
    }

    pub(crate) fn list(&self) -> Result<Vec<GameLaunchState>, String> {
        let entries = self.lock()?;
        Ok(entries
            .iter()
            .map(|(game_id, entry)| {
                #[cfg(target_os = "linux")]
                let (compatibility_log_path, compatibility_log_error, compatibility_log_truncated) =
                    entry.compatibility_log.as_ref().map_or(
                        (None, entry.compatibility_log_error.clone(), false),
                        |log| {
                            (
                                Some(log.directory().to_path_buf()),
                                log.output_error(),
                                log.truncated(),
                            )
                        },
                    );
                #[cfg(not(target_os = "linux"))]
                let (compatibility_log_path, compatibility_log_error, compatibility_log_truncated) =
                    (None, None, false);
                GameLaunchState {
                    game_id: game_id.clone(),
                    status: entry.status,
                    error: entry.error.clone(),
                    compatibility_options: entry.compatibility_options.clone(),
                    compatibility_log_path,
                    compatibility_log_error,
                    compatibility_log_truncated,
                    runner_exit_code: entry.runner_exit_code,
                    steam_wait: entry.steam_wait,
                }
            })
            .collect())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn compatibility_logs_directory(&self) -> Result<PathBuf, String> {
        let directory = self
            .compatibility_log_root
            .as_ref()
            .ok_or_else(|| "Compatibility log directory is unavailable".to_owned())?
            .as_ref()
            .map_err(|error| format!("Could not resolve application log directory: {error}"))?;
        crate::compatibility_logs::directory(directory)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn compatibility_logs_directory(&self) -> Result<PathBuf, String> {
        Err("Compatibility logs are supported on Linux only".to_owned())
    }

    /// Starts a game with the chosen launch profile. Every launch request, from the
    /// window, a shortcut, the command line or the tray, comes through here, so each
    /// one is journaled and remembers the profile it used.
    pub(crate) fn launch<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        game_id: &str,
        profile: LaunchProfileChoice,
        confirm_account_switch: bool,
    ) -> Result<(), String> {
        self.record_launch_request(game_id, false);
        let result = app
            .state::<DatabaseState>()
            .database()
            .and_then(|database| profile.resolve(database, game_id))
            .and_then(|profile_id| {
                self.launch_game(
                    app.clone(),
                    game_id.to_owned(),
                    confirm_account_switch,
                    profile_id.clone(),
                )
                .map(|()| profile_id)
            });
        match result {
            Ok(profile_id) => {
                record_last_launch_profile(app, game_id, profile_id.as_deref());
                Ok(())
            }
            Err(error) => {
                self.record_launch_request(game_id, true);
                Err(error)
            }
        }
    }

    fn record_launch_request(&self, game_id: &str, failed: bool) {
        if let Some(journal) = &self.journal {
            journal.record(game_id, "request", failed, None);
        }
    }

    /// Launches a game the way its installation needs: through Steam, directly,
    /// or through a compatibility runner on Linux.
    fn launch_game<R: Runtime>(
        &self,
        app: AppHandle<R>,
        game_id: String,
        confirm_account_switch: bool,
        profile_id: Option<String>,
    ) -> Result<(), String> {
        self.launch_game_with(
            app,
            game_id,
            confirm_account_switch,
            profile_id,
            RunnerSource::Installed,
        )
    }

    fn launch_game_with<R: Runtime>(
        &self,
        app: AppHandle<R>,
        game_id: String,
        confirm_account_switch: bool,
        profile_id: Option<String>,
        runners: RunnerSource,
    ) -> Result<(), String> {
        crate::startup_recovery::require_ready(&app)?;
        let _operation = self.operation()?;
        let database = app.state::<DatabaseState>().shared_database()?;
        // Recovering an interrupted transfer can move the game, so it runs before the game is read.
        self.require_idle(&game_id)?;
        crate::game_transfer::ensure_launchable(&database, &game_id)?;
        let game = database.game(&game_id)?;
        let profile = database
            .launch_profile(&game_id, profile_id.as_deref())?
            .map(|profile| profile.overrides);
        let plan = strategy::plan_launch(
            &app,
            &database,
            &game,
            profile.as_ref(),
            confirm_account_switch,
            runners,
        )?;
        crate::download_policy::protect_launch(&app, &game_id)?;
        let cancel = self.reserve_launch(
            &game_id,
            plan.strategy.steam_app_id(),
            plan.process_target.clone(),
            plan.applied_options.clone(),
            plan.prefix.as_deref(),
        )?;
        let process_target = plan.process_target.clone();
        let context = LaunchContext::new(plan.strategy, Some(database));
        let (start, context) =
            self.release_on_error(&game_id, plan.prepare_start(&app, &game, self, context))?;
        self.spawn_launch(game_id, process_target, cancel, context, start)
    }

    fn spawn_launch<R: Runtime>(
        &self,
        game_id: String,
        process_target: game_process::ProcessTarget,
        cancel: Arc<AtomicBool>,
        context: LaunchContext,
        start: StartAction<R>,
    ) -> Result<(), String> {
        let manager = self.clone();
        let worker_id = game_id.clone();
        let spawned = thread::Builder::new()
            .name(format!("legio-launch-{game_id}"))
            .spawn(move || {
                let start_id = worker_id.clone();
                manager.run_launch(worker_id, process_target, cancel, context, |cancel| {
                    start.run(&manager, &start_id, cancel)
                });
            });
        if let Err(error) = spawned {
            self.set_state(&game_id, GameStatus::Idle, Some(error.to_string()));
            return Err(format!("Could not start game launch task: {error}"));
        }
        Ok(())
    }

    pub(crate) fn cancel(&self, game_id: &str) -> Result<(), String> {
        let entries = self.lock()?;
        let entry = entries
            .get(game_id)
            .ok_or_else(|| "This game is not launching".to_owned())?;
        if entry.status != GameStatus::Launching {
            return Err("This game is not launching".to_owned());
        }
        entry.cancel.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn stop(&self, game_id: &str) -> Result<(), String> {
        let process_target = {
            let entries = self.lock()?;
            let entry = entries
                .get(game_id)
                .filter(|entry| entry.status == GameStatus::Running)
                .ok_or_else(|| "This game is not running".to_owned())?;
            entry.process_target.clone()
        };
        game_process::stop(&process_target)
    }

    fn reserve_launch(
        &self,
        game_id: &str,
        app_id: Option<u32>,
        process_target: game_process::ProcessTarget,
        compatibility_options: Option<AppliedCompatibilityOptions>,
        prefix: Option<&Path>,
    ) -> Result<Arc<AtomicBool>, String> {
        if self
            .transfers
            .lock()
            .map_err(|_| "Transfer reservation lock was poisoned".to_owned())?
            .contains(game_id)
        {
            return Err("Wait for the game transfer to finish".to_owned());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let mut entries = self.lock()?;
        if entries.get(game_id).is_some_and(|entry| {
            matches!(entry.status, GameStatus::Launching | GameStatus::Running)
        }) {
            return Err("This game is already launching or running".to_owned());
        }
        if app_id.is_some_and(|app_id| {
            entries.values().any(|entry| {
                entry.app_id == Some(app_id)
                    && matches!(entry.status, GameStatus::Launching | GameStatus::Running)
            })
        }) {
            return Err("This Steam App ID is already launching or running".to_owned());
        }
        if prefix.is_some_and(|prefix| {
            entries.values().any(|entry| {
                entry.prefix.as_deref() == Some(prefix) && entry.status != GameStatus::Idle
            })
        }) {
            return Err(
                "This compatibility prefix is already used by a launching or running game"
                    .to_owned(),
            );
        }
        entries.insert(
            game_id.to_owned(),
            Entry {
                app_id,
                process_target,
                status: GameStatus::Launching,
                error: None,
                compatibility_options,
                #[cfg(target_os = "linux")]
                compatibility_log: None,
                #[cfg(target_os = "linux")]
                compatibility_log_error: None,
                runner_exit_code: None,
                steam_wait: None,
                cancel: Arc::clone(&cancel),
                prefix: prefix.map(Path::to_path_buf),
            },
        );
        self.changes.send_replace(());
        Ok(cancel)
    }

    fn set_process_target(
        &self,
        game_id: &str,
        process_target: game_process::ProcessTarget,
    ) -> Result<(), String> {
        let mut entries = self.lock()?;
        let entry = entries
            .get_mut(game_id)
            .ok_or_else(|| "Game launch state disappeared".to_owned())?;
        entry.process_target = process_target;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn set_compatibility_log_state(
        &self,
        game_id: &str,
        log: Option<CompatibilityLogState>,
    ) -> Result<(), String> {
        let mut entries = self.lock()?;
        let entry = entries
            .get_mut(game_id)
            .ok_or_else(|| "Game launch state disappeared".to_owned())?;
        entry.compatibility_log = log;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn set_compatibility_log_error(&self, game_id: &str, error: String) -> Result<(), String> {
        if let Some(entry) = self.lock()?.get_mut(game_id) {
            entry.compatibility_log_error = Some(error);
        }
        Ok(())
    }

    fn set_steam_wait(&self, game_id: &str, wait: steam_process::SteamWait) {
        if let Some(journal) = &self.journal {
            journal.record(
                game_id,
                match wait {
                    steam_process::SteamWait::Starting => "waiting_for_steam",
                    steam_process::SteamWait::SigningIn => "waiting_for_steam_sign_in",
                },
                false,
                None,
            );
        }
        let mut entries = match self.lock() {
            Ok(entries) => entries,
            Err(error) => {
                crate::application_log::failure("record_steam_wait", error);
                return;
            }
        };
        if let Some(entry) = entries.get_mut(game_id)
            && entry.status == GameStatus::Launching
        {
            entry.steam_wait = Some(wait);
            self.changes.send_replace(());
        }
    }

    fn set_runner_exit_code(&self, game_id: &str, code: i32) {
        if let Some(journal) = &self.journal {
            journal.record(game_id, "runner_exit", code != 0, Some(code));
        }
        let mut entries = match self.lock() {
            Ok(entries) => entries,
            Err(error) => {
                crate::application_log::failure("record_runner_exit", error);
                return;
            }
        };
        if let Some(entry) = entries.get_mut(game_id)
            && entry.compatibility_options.is_some()
        {
            entry.runner_exit_code = Some(code);
        }
    }

    fn set_running(&self, game_id: &str, error: Option<String>) -> bool {
        let mut entries = match self.lock() {
            Ok(entries) => entries,
            Err(lock_error) => {
                // The launch state cannot be read, so it cannot show a cancellation either.
                // Keep the game running instead of stopping it.
                crate::application_log::failure("mark_game_running", lock_error);
                return true;
            }
        };
        let Some(entry) = entries.get_mut(game_id) else {
            return false;
        };
        if entry.cancel.load(Ordering::Acquire) {
            return false;
        }
        entry.status = GameStatus::Running;
        entry.error = error;
        entry.steam_wait = None;
        #[cfg(target_os = "linux")]
        if let Some(log) = &entry.compatibility_log {
            log.record_event("running", entry.error.as_deref());
        }
        if let Some(journal) = &self.journal {
            journal.record(game_id, "running", entry.error.is_some(), None);
        }
        self.changes.send_replace(());
        true
    }

    /// Returns the launch reservation to idle when a step after `reserve_launch` fails.
    fn release_on_error<T>(&self, game_id: &str, result: Result<T, String>) -> Result<T, String> {
        result.inspect_err(|error| self.set_state(game_id, GameStatus::Idle, Some(error.clone())))
    }

    fn set_state(&self, game_id: &str, status: GameStatus, error: Option<String>) {
        if let Some(journal) = &self.journal {
            journal.record(game_id, status.as_str(), error.is_some(), None);
        }
        let mut entries = match self.lock() {
            Ok(entries) => entries,
            Err(lock_error) => {
                crate::application_log::failure("update_game_launch_state", lock_error);
                return;
            }
        };
        if let Some(entry) = entries.get_mut(game_id) {
            #[cfg(target_os = "linux")]
            if let Some(log) = &entry.compatibility_log {
                log.record_event(status.as_str(), error.as_deref());
            }
            #[cfg(windows)]
            if status == GameStatus::Idle {
                game_process::release_native_history(&entry.process_target);
            }
            entry.status = status;
            entry.error = error;
            entry.steam_wait = None;
            self.changes.send_replace(());
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, Entry>>, String> {
        self.entries
            .lock()
            .map_err(|_| "Game launch state is unavailable after an earlier task failed".to_owned())
    }
}

/// A failure here does not fail the launch that already started.
fn record_last_launch_profile<R: Runtime>(
    app: &AppHandle<R>,
    game_id: &str,
    profile_id: Option<&str>,
) {
    let outcome = app
        .state::<DatabaseState>()
        .database()
        .and_then(|database| database.set_last_launch_profile(game_id, profile_id));
    if let Err(error) = outcome {
        crate::application_log::failure("launch_profile_last_used", error);
    }
}

pub(crate) fn remove_game(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::startup_recovery::require_ready(app)?;
    let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
    let _operation = manager.operation()?;
    manager.require_idle(id)?;
    crate::modding::launch::restore_before_removal(app, id);
    app.state::<DatabaseState>().database()?.remove_game(id)?;
    cleanup_removed_game(app, id)
}

pub(crate) fn cleanup_removed_game(app: &AppHandle, id: &str) -> Result<(), String> {
    let mut errors = Vec::new();
    if let Err(error) = app
        .state::<crate::game_artwork::GameArtworkStore>()
        .remove_for_game(id)
    {
        errors.push(format!("custom artwork: {error}"));
    }
    if let Err(error) = crate::desktop_shortcuts::remove(id) {
        errors.push(format!("desktop shortcuts: {error}"));
    }
    match app.path().app_data_dir() {
        Ok(data_dir) => {
            if let Err(error) = remove_modding_directory(&data_dir, id) {
                errors.push(format!("mod profiles: {error}"));
            }
        }
        Err(error) => errors.push(format!("mod profiles: {error}")),
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Game was removed, but cleanup failed: {}",
            errors.join("; ")
        ))
    }
}

fn remove_modding_directory(data_dir: &Path, game_id: &str) -> Result<(), String> {
    let directory = crate::modding::paths::ModdingPaths::new(data_dir).game_dir(game_id)?;
    match fs::remove_dir_all(&directory) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Could not remove {}: {error}", directory.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::runner_discovery::{self, RunnerKind};
    #[cfg(target_os = "linux")]
    use prefix::{game_compatdata_path, game_wine_prefix};
    #[cfg(target_os = "linux")]
    use std::process::Child;
    use std::time::{Duration, Instant};
    use tauri::Manager;

    #[test]
    fn removes_only_the_game_modding_directory() {
        let data_dir =
            std::env::temp_dir().join(format!("legio-modding-cleanup-{}", uuid::Uuid::new_v4()));
        let removed = "00000000-0000-4000-8000-000000000001";
        let kept = "00000000-0000-4000-8000-000000000002";
        let games = data_dir.join("modding").join("games");
        fs::create_dir_all(games.join(removed).join("profiles")).unwrap();
        fs::create_dir_all(games.join(kept)).unwrap();
        remove_modding_directory(&data_dir, removed).unwrap();
        assert!(!games.join(removed).exists());
        assert!(games.join(kept).exists());
        remove_modding_directory(&data_dir, removed).unwrap();
        assert!(remove_modding_directory(&data_dir, "../x").is_err());
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn transfer_reserves_only_its_game_and_cancel_wins_running_transition() {
        let manager = GameLaunchManager::default();
        let operation = manager.operation().unwrap();
        let reservation = manager.reserve_transfer("one").unwrap();
        drop(operation);
        assert!(manager.operations.try_lock().is_ok());
        assert!(manager.require_idle("one").is_err());
        manager.require_idle("two").unwrap();
        let target = game_process::ProcessTarget::Steam {
            app_id: 400,
            install_path: PathBuf::new(),
        };
        assert!(
            manager
                .reserve_launch("one", Some(400), target.clone(), None, None)
                .is_err()
        );
        manager
            .reserve_launch("two", Some(400), target.clone(), None, None)
            .unwrap();
        manager.cancel("two").unwrap();
        assert!(!manager.set_running("two", None));
        assert_eq!(manager.list().unwrap()[0].status, GameStatus::Launching);
        drop(reservation);
        manager.require_idle("one").unwrap();
        manager
            .reserve_launch("one", Some(401), target, None, None)
            .unwrap();
        assert!(manager.set_running("one", None));
        assert!(manager.cancel("one").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wine_and_proton_reuse_the_actual_prefix_without_moving_saves() {
        let root = test_dir("prefix-layout");
        fs::create_dir_all(root.join("pfx/drive_c")).unwrap();
        let saved = root.join("pfx/drive_c/save.dat");
        fs::write(&saved, b"save").unwrap();
        let expected = dunce::canonicalize(root.join("pfx")).unwrap();
        assert_eq!(game_wine_prefix(&root, RunnerKind::Wine).unwrap(), expected);
        assert_eq!(
            game_wine_prefix(&root, RunnerKind::GeProton).unwrap(),
            expected
        );
        assert_eq!(fs::read(saved).unwrap(), b"save");
        let direct = test_dir("wine-prefix-layout");
        fs::create_dir_all(direct.join("drive_c")).unwrap();
        assert_eq!(
            game_wine_prefix(&direct, RunnerKind::Proton).unwrap(),
            direct
        );
        assert!(!direct.join("pfx").exists());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(direct).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prefix_layout_rejects_separate_empty_pfx_and_escaping_links_but_accepts_umu_alias() {
        let root = test_dir("prefix-conflict");
        fs::create_dir_all(root.join("drive_c")).unwrap();
        fs::write(root.join("drive_c/save.dat"), b"saved").unwrap();
        fs::create_dir(root.join("pfx")).unwrap();
        assert!(
            game_wine_prefix(&root, RunnerKind::GeProton)
                .unwrap_err()
                .contains("separate pfx")
        );
        assert_eq!(game_wine_prefix(&root, RunnerKind::Wine).unwrap(), root);
        assert_eq!(fs::read(root.join("drive_c/save.dat")).unwrap(), b"saved");
        fs::remove_dir(root.join("pfx")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("pfx")).unwrap();
        assert_eq!(game_wine_prefix(&root, RunnerKind::Proton).unwrap(), root);
        fs::remove_file(root.join("pfx")).unwrap();
        let compatdata = root.join("other-game");
        fs::create_dir(&compatdata).unwrap();
        std::os::unix::fs::symlink(&root, compatdata.join("pfx")).unwrap();
        assert!(
            game_wine_prefix(&compatdata, RunnerKind::Wine)
                .unwrap_err()
                .contains("escapes")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prefix_reservation_prevents_concurrent_games_and_releases_when_idle() {
        let manager = GameLaunchManager::new();
        let prefix = Path::new("/test/shared-prefix");
        let target = game_process::ProcessTarget::Runner {
            token: "test".to_owned(),
            executable_path: PathBuf::from("/test/game.exe"),
            installation_root: None,
            launcher_pid: None,
        };
        manager
            .reserve_launch("one", None, target.clone(), None, Some(prefix))
            .unwrap();
        assert!(
            manager
                .reserve_launch("two", None, target.clone(), None, Some(prefix))
                .is_err()
        );
        manager.set_state("one", GameStatus::Running, None);
        assert!(
            manager
                .reserve_launch("two", None, target.clone(), None, Some(prefix))
                .is_err()
        );
        manager.set_state("one", GameStatus::Idle, None);
        manager
            .reserve_launch("two", None, target, None, Some(prefix))
            .unwrap();
    }

    #[tokio::test]
    async fn deferred_extraction_resumes_on_game_exit_or_setting_change() {
        let root = test_dir("extraction-scheduling");
        let queue =
            crate::download_queue::DownloadQueueState::new(Ok(root.clone()), "test").unwrap();
        let manager = GameLaunchManager::new();
        manager
            .reserve_launch(
                "game",
                Some(42),
                game_process::ProcessTarget::Steam {
                    app_id: 42,
                    install_path: root.clone(),
                },
                None,
                None,
            )
            .unwrap();
        queue.set_defer_extraction(true);
        assert!(
            tokio::time::timeout(Duration::from_millis(25), queue.wait_for_idle(&manager))
                .await
                .is_err()
        );
        let release = async {
            tokio::task::yield_now().await;
            manager.set_state("game", GameStatus::Idle, None);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(queue.wait_for_idle(&manager), release)
        })
        .await
        .unwrap();
        result.unwrap();
        manager.set_state("game", GameStatus::Running, None);
        let disable = async {
            tokio::task::yield_now().await;
            queue.set_defer_extraction(false);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(queue.wait_for_idle(&manager), disable)
        })
        .await
        .unwrap();
        result.unwrap();
        assert_eq!(manager.list().unwrap()[0].status, GameStatus::Running);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn launch_profile_choice_resolves_last_used_base_and_explicit() {
        let directory = crate::test_support::TempDir::new();
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Game".into(),
                steam_app_id: None,
            })
            .unwrap();
        let choice = |json: &str| serde_json::from_str::<LaunchProfileChoice>(json).unwrap();
        assert_eq!(
            choice(r#"{"kind":"last_used"}"#)
                .resolve(&database, &game.id)
                .unwrap(),
            None
        );
        let profile = database
            .create_launch_profile(&game.id, "Window", Default::default())
            .unwrap()
            .profiles[0]
            .id
            .clone();
        database
            .set_last_launch_profile(&game.id, Some(&profile))
            .unwrap();
        assert_eq!(
            choice(r#"{"kind":"last_used"}"#)
                .resolve(&database, &game.id)
                .unwrap(),
            Some(profile.clone())
        );
        assert_eq!(
            choice(r#"{"kind":"base"}"#)
                .resolve(&database, &game.id)
                .unwrap(),
            None
        );
        assert_eq!(
            choice(r#"{"kind":"profile","id":"other"}"#)
                .resolve(&database, &game.id)
                .unwrap(),
            Some("other".to_owned())
        );
    }

    #[test]
    fn update_policy_locks_running_game_and_restores_priority_on_exit() {
        let root = test_dir("update-policy");
        let database = crate::database::Database::open(&root).unwrap();
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Game".into(),
                steam_app_id: Some(400),
            })
            .unwrap();
        let queue =
            crate::download_queue::DownloadQueueState::new(Ok(root.clone()), "test").unwrap();
        let manager = GameLaunchManager::new();
        let mut settings = database.settings().unwrap();
        settings.download_while_playing = true;
        settings.automatic_game_updates = true;
        database.save_settings(settings).unwrap();
        let first = uuid::Uuid::new_v4().to_string();
        let next = uuid::Uuid::new_v4().to_string();
        for (id, target, status, position) in [
            (
                &first,
                Some(game.id.as_str()),
                crate::download_queue::DownloadStatus::Downloading,
                1,
            ),
            (
                &next,
                None,
                crate::download_queue::DownloadStatus::Queued,
                2,
            ),
        ] {
            let row = crate::download_queue::store::TestDownload::new(id, status)
                .app(400)
                .version("2")
                .size(10)
                .position(position)
                .automatic();
            match target {
                Some(game_id) => row.update_of(game_id),
                None => row,
            }
            .insert(&database)
            .unwrap();
        }
        manager
            .reserve_launch(
                &game.id,
                Some(400),
                game_process::ProcessTarget::Steam {
                    app_id: 400,
                    install_path: root.clone(),
                },
                None,
                None,
            )
            .unwrap();
        crate::download_policy::sync(&database, &manager, &queue).unwrap();
        assert!(crate::download_policy::require_resumable(&database, &manager, &first).is_err());
        let state = |id: &str| {
            database
                .with_connection(|c| {
                    c.query_row(
                        "SELECT status,pause_reason FROM downloads WHERE id=?1",
                        [id],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                    )
                    .map_err(crate::database::database_error)
                })
                .unwrap()
        };
        assert_eq!(
            state(&first),
            ("paused".into(), Some("game_running".into()))
        );
        assert_eq!(state(&next), ("queued".into(), None));
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE downloads SET status='downloading' WHERE id=?1",
                    [&next],
                )
                .map_err(crate::database::database_error)?;
                Ok(())
            })
            .unwrap();
        manager.set_state(&game.id, GameStatus::Idle, None);
        crate::download_policy::sync(&database, &manager, &queue).unwrap();
        assert_eq!(state(&first), ("queued".into(), None));
        assert_eq!(state(&next), ("queued".into(), None));
        let priority: bool = database.with_connection(|c| c.query_row("SELECT a.queue_position < b.queue_position FROM downloads a,downloads b WHERE a.id=?1 AND b.id=?2", rusqlite::params![first,next], |row| row.get(0)).map_err(crate::database::database_error)).unwrap();
        assert!(priority);
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn update_policy_allows_manual_override_only_for_another_game() {
        let root = test_dir("update-policy-override");
        let database = crate::database::Database::open(&root).unwrap();
        assert!(!database.settings().unwrap().automatic_game_updates);
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Game".into(),
                steam_app_id: Some(400),
            })
            .unwrap();
        let queue =
            crate::download_queue::DownloadQueueState::new(Ok(root.clone()), "test").unwrap();
        let manager = GameLaunchManager::new();
        let mut settings = database.settings().unwrap();
        settings.download_while_playing = false;
        database.save_settings(settings).unwrap();
        let first = uuid::Uuid::new_v4().to_string();
        let next = uuid::Uuid::new_v4().to_string();
        for (id, target) in [(&first, Some(game.id.as_str())), (&next, None)] {
            let row = crate::download_queue::store::TestDownload::new(
                id,
                crate::download_queue::DownloadStatus::Queued,
            )
            .app(400)
            .version("2")
            .size(10);
            match target {
                Some(game_id) => row.update_of(game_id),
                None => row,
            }
            .insert(&database)
            .unwrap();
        }
        manager
            .reserve_launch(
                &game.id,
                Some(400),
                game_process::ProcessTarget::Steam {
                    app_id: 400,
                    install_path: root.clone(),
                },
                None,
                None,
            )
            .unwrap();
        crate::download_policy::sync(&database, &manager, &queue).unwrap();
        crate::download_policy::manual_start(&database, &manager, &first).unwrap();
        crate::download_policy::manual_start(&database, &manager, &next).unwrap();
        crate::download_policy::sync(&database, &manager, &queue).unwrap();
        assert!(crate::download_policy::require_resumable(&database, &manager, &first).is_err());
        let states: (String,String) = database.with_connection(|c| c.query_row("SELECT a.status,b.status FROM downloads a,downloads b WHERE a.id=?1 AND b.id=?2", rusqlite::params![first,next], |row| Ok((row.get(0)?,row.get(1)?))).map_err(crate::database::database_error)).unwrap();
        assert_eq!(states, ("paused".into(), "queued".into()));
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installation_changes_require_an_idle_game() {
        let manager = GameLaunchManager::new();
        let target = game_process::ProcessTarget::Steam {
            app_id: 400,
            install_path: PathBuf::from("game"),
        };
        manager.require_idle("game").unwrap();
        manager
            .reserve_launch("game", Some(400), target, None, None)
            .unwrap();
        assert!(manager.require_idle("game").is_err());
        manager.require_idle("other-game").unwrap();
        manager.set_state("game", GameStatus::Running, None);
        assert!(manager.require_idle("game").is_err());
        manager.set_state("game", GameStatus::Idle, None);
        manager.require_idle("game").unwrap();
    }

    fn test_dir(label: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "legio-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[cfg(target_os = "linux")]
    fn test_app(database_dir: &Path) -> tauri::App<tauri::test::MockRuntime> {
        test_app_with_logs(database_dir, database_dir)
    }

    #[cfg(target_os = "linux")]
    fn test_app_with_logs(
        database_dir: &Path,
        log_directory: &Path,
    ) -> tauri::App<tauri::test::MockRuntime> {
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = format!("org.legio.test.{}", uuid::Uuid::new_v4());
        tauri::test::mock_builder()
            .manage(DatabaseState::new(Ok(database_dir.to_path_buf())))
            .manage(GameLaunchManager::with_log_directory(Ok(
                log_directory.to_path_buf()
            )))
            .build(context)
            .unwrap()
    }

    fn native_test_app(database_dir: &Path) -> tauri::App<tauri::test::MockRuntime> {
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = format!("org.legio.test.{}", uuid::Uuid::new_v4());
        tauri::test::mock_builder()
            .manage(DatabaseState::new(Ok(database_dir.to_path_buf())))
            .manage(GameLaunchManager::new())
            .build(context)
            .unwrap()
    }

    #[cfg(target_os = "linux")]
    fn create_manual_game(state: &DatabaseState, executable_path: &Path) -> crate::database::Game {
        let game = state
            .database()
            .unwrap()
            .create_game(crate::database::CreateGameInput {
                name: "Controlled game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        fs::write(executable_path, b"controlled test executable").unwrap();
        crate::manual_import::set_executable(state, &game.id, executable_path.to_str().unwrap())
            .unwrap();
        game
    }

    #[cfg(target_os = "linux")]
    fn test_runner(path: &Path, script: &str) -> runner_discovery::InstalledRunner {
        use std::os::unix::fs::PermissionsExt;

        fs::write(path, format!("#!/bin/bash\n{script}")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        runner_discovery::InstalledRunner {
            kind: RunnerKind::Wine,
            name: "Controlled Wine".to_owned(),
            version: "test".to_owned(),
            path: dunce::canonicalize(path)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        }
    }

    #[cfg(target_os = "linux")]
    fn runner_test_target(base: &Path, token: &str) -> game_process::ProcessTarget {
        let executable = base.join("Test Game.exe");
        fs::write(&executable, b"stub").unwrap();
        game_process::ProcessTarget::Runner {
            token: token.to_owned(),
            executable_path: dunce::canonicalize(executable).unwrap(),
            installation_root: None,
            launcher_pid: None,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn launch_state_serializes_applied_compatibility_options() {
        let base = test_dir("compatibility-diagnostics");
        let manager = GameLaunchManager::new();
        let target = runner_test_target(&base, "diagnostic-token");
        manager
            .reserve_launch(
                "manual-game",
                None,
                target,
                Some(AppliedCompatibilityOptions {
                    runner: "GE-Proton10-33".to_owned(),
                    version: "GE-Proton10-33".to_owned(),
                    launch_via_steam: true,
                    graphics_renderer: crate::database::GraphicsRenderer::WineD3d,
                    wayland: crate::database::WaylandMode::Native,
                    debug_logging: true,
                }),
                None,
            )
            .unwrap();
        let state = manager.list().unwrap().pop().unwrap();
        let serialized = serde_json::to_value(state).unwrap();
        assert_eq!(
            serialized["compatibilityOptions"]["runner"],
            "GE-Proton10-33"
        );
        assert_eq!(serialized["compatibilityOptions"]["launchViaSteam"], true);
        assert_eq!(
            serialized["compatibilityOptions"]["graphicsRenderer"],
            "wine_d3d"
        );
        assert_eq!(serialized["compatibilityOptions"]["wayland"], "native");
        assert_eq!(serialized["compatibilityOptions"]["debugLogging"], true);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "linux")]
    fn wait_for_status(manager: &GameLaunchManager, game_id: &str, status: GameStatus) {
        let started = Instant::now();
        while manager
            .list()
            .unwrap()
            .iter()
            .find(|entry| entry.game_id == game_id)
            .unwrap()
            .status
            != status
        {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "game did not reach {status:?}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_native_status(
        manager: &GameLaunchManager,
        game_id: &str,
        status: GameStatus,
    ) -> GameLaunchState {
        let started = Instant::now();
        loop {
            let state = manager
                .list()
                .unwrap()
                .into_iter()
                .find(|entry| entry.game_id == game_id)
                .unwrap();
            if state.status == status {
                return state;
            }
            if status == GameStatus::Running && state.status == GameStatus::Idle {
                panic!("game returned to idle before running: {:?}", state.error);
            }
            assert!(
                started.elapsed() < Duration::from_secs(45),
                "game did not reach {status:?}; last state was {:?}: {:?}",
                state.status,
                state.error
            );
            thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn controlled_native_child_waits_for_stop() {
        if std::env::args().any(|arg| arg == "controlled_native_child_waits_for_stop") {
            thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn native_manager_lifecycle_tracks_a_controlled_process() {
        let base = test_dir("native-manager-lifecycle");
        let database_dir = base.join("database");
        let app = native_test_app(&database_dir);
        let executable = std::env::current_exe().unwrap();
        let (game, database) = {
            let state = app.state::<DatabaseState>();
            let database = state.shared_database().unwrap();
            let game = database
                .create_game(crate::database::CreateGameInput {
                    name: "Controlled native game".to_owned(),
                    steam_app_id: None,
                })
                .unwrap();
            crate::manual_import::set_executable(&state, &game.id, executable.to_str().unwrap())
                .unwrap();
            database
                .save_native_launch_config(
                    &game.id,
                    crate::database::NativeLaunchConfig {
                        arguments: vec!["controlled_native_child_waits_for_stop".to_owned()],
                        working_directory: None,
                        environment: Default::default(),
                    },
                )
                .unwrap();
            (game, database)
        };

        let manager = app.state::<GameLaunchManager>().inner().clone();
        manager
            .launch_game(app.handle().clone(), game.id.clone(), false, None)
            .unwrap();
        let state = wait_for_native_status(&manager, &game.id, GameStatus::Running);
        assert_eq!(state.error, None);
        let active = database
            .playtime_summaries(crate::database::now_milliseconds().unwrap())
            .unwrap()
            .into_iter()
            .find(|summary| summary.game_id == game.id)
            .unwrap();
        assert_eq!(active.active_sessions, 1);

        manager.stop(&game.id).unwrap();
        let state = wait_for_native_status(&manager, &game.id, GameStatus::Idle);
        assert_eq!(state.error, None);
        let reopened = Database::open(&database_dir).unwrap();
        let summary = reopened
            .playtime_summaries(crate::database::now_milliseconds().unwrap())
            .unwrap()
            .into_iter()
            .find(|summary| summary.game_id == game.id)
            .unwrap();
        assert!(summary.total_milliseconds > 0);
        assert_eq!(summary.active_sessions, 0);
        drop(app);
        drop(database);
        drop(reopened);
        // The mock runtime can retain this SQLite file until process exit on Windows.
    }

    #[test]
    fn native_launch_rejects_invalid_stored_environment() {
        let base = test_dir("native-launch-invalid-environment");
        let database_dir = base.join("database");
        let app = native_test_app(&database_dir);
        let executable = std::env::current_exe().unwrap();
        let state = app.state::<DatabaseState>();
        let database = state.shared_database().unwrap();
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Invalid environment".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        crate::manual_import::set_executable(&state, &game.id, executable.to_str().unwrap())
            .unwrap();
        let manager = app.state::<GameLaunchManager>().inner().clone();
        let cases = [
            ("", "value"),
            ("A=B", "value"),
            ("A\0B", "value"),
            ("KEY", "va\0lue"),
            (game_process::LAUNCH_TOKEN_ENV, "value"),
        ];
        for (key, value) in cases {
            // Written directly: the save path rejects these values.
            let environment = serde_json::to_string(
                &[(key, value)]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
            )
            .unwrap();
            database
                .with_connection(|connection| {
                    connection
                        .execute(
                            "INSERT OR REPLACE INTO game_native_launch_config (game_id, arguments, working_directory, environment) VALUES (?1, '[]', NULL, ?2)",
                            rusqlite::params![game.id, environment],
                        )
                        .map_err(|error| error.to_string())
                })
                .unwrap();
            let error = manager
                .launch_game(app.handle().clone(), game.id.clone(), false, None)
                .unwrap_err();
            assert!(error.starts_with("Launch environment"), "{error}");
        }
    }

    #[test]
    fn launch_with_an_unknown_profile_fails_without_starting() {
        let base = test_dir("native-launch-unknown-profile");
        let app = native_test_app(&base.join("database"));
        let state = app.state::<DatabaseState>();
        let game = state
            .shared_database()
            .unwrap()
            .create_game(crate::database::CreateGameInput {
                name: "Game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        crate::manual_import::set_executable(
            &state,
            &game.id,
            std::env::current_exe().unwrap().to_str().unwrap(),
        )
        .unwrap();
        let other = state
            .shared_database()
            .unwrap()
            .create_game(crate::database::CreateGameInput {
                name: "Other".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let foreign = state
            .shared_database()
            .unwrap()
            .create_launch_profile(
                &other.id,
                "Window",
                crate::database::LaunchOverrides::default(),
            )
            .unwrap()
            .profiles[0]
            .id
            .clone();
        let manager = app.state::<GameLaunchManager>().inner().clone();
        for profile_id in [
            uuid::Uuid::new_v4().to_string(),
            foreign,
            "invalid".to_owned(),
        ] {
            let error = manager
                .launch_game(
                    app.handle().clone(),
                    game.id.clone(),
                    false,
                    Some(profile_id),
                )
                .unwrap_err();
            assert!(error.contains("launch profile"), "{error}");
        }
        assert!(
            manager
                .list()
                .unwrap()
                .iter()
                .all(|launch| launch.status == GameStatus::Idle)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn compatibility_prefix_and_working_directory_resolve_configured_paths() {
        let base = test_dir("compat-paths");
        let app_data = base.join("app-data");
        let prefix_root = base.join("prefixes");
        let game_id = "00000000-0000-0000-0000-000000000001";
        let generated = game_compatdata_path(
            &app_data,
            game_id,
            Some(prefix_root.to_str().unwrap()),
            None,
        )
        .unwrap();
        assert_eq!(
            generated,
            dunce::canonicalize(&prefix_root).unwrap().join(game_id)
        );

        let custom_prefix = base.join("custom-prefix");
        assert_eq!(
            game_compatdata_path(
                &app_data,
                game_id,
                Some(prefix_root.to_str().unwrap()),
                Some(custom_prefix.to_str().unwrap()),
            )
            .unwrap(),
            dunce::canonicalize(custom_prefix).unwrap()
        );

        let game_directory = base.join("game");
        fs::create_dir_all(&game_directory).unwrap();
        assert_eq!(
            strategy::game_working_directory(None, &game_directory).unwrap(),
            game_directory
        );
        assert!(strategy::game_working_directory(Some("relative"), &game_directory).is_err());
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "linux")]
    fn runner_stub(executable_name: &str, token: &str) -> Child {
        std::process::Command::new("/bin/bash")
            .args([
                "-c",
                "bash -c 'exec -a \"$1\" sleep 60' _ \"$1\" & wait",
                "legio-runner-stub",
                executable_name,
            ])
            .env(game_process::LAUNCH_TOKEN_ENV, token)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runner_launch_persists_session_until_stop() {
        let base = test_dir("runner-lifecycle");
        let database_dir = base.join("database");
        let database = Arc::new(Database::open(&database_dir).unwrap());
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Controlled game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let token = uuid::Uuid::new_v4().to_string();
        let target = runner_test_target(&base, &token);
        let executable_name = match &target {
            game_process::ProcessTarget::Runner {
                executable_path, ..
            } => executable_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            _ => unreachable!(),
        };
        let manager = GameLaunchManager::new();
        let cancel = manager
            .reserve_launch(&game.id, None, target.clone(), None, None)
            .unwrap();
        assert_eq!(manager.list().unwrap()[0].status, GameStatus::Launching);
        let worker_manager = manager.clone();
        let game_id = game.id.clone();
        let session_database = Arc::clone(&database);
        let worker = thread::spawn(move || {
            worker_manager.run_launch(
                game_id,
                target,
                cancel,
                LaunchContext::new(LaunchStrategy::Runner, Some(session_database)),
                move |_| Ok(Some(runner_stub(&executable_name, &token))),
            );
        });
        wait_for_status(&manager, &game.id, GameStatus::Running);
        thread::sleep(Duration::from_millis(100));
        manager.stop(&game.id).unwrap();
        worker.join().unwrap();
        assert_eq!(manager.list().unwrap()[0].status, GameStatus::Idle);
        assert_eq!(manager.list().unwrap()[0].error, None);

        drop(database);
        let reopened = Database::open(&database_dir).unwrap();
        let summaries = reopened
            .playtime_summaries(crate::database::now_milliseconds().unwrap())
            .unwrap();
        let summary = summaries
            .iter()
            .find(|summary| summary.game_id == game.id)
            .unwrap();
        assert!(summary.total_milliseconds > 0);
        assert_eq!(summary.active_sessions, 0);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn manager_launch_tracks_and_stops_a_controlled_game() {
        let base = test_dir("manager-lifecycle");
        let database_dir = base.join("database");
        let app = test_app_with_logs(&database_dir, &base.join("logs"));
        let (database, game) = {
            let state = app.state::<DatabaseState>();
            let database = state.shared_database().unwrap();
            let game = create_manual_game(&state, &base.join("Test Game.exe"));
            (database, game)
        };

        let ready = base.join("runner-ready");
        let gate = base.join("start-game");
        let runner_path = base.join("controlled-wine");
        let runner = test_runner(
            &runner_path,
            "printf 'controlled stdout\\n'; printf 'controlled stderr\\n' >&2\n\
             touch \"$LEGIO_TEST_READY\"\n\
             for _ in {1..500}; do\n\
                 [[ -e \"$LEGIO_TEST_GATE\" ]] && break\n\
                 sleep 0.01\n\
             done\n\
             [[ -e \"$LEGIO_TEST_GATE\" ]] || exit 1\n\
             bash -c 'exec -a \"$1\" sleep 60' _ \"$(basename \"$1\")\" &\n\
             wait\n",
        );
        let defaults = crate::database::CompatibilityDefaults {
            runner_path: Some(runner.path.clone()),
            prefix_root: Some(base.join("prefixes").to_string_lossy().into_owned()),
            environment: std::collections::BTreeMap::from([
                (
                    "LEGIO_TEST_READY".to_owned(),
                    ready.to_string_lossy().into_owned(),
                ),
                (
                    "LEGIO_TEST_GATE".to_owned(),
                    gate.to_string_lossy().into_owned(),
                ),
            ]),
            ..crate::database::CompatibilityDefaults::default()
        };
        database.save_compatibility_defaults(defaults).unwrap();
        let manager = app.state::<GameLaunchManager>().inner().clone();
        manager
            .launch_game_with(
                app.handle().clone(),
                game.id.clone(),
                false,
                None,
                RunnerSource::Given(runner),
            )
            .unwrap();

        let started = Instant::now();
        while !ready.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "controlled runner did not start"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(manager.list().unwrap()[0].status, GameStatus::Launching);
        fs::write(&gate, b"start").unwrap();
        wait_for_status(&manager, &game.id, GameStatus::Running);
        assert_eq!(
            database
                .playtime_summaries(crate::database::now_milliseconds().unwrap())
                .unwrap()[0]
                .active_sessions,
            1
        );

        manager.stop(&game.id).unwrap();
        wait_for_status(&manager, &game.id, GameStatus::Idle);
        let state = manager.list().unwrap().remove(0);
        assert_eq!(state.error, None);
        assert!(state.compatibility_log_error.is_none());
        assert!(!state.compatibility_log_truncated);
        let log_directory = state.compatibility_log_path.unwrap();
        let report: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(log_directory.join("launch.json")).unwrap())
                .unwrap();
        assert_eq!(report["appliedOptions"]["debugLogging"], false);
        assert_eq!(report["debugEnvironment"], serde_json::json!([]));
        assert_eq!(report["runner"], "Controlled Wine");
        assert_eq!(report["runnerVersion"], "test");
        assert_eq!(
            report["prefixPath"],
            serde_json::json!(
                dunce::canonicalize(base.join("prefixes"))
                    .unwrap()
                    .join(&game.id)
            )
        );
        let output_timeout = Instant::now() + Duration::from_secs(3);
        loop {
            let stdout = fs::read_to_string(log_directory.join("stdout.log")).unwrap_or_default();
            let stderr = fs::read_to_string(log_directory.join("stderr.log")).unwrap_or_default();
            if stdout.contains("controlled stdout") && stderr.contains("controlled stderr") {
                break;
            }
            assert!(
                Instant::now() < output_timeout,
                "runner output was not captured"
            );
            thread::sleep(Duration::from_millis(20));
        }

        drop(app);
        drop(database);
        let reopened = Database::open(&database_dir).unwrap();
        let summary = reopened
            .playtime_summaries(crate::database::now_milliseconds().unwrap())
            .unwrap()
            .into_iter()
            .find(|summary| summary.game_id == game.id)
            .unwrap();
        assert!(summary.total_milliseconds > 0);
        assert_eq!(summary.active_sessions, 0);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a local Windows game executable and Proton installation"]
    fn installed_proton_game_launch_tracks_and_stops() {
        let executable = PathBuf::from(
            std::env::var_os("LEGIO_PHASE07_GAME_EXE")
                .expect("set LEGIO_PHASE07_GAME_EXE to an installed Windows game"),
        );
        let runner_path = std::env::var_os("LEGIO_PHASE07_RUNNER")
            .expect("set LEGIO_PHASE07_RUNNER to an installed Proton directory");
        let runner_path = Path::new(&runner_path)
            .to_str()
            .expect("Proton path must be valid UTF-8");
        let runner = runner_discovery::resolve_runner(runner_path).unwrap();
        let option_profile = std::env::var("LEGIO_PHASE07_TYPED_OPTIONS").unwrap_or_default();
        let typed_options = option_profile == "graphics";
        let proton_logging = typed_options;
        assert!(
            option_profile.is_empty() || typed_options,
            "set LEGIO_PHASE07_TYPED_OPTIONS to graphics"
        );
        assert!(matches!(
            runner.kind,
            RunnerKind::Proton | RunnerKind::GeProton
        ));
        if typed_options {
            assert_eq!(runner.kind, RunnerKind::GeProton);
        }
        let expected_runner = runner.name.clone();

        let base = test_dir("installed-proton-lifecycle");
        let database_dir = base.join("database");
        let app = test_app_with_logs(&database_dir, &base.join("logs"));
        let (database, game) = {
            let state = app.state::<DatabaseState>();
            let database = state.shared_database().unwrap();
            let game = crate::manual_import::import(
                &state,
                crate::manual_import::ManualImportInput {
                    executable_path: executable.to_string_lossy().into_owned(),
                    name: Some("Phase 07 Proton smoke".to_owned()),
                },
            )
            .unwrap();
            (database, game)
        };
        let defaults = crate::database::CompatibilityDefaults {
            runner_path: Some(runner.path.clone()),
            prefix_root: Some(base.join("prefixes").to_string_lossy().into_owned()),
            debug_logging: proton_logging,
            graphics_renderer: if typed_options {
                crate::database::GraphicsRenderer::WineD3d
            } else {
                Default::default()
            },
            wayland: if typed_options {
                crate::database::WaylandMode::Native
            } else {
                Default::default()
            },
            ..crate::database::CompatibilityDefaults::default()
        };
        database.save_compatibility_defaults(defaults).unwrap();
        let manager = app.state::<GameLaunchManager>().inner().clone();
        manager
            .launch_game_with(
                app.handle().clone(),
                game.id.clone(),
                false,
                None,
                RunnerSource::Given(runner),
            )
            .unwrap();

        let started = Instant::now();
        let launch_timeout = if typed_options {
            Duration::from_secs(180)
        } else {
            Duration::from_secs(90)
        };
        let mut launch_error = None;
        let mut launch_diagnostic = None;
        loop {
            let state = manager
                .list()
                .unwrap()
                .into_iter()
                .find(|state| state.game_id == game.id)
                .unwrap();
            match state.status {
                GameStatus::Running => {
                    launch_diagnostic = state.compatibility_options;
                    eprintln!("Observed {} game process in Running state", expected_runner);
                    break;
                }
                GameStatus::Idle => {
                    launch_error = state.error;
                    break;
                }
                GameStatus::Launching if started.elapsed() >= launch_timeout => {
                    match manager.cancel(&game.id) {
                        Ok(()) => wait_for_status(&manager, &game.id, GameStatus::Idle),
                        Err(_) => {
                            let latest = manager
                                .list()
                                .unwrap()
                                .into_iter()
                                .find(|state| state.game_id == game.id)
                                .unwrap();
                            if latest.status == GameStatus::Running {
                                manager.stop(&game.id).unwrap();
                            }
                            wait_for_status(&manager, &game.id, GameStatus::Idle);
                        }
                    }
                    panic!(
                        "Proton game did not become observable within {} seconds",
                        launch_timeout.as_secs()
                    );
                }
                GameStatus::Launching => thread::sleep(monitor::POLL_INTERVAL),
            }
        }
        assert!(
            launch_error.is_none(),
            "Proton game launch failed: {}",
            launch_error.unwrap_or_default()
        );

        let typed_option_evidence =
            typed_options.then(|| game_process_option_evidence(&manager, &game.id));
        let proton_log_evidence = proton_logging.then(|| {
            wait_for_proton_graphics_log(
                &base
                    .join("logs/compatibility")
                    .join(&game.id)
                    .join("steam-default.log"),
            )
        });
        let active = database
            .playtime_summaries(crate::database::now_milliseconds().unwrap())
            .unwrap()
            .into_iter()
            .find(|summary| summary.game_id == game.id)
            .unwrap();
        assert_eq!(active.active_sessions, 1);
        manager.stop(&game.id).unwrap();
        wait_for_status(&manager, &game.id, GameStatus::Idle);
        assert_eq!(manager.list().unwrap()[0].error, None);

        drop(app);
        drop(database);
        let reopened = Database::open(&database_dir).unwrap();
        let summary = reopened
            .playtime_summaries(crate::database::now_milliseconds().unwrap())
            .unwrap()
            .into_iter()
            .find(|summary| summary.game_id == game.id)
            .unwrap();
        assert!(summary.total_milliseconds > 0);
        assert_eq!(summary.active_sessions, 0);
        fs::remove_dir_all(base).unwrap();

        let diagnostic = launch_diagnostic.expect("running game has launch diagnostics");
        assert_eq!(diagnostic.runner, expected_runner);
        assert_eq!(diagnostic.debug_logging, proton_logging);
        if typed_options {
            assert!(!diagnostic.launch_via_steam);
            assert_eq!(
                diagnostic.graphics_renderer,
                crate::database::GraphicsRenderer::WineD3d
            );
            assert_eq!(diagnostic.wayland, crate::database::WaylandMode::Native);
        }
        if let Some(evidence) = proton_log_evidence {
            let entries = evidence.unwrap_or_else(|error| panic!("{error}"));
            let options = entries
                .iter()
                .find(|line| line.contains("Options:"))
                .expect("Proton log records its compatibility options");
            assert!(options.contains("'wined3d'"), "{options}");
            assert!(options.contains("'wayland'"), "{options}");
            assert!(
                entries
                    .iter()
                    .any(|line| line.contains("wined3d.dll") && line.contains("builtin")),
                "Proton did not load its WineD3D implementation: {entries:?}"
            );
            assert!(
                entries.iter().any(|line| line.contains("d3d11.dll")),
                "The game did not load its Direct3D 11 implementation: {entries:?}"
            );
            eprintln!(
                "Proton applied WineD3D and Wayland, then loaded WineD3D and D3D11: {entries:?}"
            );
        }
        if let Some(evidence) = typed_option_evidence {
            eprintln!("{}", evidence.unwrap_or_else(|error| panic!("{error}")));
        }
    }

    #[cfg(target_os = "linux")]
    fn game_process_option_evidence(
        manager: &GameLaunchManager,
        game_id: &str,
    ) -> Result<String, String> {
        let target = manager
            .lock()?
            .get(game_id)
            .map(|entry| entry.process_target.clone())
            .ok_or_else(|| "Running game process target is unavailable".to_owned())?;
        let pids = game_process::matching_pids(&target)?;
        let mut failures = Vec::new();

        for pid in pids {
            let process = PathBuf::from(format!("/proc/{pid}"));
            let environment = fs::read(process.join("environ")).map_err(|error| {
                format!("Could not read game process {pid} environment: {error}")
            })?;
            let expected = ["PROTON_USE_WINED3D=1", "PROTON_ENABLE_WAYLAND=1"];
            let missing = expected
                .iter()
                .filter(|value| {
                    !environment
                        .split(|byte| *byte == 0)
                        .any(|entry| entry == value.as_bytes())
                })
                .copied()
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                failures.push(format!(
                    "Game process {pid} is missing typed environment entries: {}",
                    missing.join(", ")
                ));
                continue;
            }

            let maps = fs::read_to_string(process.join("maps"))
                .map_err(|error| format!("Could not read game process {pid} mappings: {error}"))?;
            let wined3d_loaded = maps
                .lines()
                .any(|line| line.to_ascii_lowercase().contains("wined3d"));
            let wayland_client_loaded = maps
                .lines()
                .any(|line| line.contains("libwayland-client.so"));
            let graphics_maps = maps
                .lines()
                .filter(|line| {
                    let line = line.to_ascii_lowercase();
                    ["wined3d", "d3d", "wayland", "vulkan", "libgl"]
                        .iter()
                        .any(|marker| line.contains(marker))
                })
                .take(30)
                .collect::<Vec<_>>();
            return Ok(format!(
                "Game process {pid} received WineD3D and GE-Proton Wayland settings; WineD3D module mapped: {wined3d_loaded}; Wayland client mapped: {wayland_client_loaded}; graphics mappings: {graphics_maps:?}"
            ));
        }

        Err(if failures.is_empty() {
            "No running game process was available for typed option inspection".to_owned()
        } else {
            failures.join("; ")
        })
    }

    #[cfg(target_os = "linux")]
    fn wait_for_proton_graphics_log(path: &Path) -> Result<Vec<String>, String> {
        let started = Instant::now();
        let timeout = Duration::from_secs(60);
        let mut entries = Vec::new();
        loop {
            if let Ok(log) = fs::read_to_string(path) {
                entries = log
                    .lines()
                    .filter(|line| {
                        let line = line.to_ascii_lowercase();
                        line.contains("wined3d") || line.contains("d3d11")
                    })
                    .take(20)
                    .map(str::to_owned)
                    .collect();
                let has_wined3d = entries
                    .iter()
                    .any(|line| line.contains("wined3d.dll") && line.contains("builtin"));
                let has_d3d11 = entries.iter().any(|line| line.contains("d3d11.dll"));
                if has_wined3d && has_d3d11 {
                    return Ok(entries);
                }
            }
            if started.elapsed() >= timeout {
                return Err(format!(
                    "Proton did not load WineD3D and D3D11 within {} seconds: {entries:?}",
                    timeout.as_secs()
                ));
            }
            thread::sleep(Duration::from_millis(500));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn manager_reports_missing_executable_during_preparation() {
        let base = test_dir("manager-prepare-failure");
        let database_dir = base.join("database");
        let app = test_app(&database_dir);
        let game = app
            .state::<DatabaseState>()
            .database()
            .unwrap()
            .create_game(crate::database::CreateGameInput {
                name: "Unconfigured game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let manager = app.state::<GameLaunchManager>().inner().clone();
        // Runner selection follows executable preparation, so no runner is needed.
        let error = manager
            .launch_game_with(
                app.handle().clone(),
                game.id,
                false,
                None,
                RunnerSource::Installed,
            )
            .unwrap_err();

        assert_eq!(error, "This manual game has no selected executable");
        assert!(manager.list().unwrap().is_empty());
        drop(app);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn manager_reports_runner_exit_with_launch_stage_diagnostic() {
        let base = test_dir("manager-launch-failure");
        let database_dir = base.join("database");
        let app = test_app_with_logs(&database_dir, &base.join("logs"));
        let (game, database) = {
            let state = app.state::<DatabaseState>();
            let game = create_manual_game(&state, &base.join("Test Game.exe"));
            (game, state.shared_database().unwrap())
        };
        let runner = test_runner(
            &base.join("failed-wine"),
            "printf 'runner failure stdout\\n'; printf 'runner failure stderr\\n' >&2\nexit 7\n",
        );
        let defaults = crate::database::CompatibilityDefaults {
            runner_path: Some(runner.path.clone()),
            prefix_root: Some(base.join("prefixes").to_string_lossy().into_owned()),
            debug_logging: true,
            ..crate::database::CompatibilityDefaults::default()
        };
        database.save_compatibility_defaults(defaults).unwrap();
        let manager = app.state::<GameLaunchManager>().inner().clone();
        manager
            .launch_game_with(
                app.handle().clone(),
                game.id.clone(),
                false,
                None,
                RunnerSource::Given(runner),
            )
            .unwrap();

        wait_for_status(&manager, &game.id, GameStatus::Idle);
        let state = manager.list().unwrap().remove(0);
        assert!(
            state
                .error
                .as_deref()
                .unwrap()
                .contains("Launch stage failed: runner exited before the game started")
        );
        assert_eq!(state.runner_exit_code, Some(7));
        let log_directory = state.compatibility_log_path.unwrap();
        assert_eq!(
            fs::read_to_string(log_directory.join("runner-exit-code.txt"))
                .unwrap()
                .trim(),
            "7"
        );
        let output_deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let stdout = fs::read_to_string(log_directory.join("stdout.log")).unwrap_or_default();
            let stderr = fs::read_to_string(log_directory.join("stderr.log")).unwrap_or_default();
            if stdout.contains("runner failure stdout") && stderr.contains("runner failure stderr")
            {
                break;
            }
            assert!(
                Instant::now() < output_deadline,
                "runner failure output was not captured"
            );
            thread::sleep(Duration::from_millis(20));
        }
        drop(app);
        drop(database);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runner_wrapper_failure_without_compatibility_logs_returns_to_idle() {
        let base = test_dir("runner-wrapper-failure");
        let manager = GameLaunchManager::new();
        let token = uuid::Uuid::new_v4().to_string();
        let target = runner_test_target(&base, &token);
        let cancel = manager
            .reserve_launch("runner", None, target.clone(), None, None)
            .unwrap();
        manager.run_launch(
            "runner".to_owned(),
            target,
            cancel,
            LaunchContext::new(LaunchStrategy::Runner, None),
            |_| {
                std::process::Command::new("/bin/bash")
                    .args(["-c", "exit 7"])
                    .spawn()
                    .map(Some)
                    .map_err(|error| error.to_string())
            },
        );
        let state = &manager.list().unwrap()[0];
        assert_eq!(state.status, GameStatus::Idle);
        assert!(
            state
                .error
                .as_deref()
                .unwrap()
                .contains("Launch stage failed: runner exited before the game started")
        );
        assert!(state.compatibility_log_path.is_none());
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runner_cancel_before_game_process_returns_to_idle() {
        let base = test_dir("runner-cancel");
        let ready = base.join("ready");
        let manager = GameLaunchManager::new();
        let token = uuid::Uuid::new_v4().to_string();
        let target = runner_test_target(&base, &token);
        let cancel = manager
            .reserve_launch("runner", None, target.clone(), None, None)
            .unwrap();
        let worker_manager = manager.clone();
        let ready_path = ready.to_string_lossy().into_owned();
        let worker = thread::spawn(move || {
            worker_manager.run_launch(
                "runner".to_owned(),
                target,
                cancel,
                LaunchContext::new(LaunchStrategy::Runner, None),
                move |_| {
                    std::process::Command::new("/bin/bash")
                        .args([
                            "-c",
                            "touch \"$1\"; exec sleep 60",
                            "legio-stub",
                            &ready_path,
                        ])
                        .env(game_process::LAUNCH_TOKEN_ENV, token)
                        .spawn()
                        .map(Some)
                        .map_err(|error| error.to_string())
                },
            );
        });
        let started = Instant::now();
        while !ready.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "runner stub did not start"
            );
            thread::sleep(Duration::from_millis(10));
        }
        manager.cancel("runner").unwrap();
        worker.join().unwrap();
        assert_eq!(manager.list().unwrap()[0].status, GameStatus::Idle);
        assert_eq!(manager.list().unwrap()[0].error, None);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn steam_game_process_is_monitored_and_stopped() {
        const APP_ID: u32 = 4_294_967_293;
        let base = test_dir("lifecycle-process");
        let install_path = base.join("game");
        let steam_root = base.join("steam");
        fs::create_dir(&install_path).unwrap();
        fs::create_dir(&steam_root).unwrap();
        let manager = GameLaunchManager::new();
        let cancel = Arc::new(AtomicBool::new(false));
        manager.entries.lock().unwrap().insert(
            "controlled".to_owned(),
            Entry {
                app_id: Some(APP_ID),
                process_target: game_process::ProcessTarget::Steam {
                    app_id: APP_ID,
                    install_path,
                },
                status: GameStatus::Launching,
                error: None,
                compatibility_options: None,
                #[cfg(target_os = "linux")]
                compatibility_log: None,
                #[cfg(target_os = "linux")]
                compatibility_log_error: None,
                runner_exit_code: None,
                steam_wait: None,
                cancel: Arc::clone(&cancel),
                prefix: None,
            },
        );

        let worker_manager = manager.clone();
        let worker_install_path = base.join("game");
        let worker = thread::spawn(move || {
            worker_manager.run_launch(
                "controlled".to_owned(),
                game_process::ProcessTarget::Steam {
                    app_id: APP_ID,
                    install_path: worker_install_path,
                },
                cancel,
                LaunchContext::new(LaunchStrategy::Steam { app_id: APP_ID }, None),
                move |_| {
                    let child = std::process::Command::new("sleep")
                        .arg("30")
                        .env("SteamAppId", APP_ID.to_string())
                        .spawn()
                        .map_err(|_| "Could not start controlled test executable".to_owned())?;
                    Ok(Some(child))
                },
            );
        });

        let started = Instant::now();
        while manager.list().unwrap()[0].status != GameStatus::Running {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "controlled process was not detected"
            );
            thread::sleep(Duration::from_millis(20));
        }
        manager.stop("controlled").unwrap();
        worker.join().unwrap();

        let state = &manager.list().unwrap()[0];
        assert_eq!(state.status, GameStatus::Idle);
        assert_eq!(state.error, None);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn missing_launch_executable_is_reported_with_its_stage() {
        let base = test_dir("lifecycle-missing-executable");
        let install_path = base.join("game");
        let steam_root = base.join("steam");
        fs::create_dir(&install_path).unwrap();
        fs::create_dir(&steam_root).unwrap();
        let manager = GameLaunchManager::new();
        let cancel = Arc::new(AtomicBool::new(false));
        manager.entries.lock().unwrap().insert(
            "missing".to_owned(),
            Entry {
                app_id: Some(42),
                process_target: game_process::ProcessTarget::Steam {
                    app_id: 42,
                    install_path,
                },
                status: GameStatus::Launching,
                error: None,
                compatibility_options: None,
                #[cfg(target_os = "linux")]
                compatibility_log: None,
                #[cfg(target_os = "linux")]
                compatibility_log_error: None,
                runner_exit_code: None,
                steam_wait: None,
                cancel: Arc::clone(&cancel),
                prefix: None,
            },
        );

        let missing_executable = base.join("missing-game");
        manager.run_launch(
            "missing".to_owned(),
            game_process::ProcessTarget::Steam {
                app_id: 42,
                install_path: base.join("game"),
            },
            cancel,
            LaunchContext::new(LaunchStrategy::Steam { app_id: 42 }, None),
            move |_| {
                std::process::Command::new(missing_executable)
                    .spawn()
                    .map(Some)
                    .map_err(|_| "Executable was not found".to_owned())
            },
        );

        let state = &manager.list().unwrap()[0];
        assert_eq!(state.status, GameStatus::Idle);
        assert_eq!(
            state.error.as_deref(),
            Some("Launch stage failed: Executable was not found")
        );
        fs::remove_dir_all(base).unwrap();
    }
}
