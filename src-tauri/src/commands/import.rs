use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use super::run_blocking;
use crate::database::{DatabaseState, Game};
use crate::manual_import;
use crate::network::NetworkState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameActionResult {
    game: Game,
    shortcut_warning: Option<String>,
}

#[tauri::command]
pub async fn import_steam_installations(
    app: AppHandle,
) -> Result<crate::steam_import::SteamImportResult, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Steam import", move || {
        crate::steam_import::import_default_installations(&app.state::<DatabaseState>())
    })
    .await
}

#[tauri::command]
pub async fn scan_launcher_games() -> Result<Vec<crate::launcher_import::LauncherReport>, String> {
    run_blocking("Launcher scan", || Ok(crate::launcher_import::scan_all())).await
}

#[tauri::command]
pub async fn import_launcher_games(
    app: AppHandle,
    selection: Vec<crate::launcher_import::ImportSelection>,
) -> Result<Vec<crate::launcher_import::ImportItem>, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Launcher import", move || {
        let items = crate::launcher_import::import_selected(
            app.state::<DatabaseState>().database()?,
            selection,
            |game| {
                crate::desktop_shortcuts::create_application_menu(&app, game).unwrap_or_else(
                    |error| {
                        Some(format!(
                            "Could not create application-menu shortcut: {error}"
                        ))
                    },
                )
            },
        )?;
        crate::game_library::sync_default(&app)?;
        Ok(items)
    })
    .await
}

#[tauri::command]
pub async fn scan_game_executables(
    directory: String,
    game_name: Option<String>,
) -> Result<manual_import::ExecutableScan, String> {
    run_blocking("Executable scan", move || {
        manual_import::scan_directory(&directory, game_name.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn import_manual_game(
    app: AppHandle,
    input: manual_import::ManualImportInput,
) -> Result<GameActionResult, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Manual import", move || {
        let game = manual_import::import(&app.state::<DatabaseState>(), input)?;
        crate::game_library::sync_default(&app)?;
        Ok(GameActionResult {
            shortcut_warning: crate::desktop_shortcuts::create_application_menu(&app, &game)
                .unwrap_or_else(|error| {
                    Some(format!(
                        "Could not create application-menu shortcut: {error}"
                    ))
                }),
            game,
        })
    })
    .await
}

#[tauri::command]
pub async fn preview_manual_game_steam_app_id(
    app: AppHandle,
    state: State<'_, NetworkState>,
    executable_path: String,
) -> Result<manual_import::SteamIdentificationPreview, String> {
    manual_import::preview_steam_app_id(app, state.inner().clone(), executable_path).await
}

#[tauri::command]
pub async fn set_game_executable(
    app: AppHandle,
    game_id: String,
    executable_path: String,
) -> Result<GameActionResult, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Executable selection", move || {
        let game = manual_import::set_executable(
            &app.state::<DatabaseState>(),
            &game_id,
            &executable_path,
        )?;
        crate::game_library::sync_default(&app)?;
        Ok(GameActionResult {
            shortcut_warning: crate::desktop_shortcuts::create_application_menu(&app, &game)
                .unwrap_or_else(|error| {
                    Some(format!(
                        "Could not create application-menu shortcut: {error}"
                    ))
                }),
            game,
        })
    })
    .await
}
