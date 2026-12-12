use crate::database::{Database, database_error};
use crate::download_queue::{DownloadStatus, store};
use crate::library_manifest::{self as manifest, Entry, FILE, Installation, Library, Update};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const STARTUP_LOCK_TIMEOUT: Duration = Duration::from_millis(100);
const RECOVERING_LIBRARY: &str = "This library is recovering because its catalog is locked. Close the other app using it, then use Repair catalog or restart Legio to retry.";

/// Coordinates per-library removal so new downloads or transfers cannot be
/// admitted into a library while it is being emptied and removed.
#[derive(Default)]
pub(crate) struct LibraryReservations(Mutex<HashSet<String>>);

pub(crate) struct LibraryRemovalGuard<'a> {
    reservations: &'a LibraryReservations,
    library_id: String,
}

impl Drop for LibraryRemovalGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.reservations.0.lock() {
            active.remove(&self.library_id);
        }
    }
}

impl LibraryReservations {
    pub(crate) fn try_reserve(&self, library_id: &str) -> Result<LibraryRemovalGuard<'_>, String> {
        let mut active = self
            .0
            .lock()
            .map_err(|_| "Library reservation state is unavailable".to_owned())?;
        if !active.insert(library_id.to_owned()) {
            return Err("This library is already being removed".to_owned());
        }
        Ok(LibraryRemovalGuard {
            reservations: self,
            library_id: library_id.to_owned(),
        })
    }

    pub(crate) fn ensure_available(&self, library_id: &str) -> Result<(), String> {
        let active = self
            .0
            .lock()
            .map_err(|_| "Library reservation state is unavailable".to_owned())?;
        if active.contains(library_id) {
            return Err("This library is being removed and cannot accept new games".to_owned());
        }
        Ok(())
    }
}

pub(crate) fn game_root(executable: &Path) -> Result<PathBuf, String> {
    let parent = executable
        .parent()
        .ok_or("Executable has no parent directory")?;
    let named = |path: &Path, name: &str| {
        path.file_name()
            .is_some_and(|part| part.to_string_lossy().eq_ignore_ascii_case(name))
    };
    let shipping = executable.file_name().is_some_and(|name| {
        name.to_string_lossy()
            .to_ascii_lowercase()
            .ends_with("-win64-shipping.exe")
    });
    if shipping
        && named(parent, "Win64")
        && let Some(binaries) = parent.parent()
        && named(binaries, "Binaries")
        && let Some(root) = binaries.parent().and_then(Path::parent)
        && !root.as_os_str().is_empty()
    {
        return Ok(root.to_path_buf());
    }
    Ok(parent.to_path_buf())
}

const MAX_WRAPPER_DEPTH: usize = 4;

/// Folder inside an extracted archive that holds the game. Some archives wrap the game
/// folder together with redistributables, readmes and fixes; only the game folder is kept.
/// Returns `stage` itself when the archive has no such wrapper.
pub(crate) fn staged_content_root(stage: &Path) -> Result<PathBuf, String> {
    let mut current = stage.to_path_buf();
    'descend: for _ in 0..MAX_WRAPPER_DEPTH {
        let entries = fs::read_dir(&current)
            .map_err(|error| format!("Could not read staged directory: {error}"))?;
        let mut inner = None;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("Could not inspect staged directory: {error}"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry
                .file_type()
                .map_err(|error| format!("Could not inspect staged entry: {error}"))?;
            if kind.is_dir() {
                if is_extra_directory(&name) {
                    continue;
                }
                if inner.replace(entry.path()).is_some() {
                    break 'descend;
                }
            } else if !is_extra_file(&entry.path()) {
                break 'descend;
            }
        }
        match inner {
            Some(next) => current = next,
            None => break,
        }
    }
    Ok(current)
}

/// Directory to install for an extracted archive whose game executable is `executable`.
pub(crate) fn staged_game_root(stage: &Path, executable: &Path) -> Result<PathBuf, String> {
    let content = staged_content_root(stage)?;
    let full = stage.join(executable);
    if content != stage && full.starts_with(&content) {
        Ok(content)
    } else {
        game_root(&full)
    }
}

fn is_extra_directory(name: &str) -> bool {
    let name: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|character| character.to_ascii_lowercase())
        .collect();
    [
        "redist",
        "redistributable",
        "redistributables",
        "commonredist",
        "vcredist",
        "directx",
        "dotnet",
        "dotnetfx",
        "physx",
        "macosx",
        "fix",
        "fixes",
        "onlinefix",
        "fixrepair",
        "crack",
        "update",
        "patch",
        "soundtrack",
        "ost",
        "bonus",
        "extras",
        "docs",
        "manual",
        "artbook",
        "wallpapers",
    ]
    .contains(&name.as_str())
}

fn is_extra_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        let extension = extension.to_string_lossy().to_ascii_lowercase();
        [
            "txt", "url", "nfo", "diz", "md", "pdf", "rtf", "htm", "html", "lnk",
        ]
        .contains(&extension.as_str())
    }) || (path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
        && crate::manual_import::is_false_positive(path))
}

pub(crate) fn installation_root(
    recorded: Option<&str>,
    executable: &Path,
) -> Result<PathBuf, String> {
    match recorded {
        Some(root) => {
            let root = dunce::canonicalize(root)
                .map_err(|e| format!("Could not inspect installation root: {e}"))?;
            if !root.is_dir() || !executable.starts_with(&root) {
                return Err("Executable is outside the recorded installation root".into());
            }
            Ok(root)
        }
        None => game_root(executable),
    }
}

pub(crate) fn folder_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(100)
        .scan(0, |bytes, character| {
            *bytes += character.len_utf8();
            (*bytes <= 200).then_some(character)
        })
        .collect();
    let name = name.trim().trim_matches(['.', ' ']);
    let reserved = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    if name.is_empty() || name == "." || name == ".." {
        return "Game".into();
    }
    if [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ]
    .contains(&reserved.as_str())
    {
        return format!("_{name}");
    }
    name.to_owned()
}

pub(crate) fn available_target(
    connection: &rusqlite::Connection,
    root: &Path,
    name: &str,
) -> Result<PathBuf, String> {
    let name = folder_name(name);
    let mut occupied: Vec<String> = fs::read_dir(root)
        .map_err(|e| e.to_string())?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().to_lowercase()))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    occupied.push(FILE.into());
    {
        let mut query = connection
            .prepare("SELECT final_path FROM downloads WHERE status = ?1 UNION ALL SELECT destination FROM game_transfers")
            .map_err(database_error)?;
        for item in query
            .query_map([DownloadStatus::Finalizing], |row| row.get::<_, String>(0))
            .map_err(database_error)?
        {
            let item = PathBuf::from(item.map_err(database_error)?);
            if item.parent() == Some(root)
                && let Some(name) = item.file_name()
            {
                occupied.push(name.to_string_lossy().to_lowercase());
            }
        }
    }
    for suffix in 1..=10000 {
        let candidate = if suffix == 1 {
            name.clone()
        } else {
            format!("{name} ({suffix})")
        };
        if !occupied.contains(&candidate.to_lowercase()) {
            return Ok(root.join(candidate));
        }
    }
    Err("Too many game directories have the same name".into())
}

pub(crate) fn source_hash(url: &str) -> Result<String, String> {
    let url = if url.starts_with("file:") {
        reqwest::Url::from_file_path(crate::local_source::file_path(url)?)
            .map_err(|_| "Invalid local source path".to_owned())?
    } else {
        crate::legio_source::validate_manifest_url(url.trim()).map_err(|e| e.to_string())?
    };
    Ok(crate::sha256::hex_digest(url.as_str().as_bytes()))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibraryInfo {
    pub(crate) id: String,
    pub(crate) root: String,
    pub(crate) warning: Option<String>,
}

pub(crate) fn libraries(database: &Database) -> Result<Vec<LibraryInfo>, String> {
    database.with_connection(|c| {
        let mut q = c
            .prepare("SELECT id, root, warning FROM game_libraries ORDER BY root")
            .map_err(database_error)?;
        q.query_map([], |r| {
            Ok(LibraryInfo {
                id: r.get(0)?,
                root: r.get(1)?,
                warning: r.get(2)?,
            })
        })
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)
    })
}

/// Folder created inside a user-selected directory when it becomes a library.
const LIBRARY_FOLDER: &str = "Legio";

pub(crate) const UNAVAILABLE_LIBRARY: &str = "The selected library is no longer available";

pub(crate) struct LibraryGameRow {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) installation_root: Option<String>,
    pub(crate) steam_install_path: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibraryGame {
    pub(crate) id: String,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibrarySummary {
    #[serde(flatten)]
    library: LibraryInfo,
    is_default: bool,
    free_bytes: Option<u64>,
    games: Vec<LibraryGame>,
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Returns false when `path` does not exist and an error when it is not a regular directory.
fn regular_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(true),
        Ok(_) => Err("The library folder must be a regular folder, not a file or a link".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Could not inspect library directory: {error}")),
    }
}

pub(crate) fn library_games(database: &Database, root: &Path) -> Result<Vec<LibraryGame>, String> {
    let mut games: Vec<_> = database
        .games()?
        .into_iter()
        .filter(|game| {
            game.steam_install_path.is_none()
                && game
                    .installation_root
                    .as_deref()
                    .is_some_and(|folder| library_child(Path::new(folder), root))
        })
        .map(|game| LibraryGame {
            id: game.id,
            name: game.name,
        })
        .collect();
    games.sort_by_key(|game| game.name.to_lowercase());
    Ok(games)
}

pub(crate) fn group_library_games<'a>(
    libraries: &[LibraryInfo],
    rows: &'a [LibraryGameRow],
) -> HashMap<PathBuf, Vec<&'a LibraryGameRow>> {
    let mut groups: HashMap<_, Vec<_>> = libraries
        .iter()
        .map(|library| (PathBuf::from(&library.root), Vec::new()))
        .collect();
    if groups.is_empty() {
        return groups;
    }
    let single_root = groups.len() == 1;
    let mut canonical_parents: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    for game in rows {
        if game.steam_install_path.is_some() {
            continue;
        }
        let Some(parent) = game
            .installation_root
            .as_deref()
            .and_then(|folder| Path::new(folder).parent())
        else {
            continue;
        };
        if let Some(games) = groups.get_mut(parent) {
            games.push(game);
            if single_root {
                continue;
            }
        }
        // A raw match and a canonical match can refer to distinct registered roots.
        let canonical = canonical_parents
            .entry(parent.to_path_buf())
            .or_insert_with(|| dunce::canonicalize(parent).ok());
        if let Some(root) = canonical.as_deref().filter(|root| *root != parent)
            && let Some(games) = groups.get_mut(root)
        {
            games.push(game);
        }
    }
    for games in groups.values_mut() {
        games.sort_by_key(|game| game.name.to_lowercase());
    }
    groups
}

