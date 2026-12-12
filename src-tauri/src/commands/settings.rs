use tauri::{AppHandle, State};

use super::run_blocking;
use crate::database::{CompatibilityDefaults, DatabaseState, Settings};

#[tauri::command]
pub async fn get_settings(state: State<'_, DatabaseState>) -> Result<Settings, String> {
    let database = state.shared_database()?;
    run_blocking("Settings load", move || database.settings()).await
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, settings: Settings) -> Result<Settings, String> {
    // Recovery uses the same storage root and download queue as settings changes.
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Settings save", move || {
        crate::settings::save(&app, settings)
    })
    .await
}

#[tauri::command]
pub async fn get_compatibility_defaults(
    state: State<'_, DatabaseState>,
) -> Result<CompatibilityDefaults, String> {
    let database = state.shared_database()?;
    run_blocking("Compatibility defaults load", move || {
        database.compatibility_defaults()
    })
    .await
}

#[tauri::command]
pub async fn save_compatibility_defaults(
    state: State<'_, DatabaseState>,
    defaults: CompatibilityDefaults,
) -> Result<CompatibilityDefaults, String> {
    let database = state.shared_database()?;
    run_blocking("Compatibility defaults save", move || {
        database.save_compatibility_defaults(defaults)
    })
    .await
}
