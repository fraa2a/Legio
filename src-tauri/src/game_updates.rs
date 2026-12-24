use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::database::{Database, DatabaseState, database_error};
use crate::download_queue::{DownloadQueueState, store};
use crate::legio_source::{Manifest, SourceEntry};
use crate::source_catalog::SourceCatalog;
use std::{collections::HashMap, sync::Arc};

#[derive(Clone)]
pub(crate) struct Origin {
    pub id: String,
    pub manifest: Arc<Manifest>,
    pub fresh: bool,
    pub catalog: Arc<SourceCatalog>,
}

pub(crate) fn sources(database: &Database) -> Result<Vec<Origin>, String> {
    let now = crate::database::now_milliseconds()? / 1000;
    Ok(crate::legio_source_cache::cached_rows(database)?
        .iter()
        .map(|row| Origin {
            id: row.id.clone(),
            manifest: Arc::clone(&row.manifest),
            catalog: Arc::clone(&row.catalog),
            fresh: row.warning.is_none() && row.fetched_at >= now - 86400,
        })
        .collect())
}

pub(crate) fn find_download_in(
    origins: &[Origin],
    app_id: u32,
    url: &str,
    version: &str,
    source_id: Option<&str>,
    release_id: Option<&str>,
) -> Result<(String, SourceEntry, bool), String> {
    let mut found = None;
    for source in origins {
        if source_id.is_some_and(|id| id != source.id) {
            continue;
        }
        for (verified, entries) in [
            (true, &source.manifest.verified),
            (false, &source.manifest.unverified),
        ] {
            for entry in entries {
                if entry.steam_app_id == app_id
                    && release_id.is_none_or(|id| entry.id.as_deref() == Some(id))
                    && (entry.download.url == url
                        || entry
                            .id
                            .as_ref()
                            .and_then(|id| source.catalog.candidates.get(id))
                            .is_some_and(|uris| uris.iter().any(|candidate| candidate == url)))
                    && entry.release.version == version
                {
                    if found.is_some() {
                        return Err(
                            "Select the download source explicitly for this release".to_owned()
                        );
                    }
                    let mut entry = entry.clone();
                    entry.download.url = url.to_owned();
                    found = Some((source.id.clone(), entry, verified));
                }
            }
        }
    }
    found.ok_or_else(|| "Download is unavailable from the selected source".to_owned())
}

