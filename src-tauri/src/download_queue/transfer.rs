use std::{
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use reqwest::{
    Response, StatusCode,
    header::{CONTENT_RANGE, ETAG, HeaderMap, IF_RANGE, RANGE},
};

use super::{
    DownloadQueueState, DownloadStatus,
    files::{PartFiles, remove_part_files},
    status, store,
};
use crate::{
    archive_parts::PartScheme,
    database::Database,
    download_resolver::{PlainHttp, ResolveError, ResolvedDownload, ResolvedFile},
    download_selection::{Layout, MirrorPlan, PartLayout},
};

#[derive(Debug, Clone)]
pub(super) struct Transfer {
    pub(super) id: String,
    pub(super) url: String,
    pub(super) size: u64,
    pub(super) etag: Option<String>,
    pub(super) plain_http: PlainHttp,
}

impl DownloadQueueState {
    async fn resolve(
        &self,
        uri: &str,
        plain_http: PlainHttp,
    ) -> Result<ResolvedDownload, ResolveError> {
        #[cfg(test)]
        if let Some(files) = self
            .folders
            .lock()
            .ok()
            .and_then(|folders| folders.get(uri).cloned())
        {
            return Ok(ResolvedDownload {
                files: files
                    .into_iter()
                    .map(|(name, url)| ResolvedFile {
                        url,
                        name: Some(name),
                        headers: HeaderMap::new(),
                    })
                    .collect(),
            });
        }
        crate::download_resolver::resolve(&self.client, uri, plain_http).await
    }
}

async fn remove_parts_async(
    queue: &DownloadQueueState,
    id: &str,
    which: PartFiles,
) -> Result<(), TransferError> {
    let directory = queue.directory()?;
    let id = id.to_owned();
    tauri::async_runtime::spawn_blocking(move || remove_part_files(&directory, &id, which, false))
        .await
        .map_err(|error| TransferError::Local(error.to_string()))?
        .map_err(TransferError::Local)
}

fn content_range_matches(value: &str, start: u64, size: u64) -> bool {
    let Some((range, total)) = value
        .strip_prefix("bytes ")
        .and_then(|value| value.split_once('/'))
    else {
        return false;
    };
    let Some((first, last)) = range.split_once('-') else {
        return false;
    };
    first.parse::<u64>() == Ok(start)
        && last
            .parse::<u64>()
            .is_ok_and(|end| end >= start && end < size)
        && total.parse::<u64>() == Ok(size)
}

fn strong_etag(headers: &HeaderMap) -> Option<String> {
    headers
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.starts_with("W/"))
        .map(str::to_owned)
}

fn resume_matches(response: &Response, size: u64, etag: Option<&str>, offset: u64) -> bool {
    response.status() == StatusCode::PARTIAL_CONTENT
        && response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| content_range_matches(value, offset, size))
        && etag
            .zip(strong_etag(response.headers()).as_deref())
            .is_none_or(|(stored, served)| stored == served)
}

struct BandwidthWindow {
    limit: u64,
    initial: u64,
    started: Instant,
}

impl BandwidthWindow {
    fn new(initial: u64, limit: u64) -> Self {
        Self {
            limit,
            initial,
            started: Instant::now(),
        }
    }

    fn delay(&mut self, bytes: u64, limit: u64) -> Duration {
        if limit != self.limit {
            *self = Self::new(bytes, limit);
        }
        if limit == 0 {
            return Duration::ZERO;
        }
        let target =
            Duration::from_secs_f64(bytes.saturating_sub(self.initial) as f64 / limit as f64);
        let delay = target.saturating_sub(self.started.elapsed());
        if delay.is_zero() && self.started.elapsed() >= Duration::from_millis(250) {
            *self = Self::new(bytes, limit);
        }
        delay
    }
}

async fn persist_progress(
    database: std::sync::Arc<Database>,
    id: &str,
    bytes: u64,
    speed: u64,
    eta: Option<u64>,
    etag: Option<&str>,
) -> Result<(), String> {
    let id = id.to_owned();
    let etag = etag.map(str::to_owned);
    tauri::async_runtime::spawn_blocking(move || {
        store::update_progress(&database, &id, bytes, speed, eta, etag.as_deref())
    })
    .await
    .map_err(|error| format!("Progress task failed: {error}"))?
}

