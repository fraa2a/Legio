//! Decides how a game launches and plans the launch before it is reserved.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
#[cfg(windows)]
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[cfg(target_os = "linux")]
use tauri::Manager;
use tauri::{AppHandle, Runtime};

#[cfg(target_os = "linux")]
use super::compatibility_command;
use super::{GameLaunchManager, LaunchContext, validate_launch_arguments};
#[cfg(target_os = "linux")]
use super::{
    prefix::{game_compatdata_path, game_wine_prefix},
    validation::{validate_dll_overrides, validate_launch_environment},
};
#[cfg(target_os = "linux")]
use crate::compatibility_logs::CompatibilityLog;
#[cfg(target_os = "linux")]
use crate::database::EffectiveCompatibilityConfig;
use crate::database::{
    AppliedCompatibilityOptions, Database, Game, LaunchOverrides, NativeLaunchConfig,
};
#[cfg(target_os = "linux")]
use crate::runner_discovery::{self, InstalledRunner, RunnerKind};
use crate::{game_process, steam_local, steam_process, steam_switch};

// Covers starting Steam and signing in, which can wait for the user to enter credentials.
const STEAM_READY_TIMEOUT: Duration = Duration::from_secs(180);

/// How a game starts, decided once from its installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LaunchStrategy {
    /// A Steam-managed game, started by the Steam client.
    Steam { app_id: u32 },
    /// A native executable, started directly.
    Native,
    /// A Windows executable on Linux, started through a Proton or Wine runner.
    #[cfg(target_os = "linux")]
    Runner,
}

impl LaunchStrategy {
    pub(super) fn for_game(game: &Game) -> Result<Self, String> {
        if game.steam_install_path.is_some() {
            let app_id = game
                .steam_app_id
                .filter(|app_id| *app_id > 0)
                .ok_or_else(|| "This game has no valid Steam App ID".to_owned())?;
            return Ok(Self::Steam { app_id });
        }
        Self::for_manual_game(game)
    }

    /// A Windows executable, or one not chosen yet, runs through a compatibility runner.
    #[cfg(target_os = "linux")]
    fn for_manual_game(game: &Game) -> Result<Self, String> {
        let native = game
            .executable_path
            .as_deref()
            .is_some_and(|path| !has_exe_extension(Path::new(path)));
        Ok(if native { Self::Native } else { Self::Runner })
    }