pub(crate) fn record_install_on(
    connection: &rusqlite::Connection,
    job_id: &str,
    game_id: &str,
) -> Result<(), String> {
    connection.execute("INSERT INTO game_source_installs (game_id, source_id, source_sha256, entry_id, installed_version, accepted_unverified)
            SELECT ?2, source_id, (SELECT url_sha256 FROM download_sources WHERE id=source_id), source_entry_id, release_version, NOT source_verified FROM downloads WHERE id = ?1 AND source_id IS NOT NULL
            ON CONFLICT(game_id) DO UPDATE SET source_id = excluded.source_id, source_sha256 = excluded.source_sha256, entry_id = excluded.entry_id, installed_version = excluded.installed_version, accepted_unverified = excluded.accepted_unverified", params![job_id, game_id]).map_err(database_error)?;
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GameUpdate {
    pub game_id: String,
    pub source_id: String,
    pub entry_id: String,
    pub steam_app_id: u32,
    pub name: String,
    pub installed_version: String,
    pub version: String,
    pub size_bytes: u64,
    pub verified: bool,
    pub accepted_unverified: bool,
    pub fresh: bool,
}

pub(crate) fn list(database: &Database) -> Result<Vec<GameUpdate>, String> {
    list_in(database, &sources(database)?)
}

fn list_in(database: &Database, origins: &[Origin]) -> Result<Vec<GameUpdate>, String> {
    let installs: Vec<(String, String, String, String, u32, bool)> = database.with_connection(|connection| {
        let mut query = connection.prepare("SELECT i.game_id, i.source_id, i.entry_id, i.installed_version, g.steam_app_id, i.accepted_unverified
            FROM game_source_installs i JOIN games g ON g.id = i.game_id WHERE i.entry_id IS NOT NULL AND g.steam_app_id IS NOT NULL AND g.steam_install_path IS NULL").map_err(database_error)?;
        query.query_map([], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?))).map_err(database_error)?.collect::<Result<_,_>>().map_err(database_error)
    })?;
    let mut releases = HashMap::new();
    for source in origins {
        if !source.manifest.support_game_updates {
            continue;
        }
        for (verified, entries) in [
            (true, &source.manifest.verified),
            (false, &source.manifest.unverified),
        ] {
            for entry in entries {
                if let Some(id) = entry.id.as_deref() {
                    releases.insert(
                        (source.id.as_str(), id, entry.steam_app_id),
                        (source, entry, verified),
                    );
                }
            }
        }
    }
    let mut updates = Vec::new();
    for (game_id, source_id, entry_id, installed_version, app_id, accepted_unverified) in installs {
        if let Some((source, entry, verified)) = releases
            .get(&(source_id.as_str(), entry_id.as_str(), app_id))
            .copied()
            && entry.release.version != installed_version
            && !is_known_older(&entry.release.version, &installed_version)
        {
            updates.push(GameUpdate {
                game_id,
                source_id,
                entry_id,
                steam_app_id: app_id,
                name: entry.name.clone(),
                installed_version,
                version: entry.release.version.clone(),
                size_bytes: entry.download.size_bytes.unwrap_or(0),
                verified,
                accepted_unverified,
                fresh: source.fresh,
            });
        }
    }
    Ok(updates)
}

/// Numeric parts of a version such as `1.2.10` or `v2.0`; `None` for any other text.
fn numeric_version(text: &str) -> Option<Vec<u64>> {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    text.split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        })
        .collect()
}

/// Whether `candidate` is certainly older than `installed`. Versions compare only when
/// both are dotted numbers and a single number is not set against a dotted one, since
/// that usually means the source changed its numbering.
fn is_known_older(candidate: &str, installed: &str) -> bool {
    let (Some(mut candidate), Some(mut installed)) =
        (numeric_version(candidate), numeric_version(installed))
    else {
        return false;
    };
    if candidate.len() != installed.len() && (candidate.len() == 1 || installed.len() == 1) {
        return false;
    }
    let length = candidate.len().max(installed.len());
    candidate.resize(length, 0);
    installed.resize(length, 0);
    candidate < installed
}

pub(crate) fn target(database: &Database, job_id: &str) -> Result<Option<String>, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                "SELECT target_game_id FROM downloads WHERE id = ?1",
                [job_id],
                |row| row.get(0),
            )
            .optional()
            .map(|row| row.flatten())
            .map_err(database_error)
    })
}

#[tauri::command]
pub(crate) async fn list_game_updates(app: AppHandle) -> Result<Vec<GameUpdate>, String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || list(app.state::<DatabaseState>().database()?))
        .await
        .map_err(|error| error.to_string())?
}

pub(crate) fn enqueue(
    database: &Database,
    queue: &DownloadQueueState,
    game_id: &str,
    accept_unverified: bool,
    automatic: bool,
) -> Result<(String, Option<String>), String> {
    let origins = sources(database)?;
    let update = list_in(database, &origins)?
        .into_iter()
        .find(|entry| entry.game_id == game_id)
        .ok_or("No update is available for this game")?;
    enqueue_update(
        database,
        queue,
        &update,
        &origins,
        accept_unverified,
        automatic,
    )
}

