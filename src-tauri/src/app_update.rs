use serde::Serialize;
use tauri::{AppHandle, Manager, ResourceId, Url, Webview};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_updater::UpdaterExt;

use crate::{commands::run_blocking, database::DatabaseState};

// Fixed release whose asset the pipeline refreshes on every release, stable ones included,
// so a preview user is never offered less than the newest stable version.
const PREVIEW_MANIFEST: &str =
    "https://github.com/fraa2a/Legio/releases/download/preview-channel/latest-preview.json";

/// Same shape as the updater plugin's own `check` result, so the plugin's JS `Update` wraps it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateMetadata {
    rid: ResourceId,
    current_version: String,
    version: String,
    body: Option<String>,
    raw_json: serde_json::Value,
}

#[derive(Serialize)]
pub(crate) struct UpdateCheck {
    update: Option<UpdateMetadata>,
    /// The manifest has no build for this platform.
    unavailable: bool,
}

pub(crate) async fn check(
    app: &AppHandle,
    webview: Webview,
    aur: bool,
) -> Result<UpdateCheck, String> {
    let preview = !aur && preview_updates_enabled(app).await?;
    let mut builder = webview.updater_builder();
    if preview {
        let endpoint = Url::parse(PREVIEW_MANIFEST).map_err(|error| error.to_string())?;
        builder = builder
            .endpoints(vec![endpoint])
            .map_err(|error| error.to_string())?;
    }
    let updater = builder.build().map_err(|error| error.to_string())?;
    match updater.check().await {
        Ok(update) => Ok(UpdateCheck {
            update: update.map(|update| UpdateMetadata {
                current_version: update.current_version.clone(),
                version: update.version.clone(),
                body: update.body.clone(),
                raw_json: update.raw_json.clone(),
                rid: webview.resources_table().add(update),
            }),
            unavailable: false,
        }),
        Err(
            tauri_plugin_updater::Error::TargetNotFound(_)
            | tauri_plugin_updater::Error::TargetsNotFound(_),
        ) => Ok(UpdateCheck {
            update: None,
            unavailable: true,
        }),
        Err(error) => Err(error.to_string()),
    }
}

pub(crate) async fn notify_available(
    app: &AppHandle,
    version: &str,
    aur: bool,
) -> Result<(), String> {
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
    let body = if aur {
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

async fn preview_updates_enabled(app: &AppHandle) -> Result<bool, String> {
    let app = app.clone();
    run_blocking("Settings load", move || {
        Ok(app
            .state::<DatabaseState>()
            .database()?
            .settings()?
            .preview_updates)
    })
    .await
}
