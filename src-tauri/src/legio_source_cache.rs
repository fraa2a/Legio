use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use crate::source_catalog::{self, SourceCatalog, SourceFormat};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{Emitter, Manager, Runtime};

use crate::{
    database::{Database, DatabaseState, now_seconds},
    identification_control::IdentificationControl,
    legio_source::{self, Manifest},
    network::{NetworkState, SourceFetch, SourceValidators},
};

const STALE_SECONDS: i64 = 24 * 60 * 60;
const MAX_SOURCES: i64 = 16;
const NO_SOURCE_REVISION: &str = "none";
/// Bump when parsing a fetched source changes, so saved validators cannot keep an older parse.
const SOURCE_PARSER: u32 = 1;

/// HTTP validators of the cached catalog, valid only for `url` and the current parser.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredValidators {
    url: String,
    parser: u32,
    #[serde(flatten)]
    validators: SourceValidators,
}

/// Serializes refreshes of every source. The counter of finished ones lets a call that
/// waited for a running refresh reuse its result instead of fetching everything again.
static FULL_REFRESH: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));
static FULL_REFRESHES: AtomicU64 = AtomicU64::new(0);
/// Whether the last finished refresh of every source looked up titles without a match again.
static FULL_REFRESH_RETRIED: AtomicBool = AtomicBool::new(false);
/// One lock per source ID, held from reading its cached copy to saving the new one.
static SOURCE_REFRESHES: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Mutex::default);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledSource {
    pub id: String,
    pub url: String,
    pub is_local: bool,
    pub cached_at: i64,
    pub stale: bool,
    pub warning: Option<String>,
    pub game_count: usize,
    pub support_game_updates: bool,
    pub name: String,
    pub format: SourceFormat,
    pub diagnostics: crate::hydra_source::ImportDiagnostics,
    pub unidentified_titles: Vec<String>,
    pub manual_titles: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSnapshot {
    pub manifest: Option<Arc<Manifest>>,
    pub content_revision: String,
    pub availability_revision: String,
    pub cached_at: Option<i64>,
    pub stale: bool,
    pub warning: Option<String>,
    pub sources: Vec<InstalledSource>,
}

#[derive(Clone)]
pub(crate) struct CachedSource {
    pub manifest: Arc<Manifest>,
    pub(crate) content_revision: String,
    pub(crate) availability_revision: String,
    pub fetched_at: i64,
    pub warning: Option<String>,
    pub(crate) rows: Arc<Vec<SourceRow>>,
}

#[derive(Clone)]
pub(crate) struct SourceRow {
    pub id: String,
    pub url: String,
    pub manifest: Arc<Manifest>,
    pub catalog: Arc<SourceCatalog>,
    manual_titles: Vec<String>,
    pub fetched_at: i64,
    pub warning: Option<String>,
    validators: Option<SourceValidators>,
}

fn rows(database: &Database) -> Result<Vec<SourceRow>, String> {
    read_rows(database, None)
}

/// Loads the source `only`, or every source.
fn read_rows(database: &Database, only: Option<&str>) -> Result<Vec<SourceRow>, String> {
    let stored = database.with_connection(|connection| {
        let mut statement = connection
            .prepare(
                "SELECT id,url,manifest,fetched_at,warning,http_validators FROM download_sources WHERE ?1 IS NULL OR id = ?1 ORDER BY rowid",
            )
            .map_err(db_error)?;
        statement
            .query_map([only], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)
    })?;
    let mut overrides = database.with_connection(|connection| {
        let mut statement = connection
            .prepare("SELECT source_id, title, steam_app_id FROM source_title_overrides WHERE ?1 IS NULL OR source_id = ?1")
            .map_err(db_error)?;
        let mut overrides = HashMap::<String, HashMap<String, u32>>::new();
        let rows = statement
            .query_map([only], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u32>(2)?,
                ))
            })
            .map_err(db_error)?;
        for row in rows {
            let (id, title, app_id) = row.map_err(db_error)?;
            overrides.entry(id).or_default().insert(title, app_id);
        }
        Ok(overrides)
    })?;
    stored
        .into_iter()
        .map(|(id, url, bytes, fetched_at, warning, validators)| {
            let (catalog, warning, intact) = match source_catalog::decode_cache(&bytes) {
                Ok(catalog) => (catalog, warning, true),
                Err(error) => {
                    let warning = format!("Cached source is invalid: {error}");
                    // Keep the source visible so it can still be refreshed or removed.
                    let catalog = SourceCatalog::native(Manifest {
                        schema_version: 2,
                        name: None,
                        support_game_updates: false,
                        generated_at: String::new(),
                        verified: Vec::new(),
                        unverified: Vec::new(),
                    });
                    (catalog, Some(warning), false)
                }
            };
            // Validators only skip a download while the catalog they describe is cached intact.
            let validators = validators
                .filter(|_| intact)
                .and_then(|text| serde_json::from_str::<StoredValidators>(&text).ok())
                .filter(|stored| stored.url == url && stored.parser == SOURCE_PARSER)
                .map(|stored| stored.validators);
            let (catalog, manual_titles) = match overrides.remove(&id) {
                Some(overrides) => {
                    let mut titles: Vec<_> = overrides.keys().cloned().collect();
                    titles.sort();
                    (catalog.apply_overrides(overrides), titles)
                }
                None => (catalog, Vec::new()),
            };
            Ok(SourceRow {
                id,
                url,
                manifest: Arc::new(catalog.manifest.clone()),
                catalog: Arc::new(catalog),
                manual_titles,
                fetched_at,
                warning,
                validators,
            })
        })
        .collect()
}

fn content_revision(manifest: &Manifest) -> Result<String, String> {
    let mut hash = Sha256::new();
    let mut bytes = Vec::new();
    // Merge orders the entries; list lengths distinguish the two trust groups.
    for entries in [&manifest.verified, &manifest.unverified] {
        hash.update((entries.len() as u64).to_le_bytes());
        for entry in entries {
            bytes.clear();
            serde_json::to_writer(&mut bytes, entry)
                .map_err(|error| format!("Could not encode source revision: {error}"))?;
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(&bytes);
        }
    }
    Ok(crate::sha256::hex(&hash.finalize()))
}

