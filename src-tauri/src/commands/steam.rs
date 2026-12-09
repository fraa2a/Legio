use tauri::{AppHandle, Manager, State};

use super::run_blocking;
use crate::database::{DatabaseState, Game};
use crate::network::NetworkState;
use crate::steam_local;
use crate::steam_shortcuts_export::{ExportPreview, ExportResult, RemovalResult, ShortcutAccounts};

#[tauri::command]
pub async fn inspect_steam_game_launch(
    app: AppHandle,
    game_id: String,
) -> Result<crate::steam_switch::LaunchInspection, String> {
    run_blocking("Steam launch inspection", move || {
        crate::steam_switch::inspect(&app, &game_id)
    })
    .await
}

#[tauri::command]
pub async fn list_saved_steam_accounts() -> Result<steam_local::SavedSteamAccounts, String> {
    run_blocking("Steam account scan", || {
        Ok(steam_local::scan_saved_accounts())
    })
    .await
}

#[tauri::command]
pub async fn set_game_steam_account_preference(
    app: AppHandle,
    game_id: String,
    steam_id: Option<String>,
) -> Result<Game, String> {
    run_blocking("Steam account preference", move || {
        if let Some(ref steam_id) = steam_id {
            let saved = steam_local::scan_saved_accounts();
            if !saved
                .accounts
                .iter()
                .any(|account| account.steam_id == *steam_id)
            {
                return Err("Steam account is not in the local saved account list".to_owned());
            }
        }
        app.state::<DatabaseState>()
            .database()?
            .set_game_steam_account(&game_id, steam_id.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn get_game_start_steam(app: AppHandle, game_id: String) -> Result<bool, String> {
    run_blocking("Steam start preference", move || {
        app.state::<DatabaseState>()
            .database()?
            .start_steam_before_launch(&game_id)
    })
    .await
}

#[tauri::command]
pub async fn set_game_start_steam(
    app: AppHandle,
    game_id: String,
    enabled: bool,
) -> Result<(), String> {
    run_blocking("Steam start preference", move || {
        app.state::<DatabaseState>()
            .database()?
            .set_start_steam_before_launch(&game_id, enabled)
    })
    .await
}

#[tauri::command]
pub async fn list_steam_shortcut_accounts() -> Result<ShortcutAccounts, String> {
    run_blocking(
        "Steam shortcut account",
        crate::steam_shortcuts_export::list_accounts,
    )
    .await
}

#[tauri::command]
pub async fn preview_steam_shortcuts(
    app: AppHandle,
    steam_id: String,
    game_ids: Vec<String>,
) -> Result<ExportPreview, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Steam shortcut preview", move || {
        crate::steam_shortcuts_export::preview(
            app.state::<DatabaseState>().database()?,
            &app.state::<crate::game_artwork::GameArtworkStore>(),
            &steam_id,
            &game_ids,
        )
    })
    .await
}

#[tauri::command]
pub async fn export_steam_shortcuts(
    app: AppHandle,
    steam_id: String,
    game_ids: Vec<String>,
) -> Result<ExportResult, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Steam shortcut export", move || {
        crate::steam_shortcuts_export::export(
            app.state::<DatabaseState>().database()?,
            &app.state::<crate::game_artwork::GameArtworkStore>(),
            &steam_id,
            &game_ids,
        )
    })
    .await
}

#[tauri::command]
pub async fn remove_exported_steam_shortcuts(
    steam_id: String,
    game_ids: Option<Vec<String>>,
) -> Result<RemovalResult, String> {
    run_blocking("Steam shortcut removal", move || {
        crate::steam_shortcuts_export::remove(&steam_id, game_ids.as_deref())
    })
    .await
}

/// Linux only: Proton does not apply elsewhere, so no request is made there.
#[tauri::command]
pub async fn get_protondb_summary(
    app: AppHandle,
    state: State<'_, NetworkState>,
    steam_app_id: u32,
) -> Result<crate::protondb::ProtonDbResult, String> {
    if !cfg!(target_os = "linux") {
        return Err("ProtonDB is only available on Linux.".to_owned());
    }
    crate::protondb::get_summary(&app, state.inner(), steam_app_id).await
}
