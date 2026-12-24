use tauri::{AppHandle, State};

use crate::catalog::{CatalogError, CatalogOptions, CatalogSearch};
use crate::diagnostics::{Diagnostics, LogStatus};
use crate::legio_source_cache::{self, SourceSnapshot};
use crate::link_check;
use crate::network::{ConnectivityCheck, NetworkState, NetworkStatus};

#[tauri::command]
pub fn get_network_status(state: State<'_, NetworkState>) -> Result<NetworkStatus, String> {
    state.status()
}

#[tauri::command]
pub fn get_network_log_status(state: State<'_, Diagnostics>) -> LogStatus {
    state.status()
}

#[tauri::command]
pub async fn get_legio_source(app: AppHandle) -> Result<SourceSnapshot, String> {
    legio_source_cache::cached_source(app).await
}

#[tauri::command]
pub async fn check_game_links(
    app: AppHandle,
    steam_app_id: u32,
    force: Option<bool>,
    progress: tauri::ipc::Channel<Vec<link_check::ReleaseLinks>>,
) -> Result<Vec<link_check::ReleaseLinks>, String> {
    link_check::check_game(app, steam_app_id, force.unwrap_or_default(), progress).await
}

#[tauri::command]
pub async fn assign_source_title(
    app: AppHandle,
    source_id: String,
    title: String,
    steam_app_id: u32,
) -> Result<SourceSnapshot, String> {
    legio_source_cache::assign_title(app, source_id, title, steam_app_id).await
}

#[tauri::command]
pub async fn remove_source_title(
    app: AppHandle,
    source_id: String,
    title: String,
) -> Result<SourceSnapshot, String> {
    legio_source_cache::remove_title(app, source_id, title).await
}

#[tauri::command]
pub async fn refresh_legio_source(
    app: AppHandle,
    state: State<'_, NetworkState>,
    source_id: Option<String>,
    // False for the refresh at startup, which nobody asked for.
    manual: bool,
) -> Result<SourceSnapshot, String> {
    let snapshot =
        legio_source_cache::refresh_source(app.clone(), state.inner(), source_id, manual).await?;
    crate::game_updates::schedule(app);
    Ok(snapshot)
}

#[tauri::command]
pub async fn check_steam_connectivity(
    app: AppHandle,
    state: State<'_, NetworkState>,
) -> Result<ConnectivityCheck, String> {
    let mut result = state.inner().clone().check_connectivity().await;
    if result.status == NetworkStatus::Online
        && let Err(error) = crate::download_queue::resume_waiting(app).await
    {
        result.detail = Some(format!(
            "Steam is reachable, but waiting downloads could not resume: {error}"
        ));
    }
    Ok(result)
}

#[tauri::command]
pub async fn search_catalog(
    app: AppHandle,
    query: String,
    limit: Option<u32>,
    options: Option<CatalogOptions>,
    offset: Option<u32>,
) -> Result<CatalogSearch, CatalogError> {
    crate::catalog::search_catalog(app, query, limit, options, offset).await
}

#[tauri::command]
pub async fn refresh_catalog(
    app: AppHandle,
    state: State<'_, NetworkState>,
    query: String,
    skip: Option<usize>,
    limit: Option<u32>,
    options: Option<CatalogOptions>,
    offset: Option<u32>,
) -> Result<CatalogSearch, CatalogError> {
    crate::catalog::refresh_catalog(app, state.inner(), query, skip, limit, options, offset).await
}

#[tauri::command]
pub async fn add_download_source(
    app: AppHandle,
    state: State<'_, NetworkState>,
    url: String,
) -> Result<SourceSnapshot, String> {
    legio_source_cache::add_source(app, state.inner(), url).await
}

#[tauri::command]
pub async fn add_local_download_source(
    app: AppHandle,
    state: State<'_, NetworkState>,
    path: String,
) -> Result<SourceSnapshot, String> {
    legio_source_cache::add_local_source(app, state.inner(), path).await
}

#[tauri::command]
pub async fn remove_download_source(app: AppHandle, id: String) -> Result<SourceSnapshot, String> {
    legio_source_cache::remove_source(app, id).await
}

#[tauri::command]
pub fn stop_source_identification(
    state: State<'_, crate::identification_control::IdentificationControl>,
) -> Result<(), String> {
    state.stop_all()
}

#[tauri::command]
pub fn take_source_links(
    state: State<'_, crate::source_links::SourceLinks>,
) -> Result<crate::source_links::PendingLinks, String> {
    state.take()
}
