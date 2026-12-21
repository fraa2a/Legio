use tauri::{AppHandle, Manager, State};

use super::run_blocking;
use crate::database::{
    self, CreateGameInput, CreatedCollection, DatabaseState, Game, LibraryOrganization, PlayStatus,
    UpdateGameInput,
};
use crate::game_lifecycle::GameLaunchManager;

#[tauri::command]
pub async fn list_games(state: State<'_, DatabaseState>) -> Result<Vec<Game>, String> {
    let result = match state.shared_database() {
        Ok(database) => run_blocking("Library load", move || database.visible_games()).await,
        Err(error) => Err(error),
    };
    if let Err(error) = &result {
        crate::application_log::failure("library_load", error);
    }
    result
}

#[tauri::command]
pub async fn list_hidden_steam_games(state: State<'_, DatabaseState>) -> Result<Vec<Game>, String> {
    let database = state.shared_database()?;
    run_blocking("Hidden games load", move || database.hidden_steam_games()).await
}

#[tauri::command]
pub async fn set_game_hidden(
    state: State<'_, DatabaseState>,
    id: String,
    hidden: bool,
) -> Result<(), String> {
    let database = state.shared_database()?;
    run_blocking("Game visibility", move || {
        database.set_game_hidden(&id, hidden)
    })
    .await
}

async fn organize_library<T: Send + 'static>(
    state: State<'_, DatabaseState>,
    context: &'static str,
    operation: impl FnOnce(&database::Database) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let database = state.shared_database()?;
    let result = run_blocking("Library organization", move || operation(&database)).await;
    if let Err(error) = &result {
        crate::application_log::failure(context, error);
    }
    result
}

#[tauri::command]
pub async fn get_library_organization(
    state: State<'_, DatabaseState>,
) -> Result<LibraryOrganization, String> {
    organize_library(state, "library_organization_load", |database| {
        database.library_organization()
    })
    .await
}

#[tauri::command]
pub async fn set_games_favorite(
    state: State<'_, DatabaseState>,
    game_ids: Vec<String>,
    favorite: bool,
) -> Result<LibraryOrganization, String> {
    organize_library(state, "library_favorite", move |database| {
        database.set_games_favorite(&game_ids, favorite)
    })
    .await
}

#[tauri::command]
pub async fn set_games_play_status(
    state: State<'_, DatabaseState>,
    game_ids: Vec<String>,
    status: PlayStatus,
) -> Result<LibraryOrganization, String> {
    organize_library(state, "library_play_status", move |database| {
        database.set_games_play_status(&game_ids, status)
    })
    .await
}

#[tauri::command]
pub async fn set_games_collections(
    state: State<'_, DatabaseState>,
    game_ids: Vec<String>,
    collection_ids: Vec<String>,
) -> Result<LibraryOrganization, String> {
    organize_library(state, "library_collection_membership", move |database| {
        database.set_games_collections(&game_ids, &collection_ids)
    })
    .await
}

#[tauri::command]
pub async fn create_collection(
    state: State<'_, DatabaseState>,
    name: String,
    game_ids: Option<Vec<String>>,
) -> Result<CreatedCollection, String> {
    let game_ids = game_ids.unwrap_or_default();
    organize_library(state, "library_collection_create", move |database| {
        database.create_collection_with_games(&name, &game_ids)
    })
    .await
}

#[tauri::command]
pub async fn rename_collection(
    state: State<'_, DatabaseState>,
    id: String,
    name: String,
) -> Result<LibraryOrganization, String> {
    organize_library(state, "library_collection_rename", move |database| {
        database.rename_collection(&id, &name)
    })
    .await
}

#[tauri::command]
pub async fn delete_collection(
    state: State<'_, DatabaseState>,
    id: String,
) -> Result<LibraryOrganization, String> {
    organize_library(state, "library_collection_delete", move |database| {
        database.delete_collection(&id)
    })
    .await
}

