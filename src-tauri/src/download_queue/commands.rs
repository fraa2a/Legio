use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime};
use uuid::Uuid;

use super::{
    DownloadJob, DownloadOffer, DownloadQueueState, DownloadStatus, NewDownload, enqueue,
    files::{
        ArchiveState, PartFiles, remove_cancelled_files, remove_part_files, remove_partial,
        stored_layout,
    },
    has_unfinished_work, kick, store,
    store::{change_status, list},
};
use crate::{
    commands::run_blocking,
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
    run_blocking("Download list", move || {
        let queue = app.state::<DownloadQueueState>();
        let database = app.state::<DatabaseState>();
        let database = database.database()?;
        let mut jobs = list(database)?;
        for job in &mut jobs {
            job.actions.remove &= !queue.is_processing(&job.id)?;
        }
        queue.apply_attempt_ids(&mut jobs)?;
        Ok(DownloadQueueSnapshot {
            has_unfinished_work: has_unfinished_work(&queue, database)?,
            jobs,
        })
    })
    .await
}

struct RequestedRelease {
    steam_app_id: u32,
    download_url: String,
    release_version: String,
    accept_unverified: bool,
    source_id: Option<String>,
    release_id: Option<String>,
}

async fn resolve_download_offer(
    app: &AppHandle,
    release: RequestedRelease,
    preferred_uri: Option<String>,
) -> Result<DownloadOffer, String> {
    let database = app.state::<DatabaseState>().shared_database()?;
    let read_database = database.clone();
    let mut offer = run_blocking("Download offer resolution", move || {
        DownloadOffer::resolve(
            &read_database,
            release.steam_app_id,
            &release.download_url,
            &release.release_version,
            release.source_id.as_deref(),
            release.release_id.as_deref(),
            release.accept_unverified,
        )
    })
    .await?;
    if let Some(preferred) = preferred_uri.as_deref() {
        offer.prefer(preferred)?;
    }
    if offer.is_mirrored() {
        let expected_size = offer.expected_size();
        let mut checked = crate::link_check::LinkResults::new();
        // Keep source order and the user's preference. Other mirrors are resolved on fallback.
        for uri in offer.links() {
            let result = crate::link_check::check_links(
                database.clone(),
                &app.state::<DownloadQueueState>().link_client,
                vec![(uri.clone(), expected_size)],
                PlainHttp::for_hash(offer.sha256()),
            )
            .await?;
            let found = result.get(uri).is_some_and(Result::is_ok);
            checked.extend(result);
            if found {
                break;
            }
        }
        offer.keep_checked(&checked)?;
    }
    Ok(offer)
}

fn enqueue_offer(
    app: &AppHandle,
    offer: DownloadOffer,
    library_id: Option<&str>,
) -> Result<DownloadJob, String> {
    app.state::<crate::queue_shutdown::QueueShutdownState>()
        .admit_work(|| {
            app.state::<DownloadQueueState>().directory()?;
            let database_state = app.state::<DatabaseState>();
            let database = database_state.database()?;
            if let Some(library) = library_id {
                app.state::<crate::game_library::LibraryReservations>()
                    .ensure_available(library)?;
                crate::game_library::library_root(database, library)?;
            }
            let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
            let _operation = manager.operation()?;
            let job = enqueue(
                database,
                NewDownload {
                    offer,
                    update: None,
                    library_id,
                },
            )?;
            crate::download_policy::manual_start(database, &manager, job.id())?;
            Ok(job)
        })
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
    release_id: Option<String>,
    preferred_uri: Option<String>,
    library_id: Option<String>,
) -> Result<DownloadJob, String> {
    crate::startup_recovery::wait(&app).await?;
    let offer = resolve_download_offer(
        &app,
        RequestedRelease {
            steam_app_id,
            download_url,
            release_version,
            accept_unverified,
            source_id,
            release_id,
        },
        preferred_uri,
    )
    .await?;
    let worker_app = app.clone();
    let job = run_blocking("Queue", move || {
        enqueue_offer(&app, offer, library_id.as_deref())
    })
    .await?;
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
    run_blocking("Pause", move || pause_job(&app, &id)).await
}

