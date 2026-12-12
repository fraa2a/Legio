use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

use crate::{
    database::{Database, DatabaseState, Game, database_error},
    finalize_install, game_library,
    game_lifecycle::GameLaunchManager,
    library_manifest::FILE,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferResult {
    game: Game,
    pub(crate) warning: Option<String>,
}

/// Linux's limit on links followed while resolving one path.
#[cfg(unix)]
const MAX_LINK_HOPS: usize = 40;

#[cfg(unix)]
enum LinkStep {
    Up,
    Into(std::ffi::OsString),
}

/// Returns the steps of a relative link target, or None when the target is absolute.
#[cfg(unix)]
fn link_steps(target: &Path) -> Option<Vec<LinkStep>> {
    use std::path::Component;
    target
        .components()
        .filter(|component| *component != Component::CurDir)
        .map(|component| match component {
            Component::ParentDir => Some(LinkStep::Up),
            Component::Normal(name) => Some(LinkStep::Into(name.to_owned())),
            _ => None,
        })
        .collect()
}

/// Returns a link's target after proving that it resolves inside `root`.
///
/// Resolution mirrors the kernel's, but intermediate links are read from the source tree and
/// expanded in place instead of being followed, so every directory the walk enters is a real
/// directory below `root`. Climbing above `root` or meeting an absolute target anywhere in the
/// chain is refused. The final component is not followed: a link there is validated as its own
/// entry, which keeps cyclic links finite. Steps after a missing component stay lexical, so a
/// dangling link is kept only when even its lexical target is contained.
#[cfg(unix)]
fn contained_link_target(root: &Path, link: &Path) -> Result<PathBuf, String> {
    use std::collections::VecDeque;
    let escapes = || {
        format!(
            "Transfer source contains a symbolic link that points outside the game folder: {}",
            link.display()
        )
    };
    let read = |path: &Path| {
        fs::read_link(path)
            .map_err(|error| format!("Could not read symbolic link {}: {error}", path.display()))
    };
    let target = read(link)?;
    let mut resolved: Vec<std::ffi::OsString> = link
        .parent()
        .and_then(|parent| parent.strip_prefix(root).ok())
        .ok_or_else(escapes)?
        .iter()
        .map(ToOwned::to_owned)
        .collect();
    let mut pending = VecDeque::from(link_steps(&target).ok_or_else(escapes)?);
    let mut hops = 0;
    while let Some(step) = pending.pop_front() {
        let name = match step {
            LinkStep::Up => {
                resolved.pop().ok_or_else(escapes)?;
                continue;
            }
            LinkStep::Into(name) => name,
        };
        resolved.push(name);
        if pending.is_empty() {
            break;
        }
        let current = root.join(resolved.iter().collect::<PathBuf>());
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                hops += 1;
                if hops > MAX_LINK_HOPS {
                    return Err(format!(
                        "Transfer source contains a symbolic link loop: {}",
                        link.display()
                    ));
                }
                resolved.pop();
                for step in link_steps(&read(&current)?)
                    .ok_or_else(escapes)?
                    .into_iter()
                    .rev()
                {
                    pending.push_front(step);
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "Could not inspect symbolic link target {}: {error}",
                    current.display()
                ));
            }
        }
    }
    Ok(target)
}

#[cfg(not(unix))]
fn contained_link_target(_root: &Path, link: &Path) -> Result<PathBuf, String> {
    Err(format!(
        "Transfer source contains a symbolic link: {}",
        link.display()
    ))
}

/// Checks every link below `directory` before anything is copied, without following links.
fn validate_links(root: &Path, directory: &Path) -> Result<(), String> {
    for entry in fs::read_dir(directory)
        .map_err(|error| format!("Could not read source directory: {error}"))?
    {
        let entry = entry.map_err(|error| format!("Could not read source entry: {error}"))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("Could not inspect source entry: {error}"))?;
        if file_type.is_symlink() {
            contained_link_target(root, &entry.path())?;
        } else if file_type.is_dir() {
            validate_links(root, &entry.path())?;
        }
    }
    Ok(())
}

/// Recreates a contained link with its original relative target.
#[cfg(unix)]
fn copy_link(root: &Path, from: &Path, to: &Path) -> Result<(), String> {
    let target = contained_link_target(root, from)?;
    std::os::unix::fs::symlink(target, to)
        .map_err(|error| format!("Could not create symbolic link: {error}"))
}

#[cfg(not(unix))]
fn copy_link(root: &Path, from: &Path, _to: &Path) -> Result<(), String> {
    // Every link is refused on this platform, so this always returns the error.
    contained_link_target(root, from).map(|_| ())
}

fn copy_directory(root: &Path, source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir(destination)
        .map_err(|error| format!("Could not create transfer directory: {error}"))?;
    copy_contents(root, source, destination)
}

fn copy_contents(root: &Path, source: &Path, destination: &Path) -> Result<(), String> {
    for entry in
        fs::read_dir(source).map_err(|error| format!("Could not read source directory: {error}"))?
    {
        let entry = entry.map_err(|error| format!("Could not read source entry: {error}"))?;
        if [MARKER, ".legio-install-intent", ".legio-copy-token"]
            .iter()
            .any(|name| entry.file_name() == *name)
        {
            continue;
        }
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let metadata = fs::symlink_metadata(&from)
            .map_err(|error| format!("Could not inspect source entry: {error}"))?;
        if metadata.file_type().is_symlink() {
            // Link permissions are not meaningful, and setting them would follow the link.
            copy_link(root, &from, &to)?;
            continue;
        }
        if metadata.is_dir() {
            copy_directory(root, &from, &to)?;
        } else if metadata.is_file() {
            let mut options = fs::OpenOptions::new();
            options.read(true);
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW);
            }
            let mut input = options
                .open(&from)
                .map_err(|error| format!("Could not open source file: {error}"))?;
            if !input
                .metadata()
                .map_err(|error| error.to_string())?
                .is_file()
            {
                return Err("Transfer source file changed during copy".to_owned());
            }
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&to)
                .map_err(|error| format!("Could not create destination file: {error}"))?;
            crate::filesystem_copy::copy(&mut input, &mut output)
                .map_err(|error| format!("Could not copy game file: {error}"))?;
            output
                .sync_all()
                .map_err(|error| format!("Could not sync game file: {error}"))?;
        } else {
            return Err("Transfer source contains an unsupported file type".to_owned());
        }
        fs::set_permissions(&to, metadata.permissions())
            .map_err(|error| format!("Could not preserve file permissions: {error}"))?;
    }
    fs::set_permissions(
        destination,
        fs::metadata(source)
            .map_err(|error| error.to_string())?
            .permissions(),
    )
    .map_err(|error| format!("Could not preserve installation permissions: {error}"))?;
    finalize_install::sync_directory(destination)
}

