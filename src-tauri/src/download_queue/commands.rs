use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime};
use uuid::Uuid;

use super::{
    DownloadActions, DownloadJob, DownloadOffer, DownloadQueueState, DownloadStatus, NewDownload,
    enqueue,
    files::{PartFiles, remove_cancelled_files, remove_part_files, remove_partial},
    has_unfinished_work, kick, schedule_installations, store,
    store::{change_status, list, status},
};
use crate::{
    database::{Database, DatabaseState},
    download_resolver::PlainHttp,
    finalize_install,
};

/// The jobs in queue order and whether any of them can still progress, which
/// decides whether shutdown after the queue can be armed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadQueueSnapshot {
    jobs: Vec<DownloadJob>,
    has_unfinished_work: bool,
}

#[tauri::command]
pub async fn list_downloads(app: AppHandle) -> Result<DownloadQueueSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let queue = app.state::<DownloadQueueState>();
        let database = app.state::<DatabaseState>();
        let database = database.database()?;
        let mut jobs = list(database)?;
        for job in &mut jobs {
            job.actions = DownloadActions::new(
                job.status,
                job.error.is_some(),
                queue.is_processing(&job.id)?,
            );
        }
        Ok(DownloadQueueSnapshot {
            has_unfinished_work: has_unfinished_work(&queue, database)?,
            jobs,
        })
    })
    .await
    .map_err(|error| format!("Download list task failed: {error}"))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn queue_download(
    app: AppHandle,
    steam_app_id: u32,
    download_url: String,
    release_version: String,
    accept_unverified: bool,
    source_id: Option<String>,
    preferred_uri: Option<String>,
    library_id: Option<String>,
) -> Result<DownloadJob, String> {
    crate::startup_recovery::wait(&app).await?;
    let database = app.state::<DatabaseState>().shared_database()?;
    let read_database = database.clone();
    let mut offer = tauri::async_runtime::spawn_blocking(move || {
        DownloadOffer::resolve(
            &read_database,
            steam_app_id,
            &download_url,
            &release_version,
            source_id.as_deref(),
            accept_unverified,
        )
    })
    .await
    .map_err(|error| error.to_string())??;
    if let Some(preferred) = preferred_uri.as_deref() {
        offer.prefer(preferred)?;
    }
    if offer.is_mirrored() {
        let expected_size = offer.expected_size();
        let checked = crate::link_check::check_links(
            database,
            &app.state::<DownloadQueueState>().link_client,
            offer
                .links()
                .iter()
                .map(|uri| (uri.clone(), expected_size))
                .collect(),
            PlainHttp::for_hash(offer.sha256()),
        )
        .await?;
        offer.keep_checked(&checked)?;
    }
    let worker_app = app.clone();
    let job = tauri::async_runtime::spawn_blocking(move || {
        app.state::<crate::queue_shutdown::QueueShutdownState>()
            .admit_work(|| {
                app.state::<DownloadQueueState>().directory()?;
                if let Some(library) = library_id.as_deref() {
                    app.state::<crate::game_library::LibraryReservations>()
                        .ensure_available(library)?;
                    crate::game_library::library_root(
                        app.state::<DatabaseState>().database()?,
                        library,
                    )?;
                }
                let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
                let _operation = manager.operation()?;
                let job = enqueue(
                    app.state::<DatabaseState>().database()?,
                    NewDownload {
                        offer,
                        update: None,
                        library_id: library_id.as_deref(),
                    },
                )?;
                crate::download_policy::manual_start(
                    app.state::<DatabaseState>().database()?,
                    &manager,
                    job.id(),
                )?;
                Ok(job)
            })
    })
    .await
    .map_err(|error| format!("Queue task failed: {error}"))??;
    kick(worker_app);
    Ok(job)
}

pub(super) const PAUSABLE: [DownloadStatus; 3] = [
    DownloadStatus::Queued,
    DownloadStatus::Downloading,
    DownloadStatus::Waiting,
];

pub(super) const RESUMABLE: [DownloadStatus; 2] = [DownloadStatus::Paused, DownloadStatus::Waiting];

fn pause_job(app: &AppHandle, id: &str) -> Result<(), String> {
    let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
    let _operation = manager.operation()?;
    store::pause_manual(app.state::<DatabaseState>().database()?, id, &PAUSABLE)?;
    app.state::<DownloadQueueState>().interrupt(id)
}

