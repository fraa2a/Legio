use crate::database::{Database, database_error, now_seconds};
use crate::download_resolver::{PlainHttp, ResolveError};
use rusqlite::{OptionalExtension, params};
use std::{
    collections::{BTreeMap, HashMap, hash_map::Entry},
    future::Future,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};
use tokio::sync::watch;

const TTL_SECONDS: i64 = 24 * 60 * 60;
const CONCURRENCY: usize = 4;

pub(crate) type LinkResults = BTreeMap<String, Result<u64, String>>;

type ProbeKey = (String, PlainHttp);
type ProbeOutcome = (Result<u64, String>, bool);
type PendingProbes = HashMap<Arc<ProbeKey>, PendingProbe>;

static IN_FLIGHT: LazyLock<InFlightProbes> = LazyLock::new(InFlightProbes::default);

#[derive(Clone, Default)]
struct InFlightProbes(Arc<Mutex<PendingProbes>>);

struct PendingProbe {
    result: watch::Receiver<Option<ProbeOutcome>>,
    waiters: usize,
}

impl InFlightProbes {
    fn lock(&self) -> MutexGuard<'_, PendingProbes> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn run<F>(
        &self,
        key: ProbeKey,
        inspect: impl FnOnce(String, PlainHttp) -> F + Send + 'static,
    ) -> Result<ProbeOutcome, String>
    where
        F: Future<Output = Result<u64, ResolveError>> + Send + 'static,
    {
        let (waiter, mut result, start) = {
            let mut probes = self.lock();
            let (key, pending, start) = match probes.entry(Arc::new(key)) {
                Entry::Occupied(entry) => (entry.key().clone(), entry.into_mut(), None),
                Entry::Vacant(entry) => {
                    let key = entry.key().clone();
                    let (send, result) = watch::channel(None);
                    let pending = entry.insert(PendingProbe { result, waiters: 0 });
                    (key, pending, Some(send))
                }
            };
            pending.waiters += 1;
            let waiter = ProbeGuard {
                probes: self.clone(),
                key,
                role: ProbeRole::Waiter,
            };
            (waiter, pending.result.clone(), start)
        };
        if let Some(send) = start {
            let worker = ProbeGuard {
                probes: self.clone(),
                key: waiter.key.clone(),
                role: ProbeRole::Worker,
            };
            tokio::spawn(async move {
                // On panic, remove the entry before closing the result channel.
                let worker = worker;
                let outcome = tokio::select! {
                    biased;
                    _ = send.closed() => return,
                    outcome = async { inspect(worker.key.0.clone(), worker.key.1).await } => outcome,
                };
                let cacheable = !outcome.as_ref().is_err_and(|error| {
                    error.is_transient() || matches!(error, ResolveError::Insecure)
                });
                let result = outcome.map_err(|error| error.to_string());
                drop(worker);
                send.send_modify(|current| *current = Some((result, cacheable)));
            });
        }
        let result = result
            .wait_for(Option::is_some)
            .await
            .map_err(|error| format!("Link probe task stopped: {error}"))?;
        result
            .clone()
            .ok_or_else(|| "Link probe task did not report a result".into())
    }
}

enum ProbeRole {
    Worker,
    Waiter,
}

struct ProbeGuard {
    probes: InFlightProbes,
    key: Arc<ProbeKey>,
    role: ProbeRole,
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        let mut probes = self.probes.lock();
        let Entry::Occupied(mut entry) = probes.entry(self.key.clone()) else {
            return;
        };
        // A cancelled or completed probe's guards cannot affect its replacement.
        if !Arc::ptr_eq(entry.key(), &self.key) {
            return;
        }
        match self.role {
            ProbeRole::Worker => {
                entry.remove();
            }
            ProbeRole::Waiter => {
                let pending = entry.get_mut();
                pending.waiters -= 1;
                if pending.waiters == 0 {
                    // Dropping the map's receiver lets the worker cancel once all waiters are gone.
                    entry.remove();
                }
            }
        }
    }
}

fn is_fresh(checked_at: i64, current_time: i64) -> bool {
    checked_at <= current_time && current_time - checked_at < TTL_SECONDS
}