    #[cfg(windows)]
    fn for_manual_game(_game: &Game) -> Result<Self, String> {
        Ok(Self::Native)
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn for_manual_game(_game: &Game) -> Result<Self, String> {
        Err("Launching manually added games is not available on this platform".to_owned())
    }

    /// The Steam App ID a launch reserves, so one app never starts twice.
    pub(super) fn steam_app_id(self) -> Option<u32> {
        match self {
            Self::Steam { app_id } => Some(app_id),
            _ => None,
        }
    }
}

/// Where a runner launch takes its compatibility runner from.
pub(super) enum RunnerSource {
    /// The configured runner, or the first installed one when none is configured.
    Installed,
    #[cfg(all(test, target_os = "linux"))]
    Given(InstalledRunner),
}

#[cfg(target_os = "linux")]
impl RunnerSource {
    fn select(self, config: &EffectiveCompatibilityConfig) -> Result<InstalledRunner, String> {
        match self {
            Self::Installed => match config
                .runner_path
                .as_deref()
                .filter(|path| !path.is_empty())
            {
                Some(path) => runner_discovery::resolve_runner(path),
                None => runner_discovery::discover()
                    .runners
                    .into_iter()
                    .next()
                    .ok_or_else(|| "No compatible Proton or Wine runner is installed".to_owned()),
            },
            #[cfg(test)]
            Self::Given(runner) => Ok(runner),
        }
    }
}

/// Everything a launch needs, resolved before the launch is reserved.
pub(super) struct LaunchPlan {
    pub(super) strategy: LaunchStrategy,
    pub(super) process_target: game_process::ProcessTarget,
    pub(super) applied_options: Option<AppliedCompatibilityOptions>,
    /// The compatibility prefix the launch uses, which no other game may use at the same time.
    pub(super) prefix: Option<PathBuf>,
    start: PlannedStart,
}

enum PlannedStart {
    Steam {
        arguments: Vec<String>,
        confirm_account_switch: bool,
        steam_log_path: PathBuf,
    },
    Native(NativeStart),
    #[cfg(target_os = "linux")]
    Runner(Box<RunnerStart>),
}

struct NativeStart {
    executable: PathBuf,
    config: NativeLaunchConfig,
    working_directory: PathBuf,
    steam_root: Option<PathBuf>,
    #[cfg(target_os = "linux")]
    token: String,
}

#[cfg(target_os = "linux")]
struct RunnerStart {
    runner: InstalledRunner,
    config: EffectiveCompatibilityConfig,
    applied_options: AppliedCompatibilityOptions,
    executable: PathBuf,
    working_directory: PathBuf,
    compat_data: PathBuf,
    wine_prefix: PathBuf,
    /// The Steam client the runner itself uses, for Launch via Steam and Online Fix.
    steam_root: Option<PathBuf>,
    steam_root_to_start: Option<PathBuf>,
    launch_via_steam: bool,
    token: String,
}

/// Reads the game's settings, applies the chosen launch profile and checks the
/// result. It writes nothing outside the compatibility prefix directories.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub(super) fn plan_launch<R: Runtime>(
    app: &AppHandle<R>,
    database: &Database,
    game: &Game,
    profile: Option<&LaunchOverrides>,
    confirm_account_switch: bool,
    runners: RunnerSource,
) -> Result<LaunchPlan, String> {
    match LaunchStrategy::for_game(game)? {
        LaunchStrategy::Steam { app_id } => {
            plan_steam(database, game, app_id, profile, confirm_account_switch)
        }
        LaunchStrategy::Native => plan_native(database, game, profile),
        #[cfg(target_os = "linux")]
        LaunchStrategy::Runner => plan_runner(app, database, game, profile, runners),
    }
}

fn plan_steam(
    database: &Database,
    game: &Game,
    app_id: u32,
    profile: Option<&LaunchOverrides>,
    confirm_account_switch: bool,
) -> Result<LaunchPlan, String> {
    let steam_root = steam_local::find_steam_root_for_game(game)?;
    let install_path = game
        .steam_install_path
        .as_deref()
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .ok_or_else(|| "This game has no available Steam installation".to_owned())?;
    let mut config = database.steam_launch_config(&game.id)?;
    if let Some(profile) = profile {
        config = profile.resolve_steam(config);
    }
    validate_launch_arguments(&config.arguments)?;
    Ok(LaunchPlan {
        strategy: LaunchStrategy::Steam { app_id },
        process_target: game_process::ProcessTarget::Steam {
            app_id,
            install_path,
        },
        applied_options: None,
        prefix: None,
        start: PlannedStart::Steam {
            arguments: config.arguments,
            confirm_account_switch,
            steam_log_path: steam_root.join("logs/console_log.txt"),
        },
    })
}

fn plan_native(
    database: &Database,
    game: &Game,
    profile: Option<&LaunchOverrides>,
) -> Result<LaunchPlan, String> {
    let executable = game
        .executable_path
        .as_deref()
        .ok_or_else(|| "This game has no selected executable".to_owned())?;
    let executable = dunce::canonicalize(executable)
        .map_err(|error| format!("Could not inspect game executable: {error}"))?;
    require_native_executable(&executable)?;
    let parent = executable
        .parent()
        .ok_or_else(|| "Game executable has no parent directory".to_owned())?;
    let game_directory = canonical_installation_root(game)?.unwrap_or_else(|| parent.to_path_buf());
    if !game_directory.is_dir() || !executable.starts_with(&game_directory) {
        return Err("Executable is outside the installation root".to_owned());
    }
    let mut config = database.native_launch_config(&game.id)?;
    if let Some(profile) = profile {
        config = profile.resolve_native(config);
    }
    validate_launch_arguments(&config.arguments)?;
    game_process::validate_environment_variables(&config.environment, "Launch environment")?;
    let steam_root = steam_client_to_start(database, game)?;
    let working_directory = game_working_directory(config.working_directory.as_deref(), parent)?;
    #[cfg(windows)]
    let process_target = game_process::ProcessTarget::Native {
        game_directory,
        started_after_ms: crate::database::now_milliseconds()?,
        launcher_pid: None,
        known_pids: Arc::default(),
    };
    // On Linux a native game is tracked by its launch token, the same way as a runner game.
    #[cfg(target_os = "linux")]
    let token = uuid::Uuid::new_v4().to_string();
    #[cfg(target_os = "linux")]
    let process_target = game_process::ProcessTarget::Runner {
        token: token.clone(),
        executable_path: executable.clone(),
        installation_root: Some(game_directory),
        launcher_pid: None,
    };
    Ok(LaunchPlan {
        strategy: LaunchStrategy::Native,
        process_target,
        applied_options: None,
        prefix: None,
        start: PlannedStart::Native(NativeStart {
            executable,
            config,
            working_directory,
            steam_root,
            #[cfg(target_os = "linux")]
            token,
        }),
    })
}