/// Lists the registered libraries with their games and free space. Disk checks run
/// outside the database lock.
pub(crate) fn summaries(
    database: &Database,
    default_root: &Path,
) -> Result<Vec<LibrarySummary>, String> {
    let default_root = canonical_or_raw(default_root);
    let libraries = libraries(database)?;
    if libraries.is_empty() {
        return Ok(Vec::new());
    }
    let rows = database.library_game_rows()?;
    let groups = group_library_games(&libraries, &rows);
    let mut summaries = Vec::with_capacity(libraries.len());
    for library in libraries {
        let root = Path::new(&library.root);
        let free_bytes = if root.is_dir() {
            match crate::installed_folder::disk_space(root) {
                Ok((free, _)) => Some(free),
                Err(error) => {
                    crate::application_log::failure("library_disk_space", error);
                    None
                }
            }
        } else {
            None
        };
        summaries.push(LibrarySummary {
            is_default: root == default_root,
            free_bytes,
            games: groups[root]
                .iter()
                .map(|game| LibraryGame {
                    id: game.id.clone(),
                    name: game.name.clone(),
                })
                .collect(),
            library,
        });
    }
    summaries.sort_by_key(|summary| !summary.is_default);
    Ok(summaries)
}

/// Rejects library roots that overlap system, personal or application folders,
/// another library or a game installation.
fn check_placement(
    database: &Database,
    root: &Path,
    app_data: &Path,
    protected: &[PathBuf],
) -> Result<(), String> {
    if root.parent().is_none()
        || crate::game_uninstall::is_system_directory(root)
        || protected.iter().any(|path| path.starts_with(root))
    {
        return Err(
            "Choose a folder outside system folders and folders that hold personal files".into(),
        );
    }
    if root.starts_with(app_data) {
        return Err("Choose a folder outside Legio's application data".into());
    }
    for library in libraries(database)? {
        let library = canonical_or_raw(Path::new(&library.root));
        if root.starts_with(&library) || library.starts_with(root) {
            return Err(format!(
                "This folder overlaps the library at {}",
                library.display()
            ));
        }
    }
    for game in database.games()? {
        let executable_folder = game
            .executable_path
            .as_deref()
            .and_then(|path| Path::new(path).parent().map(Path::to_path_buf));
        let folders = [
            game.installation_root.map(PathBuf::from),
            game.steam_install_path.map(PathBuf::from),
            executable_folder,
        ];
        // A drive root is skipped, otherwise one loose executable would block the whole drive.
        if folders
            .into_iter()
            .flatten()
            .filter(|folder| folder.parent().is_some())
            .any(|folder| root.starts_with(canonical_or_raw(&folder)))
        {
            return Err(format!(
                "This folder is inside the installation of {}",
                game.name
            ));
        }
    }
    Ok(())
}

/// Registers `directory` as a library and returns its ID. A directory that already
/// holds a catalog is imported; otherwise a `Legio` folder is created inside it.
pub(crate) fn add(
    database: &Database,
    directory: &Path,
    app_data: &Path,
    protected: &[PathBuf],
) -> Result<String, String> {
    if !directory.is_absolute() || directory.to_string_lossy().chars().any(char::is_control) {
        return Err("Library directory must be an absolute path".into());
    }
    if !regular_directory(directory)? {
        return Err("Library directory does not exist".into());
    }
    let selected = dunce::canonicalize(directory)
        .map_err(|error| format!("Could not inspect library directory: {error}"))?;
    let named_legio = selected
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(LIBRARY_FOLDER));
    let mut root = if selected.join(FILE).is_file() || named_legio {
        selected
    } else {
        selected.join(LIBRARY_FOLDER)
    };
    let exists = regular_directory(&root)?;
    if exists {
        root = dunce::canonicalize(&root)
            .map_err(|error| format!("Could not inspect library directory: {error}"))?;
        if let Some((id, _)) = cached_library(database, &root)? {
            return Ok(id);
        }
    }
    check_placement(database, &root, app_data, protected)?;
    if root.join(FILE).is_file() {
        import(database, &root)?;
    } else {
        if !exists {
            fs::create_dir(&root)
                .map_err(|error| format!("Could not create library directory: {error}"))?;
        }
        if !regular_directory(&root)? {
            return Err("Library directory disappeared while it was being added".into());
        }
        sync(database, &root)?;
    }
    let root = dunce::canonicalize(&root)
        .map_err(|error| format!("Could not inspect library directory: {error}"))?;
    let id = cached_library(database, &root)?
        .map(|(id, _)| id)
        .ok_or("Could not register library")?;
    crate::application_log::state_change("library_added", &id);
    Ok(id)
}

fn registered_root(database: &Database, id: &str) -> Result<PathBuf, String> {
    database
        .with_connection(|c| {
            c.query_row("SELECT root FROM game_libraries WHERE id = ?1", [id], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .map_err(database_error)
        })?
        .map(PathBuf::from)
        .ok_or_else(|| UNAVAILABLE_LIBRARY.to_owned())
}

/// How the games of a library are taken out of it before it is forgotten.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum LibraryRemoval {
    Uninstall,
    Move { target_id: String },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemovalFailure {
    game: String,
    message: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibraryRemovalOutcome {
    warnings: Vec<String>,
    /// The game that stopped the removal. The library and the games after it are left untouched.
    pub(crate) failure: Option<RemovalFailure>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RemovalProgress<'a> {
    library_id: &'a str,
    done: usize,
    current: Option<&'a str>,
}

/// Moves or uninstalls every game of the library, one at a time. Each game takes
/// its own locks; the first failure stops the loop.
pub(crate) fn empty(
    app: &tauri::AppHandle,
    id: &str,
    removal: &LibraryRemoval,
) -> Result<LibraryRemovalOutcome, String> {
    use tauri::{Emitter, Manager};
    let games = {
        let state = app.state::<crate::database::DatabaseState>();
        let database = state.database()?;
        library_games(database, &registered_root(database, id)?)?
    };
    Ok(empty_with(
        app,
        &games,
        |game, usage| {
            let invalidate = || usage.invalidate(&game.id);
            match removal {
                LibraryRemoval::Move { target_id } => {
                    crate::game_transfer::transfer_to_library(app, &game.id, target_id, invalidate)
                        .map(|result| result.warning.into_iter().collect())
                }
                LibraryRemoval::Uninstall => {
                    crate::game_uninstall::uninstall(app, &game.id, None, invalidate)
                        .map(|result| result.warnings)
                }
            }
        },
        |done, current| {
            let progress = RemovalProgress {
                library_id: id,
                done,
                current,
            };
            if let Err(error) = app.emit("game-library-removal-progress", progress) {
                crate::application_log::failure("publish_library_removal_progress", error);
            }
        },
    ))
}

fn empty_with<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    games: &[LibraryGame],
    mut remove_game: impl FnMut(
        &LibraryGame,
        &mut crate::disk_usage::DeferredInvalidation<'_, R>,
    ) -> Result<Vec<String>, String>,
    mut progress: impl FnMut(usize, Option<&str>),
) -> LibraryRemovalOutcome {
    let mut usage = crate::disk_usage::DeferredInvalidation::new(app);
    let mut warnings = Vec::new();
    for (done, game) in games.iter().enumerate() {
        progress(done, Some(&game.name));
        match remove_game(game, &mut usage) {
            Ok(mut more) => warnings.append(&mut more),
            Err(message) => {
                return LibraryRemovalOutcome {
                    warnings,
                    failure: Some(RemovalFailure {
                        game: game.name.clone(),
                        message,
                    }),
                };
            }
        }
    }
    progress(games.len(), None);
    LibraryRemovalOutcome {
        warnings,
        failure: None,
    }
}

fn ensure_removable_in_tx(
    tx: &rusqlite::Connection,
    id: &str,
    root: &Path,
    default_root: &Path,
    require_empty: bool,
) -> Result<(), String> {
    if root == canonical_or_raw(default_root) {
        return Err("The default library cannot be removed".into());
    }
    if require_empty {
        let has_games = {
            let mut query = tx
                .prepare("SELECT installation_root FROM games WHERE steam_install_path IS NULL AND installation_root IS NOT NULL")
                .map_err(database_error)?;
            let roots: Vec<String> = query
                .query_map([], |row| row.get(0))
                .map_err(database_error)?
                .collect::<Result<_, _>>()
                .map_err(database_error)?;
            roots
                .iter()
                .any(|folder| library_child(Path::new(folder), root))
        };
        if has_games {
            return Err("Move or uninstall the games in this library first".into());
        }
    }
    if store::blocks_library_removal(tx, id)? {
        return Err("Finish or cancel the downloads for this library first".into());
    }
    let mut query = tx
        .prepare("SELECT source, destination FROM game_transfers")
        .map_err(database_error)?;
    let transfers: Vec<(String, String)> = query
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)?;
    if transfers.iter().any(|(source, destination)| {
        [source, destination]
            .iter()
            .any(|path| Path::new(path).parent() == Some(root))
    }) {
        return Err("Wait for the game transfer from or to this library to finish".into());
    }
    Ok(())
}

/// Verifies that the library is not the default library and has no pending
/// downloads or transfers before any games are moved or uninstalled.
pub(crate) fn preflight_removal(
    database: &Database,
    id: &str,
    default_root: &Path,
) -> Result<(), String> {
    let root = registered_root(database, id)?;
    database.with_connection(|c| ensure_removable_in_tx(c, id, &root, default_root, false))
}

#[cfg(test)]
fn remove_with(
    database: &Database,
    id: &str,
    default_root: &Path,
    empty_fn: impl FnOnce() -> Result<LibraryRemovalOutcome, String>,
) -> Result<LibraryRemovalOutcome, String> {
    preflight_removal(database, id, default_root)?;
    let outcome = empty_fn()?;
    if outcome.failure.is_none() {
        remove(database, id, default_root)?;
    }
    Ok(outcome)
}

/// Returns the default installation root for games.
pub(crate) fn default_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let state = app.state::<crate::database::DatabaseState>();
    let database = state.database()?;
    crate::finalize_install::install_root(database, &database.storage_root(&data_dir)?)
}

/// Validates and registers a new library folder while no games are active.
pub(crate) fn add_from_app(app: &tauri::AppHandle, directory: &Path) -> Result<String, String> {
    use tauri::Manager;
    let app_data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let app_data = dunce::canonicalize(&app_data).unwrap_or(app_data);
    let protected = crate::game_uninstall::protected_directories(app)?;
    let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
    let _operation = manager.operation()?;
    crate::commands::require_idle_games(app)?;
    add(
        app.state::<crate::database::DatabaseState>().database()?,
        directory,
        &app_data,
        &protected,
    )
}