fn enqueue_update(
    database: &Database,
    queue: &DownloadQueueState,
    update: &GameUpdate,
    origins: &[Origin],
    accept_unverified: bool,
    automatic: bool,
) -> Result<(String, Option<String>), String> {
    let game_id = update.game_id.as_str();
    if automatic && (!update.fresh || (!update.verified && !update.accepted_unverified)) {
        return Err("This update requires confirmation or a fresh source".to_owned());
    }
    if !update.verified && !accept_unverified {
        return Err("Confirm the unverified update before downloading".to_owned());
    }
    let existing = store::open_update(database, game_id)?;
    if let Some(id) = &existing
        && !store::can_replace_update(database, queue, id, &update.version)?
    {
        return Ok((id.clone(), None));
    }
    let origin = origins
        .iter()
        .find(|source| source.id == update.source_id)
        .ok_or("Source is no longer installed")?;
    let entry = origin
        .manifest
        .verified
        .iter()
        .chain(&origin.manifest.unverified)
        .find(|entry| entry.id.as_deref() == Some(&update.entry_id))
        .ok_or("Release is no longer available")?;
    let offer = crate::download_queue::DownloadOffer::resolve_in(
        origins,
        update.steam_app_id,
        &entry.download.url,
        &update.version,
        Some(&update.source_id),
        Some(&update.entry_id),
        accept_unverified,
    )?;
    let job = crate::download_queue::enqueue(
        database,
        crate::download_queue::NewDownload {
            offer,
            update: Some(crate::download_queue::UpdateTarget {
                game_id,
                automatic,
                replaces: existing.as_deref(),
            }),
            library_id: None,
        },
    )?;
    Ok((job.id().to_owned(), existing))
}

/// Call without the game operation lock: the replaced job can have large folders.
fn remove_replaced(database: &Database, queue: &DownloadQueueState, id: &str) {
    if let Err(error) = crate::download_queue::remove_entry(queue, database, id) {
        // The replacement is queued. Startup retries cancelled file cleanup.
        crate::application_log::failure("cleanup_replaced_update", error);
    }
}

#[tauri::command]
pub(crate) async fn queue_game_update(
    app: AppHandle,
    game_id: String,
    accept_unverified: bool,
) -> Result<String, String> {
    crate::startup_recovery::wait(&app).await?;
    let worker = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
        let queue = app.state::<DownloadQueueState>();
        let state = app.state::<DatabaseState>();
        let database = state.database()?;
        let operation = manager.operation()?;
        manager.require_idle(&game_id)?;
        let (id, replaced) = enqueue(database, &queue, &game_id, accept_unverified, false)?;
        let started = crate::download_policy::manual_start(database, &manager, &id);
        drop(operation);
        if let Some(old) = replaced {
            remove_replaced(database, &queue, &old);
        }
        started.map(|()| id)
    })
    .await
    .map_err(|error| error.to_string())??;
    crate::download_queue::kick(worker);
    Ok(result)
}

fn attempt_automatic_updates<T>(
    updates: impl IntoIterator<Item = T>,
    mut enqueue: impl FnMut(T) -> Result<(), String>,
    mut report_failure: impl FnMut(String),
) -> bool {
    let mut has_work = false;
    for update in updates {
        match enqueue(update) {
            Ok(()) => has_work = true,
            Err(error) => report_failure(error),
        }
    }
    has_work
}

/// Returns whether work was queued, and the replaced jobs still to remove.
fn queue_automatic(
    database: &Database,
    queue: &DownloadQueueState,
) -> Result<(bool, Vec<String>), String> {
    if !database.settings()?.automatic_game_updates {
        return Ok((false, Vec::new()));
    }
    let origins = sources(database)?;
    backfill_in(database, &origins)?;
    let updates = list_in(database, &origins)?;
    let candidates = updates
        .iter()
        .filter(|update| update.fresh && (update.verified || update.accepted_unverified));
    let mut replaced = Vec::new();
    let has_work = attempt_automatic_updates(
        candidates,
        |update| {
            enqueue_update(
                database,
                queue,
                update,
                &origins,
                update.accepted_unverified,
                true,
            )
            .map(|(_, old)| replaced.extend(old))
        },
        |error| crate::application_log::failure("queue_automatic_game_update", error),
    );
    Ok((has_work, replaced))
}