/// Decides whether a failed transfer waits, tries another link or fails.
#[derive(Debug)]
pub(super) enum TransferError {
    Stopped,
    /// The partial file cannot be used, so other links would fail the same way.
    Local(String),
    Network(String),
    Server(String),
    Link(String),
    /// The host asked to wait before the next attempt on this link.
    RateLimited {
        message: String,
        delay: Duration,
    },
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stopped => formatter.write_str("Download was stopped"),
            Self::Local(message)
            | Self::Network(message)
            | Self::Server(message)
            | Self::Link(message)
            | Self::RateLimited { message, .. } => formatter.write_str(message),
        }
    }
}

impl From<ResolveError> for TransferError {
    fn from(error: ResolveError) -> Self {
        let message = error.to_string();
        match error {
            ResolveError::Network(_) => Self::Network(message),
            ResolveError::Http(status) if status.is_server_error() => Self::Server(message),
            ResolveError::Http(_) | ResolveError::Link(_) | ResolveError::Insecure => {
                Self::Link(message)
            }
            ResolveError::RateLimited { retry_after, .. } => Self::RateLimited {
                message,
                delay: crate::download_selection::rate_limit_delay(retry_after),
            },
        }
    }
}

// Database and validation helpers report errors as text and fail the current link.
impl From<String> for TransferError {
    fn from(error: String) -> Self {
        Self::Link(error)
    }
}

impl From<&str> for TransferError {
    fn from(error: &str) -> Self {
        error.to_owned().into()
    }
}

/// Without a network monitor, links fail over as if the network were online.
pub(super) async fn is_online(network: Option<&crate::network::NetworkState>) -> bool {
    match network {
        Some(network) => {
            network.check_connectivity().await.status == crate::network::NetworkStatus::Online
        }
        None => true,
    }
}

pub(super) async fn transfer<F: std::future::Future<Output = bool>>(
    queue: &DownloadQueueState,
    database: std::sync::Arc<Database>,
    job: &Transfer,
    online: impl Fn() -> F,
) -> Result<(), TransferError> {
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    *queue
        .active
        .lock()
        .map_err(|_| "Download control lock was poisoned".to_owned())? =
        Some((job.id.clone(), stop));
    let checker = database.clone();
    let check_id = job.id.clone();
    if tauri::async_runtime::spawn_blocking(move || status(&checker, &check_id))
        .await
        .map_err(|error| error.to_string())??
        != DownloadStatus::Downloading
    {
        return Err(TransferError::Stopped);
    }
    let reader = database.clone();
    let id = job.id.clone();
    let stored: Option<String> =
        tauri::async_runtime::spawn_blocking(move || store::mirror_plan(&reader, &id))
            .await
            .map_err(|error| error.to_string())??;
    let Some(stored) = stored else {
        return transfer_once(queue, database, job, &mut stopped, None).await;
    };
    let mut plan = MirrorPlan::load(&stored)?;
    let mut current = job.clone();
    let mut failure = "No supported download links are available".to_owned();
    while let Some(uri) = plan.current().map(str::to_owned) {
        let mut retry_delay = Duration::from_millis(250);
        if *stopped.borrow() {
            return Err(TransferError::Stopped);
        }
        let result = if current.url != uri {
            let inspected = tokio::select! {
                biased;
                _ = stopped.changed() => return Err(TransferError::Stopped),
                result = crate::download_selection::inspect(&queue.client, &uri, current.plain_http) => result,
            };
            match inspected {
                Ok(size) if crate::download_selection::size_matches(plan.expected_size, size) => {
                    for extension in ["part", "archive"] {
                        match tokio::fs::remove_file(queue.path(&job.id, extension)?).await {
                            Ok(()) => {}
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            Err(error) => {
                                return Err(TransferError::Local(format!(
                                    "Could not reset partial download: {error}"
                                )));
                            }
                        }
                    }
                    // Finished parts stay until the new link shows whether it serves the same files.
                    remove_parts_async(queue, &job.id, PartFiles::Unfinished).await?;
                    current.url = uri;
                    current.size = size;
                    current.etag = None;
                    save_mirror_state(database.clone(), &current, &plan, true).await?;
                    transfer_once(
                        queue,
                        database.clone(),
                        &current,
                        &mut stopped,
                        Some(&mut plan),
                    )
                    .await
                }
                Ok(_) => Err("Download does not match the size published by the source".into()),
                Err(error) => Err(error.into()),
            }
        } else {
            transfer_once(
                queue,
                database.clone(),
                &current,
                &mut stopped,
                Some(&mut plan),
            )
            .await
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error)
                if *stopped.borrow()
                    || matches!(error, TransferError::Stopped | TransferError::Local(_)) =>
            {
                return Err(error);
            }
            // Offline, every link would fail and the next one would discard the partial file.
            Err(error @ TransferError::Network(_)) if !online().await => {
                return Err(error);
            }
            Err(error) => {
                if let TransferError::RateLimited { delay, .. } = &error {
                    retry_delay = *delay;
                }
                failure = error.to_string();
            }
        }
        plan.fail();
        save_mirror_state(database.clone(), &current, &plan, false).await?;
        if plan.current().is_some() {
            tokio::select! {
                biased;
                _ = stopped.changed() => return Err(TransferError::Stopped),
                () = tokio::time::sleep(retry_delay) => {},
            }
        }
    }
    Err(TransferError::Link(format!(
        "All download links failed after three retries per link: {failure}"
    )))
}

