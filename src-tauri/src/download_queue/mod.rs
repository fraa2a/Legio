use std::{
    fs,
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::{
    database::{Database, DatabaseState},
    download_selection::MirrorPlan,
    finalize_install,
};

mod commands;
mod enqueue;
mod files;
mod staging;
mod status;
pub(crate) mod store;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
mod transfer;

// A glob re-export keeps each Tauri command and its generated handler macro
// reachable at `download_queue::<command>`.
pub use commands::*;
pub(crate) use enqueue::{DownloadOffer, NewDownload, UpdateTarget, enqueue};
pub(crate) use files::part_files;
pub(crate) use staging::schedule_installations;
pub(crate) use status::{DownloadStatus, PauseReason};
pub(crate) use store::pause_overview;

use commands::{CANCELLABLE, PAUSABLE, REORDERABLE, RESUMABLE, is_removable};
use files::{PartFiles, clean_cancelled, remove_part_files, remove_partial};
use staging::recover_staging;
use store::{claim, finish, has_status, recover, status};
use transfer::{
    Bandwidth, HttpLinks, LinkResolver, Progress, Transfer, TransferContext, TransferError,
    TransferRecorder, is_online,
};

/// Position of a multipart download: the part being written and how many there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartProgress {
    current: usize,
    total: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadJob {
    id: String,
    steam_app_id: u32,
    name: String,
    release_version: String,
    sha256: Option<String>,
    url: String,
    size_bytes: u64,
    downloaded_bytes: u64,
    speed_bps: u64,
    eta_seconds: Option<u64>,
    attempt_id: u64,
    status: DownloadStatus,
    error: Option<String>,
    updated_at: i64,
    target_game_id: Option<String>,
    pause_reason: Option<PauseReason>,
    automatic_update: bool,
    source_id: Option<String>,
    source_entry_id: Option<String>,
    parts: Option<PartProgress>,
    actions: DownloadActions,
}

/// Commands the job accepts, derived from the same rules the commands enforce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct DownloadActions {
    pause: bool,
    resume: bool,
    retry: bool,
    cancel: bool,
    remove: bool,
    reorder: bool,
}

impl DownloadActions {
    /// `processing` tells whether a staging task still holds the job.
    fn new(status: DownloadStatus, has_error: bool, processing: bool) -> Self {
        Self {
            pause: PAUSABLE.contains(&status),
            resume: RESUMABLE.contains(&status),
            // `retry_download` recovers a failed install stage in place.
            retry: status == DownloadStatus::Failed
                || (has_error
                    && matches!(
                        status,
                        DownloadStatus::Downloaded
                            | DownloadStatus::Staged
                            | DownloadStatus::Finalizing
                    )),
            cancel: CANCELLABLE.contains(&status),
            remove: is_removable(status, has_error, processing),
            reorder: REORDERABLE.contains(&status),
        }
    }
}

impl DownloadJob {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DownloadProgressDelta {
    pub id: String,
    pub attempt_id: u64,
    pub downloaded_bytes: u64,
    pub speed_bps: u64,
    pub eta_seconds: Option<u64>,
}

#[derive(Default)]
struct AttemptState {
    next: u64,
    by_job: std::collections::HashMap<String, u64>,
}

/// Tracks monotonic per-job transfer attempt identifiers across claims, retries and mirror switches.
#[derive(Default)]
struct AttemptTracker(std::sync::Mutex<AttemptState>);

impl AttemptTracker {
    fn advance(&self, id: &str) -> Result<u64, String> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| "Download attempt lock was poisoned".to_owned())?;
        state.next = state.next.saturating_add(1);
        let attempt = state.next;
        state.by_job.insert(id.to_owned(), attempt);
        Ok(attempt)
    }

    fn apply_to(&self, jobs: &mut [DownloadJob]) -> Result<(), String> {
        let state = self
            .0
            .lock()
            .map_err(|_| "Download attempt lock was poisoned".to_owned())?;
        for job in jobs {
            job.attempt_id = state.by_job.get(&job.id).copied().unwrap_or(0);
        }
        Ok(())
    }

    fn remove(&self, id: &str) {
        if let Ok(mut state) = self.0.lock() {
            state.by_job.remove(id);
        }
    }
}