/// Empties a library and forgets it once every game in it has been moved or uninstalled.
pub(crate) fn remove_from_app(
    app: &tauri::AppHandle,
    id: &str,
    removal: &LibraryRemoval,
) -> Result<LibraryRemovalOutcome, String> {
    use tauri::Manager;
    let reservations = app.state::<LibraryReservations>();
    let _reservation = reservations.try_reserve(id)?;
    {
        let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
        let _operation = manager.operation()?;
        crate::commands::require_idle_games(app)?;
        let default = default_root(app)?;
        preflight_removal(
            app.state::<crate::database::DatabaseState>().database()?,
            id,
            &default,
        )?;
    }
    let outcome = empty(app, id, removal)?;
    if outcome.failure.is_none() {
        let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
        let _operation = manager.operation()?;
        crate::commands::require_idle_games(app)?;
        let default = default_root(app)?;
        remove(
            app.state::<crate::database::DatabaseState>().database()?,
            id,
            &default,
        )?;
    }
    Ok(outcome)
}

/// Forgets a library that no longer holds games. Its catalog stays on disk so the
/// folder can be added again later.
pub(crate) fn remove(database: &Database, id: &str, default_root: &Path) -> Result<(), String> {
    let root = registered_root(database, id)?;
    database.with_connection(|c| {
        let tx = c.unchecked_transaction().map_err(database_error)?;
        ensure_removable_in_tx(&tx, id, &root, default_root, true)?;
        // A failed job retried later installs into the default library instead.
        store::detach_library(&tx, id)?;
        tx.execute("DELETE FROM game_libraries WHERE id = ?1", [id])
            .map_err(database_error)?;
        tx.commit().map_err(database_error)
    })?;
    crate::application_log::state_change("library_removed", id);
    Ok(())
}

/// Returns the root of a registered library after checking that it is still a regular directory.
pub(crate) fn library_root(database: &Database, id: &str) -> Result<PathBuf, String> {
    let root = registered_root(database, id)?;
    if !regular_directory(&root)? {
        return Err("The selected library folder is not available".into());
    }
    Ok(root)
}

fn cached_library(database: &Database, root: &Path) -> Result<Option<(String, i64)>, String> {
    database.with_connection(|c| {
        c.query_row(
            "SELECT id,dirty FROM game_libraries WHERE root = ?1",
            [root.to_string_lossy()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(database_error)
    })
}

fn fingerprint(library: &Library) -> Result<String, String> {
    Ok(crate::sha256::hex_digest(
        serde_json::to_vec(library).map_err(|e| e.to_string())?,
    ))
}

fn library_child(folder: &Path, root: &Path) -> bool {
    folder.parent().is_some_and(|parent| {
        parent == root || dunce::canonicalize(parent).is_ok_and(|parent| parent == root)
    })
}

type SnapshotRow = (
    String,
    String,
    String,
    String,
    Option<u32>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn snapshot(database: &Database, root: &Path, id: String) -> Result<(Library, i64), String> {
    // The revision is read with the rows so a change made during the path checks keeps the library dirty.
    let (rows, revision) = database.with_connection(|c| {
        let mut q = c.prepare("SELECT g.id, COALESCE(g.name_override,g.automatic_name), g.installation_root, g.executable_path, g.steam_app_id, g.archive_layout, COALESCE(i.source_sha256,s.url_sha256), i.entry_id, COALESCE(i.installed_version,d.release_version) FROM games g LEFT JOIN game_source_installs i ON i.game_id = g.id LEFT JOIN download_sources s ON s.id = i.source_id LEFT JOIN downloads d ON d.id = g.id AND d.status = ?1 WHERE g.steam_install_path IS NULL AND g.installation_root IS NOT NULL AND g.executable_path IS NOT NULL ORDER BY g.id").map_err(database_error)?;
        let rows = q.query_map([DownloadStatus::Installed], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<u32>>(4)?,r.get::<_,String>(5)?,r.get::<_,Option<String>>(6)?,r.get::<_,Option<String>>(7)?,r.get::<_,Option<String>>(8)?))).map_err(database_error)?
            .collect::<Result<Vec<SnapshotRow>, _>>().map_err(database_error)?;
        let revision = c.query_row("SELECT dirty FROM game_libraries WHERE root=?1",[root.to_string_lossy()],|r| r.get(0)).map_err(database_error)?;
        Ok((rows, revision))
    })?;
    let mut games = Vec::new();
    let mut normalized = Vec::new();
    for (id, name, folder, executable, steam_app_id, archive_layout, hash, entry, version) in rows {
        let mut folder = PathBuf::from(folder);
        let mut executable = PathBuf::from(executable);
        if !library_child(&folder, root) {
            continue;
        }
        if folder.parent() != Some(root) {
            folder = dunce::canonicalize(&folder).map_err(|e| e.to_string())?;
            executable = dunce::canonicalize(&executable).map_err(|e| e.to_string())?;
            normalized.push((id.clone(), folder.clone(), executable.clone()));
        }
        let relative = executable
            .strip_prefix(&folder)
            .map_err(|_| "Executable is outside its installation root")?;
        games.push(Entry {
            id,
            name,
            steam_app_id,
            installation: Installation {
                folder: folder
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("Invalid game folder")?
                    .into(),
                executable: crate::manual_import::portable_relative_path(relative)?,
                archive_layout,
            },
            update: match (hash, entry, version) {
                (Some(source_sha256), Some(entry_id), Some(installed_version)) => Some(Update {
                    source_sha256,
                    entry_id,
                    installed_version,
                }),
                _ => None,
            },
        });
    }
    let revision = if normalized.is_empty() {
        revision
    } else {
        database.with_connection(|c| {
            let read_revision = |c: &rusqlite::Connection| -> Result<i64, String> {
                c.query_row(
                    "SELECT dirty FROM game_libraries WHERE root=?1",
                    [root.to_string_lossy()],
                    |r| r.get(0),
                )
                .map_err(database_error)
            };
            let before = read_revision(c)?;
            for (id, folder, executable) in &normalized {
                c.execute(
                    "UPDATE games SET installation_root=?2,executable_path=?3 WHERE id=?1",
                    params![id, folder.to_string_lossy(), executable.to_string_lossy()],
                )
                .map_err(database_error)?;
            }
            // Adopt the bump caused by our own normalization unless another change landed meanwhile.
            if before == revision {
                read_revision(c)
            } else {
                Ok(revision)
            }
        })?
    };
    Ok((
        Library {
            format: 1,
            library_id: id,
            games,
        },
        revision,
    ))
}

fn index(
    database: &Database,
    root: &Path,
    library: &Library,
    remove_missing: bool,
) -> Result<(), String> {
    manifest::validate(library)?;
    let mut paths = Vec::new();
    for game in &library.games {
        let folder = manifest::checked(root, &game.installation.folder, false)?;
        let executable = manifest::checked(&folder, &game.installation.executable, true)?;
        paths.push((
            dunce::canonicalize(folder).map_err(|e| e.to_string())?,
            dunce::canonicalize(executable).map_err(|e| e.to_string())?,
        ));
    }
    // Path checks run before the transaction so a slow disk does not hold the database lock.
    let known: Vec<(String, Option<String>)> = database.with_connection(|c| {
        let mut q = c.prepare("SELECT id,installation_root FROM games WHERE steam_install_path IS NULL AND installation_root IS NOT NULL").map_err(database_error)?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(database_error)?
            .collect::<Result<_, _>>()
            .map_err(database_error)
    })?;
    let known: std::collections::HashMap<&str, &str> = known
        .iter()
        .filter_map(|(id, root)| Some((id.as_str(), root.as_deref()?)))
        .collect();
    let foreign: std::collections::HashSet<&str> = library
        .games
        .iter()
        .zip(&paths)
        .filter(|(game, (folder, _))| {
            known.get(game.id.as_str()).is_some_and(|old| {
                Path::new(old).exists()
                    && dunce::canonicalize(old).unwrap_or_else(|_| PathBuf::from(old)) != *folder
            })
        })
        .map(|(game, _)| game.id.as_str())
        .collect();
    let stale: Vec<&str> = if remove_missing {
        let ids: std::collections::HashSet<_> =
            library.games.iter().map(|game| game.id.as_str()).collect();
        known
            .iter()
            .filter(|(id, path)| library_child(Path::new(path), root) && !ids.contains(**id))
            .map(|(id, _)| *id)
            .collect()
    } else {
        Vec::new()
    };
    database.with_connection(|c| {
        let tx = c.unchecked_transaction().map_err(database_error)?;
        for (game,(folder,executable)) in library.games.iter().zip(paths) {
            let current: Option<Option<String>> = tx.query_row("SELECT steam_install_path FROM games WHERE id = ?1", [&game.id], |r| r.get(0)).optional().map_err(database_error)?;
            if let Some(steam) = current
                && (steam.is_some() || foreign.contains(game.id.as_str())) {
                    return Err("An imported game ID already belongs to another installation".into());
                }
            let duplicate: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM games WHERE executable_path = ?1 AND id <> ?2)", params![executable.to_string_lossy(),game.id], |r| r.get(0)).map_err(database_error)?;
            if duplicate { return Err("An imported executable already belongs to another game".into()); }
            tx.execute("INSERT INTO games (id,name_override,steam_app_id,installation_root,executable_path,archive_layout) VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET steam_app_id=excluded.steam_app_id, installation_root=excluded.installation_root,executable_path=excluded.executable_path,archive_layout=excluded.archive_layout",params![game.id,game.name,game.steam_app_id,folder.to_string_lossy(),executable.to_string_lossy(),game.installation.archive_layout]).map_err(database_error)?;
            if let Some(update) = &game.update {
                let source: Option<String> = tx.query_row("SELECT id FROM download_sources WHERE url_sha256 = ?1", [&update.source_sha256], |r| r.get(0)).optional().map_err(database_error)?;
                let source = source.unwrap_or_else(|| format!("sha256:{}",update.source_sha256));
                tx.execute("INSERT INTO game_source_installs(game_id,source_id,source_sha256,entry_id,installed_version,accepted_unverified) VALUES (?1,?2,?3,?4,?5,0) ON CONFLICT(game_id) DO UPDATE SET source_id=excluded.source_id,source_sha256=excluded.source_sha256,entry_id=excluded.entry_id,installed_version=excluded.installed_version,accepted_unverified=CASE WHEN game_source_installs.source_sha256=excluded.source_sha256 AND game_source_installs.entry_id=excluded.entry_id THEN game_source_installs.accepted_unverified ELSE 0 END",params![game.id,source,update.source_sha256,update.entry_id,update.installed_version]).map_err(database_error)?;
            } else {
                tx.execute("DELETE FROM game_source_installs WHERE game_id=?1",[&game.id]).map_err(database_error)?;
            }
        }
        for id in &stale {
            tx.execute("DELETE FROM game_source_installs WHERE game_id=?1",[id]).map_err(database_error)?;
            tx.execute("UPDATE games SET installation_root=NULL,executable_path=NULL WHERE id=?1",[id]).map_err(database_error)?;
        }
        tx.commit().map_err(database_error)
    })
}