#[cfg(target_os = "linux")]
fn plan_runner<R: Runtime>(
    app: &AppHandle<R>,
    database: &Database,
    game: &Game,
    profile: Option<&LaunchOverrides>,
    runners: RunnerSource,
) -> Result<LaunchPlan, String> {
    let overrides = database.game_compatibility_overrides(&game.id)?;
    let launch_via_steam = overrides
        .launch_via_steam
        .unwrap_or(game.steam_app_id.is_some());
    let executable = game
        .executable_path
        .as_deref()
        .ok_or_else(|| "This manual game has no selected executable".to_owned())?;
    let executable = dunce::canonicalize(executable)
        .map_err(|error| format!("Could not inspect game executable: {error}"))?;
    if !executable.is_file() || !has_exe_extension(&executable) {
        return Err("Selected file is not a Windows executable".to_owned());
    }
    let mut config = database.effective_compatibility_config(&game.id)?;
    if let Some(profile) = profile {
        config = profile.resolve_compatibility(config);
    }
    let detected_online_fix = if overrides.online_fix.is_some() {
        false
    } else {
        crate::online_fix::detected(database, game)?
    };
    config.online_fix = crate::online_fix::enabled(
        game.steam_install_path.is_some(),
        overrides.online_fix,
        detected_online_fix,
    );
    let runner = runners.select(&config)?;
    if config
        .runner_path
        .as_deref()
        .is_none_or(|path| path.is_empty())
    {
        config.runner_path = Some(runner.path.clone());
    }
    if launch_via_steam && !matches!(runner.kind, RunnerKind::Proton | RunnerKind::GeProton) {
        return Err("Launch via Steam requires a Proton runner".to_owned());
    }
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Could not resolve application data directory: {error}"))?;
    validate_launch_arguments(&config.arguments_before)?;
    validate_launch_arguments(&config.arguments_after)?;
    validate_launch_environment(&config.environment)?;
    validate_dll_overrides(&config.dll_overrides)?;
    let working_directory = game_working_directory(
        config.working_directory.as_deref(),
        executable
            .parent()
            .ok_or_else(|| "Game executable has no parent directory".to_owned())?,
    )?;
    let compat_data = game_compatdata_path(
        &data_dir,
        &game.id,
        config.prefix_root.as_deref(),
        config.prefix_path.as_deref(),
    )?;
    let wine_prefix = game_wine_prefix(&compat_data, runner.kind)?;
    let steam_root = if config.online_fix || launch_via_steam {
        Some(steam_client_root()?)
    } else {
        None
    };
    // Launch via Steam and Online Fix always need Steam; otherwise the game's setting decides.
    let steam_root_to_start = match &steam_root {
        Some(root) => Some(root.clone()),
        None => steam_client_to_start(database, game)?,
    };
    let installation_root = canonical_installation_root(game)?;
    if installation_root
        .as_ref()
        .is_some_and(|root| !root.is_dir() || !executable.starts_with(root))
    {
        return Err("Executable is outside the installation root".to_owned());
    }
    let token = uuid::Uuid::new_v4().to_string();
    let applied_options = crate::compatibility_options::PreparedOptions::diagnostic(
        &runner,
        &config,
        launch_via_steam,
    );
    Ok(LaunchPlan {
        strategy: LaunchStrategy::Runner,
        process_target: game_process::ProcessTarget::Runner {
            token: token.clone(),
            installation_root,
            executable_path: executable.clone(),
            launcher_pid: None,
        },
        applied_options: Some(applied_options.clone()),
        prefix: Some(wine_prefix.clone()),
        start: PlannedStart::Runner(Box::new(RunnerStart {
            runner,
            config,
            applied_options,
            executable,
            working_directory,
            compat_data,
            wine_prefix,
            steam_root,
            steam_root_to_start,
            launch_via_steam,
            token,
        })),
    })
}