pub struct DownloadQueueState {
    directory: std::sync::Mutex<PathBuf>,
    client: reqwest::Client,
    /// Shorter timeouts keep link checks responsive before a download is queued.
    link_client: reqwest::Client,
    running: AtomicBool,
    /// Holds `kick` off until startup recovery has reset interrupted jobs.
    starting: AtomicBool,
    active: std::sync::Mutex<Option<(String, tokio::sync::watch::Sender<bool>)>>,
    bandwidth_limit: AtomicU64,
    wake: tokio::sync::Notify,
    limit_changed: tokio::sync::Notify,
    pub(crate) policy_changes: tokio::sync::watch::Sender<()>,
    progress_changes: tokio::sync::watch::Sender<Option<DownloadProgressDelta>>,
    attempts: Arc<AttemptTracker>,
    pub(crate) staging: tokio::sync::Mutex<()>,
    defer_extraction: AtomicBool,
    staging_changed: tokio::sync::Notify,
    processing: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

/// Creates the download directory if needed and refuses anything but a real directory.
pub(crate) fn prepare_download_directory(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path)
        .map_err(|error| format!("Could not create download directory: {error}"))?;
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("Could not inspect download directory: {error}"))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("Download directory is not a regular directory".to_owned());
    }
    Ok(())
}

impl DownloadQueueState {
    pub fn new(data_dir: Result<PathBuf, tauri::Error>, version: &str) -> Result<Self, String> {
        let client = crate::download_resolver::client_builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .user_agent(format!("Legio/{version}"))
            .build()
            .map_err(|error| format!("Could not initialize download client: {error}"))?;
        let link_client = crate::download_resolver::client()
            .map_err(|error| format!("Could not initialize download client: {error}"))?;
        Ok(Self {
            directory: std::sync::Mutex::new(
                data_dir
                    .map(|path| path.join("downloads"))
                    .map_err(|error| format!("Could not locate download directory: {error}"))?,
            ),
            client,
            link_client,
            running: AtomicBool::new(false),
            starting: AtomicBool::new(true),
            active: std::sync::Mutex::new(None),
            bandwidth_limit: AtomicU64::new(0),
            wake: tokio::sync::Notify::new(),
            limit_changed: tokio::sync::Notify::new(),
            policy_changes: tokio::sync::watch::channel(()).0,
            progress_changes: tokio::sync::watch::channel(None).0,
            attempts: Arc::default(),
            staging: tokio::sync::Mutex::new(()),
            defer_extraction: AtomicBool::new(false),
            staging_changed: tokio::sync::Notify::new(),
            processing: std::sync::Arc::default(),
        })
    }

