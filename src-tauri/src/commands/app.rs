use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_notification::NotificationExt;

use super::run_blocking;
use crate::database::DatabaseState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    name: String,
    version: String,
    platform: String,
    tray_available: bool,
    desktop_environment: Option<String>,
    system_language: &'static str,
    startup_launch_game_id: Option<String>,
    startup_launch_error: Option<String>,
    startup_warnings: Vec<String>,
}

#[tauri::command]
pub async fn get_app_info(app: AppHandle) -> Result<AppInfo, String> {
    let (mut startup_warnings, recovery_error) = match crate::startup_recovery::warnings(&app).await
    {
        Ok(warnings) => (warnings, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    if let Some(failure) = app.try_state::<crate::data_transfer::ImportFailure>() {
        startup_warnings.extend(failure.0.clone());
    }
    let startup_launch_error = match recovery_error {
        Some(error) => Some(error),
        None => app
            .state::<crate::StartupLaunch>()
            .error
            .lock()
            .map_err(|_| "Shortcut launch state is unavailable".to_owned())?
            .clone(),
    };
    let package_info = app.package_info();

    Ok(AppInfo {
        name: package_info.name.clone(),
        version: package_info.version.to_string(),
        platform: std::env::consts::OS.to_owned(),
        tray_available: app.state::<crate::TrayAvailable>().0,
        desktop_environment: desktop_environment(),
        system_language: crate::locale::LanguagePreference::System.code(),
        startup_launch_game_id: app.state::<crate::StartupLaunch>().game_id.clone(),
        startup_launch_error,
        startup_warnings,
    })
}

#[tauri::command]
pub async fn check_app_update(
    app: AppHandle,
    webview: tauri::Webview,
) -> Result<crate::app_update::UpdateCheck, String> {
    crate::app_update::check(&app, webview, is_aur_package()).await
}

#[tauri::command]
pub async fn notify_update_available(app: AppHandle, version: String) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    if version.is_empty() || version.len() > 64 || version.chars().any(char::is_control) {
        return Err("Update version is invalid".to_owned());
    }
    let settings = {
        let app = app.clone();
        run_blocking("Settings load", move || {
            app.state::<DatabaseState>().database()?.settings()
        })
        .await?
    };
    let body = if is_aur_package() {
        format!(
            "Legio {version}. {}",
            settings
                .language
                .text("Aggiorna tramite AUR.", "Update through AUR.")
        )
    } else {
        format!("Legio {version}")
    };
    app.notification()
        .builder()
        .title(
            settings
                .language
                .text("Aggiornamento disponibile", "Update available"),
        )
        .body(body)
        .show()
        .map_err(|error| format!("Could not show update notification: {error}"))
}

pub(crate) fn desktop_environment() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    normalize_desktop_environment(
        std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some(),
        std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
    )
}

fn normalize_desktop_environment(hyprland: bool, current_desktop: Option<&str>) -> Option<String> {
    if hyprland {
        return Some("hyprland".to_owned());
    }
    let primary = current_desktop?.split(':').next()?.trim().to_lowercase();
    if primary.is_empty() {
        return None;
    }
    Some(primary)
}

#[tauri::command]
pub fn is_aur_package() -> bool {
    std::env::var_os("LEGIO_AUR_PACKAGE").is_some()
}

#[tauri::command]
pub async fn get_changelog(app: AppHandle) -> Result<crate::changelog::Snapshot, String> {
    crate::changelog::cached(app).await
}

#[tauri::command]
pub async fn refresh_changelog(
    app: AppHandle,
    state: State<'_, crate::network::NetworkState>,
    force: bool,
) -> Result<crate::changelog::Snapshot, String> {
    crate::changelog::refresh(app, state.inner(), force).await
}

#[tauri::command]
pub fn render_markdown(markdown: String) -> String {
    crate::modding::markdown_html::render_markdown(&markdown)
}

#[tauri::command]
pub fn get_application_log_status(
    state: State<'_, crate::application_log::ApplicationLog>,
) -> crate::application_log::LogStatus {
    state.status()
}

#[tauri::command]
pub async fn report_application_event(
    state: State<'_, crate::application_log::ApplicationLog>,
    level: crate::application_log::Level,
    event: crate::application_log::RendererEvent,
    message: Option<String>,
    stack: Option<String>,
) -> Result<(), String> {
    let log = state.inner().clone();
    run_blocking("Application log report", move || {
        log.report(level, event, message.as_deref(), stack.as_deref())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::normalize_desktop_environment;

    #[test]
    fn desktop_environment_is_normalized() {
        for (hyprland, current, expected) in [
            (true, Some("KDE"), Some("hyprland")),
            (false, Some("ubuntu:GNOME"), Some("ubuntu")),
            (false, Some("KDE"), Some("kde")),
            (false, None, None),
            (false, Some("  "), None),
        ] {
            assert_eq!(
                normalize_desktop_environment(hyprland, current).as_deref(),
                expected,
                "{current:?}"
            );
        }
    }
}
