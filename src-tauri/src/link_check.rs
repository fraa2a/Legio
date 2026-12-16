use crate::database::{Database, database_error, now_seconds};
use crate::download_resolver::{PlainHttp, ResolveError};
use rusqlite::{OptionalExtension, params};
use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::Entry},
    future::Future,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};
use tokio::sync::watch;

const TTL_SECONDS: i64 = 24 * 60 * 60;
const NEGATIVE_TTL_SECONDS: i64 = 5 * 60;
const CONCURRENCY: usize = 4;

pub(crate) type LinkResults = BTreeMap<String, Result<u64, String>>;

type ProbeKey = (String, PlainHttp);
type ProbeResults = HashMap<ProbeKey, Result<u64, String>>;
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

fn is_fresh(checked_at: i64, current_time: i64, ttl: i64) -> bool {
    checked_at <= current_time && current_time.saturating_sub(checked_at) < ttl
}

// Older URL-only cache entries have no trustworthy policy and are ignored.
fn cache_key(uri: &str, policy: PlainHttp) -> String {
    let namespace = match policy {
        PlainHttp::Allowed => "http-allowed:",
        PlainHttp::Refused => "https-only:",
    };
    format!("{namespace}{uri}")
}

pub(crate) fn clear_failures(
    database: &Database,
    uris: Option<&HashSet<&str>>,
) -> Result<(), String> {
    database.with_connection(|connection| {
        if let Some(uris) = uris {
            let tx = connection.unchecked_transaction().map_err(database_error)?;
            {
                let mut delete = tx
                    .prepare("DELETE FROM link_checks WHERE url IN (?1, ?2) AND size_bytes IS NULL")
                    .map_err(database_error)?;
                for uri in uris {
                    delete
                        .execute([
                            cache_key(uri, PlainHttp::Allowed),
                            cache_key(uri, PlainHttp::Refused),
                        ])
                        .map_err(database_error)?;
                }
            }
            tx.commit().map_err(database_error)?;
        } else {
            connection
                .execute("DELETE FROM link_checks WHERE size_bytes IS NULL", [])
                .map_err(database_error)?;
        }
        Ok(())
    })
}