    pub(crate) fn subscribe_progress(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<DownloadProgressDelta>> {
        self.progress_changes.subscribe()
    }

    pub(super) fn advance_attempt(&self, id: &str) -> Result<u64, String> {
        self.attempts.advance(id)
    }

    pub(super) fn apply_attempt_ids(&self, jobs: &mut [DownloadJob]) -> Result<(), String> {
        self.attempts.apply_to(jobs)
    }

    pub(super) fn remove_attempt(&self, id: &str) {
        self.attempts.remove(id);
    }

    pub(crate) fn set_defer_extraction(&self, enabled: bool) {
        self.defer_extraction.store(enabled, Ordering::Release);
        self.staging_changed.notify_waiters();
        self.policy_changes.send_replace(());
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_idle(
        &self,
        manager: &crate::game_lifecycle::GameLaunchManager,
    ) -> Result<(), String> {
        let mut changes = manager.subscribe_changes();
        loop {
            let settings_changed = self.staging_changed.notified();
            tokio::pin!(settings_changed);
            settings_changed.as_mut().enable();
            changes.borrow_and_update();
            if !self.defer_extraction.load(Ordering::Acquire) || !manager.any_active()? {
                return Ok(());
            }
            tokio::select! {
                result = changes.changed() => result.map_err(|_| "Game activity notifications stopped".to_owned())?,
                () = settings_changed => {},
            }
        }
    }

    pub(crate) fn directory(&self) -> Result<PathBuf, String> {
        let path = self
            .directory
            .lock()
            .map_err(|_| "Download directory state is unavailable".to_owned())?
            .clone();
        prepare_download_directory(&path)?;
        Ok(path)
    }

    pub(crate) fn set_storage_root(&self, root: &Path) -> Result<(), String> {
        let mut directory = self
            .directory
            .lock()
            .map_err(|_| "Download directory state is unavailable".to_owned())?;
        *directory = root.join("downloads");
        Ok(())
    }

    pub(crate) fn set_bandwidth_limit(&self, bytes_per_second: u64) {
        self.bandwidth_limit
            .store(bytes_per_second, Ordering::Relaxed);
        self.limit_changed.notify_one();
    }

    fn is_processing(&self, id: &str) -> Result<bool, String> {
        Ok(self
            .processing
            .lock()
            .map_err(|_| "Processing lock was poisoned".to_owned())?
            .contains(id))
    }

    pub(crate) fn interrupt(&self, id: &str) -> Result<(), String> {
        let active = self
            .active
            .lock()
            .map_err(|_| "Download control lock was poisoned".to_owned())?;
        if let Some((active_id, stopped)) = active.as_ref()
            && active_id == id
        {
            stopped.send_replace(true);
        }
        Ok(())
    }
}

/// True while any job can still progress or finish installing. Failed jobs and
/// extraction or installation errors are left for the user and do not count.
pub(crate) fn has_unfinished_work(
    queue: &DownloadQueueState,
    database: &Database,
) -> Result<bool, String> {
    let processing = !queue
        .processing
        .lock()
        .map_err(|_| "Processing lock was poisoned".to_owned())?
        .is_empty();
    if processing {
        return Ok(true);
    }
    store::has_unfinished_work(database)
}

pub(crate) async fn resume_waiting<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let database_app = app.clone();
    let resumed = tauri::async_runtime::spawn_blocking(move || {
        store::wake_waiting(database_app.state::<DatabaseState>().database()?)
    })
    .await
    .map_err(|error| format!("Waiting download resume task failed: {error}"))??;
    if resumed {
        kick(app);
    }
    Ok(())
}

pub(crate) fn notify<R: Runtime>(app: &AppHandle<R>) {
    if let Some(queue) = app.try_state::<DownloadQueueState>() {
        queue.policy_changes.send_replace(());
    }
    if let Err(error) = app.emit("downloads-changed", ()) {
        crate::application_log::failure("publish_download_state", error);
    }
}

async fn run_worker_cycle<P, PFut, R, RFut, C, CFut, F, FFut>(
    running: &AtomicBool,
    probe: P,
    run: R,
    recheck: C,
    on_restart: impl FnOnce(),
    on_failure: F,
) where
    P: FnOnce() -> PFut,
    PFut: std::future::Future<Output = bool>,
    R: FnOnce() -> RFut,
    RFut: std::future::Future<Output = Result<(), String>>,
    C: FnOnce() -> CFut,
    CFut: std::future::Future<Output = Result<bool, String>>,
    F: FnOnce(String) -> FFut,
    FFut: std::future::Future<Output = ()>,
{
    struct RunningGuard<'a>(&'a AtomicBool);
    impl Drop for RunningGuard<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let guard = RunningGuard(running);
    if probe().await
        && let Err(error) = run().await
    {
        // Keep ownership during cooldown so external kicks cannot create a hot retry loop.
        on_failure(error).await;
    }
    drop(guard);
    // A command may enqueue after the last claim or empty probe and before the flag is cleared.
    match recheck().await {
        Ok(true) => on_restart(),
        Ok(false) => {}
        Err(error) => crate::application_log::failure("restart_download_queue", error),
    }
}

pub(crate) fn kick<R: Runtime>(app: AppHandle<R>) {
    let queue = app.state::<DownloadQueueState>();
    if queue.starting.load(Ordering::Acquire) {
        return;
    }
    queue.wake.notify_one();
    queue.policy_changes.send_replace(());
    if queue.running.swap(true, Ordering::AcqRel) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let running = &app.state::<DownloadQueueState>().running;
        run_worker_cycle(
            running,
            || async {
                match app.state::<DatabaseState>().shared_database() {
                    Ok(database) => tauri::async_runtime::spawn_blocking(move || {
                        Ok::<_, String>(
                            has_status(&database, DownloadStatus::Queued)?
                                || has_status(&database, DownloadStatus::Waiting)?,
                        )
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result)
                    .unwrap_or_else(|error| {
                        crate::application_log::failure("check_download_queue", error);
                        false
                    }),
                    Err(error) => {
                        crate::application_log::failure("check_download_queue", error);
                        false
                    }
                }
            },
            || async {
                notify(&app);
                run_queue(&app).await
            },
            || async {
                match app.state::<DatabaseState>().shared_database() {
                    Ok(database) => tauri::async_runtime::spawn_blocking(move || {
                        has_status(&database, DownloadStatus::Queued)
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result),
                    Err(error) => Err(error),
                }
            },
            || kick(app.clone()),
            |error| async move {
                crate::application_log::failure("download_queue_stopped", error);
                tokio::time::sleep(Duration::from_secs(30)).await;
            },
        )
        .await;
    });
}

