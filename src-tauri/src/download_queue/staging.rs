use std::path::PathBuf;

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_notification::NotificationExt;
use uuid::Uuid;

use super::{DownloadQueueState, DownloadStatus, files::stored_layout, notify, status, store};
use crate::{
    archive_install,
    database::{Database, DatabaseState},
    finalize_install,
};

/// Fails before extraction when the staged copy and the library copy cannot fit.
/// An unavailable library is reported by finalization, so only its space is skipped.
fn check_install_space(
    queue: &DownloadQueueState,
    database: &Database,
    id: &str,
    files: &[PathBuf],
) -> Result<(), String> {
    let extracted = archive_install::minimum_extracted_size(files)?;
    let downloads = queue.directory()?;
    let storage_root = downloads
        .parent()
        .ok_or("Download directory has no storage root")?;
    let library = finalize_install::download_root(database, storage_root, id)
        .ok()
        .map(|root| crate::download_space::volume(&root));
    crate::download_space::check_install_space(
        extracted,
        &crate::download_space::volume(&downloads),
        library.as_ref(),
    )
}

pub(super) fn stage_one(
    queue: &DownloadQueueState,
    database: &Database,
    id: &str,
) -> Result<PathBuf, String> {
    let id = Uuid::parse_str(id)
        .map_err(|_| "Download ID is invalid".to_owned())?
        .to_string();
    let (hash, verified) = store::mark_staging(database, &id)?;

    let outcome: Result<PathBuf, String> = (|| {
        if verified && hash.is_empty() {
            return Err("SHA-256 is required for verified downloads".into());
        }
        let verify = if verified {
            database.settings()?.verify_verified_downloads
        } else {
            !hash.is_empty()
        };
        let stage = queue.path(&id, "stage")?;
        finalize_install::remove_stage_directory(&stage)?;
        let layout = stored_layout(database, &id)?;
        let files = match &layout {
            Some(layout) => queue.part_paths(&id, layout)?,
            None => vec![queue.path(&id, "archive")?],
        };
        check_install_space(queue, database, &id, &files)?;
        let hash = verify.then_some(hash.as_str());
        match &layout {
            Some(layout) => {
                archive_install::verify_and_stage_parts(&files, layout.scheme, hash, &stage)?;
            }
            None => archive_install::verify_and_stage(&files[0], hash, &stage)?,
        }
        Ok(stage)
    })();
    match outcome {
        Ok(stage) => {
            let persisted = store::mark_staged(database, &id, &stage.to_string_lossy());
            if let Err(error) = persisted {
                return match finalize_install::remove_stage_directory(&stage) {
                    Ok(()) => Err(format!(
                        "Could not save staged download: {error}. Retry staging"
                    )),
                    Err(cleanup) => Err(format!(
                        "Could not save staged download: {error}; {cleanup}"
                    )),
                };
            }
            Ok(stage)
        }
        Err(error) => {
            store::end_staging(database, &id, DownloadStatus::Failed, Some(error.as_str()))
                .map_err(|db| format!("{error}; could not save failure: {db}"))?;
            Err(error)
        }
    }
}

struct ProcessingReservation {
    ids: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    id: String,
}
impl Drop for ProcessingReservation {
    fn drop(&mut self) {
        self.ids
            .lock()
            // Removing this entry is safe even after a panic poisoned the lock; keeping it would block the item forever.
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.id);
    }
}

fn completion_notification(
    database: &Database,
    id: &str,
) -> Result<Option<(String, String)>, String> {
    let settings = database.settings()?;
    if !settings.download_notifications {
        return Ok(None);
    }
    Ok(store::installed_name(database, id)?.map(|name| {
        (
            settings
                .language
                .text("Download completato", "Download complete")
                .to_owned(),
            name,
        )
    }))
}