async fn save_mirror_state(
    database: std::sync::Arc<Database>,
    job: &Transfer,
    plan: &MirrorPlan,
    reset: bool,
) -> Result<(), TransferError> {
    let job = job.clone();
    let plan = plan.save()?;
    let changed = tauri::async_runtime::spawn_blocking(move || {
        store::save_mirror_state(&database, &job, &plan, reset)
    })
    .await
    .map_err(|error| error.to_string())??;
    if !changed {
        return Err(TransferError::Stopped);
    }
    Ok(())
}

async fn is_complete(path: &Path, size: u64) -> bool {
    tokio::fs::symlink_metadata(path)
        .await
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == size)
}

/// Where one file of a job is written.
struct FileTarget {
    partial: PathBuf,
    finished: PathBuf,
    /// Probed size of one part; `None` for a whole archive, checked against the source.
    part_size: Option<u64>,
    /// Bytes of the parts before this one, so progress covers the whole job.
    before: u64,
}

async fn transfer_once(
    queue: &DownloadQueueState,
    database: std::sync::Arc<Database>,
    job: &Transfer,
    stopped: &mut tokio::sync::watch::Receiver<bool>,
    mut plan: Option<&mut MirrorPlan>,
) -> Result<(), TransferError> {
    let mut current = job.clone();
    let job = &mut current;
    let known = plan
        .as_deref()
        .and_then(|plan| plan.parts.as_ref())
        .filter(|layout| layout.uri == job.url);
    if let Some(layout) = known {
        let mut complete = true;
        for (index, part) in layout.parts.iter().enumerate() {
            complete &= is_complete(&queue.part_path(&job.id, index, true)?, part.size).await;
        }
        if complete {
            return Ok(());
        }
    } else if is_complete(&queue.path(&job.id, "archive")?, job.size).await {
        return Ok(());
    }
    let resolved = tokio::select! {
        biased;
        _ = stopped.changed() => return Err(TransferError::Stopped),
        result = queue.resolve(&job.url, job.plain_http) => result?,
    };
    match crate::download_selection::layout(resolved.files)? {
        Layout::Single(file) => {
            if let Some(plan) = plan.as_deref_mut()
                && plan.parts.take().is_some()
            {
                remove_parts_async(queue, &job.id, PartFiles::All).await?;
                save_mirror_state(database.clone(), job, plan, false).await?;
            }
            let target = FileTarget {
                partial: queue.path(&job.id, "part")?,
                finished: queue.path(&job.id, "archive")?,
                part_size: None,
                before: 0,
            };
            download_file(queue, database, job, &file, &target, stopped).await
        }
        Layout::Parts(scheme, files) => {
            let plan = plan.ok_or("Multipart downloads need saved download links")?;
            download_parts(queue, database, job, stopped, plan, scheme, files).await
        }
    }
}

/// Size the host reports for the whole archive, checked against the source like the
/// first link check. A size within the tolerance replaces the stored one.
async fn accept_archive_size(
    database: std::sync::Arc<Database>,
    job: &mut Transfer,
    actual: u64,
) -> Result<(), TransferError> {
    let reader = database.clone();
    let id = job.id.clone();
    let published: Option<i64> =
        tauri::async_runtime::spawn_blocking(move || store::published_size(&reader, &id))
            .await
            .map_err(|error| error.to_string())??;
    let published = published
        .map(u64::try_from)
        .transpose()
        .map_err(|_| "Invalid published download size")?;
    if !crate::download_selection::size_matches(published, actual)
        || (published.is_none() && actual != job.size)
    {
        return Err("Download does not match the size published by the source".into());
    }
    if actual != job.size {
        let writer = database.clone();
        let id = job.id.clone();
        let size = i64::try_from(actual).map_err(|_| "Download exceeds local storage limits")?;
        tauri::async_runtime::spawn_blocking(move || store::set_size(&writer, &id, size))
            .await
            .map_err(|error| error.to_string())??;
        job.size = actual;
    }
    Ok(())
}