fn require_not_running(source: &Path) -> Result<(), String> {
    if source.exists() && crate::download_policy::external_busy(source)? {
        return Err("Close the game before transferring its files".into());
    }
    Ok(())
}

fn transfer(app: &AppHandle, game_id: &str, library_id: &str) -> Result<TransferResult, String> {
    crate::startup_recovery::require_ready(app)?;
    let manager = app.state::<GameLaunchManager>();
    let operation = manager.operation()?;
    let database_state = app.state::<DatabaseState>();
    let database = database_state.database()?;
    manager.require_modifiable(database, game_id)?;
    let blocked = database.with_connection(|connection| {
        crate::download_queue::store::blocks_game_change(connection, game_id)
    })?;
    if blocked {
        return Err("Finish or cancel this game's download or update before transferring".into());
    }
    let _reservation = manager.reserve_transfer(game_id)?;
    drop(operation);
    let database = app.state::<DatabaseState>();
    let game = database.database()?.game(game_id)?;
    if game.steam_install_path.is_some() {
        return Err("Steam-managed games must be transferred through Steam".to_owned());
    }
    let executable = game
        .executable_path
        .as_deref()
        .ok_or_else(|| "Select a game executable first".to_owned())?;
    let executable = dunce::canonicalize(executable)
        .map_err(|error| format!("Could not inspect game executable: {error}"))?;
    let source =
        crate::game_library::installation_root(game.installation_root.as_deref(), &executable)?;
    require_not_running(&source)?;
    if !source.is_dir() {
        return Err("Transfer source is not a directory".to_owned());
    }
    if source.parent().is_none() {
        return Err("The filesystem root cannot be transferred".to_owned());
    }
    let relative = executable
        .strip_prefix(&source)
        .map_err(|_| "Game executable is outside the selected source directory".to_owned())?;
    if relative.as_os_str().is_empty() {
        return Err("Transfer source must be a directory".to_owned());
    }
    let relative = relative.to_path_buf();
    app.state::<crate::game_library::LibraryReservations>()
        .ensure_available(library_id)?;
    let parent = crate::game_library::library_root(database.database()?, library_id)?;
    let parent = dunce::canonicalize(&parent)
        .map_err(|error| format!("Could not inspect destination library: {error}"))?;
    let destination = database.database()?.with_connection(|connection| {
        crate::game_library::available_target(
            connection,
            &parent,
            match source
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("Game directory name is not valid UTF-8")?
            {
                name if name == game.id => &game.name,
                name => name,
            },
        )
    })?;
    require_exclusive(database.database()?, game_id, &source, &destination)?;
    if destination.starts_with(&source) || source.starts_with(&destination) {
        return Err("Source and destination directories overlap".to_owned());
    }
    let temporary = parent.join(format!(".legio-transfer-{}", Uuid::new_v4()));
    let intent = TransferIntent {
        game_id: game_id.to_owned(),
        source,
        destination,
        temporary,
        relative,
        phase: "prepared".to_owned(),
    };
    database.database()?.with_connection(|connection| {
        connection.execute(
            "INSERT INTO game_transfers (game_id, source, destination, temporary, executable_relative, phase) VALUES (?1, ?2, ?3, ?4, ?5, 'prepared')",
            params![intent.game_id, intent.source.to_string_lossy(), intent.destination.to_string_lossy(), intent.temporary.to_string_lossy(), intent.relative.to_string_lossy()],
        ).map_err(database_error)?;
        Ok(())
    })?;
    if !move_transfer(
        database.database()?,
        &intent,
        finalize_install::publish_noreplace,
    )? {
        prepare_transfer(database.database()?, &intent)?;
        if let Err(error) = require_not_running(&intent.source) {
            rollback_prepared(database.database()?, &intent, true)
                .map_err(|cleanup| format!("{error}; could not release transfer: {cleanup}"))?;
            return Err(error);
        }
    }
    commit_transfer(database.database()?, &intent)?;
    let cleanup =
        cleanup_transfer(database.database()?, &intent).unwrap_or_else(|warning| TransferCleanup {
            warning: Some(warning),
            ..Default::default()
        });
    if let Some(old_library) = game
        .installation_root
        .as_deref()
        .and_then(|root| Path::new(root).parent())
    {
        retry_source_publication(database.database()?, old_library, &cleanup.published);
    }
    game_library::sync_default(app)?;
    Ok(TransferResult {
        game: database.database()?.game(game_id)?,
        warning: cleanup.warning,
    })
}

fn retry_source_publication(
    database: &Database,
    root: &Path,
    published: &HashMap<PathBuf, String>,
) {
    if !root.join(FILE).is_file() {
        return;
    }
    let current = dunce::canonicalize(root)
        .map_err(|error| error.to_string())
        .and_then(|root| match published.get(&root) {
            Some(revision) => game_library::is_clean_at_revision(database, &root, revision),
            None => Ok(false),
        })
        .unwrap_or_else(|error| {
            crate::application_log::failure("transfer_library_revision", error);
            false
        });
    if !current {
        game_library::publish(database, root);
    }
}

/// Refuses a transfer that would move or land inside another game's files.
fn require_exclusive(
    database: &Database,
    game_id: &str,
    source: &Path,
    destination: &Path,
) -> Result<(), String> {
    use crate::game_uninstall::overlaps_other_game;
    if overlaps_other_game(database, game_id, source)? {
        return Err("Another library game shares the selected source directory".to_owned());
    }
    if overlaps_other_game(database, game_id, destination)? {
        return Err("Another library game shares the destination directory".to_owned());
    }
    Ok(())
}

const MARKER: &str = ".legio-transfer-owner";

struct TransferIntent {
    game_id: String,
    source: PathBuf,
    destination: PathBuf,
    temporary: PathBuf,
    relative: PathBuf,
    phase: String,
}

/// Canonicalizes the nearest existing ancestor, since a moved source no longer exists.
fn canonical_path(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => canonical_path(parent).join(name),
        _ => path.to_path_buf(),
    })
}

fn remap(value: Option<String>, source: &Path, destination: &Path) -> Option<String> {
    value.map(|value| {
        let path = canonical_path(Path::new(&value));
        let source = canonical_path(source);
        match path.strip_prefix(source) {
            Ok(relative) => destination.join(relative).to_string_lossy().into_owned(),
            Err(_) => value,
        }
    })
}

fn owns_directory(directory: &Path, intent: &TransferIntent) -> bool {
    if !fs::symlink_metadata(directory)
        .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
    {
        return false;
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    use std::io::Read;
    let Ok(file) = options.open(directory.join(MARKER)) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() <= 4096)
    {
        return false;
    }
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).is_ok()
        && bytes == intent.temporary.to_string_lossy().as_bytes()
}

