use crate::database::{Database, DatabaseState, database_error};
use crate::game_lifecycle::GameLaunchManager;
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};

fn checked_target(database: &Database, id: &str, protected: &[PathBuf]) -> Result<PathBuf, String> {
    let game = database.game(id)?;
    if game.steam_install_path.is_some() {
        return Err("Uninstall Steam-managed games through Steam".into());
    }
    let recorded = Path::new(
        game.installation_root
            .as_deref()
            .ok_or("The game has no recorded installation directory")?,
    );
    if !recorded.is_absolute()
        || fs::symlink_metadata(recorded)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
    {
        return Err(
            "The installation directory must be an absolute path without a symbolic link".into(),
        );
    }
    let executable = Path::new(
        game.executable_path
            .as_deref()
            .ok_or("Select a game executable first")?,
    );
    let executable = match dunce::canonicalize(executable) {
        Ok(path) if path.is_file() => path,
        Ok(_) => return Err("The game executable is not a regular file".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let relative = executable
                .strip_prefix(recorded)
                .map_err(|_| "Executable is outside the recorded installation root")?;
            if relative.as_os_str().is_empty()
                || relative
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
            {
                return Err("Executable is outside the recorded installation root".into());
            }
            dunce::canonicalize(recorded)
                .map_err(|e| e.to_string())?
                .join(relative)
        }
        Err(error) => return Err(format!("Could not inspect game executable: {error}")),
    };
    let root =
        crate::game_library::installation_root(Some(&recorded.to_string_lossy()), &executable)?;
    if root.parent().is_none()
        || root.join(crate::library_manifest::FILE).exists()
        || protected.iter().any(|path| path.starts_with(&root))
    {
        return Err("This directory contains protected application or user files".into());
    }
    if is_system_directory(&root) {
        return Err("System directories cannot be uninstalled by Legio".into());
    }
    if overlaps_other_game(database, id, &root)? {
        return Err("Another library game shares this installation directory".into());
    }
    let libraries = database.with_connection(|connection| {
        let busy: bool = crate::download_queue::store::blocks_game_change(connection, id)? || connection.query_row("SELECT EXISTS(SELECT 1 FROM game_transfers WHERE game_id=?1) OR EXISTS(SELECT 1 FROM game_update_journals WHERE game_id=?1)", [id], |row| row.get(0)).map_err(database_error)?;
        if busy { return Err("Finish or cancel this game's download, update or transfer before uninstalling".into()); }
        let mut query = connection.prepare("SELECT root FROM game_libraries").map_err(database_error)?;
        query.query_map([], |row| row.get::<_, String>(0)).map_err(database_error)?.collect::<Result<Vec<_>, _>>().map_err(database_error)
    })?;
    let mut inside_library = false;
    for library in libraries {
        let library = match dunce::canonicalize(&library) {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                canonicalize_existing_prefix(Path::new(&library))?
            }
            Err(error) => {
                return Err(format!(
                    "Could not inspect a game library directory: {error}"
                ));
            }
        };
        if library.starts_with(&root) {
            return Err("A game library directory cannot be uninstalled".into());
        }
        inside_library |= root.parent() == Some(library.as_path());
    }
    // Only a folder directly inside a library is known to hold a single game; a manually
    // imported executable can sit in a shared folder such as ~/Applications.
    if !inside_library {
        return Err("This game is not stored in a library folder, so Legio cannot tell which files belong to it. Remove it from the library and delete its files manually".into());
    }
    if crate::download_policy::external_busy(&root)? {
        return Err("Close the game before uninstalling its files".into());
    }
    Ok(root)
}

/// Canonicalizes the longest existing ancestor and re-appends the missing tail, so paths that do
/// not exist yet compare equal to canonical ones (e.g. Windows short temp paths).
fn canonicalize_existing_prefix(path: &Path) -> Result<PathBuf, String> {
    let mut existing = path;
    let mut tail = Vec::new();
    loop {
        match dunce::canonicalize(existing) {
            Ok(mut canonical) => {
                canonical.extend(tail.iter().rev());
                return Ok(canonical);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match (existing.parent(), existing.file_name()) {
                    (Some(parent), Some(name)) => {
                        tail.push(name);
                        existing = parent;
                    }
                    _ => return Ok(path.to_path_buf()),
                }
            }
            Err(error) => return Err(format!("Could not inspect path: {error}")),
        }
    }
}