fn load(database: &Database, root: &Path) -> Result<Option<Library>, String> {
    match manifest::read(root) {
        Ok(library) => Ok(library),
        Err(original) => {
            let path = root.join(FILE);
            let metadata = fs::symlink_metadata(&path).map_err(|_| original.clone())?;
            if !metadata.is_file()
                || metadata.file_type().is_symlink()
                || metadata.len() > 16 * 1024 * 1024
            {
                return Err(original);
            }
            let text = fs::read_to_string(&path).map_err(|_| original.clone())?;
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Legacy {
                format: u32,
                #[serde(default)]
                games: Vec<OldEntry>,
            }
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct OldEntry {
                id: String,
                name: String,
                folder: String,
                executable: String,
                steam_app_id: Option<u32>,
                source_id: Option<String>,
                entry_id: Option<String>,
                version: Option<String>,
            }
            let old: Legacy = toml::from_str(&text).map_err(|_| original.clone())?;
            if old.format != 1 {
                return Err(original);
            }
            let id = cached_library(database, root)?
                .map(|r| r.0)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let mut games = Vec::new();
            for game in old.games {
                if Path::new(&game.folder).is_absolute() {
                    continue;
                }
                let update = match (game.source_id, game.entry_id, game.version) {
                    (Some(source), Some(entry_id), Some(installed_version)) => {
                        let hash: Option<String> = database.with_connection(|c| {
                            c.query_row(
                                "SELECT url_sha256 FROM download_sources WHERE id=?1",
                                [source],
                                |r| r.get(0),
                            )
                            .optional()
                            .map(|v| v.flatten())
                            .map_err(database_error)
                        })?;
                        hash.map(|source_sha256| Update {
                            source_sha256,
                            entry_id,
                            installed_version,
                        })
                    }
                    _ => None,
                };
                let layout = if game.folder == game.id {
                    "legacy"
                } else {
                    "direct"
                };
                games.push(Entry {
                    id: game.id,
                    name: game.name,
                    steam_app_id: game.steam_app_id,
                    installation: Installation {
                        folder: game.folder,
                        executable: game.executable,
                        archive_layout: layout.into(),
                    },
                    update,
                });
            }
            let library = Library {
                format: 1,
                library_id: id,
                games,
            };
            manifest::validate(&library)?;
            let backup = root.join(format!("library.ldf.legacy-{}", uuid::Uuid::new_v4()));
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(backup)
                .map_err(|e| e.to_string())?;
            use std::io::Write;
            output
                .write_all(text.as_bytes())
                .and_then(|()| output.sync_all())
                .map_err(|e| e.to_string())?;
            manifest::save(root, &library)?;
            Ok(Some(library))
        }
    }
}

fn register(
    database: &Database,
    root: &Path,
    existing: Option<&Library>,
) -> Result<String, String> {
    let id = existing
        .map(|l| l.library_id.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    database.with_connection(|c| {
        if let Some(other) = c
            .query_row(
                "SELECT root FROM game_libraries WHERE id = ?1 AND root <> ?2",
                params![id, root.to_string_lossy()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(database_error)?
        {
            if Path::new(&other).exists() {
                return Err("This library ID is already registered at another location".into());
            }
            c.execute(
                "UPDATE game_libraries SET root=?2 WHERE id=?1",
                params![id, root.to_string_lossy()],
            )
            .map_err(database_error)?;
        }
        c.execute(
            "INSERT INTO game_libraries(id,root) VALUES (?1,?2) ON CONFLICT(root) DO NOTHING",
            params![id, root.to_string_lossy()],
        )
        .map_err(database_error)?;
        Ok(())
    })?;
    cached_library(database, root)?
        .map(|r| r.0)
        .ok_or_else(|| "Could not register library".into())
}

pub(crate) fn import(database: &Database, root: &Path) -> Result<(), String> {
    if !root.is_absolute() {
        return Err("Library directory must be absolute".into());
    }
    let root = dunce::canonicalize(root).map_err(|e| e.to_string())?;
    let _lock = manifest::lock(&root)?;
    import_locked(database, &root, None)
}

fn import_locked(
    database: &Database,
    root: &Path,
    timings: Option<&mut crate::startup_recovery::RecoveryTimings>,
) -> Result<(), String> {
    use crate::startup_recovery::RecoveryTimings;

    let library = RecoveryTimings::measure(
        timings,
        "library_manifest_load",
        || load(database, root),
        manifest_entries,
    )?
    .ok_or("No library.ldf in the selected directory")?;
    if cached_library(database, root)?.is_some_and(|(_, dirty)| dirty != 0) {
        return Err("Publish pending local changes before importing this library".into());
    }
    if cached_library(database, root)?.is_some_and(|(id, _)| id != library.library_id) {
        return Err("Library identity changed".into());
    }
    let conflict: Option<String> = database.with_connection(|c| {
        c.query_row(
            "SELECT root FROM game_libraries WHERE id=?1 AND root<>?2",
            params![library.library_id, root.to_string_lossy()],
            |r| r.get(0),
        )
        .optional()
        .map_err(database_error)
    })?;
    if conflict.is_some_and(|path| Path::new(&path).exists()) {
        return Err("This library is already registered at another location".into());
    }
    index(database, root, &library, true)?;
    let id = register(database, root, Some(&library))?;
    if id != library.library_id {
        return Err("Library identity changed".into());
    }
    database.with_connection(|c| {
        c.execute(
            "UPDATE game_libraries SET dirty=0,warning=NULL,manifest_hash=?2 WHERE root=?1",
            params![root.to_string_lossy(), fingerprint(&library)?],
        )
        .map_err(database_error)?;
        Ok(())
    })
}

fn manifest_entries(result: &Result<Option<Library>, String>) -> usize {
    result
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .map_or(0, |library| library.games.len())
}

pub(crate) fn sync(database: &Database, root: &Path) -> Result<(), String> {
    let root = dunce::canonicalize(root).map_err(|e| e.to_string())?;
    sync_with_timings(database, &root, None).map(|_| ())
}

fn sync_with_timings(
    database: &Database,
    root: &Path,
    mut timings: Option<&mut crate::startup_recovery::RecoveryTimings>,
) -> Result<Option<String>, String> {
    use crate::startup_recovery::RecoveryTimings;

    let _lock = RecoveryTimings::measure(
        timings.as_deref_mut(),
        "library_lock",
        || manifest::lock(root),
        |_| 1,
    )?;
    sync_locked(database, root, timings)
}

fn sync_locked(
    database: &Database,
    root: &Path,
    mut timings: Option<&mut crate::startup_recovery::RecoveryTimings>,
) -> Result<Option<String>, String> {
    use crate::startup_recovery::RecoveryTimings;

    let existing = RecoveryTimings::measure(
        timings.as_deref_mut(),
        "library_manifest_load",
        || load(database, root),
        manifest_entries,
    )?;
    let known = RecoveryTimings::measure(
        timings.as_deref_mut(),
        "library_cache_lookup",
        || cached_library(database, root),
        |_| 1,
    )?;
    if known.is_none()
        && let Some(library) = &existing
    {
        index(database, root, library, false)?;
    }
    let id = register(database, root, existing.as_ref())?;
    if existing.as_ref().is_some_and(|l| l.library_id != id) {
        return Err("Library identity does not match the registered directory".into());
    }
    let (desired, revision) = snapshot(database, root, id)?;
    let expected: Option<String> = database.with_connection(|c| {
        c.query_row(
            "SELECT manifest_hash FROM game_libraries WHERE root=?1",
            [root.to_string_lossy()],
            |r| r.get(0),
        )
        .map_err(database_error)
    })?;
    let desired_hash = fingerprint(&desired)?;
    let current_hash = existing.as_ref().map(fingerprint).transpose()?;
    if let (Some(expected), Some(current)) = (expected.as_deref(), current_hash.as_deref())
        && current != expected
        && current != desired_hash
    {
        return Err("Library changed outside this profile; local publication is pending. Import it before making local changes, or repair after reviewing the backup.".into());
    }
    if current_hash.as_deref() != Some(desired_hash.as_str()) {
        RecoveryTimings::measure(
            timings,
            "library_manifest_save",
            || manifest::save(root, &desired),
            |_| desired.games.len(),
        )?;
    }
    let clean = database.with_connection(|c| {
        let updated = c.execute(
            "UPDATE game_libraries SET dirty=CASE WHEN dirty=?2 THEN 0 ELSE dirty END,warning=NULL,manifest_hash=?3 WHERE root=?1 AND id=?4",
            params![root.to_string_lossy(), revision, desired_hash, desired.library_id],
        )
        .map_err(database_error)?;
        if updated == 0 {
            return Err("Library registration changed during publication".into());
        }
        check_clean_revision(c, root, &desired_hash)
    })?;
    Ok(clean.then_some(desired_hash))
}

#[derive(Debug)]
pub(crate) struct PublishedRoot {
    pub(crate) root: PathBuf,
    // The fingerprint identifies the content revision. The dirty counter resets on publication.
    pub(crate) revision: String,
}

pub(crate) fn is_clean_at_revision(
    database: &Database,
    canonical_root: &Path,
    revision: &str,
) -> Result<bool, String> {
    database.with_connection(|c| check_clean_revision(c, canonical_root, revision))
}

fn check_clean_revision(
    c: &rusqlite::Connection,
    root: &Path,
    revision: &str,
) -> Result<bool, String> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM game_libraries WHERE root=?1 AND dirty=0 AND manifest_hash=?2 AND warning IS NULL)",
        params![root.to_string_lossy(), revision],
        |r| r.get(0),
    )
    .map_err(database_error)
}

pub(crate) fn publish(database: &Database, root: &Path) -> Option<PublishedRoot> {
    publish_with_timings(database, root, None)
}

fn publish_with_timings(
    database: &Database,
    root: &Path,
    timings: Option<&mut crate::startup_recovery::RecoveryTimings>,
) -> Option<PublishedRoot> {
    let (root, error) = match dunce::canonicalize(root) {
        Ok(root) => match sync_with_timings(database, &root, timings) {
            Ok(revision) => return revision.map(|revision| PublishedRoot { root, revision }),
            Err(error) => (root, error),
        },
        Err(error) => (root.to_path_buf(), error.to_string()),
    };
    crate::application_log::failure("library_publication", &error);
    if cached_library(database, &root).ok().flatten().is_none()
        && let Err(register_error) = register(database, &root, None)
    {
        crate::application_log::failure("library_registration", register_error);
    }
    record_library_warning(database, &root, &error);
    None
}

fn record_library_warning(database: &Database, root: &Path, warning: &str) {
    if let Err(error) = database.with_connection(|c| {
        c.execute(
            "UPDATE game_libraries SET warning=?2 WHERE root=?1",
            params![root.to_string_lossy(), warning],
        )
        .map_err(database_error)?;
        Ok(())
    }) {
        crate::application_log::failure("library_warning", error);
    }
}