async fn run_queue<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    const INITIAL_RETRY: Duration = Duration::from_secs(5);
    const MAX_RETRY: Duration = Duration::from_secs(120);
    let mut retry_delay = INITIAL_RETRY;
    loop {
        let database = app.state::<DatabaseState>().shared_database()?;
        let reader = database.clone();
        let policy_app = app.clone();
        let (job, waiting) = tauri::async_runtime::spawn_blocking(move || {
            if let Some(manager) =
                policy_app.try_state::<crate::game_lifecycle::GameLaunchManager>()
            {
                crate::download_policy::sync(
                    &reader,
                    &manager,
                    &policy_app.state::<DownloadQueueState>(),
                )?;
            }
            let job = claim(&reader)?;
            let waiting = job.is_none() && has_status(&reader, DownloadStatus::Waiting)?;
            Ok::<_, String>((job, waiting))
        })
        .await
        .map_err(|error| format!("Download queue task failed: {error}"))??;
        let Some(job) = job else {
            if !waiting {
                break;
            }
            let queue = app.state::<DownloadQueueState>();
            tokio::select! {
                () = queue.wake.notified() => {}
                () = tokio::time::sleep(retry_delay) => {
                    retry_delay = retry_delay.saturating_mul(2).min(MAX_RETRY);
                    let network = app.try_state::<crate::network::NetworkState>();
                    if is_online(network.as_deref()).await {
                        tauri::async_runtime::spawn_blocking(move || store::wake_waiting(&database))
                            .await
                            .map_err(|error| format!("Waiting download resume task failed: {error}"))??;
                    }
                }
            }
            continue;
        };
        let network = app.try_state::<crate::network::NetworkState>();
        let queue = app.state::<DownloadQueueState>();
        let outcome = transfer_job(
            &queue,
            app.state::<DatabaseState>().shared_database()?,
            &job,
            &HttpLinks(&queue.client),
            || is_online(network.as_deref()),
        )
        .await;
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            match outcome {
                Ok(()) => {
                    finish(&database, &job.id, DownloadStatus::Downloaded, None)?;
                }
                Err(error) => {
                    if store::find_status(&database, &job.id)? == Some(DownloadStatus::Downloading)
                    {
                        let waiting =
                            matches!(error, TransferError::Network(_) | TransferError::Server(_));
                        finish(
                            &database,
                            &job.id,
                            if waiting {
                                DownloadStatus::Waiting
                            } else {
                                DownloadStatus::Failed
                            },
                            Some(error.to_string()),
                        )?;
                    }
                }
            }
            let current = store::find_status(&database, &job.id)?;
            if current == Some(DownloadStatus::Downloaded) {
                app.state::<DownloadQueueState>()
                    .policy_changes
                    .send_replace(());
            } else if matches!(current, None | Some(DownloadStatus::Cancelled)) {
                let queue = app.state::<DownloadQueueState>();
                let path = queue.path(&job.id, "part")?;
                // A part may have finished between the cancel and the transfer stopping.
                let removed = remove_partial(&path)
                    .map_err(|error| format!("Could not remove partial download: {error}"))
                    .and_then(|()| {
                        remove_part_files(&queue.directory()?, &job.id, PartFiles::All, false)
                    });
                if let Err(message) = removed {
                    store::set_error_in(&database, &job.id, DownloadStatus::Cancelled, &message)?;
                }
            }
            Ok::<_, String>(())
        })
        .await
        .map_err(|error| format!("Download completion task failed: {error}"))??;
    }
    Ok(())
}