fn load_fresh(database: &Database, keys: &[ProbeKey]) -> Result<ProbeResults, String> {
    let current_time = now_seconds()?;
    database.with_connection(|connection| {
        let mut statement = connection
            .prepare("SELECT size_bytes, error, checked_at FROM link_checks WHERE url = ?1")
            .map_err(database_error)?;
        let mut found = ProbeResults::new();
        for (uri, policy) in keys {
            let row = statement
                .query_row([cache_key(uri, *policy)], |row| {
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
            let ttl = if size.is_some() {
                TTL_SECONDS
            } else {
                NEGATIVE_TTL_SECONDS
            };
            if !is_fresh(checked_at, current_time, ttl) {
                continue;
            }
            let result = match size.and_then(|size| u64::try_from(size).ok()) {
                Some(size) => Ok(size),
                None => Err(error.unwrap_or_else(|| "The download link is unavailable".into())),
            };
            found.insert((uri.clone(), *policy), result);
        }
        Ok(found)
    })
}

fn store(database: &Database, results: &ProbeResults) -> Result<(), String> {
    let current_time = now_seconds()?;
    database.with_connection(|connection| {
        for ((uri, policy), result) in results {
            let (size, error) = match result {
                Ok(size) => (i64::try_from(*size).ok(), None),
                Err(error) => (None, Some(error.as_str())),
            };
            connection
                .execute(
                    "INSERT INTO link_checks (url, size_bytes, error, checked_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(url) DO UPDATE SET size_bytes = ?2, error = ?3, checked_at = ?4",
                    params![cache_key(uri, *policy), size, error, current_time],
                )
                .map_err(database_error)?;
        }
        Ok(())
    })
}

pub(crate) fn cached_size(
    database: &Database,
    uri: &str,
    policy: PlainHttp,
) -> Result<Option<u64>, String> {
    let key = (uri.to_owned(), policy);
    Ok(load_fresh(database, std::slice::from_ref(&key))?
        .remove(&key)
        .and_then(Result::ok))
}

/// Availability of an individual cached release.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseLinks {
    source_id: String,
    release_id: Option<String>,
    url: String,
    version: String,
    size_bytes: Option<u64>,
    uris: Vec<String>,
    errors: Vec<String>,
}

impl ReleaseLinks {
    fn keep_reachable(mut self, results: &ProbeResults, policy: PlainHttp) -> Self {
        let expected = self.size_bytes;
        let mut first_size = None;
        self.uris.retain(|uri| {
            let checked = if !permits_link(uri, policy) {
                Err(ResolveError::Insecure.to_string())
            } else if let (true, Some(size)) =
                (crate::download_selection::native_cdn(uri), expected)
            {
                Ok(size)
            } else {
                check_size(
                    expected,
                    results
                        .get(&(uri.clone(), policy))
                        .cloned()
                        .unwrap_or_else(|| Err("The download link could not be checked".into())),
                )
            };
            match checked {
                Ok(size) => {
                    first_size.get_or_insert(size);
                    true
                }
                Err(error) => {
                    if !self.errors.contains(&error) {
                        self.errors.push(error);
                    }
                    false
                }
            }
        });
        self.size_bytes = expected.or(first_size);
        self
    }
}

fn permits_link(uri: &str, policy: PlainHttp) -> bool {
    policy == PlainHttp::Allowed
        || reqwest::Url::parse(uri).is_ok_and(|url| url.scheme() == "https")
}

/// Reachable download links of every cached release of a game.
pub(crate) async fn check_game(
    app: tauri::AppHandle,
    steam_app_id: u32,
    force: bool,
    progress: tauri::ipc::Channel<Vec<ReleaseLinks>>,
) -> Result<Vec<ReleaseLinks>, String> {
    use tauri::Manager;
    let database = app
        .state::<crate::database::DatabaseState>()
        .shared_database()?;
    let read_database = database.clone();
    let (links, releases) = tauri::async_runtime::spawn_blocking(move || {
        let mut links = Vec::new();
        let mut seen = HashSet::new();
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
                for uri in &uris {
                    if permits_link(uri, policy)
                        && !(crate::download_selection::native_cdn(uri)
                            && entry.download.size_bytes.is_some())
                    {
                        // A shared URL can require two checks under different HTTP policies.
                        let key = (uri.clone(), policy);
                        if seen.insert(key.clone()) {
                            links.push((key, None));
                        }
                    }
                }
                releases.push((
                    ReleaseLinks {
                        source_id: row.id.clone(),
                        release_id: entry.id.clone(),
                        url: entry.download.url.clone(),
                        version: entry.release.version.clone(),
                        size_bytes: entry.download.size_bytes,
                        uris,
                        errors: Vec::new(),
                    },
                    policy,
                ));
            }
        }
        Ok::<_, String>((links, releases))
    })
    .await
    .map_err(|error| format!("Source cache task failed: {error}"))??;
    let client = crate::download_resolver::client()?;
    let mut by_uri = HashMap::<(&str, PlainHttp), Vec<usize>>::new();
    for (index, (release, policy)) in releases.iter().enumerate() {
        for uri in &release.uris {
            by_uri.entry((uri, *policy)).or_default().push(index);
        }
    }
    let mut available = vec![false; releases.len()];
    let results = check_links_with(
        &IN_FLIGHT,
        database,
        links,
        force,
        |uri, results| {
            let mut delta = Vec::new();
            let mut consider = |index: usize| {
                if available[index] {
                    return;
                }
                let (release, policy) = &releases[index];
                let mut release = release.clone().keep_reachable(results, *policy);
                if !release.uris.is_empty() {
                    release.errors.clear();
                    delta.push(release);
                    available[index] = true;
                }
            };
            if let Some(key) = uri {
                if results.get(key).is_some_and(Result::is_ok) {
                    for &index in by_uri.get(&(key.0.as_str(), key.1)).into_iter().flatten() {
                        consider(index);
                    }
                }
            } else {
                (0..releases.len()).for_each(&mut consider);
            }
            if !delta.is_empty()
                && let Err(error) = progress.send(delta)
            {
                crate::application_log::failure("publish_link_check_progress", error);
            }
        },
        move |uri, policy| {
            let client = client.clone();
            async move { crate::download_selection::inspect(&client, &uri, policy).await }
        },
    )
    .await?;
    Ok(releases
        .into_iter()
        .map(|(release, policy)| release.keep_reachable(&results, policy))
        .collect())
}

