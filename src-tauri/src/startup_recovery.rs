use std::{collections::BTreeMap, time::Instant};

use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::watch;

#[derive(Clone)]
enum Status {
    Pending,
    Ready(Vec<String>),
    Failed(String),
}

pub(crate) struct StartupRecovery {
    status: watch::Sender<Status>,
}

impl StartupRecovery {
    pub(crate) fn new() -> Self {
        Self {
            status: watch::channel(Status::Pending).0,
        }
    }

    fn finish(&self, result: Result<Vec<String>, String>) {
        self.status.send_replace(match result {
            Ok(warnings) => Status::Ready(warnings),
            Err(error) => Status::Failed(format!("Startup recovery failed: {error}")),
        });
    }

    fn require_ready(&self) -> Result<(), String> {
        match &*self.status.borrow() {
            Status::Ready(_) => Ok(()),
            Status::Pending => Err("Startup recovery is still in progress".to_owned()),
            Status::Failed(error) => Err(error.clone()),
        }
    }

    async fn wait(&self) -> Result<Vec<String>, String> {
        let mut status = self.status.subscribe();
        loop {
            let current = status.borrow_and_update().clone();
            match current {
                Status::Ready(warnings) => return Ok(warnings),
                Status::Failed(error) => return Err(error),
                Status::Pending => {}
            }
            status
                .changed()
                .await
                .map_err(|_| "Startup recovery notifications stopped".to_owned())?;
        }
    }
}

pub(crate) fn require_ready<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    match app.try_state::<StartupRecovery>() {
        Some(state) => state.require_ready(),
        #[cfg(test)]
        None => Ok(()),
        #[cfg(not(test))]
        None => Err("Startup recovery state is unavailable".to_owned()),
    }
}

pub(crate) async fn wait<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    warnings(app).await.map(|_| ())
}

/// Waits for recovery and returns the warnings of the steps that failed.
pub(crate) async fn warnings<R: Runtime>(app: &AppHandle<R>) -> Result<Vec<String>, String> {
    match app.try_state::<StartupRecovery>() {
        Some(state) => state.wait().await,
        #[cfg(test)]
        None => Ok(Vec::new()),
        #[cfg(not(test))]
        None => Err("Startup recovery state is unavailable".to_owned()),
    }
}