/// What the launch worker runs to start the game.
pub(super) enum StartAction<R: Runtime> {
    Steam {
        app: AppHandle<R>,
        confirm_account_switch: bool,
        arguments: Vec<String>,
    },
    Command {
        command: Command,
        /// The Steam client to start and sign in to before the game starts.
        steam_root: Option<PathBuf>,
        failure: &'static str,
    },
}

impl<R: Runtime> StartAction<R> {
    pub(super) fn run(
        self,
        manager: &GameLaunchManager,
        game_id: &str,
        cancel: &AtomicBool,
    ) -> Result<Option<Child>, String> {
        match self {
            Self::Steam {
                app,
                confirm_account_switch,
                arguments,
            } => steam_switch::launch(&app, game_id, confirm_account_switch, &arguments, cancel)
                .map(|()| None),
            Self::Command {
                mut command,
                steam_root,
                failure,
            } => {
                if let Some(root) = steam_root.as_deref() {
                    steam_process::ensure_signed_in(
                        root,
                        STEAM_READY_TIMEOUT,
                        cancel,
                        &mut |wait| manager.set_steam_wait(game_id, wait),
                    )?;
                }
                steam_process::check_cancelled(cancel)?;
                command
                    .spawn()
                    .map(Some)
                    .map_err(|error| format!("{failure}: {error}"))
            }
        }
    }
}

impl LaunchPlan {
    /// Performs the launch's writes: deploys mod loaders and builds the command.
    /// Runs only once the launch is reserved.
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    pub(super) fn prepare_start<R: Runtime>(
        self,
        app: &AppHandle<R>,
        game: &Game,
        manager: &GameLaunchManager,
        mut context: LaunchContext,
    ) -> Result<(StartAction<R>, LaunchContext), String> {
        let mod_plan = prepare_mod_launch(app, game)?;
        let start = match self.start {
            PlannedStart::Steam {
                mut arguments,
                confirm_account_switch,
                steam_log_path,
            } => {
                if let Some(plan) = mod_plan {
                    arguments.extend(plan.arguments);
                }
                context.steam_log_path = Some(steam_log_path);
                StartAction::Steam {
                    app: app.clone(),
                    confirm_account_switch,
                    arguments,
                }
            }
            PlannedStart::Native(mut native) => {
                if let Some(plan) = mod_plan {
                    native.config.arguments.extend(plan.arguments);
                }
                let mut command = crate::background_process::command(&native.executable);
                command
                    .args(&native.config.arguments)
                    .envs(&native.config.environment)
                    .current_dir(&native.working_directory)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                #[cfg(target_os = "linux")]
                command.env(game_process::LAUNCH_TOKEN_ENV, &native.token);
                StartAction::Command {
                    command,
                    steam_root: native.steam_root,
                    failure: "Could not start native game",
                }
            }
            #[cfg(target_os = "linux")]
            PlannedStart::Runner(runner) => {
                let steam_root = runner.steam_root_to_start.clone();
                let (command, compatibility_log) =
                    runner_command(app, game, manager, *runner, mod_plan)?;
                context.compatibility_log = compatibility_log;
                StartAction::Command {
                    command,
                    steam_root,
                    failure: "Could not start compatibility runner",
                }
            }
        };
        Ok((start, context))
    }
}