fn load_fresh(database: &Database, uris: &[String]) -> Result<LinkResults, String> {
    let current_time = now_seconds()?;
    database.with_connection(|connection| {
        let mut statement = connection
            .prepare("SELECT size_bytes, error, checked_at FROM link_checks WHERE url = ?1")
            .map_err(database_error)?;
        let mut found = LinkResults::new();
        for uri in uris {
            let row = statement
                .query_row([uri], |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })
                .optional()
                .map_err(database_error)?;
            let Some((size, error, checked_at)) = row else {
                continue;
            };
            if !is_fresh(checked_at, current_time) {
                continue;
            }
            let result = match size.and_then(|size| u64::try_from(size).ok()) {
                Some(size) => Ok(size),
                None => Err(error.unwrap_or_else(|| "The download link is unavailable".into())),
            };
            found.insert(uri.clone(), result);
        }
        Ok(found)
    })
}

fn store(database: &Database, results: &LinkResults) -> Result<(), String> {
    let current_time = now_seconds()?;
    database.with_connection(|connection| {
        for (uri, result) in results {
            let (size, error) = match result {
                Ok(size) => (i64::try_from(*size).ok(), None),
                Err(error) => (None, Some(error.as_str())),
            };
            connection
                .execute(
                    "INSERT INTO link_checks (url, size_bytes, error, checked_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(url) DO UPDATE SET size_bytes = ?2, error = ?3, checked_at = ?4",
                    params![uri, size, error, current_time],
                )
                .map_err(database_error)?;
        }
        Ok(())
    })
}

pub(crate) fn cached_size(database: &Database, uri: &str) -> Result<Option<u64>, String> {
    Ok(load_fresh(database, &[uri.to_owned()])?
        .remove(uri)
        .and_then(Result::ok))
}

/// Reachable links of one cached release, identified like the merged manifest
/// does: by source, download URL and version.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseLinks {
    source_id: String,
    url: String,
    version: String,
    /// The published size, or else the exact size of the first reachable link.
    size_bytes: Option<u64>,
    /// Reachable links in source order; empty when the release cannot be downloaded.
    uris: Vec<String>,
}

impl ReleaseLinks {
    fn keep_reachable(mut self, results: &LinkResults) -> Self {
        self.uris
            .retain(|uri| results.get(uri).is_some_and(Result::is_ok));
        self.size_bytes = self.size_bytes.or_else(|| {
            self.uris
                .first()
                .and_then(|uri| results.get(uri)?.as_ref().ok().copied())
        });
        self
    }
}

/// Reachable download links of every cached release of a game.
pub(crate) async fn check_game(
    app: tauri::AppHandle,
    steam_app_id: u32,
) -> Result<Vec<ReleaseLinks>, String> {
    use tauri::Manager;
    let database = app
        .state::<crate::database::DatabaseState>()
        .shared_database()?;
    let read_database = database.clone();
    let (allowed, refused, releases) = tauri::async_runtime::spawn_blocking(move || {
        let mut links = BTreeMap::new();
        let mut releases = Vec::new();
        for row in crate::legio_source_cache::cached_rows(&read_database)?.iter() {
            for entry in row.manifest.verified.iter().chain(&row.manifest.unverified) {
                if entry.steam_app_id != steam_app_id {
                    continue;
                }
                let uris = entry
                    .id
                    .as_ref()
                    .and_then(|id| row.catalog.candidates.get(id))
                    .cloned()
                    .unwrap_or_else(|| vec![entry.download.url.clone()]);
                let policy = PlainHttp::for_hash(entry.download.sha256.as_deref());
                releases.push(ReleaseLinks {
                    source_id: row.id.clone(),
                    url: entry.download.url.clone(),
                    version: entry.release.version.clone(),
                    size_bytes: entry.download.size_bytes,
                    uris: uris.clone(),
                });
                for uri in uris {
                    // A link shared with an unhashed release is never probed over plain HTTP.
                    let policy = match links.get(&uri) {
                        Some((_, PlainHttp::Refused)) => PlainHttp::Refused,
                        _ => policy,
                    };
                    links.insert(uri, (entry.download.size_bytes, policy));
                }
            }
        }
        let (refused, allowed): (Vec<_>, Vec<_>) = links
            .into_iter()
            .partition(|(_, (_, policy))| *policy == PlainHttp::Refused);
        let strip = |links: Vec<(String, (Option<u64>, PlainHttp))>| {
            links
                .into_iter()
                .map(|(uri, (size, _))| (uri, size))
                .collect::<Vec<_>>()
        };
        Ok::<_, String>((strip(allowed), strip(refused), releases))
    })
    .await
    .map_err(|error| format!("Source cache task failed: {error}"))??;
    let client = crate::download_resolver::client()?;
    let mut results = check_links(database.clone(), &client, allowed, PlainHttp::Allowed).await?;
    results.extend(check_links(database, &client, refused, PlainHttp::Refused).await?);
    Ok(releases
        .into_iter()
        .map(|release| release.keep_reachable(&results))
        .collect())
}

