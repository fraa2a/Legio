use tauri::{AppHandle, Manager, State};

use super::run_blocking;
use crate::database::{
    self, DatabaseState, GameCompatibilityOverrides, LaunchOverrides, LaunchProfiles,
    NativeLaunchConfig, SteamLaunchConfig,
};
use crate::game_lifecycle::GameLaunchManager;

#[tauri::command]
pub async fn get_game_compatibility_overrides(
    state: State<'_, DatabaseState>,
    game_id: String,
) -> Result<GameCompatibilityOverrides, String> {
    let database = state.shared_database()?;
    run_blocking("Compatibility overrides load", move || {
        database.game_compatibility_overrides(&game_id)
    })
    .await
}

#[tauri::command]
pub async fn save_game_compatibility_overrides(
    state: State<'_, DatabaseState>,
    game_id: String,
    overrides: GameCompatibilityOverrides,
) -> Result<GameCompatibilityOverrides, String> {
    let database = state.shared_database()?;
    run_blocking("Compatibility overrides save", move || {
        database.save_game_compatibility_overrides(&game_id, overrides)
    })
    .await
}

#[tauri::command]
pub async fn get_game_online_fix_detected(
    state: State<'_, DatabaseState>,
    game_id: String,
) -> Result<bool, String> {
    let database = state.shared_database()?;
    run_blocking("OnlineFix detection", move || {
        let game = database.game(&game_id)?;
        crate::online_fix::detected(&database, &game)
    })
    .await
}

#[tauri::command]
pub async fn get_native_launch_config(
    state: State<'_, DatabaseState>,
    game_id: String,
) -> Result<NativeLaunchConfig, String> {
    let database = state.shared_database()?;
    run_blocking("Native launch config load", move || {
        database.native_launch_config(&game_id)
    })
    .await
}

#[tauri::command]
pub async fn save_native_launch_config(
    state: State<'_, DatabaseState>,
    game_id: String,
    config: NativeLaunchConfig,
) -> Result<NativeLaunchConfig, String> {
    let database = state.shared_database()?;
    run_blocking("Native launch config save", move || {
        database.save_native_launch_config(&game_id, config)
    })
    .await
}

#[tauri::command]
pub async fn get_steam_launch_config(
    state: State<'_, DatabaseState>,
    game_id: String,
) -> Result<SteamLaunchConfig, String> {
    let database = state.shared_database()?;
    run_blocking("Steam launch config load", move || {
        database.steam_launch_config(&game_id)
    })
    .await
}

#[tauri::command]
pub async fn save_steam_launch_config(
    state: State<'_, DatabaseState>,
    game_id: String,
    config: SteamLaunchConfig,
) -> Result<SteamLaunchConfig, String> {
    let database = state.shared_database()?;
    run_blocking("Steam launch config save", move || {
        database.save_steam_launch_config(&game_id, config)
    })
    .await
}

/// Remembers the profile of a launch that started. A failure is logged and does
/// not affect the running game.
#[tauri::command]
pub async fn launch_game(
    app: AppHandle,
    game_id: String,
    profile: crate::game_lifecycle::LaunchProfileChoice,
    confirm_account_switch: bool,
) -> Result<(), String> {
    let manager = app.state::<GameLaunchManager>().inner().clone();
    run_blocking("Game launch", move || {
        manager.launch(&app, &game_id, profile, confirm_account_switch)
    })
    .await
}

#[tauri::command]
pub async fn get_launch_profiles(
    state: State<'_, DatabaseState>,
) -> Result<LaunchProfiles, String> {
    launch_profile_task(state, "launch_profiles_load", |database| {
        database.launch_profiles()
    })
    .await
}

#[tauri::command]
pub async fn create_launch_profile(
    state: State<'_, DatabaseState>,
    game_id: String,
    name: String,
    overrides: LaunchOverrides,
) -> Result<LaunchProfiles, String> {
    launch_profile_task(state, "launch_profile_create", move |database| {
        database.create_launch_profile(&game_id, &name, overrides)
    })
    .await
}

#[tauri::command]
pub async fn update_launch_profile(
    state: State<'_, DatabaseState>,
    id: String,
    name: String,
    overrides: LaunchOverrides,
) -> Result<LaunchProfiles, String> {
    launch_profile_task(state, "launch_profile_update", move |database| {
        database.update_launch_profile(&id, &name, overrides)
    })
    .await
}

#[tauri::command]
pub async fn duplicate_launch_profile(
    state: State<'_, DatabaseState>,
    id: String,
    name: String,
) -> Result<LaunchProfiles, String> {
    launch_profile_task(state, "launch_profile_duplicate", move |database| {
        database.duplicate_launch_profile(&id, &name)
    })
    .await
}

#[tauri::command]
pub async fn delete_launch_profile(
    state: State<'_, DatabaseState>,
    id: String,
) -> Result<LaunchProfiles, String> {
    launch_profile_task(state, "launch_profile_delete", move |database| {
        database.delete_launch_profile(&id)
    })
    .await
}

async fn launch_profile_task(
    state: State<'_, DatabaseState>,
    context: &'static str,
    operation: impl FnOnce(&database::Database) -> Result<LaunchProfiles, String> + Send + 'static,
) -> Result<LaunchProfiles, String> {
    let database = state.shared_database()?;
    let result = run_blocking("Launch profile", move || operation(&database)).await;
    if let Err(error) = &result {
        crate::application_log::failure(context, error);
    }
    result
}

#[tauri::command]
pub fn list_game_launch_states(
    state: State<'_, GameLaunchManager>,
) -> Result<Vec<crate::game_lifecycle::GameLaunchState>, String> {
    state.list()
}

#[tauri::command]
pub fn get_compatibility_logs_directory(
    state: State<'_, GameLaunchManager>,
) -> Result<std::path::PathBuf, String> {
    state.compatibility_logs_directory()
}

#[tauri::command]
pub fn cancel_game_launch(
    state: State<'_, GameLaunchManager>,
    game_id: String,
) -> Result<(), String> {
    state.cancel(&game_id)
}

#[tauri::command]
pub async fn stop_game(app: AppHandle, game_id: String) -> Result<(), String> {
    let manager = app.state::<GameLaunchManager>().inner().clone();
    run_blocking("Game stop", move || manager.stop(&game_id)).await
}