#[cfg(test)]
pub(crate) fn store_for_test(database: &Database, uri: &str, size: u64) {
    store(
        database,
        &ProbeResults::from([((uri.to_owned(), PlainHttp::Refused), Ok(size))]),
    )
    .unwrap();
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

/// Successes are cached for a day and failures for five minutes. Transient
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
        links
            .into_iter()
            .map(|(uri, size)| ((uri, plain_http), size))
            .collect(),
        false,
        |_, _| {},
        move |uri, policy| {
            let client = client.clone();
            async move { crate::download_selection::inspect(&client, &uri, policy).await }
        },
    )
    .await
    .map(|results| {
        results
            .into_iter()
            .map(|((uri, _), result)| (uri, result))
            .collect()
    })
}

async fn check_links_with<F>(
    probes: &InFlightProbes,
    database: Arc<Database>,
    links: Vec<(ProbeKey, Option<u64>)>,
    force: bool,
    mut report: impl FnMut(Option<&ProbeKey>, &ProbeResults),
    inspect: impl FnOnce(String, PlainHttp) -> F + Clone + Send + 'static,
) -> Result<ProbeResults, String>
where
    F: Future<Output = Result<u64, ResolveError>> + Send + 'static,
{
    let keys: Vec<_> = links.iter().map(|(key, _)| key.clone()).collect();
    let read_database = database.clone();
    let cached = tauri::async_runtime::spawn_blocking(move || {
        if force {
            read_database.with_connection(|connection| {
                let mut statement = connection
                    .prepare("DELETE FROM link_checks WHERE url = ?1")
                    .map_err(database_error)?;
                for (uri, policy) in &keys {
                    statement
                        .execute([cache_key(uri, *policy)])
                        .map_err(database_error)?;
                }
                Ok(ProbeResults::new())
            })
        } else {
            load_fresh(&read_database, &keys)
        }
    })
    .await
    .map_err(|error| format!("Link cache task failed: {error}"))??;
    let mut results = ProbeResults::new();
    let mut fresh = ProbeResults::new();
    let mut pending = Vec::new();
    for (key, expected) in links {
        let (uri, policy) = &key;
        if !permits_link(uri, *policy) {
            results.insert(key, Err(ResolveError::Insecure.to_string()));
        } else if let (true, Some(size)) = (crate::download_selection::native_cdn(uri), expected) {
            results.insert(key, Ok(size));
        } else if let Some(result) = cached.get(&key) {
            results.insert(key, check_size(expected, result.clone()));
        } else {
            pending.push((key, expected));
        }
    }
    report(None, &results);
    let mut pending = pending.into_iter();
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        while tasks.len() < CONCURRENCY {
            let Some((key, expected)) = pending.next() else {
                break;
            };
            let probes = probes.clone();
            let inspect = inspect.clone();
            tasks.spawn(async move {
                let outcome = probes.run(key.clone(), inspect).await?;
                Ok::<_, String>((key, expected, outcome))
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        let (key, expected, (result, cacheable)) =
            joined.map_err(|error| format!("Link check task failed: {error}"))??;
        if cacheable {
            fresh.insert(key.clone(), result.clone());
        }
        results.insert(key.clone(), check_size(expected, result));
        report(Some(&key), &results);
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
            release_id: None,
            errors: Vec::new(),
            url: "https://example.test/a.zip".into(),
            version: "1".into(),
            size_bytes,
            uris: uris.iter().map(|uri| (*uri).to_owned()).collect(),
        };
        let results = ProbeResults::from([
            (
                ("https://a.test/1".into(), PlainHttp::Refused),
                Err("HTTP 404".into()),
            ),
            (("https://a.test/2".into(), PlainHttp::Refused), Ok(20)),
            (("https://a.test/3".into(), PlainHttp::Refused), Ok(30)),
        ]);
        let all = [
            "https://a.test/1",
            "https://a.test/2",
            "https://a.test/3",
            "https://a.test/4",
        ];
        let available = release(None, &all).keep_reachable(&results, PlainHttp::Refused);
        assert_eq!(available.uris, vec!["https://a.test/2", "https://a.test/3"]);
        assert_eq!(available.size_bytes, Some(20));
        assert_eq!(available.errors.len(), 2);

        let other_release = release(Some(30), &all).keep_reachable(&results, PlainHttp::Refused);
        assert_eq!(other_release.uris, vec!["https://a.test/3"]);
        assert_eq!(other_release.size_bytes, Some(30));
    }

    #[test]
    fn freshness_expires_after_a_day_and_rejects_future_timestamps() {
        assert!(is_fresh(100, 100, TTL_SECONDS));
        assert!(is_fresh(100, 100 + TTL_SECONDS - 1, TTL_SECONDS));
        assert!(!is_fresh(100, 100 + TTL_SECONDS, TTL_SECONDS));
        assert!(!is_fresh(101, 100, TTL_SECONDS));
    }

    #[test]
    fn caches_each_http_policy_separately_and_clears_only_selected_failures() {
        let (directory, database) = database();
        let uri = "https://example.test/a.zip";
        let other_uri = "https://example.test/b.zip";
        let allowed = (uri.into(), PlainHttp::Allowed);
        let refused = (uri.into(), PlainHttp::Refused);
        let other = (other_uri.into(), PlainHttp::Refused);
        let results = ProbeResults::from([
            (allowed.clone(), Ok(123)),
            (refused.clone(), Err("HTTP 404".into())),
            (other.clone(), Err("HTTP 403".into())),
        ]);
        store(&database, &results).unwrap();
        let keys = [allowed.clone(), refused.clone(), other.clone()];
        assert_eq!(load_fresh(&database, &keys).unwrap(), results);
        assert_eq!(
            cached_size(&database, uri, PlainHttp::Allowed).unwrap(),
            Some(123)
        );
        assert_eq!(
            cached_size(&database, uri, PlainHttp::Refused).unwrap(),
            None
        );

        clear_failures(&database, Some(&HashSet::from([uri]))).unwrap();
        let loaded = load_fresh(&database, &keys).unwrap();
        assert_eq!(loaded.get(&allowed), Some(&Ok(123)));
        assert!(!loaded.contains_key(&refused));
        assert_eq!(loaded.get(&other), results.get(&other));
        clear_failures(&database, None).unwrap();
        assert_eq!(load_fresh(&database, &keys).unwrap().len(), 1);
        assert!(!is_fresh(
            100,
            100 + NEGATIVE_TTL_SECONDS,
            NEGATIVE_TTL_SECONDS
        ));
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn https_probes_preserve_the_release_policy() {
        let (directory, database) = database();
        let database = Arc::new(database);
        let uri = "https://example.test/a.zip".to_owned();
        let allowed = (uri.clone(), PlainHttp::Allowed);
        let refused = (uri, PlainHttp::Refused);
        let probes = InFlightProbes::default();
        let checked = check_links_with(
            &probes,
            database.clone(),
            vec![(allowed.clone(), None), (refused.clone(), None)],
            false,
            |_, _| {},
            |_, policy| async move {
                match policy {
                    PlainHttp::Allowed => Ok(123),
                    PlainHttp::Refused => Err(ResolveError::Insecure),
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(checked[&allowed], Ok(123));
        assert!(checked[&refused].is_err());
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn native_cdn_links_with_a_size_skip_the_network() {
        let (directory, database) = database();
        let client = crate::download_resolver::client().unwrap();
        let uri = "https://cdn.taxphobia.top/game.zip".to_owned();
        let results = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            check_links(
                Arc::new(database),
                &client,
                vec![(uri.clone(), Some(10))],
                PlainHttp::Allowed,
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
        let links = vec![(good.clone(), None), (page.clone(), None)];
        let first = check_links(database.clone(), &client, links.clone(), PlainHttp::Allowed)
            .await
            .unwrap();
        server.join().unwrap();
        assert_eq!(first[&good], Ok(10));
        assert!(first[&page].is_err());
        let second = check_links(database, &client, links, PlainHttp::Allowed)
            .await
            .unwrap();
        assert_eq!(second, first);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
