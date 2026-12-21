//! Follows a launch from the start request until the game exits.

use std::process::{Child, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::steam_log::{SteamLaunchLog, SteamLaunchProgress};
use super::strategy::LaunchStrategy;
use super::{GameLaunchManager, GameStatus, LaunchContext};
#[cfg(target_os = "linux")]
use crate::compatibility_logs::CompatibilityLog;
use crate::database::{Database, GameSession};
use crate::{game_process, steam_process};

const START_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(target_os = "linux")]
pub(super) const POLL_INTERVAL: Duration = Duration::from_millis(500);
#[cfg(windows)]
pub(super) const POLL_INTERVAL: Duration = Duration::from_secs(2);
const EXIT_GRACE: Duration = Duration::from_secs(3);
const SESSION_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const UNVERIFIED: &str =
    "Game status cannot be verified. Playtime is paused until the check works again.";
// On Windows, monotonic Instant advances during OS sleep/hibernate. Any single
// heartbeat gap beyond this threshold is treated as a suspend jump and clamped.
const MAX_HEARTBEAT_DELTA: Duration = Duration::from_secs(90);

impl GameLaunchManager {
    /// Starts the game with `launch`, waits for its process and follows it until it exits.
    /// Every way out returns the game to idle.
    pub(super) fn run_launch(
        &self,
        game_id: String,
        process_target: game_process::ProcessTarget,
        cancel: Arc<AtomicBool>,
        context: LaunchContext,
        launch: impl FnOnce(&AtomicBool) -> Result<Option<Child>, String>,
    ) {
        let LaunchContext {
            strategy,
            steam_log_path,
            session_database,
            #[cfg(target_os = "linux")]
            compatibility_log,
        } = context;
        let mut monitor = LaunchMonitor {
            manager: self,
            game_id,
            strategy,
            process_target,
            cancel,
            child: None,
            processes: game_process::ProcessMonitor::new(),
            watch: ProcessWatch::default(),
            session: None,
            finished: false,
            #[cfg(target_os = "linux")]
            compatibility_log,
        };
        let end = match monitor.wait_for_start(launch, steam_log_path.map(SteamLaunchLog::new)) {
            Ok(()) => monitor.watch_running(session_database),
            Err(end) => end,
        };
        monitor.finish(end);
    }
}

/// How a launch ended and what cleanup still has to report.
struct LaunchEnd {
    /// The stage named in the reported error.
    stage: Option<&'static str>,
    error: Option<String>,
    /// Stop the game's processes before returning to idle.
    stop_process: bool,
    /// Report errors from terminating the launcher process.
    report_cleanup: bool,
}

impl LaunchEnd {
    fn failed(stage: &'static str, error: impl Into<String>) -> Self {
        Self {
            stage: Some(stage),
            error: Some(error.into()),
            stop_process: false,
            report_cleanup: true,
        }
    }

    fn failed_without_stage(error: String) -> Self {
        Self {
            stage: None,
            error: Some(error),
            stop_process: false,
            report_cleanup: true,
        }
    }

    /// The launch was cancelled, so nothing is reported.
    fn cancelled() -> Self {
        Self {
            stage: None,
            error: None,
            stop_process: false,
            report_cleanup: false,
        }
    }

    /// The game's processes must be stopped; only stop and cleanup errors are reported.
    fn stopping(stage: Option<&'static str>) -> Self {
        Self {
            stage,
            error: None,
            stop_process: true,
            report_cleanup: true,
        }
    }

    /// The game exited on its own; only the launcher may still need terminating.
    fn exited() -> Self {
        Self {
            stage: Some("Stop"),
            error: None,
            stop_process: false,
            report_cleanup: true,
        }
    }

    fn message(self, stop_error: Option<String>, cleanup_error: Option<String>) -> Option<String> {
        let cleanup_error = cleanup_error.filter(|_| self.report_cleanup);
        let text = match self.error.or(stop_error) {
            Some(error) => append_cleanup_error(error, cleanup_error),
            None => cleanup_error?,
        };
        Some(match self.stage {
            Some(stage) => format!("{stage} stage failed: {text}"),
            None => text,
        })
    }
}

#[derive(Default)]
struct ProcessWatch {
    missing_since: Option<Instant>,
    failed: bool,
}

