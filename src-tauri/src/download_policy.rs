use crate::{
    database::{Database, DatabaseState},
    download_queue::{
        DownloadQueueState, DownloadStatus, PauseReason,
        store::{self, PolicyRow, PolicyTransition},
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

/// What the policy knows besides the jobs themselves.
struct PolicyInputs<'a> {
    /// Any game is running, including one an update targets.
    playing: bool,
    /// Update targets that are running or share files with a running game.
    blocked: &'a HashSet<String>,
    /// Update targets that cannot be checked, with the error to report.
    unavailable: &'a HashMap<String, String>,
    automatic_updates: bool,
    download_while_playing: bool,
}

/// Decides how the game policy moves each job. Pure, so the rules can be tested
/// without a database or running games.
fn decide(jobs: &[PolicyRow], inputs: &PolicyInputs<'_>) -> Vec<PolicyTransition> {
    let mut transitions = Vec::new();
    let mut restored_priority = false;
    for job in jobs {
        let id = job.id.clone();
        if let Some(error) = job
            .target
            .as_ref()
            .and_then(|game| inputs.unavailable.get(game))
        {
            transitions.push(PolicyTransition::Fail {
                id,
                error: error.clone(),
            });
            continue;
        }
        let held_by_game = job
            .target
            .as_ref()
            .is_some_and(|game| inputs.blocked.contains(game));
        let reason = if held_by_game {
            Some(PauseReason::GameRunning)
        } else if job.automatic && !inputs.automatic_updates {
            Some(PauseReason::AutomaticDisabled)
        } else if inputs.playing && !inputs.download_while_playing && !job.manual {
            Some(PauseReason::Playing)
        } else {
            None
        };
        let paused = job.status == DownloadStatus::Paused;
        let previous = job.pause_reason;
        // A game hold the user confirmed by pausing stays as a user pause once the game closes.
        if paused && previous == Some(PauseReason::GameRunning) && !job.interrupted && !held_by_game
        {
            transitions.push(PolicyTransition::ClearHold { id });
            continue;
        }
        match reason {
            // A user pause wins over every reason except a running target.
            Some(reason) if paused && previous.is_none() && reason != PauseReason::GameRunning => {}
            Some(reason) if paused && previous == Some(reason) => {}
            Some(reason) => transitions.push(PolicyTransition::Hold {
                id,
                reason,
                interrupted: reason == PauseReason::GameRunning && (!paused || previous.is_some()),
            }),
            None if previous.is_some() => {
                restored_priority |= job.interrupted;
                transitions.push(PolicyTransition::Release {
                    id,
                    promote: job.interrupted,
                });
            }
            None => {}
        }
    }
    if restored_priority {
        let stopped: Vec<String> = transitions
            .iter()
            .filter_map(|transition| match transition {
                PolicyTransition::Fail { id, .. } | PolicyTransition::Hold { id, .. } => {
                    Some(id.clone())
                }
                _ => None,
            })
            .collect();
        for job in jobs {
            if job.status == DownloadStatus::Downloading && !stopped.contains(&job.id) {
                transitions.push(PolicyTransition::Yield { id: job.id.clone() });
            }
        }
    }
    transitions
}

/// Transfers the transitions stop, so the queue can interrupt them.
fn interruptions(jobs: &[PolicyRow], transitions: &[PolicyTransition]) -> Vec<String> {
    transitions
        .iter()
        .filter_map(|transition| match transition {
            PolicyTransition::Fail { id, .. }
            | PolicyTransition::Hold { id, .. }
            | PolicyTransition::Yield { id } => Some(id),
            PolicyTransition::ClearHold { .. } | PolicyTransition::Release { .. } => None,
        })
        .filter(|id| {
            jobs.iter()
                .any(|job| &job.id == *id && job.status == DownloadStatus::Downloading)
        })
        .cloned()
        .collect()
}

pub(crate) fn sync(
    database: &Database,
    manager: &GameLaunchManager,
    queue: &DownloadQueueState,
) -> Result<bool, String> {
    let _operation = manager.operation()?;
    let playing = manager
        .list()?
        .iter()
        .any(|state| state.status != GameStatus::Idle);
    let jobs = store::policy_jobs(database)?;
    if jobs.is_empty() {
        return Ok(false);
    }
    let settings = database.settings()?;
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
    let transitions = decide(
        &jobs,
        &PolicyInputs {
            playing: playing || !blocked.is_empty(),
            blocked: &blocked,
            unavailable: &unavailable,
            automatic_updates: settings.automatic_game_updates,
            download_while_playing: settings.download_while_playing,
        },
    );
    store::apply_policy(database, &transitions)?;
    for id in interruptions(&jobs, &transitions) {
        queue.interrupt(&id)?;
    }
    Ok(!transitions.is_empty())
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
    use crate::database::database_error;
    use rusqlite::params;

    fn job(status: DownloadStatus, pause_reason: Option<PauseReason>) -> PolicyRow {
        PolicyRow {
            id: "job".to_owned(),
            target: Some("game".to_owned()),
            status,
            pause_reason,
            manual: false,
            automatic: false,
            interrupted: false,
        }
    }

    #[test]
    fn decision_table() {
        use DownloadStatus::{Downloading, Paused, Queued};
        use PauseReason::{AutomaticDisabled, GameRunning, Playing};
        let id = || "job".to_owned();
        let hold = |reason, interrupted| PolicyTransition::Hold {
            id: id(),
            reason,
            interrupted,
        };
        let interrupted = |mut row: PolicyRow| {
            row.interrupted = true;
            row
        };
        let manual = |mut row: PolicyRow| {
            row.manual = true;
            row
        };
        let automatic = |mut row: PolicyRow| {
            row.automatic = true;
            row
        };
        // (job, target running, any game playing, expected transition)
        let cases = [
            (job(Queued, None), false, false, None),
            (
                job(Downloading, None),
                true,
                true,
                Some(hold(GameRunning, true)),
            ),
            (
                job(Paused, None),
                true,
                true,
                Some(hold(GameRunning, false)),
            ),
            (
                job(Paused, Some(Playing)),
                true,
                true,
                Some(hold(GameRunning, true)),
            ),
            (job(Paused, Some(GameRunning)), true, true, None),
            (job(Queued, None), false, true, Some(hold(Playing, false))),
            (manual(job(Queued, None)), false, true, None),
            (job(Paused, None), false, true, None),
            (job(Paused, Some(Playing)), false, true, None),
            (
                automatic(job(Queued, None)),
                false,
                false,
                Some(hold(AutomaticDisabled, false)),
            ),
            (
                job(Paused, Some(Playing)),
                false,
                false,
                Some(PolicyTransition::Release {
                    id: id(),
                    promote: false,
                }),
            ),
            (
                job(Paused, Some(GameRunning)),
                false,
                false,
                Some(PolicyTransition::ClearHold { id: id() }),
            ),
            (
                interrupted(job(Paused, Some(GameRunning))),
                false,
                false,
                Some(PolicyTransition::Release {
                    id: id(),
                    promote: true,
                }),
            ),
        ];
        for (index, (row, target_running, playing, expected)) in cases.into_iter().enumerate() {
            let blocked = if target_running {
                HashSet::from(["game".to_owned()])
            } else {
                HashSet::new()
            };
            let inputs = PolicyInputs {
                playing,
                blocked: &blocked,
                unavailable: &HashMap::new(),
                // Automatic updates are off so only `automatic` rows are held for it.
                automatic_updates: false,
                download_while_playing: false,
            };
            assert_eq!(
                decide(&[row], &inputs),
                expected.into_iter().collect::<Vec<_>>(),
                "case {index}"
            );
        }
    }

    #[test]
    fn released_priority_stops_other_transfers_and_failed_targets_interrupt() {
        let mut held = job(DownloadStatus::Paused, Some(PauseReason::GameRunning));
        held.interrupted = true;
        let mut running = job(DownloadStatus::Downloading, None);
        running.id = "running".to_owned();
        running.target = None;
        let mut broken = job(DownloadStatus::Downloading, None);
        broken.id = "broken".to_owned();
        broken.target = Some("missing".to_owned());
        let jobs = [held, running, broken];
        let unavailable = HashMap::from([("missing".to_owned(), "gone".to_owned())]);
        let transitions = decide(
            &jobs,
            &PolicyInputs {
                playing: false,
                blocked: &HashSet::new(),
                unavailable: &unavailable,
                automatic_updates: true,
                download_while_playing: true,
            },
        );
        assert_eq!(
            transitions,
            [
                PolicyTransition::Release {
                    id: "job".to_owned(),
                    promote: true
                },
                PolicyTransition::Fail {
                    id: "broken".to_owned(),
                    error: "gone".to_owned()
                },
                PolicyTransition::Yield {
                    id: "running".to_owned()
                },
            ]
        );
        assert_eq!(interruptions(&jobs, &transitions), ["broken", "running"]);
    }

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
            let offer = crate::download_queue::DownloadOffer::resolve(
                &database,
                400,
                "https://example.invalid/portal.zip",
                "1",
                None,
                false,
            )
            .unwrap();
            crate::download_queue::enqueue(
                &database,
                crate::download_queue::NewDownload {
                    offer,
                    update: None,
                    library_id: None,
                },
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