/// Downloads every part of one set in order. Finished parts are skipped, so a retry
/// or a restart continues with the first incomplete part.
async fn download_parts(
    queue: &DownloadQueueState,
    database: std::sync::Arc<Database>,
    job: &mut Transfer,
    stopped: &mut tokio::sync::watch::Receiver<bool>,
    plan: &mut MirrorPlan,
    scheme: PartScheme,
    files: Vec<ResolvedFile>,
) -> Result<(), TransferError> {
    let names: Vec<String> = files
        .iter()
        .map(crate::download_selection::file_name)
        .collect();
    let known = plan.parts.clone().filter(|layout| {
        layout.uri == job.url
            && layout.scheme == scheme
            && layout.parts.iter().map(|part| &part.name).eq(names.iter())
    });
    let layout = match known {
        Some(layout) => layout,
        None => {
            let parts = tokio::select! {
                biased;
                _ = stopped.changed() => return Err(TransferError::Stopped),
                result = crate::download_selection::probe_parts(&queue.client, scheme, &files, job.plain_http) => result?,
            };
            let layout = PartLayout {
                uri: job.url.clone(),
                scheme,
                parts,
            };
            accept_archive_size(database.clone(), job, layout.total()).await?;
            if !plan
                .parts
                .as_ref()
                .is_some_and(|previous| previous.same_files(&layout))
            {
                remove_parts_async(queue, &job.id, PartFiles::All).await?;
            }
            plan.parts = Some(layout.clone());
            save_mirror_state(database.clone(), job, plan, false).await?;
            layout
        }
    };
    let mut before = 0u64;
    for (index, (file, part)) in files.iter().zip(&layout.parts).enumerate() {
        let target = FileTarget {
            partial: queue.part_path(&job.id, index, false)?,
            finished: queue.part_path(&job.id, index, true)?,
            part_size: Some(part.size),
            before,
        };
        if !is_complete(&target.finished, part.size).await {
            download_file(queue, database.clone(), job, file, &target, stopped).await?;
            // The saved validator belongs to the finished part.
            job.etag = None;
            // Each part gets its own three retries before the link is given up.
            plan.failures = 0;
        }
        before = before.saturating_add(part.size);
    }
    Ok(())
}

