use tauri::{AppHandle, Manager, State};

use super::run_blocking;
use crate::artwork_scheduler::{ArtworkScheduler, WorkError, WorkOrigin};
use crate::database::DatabaseState;
use crate::game_artwork::{ArtworkKind, GameArtworkStore};
use crate::network::NetworkState;
use crate::steamgriddb::SteamGridDb;

#[tauri::command]
pub async fn set_game_icon(
    app: AppHandle,
    game_id: String,
    file_path: String,
) -> Result<tauri::ipc::Response, String> {
    run_blocking("Game artwork", move || {
        app.state::<DatabaseState>().database()?.game(&game_id)?;
        app.state::<GameArtworkStore>()
            .set(
                &game_id,
                ArtworkKind::Icon,
                std::path::Path::new(&file_path),
            )?
            .into_response()
    })
    .await
}

#[tauri::command]
pub async fn get_game_icon(
    app: AppHandle,
    game_id: String,
) -> Result<tauri::ipc::Response, String> {
    run_blocking("Game artwork", move || {
        app.state::<DatabaseState>().database()?.game(&game_id)?;
        let store = app.state::<GameArtworkStore>();
        let artwork = store.get(&game_id, ArtworkKind::Icon)?;
        match artwork {
            Some(value) => value.into_response(),
            None => Ok(tauri::ipc::Response::new(Vec::new())),
        }
    })
    .await
}

#[tauri::command]
pub async fn reset_game_icon(app: AppHandle, game_id: String) -> Result<(), String> {
    run_blocking("Game artwork", move || {
        app.state::<DatabaseState>().database()?.game(&game_id)?;
        app.state::<GameArtworkStore>()
            .remove(&game_id, ArtworkKind::Icon)
    })
    .await
}

#[tauri::command]
pub async fn set_game_banner(
    app: AppHandle,
    game_id: String,
    file_path: String,
) -> Result<tauri::ipc::Response, String> {
    run_blocking("Game artwork", move || {
        app.state::<DatabaseState>().database()?.game(&game_id)?;
        app.state::<GameArtworkStore>()
            .set(
                &game_id,
                ArtworkKind::Banner,
                std::path::Path::new(&file_path),
            )?
            .into_response()
    })
    .await
}

#[tauri::command]
pub async fn get_game_banner(
    app: AppHandle,
    game_id: String,
) -> Result<tauri::ipc::Response, String> {
    run_blocking("Game artwork", move || {
        app.state::<DatabaseState>().database()?.game(&game_id)?;
        let artwork = app
            .state::<GameArtworkStore>()
            .get(&game_id, ArtworkKind::Banner)?;
        match artwork {
            Some(value) => value.into_response(),
            None => Ok(tauri::ipc::Response::new(Vec::new())),
        }
    })
    .await
}

#[tauri::command]
pub async fn reset_game_banner(app: AppHandle, game_id: String) -> Result<(), String> {
    run_blocking("Game artwork", move || {
        app.state::<DatabaseState>().database()?.game(&game_id)?;
        app.state::<GameArtworkStore>()
            .remove(&game_id, ArtworkKind::Banner)
    })
    .await
}

#[tauri::command]
pub async fn has_steamgriddb_key(state: State<'_, SteamGridDb>) -> Result<bool, String> {
    let service = state.inner().clone();
    run_blocking("SteamGridDB key", move || service.has_key()).await
}

#[tauri::command]
pub async fn set_steamgriddb_key(state: State<'_, SteamGridDb>, key: String) -> Result<(), String> {
    let service = state.inner().clone();
    run_blocking("SteamGridDB key", move || service.save_key(&key)).await
}

#[tauri::command]
pub async fn clear_steamgriddb_key(state: State<'_, SteamGridDb>) -> Result<(), String> {
    let service = state.inner().clone();
    run_blocking("SteamGridDB key", move || service.clear_key()).await
}

#[tauri::command]
pub async fn search_steamgriddb_games(
    state: State<'_, SteamGridDb>,
    network: State<'_, NetworkState>,
    query: Option<String>,
    steam_app_id: Option<u32>,
) -> Result<Vec<crate::steamgriddb::SgdbGame>, String> {
    state
        .search_games(network.inner(), query, steam_app_id)
        .await
}

#[tauri::command]
pub async fn list_steamgriddb_artwork(
    state: State<'_, SteamGridDb>,
    network: State<'_, NetworkState>,
    game_id: u64,
    kind: crate::steamgriddb::ListingKind,
) -> Result<Vec<crate::steamgriddb::SgdbImage>, String> {
    state.list_images(network.inner(), game_id, kind).await
}