pub(crate) fn sync_default<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<(), String> {
    use tauri::Manager;
    let state = app.state::<crate::database::DatabaseState>();
    flush_registered(state.database()?);
    Ok(())
}

pub(crate) fn sync_storage(
    database: &Database,
    storage: &Path,
    published: Option<&PublishedRoot>,
) -> Result<(), String> {
    match crate::finalize_install::install_root(database, storage) {
        Ok(root) => {
            let current = published.is_some_and(|published| {
                dunce::canonicalize(&root)
                    .map_err(|error| error.to_string())
                    .and_then(|root| {
                        if root == published.root {
                            is_clean_at_revision(database, &root, &published.revision)
                        } else {
                            Ok(false)
                        }
                    })
                    .unwrap_or_else(|error| {
                        crate::application_log::failure("install_library_revision", error);
                        false
                    })
            });
            if !current {
                publish(database, &root);
            }
        }
        Err(error) => crate::application_log::failure("library_directory", error),
    }
    flush_registered(database);
    Ok(())
}

pub(crate) fn flush_registered(database: &Database) {
    flush_dirty(database, false, |root| {
        publish(database, root);
    });
}

fn flush_dirty(database: &Database, skip_recovering: bool, mut flush: impl FnMut(&Path)) {
    let pending = database.with_connection(|c| {
        let mut query = c
            .prepare("SELECT root FROM game_libraries WHERE dirty != 0 AND (?1 = 0 OR warning IS NOT ?2) ORDER BY root")
            .map_err(database_error)?;
        query
            .query_map(params![skip_recovering, RECOVERING_LIBRARY], |row| row.get::<_, String>(0))
            .map_err(database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)
    });
    match pending {
        Ok(roots) => {
            for root in roots {
                flush(Path::new(&root));
            }
        }
        Err(error) => crate::application_log::failure("library_index", error),
    }
}

fn refresh_locked(
    database: &Database,
    root: &Path,
    mut timings: Option<&mut crate::startup_recovery::RecoveryTimings>,
) -> Result<(), String> {
    use crate::startup_recovery::RecoveryTimings;

    let known = RecoveryTimings::measure(
        timings.as_deref_mut(),
        "library_cache_lookup",
        || cached_library(database, root),
        |_| 1,
    )?;
    if matches!(known, Some((_, 0))) && root.join(FILE).is_file() {
        let started = Instant::now();
        let result = import_locked(database, root, timings.as_deref_mut());
        if let Some(timings) = timings {
            timings.record("library_import", started, 1);
        }
        result
    } else {
        sync_locked(database, root, timings).map(|_| ())
    }
}

fn refresh_on_startup(
    database: &Database,
    registered_root: &Path,
    default_root: Option<&Path>,
    timings: &mut crate::startup_recovery::RecoveryTimings,
) {
    use crate::startup_recovery::RecoveryTimings;
    use manifest::LockError;

    let result = (|| {
        let root = dunce::canonicalize(registered_root)
            .map_err(|error| format!("Could not inspect library directory: {error}"))?;
        let _lock = RecoveryTimings::measure(
            Some(timings),
            "library_lock",
            || {
                if Some(root.as_path()) == default_root {
                    manifest::lock(&root).map_err(LockError::Io)
                } else {
                    manifest::try_lock_with_timeout(&root, STARTUP_LOCK_TIMEOUT)
                }
            },
            |_| 1,
        )
        .map_err(|error| match error {
            LockError::LockContended => RECOVERING_LIBRARY.to_owned(),
            LockError::Io(error) => error,
        })?;
        refresh_locked(database, &root, Some(timings))
    })();
    if let Err(warning) = result {
        crate::application_log::failure("library_startup", &warning);
        record_library_warning(database, registered_root, &warning);
    }
}

pub(crate) fn initialize(
    database: &Database,
    storage: &Path,
    timings: &mut crate::startup_recovery::RecoveryTimings,
) -> usize {
    let default_root = crate::finalize_install::install_root(database, storage)
        .and_then(|root| dunce::canonicalize(root).map_err(|error| error.to_string()))
        .map_err(|error| crate::application_log::failure("library_directory", error))
        .ok();
    let mut count = 0;
    match libraries(database) {
        Ok(libraries) => {
            count = libraries.len();
            for library in libraries {
                refresh_on_startup(
                    database,
                    Path::new(&library.root),
                    default_root.as_deref(),
                    timings,
                );
            }
        }
        Err(error) => crate::application_log::failure("library_index", error),
    }
    if let Some(root) = &default_root {
        publish_with_timings(database, root, Some(timings));
    }
    // Do not immediately retry a dirty root that already timed out in this pass.
    flush_dirty(database, true, |root| {
        refresh_on_startup(database, root, default_root.as_deref(), timings);
    });
    count
}

pub(crate) fn repair(database: &Database, root: &Path) -> Result<(), String> {
    if !root.is_absolute() || !regular_directory(root)? {
        return Err("Library directory must be an existing absolute path".into());
    }
    let root = dunce::canonicalize(root).map_err(|e| e.to_string())?;
    if cached_library(database, &root)?.is_none() {
        return Err("Library is not registered".into());
    }
    {
        let _lock = manifest::lock(&root)?;
        let recovering: bool = database.with_connection(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM game_libraries WHERE root=?1 AND warning=?2)",
                params![root.to_string_lossy(), RECOVERING_LIBRARY],
                |r| r.get(0),
            )
            .map_err(database_error)
        })?;
        if recovering {
            // Retry the deferred import or publication without replacing the catalog.
            let result = refresh_locked(database, &root, None);
            if let Err(error) = &result {
                record_library_warning(database, &root, error);
            }
            return result;
        }
        if root.join(FILE).exists() {
            let backup = root.join(format!("library.ldf.backup-{}", uuid::Uuid::new_v4()));
            fs::rename(root.join(FILE), backup).map_err(|e| e.to_string())?;
        }
    }
    sync(database, &root)
}

pub(crate) fn adopt_existing(database: &Database) -> Result<usize, String> {
    let candidates: Vec<(String, String, String)> = database.with_connection(|connection| {
        let mut query = connection.prepare(
            "SELECT id, COALESCE(name_override, automatic_name), executable_path
             FROM games
             WHERE steam_install_path IS NULL AND installation_root IS NULL AND executable_path IS NOT NULL
             ORDER BY COALESCE(name_override, automatic_name), id",
        ).map_err(database_error)?;
        query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .map_err(database_error)?
            .collect::<Result<_, _>>()
            .map_err(database_error)
    })?;
    let mut errors = Vec::new();
    let mut count = candidates.len();
    for (id, name, executable) in candidates {
        let adopted = game_root(Path::new(&executable)).and_then(|root| {
            database.with_connection(|connection| {
                connection.execute(
                    "UPDATE games SET installation_root = ?2 WHERE id = ?1 AND installation_root IS NULL AND steam_install_path IS NULL AND executable_path = ?3",
                    params![id, root.to_string_lossy(), executable],
                ).map_err(database_error)?;
                Ok(())
            })
        });
        if let Err(error) = adopted {
            errors.push(format!("{name}: {error}"));
        }
    }
    let completed: Vec<(String, String, String)> = database.with_connection(|connection| {
        let mut query = connection.prepare("SELECT d.id, g.installation_root, d.install_token FROM games g JOIN downloads d ON d.id = g.id WHERE d.status = ?1 AND d.install_token IS NOT NULL AND g.installation_root IS NOT NULL").map_err(database_error)?;
        query.query_map([DownloadStatus::Installed], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).map_err(database_error)?.collect::<Result<_, _>>().map_err(database_error)
    })?;
    count += completed.len();
    for (id, root, token) in completed {
        if let Err(error) = clear_install_markers(database, &id, Path::new(&root), &token) {
            errors.push(format!("{root}: {error}"));
        }
    }
    if errors.is_empty() {
        Ok(count)
    } else {
        Err(errors.join("; "))
    }
}