pub(super) fn spawn_staging<R: Runtime>(app: &AppHandle<R>, id: &str) {
    let queue = app.state::<DownloadQueueState>();
    let Ok(mut processing) = queue.processing.lock() else {
        crate::application_log::failure("schedule_installation", "Processing lock was poisoned");
        return;
    };
    if !processing.insert(id.to_owned()) {
        return;
    }
    let reservation = ProcessingReservation {
        ids: queue.processing.clone(),
        id: id.to_owned(),
    };
    drop(processing);
    let app = app.clone();
    let id = id.to_owned();
    tauri::async_runtime::spawn(async move {
        let _reservation = reservation;
        let queue = app.state::<DownloadQueueState>();
        let _staging = queue.staging.lock().await;
        let worker = app.clone();
        let job_id = id.clone();
        let outcome = tauri::async_runtime::spawn_blocking(move || {
            let database = worker.state::<DatabaseState>();
            let database = database.database()?;
            if let Some(manager) = worker.try_state::<crate::game_lifecycle::GameLaunchManager>()
                && !crate::download_policy::processable(database, &manager, &job_id)?
            {
                return Ok(false);
            }
            let extracted = status(database, &job_id)? == DownloadStatus::Downloaded;
            if extracted {
                stage_one(&worker.state::<DownloadQueueState>(), database, &job_id)?;
            }
            if status(database, &job_id)? != DownloadStatus::Staged {
                return Ok(extracted);
            }
            let downloads = worker.state::<DownloadQueueState>().directory()?;
            let root = downloads
                .parent()
                .ok_or("Download directory has no storage root")?
                .to_path_buf();
            let target = crate::game_updates::target(database, &job_id)?;
            let manager = worker.try_state::<crate::game_lifecycle::GameLaunchManager>();
            let _reservation =
                if let (Some(manager), Some(game)) = (manager.as_ref(), target.as_ref()) {
                    let _operation = manager.operation()?;
                    if crate::download_policy::busy(database, manager, game)? {
                        return Ok(extracted);
                    }
                    Some(manager.reserve_transfer(game)?)
                } else {
                    None
                };
            let (game_id, published) = finalize_install::automatic(database, &root, &job_id)?;
            crate::disk_usage::invalidate(&worker, &game_id);
            crate::game_library::sync_storage(database, &root, published.as_ref())?;
            finalize_install::create_install_shortcut(&worker, database, &game_id, &job_id)?;
            match completion_notification(database, &job_id) {
                Ok(Some((title, name))) => {
                    if let Err(error) = worker
                        .notification()
                        .builder()
                        .title(title)
                        .body(name)
                        .show()
                    {
                        crate::application_log::failure("show_download_notification", error);
                    }
                }
                Ok(None) => {}
                Err(error) => crate::application_log::failure("read_download_notification", error),
            }
            Ok::<_, String>(true)
        })
        .await;
        // Notifying only on a state change keeps the policy loop from waking
        // this task again while extraction or installation is deferred.
        let error = match outcome {
            Ok(Ok(true)) => {
                notify(&app);
                return;
            }
            Ok(Ok(false)) => return,
            Ok(Err(error)) => error,
            Err(error) => format!("Installation task failed: {error}"),
        };
        let worker = app.clone();
        let job_id = id.clone();
        let saved_error = error.clone();
        let persisted = tauri::async_runtime::spawn_blocking(move || {
            store::record_install_failure(
                worker.state::<DatabaseState>().database()?,
                &job_id,
                &saved_error,
            )
        })
        .await;
        let message = match persisted {
            Ok(Ok(())) => error,
            Ok(Err(persist_error)) => {
                format!("{error}; failure persistence failed: {persist_error}")
            }
            Err(join_error) => format!("{error}; failure persistence task failed: {join_error}"),
        };
        crate::application_log::failure("automatic_game_installation", message);
        notify(&app);
    });
}

pub(crate) fn schedule_installations<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let ids = match app.state::<DatabaseState>().shared_database() {
            Ok(database) => {
                tauri::async_runtime::spawn_blocking(move || store::installable_ids(&database))
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result)
            }
            Err(error) => Err(error),
        };
        match ids {
            Ok(ids) => {
                for id in ids {
                    spawn_staging(&app, &id);
                }
            }
            Err(error) => crate::application_log::failure("schedule_installations", error),
        }
    });
}

pub(super) fn recover_staging(
    queue: &DownloadQueueState,
    database: &Database,
) -> Result<usize, String> {
    let ids = store::ids_with_status(database, DownloadStatus::Staging)?;
    for id in &ids {
        let recovered = (|| {
            let stage = queue.path(id, "stage")?;
            finalize_install::remove_stage_directory(&stage)?;
            let files = match stored_layout(database, id)? {
                Some(layout) => queue.part_paths(id, &layout)?,
                None => vec![queue.path(id, "archive")?],
            };
            Ok::<_, String>(if files.iter().all(|file| file.is_file()) {
                DownloadStatus::Downloaded
            } else {
                DownloadStatus::Queued
            })
        })();
        let (next, error) = match recovered {
            Ok(next) => (next, None),
            Err(error) => (DownloadStatus::Failed, Some(error)),
        };
        store::end_staging(database, id, next, error.as_deref())?;
    }
    Ok(ids.len())
}

#[cfg(test)]
mod tests;
