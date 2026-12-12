use crate::{
    database::{Database, DatabaseState, Game},
    download_queue::{
        DownloadQueueState, DownloadStatus, PauseReason,
        store::{self, PolicyRow, PolicyTransition},
    },
    game_lifecycle::{GameLaunchManager, GameStatus},
    game_process::ProcessPathSnapshot,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::watch;

const WATCHDOG_INTERVAL: Duration = Duration::from_secs(5);

fn shares_root(game: &Game, root: &Path) -> bool {
    game.installation_root.as_deref().map(Path::new) == Some(root)
        || game
            .executable_path
            .as_deref()
            .is_some_and(|path| Path::new(path).starts_with(root))
}

fn managed_busy(
    database: &Database,
    manager: &GameLaunchManager,
    game_id: &str,
    root: Option<&Path>,
) -> Result<bool, String> {
    for state in manager.list()? {
        if state.status == GameStatus::Idle {
            continue;
        }
        if state.game_id == game_id {
            return Ok(true);
        }
        if let Some(root) = root
            && let Ok(other) = database.game(&state.game_id)
            && shares_root(&other, root)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn busy(
    database: &Database,
    manager: &GameLaunchManager,
    game_id: &str,
) -> Result<bool, String> {
    let game = database.game(game_id)?;
    let root = game.installation_root.as_deref().map(std::path::Path::new);
    if managed_busy(database, manager, game_id, root)? {
        return Ok(true);
    }
    if let Some(root) = root {
        return external_busy(root);
    }
    Ok(false)
}

pub(crate) fn external_busy(root: &std::path::Path) -> Result<bool, String> {
    Ok(!crate::game_process::pids_in_directory(root)?.is_empty())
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

fn cached_target_busy(
    active: &HashMap<String, Option<Game>>,
    game_id: &str,
    root: Option<&Path>,
    external: bool,
) -> bool {
    external
        || active.contains_key(game_id)
        || root.is_some_and(|root| {
            active
                .values()
                .flatten()
                .any(|game| shares_root(game, root))
        })
}

pub(crate) fn sync(
    database: &Database,
    manager: &GameLaunchManager,
    queue: &DownloadQueueState,
) -> Result<bool, String> {
    let jobs = store::policy_jobs(database)?;
    if jobs.is_empty() {
        return Ok(false);
    }
    let targets: HashSet<_> = jobs
        .iter()
        .filter_map(|job| job.target.as_deref())
        .collect();
    // Run OS process enumeration before acquiring the global launch operations mutex.
    let mut snapshot = None;
    let mut root_checks = HashMap::new();
    let mut external_checks = HashMap::with_capacity(targets.len());
    for game_id in targets {
        let checked = database.game(game_id).and_then(|game| {
            let root = game.installation_root.map(PathBuf::from);
            let is_external_busy = match &root {
                Some(root) => root_checks
                    .entry(root.clone())
                    .or_insert_with(|| {
                        let canonical_root =
                            std::fs::canonicalize(root).map_err(|error| error.to_string())?;
                        snapshot
                            .get_or_insert_with(ProcessPathSnapshot::capture)
                            .as_ref()
                            .map(|snapshot| {
                                !snapshot.pids_in_canonical_root(&canonical_root).is_empty()
                            })
                            .map_err(String::clone)
                    })
                    .clone()?,
                None => false,
            };
            Ok((root, is_external_busy))
        });
        external_checks.insert(game_id, checked);
    }
    let _operation = manager.operation()?;
    let jobs = store::policy_jobs(database)?;
    if jobs.is_empty() {
        return Ok(false);
    }
    let settings = database.settings()?;
    let needs_paths = external_checks
        .values()
        .any(|check| matches!(check, Ok((Some(_), false))));
    let active: HashMap<_, _> = manager
        .list()?
        .into_iter()
        .filter(|state| state.status != GameStatus::Idle)
        .map(|state| {
            // A missing library row does not make the active game itself idle.
            let game = if needs_paths {
                database.game(&state.game_id).ok()
            } else {
                None
            };
            (state.game_id, game)
        })
        .collect();
    let mut blocked = HashSet::new();
    // A target that cannot be checked, such as a removed game or a deleted
    // folder, fails its own updates instead of stopping the whole queue.
    let mut unavailable = HashMap::new();
    let targets: HashSet<_> = jobs
        .iter()
        .filter_map(|job| job.target.as_deref())
        .collect();
    for game in targets {
        let check = match external_checks.get(game) {
            Some(Ok((root, is_external_busy))) => Ok(cached_target_busy(
                &active,
                game,
                root.as_deref(),
                *is_external_busy,
            )),
            Some(Err(error)) => Err(error.clone()),
            None => busy(database, manager, game),
        };
        match check {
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
            playing: !active.is_empty() || !blocked.is_empty(),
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
    manager.require_modifiable(database, game_id)?;
    let game = database.game(game_id)?;
    if let Some(root) = game.installation_root.as_deref().map(std::path::Path::new) {
        let root = dunce::canonicalize(root).map_err(|error| error.to_string())?;
        for other in database.games()? {
            if let Some(other_root) = other.installation_root.as_deref()
                && let Ok(other_root) = dunce::canonicalize(other_root)
                && (root.starts_with(&other_root) || other_root.starts_with(&root))
            {
                manager.require_modifiable(database, &other.id)?;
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
    if !database.settings()?.download_while_playing && manager.any_active()? {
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
    Ok(!database.settings()?.defer_extraction_while_playing || !manager.any_active()?)
}

async fn wait_for_wakeup(
    games: &mut watch::Receiver<()>,
    jobs: &mut watch::Receiver<()>,
    polling: bool,
) -> Result<(), watch::error::RecvError> {
    tokio::select! {
        result = games.changed() => result?,
        result = jobs.changed() => result?,
        () = tokio::time::sleep(WATCHDOG_INTERVAL), if polling => {},
    }
    // Fold both channels into one pass. Updates during the pass stay unseen.
    games.borrow_and_update();
    jobs.borrow_and_update();
    Ok(())
}

pub(crate) fn start<R: Runtime>(app: AppHandle<R>) -> tauri::async_runtime::JoinHandle<()> {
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
        loop {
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
            let polling = match result {
                Ok(Ok((changed, pending))) => {
                    if changed {
                        crate::download_queue::notify(&app);
                        crate::download_queue::kick(app.clone());
                    }
                    if pending {
                        crate::download_queue::schedule_installations(&app).await;
                    }
                    pending
                }
                other => {
                    crate::application_log::failure("download_game_policy", format!("{other:?}"));
                    true
                }
            };
            if wait_for_wakeup(&mut changes, &mut jobs, polling)
                .await
                .is_err()
            {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::database_error;
    use rusqlite::params;
    use tokio::time::{Instant, timeout};

    #[tokio::test(start_paused = true)]
    async fn events_wake_immediately() {
        let (game_event, mut games) = watch::channel(());
        let (job_event, mut jobs) = watch::channel(());
        let now = Instant::now();
        for event in [&job_event, &game_event] {
            event.send_replace(());
            wait_for_wakeup(&mut games, &mut jobs, true).await.unwrap();
            assert_eq!(Instant::now(), now);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn events_coalesce() {
        let (game_event, mut games) = watch::channel(());
        let (job_event, mut jobs) = watch::channel(());
        job_event.send_replace(());
        wait_for_wakeup(&mut games, &mut jobs, false).await.unwrap();

        // Events that arrive during sync or scheduling need one more pass.
        for _ in 0..3 {
            game_event.send_replace(());
            job_event.send_replace(());
        }
        let now = Instant::now();
        wait_for_wakeup(&mut games, &mut jobs, true).await.unwrap();
        assert_eq!(Instant::now(), now);
        assert!(
            timeout(
                WATCHDOG_INTERVAL / 2,
                wait_for_wakeup(&mut games, &mut jobs, true),
            )
            .await
            .is_err()
        );
    }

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

    fn test_directory() -> PathBuf {
        std::env::temp_dir().join(format!("legio-download-policy-{}", uuid::Uuid::new_v4()))
    }

    fn queue_pair(database: &Database, target: &str, other_target: Option<&str>) {
        store::TestDownload::new("update", DownloadStatus::Queued)
            .update_of(target)
            .insert(database)
            .unwrap();
        let other = store::TestDownload::new("other", DownloadStatus::Queued);
        let other = match other_target {
            Some(target) => other.update_of(target),
            None => other,
        };
        other.insert(database).unwrap();
    }

    fn insert_game(database: &Database, root: &Path) -> String {
        let game_id = uuid::Uuid::new_v4().to_string();
        database
            .with_connection(|c| {
                c.execute(
                    "INSERT INTO games (id, automatic_name, installation_root) VALUES (?1, ?1, ?2)",
                    params![game_id, root.to_str().unwrap()],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        game_id
    }

    fn row(database: &Database, id: &str) -> (String, Option<String>) {
        database
            .with_connection(|c| {
                c.query_row(
                    "SELECT status, error FROM downloads WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(database_error)
            })
            .unwrap()
    }

    #[test]
    fn removed_target() {
        let root = test_directory();
        let database = Database::open(&root).unwrap();
        queue_pair(&database, &uuid::Uuid::new_v4().to_string(), None);
        let queue = DownloadQueueState::new(Ok(root.clone()), "test").unwrap();

        assert!(sync(&database, &GameLaunchManager::default(), &queue).unwrap());
        assert_eq!(
            row(&database, "update"),
            (
                "failed".to_owned(),
                Some("Update target is unavailable: game was not found".to_owned())
            )
        );
        assert_eq!(row(&database, "other"), ("queued".to_owned(), None));
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn moved_root() {
        let root = test_directory();
        let database = Database::open(&root).unwrap();
        let old = root.join("old");
        let moved = root.join("moved");
        std::fs::create_dir(&old).unwrap();
        let old_game = insert_game(&database, &old);
        std::fs::rename(&old, &moved).unwrap();
        let moved_game = insert_game(&database, &moved);
        queue_pair(&database, &old_game, Some(&moved_game));
        let queue = DownloadQueueState::new(Ok(root.clone()), "test").unwrap();

        assert!(sync(&database, &GameLaunchManager::default(), &queue).unwrap());
        let (status, error) = row(&database, "update");
        assert_eq!(status, "failed");
        assert!(error.unwrap().starts_with("Update target is unavailable: "));
        assert_eq!(row(&database, "other"), ("queued".to_owned(), None));
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn watchdog_resumes_update() {
        use std::process::{Child, Stdio};

        struct ChildGuard(Child);

        impl Drop for ChildGuard {
            fn drop(&mut self) {
                if let Err(error) = self.0.kill().and_then(|()| self.0.wait()) {
                    eprintln!("Could not clean up watchdog test process: {error}");
                }
            }
        }

        let root = test_directory();
        let database = Database::open(&root).unwrap();
        let game_root = root.join("game");
        let sibling = root.join("game2");
        std::fs::create_dir(&game_root).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let game_id = insert_game(&database, &game_root);
        let sibling_id = insert_game(&database, &sibling);
        queue_pair(&database, &game_id, Some(&sibling_id));
        let manager = GameLaunchManager::default();
        let queue = DownloadQueueState::new(Ok(root.clone()), "test").unwrap();
        let snapshot = ProcessPathSnapshot::capture().unwrap();
        let canonical_root = std::fs::canonicalize(&game_root).unwrap();
        assert!(snapshot.pids_in_canonical_root(&canonical_root).is_empty());

        // Both children block on stdin without a console or a fixed lifetime.
        #[cfg(windows)]
        let mut command = {
            let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
            let executable = canonical_root.join("findstr.exe");
            std::fs::copy(system.join("System32").join("findstr.exe"), &executable).unwrap();
            let mut command = crate::background_process::command(executable);
            command.arg("legio-watchdog");
            command
        };
        #[cfg(target_os = "linux")]
        let mut command = std::process::Command::new("cat");
        let mut child = ChildGuard(
            command
                .current_dir(&canonical_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        // A successful spawn does not guarantee visibility to the OS process scan.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                panic!("Watchdog test process exited before detection: {status}");
            }
            if busy(&database, &manager, &game_id).unwrap() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Watchdog test process was not detected"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!processable(&database, &manager, "update").unwrap());
        assert!(snapshot.pids_in_canonical_root(&canonical_root).is_empty());
        assert!(sync(&database, &manager, &queue).unwrap());
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let jobs = store::policy_jobs(&database).unwrap();
        assert!(jobs.iter().any(|job| {
            job.id == "update" && job.pause_reason == Some(PauseReason::GameRunning)
        }));
        assert_eq!(row(&database, "other"), ("queued".to_owned(), None));

        // The unmanaged process exit publishes neither a game nor a queue event.
        let mut games = manager.subscribe_changes();
        let mut jobs = queue.policy_changes.subscribe();
        let polling = store::has_jobs_in_progress(&database).unwrap();
        assert!(polling);
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let now = Instant::now();
                wait_for_wakeup(&mut games, &mut jobs, polling)
                    .await
                    .unwrap();
                assert_eq!(Instant::now() - now, WATCHDOG_INTERVAL);
            });
        assert!(sync(&database, &manager, &queue).unwrap());
        assert_eq!(row(&database, "update"), ("queued".to_owned(), None));
        assert!(processable(&database, &manager, "update").unwrap());
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn managed_hold() {
        let root = test_directory();
        let database = Database::open(&root).unwrap();
        let running = insert_game(&database, &root);
        let game = database.game(&running).unwrap();
        let active = HashMap::from([(running.clone(), Some(game))]);
        assert!(cached_target_busy(&active, &running, None, false));
        assert!(!cached_target_busy(
            &active,
            "game",
            Some(&root.join("other")),
            false
        ));

        for (active, external) in [(&active, false), (&HashMap::new(), true)] {
            let blocked = cached_target_busy(active, "game", Some(&root), external);
            let blocked = blocked.then(|| "game".to_owned()).into_iter().collect();
            assert_eq!(
                decide(
                    &[job(DownloadStatus::Queued, None)],
                    &PolicyInputs {
                        playing: true,
                        blocked: &blocked,
                        unavailable: &HashMap::new(),
                        automatic_updates: true,
                        download_while_playing: true,
                    },
                ),
                [PolicyTransition::Hold {
                    id: "job".to_owned(),
                    reason: PauseReason::GameRunning,
                    interrupted: true,
                }],
            );
        }
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }
}