fn availability_revision(manifest: &Manifest) -> String {
    // Verified releases take precedence in the catalog, regardless of other releases.
    let availability: BTreeMap<_, _> = manifest
        .unverified
        .iter()
        .map(|entry| (entry.steam_app_id, false))
        .chain(
            manifest
                .verified
                .iter()
                .map(|entry| (entry.steam_app_id, true)),
        )
        .collect();
    let mut hash = Sha256::new();
    for (app_id, verified) in availability {
        hash.update(app_id.to_le_bytes());
        hash.update([u8::from(verified)]);
    }
    crate::sha256::hex(&hash.finalize())
}

fn merge(rows: &[SourceRow]) -> Result<Option<CachedSource>, String> {
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let mut entries = BTreeMap::new();
    let mut conflicts = false;
    for row in rows {
        for (verified, list) in [
            (true, &row.manifest.verified),
            (false, &row.manifest.unverified),
        ] {
            for entry in list {
                let key = (
                    entry.steam_app_id,
                    row.id.as_str(),
                    entry.id.as_deref(),
                    entry
                        .id
                        .is_none()
                        .then_some((entry.download.url.as_str(), entry.release.version.as_str())),
                );
                let saved = entries
                    .entry(key)
                    .or_insert(Some((verified, entry, row.id.as_str())));
                if saved
                    .is_some_and(|(old_verified, old, _)| old != entry || old_verified != verified)
                {
                    *saved = None;
                    conflicts = true;
                }
            }
        }
    }
    let mut manifest = Manifest {
        schema_version: 2,
        name: None,
        support_game_updates: false,
        generated_at: first.manifest.generated_at.clone(),
        verified: Vec::new(),
        unverified: Vec::new(),
    };
    for (verified, entry, source_id) in entries.into_values().flatten() {
        let mut entry = entry.clone();
        entry.source_id = Some(source_id.to_owned());
        if verified {
            manifest.verified.push(entry);
        } else {
            manifest.unverified.push(entry);
        }
    }
    Ok(Some(CachedSource {
        rows: Arc::new(rows.to_vec()),
        content_revision: content_revision(&manifest)?,
        availability_revision: availability_revision(&manifest),
        manifest: Arc::new(manifest),
        fetched_at: rows
            .iter()
            .fold(first.fetched_at, |oldest, row| oldest.min(row.fetched_at)),
        warning: if conflicts {
            Some("Conflicting releases were omitted. Review the installed sources.".to_owned())
        } else if rows.iter().any(|row| row.warning.is_some()) {
            Some(
                "Some sources could not be refreshed. Their cached releases are still available."
                    .to_owned(),
            )
        } else {
            None
        },
    }))
}

pub(crate) fn cached(database: &Database) -> Result<Option<CachedSource>, String> {
    let mut cache = database
        .source_cache
        .lock()
        .map_err(|_| "Source cache is unavailable".to_owned())?;
    if cache.is_none() {
        *cache = merge(&rows(database)?)?;
    }
    Ok(cache.clone())
}

pub(crate) fn cached_rows(database: &Database) -> Result<Arc<Vec<SourceRow>>, String> {
    Ok(cached(database)?
        .map(|cache| cache.rows)
        .unwrap_or_default())
}

fn snapshot(database: &Database, current_time: i64) -> Result<SourceSnapshot, String> {
    let cache = cached(database)?;
    let sources: Vec<_> = cache
        .iter()
        .flat_map(|cache| cache.rows.iter())
        .map(|row| InstalledSource {
            id: row.id.clone(),
            url: row.url.clone(),
            is_local: row.url.starts_with("file:"),
            cached_at: row.fetched_at,
            stale: row.warning.is_some() || is_stale(row.fetched_at, current_time),
            warning: row.warning.clone(),
            game_count: row
                .manifest
                .verified
                .iter()
                .chain(&row.manifest.unverified)
                .map(|entry| entry.steam_app_id)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            support_game_updates: row.manifest.support_game_updates,
            name: row.catalog.name.clone().unwrap_or_else(|| {
                crate::local_source::display_name(&row.url)
                    .or_else(|| {
                        reqwest::Url::parse(&row.url)
                            .ok()
                            .and_then(|url| url.host_str().map(str::to_owned))
                    })
                    .unwrap_or_else(|| "Source".into())
            }),
            format: row.catalog.format,
            diagnostics: row.catalog.diagnostics.clone(),
            unidentified_titles: row.catalog.unidentified_titles(&row.manual_titles, 30),
            manual_titles: row.manual_titles.clone(),
        })
        .collect();
    let warning = cache.as_ref().and_then(|cache| cache.warning.clone());
    Ok(SourceSnapshot {
        manifest: cache.as_ref().map(|cache| cache.manifest.clone()),
        content_revision: cache.as_ref().map_or_else(
            || NO_SOURCE_REVISION.to_owned(),
            |cache| cache.content_revision.clone(),
        ),
        availability_revision: cache.as_ref().map_or_else(
            || NO_SOURCE_REVISION.to_owned(),
            |cache| cache.availability_revision.clone(),
        ),
        cached_at: cache.as_ref().map(|cache| cache.fetched_at),
        stale: warning.is_some() || sources.iter().any(|source| source.stale),
        warning,
        sources,
    })
}

#[cfg(test)]
fn encode(manifest: &Manifest) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec(manifest)
        .map_err(|error| format!("Could not encode source: {error}"))?;
    if bytes.len() > legio_source::MAX_MANIFEST_BYTES {
        return Err("Source exceeds the size limit".to_owned());
    }
    Ok(bytes)
}

#[cfg(test)]
fn insert(
    database: &Database,
    url: &str,
    manifest: Manifest,
    fetched_at: i64,
) -> Result<(), String> {
    insert_catalog(database, url, SourceCatalog::native(manifest), fetched_at)
}