impl ProcessWatch {
    fn check_running(
        &mut self,
        stop: &AtomicBool,
        scan: impl FnOnce() -> Result<Vec<u32>, String>,
    ) -> Option<LaunchEnd> {
        let requested = stop.swap(false, Ordering::AcqRel);
        let result = scan();
        if requested {
            match &result {
                // Finish cleans up only the owned child and waits for its exit.
                Err(_) => return Some(LaunchEnd::exited()),
                Ok(pids) if pids.is_empty() => stop.store(true, Ordering::Release),
                Ok(_) => {}
            }
        }
        self.observe(result, Instant::now())
    }

    fn record_failure(&mut self, error: String) {
        self.missing_since = None;
        if !self.failed {
            crate::application_log::failure("game_process_monitor", error);
            self.failed = true;
        }
    }

    fn observe(&mut self, result: Result<Vec<u32>, String>, now: Instant) -> Option<LaunchEnd> {
        let pids = match result {
            Ok(pids) => pids,
            Err(error) => {
                self.record_failure(error);
                return None;
            }
        };
        self.failed = false;
        if !pids.is_empty() {
            self.missing_since = None;
            return None;
        }
        let since = self.missing_since.get_or_insert(now);
        (now.duration_since(*since) >= EXIT_GRACE).then(LaunchEnd::exited)
    }
}

struct LaunchMonitor<'a> {
    manager: &'a GameLaunchManager,
    game_id: String,
    strategy: LaunchStrategy,
    process_target: game_process::ProcessTarget,
    cancel: Arc<AtomicBool>,
    /// The launcher or runner process this launch started, until it exits.
    child: Option<Child>,
    processes: game_process::ProcessMonitor,
    watch: ProcessWatch,
    session: Option<SessionTracking>,
    finished: bool,
    #[cfg(target_os = "linux")]
    compatibility_log: Option<CompatibilityLog>,
}

