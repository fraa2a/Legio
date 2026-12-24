use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use reqwest::{
    Response, StatusCode,
    header::{CONTENT_RANGE, ETAG, HeaderMap, IF_RANGE, RANGE},
};
use tokio::sync::{Notify, watch};

use super::files::{JobFiles, PartFiles};
use crate::{
    archive_parts::PartScheme,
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

/// Turns a download link into the files to fetch.
pub(super) trait LinkResolver {
    async fn resolve(
        &self,
        uri: &str,
        plain_http: PlainHttp,
    ) -> Result<ResolvedDownload, ResolveError>;
}

/// Resolves links over the network.
pub(super) struct HttpLinks<'a>(pub(super) &'a reqwest::Client);

impl LinkResolver for HttpLinks<'_> {
    async fn resolve(
        &self,
        uri: &str,
        plain_http: PlainHttp,
    ) -> Result<ResolvedDownload, ResolveError> {
        crate::download_resolver::resolve(self.0, uri, plain_http).await
    }
}

/// Bytes of the whole job written so far, with the validator a restart resumes with.
pub(super) struct Progress<'a> {
    pub(super) bytes: u64,
    pub(super) speed: u64,
    pub(super) remaining_seconds: Option<u64>,
    pub(super) etag: Option<&'a str>,
}

/// Keeps what a transfer learns. Each record fails with [`TransferError::Stopped`]
/// once the job no longer belongs to the transfer.
pub(super) trait TransferRecorder {
    /// Records the mirror plan and the link in use; `reset` clears the progress.
    async fn save_links(
        &self,
        job: &Transfer,
        plan: &MirrorPlan,
        reset: bool,
    ) -> Result<(), TransferError>;
    /// Records the exact archive size the host reported.
    async fn save_size(&self, size: u64) -> Result<(), TransferError>;
    async fn save_progress(&self, progress: Progress<'_>) -> Result<(), TransferError>;
    /// Advances the job's monotonic attempt identifier on retry or restart from byte zero.
    fn advance_attempt(&self) -> Result<(), TransferError>;
}

/// The bandwidth cap in bytes per second (0 for none) and the signal for its changes.
pub(super) struct Bandwidth<'a> {
    pub(super) limit: &'a AtomicU64,
    pub(super) changed: &'a Notify,
}

/// Everything one transfer uses besides the job, its links and the stop signal.
pub(super) struct TransferContext<'a, L, R> {
    pub(super) client: &'a reqwest::Client,
    pub(super) links: &'a L,
    pub(super) recorder: &'a R,
    pub(super) files: JobFiles,
    pub(super) bandwidth: Bandwidth<'a>,
    /// Size the source published, which every size the host reports must match.
    pub(super) published_size: Option<u64>,
}

async fn remove_parts(files: &JobFiles, which: PartFiles) -> Result<(), TransferError> {
    let files = files.clone();
    tauri::async_runtime::spawn_blocking(move || files.remove_parts(which))
        .await
        .map_err(|error| TransferError::Local(error.to_string()))?
        .map_err(TransferError::Local)
}