#[tauri::command]
pub async fn resume_download(app: AppHandle, id: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    let worker_app = app.clone();
    run_blocking("Resume", move || resume_job(&app, &id)).await?;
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
    run_blocking("Pause", move || {
        let ids = store::active_ids(app.state::<DatabaseState>().database()?)?;
        change_each(&app, ids, pause_job)
    })
    .await
}

/// Resumes only downloads the user paused, not those held by the game policy.
pub(crate) async fn resume_all(app: AppHandle) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    let worker_app = app.clone();
    let result = run_blocking("Resume", move || {
        let ids = store::user_paused_ids(app.state::<DatabaseState>().database()?)?;
        change_each(&app, ids, resume_job)
    })
    .await;
    // Jobs resumed before a failure still need the queue woken.
    kick(worker_app);
    result
}

fn retry_job<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<(), String> {
    let database = app.state::<DatabaseState>();
    let database = database.database()?;
    let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
    let _operation = manager.operation()?;
    crate::download_policy::require_resumable(database, &manager, id)?;
    let (status, has_error, _) =
        store::removal_state(database, id)?.ok_or("Download was not found")?;
    match status {
        DownloadStatus::Staged => {
            crate::overlay_update::recover(database)?;
            if let Some(game) = crate::game_updates::target(database, id)? {
                crate::overlay_update::ensure_launchable(database, &game)?;
            }
            return store::clear_error(database, id);
        }
        DownloadStatus::Finalizing => {
            // retry_download holds the same staging lock as the scheduler.
            let _reservation = manager.reserve_transfer(id)?;
            drop(_operation);
            let _processing = app.state::<DownloadQueueState>().reserve_processing(id)?;
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|error| format!("Could not locate app data: {error}"))?;
            let root = database.storage_root(&data_dir)?;
            let published = finalize_install::retry(database, &root, id)
                .inspect_err(|_| crate::disk_usage::invalidate(app, id))?;
            super::staging::complete_install(app, database, &root, id, id, published.as_ref());
            return Ok(());
        }
        DownloadStatus::Failed | DownloadStatus::Downloaded => {}
        _ => return Err(format!("Cannot retry a {status} download")),
    }
    let queue = app.state::<DownloadQueueState>();
    let files = queue.job_files(id)?;
    files.finish_discard()?;
    let archive = files.archive_state(stored_layout(database, id)?.as_ref())?;
    if status == DownloadStatus::Downloaded && (!has_error || archive == ArchiveState::Complete) {
        return store::clear_error(database, id);
    }
    store::restart_mirror_plan(database, id, archive == ArchiveState::Missing)?;
    change_status(database, id, &[status], DownloadStatus::Queued)?;
    let canonical = Uuid::parse_str(id)
        .map_err(|_| "Download ID is invalid".to_owned())?
        .to_string();
    queue.advance_attempt(&canonical)?;
    Ok(())
}

