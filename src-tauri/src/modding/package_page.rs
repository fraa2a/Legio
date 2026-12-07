//! Opens Thunderstore package pages and package author links in the default
//! browser.

use super::{external_url::parse_external_url, thunderstore_http::is_allowed_url};

#[tauri::command]
pub async fn open_mod_package_page(url: String) -> Result<(), String> {
    let url = parse_page_url(&url)?;
    tauri::async_runtime::spawn_blocking(move || crate::installed_folder::open_url(url.as_str()))
        .await
        .map_err(|error| format!("Package page task failed: {error}"))?
}

/// Opens a link from a readme or package metadata. Only plain web addresses
/// are accepted, and the system browser handles them, never the webview.
#[tauri::command]
pub async fn open_mod_external_link(url: String) -> Result<(), String> {
    let url = parse_external_url(&url).ok_or_else(|| "The link is not a web address".to_owned())?;
    tauri::async_runtime::spawn_blocking(move || crate::installed_folder::open_url(url.as_str()))
        .await
        .map_err(|error| format!("Link task failed: {error}"))?
}

fn parse_page_url(url: &str) -> Result<reqwest::Url, String> {
    reqwest::Url::parse(url)
        .ok()
        .filter(is_allowed_url)
        .ok_or_else(|| "The package page is not a Thunderstore address".to_owned())
}