fn resume_job(app: &AppHandle, id: &str) -> Result<(), String> {
    app.state::<crate::queue_shutdown::QueueShutdownState>()
        .admit_work(|| {
            let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
            let _operation = manager.operation()?;
            let database_state = app.state::<DatabaseState>();
            let database = database_state.database()?;
            crate::download_policy::require_resumable(database, &manager, id)?;
            store::resume_manual(database, id, &RESUMABLE)?;
            Ok(())
        })
}

#[tauri::command]
pub async fn pause_download(app: AppHandle, id: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || pause_job(&app, &id))
        .await
        .map_err(|error| format!("Pause task failed: {error}"))?
}

#[tauri::command]
pub async fn resume_download(app: AppHandle, id: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    let worker_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || resume_job(&app, &id))
        .await
        .map_err(|error| format!("Resume task failed: {error}"))??;
    kick(worker_app);
    Ok(())
}

/// Applies `change` to every job and reports the first failure after trying all of them.
fn change_each(
    app: &AppHandle,
    ids: Vec<String>,
    change: fn(&AppHandle, &str) -> Result<(), String>,
) -> Result<(), String> {
    let mut first_error = None;
    for id in ids {
        if let Err(error) = change(app, &id) {
            crate::application_log::failure("change_download_batch", &error);
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

pub(crate) async fn pause_all(app: AppHandle) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let ids = store::active_ids(app.state::<DatabaseState>().database()?)?;
        change_each(&app, ids, pause_job)
    })
    .await
    .map_err(|error| format!("Pause task failed: {error}"))?
}

/// Resumes only downloads the user paused, not those held by the game policy.
pub(crate) async fn resume_all(app: AppHandle) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    let worker_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let ids = store::user_paused_ids(app.state::<DatabaseState>().database()?)?;
        change_each(&app, ids, resume_job)
    })
    .await
    .map_err(|error| format!("Resume task failed: {error}"))?;
    // Jobs resumed before a failure still need the queue woken.
    kick(worker_app);
    result
}

#[tauri::command]
pub async fn retry_download<R: Runtime>(app: AppHandle<R>, id: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    let worker_app = app.clone();
    let queue = app.state::<DownloadQueueState>();
    let _staging = queue.staging.lock().await;
    let retry_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let app = retry_app;
        let database = app.state::<DatabaseState>();
        let database = database.database()?;
        let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
        let _operation = manager.operation()?;
        crate::download_policy::require_resumable(database, &manager, &id)?;
        match status(database, &id)? {
            // Clearing the error lets schedule_installations stage the archive again.
            DownloadStatus::Downloaded => return store::clear_error(database, &id),
            DownloadStatus::Staged => {
                crate::overlay_update::recover(database)?;
                if let Some(game) = crate::game_updates::target(database, &id)? {
                    crate::overlay_update::ensure_launchable(database, &game)?;
                }
                return store::clear_error(database, &id);
            }
            DownloadStatus::Finalizing => {
                let data_dir = app
                    .path()
                    .app_data_dir()
                    .map_err(|error| format!("Could not locate app data: {error}"))?;
                let result = crate::finalize_install::retry(
                    database,
                    &database.storage_root(&data_dir)?,
                    &id,
                );
                crate::disk_usage::invalidate(&app, &id);
                return result;
            }
            _ => {}
        }
        change_status(
            database,
            &id,
            &[DownloadStatus::Failed],
            DownloadStatus::Queued,
        )?;
        store::restart_mirror_plan(database, &id)
    })
    .await
    .map_err(|error| format!("Retry task failed: {error}"))??;
    schedule_installations(&worker_app);
    kick(worker_app);
    Ok(())
}

pub(super) const CANCELLABLE: [DownloadStatus; 5] = [
    DownloadStatus::Queued,
    DownloadStatus::Downloading,
    DownloadStatus::Paused,
    DownloadStatus::Waiting,
    DownloadStatus::Failed,
];

#[tauri::command]
pub async fn cancel_download(app: AppHandle, id: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let queue = app.state::<DownloadQueueState>();
        let database = app.state::<DatabaseState>();
        let previous = change_status(
            database.database()?,
            &id,
            &CANCELLABLE,
            DownloadStatus::Cancelled,
        )?;
        let was_downloading = previous == DownloadStatus::Downloading;
        queue.interrupt(&id)?;
        if let Err(message) = remove_cancelled_files(&queue, &id, was_downloading) {
            store::set_error_in(
                database.database()?,
                &id,
                DownloadStatus::Cancelled,
                &message,
            )?;
            return Err(message);
        }
        Ok(())
    })
    .await
    .map_err(|error| format!("Cancel task failed: {error}"))?
}