struct LegacyInstall {
    game: String,
    app_id: u32,
    name: String,
    url: String,
    version: String,
    known_source: Option<String>,
}

pub(crate) fn backfill(database: &Database) -> Result<(), String> {
    backfill_in(database, &sources(database)?)
}

fn backfill_in(database: &Database, origins: &[Origin]) -> Result<(), String> {
    let old: Vec<LegacyInstall> = database.with_connection(|connection| {
        let mut query = connection.prepare("SELECT g.id, d.steam_app_id, d.name, d.url, d.release_version, i.source_id FROM games g JOIN downloads d ON d.id = g.id LEFT JOIN game_source_installs i ON i.game_id = g.id WHERE d.status = ?1 AND i.entry_id IS NULL").map_err(database_error)?;
        query.query_map([crate::download_queue::DownloadStatus::Installed], |row| Ok(LegacyInstall { game:row.get(0)?, app_id:row.get(1)?, name:row.get(2)?, url:row.get(3)?, version:row.get(4)?, known_source:row.get(5)? })).map_err(database_error)?.collect::<Result<_,_>>().map_err(database_error)
    })?;
    for LegacyInstall {
        game,
        app_id,
        name,
        url,
        version,
        known_source,
    } in old
    {
        let mut matches = Vec::new();
        for origin in origins {
            if known_source.as_ref().is_some_and(|id| id != &origin.id) {
                continue;
            }
            for entry in origin
                .manifest
                .verified
                .iter()
                .chain(&origin.manifest.unverified)
            {
                if entry.steam_app_id == app_id
                    && (if known_source.is_some() {
                        entry.name == name
                    } else {
                        entry.download.url == url && entry.release.version == version
                    })
                {
                    matches.push((origin, entry));
                }
            }
        }
        if matches.len() != 1 {
            continue;
        }
        let (origin, entry) = matches[0];
        database.with_connection(|connection| {
            let transaction = connection.unchecked_transaction().map_err(database_error)?;
            crate::download_queue::store::set_source(
                &transaction,
                &game,
                &origin.id,
                entry.id.as_deref(),
            )?;
            record_install_on(&transaction, &game, &game)?;
            transaction.commit().map_err(database_error)
        })?;
    }
    Ok(())
}

fn queue_automatic_updates(app: &AppHandle) -> Result<bool, String> {
    let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
    let state = app.state::<DatabaseState>();
    let database = state.database()?;
    let queue = app.state::<DownloadQueueState>();
    let operation = manager.operation()?;
    let (has_work, replaced) = queue_automatic(database, &queue)?;
    drop(operation);
    for old in replaced {
        remove_replaced(database, &queue, &old);
    }
    Ok(has_work)
}

pub(crate) fn schedule(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let worker = app.clone();
        let result =
            tauri::async_runtime::spawn_blocking(move || queue_automatic_updates(&worker)).await;
        match result {
            Ok(Ok(true)) => crate::download_queue::kick(app),
            Ok(Ok(false)) => {}
            other => crate::application_log::failure("schedule_game_updates", format!("{other:?}")),
        }
    });
}

