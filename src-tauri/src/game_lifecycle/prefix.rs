//! Compatibility data and Wine prefix directories for runner launches.

use std::fs;
use std::path::{Path, PathBuf};

use crate::runner_discovery::RunnerKind;

pub(super) fn game_compatdata_path(
    data_dir: &Path,
    game_id: &str,
    prefix_root: Option<&str>,
    prefix_path: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(prefix_path) = prefix_path.filter(|path| !path.is_empty()) {
        return create_prefix_directory(Path::new(prefix_path), None);
    }

    let root = match prefix_root.filter(|path| !path.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => data_dir.join("compatdata"),
    };
    create_prefix_directory(&root, Some(game_id))
}

fn create_prefix_directory(root: &Path, game_id: Option<&str>) -> Result<PathBuf, String> {
    if !root.is_absolute() || root.to_string_lossy().chars().any(char::is_control) {
        return Err(
            "Compatibility prefix paths must be absolute and contain no control characters"
                .to_owned(),
        );
    }
    fs::create_dir_all(root)
        .map_err(|error| format!("Could not create compatibility prefix directory: {error}"))?;
    let root = dunce::canonicalize(root)
        .map_err(|error| format!("Could not resolve compatibility prefix directory: {error}"))?;
    let Some(game_id) = game_id else {
        if !root.is_dir() {
            return Err("Compatibility prefix path is not a directory".to_owned());
        }
        return Ok(root);
    };
    let prefix = root.join(game_id);
    fs::create_dir_all(&prefix)
        .map_err(|error| format!("Could not create game compatibility prefix: {error}"))?;
    let prefix = dunce::canonicalize(&prefix)
        .map_err(|error| format!("Could not resolve game compatibility prefix: {error}"))?;
    if !prefix.starts_with(&root) {
        return Err("Game compatibility prefix escapes its configured root".to_owned());
    }
    Ok(prefix)
}

pub(super) fn game_wine_prefix(compatdata: &Path, kind: RunnerKind) -> Result<PathBuf, String> {
    let nested = compatdata.join("pfx");
    let root_is_prefix =
        compatdata.join("system.reg").is_file() || compatdata.join("drive_c").is_dir();
    if root_is_prefix && nested.exists() {
        let nested_prefix = dunce::canonicalize(&nested)
            .map_err(|error| format!("Could not inspect existing Wine prefix: {error}"))?;
        if nested_prefix != compatdata
            && (kind != RunnerKind::Wine
                || nested_prefix.join("system.reg").is_file()
                || nested_prefix.join("drive_c").is_dir())
        {
            return Err("Existing Wine prefix has a separate pfx directory. Resolve the conflicting layouts before launching".to_owned());
        }
    }
    if root_is_prefix {
        return Ok(compatdata.to_path_buf());
    }
    if nested.exists() || kind != RunnerKind::Wine {
        fs::create_dir_all(&nested)
            .map_err(|error| format!("Could not create Wine prefix: {error}"))?;
        let prefix = dunce::canonicalize(nested)
            .map_err(|error| format!("Could not resolve Wine prefix: {error}"))?;
        if !prefix.starts_with(compatdata) {
            return Err("Wine prefix escapes its compatibility directory".to_owned());
        }
        return Ok(prefix);
    }
    Ok(compatdata.to_path_buf())
}