fn insert_catalog(
    database: &Database,
    url: &str,
    catalog: SourceCatalog,
    fetched_at: i64,
) -> Result<(), String> {
    let bytes = source_catalog::encode_cache(&catalog)?;
    let mut cache = database
        .source_cache
        .lock()
        .map_err(|_| "Source cache is unavailable".to_owned())?;
    database.with_connection(|connection| {
        let exists: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM download_sources WHERE url = ?1)", [url], |row| row.get(0)).map_err(db_error)?;
        if exists { return Ok(()); }
        let count: i64 = connection.query_row("SELECT COUNT(*) FROM download_sources", [], |row| row.get(0)).map_err(db_error)?;
        if count >= MAX_SOURCES { return Err(format!("You can install up to {MAX_SOURCES} sources")); }
        connection.execute("INSERT INTO download_sources (id, url, manifest, fetched_at, url_sha256) VALUES (?1, ?2, ?3, ?4, ?5)", rusqlite::params![uuid::Uuid::new_v4().to_string(), url, bytes, fetched_at, crate::game_library::source_hash(url)?]).map_err(db_error)?;
        Ok(())
    })?;
    *cache = None;
    database.with_connection(|connection| {
        connection.execute("UPDATE game_source_installs SET source_id = (SELECT id FROM download_sources s WHERE s.url_sha256 = game_source_installs.source_sha256), accepted_unverified = 0 WHERE NOT EXISTS(SELECT 1 FROM download_sources s WHERE s.id = game_source_installs.source_id) AND source_sha256 IN (SELECT url_sha256 FROM download_sources)", []).map_err(db_error)?;
        Ok(())
    })
}

#[cfg(test)]
fn update(
    database: &Database,
    id: &str,
    fetched: Result<Manifest, String>,
    current_time: i64,
) -> Result<(), String> {
    update_catalog(
        database,
        id,
        fetched.map(|manifest| (SourceCatalog::native(manifest), None)),
        current_time,
    )
}

/// Saves a fetched catalog with the validators of its response, or the fetch error.
fn update_catalog(
    database: &Database,
    id: &str,
    fetched: Result<(SourceCatalog, Option<String>), String>,
    current_time: i64,
) -> Result<(), String> {
    let mut cache = database
        .source_cache
        .lock()
        .map_err(|_| "Source cache is unavailable".to_owned())?;
    database.with_connection(|connection| {
        match fetched {
            Ok((manifest, validators)) => {
                connection.execute("UPDATE download_sources SET manifest = ?1, fetched_at = ?2, warning = NULL, http_validators = ?4 WHERE id = ?3", rusqlite::params![source_catalog::encode_cache(&manifest)?, current_time, id, validators]).map_err(db_error)?;
            }
            Err(error) => {
                connection.execute("UPDATE download_sources SET warning = ?1 WHERE id = ?2", rusqlite::params![error, id]).map_err(db_error)?;
            }
        }
        Ok(())
    })?;
    *cache = None;
    Ok(())
}

fn remove(database: &Database, id: &str) -> Result<(), String> {
    let mut cache = database
        .source_cache
        .lock()
        .map_err(|_| "Source cache is unavailable".to_owned())?;
    database.with_connection(|connection| {
        connection
            .execute("DELETE FROM download_sources WHERE id = ?1", [id])
            .map(|_| ())
            .map_err(db_error)
    })?;
    *cache = None;
    Ok(())
}

fn db_error(error: rusqlite::Error) -> String {
    format!("Could not access installed sources: {error}")
}

pub(crate) fn is_stale(fetched_at: i64, current_time: i64) -> bool {
    fetched_at > current_time || current_time.saturating_sub(fetched_at) >= STALE_SECONDS
}

pub async fn cached_source<R: Runtime>(app: tauri::AppHandle<R>) -> Result<SourceSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        snapshot(app.state::<DatabaseState>().database()?, now_seconds()?)
    })
    .await
    .map_err(|error| format!("Source cache task failed: {error}"))?
}