pub(crate) fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = crate::startup_recovery::wait(&app).await {
            crate::application_log::failure("game_update_start", error);
            return;
        }
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(15 * 60));
        let mut first = true;
        loop {
            interval.tick().await;
            let reader = app.clone();
            let migrated = tauri::async_runtime::spawn_blocking(move || {
                backfill(reader.state::<DatabaseState>().database()?)
            })
            .await;
            if !matches!(migrated, Ok(Ok(()))) {
                crate::application_log::failure(
                    "recover_source_provenance",
                    format!("{migrated:?}"),
                );
            }
            if let Err(error) = crate::legio_source_cache::refresh_source(
                app.clone(),
                &app.state::<crate::network::NetworkState>(),
                None,
                // The startup refresh matches the one the window requests, so either reuses the other.
                first,
            )
            .await
            {
                crate::application_log::failure("refresh_game_updates", error);
            }
            first = false;
            if let Err(error) = app.emit("game-updates-changed", ()) {
                crate::application_log::failure("publish_game_updates", error);
            }
            let worker = app.clone();
            let result =
                tauri::async_runtime::spawn_blocking(move || queue_automatic_updates(&worker))
                    .await;
            match result {
                Ok(Ok(true)) => crate::download_queue::kick(app.clone()),
                Ok(Ok(false)) => {}
                other => {
                    crate::application_log::failure("schedule_game_updates", format!("{other:?}"))
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn older_versions_are_known_only_when_comparable() {
        for (candidate, installed, older) in [
            ("1.9", "1.10", true),
            ("1.10", "1.9", false),
            ("v1.2", "1.2.1", true),
            ("1.2.0", "1.2", false),
            ("2", "3", true),
            ("1.0", "20240105", false),
            ("1.2-beta", "1.3", false),
            ("1.2", "1.3a", false),
            ("1..2", "1.3", false),
            ("", "1", false),
        ] {
            assert_eq!(
                super::is_known_older(candidate, installed),
                older,
                "{candidate} {installed}"
            );
        }
    }

    use super::*;

    #[test]
    fn one_failed_automatic_candidate_does_not_prevent_later_updates_or_wakeup() {
        let mut queued = Vec::new();
        let mut failures = Vec::new();
        let has_work = attempt_automatic_updates(
            [1, 2, 3],
            |candidate| {
                if candidate == 2 {
                    Err("candidate unavailable".into())
                } else {
                    queued.push(candidate);
                    Ok(())
                }
            },
            |error| failures.push(error),
        );
        assert!(has_work);
        assert_eq!(queued, [1, 3]);
        assert_eq!(failures, ["candidate unavailable"]);
    }

    fn update_fixture() -> (std::path::PathBuf, Database, String, serde_json::Value) {
        let root =
            std::env::temp_dir().join(format!("legio-update-origin-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&root).unwrap();
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Custom name".into(),
                steam_app_id: Some(400),
            })
            .unwrap();
        let manifest = serde_json::json!({"schemaVersion":2,"supportGameUpdates":true,"generatedAt":"2026-10-14T00:00:00Z","verified":[{"id":"portal-onlinefix","steamAppId":400,"name":"Renamed source variant","release":{"version":"2","publishedAt":"2026-10-14T00:00:00Z"},"download":{"url":"https://example.test/game.zip","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","sizeBytes":100}}],"unverified":[]});
        database.with_connection(|c| {
            c.execute("INSERT INTO download_sources (id,url,manifest,fetched_at) VALUES ('source','https://example.test/source.json',?1,strftime('%s','now'))", [serde_json::to_vec(&manifest).unwrap()]).map_err(database_error)?;
            c.execute("INSERT INTO game_source_installs (game_id,source_id,entry_id,installed_version) VALUES (?1,'source','portal-onlinefix','1')", [&game.id]).map_err(database_error)?;
            Ok(())
        }).unwrap();
        (root, database, game.id, manifest)
    }

    fn replace(
        database: &Database,
        queue: &DownloadQueueState,
        game: &str,
        automatic: bool,
    ) -> String {
        let (id, replaced) = enqueue(database, queue, game, false, automatic).unwrap();
        if let Some(old) = replaced {
            remove_replaced(database, queue, &old);
        }
        id
    }

    #[test]
    fn replaces_only_failed_older_updates() {
        let (root, database, game, _) = update_fixture();
        let queue = DownloadQueueState::new(Ok(root.clone()), "test").unwrap();
        let old = uuid::Uuid::new_v4().to_string();
        store::TestDownload::new(&old, crate::download_queue::DownloadStatus::Paused)
            .app(400)
            .version("1.5")
            .update_of(&game)
            .insert(&database)
            .unwrap();
        let part = queue.directory().unwrap().join(format!("{old}.part"));
        std::fs::write(&part, b"partial").unwrap();
        assert_eq!(replace(&database, &queue, &game, false), old);
        assert!(part.exists());
        let fail = || {
            database
                .with_connection(|c| {
                    c.execute("UPDATE downloads SET status = 'failed'", [])
                        .map_err(database_error)?;
                    Ok(())
                })
                .unwrap()
        };
        fail();
        let new = replace(&database, &queue, &game, true);
        assert_ne!(new, old);
        let queued =
            store::ids_with_status(&database, crate::download_queue::DownloadStatus::Queued)
                .unwrap();
        assert_eq!(queued, [new.as_str()]);
        assert!(!part.exists());
        fail();
        assert_eq!(replace(&database, &queue, &game, true), new);
        let stage = queue.directory().unwrap().join(format!("{new}.stage"));
        std::fs::create_dir(&stage).unwrap();
        database.with_connection(|c| {
            c.execute("UPDATE downloads SET status='staged', error='rollback', release_version='1.5', staged_path=?1", [stage.to_string_lossy()]).map_err(database_error)?;
            c.execute("INSERT INTO game_update_journals (job_id,game_id,target,backup,manifest) VALUES (?1,?2,'target','backup','{}')", params![new,game]).map_err(database_error)?;
            Ok(())
        }).unwrap();
        assert_eq!(replace(&database, &queue, &game, false), new);
        assert!(crate::download_queue::remove_entry(&queue, &database, &new).is_err());
        assert!(stage.exists());
        database
            .with_connection(|c| {
                c.execute("DELETE FROM game_update_journals WHERE job_id=?1", [&new])
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        assert_ne!(replace(&database, &queue, &game, false), new);
        assert!(!stage.exists());
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn variant_updates_keep_provenance_without_download_history() {
        let (root, database, game, manifest) = update_fixture();
        let updates = list(&database).unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].installed_version, "1");
        assert_eq!(updates[0].version, "2");
        assert_eq!(updates[0].game_id, game);
        let queue = DownloadQueueState::new(Ok(root.clone()), "test").unwrap();
        queue_automatic(&database, &queue).unwrap();
        let count = || {
            database
                .with_connection(|c| {
                    c.query_row("SELECT COUNT(*) FROM downloads", [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(database_error)
                })
                .unwrap()
        };
        assert_eq!(count(), 0);
        let mut settings = database.settings().unwrap();
        settings.automatic_game_updates = true;
        database.save_settings(settings).unwrap();
        queue_automatic(&database, &queue).unwrap();
        queue_automatic(&database, &queue).unwrap();
        assert_eq!(count(), 1);
        let queued = database
            .with_connection(|connection| {
                connection
                    .query_row(
                        "SELECT target_game_id, source_id, source_entry_id, release_version FROM downloads",
                        [],
                        |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, String>(3)?,
                            ))
                        },
                    )
                    .map_err(database_error)
            })
            .unwrap();
        assert_eq!(queued.0, game);
        assert_eq!(
            (queued.1.as_str(), queued.2.as_str(), queued.3.as_str()),
            ("source", "portal-onlinefix", "2")
        );
        let mut other = manifest.clone();
        other["verified"][0]["id"] = serde_json::json!("other-variant");
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE download_sources SET manifest=?1",
                    [serde_json::to_vec(&other).unwrap()],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        database.source_cache.lock().unwrap().take();
        assert!(list(&database).unwrap().is_empty());
        other["verified"][0]["id"] = serde_json::json!("portal-onlinefix");
        other["supportGameUpdates"] = serde_json::json!(false);
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE download_sources SET manifest=?1",
                    [serde_json::to_vec(&other).unwrap()],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        database.source_cache.lock().unwrap().take();
        assert!(list(&database).unwrap().is_empty());
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }
}