/// Streams one file to `target.partial`, resuming it when the host allows, and moves
/// it to `target.finished` once complete.
async fn download_file(
    queue: &DownloadQueueState,
    database: std::sync::Arc<Database>,
    job: &mut Transfer,
    resolved: &ResolvedFile,
    target: &FileTarget,
    stopped: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<(), TransferError> {
    use tokio::io::AsyncWriteExt;
    let partial = &target.partial;
    let mut size = target.part_size.unwrap_or(job.size);
    let mut offset = match tokio::fs::symlink_metadata(partial).await {
        Ok(metadata) if metadata.is_file() => metadata.len(),
        Ok(_) => {
            return Err(TransferError::Local(
                "Partial download is not a regular file".to_owned(),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => {
            return Err(TransferError::Local(format!(
                "Could not inspect partial download: {error}"
            )));
        }
    };
    if offset >= size {
        offset = 0;
    }
    let mut headers = resolved.headers.clone();
    if offset > 0 {
        headers.insert(
            RANGE,
            reqwest::header::HeaderValue::from_str(&format!("bytes={offset}-"))
                .map_err(|_| "Invalid resume offset")?,
        );
        if let Some(etag) = job.etag.as_deref() {
            headers.insert(
                IF_RANGE,
                reqwest::header::HeaderValue::from_str(etag)
                    .map_err(|_| "Invalid saved validator")?,
            );
        }
    }
    let mut response = tokio::select! {
        biased;
        _ = stopped.changed() => return Err(TransferError::Stopped),
        result = crate::download_resolver::get(&queue.client, &resolved.url, headers, job.plain_http) => result?,
    };
    if offset > 0 && !resume_matches(&response, size, job.etag.as_deref(), offset) {
        offset = 0;
        response = tokio::select! {
            biased;
            _ = stopped.changed() => return Err(TransferError::Stopped),
            result = crate::download_resolver::get(&queue.client, &resolved.url, resolved.headers.clone(), job.plain_http) => result?,
        };
    }
    if response.status()
        != if offset > 0 {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        }
    {
        let message = format!("HTTP {}", response.status());
        return Err(if response.status().is_server_error() {
            TransferError::Server(message)
        } else {
            TransferError::Link(message)
        });
    }
    if crate::download_resolver::is_web_page(&response) {
        return Err("The download link returned a web page".into());
    }
    if offset == 0 {
        let actual = response
            .content_length()
            .filter(|size| *size > 0)
            .ok_or("The download host did not provide an exact archive size")?;
        match target.part_size {
            Some(part) if actual != part => {
                return Err("An archive part changed size on the host".into());
            }
            Some(_) => {}
            None => {
                accept_archive_size(database.clone(), job, actual).await?;
                size = job.size;
            }
        }
    }
    let before = target.before;
    let etag = strong_etag(response.headers())
        .or_else(|| if offset > 0 { job.etag.clone() } else { None });
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(offset == 0)
        .append(offset > 0)
        .open(partial)
        .await
        .map_err(|error| {
            TransferError::Local(format!("Could not open partial download: {error}"))
        })?;
    persist_progress(
        database.clone(),
        &job.id,
        before + offset,
        0,
        None,
        etag.as_deref(),
    )
    .await?;
    let started = Instant::now();
    let initial = offset;
    let mut persisted = Instant::now();
    let mut limiter = BandwidthWindow::new(offset, queue.bandwidth_limit.load(Ordering::Relaxed));
    while let Some(chunk) = interruptible_response(stopped, response.chunk()).await? {
        if *stopped.borrow() {
            return Err(TransferError::Stopped);
        }
        let next = offset
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| "Download size overflow".to_owned())?;
        if next > size {
            return Err("Download exceeds the expected size".into());
        }
        file.write_all(&chunk).await.map_err(|error| {
            TransferError::Local(format!("Could not write partial download: {error}"))
        })?;
        offset = next;
        loop {
            if *stopped.borrow() {
                persist_progress(
                    database.clone(),
                    &job.id,
                    before.saturating_add(offset),
                    0,
                    None,
                    etag.as_deref(),
                )
                .await?;
                return Err(TransferError::Stopped);
            }
            let delay = limiter.delay(offset, queue.bandwidth_limit.load(Ordering::Relaxed));
            if delay.is_zero() {
                break;
            }
            tokio::select! {
                biased;
                _ = stopped.changed() => {},
                _ = queue.limit_changed.notified() => {},
                _ = tokio::time::sleep(delay) => {},
            }
        }
        let elapsed = started.elapsed().as_secs_f64();
        let speed = if elapsed > 0.0 {
            ((offset - initial) as f64 / elapsed) as u64
        } else {
            0
        };
        let eta = if speed > 0 {
            Some(
                job.size
                    .saturating_sub(before.saturating_add(offset))
                    .div_ceil(speed),
            )
        } else {
            None
        };
        if persisted.elapsed() >= Duration::from_millis(500) {
            persist_progress(
                database.clone(),
                &job.id,
                before.saturating_add(offset),
                speed,
                eta,
                etag.as_deref(),
            )
            .await?;
            persisted = Instant::now();
        }
    }
    if offset != size {
        return Err(TransferError::Network(format!(
            "Download ended at {offset} of {size} bytes"
        )));
    }
    persist_progress(
        database.clone(),
        &job.id,
        before.saturating_add(offset),
        0,
        None,
        etag.as_deref(),
    )
    .await?;
    file.sync_all()
        .await
        .map_err(|error| TransferError::Local(format!("Could not sync download: {error}")))?;
    drop(file);
    if *stopped.borrow() {
        return Err(TransferError::Stopped);
    }
    tokio::fs::rename(partial, &target.finished)
        .await
        .map_err(|error| {
            TransferError::Local(format!("Could not finalize downloaded archive: {error}"))
        })?;
    Ok(())
}

async fn interruptible_response<T>(
    stopped: &mut tokio::sync::watch::Receiver<bool>,
    response: impl std::future::Future<Output = Result<T, reqwest::Error>>,
) -> Result<T, TransferError> {
    if *stopped.borrow() {
        return Err(TransferError::Stopped);
    }
    tokio::select! {
        biased;
        _ = stopped.changed() => Err(TransferError::Stopped),
        result = response => result.map_err(|error| TransferError::Network(format!("Network: {}", error.without_url()))),
    }
}

#[cfg(test)]
mod tests;