fn parse_fetched_catalog(bytes: &[u8], database: &Database) -> Result<SourceCatalog, String> {
    source_catalog::parse_source_with_games(bytes, || {
        database.with_connection(|connection| {
            let mut statement = connection
                .prepare("SELECT steam_app_id, name FROM catalog_games")
                .map_err(db_error)?;
            statement
                .query_map([], |row| {
                    Ok((row.get::<_, u32>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(db_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_error)
        })
    })
}

/// The previous catalog with the validators of the response that confirmed it.
struct Previous<'a> {
    catalog: &'a SourceCatalog,
    validators: Option<&'a SourceValidators>,
}

/// Fetches and parses a source, then looks up its unidentified Hydra titles. Titles
/// that had no match are skipped unless `retry_misses`. Returns the catalog and the
/// encoded validators to save with it.
async fn fetch_catalog(
    app: &tauri::AppHandle,
    network: &NetworkState,
    database: Arc<Database>,
    url: &str,
    previous: Option<Previous<'_>>,
    retry_misses: bool,
) -> Result<(SourceCatalog, Option<String>), String> {
    let (fetched, validators) = if url.starts_with("file:") {
        let url = url.to_owned();
        let bytes = tauri::async_runtime::spawn_blocking(move || crate::local_source::read(&url))
            .await
            .map_err(|error| format!("Local source task failed: {error}"))??;
        (Some(bytes), None)
    } else {
        let sent = previous.as_ref().and_then(|previous| previous.validators);
        match network
            .legio_source(url, sent)
            .await
            .map_err(|error| format!("Could not fetch source: {error}"))?
        {
            SourceFetch::Modified { bytes, validators } => (Some(bytes), Some(validators)),
            SourceFetch::NotModified => (None, sent.cloned()),
        }
    };
    let validators = validators
        .filter(|validators| validators.etag.is_some() || validators.last_modified.is_some())
        .map(|validators| {
            serde_json::to_string(&StoredValidators {
                url: url.to_owned(),
                parser: SOURCE_PARSER,
                validators,
            })
            .map_err(|error| error.to_string())
        })
        .transpose()?;
    let mut catalog = match fetched {
        Some(bytes) => {
            tauri::async_runtime::spawn_blocking(move || parse_fetched_catalog(&bytes, &database))
                .await
                .map_err(|error| error.to_string())??
        }
        // Unchanged: the cached catalog is reused, and its titles still pending are looked up.
        None => {
            let mut catalog = previous
                .as_ref()
                .ok_or("The source answered unchanged without a cached copy")?
                .catalog
                .clone();
            if let Some(raw) = &catalog.raw_hydra {
                catalog.diagnostics.reasons = raw.diagnostics.reasons.clone();
            }
            catalog
        }
    };
    let Some(raw) = catalog.raw_hydra.take() else {
        return Ok((catalog, validators));
    };
    let previous = previous.map(|previous| previous.catalog);
    let mut matches = previous
        .map(|source| source.matches.clone())
        .unwrap_or_default();
    matches.extend(catalog.matches);
    let mut misses = match previous {
        Some(source) if !retry_misses => source.misses.clone(),
        _ => HashSet::new(),
    };
    let mut pending = std::collections::VecDeque::new();
    let mut seen = HashSet::new();
    for entry in &raw.downloads {
        if matches.contains_key(&entry.title)
            || !entry
                .uris
                .iter()
                .any(|uri| crate::download_selection::supported(uri))
        {
            continue;
        }
        let title = crate::source_matching::normalized_title(&entry.title);
        if !misses.contains(&title) && seen.insert(title.clone()) {
            pending.push_back(title);
        }
    }
    let operation_id = uuid::Uuid::new_v4().to_string();
    let control = app.state::<IdentificationControl>();
    let mut session = control.begin(&operation_id)?;
    let total = pending.len();
    let mut processed = 0;
    let mut tasks = tokio::task::JoinSet::new();
    let mut lookup_matches = std::collections::HashMap::new();
    let mut lookup_failures = Vec::new();
    let mut consecutive_failures = 0;
    let mut stopped = false;
    if total > 0 {
        emit_progress(app, &operation_id, processed, total)?;
    }
    loop {
        while tasks.len() < crate::network::SOURCE_LOOKUP_CONCURRENCY {
            let Some(title) = pending.pop_front() else {
                break;
            };
            let network = network.clone();
            tasks.spawn(async move {
                let lookup = crate::network::NetworkState::retry_source_lookup(|| {
                    crate::catalog::lookup_source_title(&network, &title)
                })
                .await;
                let result = match lookup {
                    Ok(games) => {
                        let matching_title = title.clone();
                        tokio::task::spawn_blocking(move || {
                            crate::source_matching::match_title(&matching_title, &games)
                        })
                        .await
                        .map_err(|error| format!("Title matcher failed: {error}"))
                        .and_then(|result| result)
                    }
                    Err(error) => Err(error),
                };
                (title, result)
            });
        }
        let joined = tokio::select! {
            result = tasks.join_next() => result,
            () = session.stopped() => {
                tasks.abort_all();
                stopped = true;
                break;
            }
        };
        let Some(result) = joined else {
            break;
        };
        let (title, result) = result.map_err(|error| format!("Title lookup failed: {error}"))?;
        match result {
            Ok(crate::source_matching::MatchResult::Matched(id)) => {
                consecutive_failures = 0;
                lookup_matches.insert(title, id);
            }
            Ok(_) => {
                consecutive_failures = 0;
                misses.insert(title);
            }
            Err(error) => {
                consecutive_failures += 1;
                if lookup_failures.len() < 10 {
                    lookup_failures.push(error);
                }
            }
        }
        if consecutive_failures >= 3 {
            tasks.abort_all();
            lookup_failures.push("Further title lookups were stopped after repeated catalog failures. Refresh this source to retry.".into());
            break;
        }
        processed += 1;
        emit_progress(app, &operation_id, processed, total)?;
    }
    if stopped {
        crate::application_log::state_change(
            "source_identification",
            "Game identification was stopped by the user",
        );
        lookup_failures.push(
            "Game identification was stopped. Refresh this source to identify the remaining titles."
                .into(),
        );
    }
    let mut present = HashSet::new();
    for entry in &raw.downloads {
        let normalized = crate::source_matching::normalized_title(&entry.title);
        if let Some(id) = lookup_matches.get(&normalized) {
            matches.insert(entry.title.clone(), *id);
        }
        present.insert(normalized);
    }
    misses.retain(|title| present.contains(title));
    let mut result = source_catalog::from_hydra(raw, &[], matches);
    result.misses = misses;
    result.diagnostics.reasons = catalog.diagnostics.reasons;
    result.diagnostics.reasons.extend(lookup_failures);
    Ok((result, validators))
}

fn emit_progress(
    app: &tauri::AppHandle,
    operation_id: &str,
    processed: usize,
    total: usize,
) -> Result<(), String> {
    app.emit(
        "source-import-progress",
        serde_json::json!({"operationId":operation_id,"processed":processed,"total":total}),
    )
    .map_err(|error| error.to_string())
}

pub async fn add_source(
    app: tauri::AppHandle,
    network: &NetworkState,
    url: String,
) -> Result<SourceSnapshot, String> {
    let url = legio_source::validate_manifest_url(url.trim())
        .map_err(|error| error.to_string())?
        .to_string();
    install_source(app, network, url).await
}

pub async fn add_local_source(
    app: tauri::AppHandle,
    network: &NetworkState,
    path: String,
) -> Result<SourceSnapshot, String> {
    let url = tauri::async_runtime::spawn_blocking(move || crate::local_source::location(&path))
        .await
        .map_err(|error| format!("Local source task failed: {error}"))??;
    install_source(app, network, url).await
}

async fn install_source(
    app: tauri::AppHandle,
    network: &NetworkState,
    url: String,
) -> Result<SourceSnapshot, String> {
    let database = app.state::<DatabaseState>().shared_database()?;
    let check_database = database.clone();
    let check_url = url.clone();
    let exists = tauri::async_runtime::spawn_blocking(move || {
        check_database.with_connection(|connection| {
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM download_sources WHERE url = ?1)",
                    [check_url],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(db_error)
        })
    })
    .await
    .map_err(|error| format!("Source lookup task failed: {error}"))??;
    if exists {
        return cached_source(app).await;
    }
    let (manifest, _) = fetch_catalog(&app, network, database.clone(), &url, None, true).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let current_time = now_seconds()?;
        insert_catalog(&database, &url, manifest, current_time)?;
        snapshot(&database, current_time)
    })
    .await
    .map_err(|error| format!("Source installation task failed: {error}"))?
}