fn owns_destination(intent: &TransferIntent) -> bool {
    owns_directory(&intent.destination, intent)
}

fn commit_transfer(database: &Database, intent: &TransferIntent) -> Result<(), String> {
    require_not_running(&intent.source)?;
    if !intent.destination.exists() {
        finalize_install::publish_noreplace(&intent.temporary, &intent.destination)
            .map_err(|error| format!("Could not publish transferred game: {error}"))?;
        finalize_install::sync_directory(
            intent
                .destination
                .parent()
                .ok_or("Transfer target has no parent")?,
        )?;
    }
    if !owns_destination(intent) || !intent.destination.join(&intent.relative).is_file() {
        return Err("Transfer target is not the completed copy owned by Legio".to_owned());
    }
    database.with_connection(|connection| {
        let transaction = connection.unchecked_transaction().map_err(database_error)?;
        for (table, column) in [
            ("game_native_launch_config", "working_directory"),
            ("game_compatibility_overrides", "working_directory"),
            ("game_compatibility_overrides", "prefix_path"),
            ("game_compatibility_overrides", "runner_path"),
        ] {
            let sql = format!("SELECT {column} FROM {table} WHERE game_id = ?1");
            use rusqlite::OptionalExtension;
            let value: Option<String> = transaction
                .query_row(&sql, [&intent.game_id], |row| row.get(0))
                .optional()
                .map_err(database_error)?
                .flatten();
            let value = remap(value, &intent.source, &intent.destination);
            transaction
                .execute(
                    &format!("UPDATE {table} SET {column} = ?2 WHERE game_id = ?1"),
                    params![intent.game_id, value],
                )
                .map_err(database_error)?;
        }
        transaction
            .execute(
                "UPDATE games SET executable_path = ?2, installation_root = ?3 WHERE id = ?1",
                params![
                    intent.game_id,
                    intent.destination.join(&intent.relative).to_string_lossy(),
                    intent.destination.to_string_lossy()
                ],
            )
            .map_err(database_error)?;
        crate::download_queue::store::set_installed_final_path(
            &transaction,
            &intent.game_id,
            &intent.destination.to_string_lossy(),
        )?;
        transaction
            .execute(
                "UPDATE game_transfers SET phase = 'committed' WHERE game_id = ?1",
                [&intent.game_id],
            )
            .map_err(database_error)?;
        transaction.commit().map_err(database_error)
    })
}

#[derive(Default)]
struct TransferCleanup {
    warning: Option<String>,
    published: HashMap<PathBuf, String>,
}

/// Finishes a committed transfer. The destination is authoritative from then on, so an old
/// copy that cannot be removed is reported as a warning instead of keeping the game blocked.
fn cleanup_transfer(
    database: &Database,
    intent: &TransferIntent,
) -> Result<TransferCleanup, String> {
    let destination = intent
        .destination
        .parent()
        .ok_or("Transfer has no destination library")?;
    let mut published = HashMap::new();
    if let Some(receipt) = game_library::publish(database, destination) {
        published.insert(receipt.root, receipt.revision);
    }
    if let Some(source) = intent.source.parent()
        && source != destination
        && source.join(FILE).is_file()
        && !dunce::canonicalize(source).is_ok_and(|source| {
            dunce::canonicalize(destination).is_ok_and(|destination| source == destination)
        })
        && let Some(receipt) = game_library::publish(database, source)
    {
        published.insert(receipt.root, receipt.revision);
    }
    if !owns_destination(intent) {
        let installed: Option<(String, String)> = database.with_connection(|connection| {
            connection.query_row("SELECT g.installation_root,g.executable_path FROM game_transfers t JOIN games g ON g.id=t.game_id WHERE t.game_id=?1 AND t.phase='committed'",[&intent.game_id],|row| Ok((row.get(0)?,row.get(1)?))).optional().map_err(database_error)
        })?;
        let completed = !intent.source.exists()
            && !intent.destination.join(MARKER).exists()
            && installed.is_some_and(|(root, executable)| {
                dunce::canonicalize(root).is_ok_and(|root| {
                    dunce::canonicalize(&intent.destination).is_ok_and(|target| root == target)
                }) && dunce::canonicalize(executable).is_ok_and(|executable| {
                    dunce::canonicalize(intent.destination.join(&intent.relative))
                        .is_ok_and(|target| executable == target)
                })
            });
        if !completed {
            return Err("Transfer cleanup requires the owned destination".to_owned());
        }
    }
    let leftover = remove_source(intent).err().map(|error| {
        crate::application_log::failure("cleanup_game_transfer", &error);
        format!(
            "Game transferred, but the old copy at {} was not removed ({error}). Delete it manually",
            intent.source.display()
        )
    });
    // Clear the transfer record before removing the marker so a crash between them
    // never leaves a committed transfer blocking the game without its marker.
    database.with_connection(|connection| {
        connection
            .execute(
                "DELETE FROM game_transfers WHERE game_id = ?1",
                [&intent.game_id],
            )
            .map_err(database_error)?;
        Ok(())
    })?;
    match fs::remove_file(intent.destination.join(MARKER)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not remove transfer marker: {error}")),
    }
    finalize_install::sync_directory(&intent.destination)?;
    Ok(TransferCleanup {
        warning: leftover,
        published,
    })
}

fn remove_source(intent: &TransferIntent) -> Result<(), String> {
    if !intent.source.exists() {
        return Ok(());
    }
    require_not_running(&intent.source)?;
    if !owns_directory(&intent.source, intent) {
        return Err("Legio no longer recognizes it".to_owned());
    }
    match fs::remove_dir_all(&intent.source) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn reserve_source(intent: &TransferIntent) -> Result<(), String> {
    use std::io::Write;
    let path = intent.source.join(MARKER);
    let mut marker = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| format!("Could not reserve transfer source: {error}"))?;
    let written = marker
        .write_all(intent.temporary.to_string_lossy().as_bytes())
        .and_then(|()| marker.sync_all())
        .map_err(|error| format!("Could not sync transfer source marker: {error}"));
    drop(marker);
    if let Err(error) = written {
        return Err(match fs::remove_file(&path) {
            Ok(()) => error,
            Err(cleanup) => format!("{error}; could not release source marker: {cleanup}"),
        });
    }
    finalize_install::sync_directory(&intent.source)
}

fn set_phase(database: &Database, game_id: &str, phase: &str) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE game_transfers SET phase = ?2 WHERE game_id = ?1",
                params![game_id, phase],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

// Windows refuses to rename a directory while another process (often an antivirus)
// holds one of its files open; copying still works in that case.
fn requires_copy(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::CrossesDevices
            | io::ErrorKind::Unsupported
            | io::ErrorKind::PermissionDenied
    )
}