#[tauri::command]
pub async fn reorder_collections(
    state: State<'_, DatabaseState>,
    ids: Vec<String>,
) -> Result<LibraryOrganization, String> {
    organize_library(state, "library_collection_reorder", move |database| {
        database.reorder_collections(&ids)
    })
    .await
}

/// Refuses library changes while any game runs, is launching or is being transferred.
pub(crate) fn require_idle_games(app: &AppHandle) -> Result<(), String> {
    let manager = app.state::<GameLaunchManager>();
    for game in app.state::<DatabaseState>().database()?.games()? {
        manager.require_idle(&game.id)?;
    }
    Ok(())
}

#[tauri::command]
pub async fn get_game_libraries(
    app: AppHandle,
) -> Result<Vec<crate::game_library::LibrarySummary>, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Library list", move || {
        let default_root = crate::game_library::default_root(&app)?;
        crate::game_library::summaries(app.state::<DatabaseState>().database()?, &default_root)
    })
    .await
}

#[tauri::command]
pub async fn add_game_library(app: AppHandle, directory: String) -> Result<String, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Library", move || {
        crate::game_library::add_from_app(&app, std::path::Path::new(&directory))
    })
    .await
}

/// Empties the library, then forgets it. A game that cannot be moved or
/// uninstalled stops the removal and keeps the library.
#[tauri::command]
pub async fn remove_game_library(
    app: AppHandle,
    id: String,
    removal: crate::game_library::LibraryRemoval,
) -> Result<crate::game_library::LibraryRemovalOutcome, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Library", move || {
        crate::game_library::remove_from_app(&app, &id, &removal)
    })
    .await
}

#[tauri::command]
pub async fn repair_game_library(app: AppHandle, directory: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Library repair", move || {
        let manager = app.state::<GameLaunchManager>();
        let _operation = manager.operation()?;
        crate::game_library::repair(
            app.state::<DatabaseState>().database()?,
            std::path::Path::new(&directory),
        )
    })
    .await
}

/// Ids of the played visible games, most recent first, as the tray lists them.
#[tauri::command]
pub async fn get_recent_game_ids(app: AppHandle) -> Result<Vec<String>, String> {
    run_blocking("Recent games", move || {
        let state = app.state::<DatabaseState>();
        let database = state.database()?;
        let games = database.visible_games()?;
        let last_played = database.last_played_by_game()?;
        Ok(crate::tray_menu::recent_games(&games, &last_played)
            .into_iter()
            .map(|game| game.id.clone())
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn create_game(
    state: State<'_, DatabaseState>,
    input: CreateGameInput,
) -> Result<Game, String> {
    let database = state.shared_database()?;
    run_blocking("Game creation", move || database.create_game(input)).await
}

#[tauri::command]
pub async fn create_game_shortcut(
    app: AppHandle,
    game_id: String,
    location: crate::desktop_shortcuts::ShortcutLocation,
) -> Result<crate::desktop_shortcuts::ShortcutCreationResult, String> {
    crate::startup_recovery::wait(&app).await?;
    let warning = crate::desktop_shortcuts::prepare_shortcut_icon(&app, &game_id).await?;
    let mut result = run_blocking("Game shortcut", move || {
        crate::desktop_shortcuts::create_for_game(&app, &game_id, location)
    })
    .await?;
    result.warning = warning;
    Ok(result)
}

#[tauri::command]
pub async fn update_game(app: AppHandle, input: UpdateGameInput) -> Result<Game, String> {
    crate::startup_recovery::wait(&app).await?;
    // Library manifests may live on slow or sleeping drives.
    run_blocking("Game update", move || {
        let game = app
            .state::<DatabaseState>()
            .database()?
            .update_game(input)?;
        crate::game_library::sync_default(&app)?;
        Ok(game)
    })
    .await
}

#[tauri::command]
pub async fn remove_game(app: AppHandle, id: String) -> Result<(), String> {
    run_blocking("Game removal", move || {
        crate::game_lifecycle::remove_game(&app, &id)?;
        crate::game_library::sync_default(&app)
    })
    .await
}