pub async fn remove_source(app: tauri::AppHandle, id: String) -> Result<SourceSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let database = app.state::<DatabaseState>();
        remove(database.database()?, &id)?;
        snapshot(database.database()?, now_seconds()?)
    })
    .await
    .map_err(|error| format!("Source removal task failed: {error}"))?
}

pub(crate) async fn assign_title(
    app: tauri::AppHandle,
    source_id: String,
    title: String,
    steam_app_id: u32,
) -> Result<SourceSnapshot, String> {
    let database = app.state::<DatabaseState>().shared_database()?;
    tauri::async_runtime::spawn_blocking(move || {
        save_title_override(&database, &source_id, &title, steam_app_id)
    })
    .await
    .map_err(|error| format!("Source association task failed: {error}"))??;
    cached_source(app).await
}

fn save_title_override(
    database: &Database,
    source_id: &str,
    title: &str,
    steam_app_id: u32,
) -> Result<(), String> {
    let title = title.trim();
    if title.is_empty()
        || title.len() > 512
        || title.chars().any(char::is_control)
        || steam_app_id == 0
    {
        return Err("Select a source title and a valid Steam game".into());
    }
    let mut cache = database
        .source_cache
        .lock()
        .map_err(|_| "Source cache is unavailable")?;
    database.with_connection(|connection| {
        let blob: Vec<u8> = connection
            .query_row(
                "SELECT manifest FROM download_sources WHERE id = ?1",
                [source_id],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        if !source_catalog::decode_cache(&blob)?.supports_title(title) {
            return Err("The title has no supported release in this source".into());
        }
        let known: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM catalog_games WHERE steam_app_id = ?1)",
                [steam_app_id],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        if !known {
            return Err("Select a game from the Steam catalog search results".into());
        }
        connection.execute(
            "INSERT INTO source_title_overrides (source_id, title, steam_app_id) VALUES (?1, ?2, ?3)
             ON CONFLICT(source_id, title) DO UPDATE SET steam_app_id = excluded.steam_app_id",
            rusqlite::params![source_id, title, steam_app_id],
        ).map_err(db_error)?;
        Ok(())
    })?;
    *cache = None;
    Ok(())
}

pub(crate) async fn remove_title(
    app: tauri::AppHandle,
    source_id: String,
    title: String,
) -> Result<SourceSnapshot, String> {
    let database = app.state::<DatabaseState>().shared_database()?;
    tauri::async_runtime::spawn_blocking(move || {
        remove_title_override(&database, &source_id, &title)
    })
    .await
    .map_err(|error| format!("Source association task failed: {error}"))??;
    cached_source(app).await
}

fn remove_title_override(database: &Database, source_id: &str, title: &str) -> Result<(), String> {
    let mut cache = database
        .source_cache
        .lock()
        .map_err(|_| "Source cache is unavailable")?;
    database.with_connection(|connection| {
        connection
            .execute(
                "DELETE FROM source_title_overrides WHERE source_id = ?1 AND title = ?2",
                rusqlite::params![source_id, title],
            )
            .map_err(db_error)?;
        Ok(())
    })?;
    *cache = None;
    Ok(())
}

/// Runs `refresh` on the current copy of a source while no other refresh of it can run, so a
/// late or unchanged answer never replaces a newer catalog. `None` when the source is gone.
async fn with_source<T, F: Future<Output = Result<T, String>>>(
    database: &Arc<Database>,
    id: String,
    refresh: impl FnOnce(SourceRow) -> F,
) -> Result<Option<T>, String> {
    let lock = SOURCE_REFRESHES
        .lock()
        .map_err(|_| "Source refresh lock was poisoned")?
        .entry(id.clone())
        .or_default()
        .clone();
    let _guard = lock.lock().await;
    let database = database.clone();
    let row = tauri::async_runtime::spawn_blocking(move || read_rows(&database, Some(&id)))
        .await
        .map_err(|error| format!("Source lookup task failed: {error}"))??
        .pop();
    match row {
        Some(row) => refresh(row).await.map(Some),
        None => Ok(None),
    }
}

fn source_ids(database: &Database) -> Result<Vec<String>, String> {
    database.with_connection(|connection| {
        connection
            .prepare("SELECT id FROM download_sources ORDER BY rowid")
            .map_err(db_error)?
            .query_map([], |row| row.get(0))
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)
    })
}