// Clearing the token makes the cleanup one-shot, so later startups do not touch the folder.
fn clear_install_markers(
    database: &Database,
    id: &str,
    root: &Path,
    token: &str,
) -> Result<(), String> {
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            crate::finalize_install::remove_install_markers(root, token)?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not inspect installation folder: {error}")),
    }
    store::clear_install_token(database, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emptying_stops_at_the_first_failed_game() {
        let game = |id: &str| LibraryGame {
            id: id.to_owned(),
            name: id.to_uppercase(),
        };
        let games = [game("a"), game("b"), game("c")];
        let mut removed = Vec::new();
        let mut steps = Vec::new();
        let app = tauri::test::mock_app();
        let outcome = empty_with(
            app.handle(),
            &games,
            |game, _| {
                removed.push(game.id.clone());
                match game.id.as_str() {
                    "a" => Ok(vec!["kept saves".to_owned()]),
                    _ => Err("disk full".to_owned()),
                }
            },
            |done, current| steps.push((done, current.map(str::to_owned))),
        );
        assert_eq!(removed, ["a", "b"]);
        assert_eq!(
            outcome,
            LibraryRemovalOutcome {
                warnings: vec!["kept saves".to_owned()],
                failure: Some(RemovalFailure {
                    game: "B".to_owned(),
                    message: "disk full".to_owned()
                }),
            }
        );
        assert_eq!(
            steps,
            [(0, Some("A".to_owned())), (1, Some("B".to_owned()))]
        );

        let mut steps = Vec::new();
        let outcome = empty_with(
            app.handle(),
            &games[..1],
            |_, _| Ok(Vec::new()),
            |done, current| {
                steps.push((done, current.map(str::to_owned)));
            },
        );
        assert_eq!(outcome.failure, None);
        assert_eq!(steps, [(0, Some("A".to_owned())), (1, None)]);
    }

    #[test]
    fn empty_flushes_usage_once() {
        use crate::{disk_usage::DiskUsageState, test_support::TempDir};
        use tauri::Manager;

        let games = ["a", "b", "c"].map(|id| LibraryGame {
            id: id.into(),
            name: id.into(),
        });
        for fail in [false, true] {
            let directory = TempDir::new();
            let file = directory.join("disk-usage.json");
            let entry =
                serde_json::json!({"path": "test", "bytes": 1, "partial": false, "measuredAt": 0});
            let initial = serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "games": {"a": entry, "b": entry, "c": entry}
            }))
            .unwrap();
            fs::write(&file, &initial).unwrap();
            let app = tauri::test::mock_builder()
                .manage(DiskUsageState::new(Ok(directory.path().to_owned())))
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .unwrap();
            let state = app.state::<DiskUsageState>();
            let outcome = empty_with(
                app.handle(),
                &games,
                |game, usage| {
                    if fail && game.id == "c" {
                        return Err("game is busy".into());
                    }
                    usage.invalidate(&game.id);
                    assert!(!state.cached_ids().contains(&game.id));
                    assert_eq!(state.persist_count(), 0);
                    assert_eq!(fs::read(&file).unwrap(), initial);
                    Ok(Vec::new())
                },
                |_, _| {},
            );
            assert_eq!(outcome.failure.is_some(), fail);
            let remaining: &[&str] = if fail { &["c"] } else { &[] };
            let reloaded = DiskUsageState::new(Ok(directory.path().to_owned()));
            assert_eq!(state.cached_ids(), remaining);
            assert_eq!(reloaded.cached_ids(), remaining);
            assert_eq!(state.persist_count(), 1);
        }
    }

    fn installed_fixture() -> (PathBuf, Database, String) {
        let directory =
            std::env::temp_dir().join(format!("legio-catalog-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory.join("profile")).unwrap();
        fs::create_dir_all(directory.join("games/Game")).unwrap();
        fs::write(directory.join("games/Game/game.exe"), b"game").unwrap();
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Game".into(),
                steam_app_id: Some(42),
            })
            .unwrap();
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE games SET executable_path=?2,installation_root=?3 WHERE id=?1",
                    params![
                        game.id,
                        directory
                            .join("games")
                            .join("Game")
                            .join("game.exe")
                            .to_string_lossy(),
                        directory.join("games").join("Game").to_string_lossy()
                    ],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        (directory, database, game.id)
    }

    #[test]
    fn summary_groups() {
        let (directory, database, id) = installed_fixture();
        let base = dunce::canonicalize(&directory).unwrap();
        let root = base.join("games");
        fs::create_dir(base.join("hop")).unwrap();
        let alias = base.join("hop").join("..").join("games");
        let missing = base.join("missing");
        let missing_alias = base.join("hop").join("..").join("missing");
        let add_library = |id: &str, root: &Path| {
            database
                .with_connection(|c| {
                    c.execute(
                        "INSERT INTO game_libraries (id, root) VALUES (?1, ?2)",
                        params![id, root.to_string_lossy()],
                    )
                    .map_err(database_error)
                })
                .unwrap();
        };
        database
            .with_connection(|c| {
                for (id, name, folder) in [
                    ("alpha", "alpha", alias.join("Alpha")),
                    ("missing", "Missing", missing.join("Game")),
                    ("missing-alias", "Missing alias", missing_alias.join("Game")),
                    ("detached", "Detached", base.join("detached").join("Game")),
                ] {
                    c.execute(
                    "INSERT INTO games (id, automatic_name, installation_root) VALUES (?1, ?2, ?3)",
                    params![id, name, folder.to_string_lossy()],
                ).map_err(database_error)?;
                }
                // A game can retain its hidden flag after its Steam install path is cleared.
                c.execute("INSERT INTO hidden_games (game_id) VALUES (?1)", [&id])
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();

        assert!(summaries(&database, &root).unwrap().is_empty());
        add_library("games", &root);
        let single = summaries(&database, &root).unwrap();
        let names = |summary: &LibrarySummary| {
            summary
                .games
                .iter()
                .map(|game| game.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(single.len(), 1);
        assert_eq!(names(&single[0]), ["alpha", "Game"]);

        add_library("a", &base.join("a"));
        add_library("alias", &alias);
        add_library("missing", &missing);
        add_library("z", &base.join("z"));
        let multiple = summaries(&database, &root).unwrap();
        assert_eq!(
            multiple
                .iter()
                .map(|s| s.library.id.as_str())
                .collect::<Vec<_>>(),
            ["games", "a", "alias", "missing", "z"]
        );
        assert!(multiple[0].is_default);
        assert_eq!(names(&multiple[0]), ["alpha", "Game"]);
        assert!(multiple[1].games.is_empty());
        assert_eq!(names(&multiple[2]), ["alpha"]);
        assert_eq!(names(&multiple[3]), ["Missing"]);
        assert_eq!(multiple[3].free_bytes, None);
        assert!(multiple[4].games.is_empty());
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn validates_published_revision() {
        let (directory, database, id) = installed_fixture();
        let root = dunce::canonicalize(directory.join("games")).unwrap();
        let first = publish(&database, &root.join("../games")).unwrap();
        assert_eq!(first.root, root);
        assert!(is_clean_at_revision(&database, &root, &first.revision).unwrap());
        database.set_playtime(&id, 12000, 12000).unwrap();
        assert!(is_clean_at_revision(&database, &root, &first.revision).unwrap());
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE games SET name_override='Renamed' WHERE id=?1",
                    [&id],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        assert!(!is_clean_at_revision(&database, &root, &first.revision).unwrap());
        let second = publish(&database, &root).unwrap();
        assert!(!is_clean_at_revision(&database, &root, &first.revision).unwrap());
        assert!(is_clean_at_revision(&database, &root, &second.revision).unwrap());
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn dirty_publication_is_not_verified() {
        let (directory, database, _) = installed_fixture();
        let root = dunce::canonicalize(directory.join("games")).unwrap();
        sync(&database, &root).unwrap();
        // Make a metadata change as the publication is recorded, before verification.
        database
            .with_connection(|c| {
                c.execute_batch(
                    "CREATE TEMP TRIGGER dirty_publication AFTER UPDATE OF manifest_hash ON game_libraries
                     BEGIN UPDATE games SET name_override='Pending' WHERE name_override IS NOT 'Pending'; END;",
                )
                .map_err(database_error)
            })
            .unwrap();
        assert!(publish(&database, &root).is_none());
        assert!(cached_library(&database, &root).unwrap().unwrap().1 > 0);
        flush_registered(&database);
        let library = manifest::read(&root).unwrap().unwrap();
        assert_eq!(library.games[0].name, "Pending");
        assert!(is_clean_at_revision(&database, &root, &fingerprint(&library).unwrap()).unwrap());
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn adoption_projects_candidates() {
        let directory = crate::test_support::TempDir::new();
        let database = Database::open(&directory).unwrap();
        database
            .with_connection(|c| {
                // Blobs fail the full game decoder, but adoption does not need these values.
                c.execute_batch(
                    "INSERT INTO games (id, automatic_name, name_override, executable_path, installation_root, steam_install_path, steam_account_id) VALUES
                       ('steam', 'Steam', x'00', 'Steam/game.exe', NULL, 'Steam', NULL),
                       ('rooted', 'Rooted', x'00', 'Rooted/game.exe', 'Keep', NULL, NULL),
                       ('missing-exe', 'Missing', x'00', NULL, NULL, NULL, NULL),
                       ('valid', 'Valid', NULL, 'Game/play.exe', NULL, NULL, x'00'),
                       ('z', 'Zulu', NULL, '', NULL, NULL, NULL),
                       ('b', 'Alpha', NULL, 'FailB/play.exe', NULL, NULL, NULL),
                       ('a', 'Zulu', 'Alpha', 'FailA/play.exe', NULL, NULL, NULL);
                     CREATE TEMP TRIGGER fail_adoption BEFORE UPDATE OF installation_root ON games
                     WHEN OLD.id IN ('a', 'b') BEGIN SELECT RAISE(FAIL, OLD.id); END;",
                )
                .map_err(database_error)
            })
            .unwrap();
        assert_eq!(
            adopt_existing(&database).unwrap_err(),
            "Alpha: local database error: a; Alpha: local database error: b; Zulu: Executable has no parent directory"
        );
        let root_for = |id: &str| -> Option<String> {
            database
                .with_connection(|c| {
                    c.query_row(
                        "SELECT installation_root FROM games WHERE id=?1",
                        [id],
                        |r| r.get(0),
                    )
                    .map_err(database_error)
                })
                .unwrap()
        };
        assert_eq!(root_for("valid").as_deref(), Some("Game"));
        assert_eq!(root_for("rooted").as_deref(), Some("Keep"));
        assert_eq!(root_for("steam"), None);
        assert_eq!(root_for("missing-exe"), None);
    }

    #[test]
    fn adoption_continues_past_failures_and_clears_tokens() {
        let (directory, database, id) = installed_fixture();
        let root = directory.join("games/Game");
        fs::write(root.join(".legio-install-intent"), "token").unwrap();
        let broken = database
            .create_game(crate::database::CreateGameInput {
                name: "Broken".into(),
                steam_app_id: None,
            })
            .unwrap();
        database
            .with_connection(|c| {
                // An empty executable path has no parent directory, so its adoption fails.
                c.execute(
                    "UPDATE games SET executable_path='' WHERE id=?1",
                    [&broken.id],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        crate::download_queue::store::TestDownload::new(
            &id,
            crate::download_queue::DownloadStatus::Installed,
        )
        .sha256("hash")
        .size(4)
        .downloaded(4)
        .install_token("token")
        .insert(&database)
        .unwrap();
        assert!(adopt_existing(&database).unwrap_err().contains("Broken"));
        assert!(!root.join(".legio-install-intent").exists());
        let token: Option<String> = database
            .with_connection(|c| {
                c.query_row(
                    "SELECT install_token FROM downloads WHERE id=?1",
                    [&id],
                    |row| row.get(0),
                )
                .map_err(database_error)
            })
            .unwrap();
        assert_eq!(token, None);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn unchanged_sync_preserves_manifest_contents_and_modification_time() {
        let (directory, database, _) = installed_fixture();
        let root = directory.join("games");
        sync(&database, &root).unwrap();
        let path = root.join(FILE);
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(100);
        file.set_modified(modified).unwrap();
        drop(file);
        let before = fs::read(&path).unwrap();
        sync(&database, &root).unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn another_profile_cannot_overwrite_a_manifest_that_changed_since_import() {
        let (directory, database, id) = installed_fixture();
        let root = directory.join("games");
        sync(&database, &root).unwrap();
        let other = Database::open(&directory.join("other")).unwrap();
        import(&other, &root).unwrap();
        let mut input = crate::database::UpdateGameInput {
            id: id.clone(),
            steam_app_id: Some(42),
            automatic_name: None,
            name_override: Some("Changed elsewhere".into()),
        };
        other.update_game(input.clone()).unwrap();
        sync(&other, &root).unwrap();
        input.name_override = Some("Local change".into());
        database.update_game(input).unwrap();
        assert!(sync(&database, &root).is_err());
        assert_eq!(
            manifest::read(&root).unwrap().unwrap().games[0].name,
            "Changed elsewhere"
        );
        drop(other);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn importing_removed_installations_preserves_history_without_republishing_them() {
        let (directory, database, id) = installed_fixture();
        let root = directory.join("games");
        sync(&database, &root).unwrap();
        let mut library = manifest::read(&root).unwrap().unwrap();
        library.games.clear();
        manifest::save(&root, &library).unwrap();
        import(&database, &root).unwrap();
        assert!(database.game(&id).unwrap().installation_root.is_none());
        sync(&database, &root).unwrap();
        assert!(manifest::read(&root).unwrap().unwrap().games.is_empty());
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn equivalent_parent_paths_are_indexed_and_normalized_for_pending_writes() {
        let (directory, database, id) = installed_fixture();
        let root = directory.join("games");
        let alias = root.join("../games/Game");
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE games SET installation_root=?2,executable_path=?3 WHERE id=?1",
                    params![
                        id,
                        alias.to_string_lossy(),
                        alias.join("game.exe").to_string_lossy()
                    ],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        sync(&database, &root).unwrap();
        assert_eq!(manifest::read(&root).unwrap().unwrap().games.len(), 1);
        assert_eq!(
            PathBuf::from(database.game(&id).unwrap().installation_root.unwrap()),
            dunce::canonicalize(root.join("Game")).unwrap()
        );
        assert_eq!(
            cached_library(&database, &dunce::canonicalize(&root).unwrap())
                .unwrap()
                .unwrap()
                .1,
            0
        );
        publish(&database, &root.join("../games"));
        assert_eq!(libraries(&database).unwrap().len(), 1);
        database
            .with_connection(|c| {
                c.execute("DELETE FROM games WHERE id=?1", [&id])
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        assert!(
            cached_library(&database, &dunce::canonicalize(&root).unwrap())
                .unwrap()
                .unwrap()
                .1
                > 0
        );
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn simultaneous_publications_keep_every_game() {
        let (directory, database, _) = installed_fixture();
        let root = directory.join("games");
        sync(&database, &root).unwrap();
        let database = std::sync::Arc::new(database);
        let workers: Vec<_> = (0..4)
            .map(|n| {
                let db = database.clone();
                let root = root.clone();
                std::thread::spawn(move || {
                    let folder = root.join(format!("Game{n}"));
                    fs::create_dir(&folder).unwrap();
                    fs::write(folder.join("game.exe"), b"game").unwrap();
                    let game = db
                        .create_game(crate::database::CreateGameInput {
                            name: format!("Game{n}"),
                            steam_app_id: None,
                        })
                        .unwrap();
                    db.with_connection(|c| {
                        c.execute(
                            "UPDATE games SET installation_root=?2,executable_path=?3 WHERE id=?1",
                            params![
                                game.id,
                                folder.to_string_lossy(),
                                folder.join("game.exe").to_string_lossy()
                            ],
                        )
                        .map_err(database_error)?;
                        Ok(())
                    })
                    .unwrap();
                    sync(&db, &root).unwrap();
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(manifest::read(&root).unwrap().unwrap().games.len(), 5);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn source_hash_is_stable_for_the_validated_url() {
        assert_eq!(
            source_hash("https://example.com/legio/main.json").unwrap(),
            "8f756aa62590a9b82af74a5ddc9f3e24124f511fdf8cc585c358db0e5a80b7d8"
        );
        assert_eq!(
            source_hash("https://EXAMPLE.com:443/legio/main.json").unwrap(),
            source_hash("https://example.com/legio/main.json").unwrap()
        );
        assert!(source_hash("http://example.com/source.json").is_err());
    }

    #[test]
    fn legacy_manifest_migration_retains_update_layout_and_original_backup() {
        let (directory, database, id) = installed_fixture();
        let root = directory.join("games");
        let old = format!(
            "format = 1\n[[games]]\nid = '{id}'\nname = 'Old game'\nfolder = '{id}'\nexecutable = 'Game/Game.exe'\n"
        );
        fs::write(root.join(FILE), &old).unwrap();
        let library = load(&database, &root).unwrap().unwrap();
        assert_eq!(library.games[0].installation.archive_layout, "legacy");
        assert_eq!(manifest::read(&root).unwrap().unwrap().games[0].id, id);
        let backup = fs::read_dir(&root)
            .unwrap()
            .find_map(|entry| {
                let path = entry.unwrap().path();
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("library.ldf.legacy-")
                    .then_some(path)
            })
            .unwrap();
        assert_eq!(fs::read_to_string(backup).unwrap(), old);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn importing_into_a_new_profile_restores_paths_and_unresolved_update_binding() {
        let (directory, database, id) = installed_fixture();
        let url = "https://example.com/legio/main.json";
        let hash = source_hash(url).unwrap();
        database.with_connection(|c| {
            c.execute("INSERT INTO download_sources(id,url,url_sha256,manifest,fetched_at) VALUES('source',?1,?2,x'7b7d',0)",params![url,hash]).map_err(database_error)?;
            c.execute("INSERT INTO game_source_installs(game_id,source_id,source_sha256,entry_id,installed_version,accepted_unverified) VALUES(?1,'source',?2,'variant','1.0',1)",params![id,hash]).map_err(database_error)?;
            Ok(())
        }).unwrap();
        sync(&database, &directory.join("games")).unwrap();
        let text = fs::read_to_string(directory.join("games/library.ldf")).unwrap();
        assert!(!text.contains(url));
        assert!(text.contains(&hash));
        let restored = Database::open(&directory.join("restored")).unwrap();
        import(&restored, &directory.join("games")).unwrap();
        assert_eq!(
            restored.game(&id).unwrap().executable_path,
            database.game(&id).unwrap().executable_path
        );
        let (source,accepted): (String,bool) = restored.with_connection(|c| c.query_row("SELECT source_id,accepted_unverified FROM game_source_installs WHERE game_id=?1",[&id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(database_error)).unwrap();
        assert_eq!(source, format!("sha256:{hash}"));
        assert!(!accepted);
        drop(restored);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn startup_defers_locked_roots() {
        let (directory, database, id) = installed_fixture();
        let root = dunce::canonicalize(directory.join("games")).unwrap();
        sync(&database, &root).unwrap();
        let mut library = manifest::read(&root).unwrap().unwrap();
        library.games.clear();
        manifest::save(&root, &library).unwrap();
        let dirty = directory.join("dirty");
        fs::create_dir(&dirty).unwrap();
        let dirty = dunce::canonicalize(dirty).unwrap();
        register(&database, &dirty, None).unwrap();
        let held = (
            manifest::lock(&root).unwrap(),
            manifest::lock(&dirty).unwrap(),
        );

        std::thread::scope(|scope| {
            let (send, receive) = std::sync::mpsc::channel();
            let (database, directory) = (&database, &directory);
            let worker = scope.spawn(move || {
                let mut timings = crate::startup_recovery::RecoveryTimings::default();
                let count = initialize(database, directory, &mut timings);
                send.send(count).unwrap();
            });
            let completed = receive.recv_timeout(Duration::from_secs(5));
            drop(held);
            worker.join().unwrap();
            assert_eq!(completed.unwrap(), 2);
        });

        assert!(database.game(&id).unwrap().installation_root.is_some());
        assert!(manifest::read(&dirty).unwrap().is_none());
        assert!(
            manifest::read(&directory.join("installed"))
                .unwrap()
                .is_some()
        );
        let status = libraries(&database).unwrap();
        for path in [&root, &dirty] {
            let library = status.iter().find(|l| Path::new(&l.root) == path).unwrap();
            assert_eq!(library.warning.as_deref(), Some(RECOVERING_LIBRARY));
        }

        let before = fs::read(root.join(FILE)).unwrap();
        repair(&database, &root).unwrap();
        assert_eq!(fs::read(root.join(FILE)).unwrap(), before);
        assert!(database.game(&id).unwrap().installation_root.is_none());
        initialize(
            &database,
            &directory,
            &mut crate::startup_recovery::RecoveryTimings::default(),
        );
        assert!(manifest::read(&dirty).unwrap().is_some());
        assert!(
            libraries(&database)
                .unwrap()
                .iter()
                .all(|l| l.warning.is_none())
        );
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn pending_deletion_does_not_resurrect_a_game_after_restart() {
        let (directory, database, id) = installed_fixture();
        let root = directory.join("games");
        sync(&database, &root).unwrap();
        database
            .with_connection(|c| {
                c.execute("DELETE FROM games WHERE id=?1", [&id])
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        drop(database);
        let database = Database::open(&directory.join("profile")).unwrap();
        initialize(
            &database,
            &directory,
            &mut crate::startup_recovery::RecoveryTimings::default(),
        );
        assert!(database.games().unwrap().is_empty());
        assert!(manifest::read(&root).unwrap().unwrap().games.is_empty());
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn corrupt_manifest_does_not_fail_a_committed_removal_and_can_be_repaired() {
        let (directory, database, id) = installed_fixture();
        let root = directory.join("games");
        sync(&database, &root).unwrap();
        fs::write(root.join(FILE), "{broken").unwrap();
        database.remove_game(&id).unwrap();
        assert!(database.games().unwrap().is_empty());
        assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "{broken");
        assert!(libraries(&database).unwrap()[0].warning.is_some());
        repair(&database, &root).unwrap();
        assert!(manifest::read(&root).unwrap().unwrap().games.is_empty());
        assert!(fs::read_dir(&root).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("library.ldf.backup-")
        }));
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn import_rejects_paths_that_escape_the_library_without_creating_games() {
        let (directory, database, _) = installed_fixture();
        let root = directory.join("games");
        sync(&database, &root).unwrap();
        let mut value = manifest::read(&root).unwrap().unwrap();
        value.games[0].installation.executable = "../../outside.exe".into();
        fs::write(root.join(FILE), serde_json::to_vec(&value).unwrap()).unwrap();
        let fresh = Database::open(&directory.join("fresh")).unwrap();
        assert!(import(&fresh, &root).is_err());
        assert!(fresh.games().unwrap().is_empty());
        drop(fresh);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn json_manifest_uses_relative_installation_paths() {
        let directory = std::env::temp_dir().join(format!("legio-json-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory).unwrap();
        let root = directory.join("games");
        fs::create_dir_all(root.join("Game/bin")).unwrap();
        fs::write(root.join("Game/bin/game.exe"), b"game").unwrap();
        let game = database
            .create_game(crate::database::CreateGameInput {
                name: "Game".into(),
                steam_app_id: Some(42),
            })
            .unwrap();
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE games SET executable_path = ?2, installation_root = ?3 WHERE id = ?1",
                    rusqlite::params![
                        game.id,
                        root.join("Game/bin/game.exe").to_string_lossy(),
                        root.join("Game").to_string_lossy()
                    ],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        sync(&database, &root).unwrap();
        let text = fs::read_to_string(root.join(FILE)).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(manifest["games"][0]["installation"]["folder"], "Game");
        assert_eq!(
            manifest["games"][0]["installation"]["executable"],
            "bin/game.exe"
        );
        assert!(!text.contains(directory.to_str().unwrap()));
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn recorded_root_preserves_sibling_resources() {
        let directory = std::env::temp_dir().join(format!("legio-root-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(directory.join("Game/bin")).unwrap();
        fs::write(directory.join("Game/bin/game.exe"), b"game").unwrap();
        fs::write(directory.join("Game/assets.dat"), b"resources").unwrap();
        let executable = dunce::canonicalize(directory.join("Game/bin/game.exe")).unwrap();
        let recorded = directory.join("Game");
        assert_eq!(
            installation_root(Some(recorded.to_str().unwrap()), &executable).unwrap(),
            dunce::canonicalize(&recorded).unwrap()
        );
        assert_eq!(
            installation_root(None, &executable).unwrap(),
            executable.parent().unwrap()
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn detects_normal_and_unreal_game_roots() {
        assert_eq!(
            game_root(Path::new("Games/Game/Game.exe")).unwrap(),
            Path::new("Games/Game")
        );
        assert_eq!(
            game_root(Path::new(
                "Games/Outer/Inner/Binaries/Win64/Inner-Win64-Shipping.exe"
            ))
            .unwrap(),
            Path::new("Games/Outer")
        );
        assert_eq!(
            game_root(Path::new(
                "Games/Outer/Other/binaries/win64/Any-WIN64-SHIPPING.EXE"
            ))
            .unwrap(),
            Path::new("Games/Outer")
        );
        assert_eq!(
            game_root(Path::new("Games/Game/Any-Win64-Shipping.exe")).unwrap(),
            Path::new("Games/Game")
        );
        assert_eq!(
            game_root(Path::new("Games/Inner/Binaries/Win64/Game.exe")).unwrap(),
            Path::new("Games/Inner/Binaries/Win64")
        );
    }

    fn staged_tree(files: &[&str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("legio-stage-{}", uuid::Uuid::new_v4()));
        for file in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"x").unwrap();
        }
        root
    }

    #[test]
    fn staged_game_root_skips_wrappers_and_extras() {
        // (staged files, selected executable, expected root relative to the stage)
        let cases: [(&[&str], &str, &str); 5] = [
            (
                &[
                    "Game-Site.com/Read_Me.txt",
                    "Game-Site.com/Site.url",
                    "Game-Site.com/_CommonRedist/vc.exe",
                    "Game-Site.com/Game/Game.exe",
                    "Game-Site.com/Game/Game_Data/level0",
                ],
                "Game-Site.com/Game/Game.exe",
                "Game-Site.com/Game",
            ),
            (
                &[
                    "Site/_CommonRedist/vc.exe",
                    "Site/Game/bin/x64/Game.exe",
                    "Site/Game/data/a.pak",
                ],
                "Site/Game/bin/x64/Game.exe",
                "Site/Game",
            ),
            (
                &["Game.exe", "data/a.pak", "_CommonRedist/vc.exe"],
                "Game.exe",
                "",
            ),
            (
                &["Game/bin/Game.exe", "Other/a.dat"],
                "Game/bin/Game.exe",
                "Game/bin",
            ),
            (
                &["Game/Game.exe", "OnlineFix/OnlineFix64.dll"],
                "Game/Game.exe",
                "Game",
            ),
        ];
        for (files, executable, expected) in cases {
            let stage = staged_tree(files);
            let root = staged_game_root(&stage, Path::new(executable)).unwrap();
            assert_eq!(root, stage.join(expected), "{executable}");
            fs::remove_dir_all(stage).unwrap();
        }
    }

    #[test]
    fn folder_names_are_portable_and_never_overwrite_existing_games() {
        let directory =
            std::env::temp_dir().join(format!("legio-library-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory).unwrap();
        fs::create_dir(directory.join("GAME")).unwrap();
        database
            .with_connection(|connection| {
                assert_eq!(
                    available_target(connection, &directory, "Game")?,
                    directory.join("Game (2)")
                );
                Ok(())
            })
            .unwrap();
        database
            .with_connection(|connection| {
                assert_eq!(
                    available_target(connection, &directory, "library.ldf")?,
                    directory.join("library.ldf (2)")
                );
                Ok(())
            })
            .unwrap();
        assert_eq!(folder_name("CON.exe"), "_CON.exe");
        assert_eq!(folder_name("../A:B?*"), "_A_B__");
        assert_eq!(folder_name("..."), "Game");
        let unicode = folder_name(&"🎮".repeat(100));
        assert!(unicode.len() <= 200);
        fs::create_dir(directory.join(unicode)).unwrap();
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn corrupt_library_is_preserved() {
        let directory =
            std::env::temp_dir().join(format!("legio-library-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory).unwrap();
        fs::write(directory.join(FILE), "[broken").unwrap();
        assert!(sync(&database, &directory).is_err());
        assert_eq!(fs::read_to_string(directory.join(FILE)).unwrap(), "[broken");
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    fn app_data(directory: &Path) -> PathBuf {
        dunce::canonicalize(directory.join("profile")).unwrap()
    }

    fn add_library(database: &Database, directory: &Path, folder: &str) -> Result<String, String> {
        let selected = directory.join(folder);
        fs::create_dir_all(&selected).unwrap();
        add(database, &selected, &app_data(directory), &[])
    }

    #[test]
    fn added_folder_becomes_a_legio_library_removable_once_empty() {
        let (directory, database, id) = installed_fixture();
        let default_root = dunce::canonicalize(directory.join("games")).unwrap();
        sync(&database, &default_root).unwrap();
        let added = add_library(&database, &directory, "drive").unwrap();
        let root = dunce::canonicalize(directory.join("drive").join(LIBRARY_FOLDER)).unwrap();
        assert!(root.join(FILE).is_file());
        assert_eq!(add_library(&database, &directory, "drive").unwrap(), added);
        assert_eq!(
            add(&database, &root, &app_data(&directory), &[]).unwrap(),
            added
        );
        let place = |folder: Option<PathBuf>| {
            database
                .with_connection(|c| {
                    c.execute(
                        "UPDATE games SET installation_root=?2 WHERE id=?1",
                        params![id, folder.map(|f| f.to_string_lossy().into_owned())],
                    )
                    .map_err(database_error)?;
                    Ok(())
                })
                .unwrap();
        };
        place(Some(root.join("Game")));
        let summary = summaries(&database, &default_root).unwrap();
        assert!(summary[0].is_default);
        let library = summary.iter().find(|s| s.library.id == added).unwrap();
        assert_eq!(library.games.len(), 1);
        assert!(library.free_bytes.is_some());
        assert!(remove(&database, &added, &default_root).is_err());
        place(None);
        remove(&database, &added, &default_root).unwrap();
        assert!(libraries(&database).unwrap().iter().all(|l| l.id != added));
        assert!(root.join(FILE).is_file());
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn add_refuses_overlapping_or_protected_folders() {
        let (directory, database, _) = installed_fixture();
        sync(&database, &directory.join("games")).unwrap();
        // games/Game is both inside the default library and a game installation.
        assert!(add_library(&database, &directory, "games/Game").is_err());
        assert!(add_library(&database, &directory, "profile/nested").is_err());
        let personal = directory.join("personal");
        fs::create_dir_all(personal.join("Legio/Documents")).unwrap();
        let protected = [dunce::canonicalize(personal.join("Legio/Documents")).unwrap()];
        assert!(add(&database, &personal, &app_data(&directory), &protected).is_err());
        assert!(!directory.join("games/Game").join(LIBRARY_FOLDER).exists());
        assert!(
            !directory
                .join("profile/nested")
                .join(LIBRARY_FOLDER)
                .exists()
        );
        assert!(add(&database, Path::new("relative"), &app_data(&directory), &[]).is_err());
        #[cfg(unix)]
        {
            fs::create_dir_all(directory.join("target")).unwrap();
            std::os::unix::fs::symlink(directory.join("target"), directory.join("link")).unwrap();
            assert!(
                add(
                    &database,
                    &directory.join("link"),
                    &app_data(&directory),
                    &[]
                )
                .is_err()
            );
            assert!(!directory.join("target").join(LIBRARY_FOLDER).exists());
        }
        assert_eq!(libraries(&database).unwrap().len(), 1);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn removal_waits_for_active_downloads() {
        let (directory, database, _) = installed_fixture();
        let default_root = dunce::canonicalize(directory.join("games")).unwrap();
        sync(&database, &default_root).unwrap();
        let added = add_library(&database, &directory, "drive").unwrap();
        for (id, status) in [
            ("active", crate::download_queue::DownloadStatus::Queued),
            ("failed", crate::download_queue::DownloadStatus::Failed),
        ] {
            crate::download_queue::store::TestDownload::new(id, status)
                .size(4)
                .library(&added)
                .insert(&database)
                .unwrap();
        }
        assert_eq!(
            remove(&database, &added, &default_root).unwrap_err(),
            "Finish or cancel the downloads for this library first"
        );
        let attached = |database: &Database| -> i64 {
            database
                .with_connection(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM downloads WHERE library_id IS NOT NULL",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(database_error)
                })
                .unwrap()
        };
        assert_eq!(attached(&database), 2);
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE downloads SET status='cancelled' WHERE id='active'",
                    [],
                )
                .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        remove(&database, &added, &default_root).unwrap();
        assert_eq!(attached(&database), 0);
        assert_eq!(
            library_root(&database, &added).unwrap_err(),
            UNAVAILABLE_LIBRARY
        );
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn default_library_cannot_be_removed() {
        let (directory, database, _) = installed_fixture();
        let root = dunce::canonicalize(directory.join("games")).unwrap();
        sync(&database, &root).unwrap();
        let id = cached_library(&database, &root).unwrap().unwrap().0;
        assert_eq!(
            remove(&database, &id, &root).unwrap_err(),
            "The default library cannot be removed"
        );
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn preflight_blocks_empty_callback_when_download_is_queued() {
        let (directory, database, _) = installed_fixture();
        let default_root = directory.join("games");
        let added = add_library(&database, &directory, "extra").unwrap();
        crate::download_queue::store::TestDownload::new(
            "queued-job",
            crate::download_queue::DownloadStatus::Queued,
        )
        .size(4)
        .library(&added)
        .insert(&database)
        .unwrap();
        let mut uninstall_called = false;
        let error = remove_with(&database, &added, &default_root, || {
            uninstall_called = true;
            Ok(LibraryRemovalOutcome {
                warnings: Vec::new(),
                failure: None,
            })
        })
        .unwrap_err();
        assert_eq!(
            error,
            "Finish or cancel the downloads for this library first"
        );
        assert!(!uninstall_called);
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reservation_blocks_concurrent_admission_until_guard_drops() {
        let reservations = std::sync::Arc::new(LibraryReservations::default());
        let guard = reservations.try_reserve("lib-1").unwrap();
        assert!(reservations.try_reserve("lib-1").is_err());

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let shared = std::sync::Arc::clone(&reservations);
        let handle = std::thread::spawn(move || {
            let result = shared.ensure_available("lib-1");
            entered_tx.send(result).unwrap();
            release_rx.recv().unwrap();
        });

        let blocked = entered_rx.recv().unwrap();
        assert!(blocked.is_err());
        assert!(reservations.ensure_available("lib-2").is_ok());

        drop(guard);
        assert!(reservations.ensure_available("lib-1").is_ok());
        release_tx.send(()).unwrap();
        handle.join().unwrap();
    }
}