/// Runs the transfer engine for a claimed job and records its work on the job's row.
async fn transfer_job<L: LinkResolver, F: Future<Output = bool>>(
    queue: &DownloadQueueState,
    database: Arc<Database>,
    job: &Transfer,
    links: &L,
    online: impl Fn() -> F,
) -> Result<(), TransferError> {
    struct ActiveJobGuard<'a> {
        queue: &'a DownloadQueueState,
        id: &'a str,
    }
    impl Drop for ActiveJobGuard<'_> {
        fn drop(&mut self) {
            if let Ok(mut active) = self.queue.active.lock()
                && active.as_ref().is_some_and(|(id, _)| id == self.id)
            {
                *active = None;
            }
        }
    }
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    *queue
        .active
        .lock()
        .map_err(|_| TransferError::Local("Download control lock was poisoned".to_owned()))? =
        Some((job.id.clone(), stop));
    let _active_guard = ActiveJobGuard { queue, id: &job.id };
    let reader = database.clone();
    let id = job.id.clone();
    let (current, stored_plan, published_size) = tauri::async_runtime::spawn_blocking(move || {
        Ok::<_, String>((
            status(&reader, &id)?,
            store::mirror_plan(&reader, &id)?,
            store::published_size(&reader, &id)?,
        ))
    })
    .await
    .map_err(|error| TransferError::Local(error.to_string()))?
    .map_err(TransferError::Local)?;
    if current != DownloadStatus::Downloading {
        return Err(TransferError::Stopped);
    }
    let plan = stored_plan
        .as_deref()
        .map(MirrorPlan::load)
        .transpose()
        .map_err(TransferError::Local)?;
    let published_size = published_size
        .map(u64::try_from)
        .transpose()
        .map_err(|_| TransferError::Local("Invalid published download size".to_owned()))?;
    let attempt_id = queue
        .advance_attempt(&job.id)
        .map_err(TransferError::Local)?;
    let recorder = StoreRecorder {
        database,
        id: job.id.clone(),
        attempts: queue.attempts.clone(),
        attempt_id: AtomicU64::new(attempt_id),
        progress: queue.progress_changes.clone(),
    };
    let context = TransferContext {
        client: &queue.client,
        links,
        recorder: &recorder,
        files: queue.job_files(&job.id).map_err(TransferError::Local)?,
        bandwidth: Bandwidth {
            limit: &queue.bandwidth_limit,
            changed: &queue.limit_changed,
        },
        published_size,
    };
    transfer::run(&context, job, plan, &mut stopped, online).await
}

/// Keeps a transfer's links, size and progress on its download row.
struct StoreRecorder {
    database: Arc<Database>,
    id: String,
    attempts: Arc<AttemptTracker>,
    attempt_id: AtomicU64,
    progress: tokio::sync::watch::Sender<Option<DownloadProgressDelta>>,
}

impl StoreRecorder {
    fn next_attempt(&self) -> Result<u64, TransferError> {
        let next = self
            .attempts
            .advance(&self.id)
            .map_err(TransferError::Local)?;
        self.attempt_id.store(next, Ordering::Release);
        Ok(next)
    }
}

impl TransferRecorder for StoreRecorder {
    async fn save_links(
        &self,
        job: &Transfer,
        plan: &MirrorPlan,
        reset: bool,
    ) -> Result<(), TransferError> {
        let database = self.database.clone();
        let job = job.clone();
        let plan = plan.save().map_err(TransferError::Local)?;
        // Advance attempt_id before writing the DB reset so any concurrent list_downloads observes it.
        let reset_attempt = if reset {
            Some(self.next_attempt()?)
        } else {
            None
        };
        let changed = tauri::async_runtime::spawn_blocking(move || {
            store::save_mirror_state(&database, &job, &plan, reset)
        })
        .await
        .map_err(|error| TransferError::Local(error.to_string()))?
        .map_err(TransferError::Local)?;
        if changed {
            if let Some(attempt_id) = reset_attempt {
                self.progress.send_replace(Some(DownloadProgressDelta {
                    id: self.id.clone(),
                    attempt_id,
                    downloaded_bytes: 0,
                    speed_bps: 0,
                    eta_seconds: None,
                }));
            }
            Ok(())
        } else {
            Err(TransferError::Stopped)
        }
    }

    async fn save_size(&self, size: u64) -> Result<(), TransferError> {
        let size = i64::try_from(size).map_err(|_| {
            TransferError::Local("Download exceeds local storage limits".to_owned())
        })?;
        let database = self.database.clone();
        let id = self.id.clone();
        tauri::async_runtime::spawn_blocking(move || store::set_size(&database, &id, size))
            .await
            .map_err(|error| TransferError::Local(error.to_string()))?
            .map_err(TransferError::Local)?;
        Ok(())
    }

    async fn save_progress(&self, progress: Progress<'_>) -> Result<(), TransferError> {
        let Progress {
            bytes,
            speed,
            remaining_seconds,
            etag,
        } = progress;
        let database = self.database.clone();
        let id = self.id.clone();
        let etag = etag.map(str::to_owned);
        tauri::async_runtime::spawn_blocking(move || {
            store::update_progress(
                &database,
                &id,
                bytes,
                speed,
                remaining_seconds,
                etag.as_deref(),
            )
        })
        .await
        .map_err(|error| TransferError::Local(format!("Progress task failed: {error}")))?
        .map_err(TransferError::Local)?;
        self.progress.send_replace(Some(DownloadProgressDelta {
            id: self.id.clone(),
            attempt_id: self.attempt_id.load(Ordering::Acquire),
            downloaded_bytes: bytes,
            speed_bps: speed,
            eta_seconds: remaining_seconds,
        }));
        Ok(())
    }

