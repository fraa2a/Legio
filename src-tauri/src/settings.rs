use crate::database::{DatabaseState, Settings};
use crate::download_queue::DownloadQueueState;
use std::fs;
use std::path::Path;
use tauri::{AppHandle, Manager};

pub(crate) fn save(app: &AppHandle, settings: Settings) -> Result<Settings, String> {
    crate::appearance::validate_background(app, &settings.appearance)?;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    if let Some(path) = &settings.download_path {
        prepare_download_directory(Path::new(path))?;
    }
    let state = app.state::<DatabaseState>();
    let previous = state.database()?.settings()?;
    let saved = state.database()?.save_settings(settings)?;
    let queue = app.state::<DownloadQueueState>();
    if let Err(error) = queue.set_storage_root(&saved.storage_root(&data_dir)) {
        state.database()?.save_settings(previous)?;
        return Err(error);
    }
    let development = app.config().identifier.ends_with(".dev");
    let startup_changed = saved.launch_on_system_start != previous.launch_on_system_start;
    if startup_changed
        && let Err(error) = crate::startup::set_enabled(saved.launch_on_system_start, development)
    {
        restore(app, &data_dir, previous)?;
        return Err(error);
    }
    if saved.thunderstore_links_enabled != previous.thunderstore_links_enabled
        && let Err(error) =
            crate::modding::link_registration::set_registered(app, saved.thunderstore_links_enabled)
    {
        if saved.thunderstore_links_enabled {
            // Undo the autostart change applied above so the system matches the restored settings.
            if startup_changed
                && let Err(rollback) =
                    crate::startup::set_enabled(previous.launch_on_system_start, development)
            {
                crate::application_log::failure("restore_system_startup", rollback);
            }
            restore(app, &data_dir, previous)?;
            return Err(error);
        }
        // Turning the option off is saved even if the registration stays; the settings page reports who still handles the links.
        crate::application_log::failure("release_mod_links", error);
    }
    queue.set_defer_extraction(saved.defer_extraction_while_playing);
    app.state::<crate::diagnostics::Diagnostics>()
        .set_enabled(saved.diagnostics_enabled);
    app.state::<crate::application_log::ApplicationLog>()
        .set_enabled(saved.application_logging_enabled);
    if saved.discord_presence != previous.discord_presence {
        app.state::<crate::discord_presence::PresenceService>()
            .refresh();
    }
    if saved.automatic_game_updates {
        crate::game_updates::schedule(app.clone());
    }
    Ok(saved)
}

/// Creates the custom download directory before anything is persisted, so a failure leaves the settings unchanged.
fn prepare_download_directory(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path)
        .map_err(|error| format!("Could not create download directory: {error}"))?;
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("Could not inspect download directory: {error}"))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("Download path is not a directory".to_owned());
    }
    Ok(())
}

/// Restores the previous settings and the storage root derived from them after a failed save step.
fn restore(app: &AppHandle, data_dir: &Path, previous: Settings) -> Result<(), String> {
    if let Err(error) = app
        .state::<DownloadQueueState>()
        .set_storage_root(&previous.storage_root(data_dir))
    {
        crate::application_log::failure("restore_storage_root", error);
    }
    app.state::<DatabaseState>()
        .database()?
        .save_settings(previous)?;
    Ok(())
}
