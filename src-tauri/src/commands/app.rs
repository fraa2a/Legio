use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime, State};

use super::run_blocking;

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
    recovery_error: Option<String>,
}

#[tauri::command]
pub fn get_app_info<R: Runtime>(app: AppHandle<R>) -> AppInfo {
    let package_info = app.package_info();
    AppInfo {
        name: package_info.name.clone(),
        version: package_info.version.to_string(),
        platform: std::env::consts::OS.to_owned(),
        tray_available: app.state::<crate::TrayAvailable>().0,
        desktop_environment: desktop_environment(),
        system_language: crate::locale::LanguagePreference::System.code(),
        startup_launch_game_id: app.state::<crate::StartupLaunch>().game_id.clone(),
        startup_launch_error: None,
        startup_warnings: Vec::new(),
        recovery_error: None,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupRecoveryStatus {
    startup_warnings: Vec<String>,
    recovery_error: Option<String>,
    startup_launch_error: Option<String>,
    revision: u32,
}

#[tauri::command]
pub async fn get_startup_recovery_status<R: Runtime>(
    app: AppHandle<R>,
) -> Result<StartupRecoveryStatus, String> {
    let (mut startup_warnings, recovery_error) = match crate::startup_recovery::warnings(&app).await
    {
        Ok(warnings) => (warnings, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    if let Some(failure) = app.try_state::<crate::data_transfer::ImportFailure>() {
        startup_warnings.extend(failure.0.clone());
    }
    let startup_launch_error = app
        .state::<crate::StartupLaunch>()
        .error
        .lock()
        .map_err(|_| "Shortcut launch state is unavailable".to_owned())?
        .clone();
    Ok(StartupRecoveryStatus {
        startup_warnings,
        recovery_error,
        // Recovery completes once; the initial shortcut can fail after that snapshot.
        revision: 1 + u32::from(startup_launch_error.is_some()),
        startup_launch_error,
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
    crate::app_update::notify_available(&app, &version, is_aur_package()).await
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
    use super::*;

    #[test]
    fn app_info_with_pending_recovery() {
        let app = tauri::test::mock_builder()
            .manage(crate::startup_recovery::StartupRecovery::new())
            .manage(crate::TrayAvailable(true))
            .manage(crate::StartupLaunch {
                game_id: Some("game".to_owned()),
                ..Default::default()
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let info = get_app_info(app.handle().clone());
        assert_eq!(info.startup_launch_game_id.as_deref(), Some("game"));
        assert!(info.tray_available);
        assert!(info.startup_warnings.is_empty());
        assert!(info.recovery_error.is_none());
        assert!(info.startup_launch_error.is_none());
        assert!(crate::startup_recovery::require_ready(app.handle()).is_err());
    }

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