#[cfg(target_os = "linux")]
fn runner_command<R: Runtime>(
    app: &AppHandle<R>,
    game: &Game,
    manager: &GameLaunchManager,
    mut runner: RunnerStart,
    mod_plan: Option<crate::modding::launch::ModLaunchPlan>,
) -> Result<(Command, Option<CompatibilityLog>), String> {
    if let Some(plan) = mod_plan {
        runner.config.arguments_after.extend(plan.arguments);
        if plan.wine_dll_override {
            runner
                .config
                .dll_overrides
                .insert("winhttp".to_owned(), "n,b".to_owned());
        }
    }
    let mut command = compatibility_command::prepare(
        app,
        &game.id,
        &runner.runner,
        &runner.config,
        compatibility_command::LaunchPaths {
            executable: &runner.executable,
            working_directory: &runner.working_directory,
            compat_data: &runner.compat_data,
            wine_prefix: &runner.wine_prefix,
            steam_root: runner.steam_root.as_deref(),
        },
        runner.launch_via_steam,
    )?;
    command.env(game_process::LAUNCH_TOKEN_ENV, &runner.token);
    let created = manager
        .compatibility_logs_directory()
        .and_then(|log_directory| {
            CompatibilityLog::create(
                &log_directory,
                &game.id,
                &runner.compat_data,
                &runner.runner,
                &runner.config,
                &runner.applied_options,
                &command,
            )
        });
    let mut compatibility_log = match created {
        Ok(log) => Some(log),
        Err(error) => {
            manager.set_compatibility_log_error(&game.id, error)?;
            None
        }
    };
    if let Some(log) = compatibility_log.as_mut() {
        crate::compatibility_options::PreparedOptions::apply_debug_logging(
            &mut command,
            &runner.config,
            &runner.runner,
            log.state().directory(),
        );
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        manager.set_compatibility_log_state(&game.id, Some(log.state()))?;
    } else {
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }
    Ok((command, compatibility_log))
}

fn has_exe_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
}

#[cfg(windows)]
fn require_native_executable(executable: &Path) -> Result<(), String> {
    if !executable.is_file() || !has_exe_extension(executable) {
        return Err("Selected file is not a Windows executable".to_owned());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn require_native_executable(executable: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = std::fs::metadata(executable)
        .map_err(|error| format!("Could not inspect executable: {error}"))?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err("Selected native file is not executable".to_owned());
    }
    Ok(())
}

fn canonical_installation_root(game: &Game) -> Result<Option<PathBuf>, String> {
    game.installation_root
        .as_deref()
        .map(dunce::canonicalize)
        .transpose()
        .map_err(|error| format!("Could not inspect installation root: {error}"))
}

pub(super) fn game_working_directory(
    path: Option<&str>,
    game_directory: &Path,
) -> Result<PathBuf, String> {
    let Some(path) = path.filter(|path| !path.is_empty()) else {
        return Ok(game_directory.to_path_buf());
    };
    let path = Path::new(path);
    if !path.is_absolute() || path.to_string_lossy().chars().any(char::is_control) {
        return Err(
            "Working directory must be an absolute path without control characters".to_owned(),
        );
    }
    let path = dunce::canonicalize(path)
        .map_err(|error| format!("Could not resolve working directory: {error}"))?;
    if !path.is_dir() {
        return Err("Working directory is not a directory".to_owned());
    }
    Ok(path)
}

/// Mod launch plan with its loader arguments validated. May write into the game folder.
fn prepare_mod_launch<R: Runtime>(
    app: &AppHandle<R>,
    game: &Game,
) -> Result<Option<crate::modding::launch::ModLaunchPlan>, String> {
    let plan = crate::modding::launch::prepare_launch(app, game)?;
    if let Some(plan) = &plan {
        validate_launch_arguments(&plan.arguments)?;
    }
    Ok(plan)
}

/// The Steam client to start before a game with a Steam App ID, when the game's setting asks for it.
/// Without a local Steam client the game starts on its own, as there is nothing to open.
fn steam_client_to_start(database: &Database, game: &Game) -> Result<Option<PathBuf>, String> {
    if game.steam_app_id.is_none() || !database.start_steam_before_launch(&game.id)? {
        return Ok(None);
    }
    match steam_client_root() {
        Ok(root) => Ok(Some(root)),
        Err(error) => {
            crate::application_log::failure("start_steam_before_launch", error);
            Ok(None)
        }
    }
}

#[cfg(windows)]
fn steam_client_root() -> Result<PathBuf, String> {
    steam_local::default_steam_roots()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|root| dunce::canonicalize(root).ok())
        .find(|root| root.join("steam.exe").is_file())
        .ok_or_else(|| "No local Steam client installation was found".to_owned())
}