impl LaunchMonitor<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn wait_for_start(
        &mut self,
        launch: impl FnOnce(&AtomicBool) -> Result<Option<Child>, String>,
        steam_log: Option<SteamLaunchLog>,
    ) -> Result<(), LaunchEnd> {
        if self.is_cancelled() {
            return Err(LaunchEnd::cancelled());
        }
        self.child = match launch(&self.cancel) {
            Ok(child) => child,
            Err(error) => {
                #[cfg(target_os = "linux")]
                if let Some(log) = self.compatibility_log.as_mut() {
                    log.record_launch_error(&error);
                }
                return Err(
                    if self.is_cancelled() && error == steam_process::LAUNCH_CANCELLED {
                        LaunchEnd::cancelled()
                    } else {
                        LaunchEnd::failed("Launch", error)
                    },
                );
            }
        };
        #[cfg(target_os = "linux")]
        self.capture_output()?;
        self.track_launcher()?;
        self.wait_for_game_process(steam_log)
    }

    #[cfg(target_os = "linux")]
    fn capture_output(&mut self) -> Result<(), LaunchEnd> {
        let Some(log) = self.compatibility_log.as_mut() else {
            return Ok(());
        };
        self.child
            .as_mut()
            .ok_or_else(|| "Compatibility runner did not return a process".to_owned())
            .and_then(|child| log.capture_output(child))
            .map_err(|error| LaunchEnd::failed("Diagnostics", error))
    }

    /// Records the launcher process, so the game's processes can be found through it.
    #[cfg(target_os = "linux")]
    fn track_launcher(&mut self) -> Result<(), LaunchEnd> {
        let Some(pid) = self.child.as_ref().map(Child::id) else {
            return Ok(());
        };
        let game_process::ProcessTarget::Runner { launcher_pid, .. } = &mut self.process_target
        else {
            return Ok(());
        };
        *launcher_pid = Some(pid);
        self.manager
            .set_process_target(&self.game_id, self.process_target.clone())
            .map_err(LaunchEnd::failed_without_stage)
    }

    /// Records the launcher process, so the game's processes can be found through it.
    #[cfg(windows)]
    fn track_launcher(&mut self) -> Result<(), LaunchEnd> {
        let Some(child) = self.child.as_ref() else {
            return Ok(());
        };
        let game_process::ProcessTarget::Native {
            launcher_pid,
            known_pids,
            ..
        } = &mut self.process_target
        else {
            return Ok(());
        };
        *launcher_pid = Some(child.id());
        if let Err(error) = game_process::record_native_launcher(child, known_pids) {
            crate::application_log::failure("record_native_launcher", error);
        }
        if let Err(error) = game_process::matching_pids(&self.process_target) {
            self.watch.record_failure(error);
        }
        self.manager
            .set_process_target(&self.game_id, self.process_target.clone())
            .map_err(LaunchEnd::failed_without_stage)
    }

    fn wait_for_game_process(
        &mut self,
        mut steam_log: Option<SteamLaunchLog>,
    ) -> Result<(), LaunchEnd> {
        let started = Instant::now();
        let mut last_scan = started;
        let mut verified_wait = Duration::ZERO;
        // On Linux a native game is tracked like a runner game, so only Windows waits for a launcher.
        let native_launcher = cfg!(windows) && self.strategy == LaunchStrategy::Native;
        let mut launcher_exited_at: Option<Instant> = None;
        let mut steam_progress = SteamLaunchProgress::default();
        let mut cancelled_without_process_since = None;
        loop {
            // Process discovery can lag behind a live native child.
            if native_launcher
                && !self.is_cancelled()
                && self
                    .child
                    .as_mut()
                    .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
            {
                return Ok(());
            }
            let result = self.processes.matching_pids(&self.process_target);
            let retry = result.is_err();
            let now = Instant::now();
            // Only consecutive successful checks establish how long the game was absent.
            if !retry && !self.watch.failed {
                verified_wait += now.duration_since(last_scan);
            }
            last_scan = now;
            if retry != self.watch.failed {
                self.manager.set_state(
                    &self.game_id,
                    GameStatus::Launching,
                    retry.then(|| UNVERIFIED.to_owned()),
                );
                if !retry {
                    self.watch.failed = false;
                    if launcher_exited_at.is_some() {
                        launcher_exited_at = Some(now);
                    }
                }
            }
            match result {
                Ok(pids) if !pids.is_empty() => {
                    if self.is_cancelled() {
                        return Err(LaunchEnd::stopping(Some("Stop")));
                    }
                    return Ok(());
                }
                Ok(_) => {}
                Err(error) => {
                    if self.child.is_none() {
                        if self.is_cancelled() {
                            return Err(LaunchEnd::cancelled());
                        }
                        if started.elapsed() >= START_TIMEOUT {
                            return Err(LaunchEnd::failed("Monitor", error));
                        }
                    }
                    self.watch.record_failure(error);
                }
            }
            if let (Some(log), LaunchStrategy::Steam { app_id }) = (&mut steam_log, self.strategy) {
                while let Some(event) = log.launch_event(app_id) {
                    if let Some(error) = steam_progress.observe(event) {
                        return Err(if self.is_cancelled() {
                            LaunchEnd::cancelled()
                        } else {
                            LaunchEnd::failed("Launch", error)
                        });
                    }
                }
            }
            #[cfg(target_os = "linux")]
            if let Some(log) = self.compatibility_log.as_ref() {
                log.cap_runner_log();
            }
            match self.poll_runner_exit() {
                Ok(Some(status)) => {
                    if !status.success() && !self.is_cancelled() {
                        let launcher = if native_launcher {
                            "native launcher"
                        } else {
                            "runner"
                        };
                        return Err(LaunchEnd::failed(
                            "Launch",
                            format!("{launcher} exited before the game started ({status})"),
                        ));
                    }
                    if native_launcher {
                        launcher_exited_at = Some(Instant::now());
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(LaunchEnd::failed(
                        "Monitor",
                        format!("could not wait for runner: {error}"),
                    ));
                }
            }
            if self.is_cancelled() && !matches!(self.strategy, LaunchStrategy::Steam { .. }) {
                return Err(LaunchEnd::stopping(Some("Cancel")));
            }
            if !retry && launcher_exited_at.is_some_and(|exited| exited.elapsed() >= EXIT_GRACE) {
                return Err(LaunchEnd::failed(
                    "Launch",
                    "native launcher exited without starting a detectable game process",
                ));
            }
            if self.is_cancelled()
                && steam_progress.completed
                && steam_progress.active_processes == 0
            {
                let since = cancelled_without_process_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= EXIT_GRACE {
                    return Err(LaunchEnd::cancelled());
                }
            } else {
                cancelled_without_process_since = None;
            }
            if !retry && verified_wait >= START_TIMEOUT {
                return Err(self.start_timeout(&steam_progress));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn start_timeout(&self, steam_progress: &SteamLaunchProgress) -> LaunchEnd {
        match self.strategy {
            LaunchStrategy::Steam { .. } if self.is_cancelled() => {
                if steam_progress.active_processes > 0 {
                    LaunchEnd::failed(
                        "Monitor",
                        "Steam did not confirm that the game launch stopped within two minutes",
                    )
                } else {
                    LaunchEnd::cancelled()
                }
            }
            LaunchStrategy::Steam { .. } => LaunchEnd::failed(
                "Monitor",
                "Steam did not start a detectable game process within two minutes",
            ),
            _ => LaunchEnd::failed(
                "Monitor",
                "compatibility runner did not start a detectable game process within two minutes",
            ),
        }
    }

    /// Marks the game running and follows it until its processes are gone.
    fn watch_running(&mut self, session_database: Option<Arc<Database>>) -> LaunchEnd {
        let mut running_error = None;
        self.session = session_database.and_then(|database| {
            match SessionTracking::start(database, &self.game_id) {
                Ok(session) => Some(session),
                Err(error) => {
                    running_error = Some(format!("Session tracking failed: {error}"));
                    None
                }
            }
        });
        if !self
            .manager
            .set_running(&self.game_id, running_error.clone())
        {
            // The launch was cancelled while the game started.
            return LaunchEnd::stopping(None);
        }
        let mut unverified = false;
        loop {
            if let Some(end) = self.watch.check_running(&self.cancel, || {
                self.processes.matching_pids(&self.process_target)
            }) {
                return end;
            }
            let now = Instant::now();
            let mut changed = self.watch.failed != unverified;
            unverified = self.watch.failed;
            if let Some(session) = self.session.as_mut()
                && let Err(error) =
                    session.observe(&self.watch, now, crate::database::now_milliseconds)
            {
                let message = append_cleanup_error(
                    format!("Session tracking failed: {error}"),
                    finish_session(&mut self.session),
                );
                running_error = combine_errors(running_error, Some(message));
                changed = true;
            }
            #[cfg(target_os = "linux")]
            if let Err(error) = self.poll_runner_exit() {
                self.child = None;
                running_error = combine_errors(
                    running_error,
                    Some(format!(
                        "Monitor stage failed: could not wait for compatibility runner: {error}"
                    )),
                );
                changed = true;
            }
            if changed {
                self.manager.set_state(
                    &self.game_id,
                    GameStatus::Running,
                    combine_errors(
                        unverified.then(|| UNVERIFIED.to_owned()),
                        running_error.clone(),
                    ),
                );
            }
            #[cfg(target_os = "linux")]
            if let Some(log) = self.compatibility_log.as_ref() {
                log.cap_runner_log();
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    /// Polls the launcher process and records its exit code once it has exited.
    fn poll_runner_exit(&mut self) -> std::io::Result<Option<ExitStatus>> {
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        let Some(status) = child.try_wait()? else {
            return Ok(None);
        };
        self.child = None;
        if let Some(code) = status.code() {
            self.manager.set_runner_exit_code(&self.game_id, code);
            #[cfg(target_os = "linux")]
            if let Some(log) = self.compatibility_log.as_mut() {
                log.record_exit_code(code);
            }
        }
        Ok(Some(status))
    }

    /// The single way out of a launch: stops what is left, ends the session and returns to idle.
    fn finish(mut self, end: LaunchEnd) {
        self.finished = true;
        let stop_error = if end.stop_process {
            game_process::stop(&self.process_target).err()
        } else {
            None
        };
        let cleanup_error = terminate_child(&mut self.child).err();
        let error = combine_errors(
            end.message(stop_error, cleanup_error),
            finish_session(&mut self.session),
        );
        self.manager
            .set_state(&self.game_id, GameStatus::Idle, error);
    }
}

impl Drop for LaunchMonitor<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if let Err(error) = terminate_child(&mut self.child) {
            crate::application_log::failure("launch_monitor_drop_terminate", error);
        }
        if let Some(error) = finish_session(&mut self.session) {
            crate::application_log::failure("launch_monitor_drop_session", error);
        }
        self.manager.set_state(
            &self.game_id,
            GameStatus::Idle,
            Some("Game launch monitor ended unexpectedly".to_owned()),
        );
    }
}

struct SessionTracking {
    database: Arc<Database>,
    session: GameSession,
    started: Instant,
    last_heartbeat: Instant,
    confirmed: Instant,
    gap: ScanGap,
}

#[derive(PartialEq, Eq)]
enum ScanGap {
    None,
    MissedScan,
    Paused,
}

impl SessionTracking {
    fn start(database: Arc<Database>, game_id: &str) -> Result<Self, String> {
        let now_wall_ms = crate::database::now_milliseconds()?;
        Self::start_at(database, game_id, now_wall_ms, Instant::now())
    }

    fn start_at(
        database: Arc<Database>,
        game_id: &str,
        now_wall_ms: i64,
        started: Instant,
    ) -> Result<Self, String> {
        let session = database.start_game_session(game_id, now_wall_ms)?;
        Ok(Self {
            database,
            session,
            started,
            last_heartbeat: started,
            confirmed: started,
            gap: ScanGap::None,
        })
    }

    // Only segment starts use wall-clock readings; intra-segment duration is monotonic.
    fn timestamp(&self) -> i64 {
        let elapsed = i64::try_from(self.confirmed.duration_since(self.started).as_millis())
            .unwrap_or(i64::MAX);
        self.session.started_at.saturating_add(elapsed)
    }

    fn pause(&mut self) -> Result<(), String> {
        if self.gap != ScanGap::Paused {
            self.database
                .end_game_session(&self.session, self.timestamp())?;
            self.gap = ScanGap::Paused;
        }
        Ok(())
    }

    fn observe(
        &mut self,
        watch: &ProcessWatch,
        now: Instant,
        wall_time: impl FnOnce() -> Result<i64, String>,
    ) -> Result<(), String> {
        if watch.failed || watch.missing_since.is_some() {
            // Open sessions accrue live playtime. Close a persistent gap after one retry.
            if self.gap == ScanGap::MissedScan {
                self.pause()?;
            } else if watch.failed && self.gap == ScanGap::None {
                self.gap = ScanGap::MissedScan;
            }
            return Ok(());
        }
        let delta = now.duration_since(self.last_heartbeat);
        if self.gap == ScanGap::Paused || delta > MAX_HEARTBEAT_DELTA {
            self.pause()?;
            *self = Self::start_at(
                Arc::clone(&self.database),
                &self.session.game_id,
                wall_time()?,
                now,
            )?;
            return Ok(());
        }
        if self.gap == ScanGap::MissedScan {
            // Discount a single failed poll without creating a new session.
            self.started += now.duration_since(self.confirmed);
            self.gap = ScanGap::None;
        }
        self.confirmed = now;
        if delta >= SESSION_HEARTBEAT_INTERVAL {
            self.database
                .heartbeat_game_session(&self.session, self.timestamp())?;
            self.last_heartbeat = now;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(), String> {
        self.pause()
    }
}

fn terminate_child(child: &mut Option<Child>) -> Result<(), String> {
    let Some(process) = child.as_mut() else {
        return Ok(());
    };
    match process.try_wait() {
        Ok(Some(_)) => {
            child.take();
            return Ok(());
        }
        Ok(None) => {}
        Err(error) => {
            let kill_error = process.kill().err();
            let wait_error = process.wait().err();
            if wait_error.is_none() {
                child.take();
            }
            return Err(format!(
                "Could not inspect runner process: {error}{}{}",
                kill_error
                    .map(|error| format!("; could not stop runner process: {error}"))
                    .unwrap_or_default(),
                wait_error
                    .map(|error| format!("; could not wait for runner process: {error}"))
                    .unwrap_or_default()
            ));
        }
    }
    let kill_error = process.kill().err();
    let wait_error = process.wait().err();
    if wait_error.is_none() {
        child.take();
    }
    match (kill_error, wait_error) {
        (None, None) => Ok(()),
        (kill_error, wait_error) => Err(format!(
            "{}{}",
            kill_error
                .map(|error| format!("Could not stop runner process: {error}"))
                .unwrap_or_default(),
            wait_error
                .map(|error| format!("; could not wait for runner process: {error}"))
                .unwrap_or_default()
        )),
    }
}

fn append_cleanup_error(error: String, cleanup_error: Option<String>) -> String {
    match cleanup_error {
        Some(cleanup_error) => format!("{error}; {cleanup_error}"),
        None => error,
    }
}

fn combine_errors(primary: Option<String>, secondary: Option<String>) -> Option<String> {
    match primary {
        Some(error) => Some(append_cleanup_error(error, secondary)),
        None => secondary,
    }
}

fn finish_session(session: &mut Option<SessionTracking>) -> Option<String> {
    session
        .take()
        .and_then(|session| session.finish().err())
        .map(|error| format!("Session tracking failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_survives_two_failed_scans() {
        let manager = GameLaunchManager::new();
        let target = game_process::ProcessTarget::Steam {
            app_id: 400,
            install_path: std::path::PathBuf::new(),
        };
        let cancel = manager
            .reserve_launch("game", Some(400), target, None, None)
            .unwrap();
        assert!(manager.set_running("game", None));
        let error = manager
            .stop_with("game", |_| Err("scan failed".into()))
            .unwrap_err();
        assert!(error.contains("may still be running"));
        let end = ProcessWatch::default()
            .check_running(&cancel, || Err("scan failed".into()))
            .unwrap();
        assert!(!end.stop_process);
        assert!(end.report_cleanup);
    }

    #[test]
    fn failed_scan_restarts_exit_grace() {
        let mut watch = ProcessWatch::default();
        let start = Instant::now();
        assert!(watch.observe(Ok(vec![]), start).is_none());
        let retry = start + EXIT_GRACE;
        assert!(watch.observe(Err("scan failed".into()), retry).is_none());
        assert!(watch.observe(Ok(vec![]), retry).is_none());
        assert!(watch.observe(Ok(vec![42]), retry).is_none());
        assert!(watch.observe(Ok(vec![]), retry).is_none());
        let end = watch.observe(Ok(vec![]), retry + EXIT_GRACE).unwrap();
        assert!(!end.stop_process);
        assert_eq!(end.message(None, None), None);
    }

    #[test]
    fn failed_scans_preserve_confirmed_playtime() {
        let directory = crate::test_support::TempDir::new();
        let database = Arc::new(Database::open(&directory).unwrap());
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Game".into(),
                steam_app_id: None,
            })
            .unwrap();
        let start = Instant::now();
        let mut tracking =
            SessionTracking::start_at(Arc::clone(&database), &game.id, 0, start).unwrap();
        let mut watch = ProcessWatch::default();
        let mut scan = |seconds, result| {
            let now = start + Duration::from_secs(seconds);
            let end = watch.observe(result, now);
            tracking
                .observe(&watch, now, || panic!("unexpected session split"))
                .unwrap();
            end
        };
        assert!(scan(25, Ok(vec![42])).is_none());
        assert!(scan(27, Err("scan failed".into())).is_none());
        assert!(scan(29, Ok(vec![42])).is_none());
        assert!(scan(35, Ok(vec![42])).is_none());
        assert!(scan(40, Ok(vec![42])).is_none());
        for seconds in [41, 65, 165] {
            assert!(scan(seconds, Err("scan failed".into())).is_none());
        }
        assert_eq!(
            database.playtime_summaries(165_000).unwrap()[0].total_milliseconds,
            36_000
        );
        assert!(scan(166, Ok(vec![])).is_none());
        assert!(scan(169, Ok(vec![])).is_some());
        tracking.finish().unwrap();
        let closed = database.playtime_summaries(169_000).unwrap();
        assert_eq!(closed[0].total_milliseconds, 36_000);
        assert_eq!(closed[0].active_sessions, 0);
    }

    #[test]
    fn tracking_records_monotonic_elapsed_time() {
        let directory = crate::test_support::TempDir::new();
        let database = Arc::new(Database::open(&directory).unwrap());
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Game".into(),
                steam_app_id: None,
            })
            .unwrap();
        let mut tracking = SessionTracking::start(Arc::clone(&database), &game.id).unwrap();
        tracking.started -= SESSION_HEARTBEAT_INTERVAL;
        tracking.last_heartbeat = tracking.started;
        tracking
            .observe(
                &ProcessWatch::default(),
                Instant::now(),
                crate::database::now_milliseconds,
            )
            .unwrap();
        let start = tracking.session.started_at;
        let active = database.playtime_summaries(start - 10_000).unwrap();
        assert!(active[0].total_milliseconds >= 30_000);
        tracking.finish().unwrap();
        let closed = database.playtime_summaries(start - 10_000).unwrap();
        assert!(closed[0].total_milliseconds >= active[0].total_milliseconds);
        assert_eq!(closed[0].active_sessions, 0);
    }

    #[test]
    fn suspend_across_midnight_splits_segments_for_live_final_and_daily_totals() {
        let directory = crate::test_support::TempDir::new();
        let database = Arc::new(Database::open(&directory).unwrap());
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Suspended".into(),
                steam_app_id: None,
            })
            .unwrap();
        let hour = 3_600_000i64;
        let day1_start = 24 * hour;
        let midnight = 48 * hour;
        let day2_end = 72 * hour;

        // Play 1 hour before midnight (22:30 -> 23:30), then suspend until 01:00 on Day 2.
        let mut tracking = SessionTracking::start_at(
            Arc::clone(&database),
            &game.id,
            midnight - 90 * 60_000,
            Instant::now(),
        )
        .unwrap();
        tracking.confirmed = tracking.started + Duration::from_secs(3600);
        database
            .heartbeat_game_session(&tracking.session, tracking.timestamp())
            .unwrap();

        // Resume at 01:00 on Day 2 after a 1.5-hour suspend gap.
        let resume_wall_ms = midnight + hour;
        tracking.last_heartbeat = tracking.confirmed;
        let resume = tracking.confirmed + Duration::from_secs(5400);
        tracking
            .observe(&ProcessWatch::default(), resume, || Ok(resume_wall_ms))
            .unwrap();

        // After 30 minutes of real post-resume play (01:30 on Day 2), live playtime matches
        // 1h (Day 1) + 30m (Day 2) = 1.5h, excluding the 1.5h sleep gap.
        let after_resume_play = resume_wall_ms + 30 * 60_000;
        let live = database.playtime_summaries(after_resume_play).unwrap();
        assert_eq!(live[0].total_milliseconds, 90 * 60_000);
        assert_eq!(live[0].active_sessions, 1);

        tracking.confirmed = tracking.started + Duration::from_secs(1800);
        tracking.finish().unwrap();
        let final_summary = database.playtime_summaries(after_resume_play).unwrap();
        assert_eq!(final_summary[0].total_milliseconds, 90 * 60_000);
        assert_eq!(final_summary[0].active_sessions, 0);

        let daily = crate::playtime_activity::daily_playtime(
            &database,
            &[day1_start, midnight, day2_end],
            after_resume_play,
        )
        .unwrap();
        assert_eq!(daily, vec![hour, 30 * 60_000]);
    }

    #[test]
    fn launch_end_reports_the_stage_with_cleanup_errors() {
        let cleanup = || Some("could not kill".to_owned());
        assert_eq!(
            LaunchEnd::failed("Monitor", "lost").message(None, cleanup()),
            Some("Monitor stage failed: lost; could not kill".to_owned())
        );
        assert_eq!(
            LaunchEnd::failed_without_stage("gone".to_owned()).message(None, None),
            Some("gone".to_owned())
        );
        assert_eq!(LaunchEnd::cancelled().message(None, cleanup()), None);
        assert_eq!(
            LaunchEnd::stopping(Some("Cancel")).message(Some("denied".to_owned()), cleanup()),
            Some("Cancel stage failed: denied; could not kill".to_owned())
        );
        assert_eq!(
            LaunchEnd::stopping(Some("Stop")).message(None, cleanup()),
            Some("Stop stage failed: could not kill".to_owned())
        );
        assert_eq!(LaunchEnd::exited().message(None, None), None);
    }
}
