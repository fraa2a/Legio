use std::{
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::game_lifecycle::{GameLaunchManager, TransferReservation};
use crate::{database::DatabaseState, download_queue::DownloadQueueState};

const COUNTDOWN: Duration = Duration::from_secs(30);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(target_os = "linux")]
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Off,
    Waiting,
    Countdown {
        ends_at: Instant,
    },
    /// Countdown expired; waiting for the final lock-checked busy/cancel handoff.
    Firing,
    /// Keep work blocked after the OS accepts shutdown, unless Legio is still here later.
    Committed {
        release_at: Instant,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Idle,
    Started,
    Interrupted,
    Expired,
    Fire,
}

struct Schedule {
    phase: Phase,
    error: Option<String>,
}

impl Schedule {
    fn arm(&mut self, busy: bool) -> Result<(), String> {
        if matches!(self.phase, Phase::Committed { .. }) {
            return Err("Automatic shutdown is already in progress".to_owned());
        }
        if !busy {
            return Err("There are no downloads waiting to complete".to_owned());
        }
        self.phase = Phase::Waiting;
        self.error = None;
        Ok(())
    }

    fn disarm(&mut self) -> Result<(), String> {
        if matches!(self.phase, Phase::Committed { .. }) {
            return Err("Automatic shutdown is already in progress".to_owned());
        }
        self.phase = Phase::Off;
        self.error = None;
        Ok(())
    }