/// Whether `root` contains, or lies inside, a path recorded by another game.
pub(crate) fn overlaps_other_game(
    database: &Database,
    id: &str,
    root: &Path,
) -> Result<bool, String> {
    let root = canonicalize_existing_prefix(root)?;
    for other in database.games()? {
        if other.id == id {
            continue;
        }
        for path in [
            other.installation_root,
            other.steam_install_path,
            other.executable_path,
        ]
        .into_iter()
        .flatten()
        {
            let path = canonicalize_existing_prefix(Path::new(&path))?;
            if root.starts_with(&path) || path.starts_with(&root) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether `path` lies in an operating system directory that Legio must never write to or delete.
#[cfg(target_os = "linux")]
pub(crate) fn is_system_directory(path: &Path) -> bool {
    [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc",
        "/boot",
        "/proc",
        "/sys",
        "/dev",
        "/var/lib",
        "/var/cache",
        "/var/log",
    ]
    .iter()
    .any(|system| path.starts_with(system))
        || [
            "/opt",
            "/tmp",
            "/home",
            "/mnt",
            "/media",
            "/var",
            "/var/tmp",
            "/run",
            "/run/media",
        ]
        .iter()
        .any(|system| path == Path::new(system))
}

/// Whether `path` lies in an operating system directory that Legio must never write to or delete.
#[cfg(windows)]
pub(crate) fn is_system_directory(path: &Path) -> bool {
    std::env::var_os("SystemRoot").is_some_and(|system| {
        is_within_windows_directory(&path.to_string_lossy(), &system.to_string_lossy())
    })
}

// Windows paths ignore case and accept both separators, which Path::starts_with does not.
#[cfg(any(windows, test))]
fn is_within_windows_directory(path: &str, directory: &str) -> bool {
    let path = crate::game_process::normalize_windows_path(path);
    let directory = crate::game_process::normalize_windows_path(directory);
    path == directory
        || path
            .strip_prefix(&directory)
            .is_some_and(|rest| rest.starts_with('\\'))
}

fn remove_installation(
    database: &Database,
    id: &str,
    expected: &Path,
    protected: &[PathBuf],
) -> Result<(), String> {
    let root = resumable_target(database, id, protected)?;
    if root != expected {
        return Err(
            "The installation directory changed. Close the dialog and confirm the new directory"
                .into(),
        );
    }
    database.with_connection(|connection| {
        connection.execute("INSERT INTO game_uninstalls(game_id,installation_root) VALUES (?1,?2) ON CONFLICT(game_id) DO NOTHING", rusqlite::params![id,root.to_string_lossy()]).map_err(database_error)?;
        Ok(())
    })?;
    match fs::remove_dir_all(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "Could not remove all game files. Retry uninstall to finish: {error}"
            ));
        }
    }
    database.remove_game(id)
}

fn pending_root(database: &Database, id: &str) -> Result<Option<PathBuf>, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                "SELECT installation_root FROM game_uninstalls WHERE game_id=?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map(|value| value.map(PathBuf::from))
            .map_err(database_error)
    })
}

pub(crate) fn ensure_launchable(database: &Database, id: &str) -> Result<(), String> {
    if pending_root(database, id)?.is_some() {
        return Err("Finish uninstalling this game before using its installation".into());
    }
    Ok(())
}

fn resumable_target(
    database: &Database,
    id: &str,
    protected: &[PathBuf],
) -> Result<PathBuf, String> {
    if let Some(root) = pending_root(database, id)? {
        let game = database.game(id)?;
        if game.steam_install_path.is_some()
            || game.installation_root.as_deref().map(Path::new) != Some(root.as_path())
        {
            return Err("The installation changed since uninstall was confirmed".into());
        }
        if root.is_absolute()
            && fs::symlink_metadata(&root)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(root);
        }
    }
    checked_target(database, id, protected)
}

#[derive(Serialize)]
pub struct UninstallResult {
    pub(crate) warnings: Vec<String>,
}