#[cfg(target_os = "linux")]
fn steam_client_root() -> Result<PathBuf, String> {
    steam_local::default_steam_roots()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|root| dunce::canonicalize(root).ok())
        .find(|root| {
            root.join("steamapps").is_dir()
                && (root.join("steam.sh").is_file() || root.join("steam").is_dir())
        })
        .ok_or_else(|| "Proton requires an available local Steam client installation".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(
        steam_app_id: Option<u32>,
        steam_install_path: Option<&str>,
        executable: Option<&str>,
    ) -> Game {
        Game {
            id: "00000000-0000-4000-8000-000000000001".to_owned(),
            steam_app_id,
            automatic_name: None,
            name_override: None,
            name: "Game".to_owned(),
            steam_install_path: steam_install_path.map(str::to_owned),
            steam_account_id: None,
            executable_path: executable.map(str::to_owned),
            installation_root: None,
        }
    }

    #[test]
    fn steam_installations_launch_through_steam() {
        assert_eq!(
            LaunchStrategy::for_game(&game(Some(400), Some("/steam/game"), None)).unwrap(),
            LaunchStrategy::Steam { app_id: 400 }
        );
        for app_id in [None, Some(0)] {
            assert_eq!(
                LaunchStrategy::for_game(&game(app_id, Some("/steam/game"), None)).unwrap_err(),
                "This game has no valid Steam App ID"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_runs_windows_executables_through_a_runner() {
        let strategy =
            |executable| LaunchStrategy::for_game(&game(Some(400), None, executable)).unwrap();
        assert_eq!(strategy(Some("/games/game.EXE")), LaunchStrategy::Runner);
        assert_eq!(strategy(None), LaunchStrategy::Runner);
        assert_eq!(strategy(Some("/games/game.sh")), LaunchStrategy::Native);
        assert_eq!(strategy(Some("/games/game")), LaunchStrategy::Native);
    }

    #[cfg(windows)]
    #[test]
    fn windows_starts_manual_games_directly() {
        assert_eq!(
            LaunchStrategy::for_game(&game(None, None, Some("C:\\games\\game.exe"))).unwrap(),
            LaunchStrategy::Native
        );
    }

    #[test]
    fn profile_replaces_base_launch_settings() {
        let directory = crate::test_support::TempDir::new();
        let database = Database::open(&directory).unwrap();
        let created = database
            .create_game(crate::database::CreateGameInput {
                name: "Game".into(),
                steam_app_id: None,
            })
            .unwrap();
        database
            .save_native_launch_config(
                &created.id,
                NativeLaunchConfig {
                    arguments: vec!["-base".to_owned()],
                    working_directory: None,
                    environment: [("BASE".to_owned(), "1".to_owned())].into(),
                },
            )
            .unwrap();
        // The test binary is a native executable on every platform.
        let executable = std::env::current_exe().unwrap();
        let game = Game {
            executable_path: Some(executable.to_string_lossy().into_owned()),
            ..created
        };
        let profile = LaunchOverrides {
            arguments: Some(vec!["-profile".to_owned()]),
            ..LaunchOverrides::default()
        };
        let plan = plan_native(&database, &game, Some(&profile)).unwrap();
        let PlannedStart::Native(native) = plan.start else {
            panic!("a native game plans a native start");
        };
        assert_eq!(native.config.arguments, ["-profile"]);
        assert_eq!(
            native.config.environment.get("BASE").map(String::as_str),
            Some("1")
        );
        let plan = plan_native(&database, &game, None).unwrap();
        let PlannedStart::Native(native) = plan.start else {
            panic!("a native game plans a native start");
        };
        assert_eq!(native.config.arguments, ["-base"]);
    }
}