    fn advance_attempt(&self) -> Result<(), TransferError> {
        self.next_attempt().map(|_| ())
    }
}

fn recover_on_start(
    app: &AppHandle,
    timings: &mut crate::startup_recovery::RecoveryTimings,
) -> Result<usize, String> {
    use crate::startup_recovery::{RecoveryTimings, completed};

    let database = app.state::<DatabaseState>();
    let database = database.database()?;
    let queue = app.state::<DownloadQueueState>();
    // Each step runs even when an earlier one failed.
    let results = [
        RecoveryTimings::measure(
            Some(timings),
            "cancelled_downloads",
            || clean_cancelled(&queue, database),
            completed,
        ),
        RecoveryTimings::measure(
            Some(timings),
            "download_staging",
            || recover_staging(&queue, database),
            completed,
        ),
        RecoveryTimings::measure(
            Some(timings),
            "overlay_update",
            || crate::overlay_update::recover(database),
            completed,
        ),
        RecoveryTimings::measure(
            Some(timings),
            "install_finalization",
            || {
                app.path()
                    .app_data_dir()
                    .map_err(|error| format!("Could not locate app data: {error}"))
                    .and_then(|data_dir| database.storage_root(&data_dir))
                    .and_then(|storage| finalize_install::recover(database, &storage))
            },
            completed,
        ),
        RecoveryTimings::measure(
            Some(timings),
            "requeue_downloads",
            || recover(database),
            completed,
        ),
    ];
    let count = results.iter().map(completed).sum();
    let errors: Vec<_> = results.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        Ok(count)
    } else {
        Err(errors.join("; "))
    }
}

pub(crate) fn start(
    app: AppHandle,
    timings: &mut crate::startup_recovery::RecoveryTimings,
) -> Result<usize, String> {
    let recovered = recover_on_start(&app, timings);
    // Claims may only start once interrupted transfers have been reset.
    app.state::<DownloadQueueState>()
        .starting
        .store(false, Ordering::Release);
    kick(app.clone());
    crate::download_policy::start(app);
    recovered
}

#[cfg(test)]
mod wakeup_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn empty_probe_still_rechecks_after_clearing_running_flag() {
        let running = Arc::new(AtomicBool::new(true));
        let running_probe = running.clone();
        let running_recheck = running.clone();
        let queued = Arc::new(AtomicBool::new(false));
        let restarted = Arc::new(AtomicBool::new(false));
        let queued_after_probe = queued.clone();
        let queued_recheck = queued.clone();
        let restarted_flag = restarted.clone();

        tauri::async_runtime::block_on(run_worker_cycle(
            &running,
            || async move {
                // Simulate an enqueue arriving right after the empty probe while running is still true.
                assert!(running_probe.load(Ordering::Acquire));
                queued_after_probe.store(true, Ordering::Release);
                false
            },
            || async {
                panic!("run should not execute when probe returns false");
            },
            || async move {
                assert!(!running_recheck.load(Ordering::Acquire));
                Ok(queued_recheck.load(Ordering::Acquire))
            },
            || {
                restarted_flag.store(true, Ordering::Release);
            },
            |_| async { panic!("normal drain should not wait for an error cooldown") },
        ));

        assert!(!running.load(Ordering::Acquire));
        assert!(restarted.load(Ordering::Acquire));
    }

    #[test]
    fn run_failure_cools_down_before_allowing_restart() {
        let running = AtomicBool::new(true);
        let cooled = AtomicBool::new(false);
        let restarted = AtomicBool::new(false);
        tauri::async_runtime::block_on(run_worker_cycle(
            &running,
            || async { true },
            || async { Err("temporary database failure".into()) },
            || async {
                assert!(cooled.load(Ordering::Acquire));
                assert!(!running.load(Ordering::Acquire));
                Ok(true)
            },
            || restarted.store(true, Ordering::Release),
            |error| {
                assert_eq!(error, "temporary database failure");
                async {
                    assert!(running.load(Ordering::Acquire));
                    assert!(!restarted.load(Ordering::Acquire));
                    cooled.store(true, Ordering::Release);
                }
            },
        ));
        assert!(restarted.load(Ordering::Acquire));
        assert!(!running.load(Ordering::Acquire));
    }
}