pub(crate) fn protected_directories(app: &AppHandle) -> Result<Vec<PathBuf>, String> {
    let mut paths: Vec<PathBuf> = [
        dirs::home_dir(),
        dirs::desktop_dir(),
        dirs::document_dir(),
        dirs::download_dir(),
        dirs::audio_dir(),
        dirs::picture_dir(),
        dirs::video_dir(),
        dirs::data_dir(),
        dirs::config_dir(),
        dirs::cache_dir(),
    ]
    .into_iter()
    .flatten()
    .collect();
    paths.push(app.path().app_data_dir().map_err(|e| e.to_string())?);
    paths.push(std::env::current_exe().map_err(|e| e.to_string())?);
    #[cfg(windows)]
    for name in ["ProgramFiles", "ProgramFiles(x86)", "ProgramData", "PUBLIC"] {
        if let Some(path) = std::env::var_os(name) {
            paths.push(path.into());
        }
    }
    paths
        .into_iter()
        .filter(|path| path.exists())
        .map(|path| dunce::canonicalize(path).map_err(|e| e.to_string()))
        .collect()
}

#[tauri::command]
pub async fn get_game_uninstall_target(app: AppHandle, id: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::startup_recovery::require_ready(&app)?;
        let manager = app.state::<GameLaunchManager>();
        let operation = manager.operation()?;
        let _reservation = manager.reserve_transfer(&id)?;
        drop(operation);
        resumable_target(
            app.state::<DatabaseState>().database()?,
            &id,
            &protected_directories(&app)?,
        )
        .map(|root| root.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("Could not inspect game installation: {e}"))?
}

/// Removes a game installation. Without `installation_root`, the folder is
/// resolved here under the same transfer reservation.
pub(crate) fn uninstall(
    app: &AppHandle,
    id: &str,
    installation_root: Option<&Path>,
) -> Result<UninstallResult, String> {
    crate::startup_recovery::require_ready(app)?;
    let manager = app.state::<GameLaunchManager>();
    let operation = manager.operation()?;
    let _reservation = manager.reserve_transfer(id)?;
    drop(operation);
    let state = app.state::<DatabaseState>();
    let database = state.database()?;
    let protected = protected_directories(app)?;
    let root = match installation_root {
        Some(root) => root.to_path_buf(),
        None => resumable_target(database, id, &protected)?,
    };
    remove_installation(database, id, &root, &protected)?;
    let mut warnings = Vec::new();
    if let Err(error) = cleanup_removed_game(app, id) {
        warnings.push(error);
    }
    if let Err(error) = crate::game_library::sync_default(app) {
        warnings.push(error);
    }
    crate::disk_usage::invalidate(app, id);
    Ok(UninstallResult { warnings })
}

#[tauri::command]
pub async fn uninstall_game(
    app: AppHandle,
    id: String,
    installation_root: String,
) -> Result<UninstallResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        uninstall(&app, &id, Some(Path::new(&installation_root)))
    })
    .await
    .map_err(|e| format!("Game uninstall task failed: {e}"))?
}

pub(crate) fn cleanup_removed_game(app: &AppHandle, id: &str) -> Result<(), String> {
    let mut errors = Vec::new();
    if let Err(error) = app
        .state::<crate::game_artwork::GameArtworkStore>()
        .remove_for_game(id)
    {
        errors.push(format!("custom artwork: {error}"));
    }
    if let Err(error) = crate::desktop_shortcuts::remove(id) {
        errors.push(format!("desktop shortcuts: {error}"));
    }
    match app.path().app_data_dir() {
        Ok(data_dir) => {
            if let Err(error) = remove_modding_directory(&data_dir, id) {
                errors.push(format!("mod profiles: {error}"));
            }
        }
        Err(error) => errors.push(format!("mod profiles: {error}")),
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Game was removed, but cleanup failed: {}",
            errors.join("; ")
        ))
    }
}