    fn tick(&mut self, busy: bool, now: Instant) -> Step {
        match (self.phase, busy) {
            (Phase::Committed { release_at }, _) if now >= release_at => {
                self.phase = Phase::Off;
                Step::Expired
            }
            (Phase::Off | Phase::Firing | Phase::Committed { .. }, _) => Step::Idle,
            (Phase::Waiting, true) => Step::Idle,
            (Phase::Waiting, false) => {
                self.phase = Phase::Countdown {
                    ends_at: now + COUNTDOWN,
                };
                Step::Started
            }
            (Phase::Countdown { .. }, true) => {
                self.phase = Phase::Waiting;
                Step::Interrupted
            }
            (Phase::Countdown { ends_at }, false) if now >= ends_at => {
                self.phase = Phase::Firing;
                Step::Fire
            }
            (Phase::Countdown { .. }, false) => Step::Idle,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QueueShutdownStatus {
    phase: &'static str,
    remaining_seconds: Option<u64>,
    error: Option<String>,
}

pub struct QueueShutdownState(Mutex<Schedule>);

impl Default for QueueShutdownState {
    fn default() -> Self {
        Self(Mutex::new(Schedule {
            phase: Phase::Off,
            error: None,
        }))
    }
}

impl QueueShutdownState {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Schedule>, String> {
        self.0
            .lock()
            .map_err(|_| "Shutdown schedule lock was poisoned".to_owned())
    }

    /// Once power-off commits, no new work can start.
    pub(crate) fn admit_work<T>(
        &self,
        admit: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let mut schedule = self.lock()?;
        if matches!(schedule.phase, Phase::Committed { .. }) {
            return Err("Automatic shutdown is already in progress".to_owned());
        }
        let result = admit()?;
        if matches!(schedule.phase, Phase::Countdown { .. } | Phase::Firing) {
            schedule.phase = Phase::Waiting;
        }
        Ok(result)
    }

    fn reserve_transfer(
        &self,
        manager: &GameLaunchManager,
        game_id: &str,
        check: impl FnOnce(&GameLaunchManager) -> Result<(), String>,
    ) -> Result<TransferReservation, String> {
        self.admit_work(|| {
            let _operation = manager.operation()?;
            check(manager)?;
            manager.reserve_transfer(game_id)
        })
    }

    fn status(&self) -> Result<QueueShutdownStatus, String> {
        let schedule = self.lock()?;
        let now = Instant::now();
        Ok(match schedule.phase {
            Phase::Off => QueueShutdownStatus {
                phase: "off",
                remaining_seconds: None,
                error: schedule.error.clone(),
            },
            Phase::Waiting => QueueShutdownStatus {
                phase: "waiting",
                remaining_seconds: None,
                error: None,
            },
            Phase::Countdown { ends_at } => QueueShutdownStatus {
                phase: "countdown",
                remaining_seconds: Some(
                    ends_at.saturating_duration_since(now).as_secs_f64().ceil() as u64,
                ),
                error: None,
            },
            Phase::Firing | Phase::Committed { .. } => QueueShutdownStatus {
                phase: "countdown",
                remaining_seconds: Some(0),
                error: None,
            },
        })
    }
}

pub(crate) fn admit_transfer(
    app: &AppHandle,
    game_id: &str,
    check: impl FnOnce(&GameLaunchManager) -> Result<(), String>,
) -> Result<TransferReservation, String> {
    let reservation = app.state::<QueueShutdownState>().reserve_transfer(
        &app.state::<GameLaunchManager>(),
        game_id,
        check,
    )?;
    publish(app);
    Ok(reservation)
}

/// True while downloads, game launches or reserved transfers block shutdown.
fn is_busy(app: &AppHandle) -> Result<bool, String> {
    let database = app.state::<DatabaseState>();
    if crate::download_queue::has_unfinished_work(
        &app.state::<DownloadQueueState>(),
        database.database()?,
    )? {
        return Ok(true);
    }
    Ok(
        match app.try_state::<crate::game_lifecycle::GameLaunchManager>() {
            Some(manager) => manager.blocks_shutdown()?,
            None => false,
        },
    )
}

fn publish(app: &AppHandle) {
    let result = app
        .state::<QueueShutdownState>()
        .status()
        .and_then(|status| {
            app.emit("queue-shutdown-changed", status)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = result {
        crate::application_log::failure("publish_queue_shutdown", error);
    }
}

fn notify_countdown(app: &AppHandle) {
    let language = match app
        .state::<DatabaseState>()
        .database()
        .and_then(|database| database.settings())
    {
        Ok(settings) => settings.language,
        Err(error) => {
            crate::application_log::failure("read_shutdown_notification_language", error);
            return;
        }
    };
    if let Err(error) = app
        .notification()
        .builder()
        .title(language.text("Spegnimento automatico", "Automatic shutdown"))
        .body(language.text(
            "Il computer si spegnerà tra 30 secondi.",
            "The computer will shut down in 30 seconds.",
        ))
        .show()
    {
        crate::application_log::failure("show_shutdown_notification", error);
    }
}

#[cfg(target_os = "linux")]
const POWER_OFF_COMMANDS: &[&[&str]] = &[&["systemctl", "poweroff"], &["shutdown", "-P", "now"]];
#[cfg(target_os = "windows")]
const POWER_OFF_COMMANDS: &[&[&str]] = &[&["shutdown", "/s", "/t", "0"]];

#[cfg(target_os = "linux")]
fn run(request: &mut Command) -> Result<std::process::Output, String> {
    crate::process_output::capture(request, COMMAND_TIMEOUT).map_err(str::to_owned)
}

// The Windows command returns as soon as the shutdown is requested.
#[cfg(not(target_os = "linux"))]
fn run(request: &mut Command) -> Result<std::process::Output, String> {
    request.output().map_err(|error| error.to_string())
}

fn power_off() -> Result<(), String> {
    power_off_with(run)
}

fn power_off_with(
    mut runner: impl FnMut(&mut Command) -> Result<std::process::Output, String>,
) -> Result<(), String> {
    let mut last = "No shutdown command is available".to_owned();
    for command in POWER_OFF_COMMANDS {
        let Some((program, arguments)) = command.split_first() else {
            continue;
        };
        let mut request = Command::new(program);
        request.args(arguments);
        match runner(&mut request) {
            Ok(output) if output.status.success() => return Ok(()),
            Ok(output) => {
                last = format!(
                    "{program} exited with {}: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            Err(error) => last = format!("{program} failed: {error}"),
        }
    }
    Err(last)
}

#[derive(Debug, PartialEq, Eq)]
enum FireOutcome {
    Cancelled,
    Interrupted,
    Fired,
}

fn commit_power_off(
    state: &QueueShutdownState,
    check_busy: impl FnOnce() -> bool,
    execute: impl FnOnce() -> Result<(), String>,
) -> Result<FireOutcome, String> {
    {
        let mut schedule = state.lock()?;
        if schedule.phase != Phase::Firing {
            return Ok(FireOutcome::Cancelled);
        }
        if check_busy() {
            schedule.phase = Phase::Waiting;
            return Ok(FireOutcome::Interrupted);
        }
        schedule.phase = Phase::Committed {
            release_at: Instant::now() + SHUTDOWN_GRACE,
        };
    }
    if let Err(error) = execute() {
        let mut schedule = state.lock()?;
        schedule.phase = Phase::Off;
        schedule.error = Some(error);
    }
    Ok(FireOutcome::Fired)
}

/// One evaluation under the schedule lock, so a concurrent disable or enable is
/// ordered with the decision to power off.
fn step(app: &AppHandle) -> Result<Step, String> {
    let state = app.state::<QueueShutdownState>();
    let mut schedule = state.lock()?;
    if matches!(schedule.phase, Phase::Off | Phase::Committed { .. }) {
        return Ok(schedule.tick(false, Instant::now()));
    }
    // A failed read keeps the machine on.
    let busy = is_busy(app).unwrap_or_else(|error| {
        crate::application_log::failure("check_queue_shutdown", error);
        true
    });
    Ok(schedule.tick(busy, Instant::now()))
}

async fn evaluate(app: &AppHandle) {
    let worker = app.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || step(&worker)).await;
    match outcome {
        Ok(Ok(Step::Idle)) => {}
        Ok(Ok(Step::Expired)) => publish(app),
        Ok(Ok(Step::Started)) => {
            crate::application_log::state_change("queue_shutdown", "countdown started");
            notify_countdown(app);
            publish(app);
        }
        Ok(Ok(Step::Interrupted)) => {
            crate::application_log::state_change(
                "queue_shutdown",
                "countdown interrupted by new work",
            );
            publish(app);
        }
        Ok(Ok(Step::Fire)) => {
            let worker = app.clone();
            let outcome = tauri::async_runtime::spawn_blocking(move || {
                commit_power_off(
                    &worker.state::<QueueShutdownState>(),
                    || {
                        is_busy(&worker).unwrap_or_else(|error| {
                            crate::application_log::failure("check_queue_shutdown", error);
                            true
                        })
                    },
                    || {
                        crate::application_log::state_change("queue_shutdown", "powering off");
                        power_off()
                    },
                )
            })
            .await;
            match outcome {
                Ok(Ok(FireOutcome::Cancelled)) => {
                    crate::application_log::state_change(
                        "queue_shutdown",
                        "shutdown cancelled before power off",
                    );
                }
                Ok(Ok(FireOutcome::Interrupted)) => {
                    crate::application_log::state_change(
                        "queue_shutdown",
                        "countdown interrupted by new work",
                    );
                    publish(app);
                }
                Ok(Ok(FireOutcome::Fired)) => {
                    if let Ok(status) = app.state::<QueueShutdownState>().status()
                        && let Some(error) = status.error
                    {
                        crate::application_log::failure("queue_shutdown_power_off", &error);
                    }
                    publish(app);
                }
                Ok(Err(error)) => crate::application_log::failure("queue_shutdown", error),
                Err(error) => crate::application_log::failure("queue_shutdown", error),
            }
        }
        Ok(Err(error)) => crate::application_log::failure("queue_shutdown", error),
        Err(error) => crate::application_log::failure("queue_shutdown", error),
    }
}

pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            evaluate(&app).await;
        }
    });
}

#[tauri::command]
pub async fn get_queue_shutdown(app: AppHandle) -> Result<QueueShutdownStatus, String> {
    app.state::<QueueShutdownState>().status()
}

#[tauri::command]
pub async fn set_queue_shutdown(
    app: AppHandle,
    enabled: bool,
) -> Result<QueueShutdownStatus, String> {
    let worker = app.clone();
    let status = tauri::async_runtime::spawn_blocking(move || {
        let state = worker.state::<QueueShutdownState>();
        let mut schedule = state.lock()?;
        if enabled {
            schedule.arm(is_busy(&worker)?)?;
        } else {
            schedule.disarm()?;
        }
        drop(schedule);
        state.status()
    })
    .await
    .map_err(|error| format!("Shutdown schedule task failed: {error}"))??;
    crate::application_log::state_change(
        "queue_shutdown",
        if enabled { "enabled" } else { "disabled" },
    );
    publish(&app);
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule() -> Schedule {
        Schedule {
            phase: Phase::Off,
            error: None,
        }
    }

    #[test]
    fn refuses_to_arm_without_pending_work() {
        let mut schedule = schedule();
        assert!(schedule.arm(false).is_err());
        assert_eq!(schedule.phase, Phase::Off);
    }

    #[test]
    fn disarmed_schedule_never_fires() {
        let mut schedule = schedule();
        let start = Instant::now();
        assert_eq!(schedule.tick(false, start), Step::Idle);
        assert_eq!(schedule.tick(false, start + COUNTDOWN * 2), Step::Idle);
    }

    #[test]
    fn fires_only_after_a_full_idle_countdown() {
        let mut schedule = schedule();
        let start = Instant::now();
        schedule.arm(true).unwrap();
        assert_eq!(schedule.tick(true, start), Step::Idle);
        assert_eq!(schedule.tick(false, start), Step::Started);
        assert_eq!(
            schedule.tick(false, start + COUNTDOWN - Duration::from_secs(1)),
            Step::Idle
        );
        assert_eq!(schedule.tick(false, start + COUNTDOWN), Step::Fire);
        assert_eq!(schedule.phase, Phase::Firing);
        assert_eq!(schedule.tick(false, start + COUNTDOWN * 2), Step::Idle);
    }

    #[test]
    fn new_work_restarts_the_wait_with_a_fresh_countdown() {
        let mut schedule = schedule();
        let start = Instant::now();
        schedule.arm(true).unwrap();
        assert_eq!(schedule.tick(false, start), Step::Started);
        assert_eq!(
            schedule.tick(true, start + Duration::from_secs(10)),
            Step::Interrupted
        );
        let resumed = start + Duration::from_secs(20);
        assert_eq!(schedule.tick(false, resumed), Step::Started);
        assert_eq!(schedule.tick(false, start + COUNTDOWN), Step::Idle);
        assert_eq!(schedule.tick(false, resumed + COUNTDOWN), Step::Fire);
    }

    #[test]
    fn disarm_before_commit_prevents_power_off() {
        let state = QueueShutdownState(Mutex::new(Schedule {
            phase: Phase::Firing,
            error: None,
        }));
        state.lock().unwrap().disarm().unwrap();
        let mut ran = false;
        let outcome = commit_power_off(
            &state,
            || false,
            || {
                ran = true;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(outcome, FireOutcome::Cancelled);
        assert!(!ran);
        assert_eq!(state.lock().unwrap().phase, Phase::Off);
    }

    #[test]
    fn new_work_at_handoff_aborts_power_off_and_resumes_waiting() {
        let state = QueueShutdownState(Mutex::new(Schedule {
            phase: Phase::Firing,
            error: None,
        }));
        let mut ran = false;
        let outcome = commit_power_off(
            &state,
            || true,
            || {
                ran = true;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(outcome, FireOutcome::Interrupted);
        assert!(!ran);
        assert_eq!(state.lock().unwrap().phase, Phase::Waiting);
    }

    #[test]
    fn disarm_is_rejected_after_point_of_no_return() {
        let state = QueueShutdownState(Mutex::new(Schedule {
            phase: Phase::Firing,
            error: None,
        }));
        let mut observed_committed = false;
        let mut disarm_rejected = false;
        let outcome = commit_power_off(
            &state,
            || false,
            || {
                let mut schedule = state.lock().unwrap();
                observed_committed = matches!(schedule.phase, Phase::Committed { .. });
                disarm_rejected = schedule.disarm().is_err();
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(outcome, FireOutcome::Fired);
        assert!(observed_committed);
        assert!(disarm_rejected);
        let mut schedule = state.lock().unwrap();
        assert!(schedule.arm(true).is_err());
        assert_eq!(schedule.tick(false, Instant::now()), Step::Idle);
        assert_eq!(
            schedule.tick(false, Instant::now() + SHUTDOWN_GRACE),
            Step::Expired
        );
        assert_eq!(schedule.phase, Phase::Off);
    }

    #[test]
    fn power_off_uses_fake_command_runner_without_shutting_down() {
        let mut programs = Vec::new();
        let result = power_off_with(|command| {
            programs.push(command.get_program().to_string_lossy().into_owned());
            Err("simulated runner failure".to_owned())
        });
        assert!(result.is_err());
        assert!(!programs.is_empty());
    }

    #[test]
    fn transfer_respects_shutdown_commit() {
        let state = QueueShutdownState::default();
        let manager = GameLaunchManager::new();
        let reserve = || state.reserve_transfer(&manager, "game", |_| Ok(()));
        state.lock().unwrap().phase = Phase::Firing;
        let outcome = commit_power_off(
            &state,
            || manager.blocks_shutdown().unwrap(),
            || {
                assert!(reserve().is_err());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(outcome, FireOutcome::Fired);
        assert!(reserve().is_err());
        state
            .lock()
            .unwrap()
            .tick(false, Instant::now() + SHUTDOWN_GRACE);
        state.lock().unwrap().phase = Phase::Firing;
        commit_power_off(&state, || false, || Err("simulated failure".into())).unwrap();
        assert_eq!(state.lock().unwrap().phase, Phase::Off);
        drop(reserve().unwrap());

        state.lock().unwrap().phase = Phase::Firing;
        let _reservation = reserve().unwrap();
        assert!(manager.blocks_shutdown().unwrap());
        let outcome = commit_power_off(&state, || false, || panic!("unexpected shutdown")).unwrap();
        assert_eq!(outcome, FireOutcome::Cancelled);
        assert_eq!(state.lock().unwrap().phase, Phase::Waiting);
    }

    #[test]
    fn admission_coordinates_with_committed_shutdown() {
        let state = QueueShutdownState::default();
        {
            let mut schedule = state.lock().unwrap();
            schedule.phase = Phase::Firing;
        }

        let committed_outcome = commit_power_off(
            &state,
            || false,
            || {
                let err = state.admit_work(|| Ok(())).unwrap_err();
                assert!(err.contains("shutdown"), "{err}");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(committed_outcome, FireOutcome::Fired);

        {
            let mut schedule = state.lock().unwrap();
            schedule.phase = Phase::Firing;
        }
        let admitted = state.admit_work(|| Ok(42)).unwrap();
        assert_eq!(admitted, 42);
        assert_eq!(state.lock().unwrap().phase, Phase::Waiting);
    }
}