/// Returns false when the files must be copied because a rename cannot move them.
fn move_transfer(
    database: &Database,
    intent: &TransferIntent,
    rename: fn(&Path, &Path) -> io::Result<()>,
) -> Result<bool, String> {
    let result = (|| -> Result<bool, String> {
        // The moved marker proves that the destination holds this transfer's files.
        reserve_source(intent)?;
        set_phase(database, &intent.game_id, "moving")?;
        require_not_running(&intent.source)?;
        match rename(&intent.source, &intent.destination) {
            Ok(()) => return Ok(true),
            Err(error) if !requires_copy(&error) => {
                return Err(format!("Could not move game files: {error}"));
            }
            Err(_) => {}
        }
        set_phase(database, &intent.game_id, "prepared")?;
        fs::remove_file(intent.source.join(MARKER))
            .map_err(|error| format!("Could not release transfer source: {error}"))?;
        Ok(false)
    })();
    match result {
        Ok(true) => {
            for path in [&intent.destination, &intent.source] {
                finalize_install::sync_directory(
                    path.parent().ok_or("Transfer path has no parent")?,
                )?;
            }
            Ok(true)
        }
        Ok(false) => Ok(false),
        Err(error) => match rollback_prepared(database, intent, false) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(format!("{error}; could not release transfer: {cleanup}")),
        },
    }
}

fn prepare_transfer(database: &Database, intent: &TransferIntent) -> Result<(), String> {
    let mut temporary_created = false;
    let mut source_reserved = false;
    let result = (|| {
        validate_links(&intent.source, &intent.source)?;
        fs::create_dir(&intent.temporary)
            .map_err(|error| format!("Could not reserve transfer directory: {error}"))?;
        temporary_created = true;
        // Keep the source until both publication and the database transaction succeed.
        reserve_source(intent)?;
        source_reserved = true;
        copy_contents(&intent.source, &intent.source, &intent.temporary)?;
        fs::write(
            intent.temporary.join(MARKER),
            intent.temporary.to_string_lossy().as_bytes(),
        )
        .map_err(|error| format!("Could not write transfer marker: {error}"))?;
        fs::OpenOptions::new()
            .write(true)
            .open(intent.temporary.join(MARKER))
            .and_then(|file| file.sync_all())
            .map_err(|error| format!("Could not sync transfer marker: {error}"))?;
        finalize_install::sync_directory(&intent.temporary)?;
        database.with_connection(|connection| {
            connection
                .execute(
                    "UPDATE game_transfers SET phase = 'copied' WHERE game_id = ?1",
                    [&intent.game_id],
                )
                .map_err(database_error)?;
            Ok(())
        })?;
        Ok(())
    })();
    if let Err(error) = result {
        if source_reserved && !owns_directory(&intent.source, intent) {
            fs::remove_file(intent.source.join(MARKER)).map_err(|cleanup| {
                format!("{error}; could not release source marker: {cleanup}")
            })?;
        }
        return match rollback_prepared(database, intent, temporary_created) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(format!("{error}; could not release transfer: {cleanup}")),
        };
    }
    Ok(())
}

fn rollback_prepared(
    database: &Database,
    intent: &TransferIntent,
    remove_temporary: bool,
) -> Result<(), String> {
    if source_moved(intent)? {
        return Err("Game files were already moved; the transfer must be completed".to_owned());
    }
    if owns_directory(&intent.source, intent) {
        fs::remove_file(intent.source.join(MARKER))
            .map_err(|error| format!("Could not release transfer source: {error}"))?;
    }
    // A partial copy is disposable only while the source still holds the game.
    if remove_temporary && intent.source.is_dir() {
        match fs::remove_dir_all(&intent.temporary) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Could not clean incomplete transfer: {error}")),
        }
    }
    database.with_connection(|connection| {
        connection
            .execute(
                "DELETE FROM game_transfers WHERE game_id = ?1",
                [&intent.game_id],
            )
            .map_err(database_error)?;
        Ok(())
    })?;
    Ok(())
}

fn pending_transfers(
    database: &Database,
    game: Option<&str>,
) -> Result<Vec<TransferIntent>, String> {
    database.with_connection(|connection| {
        let mut statement = connection.prepare("SELECT game_id, source, destination, temporary, executable_relative, phase FROM game_transfers WHERE ?1 IS NULL OR game_id=?1").map_err(database_error)?;
        statement.query_map([game], |row| Ok(TransferIntent {
            game_id: row.get(0)?, source: PathBuf::from(row.get::<_, String>(1)?),
            destination: PathBuf::from(row.get::<_, String>(2)?), temporary: PathBuf::from(row.get::<_, String>(3)?),
            relative: PathBuf::from(row.get::<_, String>(4)?), phase: row.get(5)?,
        })).map_err(database_error)?.collect::<Result<Vec<_>, _>>().map_err(database_error)
    })
}

/// Before commit, only the no-replace rename leaves an owned destination without the source.
fn source_moved(intent: &TransferIntent) -> Result<bool, String> {
    match fs::symlink_metadata(&intent.source) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(owns_destination(intent)),
        Err(error) => Err(format!("Could not inspect transfer source: {error}")),
    }
}

fn is_absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

/// A copy that vanished before publication cannot be committed, but the owned source still holds the game.
fn copy_lost(intent: &TransferIntent) -> bool {
    intent.phase == "copied"
        && is_absent(&intent.temporary)
        && is_absent(&intent.destination)
        && owns_directory(&intent.source, intent)
        && intent.source.join(&intent.relative).is_file()
}

fn recover_transfer(database: &Database, intent: &TransferIntent) -> Result<(), String> {
    let pending = matches!(intent.phase.as_str(), "prepared" | "moving");
    if copy_lost(intent) {
        rollback_prepared(database, intent, false)
    } else if pending && !source_moved(intent)? {
        // A move never creates the temporary directory, so only the copy path removes it.
        rollback_prepared(database, intent, intent.phase == "prepared")
    } else {
        if intent.phase != "committed" {
            commit_transfer(database, intent)?;
        }
        cleanup_transfer(database, intent).map(|_| ())
    }
}

pub(crate) fn recover(database: &Database) -> Result<usize, String> {
    let intents = pending_transfers(database, None)?;
    for intent in &intents {
        if let Err(error) = recover_transfer(database, intent) {
            crate::application_log::failure("recover_game_transfer", error);
        }
    }
    Ok(intents.len())
}

pub(crate) fn ensure_launchable(database: &Database, game: &str) -> Result<(), String> {
    crate::game_uninstall::ensure_launchable(database, game)?;
    for intent in pending_transfers(database, Some(game))? {
        recover_transfer(database, &intent).map_err(|error| {
            format!("Could not recover this game's interrupted transfer: {error}")
        })?;
    }
    Ok(())
}