#[tauri::command]
pub async fn get_download_bandwidth_limit(app: AppHandle) -> Result<u64, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<DatabaseState>()
            .database()?
            .download_bandwidth_limit()
    })
    .await
    .map_err(|error| format!("Bandwidth limit load task failed: {error}"))?
}

/// Statuses whose entry can be dropped once nothing further can happen to it.
/// A retryable failure is included so a job the user does not want to retry
/// does not stay in the list forever.
const REMOVABLE: [DownloadStatus; 3] = [
    DownloadStatus::Cancelled,
    DownloadStatus::Failed,
    DownloadStatus::Installed,
];

/// A downloaded job whose staging failed before it started is no longer
/// scheduled, so it is removable once no staging task still holds it.
pub(super) fn is_removable(status: DownloadStatus, has_error: bool, processing: bool) -> bool {
    REMOVABLE.contains(&status)
        || (status == DownloadStatus::Downloaded && has_error && !processing)
}

fn remove_entry(queue: &DownloadQueueState, database: &Database, id: &str) -> Result<(), String> {
    let id = Uuid::parse_str(id)
        .map_err(|_| "Download ID is invalid".to_owned())?
        .to_string();
    let (status, has_error) = store::status_and_error(database, &id)?;
    if !is_removable(status, has_error, queue.is_processing(&id)?) {
        return Err(format!("Cannot remove a {status} download"));
    }
    // Files are removed before the row so a cleanup failure keeps the entry and
    // its error visible instead of leaking files silently. The installed game
    // lives in a separate app-owned directory and is never touched here.
    for extension in ["part", "archive"] {
        remove_partial(&queue.path(&id, extension)?)
            .map_err(|error| format!("Could not remove download files: {error}"))?;
    }
    remove_part_files(&queue.directory()?, &id, PartFiles::All, false)?;
    finalize_install::remove_stage_directory(&queue.path(&id, "stage")?)?;
    store::delete(database, &id)
}

#[tauri::command]
pub async fn remove_download(app: AppHandle, id: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || {
        remove_entry(
            &app.state::<DownloadQueueState>(),
            app.state::<DatabaseState>().database()?,
            &id,
        )
    })
    .await
    .map_err(|error| format!("Remove task failed: {error}"))?
}

#[tauri::command]
pub async fn remove_finished_downloads(app: AppHandle) -> Result<Vec<String>, String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let queue = app.state::<DownloadQueueState>();
        let state = app.state::<DatabaseState>();
        let database = state.database()?;
        let ids = store::finished_ids(database)?;
        let mut removed = Vec::with_capacity(ids.len());
        for id in ids {
            remove_entry(&queue, database, &id)?;
            removed.push(id);
        }
        Ok(removed)
    })
    .await
    .map_err(|error| format!("Cleanup task failed: {error}"))?
}

pub(super) const REORDERABLE: [DownloadStatus; 4] = [
    DownloadStatus::Queued,
    DownloadStatus::Paused,
    DownloadStatus::Waiting,
    DownloadStatus::Failed,
];

#[tauri::command]
pub async fn reorder_downloads(app: AppHandle, ids: Vec<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        reorder(app.state::<DatabaseState>().database()?, &ids)
    })
    .await
    .map_err(|error| format!("Reorder task failed: {error}"))?
}

fn reorder(database: &Database, ids: &[String]) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut parsed = Vec::with_capacity(ids.len());
    for id in ids {
        let id = Uuid::parse_str(id)
            .map_err(|_| "Download ID is invalid".to_owned())?
            .to_string();
        if parsed.contains(&id) {
            return Err("The queue lists a download twice".to_owned());
        }
        parsed.push(id);
    }
    store::reorder(database, &parsed, &REORDERABLE)
}

#[tauri::command]
pub async fn set_download_bandwidth_limit(
    app: AppHandle,
    bytes_per_second: u64,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<DatabaseState>()
            .database()?
            .save_download_bandwidth_limit(bytes_per_second)?;
        app.state::<DownloadQueueState>()
            .set_bandwidth_limit(bytes_per_second);
        Ok(())
    })
    .await
    .map_err(|error| format!("Bandwidth limit save task failed: {error}"))?
}

#[cfg(test)]
mod tests;