#[cfg(test)]
pub(crate) fn store_for_test(database: &Database, uri: &str, size: u64) {
    store(database, &LinkResults::from([(uri.to_owned(), Ok(size))])).unwrap();
}

fn check_size(expected: Option<u64>, result: Result<u64, String>) -> Result<u64, String> {
    result.and_then(|size| {
        if crate::download_selection::size_matches(expected, size) {
            Ok(size)
        } else {
            Err("Download does not match the size published by the source".into())
        }
    })
}

/// Results are cached for 24 hours, permanent failures included. Transient
/// failures (offline, timeouts, HTTP 429 and 5xx) are not cached. Links on the native CDN
/// with a published size are trusted without a request.
pub(crate) async fn check_links(
    database: Arc<Database>,
    client: &reqwest::Client,
    links: Vec<(String, Option<u64>)>,
    plain_http: PlainHttp,
) -> Result<LinkResults, String> {
    let client = client.clone();
    check_links_with(
        &IN_FLIGHT,
        database,
        links,
        plain_http,
        move |uri, policy| {
            let client = client.clone();
            async move { crate::download_selection::inspect(&client, &uri, policy).await }
        },
    )
    .await
}

async fn check_links_with<F>(
    probes: &InFlightProbes,
    database: Arc<Database>,
    links: Vec<(String, Option<u64>)>,
    plain_http: PlainHttp,
    inspect: impl FnOnce(String, PlainHttp) -> F + Clone + Send + 'static,
) -> Result<LinkResults, String>
where
    F: Future<Output = Result<u64, ResolveError>> + Send + 'static,
{
    let uris: Vec<String> = links.iter().map(|(uri, _)| uri.clone()).collect();
    let read_database = database.clone();
    let cached = tauri::async_runtime::spawn_blocking(move || load_fresh(&read_database, &uris))
        .await
        .map_err(|error| format!("Link cache task failed: {error}"))??;
    let mut results = LinkResults::new();
    let mut fresh = LinkResults::new();
    let mut pending = Vec::new();
    for (uri, expected) in links {
        // Depends on the job, so it is neither cached nor probed.
        if plain_http == PlainHttp::Refused && !uri.starts_with("https://") {
            results.insert(uri, Err(ResolveError::Insecure.to_string()));
        } else if let (true, Some(size)) = (crate::download_selection::native_cdn(&uri), expected) {
            results.insert(uri, Ok(size));
        } else if let Some(result) = cached.get(&uri) {
            results.insert(uri, check_size(expected, result.clone()));
        } else {
            pending.push((uri, expected));
        }
    }
    let mut pending = pending.into_iter();
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        while tasks.len() < CONCURRENCY {
            let Some((uri, expected)) = pending.next() else {
                break;
            };
            let probes = probes.clone();
            let inspect = inspect.clone();
            tasks.spawn(async move {
                let outcome = probes.run((uri.clone(), plain_http), inspect).await?;
                Ok::<_, String>((uri, expected, outcome))
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        let (uri, expected, (result, cacheable)) =
            joined.map_err(|error| format!("Link check task failed: {error}"))??;
        if cacheable {
            fresh.insert(uri.clone(), result.clone());
        }
        results.insert(uri, check_size(expected, result));
    }
    if !fresh.is_empty() {
        tauri::async_runtime::spawn_blocking(move || store(&database, &fresh))
            .await
            .map_err(|error| format!("Link cache task failed: {error}"))??;
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        pin::Pin,
        sync::atomic::{AtomicUsize, Ordering},
        task::{Context, Waker},
        time::Duration,
    };
    use tokio::sync::oneshot;

    const URI: &str = "https://example.test/a.zip";

    fn key() -> ProbeKey {
        (URI.into(), PlainHttp::Allowed)
    }

    // Register the waiter before letting the spawned probe run on this thread.
    fn start<F: Future>(future: F) -> Pin<Box<F>> {
        let mut future = Box::pin(future);
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        future
    }

    async fn finish<F: Future>(future: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(3), future)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn shares_probe_not_verdict() {
        let probes = InFlightProbes::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let inspect = move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            async { Ok(100) }
        };
        let first = start(probes.run(key(), inspect.clone()));
        let second = start(probes.run(key(), inspect));
        let (first, second) = finish(async { tokio::join!(first, second) }).await;
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(first, (Ok(100), true));
        assert_eq!(second, first);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(check_size(Some(100), first.0), Ok(100));
        assert!(check_size(Some(200), second.0).is_err());
        assert!(probes.lock().is_empty());
    }

    #[tokio::test]
    async fn survives_first_waiter_drop() {
        let probes = InFlightProbes::default();
        let (started, running) = oneshot::channel();
        let (release, ready) = oneshot::channel();
        let first = start(probes.run(key(), |_, _| async move {
            started.send(()).unwrap();
            Ok(ready.await.unwrap())
        }));
        finish(running).await.unwrap();
        let second = start(probes.run(key(), |_, _| async { panic!("duplicate probe") }));
        drop(first);
        release.send(100).unwrap();
        assert_eq!(finish(second).await.unwrap(), (Ok(100), true));
        assert!(probes.lock().is_empty());
    }

    #[tokio::test]
    async fn cancels_last_waiter() {
        let probes = InFlightProbes::default();
        let (started, running) = oneshot::channel();
        let (lifetime, stopped) = oneshot::channel::<()>();
        let first = start(probes.run(key(), |_, _| async move {
            let _lifetime = lifetime;
            started.send(()).unwrap();
            std::future::pending().await
        }));
        finish(running).await.unwrap();
        drop(first);
        assert!(probes.lock().is_empty());

        let (release, ready) = oneshot::channel();
        let retry = start(probes.run(key(), |_, _| async move { Ok(ready.await.unwrap()) }));
        assert!(finish(stopped).await.is_err());
        assert_eq!(probes.lock().len(), 1);
        release.send(123).unwrap();
        assert_eq!(finish(retry).await.unwrap(), (Ok(123), true));
        assert!(probes.lock().is_empty());
    }

    #[tokio::test]
    async fn panic_cleans_up() {
        let probes = InFlightProbes::default();
        let failed = probes.run(key(), |_, _| async { panic!("probe panic") });
        assert!(
            finish(failed)
                .await
                .unwrap_err()
                .contains("Link probe task stopped")
        );
        assert!(probes.lock().is_empty());
    }

    #[tokio::test]
    async fn separates_http_policies() {
        let probes = InFlightProbes::default();
        let allowed = start(probes.run(key(), |_, policy| async move {
            assert_eq!(policy, PlainHttp::Allowed);
            Ok(100)
        }));
        let refused = start(
            probes.run((URI.into(), PlainHttp::Refused), |_, policy| async move {
                assert_eq!(policy, PlainHttp::Refused);
                Err(ResolveError::Insecure)
            }),
        );
        let (allowed, refused) = finish(async { tokio::join!(allowed, refused) }).await;
        assert_eq!(allowed.unwrap(), (Ok(100), true));
        assert_eq!(
            refused.unwrap(),
            (Err(ResolveError::Insecure.to_string()), false)
        );
        assert!(probes.lock().is_empty());
    }

    #[tokio::test]
    async fn retries_uncacheable_errors() {
        let (directory, database) = database();
        let database = Arc::new(database);
        let probes = InFlightProbes::default();
        let links = || vec![(URI.into(), Some(100))];
        for insecure in [false, true] {
            let inspect = move |_, _| async move {
                Err(if insecure {
                    ResolveError::Insecure
                } else {
                    ResolveError::Network("offline".into())
                })
            };
            let result = check_links_with(
                &probes,
                database.clone(),
                links(),
                PlainHttp::Refused,
                inspect,
            )
            .await
            .unwrap();
            assert!(result[URI].is_err());
            assert!(load_fresh(&database, &[URI.into()]).unwrap().is_empty());
        }
        let retry = check_links_with(
            &probes,
            database.clone(),
            links(),
            PlainHttp::Refused,
            |_, _| async { Ok(100) },
        )
        .await
        .unwrap();
        assert_eq!(retry[URI], Ok(100));
        assert_eq!(cached_size(&database, URI).unwrap(), Some(100));
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    fn database() -> (std::path::PathBuf, Database) {
        let directory = std::env::temp_dir().join(format!("legio-link-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let database = Database::open(&directory).unwrap();
        (directory, database)
    }

    #[test]
    fn transient_failures_are_not_cacheable() {
        use reqwest::StatusCode;
        let transient = [
            ResolveError::Network("offline".into()),
            ResolveError::RateLimited {
                message: "slow down".into(),
                retry_after: None,
            },
            ResolveError::Http(StatusCode::TOO_EARLY),
            ResolveError::Http(StatusCode::TOO_MANY_REQUESTS),
            ResolveError::Http(StatusCode::BAD_GATEWAY),
            ResolveError::Http(StatusCode::REQUEST_TIMEOUT),
        ];
        assert!(transient.iter().all(ResolveError::is_transient));
        let permanent = [
            ResolveError::Http(StatusCode::NOT_FOUND),
            ResolveError::Http(StatusCode::FORBIDDEN),
            ResolveError::Link("The download link returned a web page".into()),
        ];
        assert!(!permanent.iter().any(ResolveError::is_transient));
    }

    #[test]
    fn releases_keep_only_reachable_links_and_fall_back_to_their_size() {
        let release = |size_bytes, uris: &[&str]| ReleaseLinks {
            source_id: "source".into(),
            url: "https://example.test/a.zip".into(),
            version: "1".into(),
            size_bytes,
            uris: uris.iter().map(|uri| (*uri).to_owned()).collect(),
        };
        let results = LinkResults::from([
            ("https://a.test/1".to_owned(), Err("HTTP 404".to_owned())),
            ("https://a.test/2".to_owned(), Ok(20)),
            ("https://a.test/3".to_owned(), Ok(30)),
        ]);
        let all = [
            "https://a.test/1",
            "https://a.test/2",
            "https://a.test/3",
            "https://a.test/4",
        ];
        assert_eq!(
            release(None, &all).keep_reachable(&results),
            release(Some(20), &["https://a.test/2", "https://a.test/3"])
        );
        assert_eq!(
            release(Some(5), &all).keep_reachable(&results).size_bytes,
            Some(5)
        );
        assert_eq!(
            release(None, &["https://a.test/1"]).keep_reachable(&results),
            release(None, &[])
        );
    }

    #[test]
    fn freshness_expires_after_a_day_and_rejects_future_timestamps() {
        assert!(is_fresh(100, 100));
        assert!(is_fresh(100, 100 + TTL_SECONDS - 1));
        assert!(!is_fresh(100, 100 + TTL_SECONDS));
        assert!(!is_fresh(101, 100));
    }

    #[test]
    fn stores_successes_and_failures_for_reuse() {
        let (directory, database) = database();
        let mut results = LinkResults::new();
        results.insert("https://example.test/a.zip".into(), Ok(123));
        results.insert("https://example.test/b.zip".into(), Err("HTTP 404".into()));
        store(&database, &results).unwrap();
        let loaded = load_fresh(
            &database,
            &[
                "https://example.test/a.zip".into(),
                "https://example.test/b.zip".into(),
                "https://example.test/c.zip".into(),
            ],
        )
        .unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded["https://example.test/a.zip"], Ok(123));
        assert_eq!(loaded["https://example.test/b.zip"], Err("HTTP 404".into()));
        assert_eq!(
            cached_size(&database, "https://example.test/a.zip").unwrap(),
            Some(123)
        );
        assert_eq!(
            cached_size(&database, "https://example.test/b.zip").unwrap(),
            None
        );
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn native_cdn_links_with_a_size_skip_the_network() {
        let (directory, database) = database();
        let probes = InFlightProbes::default();
        let uri = "https://cdn.taxphobia.top/game.zip".to_owned();
        let results = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            check_links_with(
                &probes,
                Arc::new(database),
                vec![(uri.clone(), Some(10))],
                PlainHttp::Allowed,
                |_, _| async { panic!("native CDN link was probed") },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(results[&uri], Ok(10));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn rejects_pages_and_caches_the_outcome() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
        };
        let (directory, database) = database();
        let database = Arc::new(database);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let good = format!("{base}/good.zip");
        let page = format!("{base}/page.zip");
        // Exactly one request per link: the second check must be served from the cache.
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                let (kind, body): (&str, &[u8]) = if request.starts_with("GET /page") {
                    ("text/html", b"<html>landing page</html>")
                } else {
                    ("application/zip", b"PK\x03\x04abcdef")
                };
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).unwrap();
                socket.write_all(body).unwrap();
            }
        });
        let client = crate::download_resolver::client().unwrap();
        let probes = InFlightProbes::default();
        let links = vec![(good.clone(), None), (page.clone(), None)];
        let first = check_links_with(
            &probes,
            database.clone(),
            links.clone(),
            PlainHttp::Allowed,
            move |uri, policy| async move {
                crate::download_selection::inspect(&client, &uri, policy).await
            },
        )
        .await
        .unwrap();
        server.join().unwrap();
        assert_eq!(first[&good], Ok(10));
        assert!(first[&page].is_err());
        let second = check_links_with(&probes, database, links, PlainHttp::Allowed, |_, _| async {
            panic!("cached link was probed")
        })
        .await
        .unwrap();
        assert_eq!(second, first);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