pub(crate) fn transfer_to_library(
    app: &AppHandle,
    game_id: &str,
    library_id: &str,
    invalidate_usage: impl FnOnce(),
) -> Result<TransferResult, String> {
    let result = transfer(app, game_id, library_id);
    invalidate_usage();
    result
}

#[tauri::command]
pub async fn transfer_game(
    app: AppHandle,
    game_id: String,
    library_id: String,
) -> Result<TransferResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        transfer_to_library(&app, &game_id, &library_id, || {
            crate::disk_usage::invalidate(&app, &game_id);
        })
    })
    .await
    .map_err(|error| format!("Transfer task failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        database::{CreateGameInput, NativeLaunchConfig},
        library_manifest as manifest,
    };

    fn fixture(phase: &str) -> (PathBuf, Database, TransferIntent) {
        fixture_with_roots(phase, false)
    }

    fn fixture_with_roots(phase: &str, distinct: bool) -> (PathBuf, Database, TransferIntent) {
        let root = std::env::temp_dir().join(format!("legio-transfer-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let root = dunce::canonicalize(root).unwrap();
        let target_root = if distinct {
            let target = root.join("other");
            fs::create_dir(&target).unwrap();
            target
        } else {
            root.clone()
        };
        let source = root.join("source");
        fs::create_dir_all(source.join("bin")).unwrap();
        fs::write(source.join("bin/game.exe"), b"game").unwrap();
        let database = Database::open(&root.join("data")).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Test".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        database.with_connection(|connection| {
            connection.execute("UPDATE games SET executable_path = ?2, installation_root = ?3 WHERE id = ?1",
                params![game.id, source.join("bin/game.exe").to_string_lossy(), source.to_string_lossy()]).map_err(database_error)?;
            Ok(())
        }).unwrap();
        database
            .save_native_launch_config(
                &game.id,
                NativeLaunchConfig {
                    arguments: vec!["--keep".to_owned()],
                    working_directory: Some(source.join("bin").to_string_lossy().into_owned()),
                    environment: Default::default(),
                },
            )
            .unwrap();
        let intent = TransferIntent {
            game_id: game.id,
            source,
            destination: target_root.join("target"),
            temporary: target_root.join(".legio-transfer-test"),
            relative: PathBuf::from("bin/game.exe"),
            phase: phase.to_owned(),
        };
        database
            .with_connection(|connection| {
                connection
                    .execute(
                        "INSERT INTO game_transfers VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            intent.game_id,
                            intent.source.to_string_lossy(),
                            intent.destination.to_string_lossy(),
                            intent.temporary.to_string_lossy(),
                            intent.relative.to_string_lossy(),
                            phase
                        ],
                    )
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        fs::write(
            intent.source.join(MARKER),
            intent.temporary.to_string_lossy().as_bytes(),
        )
        .unwrap();
        (root, database, intent)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn external_running_game_prevents_transfer_without_touching_files() {
        let (root, database, intent) = fixture("prepared");
        let mut process = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&intent.source)
            .spawn()
            .unwrap();
        let result = require_not_running(&intent.source);
        process.kill().unwrap();
        process.wait().unwrap();
        assert!(result.is_err());
        assert!(intent.source.join(&intent.relative).is_file());
        assert!(!intent.destination.exists());
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prepared_transfer_preserves_private_root_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (root, database, intent) = fixture("prepared");
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        fs::set_permissions(&intent.source, fs::Permissions::from_mode(0o700)).unwrap();
        prepare_transfer(&database, &intent).unwrap();
        assert_eq!(
            fs::metadata(&intent.temporary)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_transfer_recovery_keeps_only_its_game_blocked() {
        let (root, database, intent) = fixture("copied");
        // Without the source marker, recovery can neither commit nor roll back.
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        recover(&database).unwrap();
        assert!(ensure_launchable(&database, &intent.game_id).is_err());
        ensure_launchable(&database, "unrelated-game").unwrap();
        assert_eq!(pending_transfers(&database, None).unwrap().len(), 1);
        assert!(intent.source.join(&intent.relative).is_file());
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copied_transfer_without_copy_rolls_back() {
        let (root, database, intent) = fixture("copied");
        recover(&database).unwrap();
        ensure_launchable(&database, &intent.game_id).unwrap();
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        assert!(intent.source.join(&intent.relative).is_file());
        assert!(!intent.source.join(MARKER).exists());
        assert_eq!(
            database
                .game(&intent.game_id)
                .unwrap()
                .installation_root
                .as_deref(),
            intent.source.to_str()
        );
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovers_published_copy_after_database_reopen() {
        let (root, database, intent) = fixture("copied");
        copy_directory(&intent.source, &intent.source, &intent.temporary).unwrap();
        fs::write(
            intent.temporary.join(MARKER),
            intent.temporary.to_string_lossy().as_bytes(),
        )
        .unwrap();
        finalize_install::publish_noreplace(&intent.temporary, &intent.destination).unwrap();
        drop(database);
        let database = Database::open(&root.join("data")).unwrap();
        recover(&database).unwrap();
        let game = database.game(&intent.game_id).unwrap();
        assert_eq!(
            dunce::canonicalize(game.executable_path.as_ref().unwrap()).unwrap(),
            dunce::canonicalize(intent.destination.join(&intent.relative)).unwrap()
        );
        assert_eq!(
            dunce::canonicalize(game.installation_root.as_ref().unwrap()).unwrap(),
            dunce::canonicalize(&intent.destination).unwrap()
        );
        assert_eq!(
            database
                .native_launch_config(&intent.game_id)
                .unwrap()
                .working_directory
                .as_deref(),
            intent.destination.join("bin").to_str()
        );
        assert!(!intent.source.exists());
        assert_eq!(
            fs::read(intent.destination.join(&intent.relative)).unwrap(),
            b"game"
        );
        recover(&database).unwrap();
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_finishes_after_marker_cleanup_without_requiring_a_game_marker() {
        let (root, database, intent) = fixture("copied");
        copy_directory(&intent.source, &intent.source, &intent.temporary).unwrap();
        fs::write(
            intent.temporary.join(MARKER),
            intent.temporary.to_string_lossy().as_bytes(),
        )
        .unwrap();
        commit_transfer(&database, &intent).unwrap();
        fs::remove_dir_all(&intent.source).unwrap();
        fs::remove_file(intent.destination.join(MARKER)).unwrap();
        recover(&database).unwrap();
        assert!(intent.destination.join(&intent.relative).is_file());
        assert!(!intent.destination.join(MARKER).exists());
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        recover(&database).unwrap();
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn committed_transfer_unblocks_despite_leftover_source() {
        let (root, database, intent) = fixture("copied");
        copy_directory(&intent.source, &intent.source, &intent.temporary).unwrap();
        fs::write(
            intent.temporary.join(MARKER),
            intent.temporary.to_string_lossy().as_bytes(),
        )
        .unwrap();
        commit_transfer(&database, &intent).unwrap();
        // A partial removal can delete the source marker before the rest of the old copy.
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        ensure_launchable(&database, &intent.game_id).unwrap();
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        assert!(intent.source.join(&intent.relative).is_file());
        assert!(!intent.destination.join(MARKER).exists());
        assert!(intent.destination.join(&intent.relative).is_file());
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_copy_releases_reservation_without_restart() {
        let (root, database, intent) = fixture("prepared");
        std::os::unix::fs::symlink("../outside", intent.source.join("bad-link")).unwrap();
        // A new transfer starts without a source marker.
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        assert!(prepare_transfer(&database, &intent).is_err());
        assert!(!intent.temporary.exists());
        assert!(!intent.source.join(MARKER).exists());
        let count: i64 = database
            .with_connection(|connection| {
                connection
                    .query_row("SELECT COUNT(*) FROM game_transfers", [], |row| row.get(0))
                    .map_err(database_error)
            })
            .unwrap();
        assert_eq!(count, 0);
        assert_eq!(
            fs::read(intent.source.join(&intent.relative)).unwrap(),
            b"game"
        );
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    fn committed_library_transfer(distinct: bool) -> (PathBuf, Database, TransferIntent) {
        let (root, database, intent) = fixture_with_roots("prepared", distinct);
        game_library::sync(&database, &root).unwrap();
        if distinct {
            game_library::sync(&database, intent.destination.parent().unwrap()).unwrap();
        }
        // Count publication attempts that reach the database, including unchanged manifests.
        database
            .with_connection(|c| {
                c.execute_batch(
                    "CREATE TEMP TABLE publications(root TEXT);
                     CREATE TEMP TRIGGER count_publication AFTER UPDATE OF manifest_hash ON game_libraries
                     BEGIN INSERT INTO publications VALUES (NEW.root); END;",
                )
                .map_err(database_error)
            })
            .unwrap();
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        assert!(move_transfer(&database, &intent, finalize_install::publish_noreplace).unwrap());
        commit_transfer(&database, &intent).unwrap();
        (root, database, intent)
    }

    fn publication_log(database: &Database) -> Vec<PathBuf> {
        database
            .with_connection(|c| {
                c.prepare("SELECT root FROM publications ORDER BY rowid")
                    .map_err(database_error)?
                    .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))
                    .map_err(database_error)?
                    .collect::<Result<_, _>>()
                    .map_err(database_error)
            })
            .unwrap()
    }

    fn assert_transfer_owned(database: &Database, intent: &TransferIntent) {
        assert_eq!(
            database
                .game(&intent.game_id)
                .unwrap()
                .installation_root
                .as_deref(),
            intent.destination.to_str()
        );
        let target = manifest::read(intent.destination.parent().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(target.games.len(), 1);
        assert_eq!(target.games[0].id, intent.game_id);
        assert_eq!(
            fs::read(intent.destination.join(&intent.relative)).unwrap(),
            b"game"
        );
        assert!(!intent.source.exists());
        assert!(!intent.destination.join(MARKER).exists());
        assert!(pending_transfers(database, None).unwrap().is_empty());
    }

    #[test]
    fn publishes_distinct_roots_once() {
        let (root, database, intent) = committed_library_transfer(true);
        let cleanup = cleanup_transfer(&database, &intent).unwrap();
        assert_eq!(cleanup.published.len(), 2);
        retry_source_publication(&database, &root, &cleanup.published);
        game_library::flush_registered(&database);
        assert_eq!(
            publication_log(&database),
            [root.join("other"), root.clone()]
        );
        assert!(manifest::read(&root).unwrap().unwrap().games.is_empty());
        assert_transfer_owned(&database, &intent);
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn publishes_same_root_once() {
        let (root, database, mut intent) = committed_library_transfer(false);
        // Recovery can encounter a different spelling of the source library.
        let alias = root.join("data/..");
        intent.source = alias.join("source");
        let cleanup = cleanup_transfer(&database, &intent).unwrap();
        assert_eq!(cleanup.published.len(), 1);
        retry_source_publication(&database, &alias, &cleanup.published);
        game_library::flush_registered(&database);
        assert_eq!(publication_log(&database), std::slice::from_ref(&root));
        assert_transfer_owned(&database, &intent);
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retries_dirty_root() {
        let (root, database, intent) = committed_library_transfer(false);
        let cleanup = cleanup_transfer(&database, &intent).unwrap();
        let revision = &cleanup.published[&root];
        assert!(game_library::is_clean_at_revision(&database, &root, revision).unwrap());
        database
            .with_connection(|c| {
                c.execute(
                    "UPDATE games SET name_override='Renamed' WHERE id=?1",
                    [&intent.game_id],
                )
                .map_err(database_error)
            })
            .unwrap();
        assert!(!game_library::is_clean_at_revision(&database, &root, revision).unwrap());
        retry_source_publication(&database, &root, &cleanup.published);
        assert_eq!(publication_log(&database), [root.clone(), root.clone()]);
        let manifest = manifest::read(&root).unwrap().unwrap();
        assert_eq!(manifest.games[0].name, "Renamed");
        game_library::flush_registered(&database);
        assert_eq!(publication_log(&database), [root.clone(), root.clone()]);
        assert_transfer_owned(&database, &intent);
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retries_failed_publication() {
        for retry_with_flush in [false, true] {
            let (root, database, intent) = committed_library_transfer(true);
            let original = manifest::read(&root).unwrap().unwrap();
            let mut external = original.clone();
            external.games[0].name = "External edit".into();
            manifest::save(&root, &external).unwrap();

            let cleanup = cleanup_transfer(&database, &intent).unwrap();
            assert!(!cleanup.published.contains_key(&root));
            assert_eq!(
                manifest::read(&root).unwrap().unwrap().games[0].name,
                "External edit"
            );
            if retry_with_flush {
                retry_source_publication(&database, &root, &cleanup.published);
                assert_eq!(publication_log(&database), [root.join("other")]);
                manifest::save(&root, &original).unwrap();
                game_library::flush_registered(&database);
            } else {
                manifest::save(&root, &original).unwrap();
                retry_source_publication(&database, &root, &cleanup.published);
            }
            assert!(manifest::read(&root).unwrap().unwrap().games.is_empty());
            game_library::flush_registered(&database);
            assert_eq!(
                publication_log(&database),
                [root.join("other"), root.clone()]
            );
            assert_transfer_owned(&database, &intent);
            drop(database);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn same_volume_transfer_moves_without_copying() {
        let (root, database, intent) = fixture("prepared");
        // A new transfer starts without a source marker.
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        assert!(move_transfer(&database, &intent, finalize_install::publish_noreplace).unwrap());
        assert!(!intent.source.exists());
        assert!(!intent.temporary.exists());
        commit_transfer(&database, &intent).unwrap();
        cleanup_transfer(&database, &intent).unwrap();
        assert_eq!(
            fs::read(intent.destination.join(&intent.relative)).unwrap(),
            b"game"
        );
        assert!(!intent.destination.join(MARKER).exists());
        assert!(!intent.temporary.exists());
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        assert_eq!(
            dunce::canonicalize(
                database
                    .game(&intent.game_id)
                    .unwrap()
                    .installation_root
                    .unwrap()
            )
            .unwrap(),
            dunce::canonicalize(&intent.destination).unwrap()
        );
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cross_device_move_falls_back_to_copy() {
        let (root, database, intent) = fixture("prepared");
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        assert!(
            !move_transfer(&database, &intent, |_, _| Err(io::Error::from(
                io::ErrorKind::CrossesDevices
            )))
            .unwrap()
        );
        assert!(!intent.source.join(MARKER).exists());
        assert_eq!(
            pending_transfers(&database, None).unwrap()[0].phase,
            "prepared"
        );
        prepare_transfer(&database, &intent).unwrap();
        commit_transfer(&database, &intent).unwrap();
        cleanup_transfer(&database, &intent).unwrap();
        assert!(!intent.source.exists());
        assert!(!intent.temporary.exists());
        assert_eq!(
            fs::read(intent.destination.join(&intent.relative)).unwrap(),
            b"game"
        );
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_move_releases_source() {
        let (root, database, intent) = fixture("prepared");
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        assert!(
            move_transfer(&database, &intent, |_, _| Err(io::Error::from(
                io::ErrorKind::NotFound
            )))
            .is_err()
        );
        assert!(!intent.source.join(MARKER).exists());
        assert!(intent.source.join(&intent.relative).is_file());
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copyable_move_errors_fall_back() {
        #[cfg(target_os = "linux")]
        assert!(requires_copy(&io::Error::from_raw_os_error(libc::EXDEV)));
        #[cfg(windows)]
        assert!(requires_copy(&io::Error::from_raw_os_error(
            windows_sys::Win32::Foundation::ERROR_NOT_SAME_DEVICE as i32
        )));
        assert!(requires_copy(&io::Error::from(io::ErrorKind::Unsupported)));
        assert!(!requires_copy(&io::Error::from(
            io::ErrorKind::AlreadyExists
        )));
        assert!(requires_copy(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }

    #[test]
    fn interrupted_move_before_rename_keeps_source() {
        let (root, database, intent) = fixture("moving");
        recover(&database).unwrap();
        assert!(intent.source.join(&intent.relative).is_file());
        assert!(!intent.source.join(MARKER).exists());
        assert!(!intent.destination.exists());
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        assert_eq!(
            database
                .game(&intent.game_id)
                .unwrap()
                .installation_root
                .as_deref(),
            intent.source.to_str()
        );
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_move_after_rename_rolls_forward() {
        // A lost phase update leaves a completed move recorded as prepared.
        for phase in ["moving", "prepared"] {
            let (root, database, intent) = fixture(phase);
            finalize_install::publish_noreplace(&intent.source, &intent.destination).unwrap();
            drop(database);
            let database = Database::open(&root.join("data")).unwrap();
            recover(&database).unwrap();
            let game = database.game(&intent.game_id).unwrap();
            assert_eq!(
                dunce::canonicalize(game.installation_root.as_ref().unwrap()).unwrap(),
                dunce::canonicalize(&intent.destination).unwrap()
            );
            assert_eq!(
                database
                    .native_launch_config(&intent.game_id)
                    .unwrap()
                    .working_directory
                    .as_deref(),
                intent.destination.join("bin").to_str()
            );
            assert!(!intent.source.exists());
            assert!(!intent.destination.join(MARKER).exists());
            assert_eq!(
                fs::read(intent.destination.join(&intent.relative)).unwrap(),
                b"game"
            );
            assert!(pending_transfers(&database, None).unwrap().is_empty());
            drop(database);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn incomplete_copy_keeps_source_and_database_paths() {
        let (root, database, intent) = fixture("prepared");
        fs::create_dir(&intent.temporary).unwrap();
        fs::write(intent.temporary.join("partial"), b"partial").unwrap();
        recover(&database).unwrap();
        assert!(intent.source.join(&intent.relative).exists());
        assert!(!intent.temporary.exists());
        assert!(!intent.source.join(MARKER).exists());
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        assert_eq!(
            database
                .game(&intent.game_id)
                .unwrap()
                .installation_root
                .as_deref(),
            intent.source.to_str()
        );
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn database_failure_preserves_source_and_all_old_paths() {
        let (root, database, intent) = fixture("copied");
        copy_directory(&intent.source, &intent.source, &intent.temporary).unwrap();
        fs::write(
            intent.temporary.join(MARKER),
            intent.temporary.to_string_lossy().as_bytes(),
        )
        .unwrap();
        database.with_connection(|connection| {
            connection.execute_batch("CREATE TRIGGER fail_transfer BEFORE UPDATE ON games BEGIN SELECT RAISE(ABORT, 'injected'); END;").map_err(database_error)
        }).unwrap();
        let before = database.game(&intent.game_id).unwrap();
        assert!(commit_transfer(&database, &intent).is_err());
        assert_eq!(database.game(&intent.game_id).unwrap(), before);
        assert_eq!(
            database
                .native_launch_config(&intent.game_id)
                .unwrap()
                .working_directory
                .as_deref(),
            intent.source.join("bin").to_str()
        );
        assert!(intent.source.join(&intent.relative).exists());
        database
            .with_connection(|connection| {
                connection
                    .execute_batch("DROP TRIGGER fail_transfer;")
                    .map_err(database_error)
            })
            .unwrap();
        recover(&database).unwrap();
        assert!(pending_transfers(&database, None).unwrap().is_empty());
        assert!(!intent.source.exists());
        assert_eq!(
            dunce::canonicalize(
                database
                    .game(&intent.game_id)
                    .unwrap()
                    .installation_root
                    .unwrap()
            )
            .unwrap(),
            dunce::canonicalize(&intent.destination).unwrap()
        );
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nested_game_paths_are_refused() {
        let (root, database, intent) = fixture("prepared");
        let inner = database
            .create_game(CreateGameInput {
                name: "Tool".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let tools = intent.source.join("tools");
        database.with_connection(|connection| {
            connection.execute("UPDATE games SET executable_path = ?2, installation_root = ?3 WHERE id = ?1",
                params![inner.id, tools.join("tool.exe").to_string_lossy(), tools.to_string_lossy()]).map_err(database_error)?;
            Ok(())
        }).unwrap();
        // The tool's folder lies inside the outer game's folder.
        assert!(require_exclusive(&database, &inner.id, &tools, &intent.destination).is_err());
        assert!(
            require_exclusive(
                &database,
                &inner.id,
                &root.join("free"),
                &intent.source.join("moved")
            )
            .is_err()
        );
        require_exclusive(
            &database,
            &inner.id,
            &root.join("free"),
            &intent.destination,
        )
        .unwrap();
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remaps_only_paths_inside_the_source() {
        let source = Path::new("/games/Game");
        let target = Path::new("/other/Game");
        assert_eq!(
            remap(Some("/games/Game/bin".to_owned()), source, target).map(PathBuf::from),
            Some(target.join("bin"))
        );
        assert_eq!(
            remap(Some("/games/GameTwo/prefix".to_owned()), source, target).as_deref(),
            Some("/games/GameTwo/prefix")
        );
        assert_eq!(remap(None, source, target), None);
    }

    #[test]
    fn remaps_equivalent_source_paths() {
        let root = std::env::temp_dir().join(format!("legio-remap-{}", Uuid::new_v4()));
        let source = root.join("source");
        let destination = root.join("target");
        fs::create_dir_all(source.join("bin")).unwrap();
        assert_eq!(
            remap(
                Some(source.join("../source/bin").to_string_lossy().into_owned()),
                &dunce::canonicalize(&source).unwrap(),
                &destination
            )
            .map(PathBuf::from),
            Some(destination.join("bin"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn remaps_moved_source_through_links() {
        let root = std::env::temp_dir().join(format!("legio-remap-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("library")).unwrap();
        std::os::unix::fs::symlink(root.join("library"), root.join("link")).unwrap();
        let destination = root.join("target");
        // The source directory no longer exists after a move.
        assert_eq!(
            remap(
                Some(root.join("link/Game/bin").to_string_lossy().into_owned()),
                &root.join("library/Game"),
                &destination
            )
            .map(PathBuf::from),
            Some(destination.join("bin"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    fn pending_count(database: &Database) -> usize {
        pending_transfers(database, None).unwrap().len()
    }

    #[cfg(unix)]
    #[test]
    fn contained_links_survive_copy_fallback() {
        use std::os::unix::fs::symlink;
        let (root, database, intent) = fixture("prepared");
        fs::remove_file(intent.source.join(MARKER)).unwrap();
        symlink("game.exe", intent.source.join("bin/launcher")).unwrap();
        symlink("bin", intent.source.join("current")).unwrap();
        symlink("missing.so", intent.source.join("bin/dangling")).unwrap();
        // A cycle and a link to an ancestor are kept as links, never walked.
        symlink("b", intent.source.join("a")).unwrap();
        symlink("a", intent.source.join("b")).unwrap();
        symlink("..", intent.source.join("bin/up")).unwrap();
        symlink("current/game.exe", intent.source.join("through")).unwrap();
        assert!(
            !move_transfer(&database, &intent, |_, _| Err(io::Error::from(
                io::ErrorKind::CrossesDevices
            )))
            .unwrap()
        );
        prepare_transfer(&database, &intent).unwrap();
        commit_transfer(&database, &intent).unwrap();
        cleanup_transfer(&database, &intent).unwrap();
        assert!(!intent.source.exists());
        for (link, target) in [
            ("bin/launcher", "game.exe"),
            ("current", "bin"),
            ("bin/dangling", "missing.so"),
            ("a", "b"),
            ("b", "a"),
            ("bin/up", ".."),
            ("through", "current/game.exe"),
        ] {
            assert_eq!(
                fs::read_link(intent.destination.join(link)).unwrap(),
                Path::new(target)
            );
        }
        assert!(
            fs::metadata(intent.destination.join("current"))
                .unwrap()
                .is_dir()
        );
        assert_eq!(
            fs::read(intent.destination.join("current/game.exe")).unwrap(),
            b"game"
        );
        assert_eq!(
            fs::read(intent.destination.join("through")).unwrap(),
            b"game"
        );
        assert_eq!(pending_count(&database), 0);
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn escaping_links_are_refused_before_copying() {
        for (link, target) in [
            ("bin/out", "../../outside"),
            ("bin/deep", "../bin/../../../../outside"),
            ("absolute", "/etc/passwd"),
            // `bin/up` is contained, but following it before `..` climbs out of the root.
            ("via", "bin/up/../outside"),
            ("loop", "loop/inner"),
        ] {
            let (root, database, intent) = fixture("prepared");
            fs::remove_file(intent.source.join(MARKER)).unwrap();
            std::os::unix::fs::symlink("..", intent.source.join("bin/up")).unwrap();
            std::os::unix::fs::symlink(target, intent.source.join(link)).unwrap();
            let error = prepare_transfer(&database, &intent).unwrap_err();
            assert!(error.contains(link), "{error}");
            assert!(!intent.temporary.exists());
            assert!(!intent.source.join(MARKER).exists());
            assert_eq!(pending_count(&database), 0);
            drop(database);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_copy_with_links_rolls_back() {
        use std::os::unix::fs::symlink;
        let (root, database, intent) = fixture("prepared");
        fs::create_dir(&intent.temporary).unwrap();
        symlink("bin", intent.temporary.join("current")).unwrap();
        // Cleanup must remove a partial link without following it into the source.
        symlink(
            intent.source.join("bin"),
            intent.temporary.join("source-bin"),
        )
        .unwrap();
        recover(&database).unwrap();
        assert!(!intent.temporary.exists());
        assert_eq!(
            fs::read(intent.source.join(&intent.relative)).unwrap(),
            b"game"
        );
        assert_eq!(pending_count(&database), 0);
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_publication_with_links_rolls_forward() {
        let (root, database, intent) = fixture("copied");
        std::os::unix::fs::symlink("bin", intent.source.join("current")).unwrap();
        copy_directory(&intent.source, &intent.source, &intent.temporary).unwrap();
        fs::write(
            intent.temporary.join(MARKER),
            intent.temporary.to_string_lossy().as_bytes(),
        )
        .unwrap();
        recover(&database).unwrap();
        assert!(!intent.source.exists());
        assert_eq!(
            fs::read_link(intent.destination.join("current")).unwrap(),
            Path::new("bin")
        );
        assert_eq!(pending_count(&database), 0);
        drop(database);
        fs::remove_dir_all(root).unwrap();
    }
}