#[tauri::command]
pub async fn retry_download<R: Runtime>(app: AppHandle<R>, id: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    let worker_app = app.clone();
    let queue = app.state::<DownloadQueueState>();
    let _staging = queue.staging.lock().await;
    let retry_app = app.clone();
    run_blocking("Retry", move || retry_job(&retry_app, &id)).await?;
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
    run_blocking("Cancel", move || {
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
}

#[tauri::command]
pub async fn get_download_bandwidth_limit(app: AppHandle) -> Result<u64, String> {
    run_blocking("Bandwidth limit load", move || {
        app.state::<DatabaseState>()
            .database()?
            .download_bandwidth_limit()
    })
    .await
}

/// Statuses whose entry can be dropped once nothing further can happen to it.
/// A retryable failure is included so a job the user does not want to retry
/// does not stay in the list forever.
const REMOVABLE: [DownloadStatus; 3] = [
    DownloadStatus::Cancelled,
    DownloadStatus::Failed,
    DownloadStatus::Installed,
];

/// An installation task or an update journal still needs the job, its files and its warnings.
pub(super) fn is_removable(status: DownloadStatus, has_error: bool, blocked: bool) -> bool {
    !blocked
        && (REMOVABLE.contains(&status)
            || (matches!(status, DownloadStatus::Downloaded | DownloadStatus::Staged) && has_error))
}

/// The status of a job that can be removed now, or `None` if it is already gone.
fn removable_status(
    queue: &DownloadQueueState,
    database: &Database,
    id: &str,
) -> Result<Option<DownloadStatus>, String> {
    let Some((status, has_error, journal)) = store::removal_state(database, id)? else {
        return Ok(None);
    };
    if !is_removable(status, has_error, journal || queue.is_processing(id)?) {
        return Err(format!("Cannot remove a {status} download"));
    }
    Ok(Some(status))
}

/// Retires the job, so its files can be deleted without the game operation lock.
fn cancel_for_removal(
    queue: &DownloadQueueState,
    database: &Database,
    id: &str,
) -> Result<(), String> {
    let id = Uuid::parse_str(id)
        .map_err(|_| "Download ID is invalid".to_owned())?
        .to_string();
    // An installed entry is already final, and deleting it relies on that status.
    if let Some(status) = removable_status(queue, database, &id)?
        && !matches!(
            status,
            DownloadStatus::Cancelled | DownloadStatus::Installed
        )
    {
        change_status(database, &id, &[status], DownloadStatus::Cancelled)?;
    }
    Ok(())
}

/// Two cleanups can reach the same cancelled job, so file deletion runs one at a time.
static REMOVAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn remove_entry(
    queue: &DownloadQueueState,
    database: &Database,
    id: &str,
) -> Result<(), String> {
    let id = Uuid::parse_str(id)
        .map_err(|_| "Download ID is invalid".to_owned())?
        .to_string();
    let _removal = REMOVAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A missing row was already removed by the other cleanup.
    if removable_status(queue, database, &id)?.is_none() {
        return Ok(());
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
    // is_removable has ruled out a journal, so this backup protects nothing.
    crate::overlay_update::remove_abandoned_backup(database, &id)?;
    store::delete(database, &id)?;
    queue.remove_attempt(&id);
    Ok(())
}

#[tauri::command]
pub async fn remove_download(app: AppHandle, id: String) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Remove", move || {
        let queue = app.state::<DownloadQueueState>();
        let state = app.state::<DatabaseState>();
        let database = state.database()?;
        {
            let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
            let _operation = manager.operation()?;
            cancel_for_removal(&queue, database, &id)?;
        }
        remove_entry(&queue, database, &id)
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCleanup {
    removed: Vec<String>,
    error: Option<String>,
}

#[tauri::command]
pub async fn remove_finished_downloads(app: AppHandle) -> Result<DownloadCleanup, String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Cleanup", move || {
        let queue = app.state::<DownloadQueueState>();
        let state = app.state::<DatabaseState>();
        let database = state.database()?;
        let ids = store::finished_ids(database)?;
        let mut removed = Vec::with_capacity(ids.len());
        let mut first_error = None;
        for id in ids {
            // Still installing: it stays listed until a later cleanup.
            if queue.is_processing(&id)? {
                continue;
            }
            match remove_entry(&queue, database, &id) {
                Ok(()) => removed.push(id),
                Err(error) => {
                    crate::application_log::failure("remove_finished_downloads", &error);
                    first_error.get_or_insert(error);
                }
            }
        }
        Ok(DownloadCleanup {
            removed,
            error: first_error,
        })
    })
    .await
}

pub(super) const REORDERABLE: [DownloadStatus; 4] = [
    DownloadStatus::Queued,
    DownloadStatus::Paused,
    DownloadStatus::Waiting,
    DownloadStatus::Failed,
];

#[tauri::command]
pub async fn reorder_downloads(app: AppHandle, ids: Vec<String>) -> Result<(), String> {
    run_blocking("Reorder", move || {
        reorder(app.state::<DatabaseState>().database()?, &ids)
    })
    .await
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
    run_blocking("Bandwidth limit save", move || {
        app.state::<DatabaseState>()
            .database()?
            .save_download_bandwidth_limit(bytes_per_second)?;
        app.state::<DownloadQueueState>()
            .set_bandwidth_limit(bytes_per_second);
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests;