async fn finish_discard(files: &JobFiles) -> Result<(), TransferError> {
    let files = files.clone();
    tauri::async_runtime::spawn_blocking(move || files.finish_discard())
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

/// Speed over the latest progress intervals, smoothed so the rate and the ETA do not jump.
#[derive(Default)]
struct RecentSpeed {
    bytes_per_second: Option<f64>,
}

impl RecentSpeed {
    /// Adds `bytes` received over `elapsed` and returns the smoothed rate.
    fn update(&mut self, bytes: u64, elapsed: Duration) -> u64 {
        let seconds = elapsed.as_secs_f64();
        if seconds > 0.0 {
            let rate = bytes as f64 / seconds;
            self.bytes_per_second = Some(match self.bytes_per_second {
                Some(previous) => previous + (rate - previous) * 0.3,
                None => rate,
            });
        }
        self.bytes_per_second.unwrap_or(0.0) as u64
    }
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
    Unavailable(String),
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
            | Self::Unavailable(message)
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
            ResolveError::Http(status) if matches!(status.as_u16(), 404 | 410) => {
                Self::Unavailable(message)
            }
            ResolveError::Insecure => Self::Unavailable(message),
            ResolveError::Http(_) | ResolveError::Link(_) => Self::Link(message),
            ResolveError::RateLimited { retry_after, .. } => Self::RateLimited {
                message,
                delay: crate::download_selection::rate_limit_delay(retry_after),
            },
        }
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

async fn prepare_mirror_link<L: LinkResolver, R: TransferRecorder>(
    context: &TransferContext<'_, L, R>,
    current: &mut Transfer,
    plan: &MirrorPlan,
    uri: String,
    stopped: &mut watch::Receiver<bool>,
) -> Result<(), TransferError> {
    let inspected = tokio::select! {
        biased;
        _ = stopped.changed() => return Err(TransferError::Stopped),
        result = crate::download_selection::inspect(context.client, &uri, current.plain_http) => result,
    };
    let size = inspected?;
    if !crate::download_selection::size_matches(plan.expected_size, size) {
        return Err(TransferError::Link(
            "Download does not match the size published by the source".to_owned(),
        ));
    }
    for extension in ["part", "archive"] {
        match tokio::fs::remove_file(context.files.path(extension)).await {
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
    remove_parts(&context.files, PartFiles::Unfinished).await?;
    current.url = uri;
    current.size = size;
    current.etag = None;
    context.recorder.save_links(current, plan, true).await?;
    Ok(())
}

/// Downloads the job through its mirror plan, or through its only link when it has
/// none. `online` tells whether a network failure should fail over to the next link.
pub(super) async fn run<L: LinkResolver, R: TransferRecorder, F: Future<Output = bool>>(
    context: &TransferContext<'_, L, R>,
    job: &Transfer,
    plan: Option<MirrorPlan>,
    stopped: &mut watch::Receiver<bool>,
    online: impl Fn() -> F,
) -> Result<(), TransferError> {
    finish_discard(&context.files).await?;
    let Some(mut plan) = plan else {
        return transfer_once(context, job, stopped, None).await;
    };
    let mut current = job.clone();
    let mut failure = "No supported download links are available".to_owned();
    let mut first_attempt = true;
    while let Some(uri) = plan.current().map(str::to_owned) {
        let mut retry_delay = Duration::from_millis(250);
        if *stopped.borrow() {
            return Err(TransferError::Stopped);
        }
        let result = if current.url != uri {
            match prepare_mirror_link(context, &mut current, &plan, uri, stopped).await {
                Ok(()) => transfer_once(context, &current, stopped, Some(&mut plan)).await,
                Err(error) => Err(error),
            }
        } else {
            if !first_attempt {
                context.recorder.advance_attempt()?;
            }
            transfer_once(context, &current, stopped, Some(&mut plan)).await
        };
        first_attempt = false;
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
                if matches!(error, TransferError::Unavailable(_)) {
                    plan.skip();
                } else {
                    plan.fail();
                }
                failure = error.to_string();
            }
        }
        context.recorder.save_links(&current, &plan, false).await?;
        if plan.current().is_some() {
            tokio::select! {
                biased;
                _ = stopped.changed() => return Err(TransferError::Stopped),
                () = tokio::time::sleep(retry_delay) => {},
            }
        }
    }
    Err(TransferError::Link(format!(
        "All download links failed: {failure}"
    )))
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

async fn transfer_once<L: LinkResolver, R: TransferRecorder>(
    context: &TransferContext<'_, L, R>,
    job: &Transfer,
    stopped: &mut watch::Receiver<bool>,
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
            complete &= is_complete(&context.files.part_path(index, true), part.size).await;
        }
        if complete {
            return Ok(());
        }
    } else if is_complete(&context.files.path("archive"), job.size).await {
        return Ok(());
    }
    let resolved = tokio::select! {
        biased;
        _ = stopped.changed() => return Err(TransferError::Stopped),
        result = context.links.resolve(&job.url, job.plain_http) => result?,
    };
    match crate::download_selection::layout(resolved.files).map_err(TransferError::Link)? {
        Layout::Single(file) => {
            if let Some(plan) = plan.as_deref_mut()
                && plan.parts.take().is_some()
            {
                remove_parts(&context.files, PartFiles::All).await?;
                context.recorder.save_links(job, plan, false).await?;
            }
            let target = FileTarget {
                partial: context.files.path("part"),
                finished: context.files.path("archive"),
                part_size: None,
                before: 0,
            };
            download_file(context, job, &file, &target, stopped).await
        }
        Layout::Parts(scheme, files) => {
            let plan = plan.ok_or_else(|| {
                TransferError::Local("Multipart downloads need saved download links".to_owned())
            })?;
            download_parts(context, job, stopped, plan, scheme, files).await
        }
    }
}