#[tauri::command]
pub async fn apply_steamgriddb_artwork(
    app: AppHandle,
    network: State<'_, NetworkState>,
    game_id: String,
    slot: crate::steamgriddb::Slot,
    url: String,
) -> Result<(), String> {
    let known = app.clone();
    let id = game_id.clone();
    run_blocking("Game artwork", move || {
        known
            .state::<DatabaseState>()
            .database()?
            .game(&id)
            .map(|_| ())
    })
    .await?;
    let bytes = crate::steamgriddb::download_image(network.inner(), &url).await?;
    run_blocking("Game artwork", move || {
        app.state::<GameArtworkStore>()
            .set_downloaded(&game_id, slot.artwork_kind(), bytes)
    })
    .await
}

#[tauri::command]
pub fn get_artwork_display_width(app: AppHandle) -> u32 {
    crate::artwork_display::refresh(&app)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn get_steam_details(
    app: AppHandle,
    state: State<'_, NetworkState>,
    scheduler: State<'_, ArtworkScheduler>,
    steam_app_id: u32,
    policy: crate::steam_details::DetailsPolicy,
    language: crate::locale::LanguagePreference,
    request_id: String,
    origin: WorkOrigin,
) -> Result<crate::steam_details::DetailsResult, crate::steam_details::DetailsError> {
    let work = scheduler
        .begin(request_id, steam_app_id, origin)
        .map_err(|error| crate::steam_details::DetailsError {
            kind: crate::steam_details::DetailsErrorKind::Cancelled,
            message: error.to_string(),
            status: None,
        })?;
    work.mark_metadata();
    Box::pin(crate::steam_details::get_details_localized_with_policy(
        app,
        state.inner(),
        steam_app_id,
        policy,
        language.resolve(),
        &work,
    ))
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn get_steam_asset(
    app: AppHandle,
    state: State<'_, NetworkState>,
    steam_app_id: u32,
    asset: crate::steam_assets::AssetKind,
    index: Option<usize>,
    full: Option<bool>,
    policy: crate::steam_assets::AssetPolicy,
    screenshot_identity: Option<String>,
    request_id: String,
    origin: WorkOrigin,
    publication: crate::artwork_publication::PublicationMode,
) -> Result<tauri::ipc::Response, WorkError> {
    Box::pin(crate::steam_assets::get_asset_for_request(
        app,
        state.inner(),
        crate::steam_assets::AssetRequest {
            app_id: steam_app_id,
            asset,
            index,
            full: full.unwrap_or(false),
            policy,
            screenshot_identity,
        },
        crate::steam_assets::AssetDemand {
            request_id,
            origin,
            publication,
        },
    ))
    .await?
    .into_response()
    .map_err(WorkError::Failed)
}

#[tauri::command]
pub async fn finish_steam_asset_update(
    state: State<'_, crate::steam_assets::AssetCacheState>,
    token: String,
    outcome: crate::artwork_publication::PublicationOutcome,
) -> Result<crate::artwork_publication::PublicationResult, String> {
    let cache = state.inner().clone();
    run_blocking("Artwork publication", move || cache.finish(&token, outcome)).await
}

#[tauri::command]
pub fn set_artwork_game(
    state: State<'_, ArtworkScheduler>,
    steam_app_id: Option<u32>,
) -> Result<(), WorkError> {
    state.select_game(steam_app_id)
}

#[tauri::command]
pub fn cancel_artwork_request(
    state: State<'_, ArtworkScheduler>,
    request_id: String,
) -> Result<(), WorkError> {
    state.cancel(&request_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn future_size<A, F: std::future::Future>(_: impl FnOnce(A) -> F) -> usize {
        std::mem::size_of::<F>()
    }

    #[test]
    fn artwork_command_futures_fit_the_windows_ui_stack_budget() {
        // Tauri moves command futures through several frames on the 1 MiB UI stack.
        let asset = future_size(|(app, state)| {
            get_steam_asset(
                app,
                state,
                730,
                crate::steam_assets::AssetKind::HeroBlur,
                None,
                None,
                crate::steam_assets::AssetPolicy::CacheOrFetch,
                None,
                "future-size".into(),
                WorkOrigin::Visible,
                crate::artwork_publication::PublicationMode::Display,
            )
        });
        let publication = future_size(|state| {
            finish_steam_asset_update(
                state,
                "future-size".into(),
                crate::artwork_publication::PublicationOutcome::Displayed,
            )
        });
        let metadata = future_size(|(app, network, scheduler)| {
            get_steam_details(
                app,
                network,
                scheduler,
                730,
                crate::steam_details::DetailsPolicy::CacheOrFetch,
                crate::locale::LanguagePreference::English,
                "future-size".into(),
                WorkOrigin::Visible,
            )
        });
        assert!(
            publication <= 4096,
            "Artwork publication future occupies {publication} bytes"
        );
        assert!(
            metadata <= 4096,
            "Artwork metadata future occupies {metadata} bytes"
        );
        assert!(
            asset <= 4096,
            "Artwork command future occupies {asset} bytes"
        );
    }
}