#[derive(Default)]
pub(crate) struct RecoveryTimings(BTreeMap<&'static str, StepTiming>);

#[derive(Default)]
struct StepTiming {
    duration_ms: f64,
    entities: usize,
    calls: usize,
}

impl RecoveryTimings {
    pub(crate) fn record(&mut self, step: &'static str, started: Instant, entities: usize) {
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let timing = self.0.entry(step).or_default();
        timing.duration_ms += elapsed_ms;
        timing.entities += entities;
        timing.calls += 1;
    }

    pub(crate) fn measure<T>(
        timings: Option<&mut Self>,
        step: &'static str,
        run: impl FnOnce() -> T,
        count: impl FnOnce(&T) -> usize,
    ) -> T {
        let Some(timings) = timings else { return run() };
        let started = Instant::now();
        let result = run();
        timings.record(step, started, count(&result));
        result
    }

    // Each fixed key maps to elapsed milliseconds, entities, and calls, in that order.
    fn summary(&self) -> String {
        self.0
            .iter()
            .map(|(step, timing)| {
                format!(
                    "{step}={:.3},{},{}",
                    timing.duration_ms, timing.entities, timing.calls
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

// Counts reported by completed operations; failures retain their duration and call count.
pub(crate) fn completed(result: &Result<usize, String>) -> usize {
    result.as_ref().copied().unwrap_or_default()
}

fn record(warnings: &mut Vec<String>, step: &str, result: Result<usize, String>) {
    if let Err(error) = result {
        warnings.push(format!("{step}: {error}"));
    }
}

// Only an unavailable database is fatal; every other step runs and reports its failure.
fn recover(app: &AppHandle, timings: &mut RecoveryTimings) -> Result<Vec<String>, String> {
    let state = app.state::<crate::database::DatabaseState>();
    let database = state.database()?;
    let mut warnings = Vec::new();
    record(
        &mut warnings,
        "Game transfer recovery",
        RecoveryTimings::measure(
            Some(timings),
            "game_transfer",
            || crate::game_transfer::recover(database),
            completed,
        ),
    );
    record(
        &mut warnings,
        "Mod profile swap recovery",
        RecoveryTimings::measure(
            Some(timings),
            "mod_swap",
            || {
                app.path()
                    .app_data_dir()
                    .map_err(|error| error.to_string())
                    .and_then(|data| {
                        let paths = crate::modding::paths::ModdingPaths::new(&data);
                        crate::modding::exchange_commands::recover_profile_swaps(database, &paths)
                    })
            },
            completed,
        ),
    );
    record(
        &mut warnings,
        "Game folder adoption",
        RecoveryTimings::measure(
            Some(timings),
            "game_folder_adoption",
            || crate::game_library::adopt_existing(database),
            completed,
        ),
    );
    let started = Instant::now();
    let libraries = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())
        .and_then(|data| database.storage_root(&data))
        .map(|storage| crate::game_library::initialize(database, &storage, timings));
    timings.record("game_library", started, completed(&libraries));
    record(&mut warnings, "Game library loading", libraries);
    let started = Instant::now();
    let downloads = crate::download_queue::start(app.clone(), timings);
    timings.record("download_recovery", started, completed(&downloads));
    record(&mut warnings, "Download recovery", downloads);
    Ok(warnings)
}

pub(crate) fn start(app: AppHandle, mut timings: RecoveryTimings) {
    tauri::async_runtime::spawn(async move {
        let worker = app.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            let result = recover(&worker, &mut timings);
            crate::application_log::state_change("startup_recovery_metrics", &timings.summary());
            result
        })
        .await
        .map_err(|error| format!("Recovery task failed: {error}"))
        .and_then(|result| result);
        match &result {
            Ok(warnings) => {
                for warning in warnings {
                    crate::application_log::failure("startup_recovery", warning);
                }
            }
            Err(error) => crate::application_log::failure("startup_recovery", error),
        }
        let ready = result.is_ok();
        app.state::<StartupRecovery>().finish(result);
        if ready {
            crate::game_updates::start(app);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn summary_counts() {
        let mut timings = RecoveryTimings::default();
        let result =
            RecoveryTimings::measure(Some(&mut timings), "library_lock", || Ok(3), completed);
        assert_eq!(result, Ok(3));
        let error = "private path, title and token".to_owned();
        let result = RecoveryTimings::measure(
            Some(&mut timings),
            "library_lock",
            || Err(error.clone()),
            completed,
        );
        assert_eq!(result, Err(error));
        let summary = timings.summary();
        let fields = summary
            .strip_prefix("library_lock=")
            .unwrap()
            .split(',')
            .collect::<Vec<_>>();
        assert!(fields[0].parse::<f64>().unwrap() >= 0.0);
        assert_eq!(fields[1..], ["3", "2"]);
    }

    #[tokio::test]
    async fn pending_recovery_blocks_operations_and_releases_all_waiters_when_ready() {
        let recovery = StartupRecovery::new();
        assert!(
            recovery
                .require_ready()
                .unwrap_err()
                .contains("in progress")
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(20), recovery.wait())
                .await
                .is_err()
        );
        let complete = async {
            tokio::task::yield_now().await;
            recovery.finish(Ok(Vec::new()));
        };
        let (first, second, ()) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(recovery.wait(), recovery.wait(), complete)
        })
        .await
        .unwrap();
        first.unwrap();
        second.unwrap();
        recovery.require_ready().unwrap();
        recovery.wait().await.unwrap();
    }

    #[tokio::test]
    async fn failed_steps_become_warnings_and_operations_stay_available() {
        let recovery = StartupRecovery::new();
        let mut warnings = Vec::new();
        record(&mut warnings, "Transfer", Err("drive offline".to_owned()));
        record(&mut warnings, "Adoption", Ok(0));
        record(&mut warnings, "Downloads", Err("stage locked".to_owned()));
        recovery.finish(Ok(warnings));
        recovery.require_ready().unwrap();
        assert_eq!(
            recovery.wait().await.unwrap(),
            ["Transfer: drive offline", "Downloads: stage locked"]
        );
    }

    #[tokio::test]
    async fn status_keeps_errors_separate() {
        use crate::commands::get_startup_recovery_status;

        let app = tauri::test::mock_builder()
            .manage(StartupRecovery::new())
            .manage(crate::StartupLaunch::default())
            .manage(crate::data_transfer::ImportFailure(Some(
                "import failed".to_owned(),
            )))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let recovery = app.state::<StartupRecovery>();
        let handle = app.handle();
        let mut pending = std::pin::pin!(get_startup_recovery_status(handle.clone()));
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut pending)
                .await
                .is_err()
        );
        recovery.finish(Err("marker conflict".to_owned()));
        assert_eq!(
            serde_json::to_value(pending.await.unwrap()).unwrap(),
            serde_json::json!({
                "startupWarnings": ["import failed"],
                "recoveryError": "Startup recovery failed: marker conflict",
                "startupLaunchError": null,
                "revision": 1,
            })
        );
    }

    #[tokio::test]
    async fn status_tracks_shortcut_failure() {
        use crate::commands::get_startup_recovery_status;

        let app = tauri::test::mock_builder()
            .manage(StartupRecovery::new())
            .manage(crate::StartupLaunch::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        app.state::<StartupRecovery>()
            .finish(Ok(vec!["stage locked".to_owned()]));
        let handle = app.handle();
        let before = get_startup_recovery_status(handle.clone()).await.unwrap();
        *app.state::<crate::StartupLaunch>().error.lock().unwrap() =
            Some("shortcut failed".to_owned());
        let after = get_startup_recovery_status(handle.clone()).await.unwrap();
        assert_eq!(serde_json::to_value(before).unwrap()["revision"], 1);
        assert_eq!(
            serde_json::to_value(after).unwrap(),
            serde_json::json!({
                "startupWarnings": ["stage locked"],
                "recoveryError": null,
                "startupLaunchError": "shortcut failed",
                "revision": 2,
            })
        );
    }

    #[tokio::test]
    async fn recovery_failure_is_retained_for_operations_and_late_waiters() {
        let recovery = StartupRecovery::new();
        recovery.finish(Err("marker conflict".to_owned()));
        assert_eq!(
            recovery.wait().await.unwrap_err(),
            "Startup recovery failed: marker conflict"
        );
        assert_eq!(
            recovery.require_ready().unwrap_err(),
            "Startup recovery failed: marker conflict"
        );
    }
}