fn remove_modding_directory(data_dir: &Path, game_id: &str) -> Result<(), String> {
    let directory = crate::modding::paths::ModdingPaths::new(data_dir).game_dir(game_id)?;
    match fs::remove_dir_all(&directory) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Could not remove {}: {error}", directory.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{CreateGameInput, database_error};
    use rusqlite::params;

    #[test]
    fn removes_only_the_game_modding_directory() {
        let data_dir =
            std::env::temp_dir().join(format!("legio-modding-cleanup-{}", uuid::Uuid::new_v4()));
        let removed = "00000000-0000-4000-8000-000000000001";
        let kept = "00000000-0000-4000-8000-000000000002";
        let games = data_dir.join("modding").join("games");
        fs::create_dir_all(games.join(removed).join("profiles")).unwrap();
        fs::create_dir_all(games.join(kept)).unwrap();
        remove_modding_directory(&data_dir, removed).unwrap();
        assert!(!games.join(removed).exists());
        assert!(games.join(kept).exists());
        remove_modding_directory(&data_dir, removed).unwrap();
        assert!(remove_modding_directory(&data_dir, "../x").is_err());
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn system_directory_match() {
        assert!(is_within_windows_directory(
            r"C:\WINDOWS\System32\game.exe",
            r"C:\Windows"
        ));
        assert!(is_within_windows_directory(
            "c:/windows/system32",
            r"C:\Windows\"
        ));
        assert!(is_within_windows_directory(r"C:\Windows", r"C:\WINDOWS"));
        // Verbatim paths, as returned by canonicalize, must not bypass the guard.
        assert!(is_within_windows_directory(
            r"\\?\C:\Windows\System32",
            r"C:\Windows"
        ));
        // Sibling directories that only share a name prefix are not system directories.
        assert!(!is_within_windows_directory(
            r"C:\WindowsApps\game.exe",
            r"C:\Windows"
        ));
        assert!(!is_within_windows_directory(
            r"D:\Games\Windows",
            r"C:\Windows"
        ));
    }

    struct Fixture {
        root: PathBuf,
        directory: PathBuf,
        database: Database,
        id: String,
    }

    fn register_library(database: &Database, library: &Path) {
        database
            .with_connection(|connection| {
                connection
                    .execute(
                        "INSERT INTO game_libraries(id,root) VALUES (?1,?2)",
                        params![uuid::Uuid::new_v4().to_string(), library.to_string_lossy()],
                    )
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
    }

    impl Fixture {
        fn new() -> Self {
            // Canonical form: Windows temp paths use 8.3 short names that canonicalize to long ones.
            let root = dunce::canonicalize(std::env::temp_dir())
                .unwrap()
                .join(format!("legio-uninstall-{}", uuid::Uuid::new_v4()));
            let directory = root.join("Game");
            fs::create_dir_all(directory.join("bin")).unwrap();
            fs::write(directory.join("bin/game.exe"), b"game").unwrap();
            let database = Database::open(&root.join("data")).unwrap();
            register_library(&database, &root);
            let game = database
                .create_game(CreateGameInput {
                    name: "Game".into(),
                    steam_app_id: Some(400),
                })
                .unwrap();
            database
                .with_connection(|connection| {
                    connection
                        .execute(
                            "UPDATE games SET executable_path=?2, installation_root=?3 WHERE id=?1",
                            params![
                                game.id,
                                directory.join("bin/game.exe").to_string_lossy(),
                                directory.to_string_lossy()
                            ],
                        )
                        .map_err(database_error)?;
                    Ok(())
                })
                .unwrap();
            Self {
                root,
                directory,
                database,
                id: game.id,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn interrupted_database_removal_can_resume_after_files_are_gone() {
        let f = Fixture::new();
        f.database.with_connection(|connection| {
            connection.execute_batch("CREATE TRIGGER fail_uninstall BEFORE DELETE ON games BEGIN SELECT RAISE(ABORT,'database unavailable'); END;").map_err(database_error)
        }).unwrap();
        assert!(remove_installation(&f.database, &f.id, &f.directory, &[]).is_err());
        assert!(!f.directory.exists());
        assert!(ensure_launchable(&f.database, &f.id).is_err());
        assert_eq!(
            resumable_target(&f.database, &f.id, &[]).unwrap(),
            f.directory
        );
        f.database
            .with_connection(|connection| {
                connection
                    .execute_batch("DROP TRIGGER fail_uninstall;")
                    .map_err(database_error)
            })
            .unwrap();
        remove_installation(&f.database, &f.id, &f.directory, &[]).unwrap();
        assert!(f.database.game(&f.id).is_err());
        assert!(pending_root(&f.database, &f.id).unwrap().is_none());
    }

    #[test]
    fn uninstall_removes_only_the_confirmed_game_and_library_entry() {
        let f = Fixture::new();
        fs::write(f.root.join("keep.txt"), b"keep").unwrap();
        let target = checked_target(&f.database, &f.id, &[]).unwrap();
        remove_installation(&f.database, &f.id, &target, &[]).unwrap();
        assert!(!f.directory.exists());
        assert!(f.database.game(&f.id).is_err());
        assert!(f.root.join("keep.txt").is_file());
    }

    #[test]
    fn stale_confirmation_cannot_delete_a_different_directory() {
        let f = Fixture::new();
        assert!(remove_installation(&f.database, &f.id, &f.root, &[]).is_err());
        assert!(f.directory.is_dir());
        assert!(f.database.game(&f.id).is_ok());
    }

    #[test]
    fn a_missing_executable_does_not_prevent_removing_remaining_game_files() {
        let f = Fixture::new();
        fs::remove_file(f.directory.join("bin/game.exe")).unwrap();
        fs::write(f.directory.join("remaining.dat"), b"game data").unwrap();
        let target = checked_target(&f.database, &f.id, &[]).unwrap();
        remove_installation(&f.database, &f.id, &target, &[]).unwrap();
        assert!(!f.directory.exists());
        assert!(f.database.game(&f.id).is_err());
    }

    #[test]
    fn steam_managed_and_protected_directories_are_rejected() {
        let f = Fixture::new();
        assert!(checked_target(&f.database, &f.id, std::slice::from_ref(&f.directory)).is_err());
        f.database
            .with_connection(|connection| {
                connection
                    .execute(
                        "UPDATE games SET steam_install_path=?2 WHERE id=?1",
                        params![f.id, f.directory.to_string_lossy()],
                    )
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        assert!(checked_target(&f.database, &f.id, &[]).is_err());
        assert!(f.directory.is_dir());
    }

    #[test]
    fn shared_installations_are_rejected() {
        let f = Fixture::new();
        let other = f
            .database
            .create_game(CreateGameInput {
                name: "Other".into(),
                steam_app_id: None,
            })
            .unwrap();
        f.database
            .with_connection(|connection| {
                connection
                    .execute(
                        "UPDATE games SET installation_root=?2 WHERE id=?1",
                        params![other.id, f.directory.join("bin").to_string_lossy()],
                    )
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        assert!(checked_target(&f.database, &f.id, &[]).is_err());
    }

    #[test]
    fn pending_updates_prevent_file_deletion() {
        let f = Fixture::new();
        crate::download_queue::store::TestDownload::new(
            &uuid::Uuid::new_v4().to_string(),
            crate::download_queue::DownloadStatus::Paused,
        )
        .app(400)
        .update_of(&f.id)
        .insert(&f.database)
        .unwrap();
        assert!(remove_installation(&f.database, &f.id, &f.directory, &[]).is_err());
        assert!(f.directory.join("bin/game.exe").is_file());
        assert!(f.database.game(&f.id).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn externally_running_game_prevents_uninstall() {
        let f = Fixture::new();
        // A process working inside the installation counts as the running game. Running a copy
        // of the system sleep from the folder was flaky on CI runners.
        let mut process = std::process::Command::new("sleep")
            .arg("60")
            .current_dir(&f.directory)
            .spawn()
            .unwrap();
        let result = remove_installation(&f.database, &f.id, &f.directory, &[]);
        process.kill().unwrap();
        process.wait().unwrap();
        assert!(result.unwrap_err().contains("Close the game"));
        assert!(f.directory.join("bin/game.exe").is_file());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn nested_symlinks_never_delete_files_outside_the_installation() {
        let f = Fixture::new();
        let outside = f.root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, f.directory.join("linked")).unwrap();
        let target = checked_target(&f.database, &f.id, &[]).unwrap();
        remove_installation(&f.database, &f.id, &target, &[]).unwrap();
        assert!(!f.directory.exists());
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    }

    #[test]
    fn folder_outside_a_library_is_rejected() {
        let f = Fixture::new();
        let shared = f.root.join("home/Applications");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("game.AppImage"), b"game").unwrap();
        fs::write(shared.join("other.AppImage"), b"other").unwrap();
        f.database
            .with_connection(|connection| {
                connection
                    .execute(
                        "UPDATE games SET executable_path=?2, installation_root=?3 WHERE id=?1",
                        params![
                            f.id,
                            shared.join("game.AppImage").to_string_lossy(),
                            shared.to_string_lossy()
                        ],
                    )
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        assert!(checked_target(&f.database, &f.id, &[]).is_err());
        assert!(remove_installation(&f.database, &f.id, &shared, &[]).is_err());
        assert!(shared.join("other.AppImage").is_file());
    }

    #[test]
    fn root_containing_a_library_is_rejected() {
        let f = Fixture::new();
        register_library(&f.database, &f.directory.join("nested"));
        assert!(
            checked_target(&f.database, &f.id, &[])
                .unwrap_err()
                .contains("library")
        );
        assert!(f.directory.is_dir());
    }
}
