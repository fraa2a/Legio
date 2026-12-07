use crate::{
    database::{Database, DatabaseState, database_error},
    download_queue::{
        DownloadQueueState, DownloadStatus, PauseReason,
        store::{self, PolicyRow},
    },
    game_lifecycle::{GameLaunchManager, GameStatus},
};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tauri::{AppHandle, Manager, Runtime};

pub(crate) fn busy(
    database: &Database,
    manager: &GameLaunchManager,
    game_id: &str,
) -> Result<bool, String> {
    let game = database.game(game_id)?;
    let root = game.installation_root.as_deref().map(std::path::Path::new);
    for state in manager.list()? {
        if state.status == GameStatus::Idle {
            continue;
        }
        if state.game_id == game_id {
            return Ok(true);
        }
        if let Some(root) = root
            && let Ok(other) = database.game(&state.game_id)
            && (other
                .installation_root
                .as_deref()
                .is_some_and(|path| std::path::Path::new(path) == root)
                || other
                    .executable_path
                    .as_deref()
                    .is_some_and(|path| std::path::Path::new(path).starts_with(root)))
        {
            return Ok(true);
        }
    }
    if let Some(root) = root {
        return external_busy(root);
    }
    Ok(false)
}

pub(crate) fn external_busy(root: &std::path::Path) -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    {
        let root = std::fs::canonicalize(root).map_err(|error| error.to_string())?;
        for entry in std::fs::read_dir("/proc").map_err(|error| error.to_string())? {
            let Ok(entry) = entry else {
                continue;
            };
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|value| value.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            if ["exe", "cwd"].iter().any(|name| {
                std::fs::read_link(entry.path().join(name))
                    .is_ok_and(|path| path.starts_with(&root))
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    #[cfg(windows)]
    {
        let target = crate::game_process::ProcessTarget::Native {
            game_directory: root.to_path_buf(),
            started_after_ms: 0,
            launcher_pid: None,
            known_pids: std::sync::Arc::default(),
        };
        Ok(!crate::game_process::matching_pids(&target)?.is_empty())
    }
}

pub(crate) fn sync(
    database: &Database,
    manager: &GameLaunchManager,
    queue: &DownloadQueueState,
) -> Result<bool, String> {
    let _operation = manager.operation()?;
    let mut playing = manager
        .list()?
        .iter()
        .any(|state| state.status != GameStatus::Idle);
    let jobs = store::policy_jobs(database)?;
    if jobs.is_empty() {
        return Ok(false);
    }
    let settings = database.settings()?;
    let mut interruptions = Vec::new();
    let mut changed = false;
    let mut restored_priority = false;
    let mut blocked = HashSet::new();
    // A target that cannot be checked, such as a removed game or a deleted
    // folder, fails its own updates instead of stopping the whole queue.
    let mut unavailable = HashMap::new();
    let targets: HashSet<_> = jobs
        .iter()
        .filter_map(|job| job.target.as_deref())
        .collect();
    for game in targets {
        match busy(database, manager, game) {
            Ok(true) => {
                blocked.insert(game.to_owned());
            }
            Ok(false) => {}
            Err(error) => {
                unavailable.insert(
                    game.to_owned(),
                    format!("Update target is unavailable: {error}"),
                );
            }
        }
    }
    playing |= !blocked.is_empty();
    database.with_connection(|connection| {
        let transaction = connection.unchecked_transaction().map_err(database_error)?;
        for PolicyRow {
            id,
            target,
            status,
            pause_reason: previous,
            manual,
            automatic,
            interrupted,
        } in &jobs
        {
            let downloading = *status == DownloadStatus::Downloading;
            if let Some(error) = target.as_ref().and_then(|game| unavailable.get(game)) {
                store::fail_held(&transaction, id, error)?;
                if downloading {
                    interruptions.push(id.clone());
                }
                changed = true;
                continue;
            }
            let held_by_game = target.as_ref().is_some_and(|game| blocked.contains(game));
            let reason = if held_by_game {
                Some(PauseReason::GameRunning)
            } else if *automatic && !settings.automatic_game_updates {
                Some(PauseReason::AutomaticDisabled)
            } else if playing && !settings.download_while_playing && !manual {
                Some(PauseReason::Playing)
            } else {
                None
            };
            let paused = *status == DownloadStatus::Paused;
            if paused
                && *previous == Some(PauseReason::GameRunning)
                && !interrupted
                && !held_by_game
            {
                store::clear_hold(&transaction, id)?;
                changed = true;
                continue;
            }
            if let Some(reason) = reason {
                if paused && previous.is_none() && reason != PauseReason::GameRunning {
                    continue;
                }
                if paused && *previous == Some(reason) {
                    continue;
                }
                changed = true;
                let interrupted_now =
                    reason == PauseReason::GameRunning && (!paused || previous.is_some());
                store::hold(&transaction, id, reason, interrupted_now)?;
                if downloading {
                    interruptions.push(id.clone());
                }
            } else if previous.is_some() {
                store::release(&transaction, id, *interrupted)?;
                restored_priority |= *interrupted;
                changed = true;
            }
        }
        if restored_priority {
            for job in &jobs {
                if job.status == DownloadStatus::Downloading && !interruptions.contains(&job.id) {
                    store::yield_transfer(&transaction, &job.id)?;
                    interruptions.push(job.id.clone());
                }
            }
        }
        transaction.commit().map_err(database_error)
    })?;
    for id in interruptions {
        queue.interrupt(&id)?;
    }
    Ok(changed)
}

pub(crate) fn protect_launch<R: Runtime>(app: &AppHandle<R>, game_id: &str) -> Result<(), String> {
    let database = app.state::<DatabaseState>();
    let database = database.database()?;
    let manager = app.state::<GameLaunchManager>();
    manager.require_idle(game_id)?;
    crate::game_transfer::ensure_launchable(database, game_id)?;
    crate::overlay_update::ensure_launchable(database, game_id)?;
    let game = database.game(game_id)?;
    if let Some(root) = game.installation_root.as_deref().map(std::path::Path::new) {
        let root = dunce::canonicalize(root).map_err(|error| error.to_string())?;
        for other in database.games()? {
            if let Some(other_root) = other.installation_root.as_deref()
                && let Ok(other_root) = dunce::canonicalize(other_root)
                && (root.starts_with(&other_root) || other_root.starts_with(&root))
            {
                manager.require_idle(&other.id)?;
                crate::game_transfer::ensure_launchable(database, &other.id)?;
                crate::overlay_update::ensure_launchable(database, &other.id)?;
            }
        }
    }
    for id in store::hold_for_launch(database, game_id)? {
        app.state::<DownloadQueueState>().interrupt(&id)?;
    }
    Ok(())
}

pub(crate) fn manual_start(
    database: &Database,
    manager: &GameLaunchManager,
    id: &str,
) -> Result<(), String> {
    if !database.settings()?.download_while_playing
        && manager
            .list()?
            .iter()
            .any(|state| state.status != GameStatus::Idle)
    {
        store::set_manual_override(database, id)?;
    }
    Ok(())
}

pub(crate) fn require_resumable(
    database: &Database,
    manager: &GameLaunchManager,
    id: &str,
) -> Result<(), String> {
    if let Some(game) = crate::game_updates::target(database, id)?
        && busy(database, manager, &game)?
    {
        return Err("This game's update is locked while the game is open".into());
    }
    Ok(())
}

pub(crate) fn processable(
    database: &Database,
    manager: &GameLaunchManager,
    id: &str,
) -> Result<bool, String> {
    if let Some(game) = crate::game_updates::target(database, id)?
        && busy(database, manager, &game)?
    {
        return Ok(false);
    }
    Ok(!database.settings()?.defer_extraction_while_playing
        || manager
            .list()?
            .iter()
            .all(|state| state.status == GameStatus::Idle))
}

pub(crate) fn start<R: Runtime>(app: AppHandle<R>) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = crate::startup_recovery::wait(&app).await {
            crate::application_log::failure("start_download_policy", error);
            return;
        }
        let Some(manager) = app.try_state::<GameLaunchManager>() else {
            return;
        };
        let mut changes = manager.subscribe_changes();
        let mut jobs = app.state::<DownloadQueueState>().policy_changes.subscribe();
        let mut polling = true;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! { _ = tick.tick(), if polling => {}, result = changes.changed() => { if result.is_err() { return; } }, result = jobs.changed() => { if result.is_err() { return; } } }
            let worker = app.clone();
            let result = tauri::async_runtime::spawn_blocking(move || {
                let database = worker.state::<DatabaseState>();
                let database = database.database()?;
                let changed = sync(
                    database,
                    &worker.state::<GameLaunchManager>(),
                    &worker.state::<DownloadQueueState>(),
                )?;
                let pending = store::has_jobs_in_progress(database)?;
                Ok::<_, String>((changed, pending))
            })
            .await;
            match result {
                Ok(Ok((changed, pending))) => {
                    polling = pending;
                    if changed {
                        crate::download_queue::notify(&app);
                        crate::download_queue::kick(app.clone());
                    }
                    if pending {
                        crate::download_queue::schedule_installations(&app);
                    }
                }
                other => {
                    crate::application_log::failure("download_game_policy", format!("{other:?}"))
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn idle_policy_does_not_load_unused_settings() {
        let root = std::env::temp_dir().join(format!("legio-idle-policy-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&root).unwrap();
        database.with_connection(|c| {
            c.execute("INSERT OR REPLACE INTO settings (key,value) VALUES ('app_preferences','invalid JSON')",[]).map_err(database_error)?;
            Ok(())
        }).unwrap();
        assert!(database.settings().is_err());
        let queue = DownloadQueueState::new(Ok(root.clone()), "test").unwrap();
        assert!(!sync(&database, &GameLaunchManager::default(), &queue).unwrap());
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn removed_update_target_fails_only_its_job() {
        let root =
            std::env::temp_dir().join(format!("legio-removed-target-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&root).unwrap();
        let manifest = br#"{"schemaVersion":1,"generatedAt":"2026-09-22T00:00:00Z","verified":[{"steamAppId":400,"name":"Portal","release":{"version":"1","publishedAt":"2026-09-22T00:00:00Z"},"download":{"url":"https://example.invalid/portal.zip","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","sizeBytes":10}}],"unverified":[]}"#;
        database.with_connection(|c| {
            c.execute("INSERT INTO download_sources (id, url, manifest, fetched_at) VALUES ('test-source', 'https://example.invalid/games.json', ?1, 1)", [manifest.as_slice()]).map_err(database_error)?;
            Ok(())
        }).unwrap();
        for _ in 0..2 {
            crate::download_queue::enqueue(
                &database,
                400,
                "https://example.invalid/portal.zip",
                "1",
                false,
            )
            .unwrap();
        }
        let ids: Vec<String> = database
            .with_connection(|c| {
                let mut query = c
                    .prepare("SELECT id FROM downloads ORDER BY queue_position")
                    .map_err(database_error)?;
                query
                    .query_map([], |row| row.get(0))
                    .map_err(database_error)?
                    .collect::<Result<_, _>>()
                    .map_err(database_error)
            })
            .unwrap();
        let (update, other) = (&ids[0], &ids[1]);
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE downloads SET target_game_id = ?2 WHERE id = ?1",
                    params![update, uuid::Uuid::new_v4().to_string()],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        let queue = DownloadQueueState::new(Ok(root.clone()), "test").unwrap();

        assert!(sync(&database, &GameLaunchManager::default(), &queue).unwrap());

        let row = |id: &str| {
            database
                .with_connection(|c| {
                    c.query_row(
                        "SELECT status, error FROM downloads WHERE id = ?1",
                        [id],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                    )
                    .map_err(database_error)
                })
                .unwrap()
        };
        assert_eq!(
            row(update),
            (
                "failed".to_owned(),
                Some("Update target is unavailable: game was not found".to_owned())
            )
        );
        assert_eq!(row(other), ("queued".to_owned(), None));
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }
}