/// Size the host reports for the whole archive, checked against the source like the
/// first link check. A size within the tolerance replaces the stored one.
async fn accept_archive_size<L, R: TransferRecorder>(
    context: &TransferContext<'_, L, R>,
    job: &mut Transfer,
    actual: u64,
) -> Result<(), TransferError> {
    let published = context.published_size;
    if !crate::download_selection::size_matches(published, actual)
        || (published.is_none() && actual != job.size)
    {
        return Err(TransferError::Link(
            "Download does not match the size published by the source".to_owned(),
        ));
    }
    if actual != job.size {
        context.recorder.save_size(actual).await?;
        job.size = actual;
    }
    Ok(())
}

/// Downloads every part of one set in order. Finished parts are skipped, so a retry
/// or a restart continues with the first incomplete part.
async fn download_parts<L, R: TransferRecorder>(
    context: &TransferContext<'_, L, R>,
    job: &mut Transfer,
    stopped: &mut watch::Receiver<bool>,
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
                result = crate::download_selection::probe_parts(context.client, scheme, &files, job.plain_http) => result?,
            };
            let layout = PartLayout {
                uri: job.url.clone(),
                scheme,
                parts,
            };
            accept_archive_size(context, job, layout.total()).await?;
            if !plan
                .parts
                .as_ref()
                .is_some_and(|previous| previous.same_files(&layout))
            {
                remove_parts(&context.files, PartFiles::All).await?;
            }
            plan.parts = Some(layout.clone());
            context.recorder.save_links(job, plan, false).await?;
            layout
        }
    };
    let mut before = 0u64;
    for (index, (file, part)) in files.iter().zip(&layout.parts).enumerate() {
        let target = FileTarget {
            partial: context.files.part_path(index, false),
            finished: context.files.part_path(index, true),
            part_size: Some(part.size),
            before,
        };
        if !is_complete(&target.finished, part.size).await {
            download_file(context, job, file, &target, stopped).await?;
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
async fn download_file<L, R: TransferRecorder>(
    context: &TransferContext<'_, L, R>,
    job: &mut Transfer,
    resolved: &ResolvedFile,
    target: &FileTarget,
    stopped: &mut watch::Receiver<bool>,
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
    let mut restarted_from_zero = false;
    if offset >= size {
        offset = 0;
        restarted_from_zero = true;
    }
    let mut headers = resolved.headers.clone();
    if offset > 0 {
        headers.insert(
            RANGE,
            reqwest::header::HeaderValue::from_str(&format!("bytes={offset}-"))
                .map_err(|_| TransferError::Local("Invalid resume offset".to_owned()))?,
        );
        if let Some(etag) = job.etag.as_deref() {
            headers.insert(
                IF_RANGE,
                reqwest::header::HeaderValue::from_str(etag)
                    .map_err(|_| TransferError::Local("Invalid saved validator".to_owned()))?,
            );
        }
    }
    let mut response = tokio::select! {
        biased;
        _ = stopped.changed() => return Err(TransferError::Stopped),
        result = crate::download_resolver::get(context.client, &resolved.url, headers, job.plain_http) => result?,
    };
    if offset > 0 && !resume_matches(&response, size, job.etag.as_deref(), offset) {
        offset = 0;
        restarted_from_zero = true;
        response = tokio::select! {
            biased;
            _ = stopped.changed() => return Err(TransferError::Stopped),
            result = crate::download_resolver::get(context.client, &resolved.url, resolved.headers.clone(), job.plain_http) => result?,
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
        } else if matches!(response.status().as_u16(), 404 | 410) {
            TransferError::Unavailable(message)
        } else {
            TransferError::Link(message)
        });
    }
    if crate::download_resolver::is_web_page(&response) {
        return Err(TransferError::Link(
            "The download link returned a web page".to_owned(),
        ));
    }
    if offset == 0 {
        let actual = response
            .content_length()
            .filter(|size| *size > 0)
            .ok_or_else(|| {
                TransferError::Link(
                    "The download host did not provide an exact archive size".to_owned(),
                )
            })?;
        match target.part_size {
            Some(part) if actual != part => {
                return Err(TransferError::Link(
                    "An archive part changed size on the host".to_owned(),
                ));
            }
            Some(_) => {}
            None => {
                accept_archive_size(context, job, actual).await?;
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
    if restarted_from_zero {
        context.recorder.advance_attempt()?;
    }
    context
        .recorder
        .save_progress(Progress {
            bytes: before + offset,
            speed: 0,
            remaining_seconds: None,
            etag: etag.as_deref(),
        })
        .await?;
    let mut persisted = Instant::now();
    let mut persisted_offset = offset;
    let mut recent = RecentSpeed::default();
    let mut limiter = BandwidthWindow::new(offset, context.bandwidth.limit.load(Ordering::Relaxed));
    while let Some(chunk) = interruptible_response(stopped, response.chunk()).await? {
        if *stopped.borrow() {
            return Err(TransferError::Stopped);
        }
        let next = offset
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| TransferError::Link("Download size overflow".to_owned()))?;
        if next > size {
            return Err(TransferError::Link(
                "Download exceeds the expected size".to_owned(),
            ));
        }
        file.write_all(&chunk).await.map_err(|error| {
            TransferError::Local(format!("Could not write partial download: {error}"))
        })?;
        offset = next;
        loop {
            if *stopped.borrow() {
                context
                    .recorder
                    .save_progress(Progress {
                        bytes: before.saturating_add(offset),
                        speed: 0,
                        remaining_seconds: None,
                        etag: etag.as_deref(),
                    })
                    .await?;
                return Err(TransferError::Stopped);
            }
            let delay = limiter.delay(offset, context.bandwidth.limit.load(Ordering::Relaxed));
            if delay.is_zero() {
                break;
            }
            tokio::select! {
                biased;
                _ = stopped.changed() => {},
                _ = context.bandwidth.changed.notified() => {},
                _ = tokio::time::sleep(delay) => {},
            }
        }
        let interval = persisted.elapsed();
        if interval >= Duration::from_millis(500) {
            let speed = recent.update(offset.saturating_sub(persisted_offset), interval);
            let eta = (speed > 0).then(|| {
                job.size
                    .saturating_sub(before.saturating_add(offset))
                    .div_ceil(speed)
            });
            context
                .recorder
                .save_progress(Progress {
                    bytes: before.saturating_add(offset),
                    speed,
                    remaining_seconds: eta,
                    etag: etag.as_deref(),
                })
                .await?;
            persisted = Instant::now();
            persisted_offset = offset;
        }
    }
    if offset != size {
        return Err(TransferError::Network(format!(
            "Download ended at {offset} of {size} bytes"
        )));
    }
    context
        .recorder
        .save_progress(Progress {
            bytes: before.saturating_add(offset),
            speed: 0,
            remaining_seconds: None,
            etag: etag.as_deref(),
        })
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
    stopped: &mut watch::Receiver<bool>,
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