pub async fn refresh_source(
    app: tauri::AppHandle,
    network: &NetworkState,
    source_id: Option<String>,
    manual: bool,
) -> Result<SourceSnapshot, String> {
    let database = app.state::<DatabaseState>().shared_database()?;
    let refresh_all = source_id.is_none();
    let finished = FULL_REFRESHES.load(Ordering::SeqCst);
    let _full_refresh = if refresh_all {
        let guard = FULL_REFRESH.lock().await;
        // The refresh this call waited for already did the same work.
        if FULL_REFRESHES.load(Ordering::SeqCst) != finished
            && (!manual || FULL_REFRESH_RETRIED.load(Ordering::SeqCst))
        {
            drop(guard);
            if manual {
                tauri::async_runtime::spawn_blocking(move || {
                    crate::link_check::clear_failures(&database, None)
                })
                .await
                .map_err(|error| format!("Link cache task failed: {error}"))??;
            }
            return cached_source(app).await;
        }
        Some(guard)
    } else {
        None
    };
    let sources = match source_id {
        Some(id) => vec![id],
        None => {
            let database = database.clone();
            tauri::async_runtime::spawn_blocking(move || source_ids(&database))
                .await
                .map_err(|error| format!("Source lookup task failed: {error}"))??
        }
    };
    let mut tasks = tokio::task::JoinSet::new();
    // Each source has a bounded request and an independent cache.
    for id in sources {
        let network = network.clone();
        let database = database.clone();
        let import_app = app.clone();
        tasks.spawn(async move {
            let cache = database.clone();
            let refreshed = with_source(&cache, id, |row| async move {
                let fetched = fetch_catalog(
                    &import_app,
                    &network,
                    database.clone(),
                    &row.url,
                    Some(Previous {
                        catalog: row.catalog.as_ref(),
                        validators: row.validators.as_ref(),
                    }),
                    manual,
                )
                .await;
                tauri::async_runtime::spawn_blocking(move || {
                    if manual && !refresh_all {
                        let uris = row
                            .catalog
                            .link_uris()
                            .chain(
                                fetched
                                    .as_ref()
                                    .ok()
                                    .into_iter()
                                    .flat_map(|(catalog, _)| catalog.link_uris()),
                            )
                            .collect();
                        crate::link_check::clear_failures(&database, Some(&uris))?;
                    }
                    update_catalog(&database, &row.id, fetched, now_seconds()?)
                })
                .await
                .map_err(|error| format!("Source refresh task failed: {error}"))?
            })
            .await?;
            // A source removed during a refresh of every source has nothing left to update.
            if refreshed.is_none() && !refresh_all {
                return Err("Download source is unavailable".to_owned());
            }
            Ok(())
        });
    }
    while let Some(result) = tasks.join_next().await {
        result.map_err(|error| format!("Source refresh task failed: {error}"))??;
    }
    if refresh_all {
        FULL_REFRESH_RETRIED.store(manual, Ordering::SeqCst);
        FULL_REFRESHES.fetch_add(1, Ordering::SeqCst);
    }
    if manual && refresh_all {
        tauri::async_runtime::spawn_blocking(move || {
            crate::link_check::clear_failures(&database, None)
        })
        .await
        .map_err(|error| format!("Link cache task failed: {error}"))??;
    }
    cached_source(app).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid(app_id: u32) -> Manifest {
        legio_source::parse_manifest(format!(r#"{{"schemaVersion":1,"generatedAt":"2026-09-22T00:00:00Z","verified":[{{"steamAppId":{app_id},"name":"Portal","release":{{"version":"1","publishedAt":"2026-09-22T00:00:00Z"}},"download":{{"url":"https://example.invalid/a.zip","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","sizeBytes":1}}}}],"unverified":[]}}"#).as_bytes()).unwrap()
    }

    fn database() -> (std::path::PathBuf, Database) {
        let directory =
            std::env::temp_dir().join(format!("legio-sources-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory).unwrap();
        (directory, database)
    }

    #[test]
    fn snapshots_reuse_parsed_source_rows_until_refresh() {
        let (directory, database) = database();
        insert(
            &database,
            "https://example.invalid/cache.json",
            valid(400),
            100,
        )
        .unwrap();
        let before = cached_rows(&database).unwrap();
        snapshot(&database, 101).unwrap();
        let after = cached_rows(&database).unwrap();
        assert!(Arc::ptr_eq(&before, &after));
        assert!(Arc::ptr_eq(&before[0].manifest, &after[0].manifest));
        update(&database, &before[0].id, Ok(valid(401)), 102).unwrap();
        let refreshed = cached_rows(&database).unwrap();
        assert!(!Arc::ptr_eq(&before, &refreshed));
        assert_eq!(refreshed[0].manifest.verified[0].steam_app_id, 401);
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sources_start_empty_and_persist_independently() {
        let (directory, database) = database();
        let empty = snapshot(&database, 100).unwrap();
        assert!(empty.sources.is_empty());
        assert!(empty.manifest.is_none());
        assert!(!empty.stale);
        insert(
            &database,
            "https://example.invalid/one.json",
            valid(400),
            100,
        )
        .unwrap();
        insert(
            &database,
            "https://example.invalid/one.json",
            valid(401),
            101,
        )
        .unwrap();
        insert(
            &database,
            "https://example.invalid/two.json",
            valid(402),
            100,
        )
        .unwrap();
        let first = cached(&database).unwrap().unwrap();
        assert!(Arc::ptr_eq(
            &first.manifest,
            &cached(&database).unwrap().unwrap().manifest
        ));
        let loaded = snapshot(&database, 101).unwrap();
        assert_eq!(loaded.sources.len(), 2);
        let mut app_ids = loaded
            .manifest
            .as_ref()
            .unwrap()
            .verified
            .iter()
            .map(|entry| entry.steam_app_id)
            .collect::<Vec<_>>();
        app_ids.sort_unstable();
        assert_eq!(app_ids, [400, 402]);
        remove(&database, &loaded.sources[0].id).unwrap();
        drop(database);
        let reopened = Database::open(&directory).unwrap();
        let remaining = snapshot(&reopened, 101).unwrap();
        assert_eq!(remaining.sources.len(), 1);
        assert_eq!(remaining.manifest.unwrap().verified[0].steam_app_id, 402);
        remove(&reopened, &remaining.sources[0].id).unwrap();
        assert!(cached(&reopened).unwrap().is_none());
        drop(reopened);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn offline_refresh_preserves_cache_and_late_refresh_cannot_restore_removed_source() {
        let (directory, database) = database();
        let url = "https://example.invalid/one.json";
        insert(&database, url, valid(400), 100).unwrap();
        let id = snapshot(&database, 101).unwrap().sources[0].id.clone();
        update(&database, &id, Err("Offline".to_owned()), 101).unwrap();
        let stale = snapshot(&database, 101).unwrap();
        assert!(stale.stale);
        assert_eq!(stale.sources[0].warning.as_deref(), Some("Offline"));
        assert_eq!(stale.manifest.unwrap().verified[0].steam_app_id, 400);
        remove(&database, &id).unwrap();
        insert(&database, url, valid(401), 102).unwrap();
        update(&database, &id, Ok(valid(402)), 103).unwrap();
        assert_eq!(
            snapshot(&database, 103).unwrap().manifest.unwrap().verified[0].steam_app_id,
            401
        );
        let new_id = snapshot(&database, 103).unwrap().sources[0].id.clone();
        update(&database, &new_id, Ok(valid(402)), 104).unwrap();
        assert!(snapshot(&database, 104).unwrap().warning.is_none());
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn refreshes_of_one_source_never_overlap() {
        let (directory, database) = database();
        insert(
            &database,
            "https://example.invalid/one.json",
            valid(400),
            100,
        )
        .unwrap();
        let database = Arc::new(database);
        let id = source_ids(&database).unwrap().remove(0);
        let (started, running) = tokio::sync::oneshot::channel();
        let (answer, answered) = tokio::sync::oneshot::channel::<()>();
        let slow = with_source(&database, id.clone(), |row| {
            let database = &database;
            async move {
                started.send(()).unwrap();
                answered.await.unwrap();
                update(database, &row.id, Ok(valid(401)), 101)
            }
        });
        // Answers "unchanged": it saves again the copy it was given.
        let unchanged = async {
            running.await.unwrap();
            let refresh = with_source(&database, id.clone(), |row| {
                let database = &database;
                async move {
                    let catalog = row.catalog.as_ref().clone();
                    update_catalog(database, &row.id, Ok((catalog, None)), 102)
                }
            });
            tokio::pin!(refresh);
            let early =
                tokio::time::timeout(std::time::Duration::from_millis(100), &mut refresh).await;
            assert!(early.is_err());
            answer.send(()).unwrap();
            refresh.await
        };
        let (slow, unchanged) = tokio::join!(slow, unchanged);
        assert_eq!((slow, unchanged), (Ok(Some(())), Ok(Some(()))));
        let saved = cached_rows(&database).unwrap();
        assert_eq!(saved[0].manifest.verified[0].steam_app_id, 401);
        remove(&database, &id).unwrap();
        let gone = with_source(&database, id, |_| async { Ok(()) }).await;
        assert_eq!(gone, Ok(None));
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn corrupt_cache_does_not_hide_other_sources() {
        let (directory, database) = database();
        insert(&database, "https://example.test/good.json", valid(400), 100).unwrap();
        database.with_connection(|connection| {
            connection.execute(
                "INSERT INTO download_sources (id, url, manifest, fetched_at) VALUES ('broken', 'https://example.test/broken.json', ?1, 100)",
                [b"invalid JSON".as_slice()],
            ).map_err(db_error)?;
            Ok(())
        }).unwrap();
        let data = snapshot(&database, 101).unwrap();
        assert_eq!(data.sources.len(), 2);
        assert!(data.sources[1].warning.is_some());
        assert_eq!(data.sources[0].game_count, 1);
        assert_eq!(data.manifest.unwrap().verified.len(), 1);
        remove(&database, "broken").unwrap();
        assert_eq!(snapshot(&database, 101).unwrap().sources.len(), 1);
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn manual_match_survives_source_refresh() {
        let (directory, database) = database();
        let bytes = br#"{"name":"Publisher","downloads":[{"title":"Unknown release","uris":["https://example.test/game.zip"]}]}"#;
        let catalog = || source_catalog::parse_source(bytes, &[]).unwrap();
        insert_catalog(
            &database,
            "https://example.test/source.json",
            catalog(),
            100,
        )
        .unwrap();
        let saved = snapshot(&database, 101).unwrap();
        let id = &saved.sources[0].id;
        assert_eq!(
            saved.sources[0].unidentified_titles,
            vec!["Unknown release"]
        );
        assert!(save_title_override(&database, id, "Unknown release", 400).is_err());
        database.with_connection(|connection| {
            connection.execute(
                "INSERT INTO catalog_games (steam_app_id, name, search_name, fetched_at) VALUES (400, 'Portal', 'portal', 100)", [],
            ).map_err(db_error)?;
            Ok(())
        }).unwrap();
        save_title_override(&database, id, "Unknown release", 400).unwrap();
        update_catalog(&database, id, Ok((catalog(), None)), 101).unwrap();
        let restored = snapshot(&database, 102).unwrap();
        assert_eq!(restored.manifest.unwrap().unverified[0].steam_app_id, 400);
        assert!(restored.sources[0].unidentified_titles.is_empty());
        assert_eq!(restored.sources[0].manual_titles, vec!["Unknown release"]);
        let row = &cached_rows(&database).unwrap()[0];
        assert!(!row.catalog.matches.contains_key("Unknown release"));
        remove_title_override(&database, id, "Unknown release").unwrap();
        let removed = snapshot(&database, 103).unwrap();
        assert!(removed.manifest.unwrap().unverified.is_empty());
        assert_eq!(
            removed.sources[0].unidentified_titles,
            vec!["Unknown release"]
        );
        assert!(removed.sources[0].manual_titles.is_empty());
        remove(&database, id).unwrap();
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn same_primary_url_keeps_distinct_hydra_releases() {
        let (directory, database) = database();
        let catalog = source_catalog::parse_source(
            br#"{"name":"Publisher","downloads":[{"title":"Portal","uris":["https://example.test/game.zip","https://example.test/one.zip"]},{"title":"Portal","uris":["https://example.test/game.zip","https://example.test/two.zip"]}]}"#,
            &[(400, "Portal".to_owned())],
        ).unwrap();
        insert_catalog(&database, "https://example.test/source.json", catalog, 100).unwrap();
        let data = snapshot(&database, 101).unwrap();
        let manifest = data.manifest.unwrap();
        assert_eq!(manifest.unverified.len(), 2);
        for entry in &manifest.unverified {
            let offer = crate::download_queue::DownloadOffer::resolve(
                &database,
                400,
                &entry.download.url,
                &entry.release.version,
                entry.source_id.as_deref(),
                entry.id.as_deref(),
                true,
            )
            .unwrap();
            assert_eq!(offer.links().len(), 2);
        }
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn same_app_id_keeps_all_source_releases() {
        let (directory, database) = database();
        insert(
            &database,
            "https://example.invalid/one.json",
            valid(400),
            100,
        )
        .unwrap();
        insert(
            &database,
            "https://example.invalid/two.json",
            valid(400),
            100,
        )
        .unwrap();
        assert_eq!(
            cached(&database).unwrap().unwrap().manifest.verified.len(),
            2
        );
        let mut conflict = valid(400);
        conflict.verified[0].download.size_bytes = Some(2);
        insert(
            &database,
            "https://example.invalid/three.json",
            conflict,
            100,
        )
        .unwrap();
        let snapshot = snapshot(&database, 100).unwrap();
        assert!(snapshot.warning.is_none());
        let entries = snapshot.manifest.unwrap().verified.clone();
        assert_eq!(entries.len(), 3);
        let ids: std::collections::HashSet<_> = entries
            .iter()
            .map(|entry| entry.source_id.as_deref().unwrap())
            .collect();
        assert_eq!(ids.len(), 3);
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn upgrade_clears_legacy_cache_without_removing_installed_games() {
        let (directory, database) = database();
        let game = database
            .create_game(crate::database::CreateGameInput {
                steam_app_id: Some(400),
                name: "Portal".to_owned(),
            })
            .unwrap();
        database.with_connection(|connection| {
            connection.execute("INSERT INTO legio_source_cache (id, manifest, fetched_at) VALUES (1, ?1, 100)", [encode(&valid(400)).unwrap()]).map_err(db_error)?;
            connection.execute_batch("DROP TABLE download_sources; PRAGMA user_version = 24;").map_err(db_error)
        }).unwrap();
        drop(database);
        let reopened = Database::open(&directory).unwrap();
        assert!(snapshot(&reopened, 101).unwrap().sources.is_empty());
        let legacy_count: i64 = reopened
            .with_connection(|connection| {
                connection
                    .query_row("SELECT COUNT(*) FROM legio_source_cache", [], |row| {
                        row.get(0)
                    })
                    .map_err(db_error)
            })
            .unwrap();
        assert_eq!(legacy_count, 0);
        assert_eq!(reopened.game(&game.id).unwrap().name, "Portal");
        drop(reopened);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn converted_native_source_can_queue_with_cached_host_size() {
        let (directory, database) = database();
        let mut manifest = valid(400);
        let mut entry = manifest.verified.remove(0);
        entry.download.sha256 = None;
        entry.download.size_bytes = None;
        manifest.unverified.push(entry);
        let catalog = SourceCatalog::native(manifest);
        crate::link_check::store_for_test(&database, "https://example.invalid/a.zip", 123);
        let location = reqwest::Url::from_file_path(directory.join("converted.json")).unwrap();
        insert_catalog(&database, location.as_str(), catalog, 100).unwrap();
        let installed = snapshot(&database, 101).unwrap();
        assert!(installed.sources[0].is_local);
        assert_eq!(installed.sources[0].name, "converted.json");
        let id = installed.sources[0].id.clone();
        let offer = crate::download_queue::DownloadOffer::resolve(
            &database,
            400,
            "https://example.invalid/a.zip",
            "1",
            Some(&id),
            None,
            true,
        )
        .unwrap();
        let job = crate::download_queue::enqueue(
            &database,
            crate::download_queue::NewDownload {
                offer,
                update: None,
                library_id: None,
            },
        )
        .unwrap();
        let sizes = database
            .with_connection(|connection| {
                connection
                    .query_row(
                        "SELECT size_bytes,published_size_bytes FROM downloads WHERE id=?1",
                        [job.id()],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
                    )
                    .map_err(db_error)
            })
            .unwrap();
        assert_eq!(sizes, (123, None));
        drop(database);
        let reopened = Database::open(&directory).unwrap();
        assert_eq!(snapshot(&reopened, 101).unwrap().sources[0].id, id);
        drop(reopened);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn queues_a_resolved_hydra_mirror_without_inventing_manifest_size() {
        let (directory, database) = database();
        let source = crate::source_catalog::parse_source(br#"{"name":"SteamGG","downloads":[{"title":"Portal","uris":["https://gofile.io/d/a","https://example.test/other.zip"]}]}"#, &[(400, "Portal".to_owned())]).unwrap();
        insert_catalog(&database, "https://example.test/hydra.json", source, 100).unwrap();
        let source_id = snapshot(&database, 100).unwrap().sources[0].id.clone();
        let resolve = |url: &str, accept_unverified: bool| {
            crate::download_queue::DownloadOffer::resolve(
                &database,
                400,
                url,
                "Portal",
                Some(&source_id),
                None,
                accept_unverified,
            )
        };
        assert!(resolve("https://example.test/other.zip", false).is_err());
        let mut offer = resolve("https://example.test/other.zip", true).unwrap();
        let checked = crate::link_check::LinkResults::from([
            (
                "https://gofile.io/d/a".to_owned(),
                Err("offline".to_owned()),
            ),
            ("https://example.test/other.zip".to_owned(), Ok(123)),
        ]);
        offer.keep_checked(&checked).unwrap();
        let job = crate::download_queue::enqueue(
            &database,
            crate::download_queue::NewDownload {
                offer,
                update: None,
                library_id: None,
            },
        )
        .unwrap();
        let stored = database
            .with_connection(|connection| {
                connection
                    .query_row(
                        "SELECT url, size_bytes, published_size_bytes FROM downloads WHERE id = ?1",
                        [job.id()],
                        |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, i64>(1)?,
                                row.get::<_, Option<i64>>(2)?,
                            ))
                        },
                    )
                    .map_err(db_error)
            })
            .unwrap();
        assert_eq!(stored, ("https://example.test/other.zip".into(), 123, None));
        assert!(resolve("https://attacker.test/other.zip", true).is_err());
        assert_eq!(
            cached_rows(&database).unwrap()[0].manifest.unverified[0]
                .download
                .size_bytes,
            None
        );
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cache_age_and_clock_rollback_mark_stale() {
        assert!(!is_stale(100, 101));
        assert!(is_stale(100, 100 + STALE_SECONDS));
        assert!(is_stale(100, 99));
    }
}
