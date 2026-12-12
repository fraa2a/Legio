use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const FILE: &str = "library.ldf";
const LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Library {
    pub format: u32,
    pub library_id: String,
    pub games: Vec<Entry>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Entry {
    pub id: String,
    pub name: String,
    pub installation: Installation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_app_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Update>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Installation {
    pub folder: String,
    pub executable: String,
    #[serde(default = "direct")]
    pub archive_layout: String,
}
fn direct() -> String {
    "direct".into()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Update {
    pub source_sha256: String,
    pub entry_id: String,
    pub installed_version: String,
}

pub(crate) fn checked(root: &Path, relative: &str, file: bool) -> Result<PathBuf, String> {
    let relative = crate::archive_install::safe_relative_path(relative)?;
    let mut path = root.to_path_buf();
    inspect(root, false)?;
    for component in relative.components() {
        path.push(component);
        inspect(&path, file && path == root.join(&relative))?;
    }
    Ok(path)
}

fn inspect(path: &Path, file: bool) -> Result<(), String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|e| format!("Could not inspect library path: {e}"))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("Library path contains a reparse point".into());
        }
    }
    if metadata.file_type().is_symlink()
        || (file && !metadata.is_file())
        || (!file && !metadata.is_dir())
    {
        return Err("Library path must contain ordinary files and directories".into());
    }
    Ok(())
}

fn open_lock(root: &Path) -> Result<fs::File, String> {
    inspect(root, false)?;
    let path = root.join(".legio-library.lock");
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let file = options
        .open(&path)
        .map_err(|e| format!("Could not lock library: {e}"))?;
    inspect(&path, true)?;
    Ok(file)
}

pub(crate) fn lock(root: &Path) -> Result<fs::File, String> {
    let file = open_lock(root)?;
    file.lock()
        .map_err(|e| format!("Could not lock library: {e}"))?;
    Ok(file)
}

#[derive(Debug)]
pub(crate) enum LockError {
    LockContended,
    Io(String),
}

pub(crate) fn try_lock_with_timeout(root: &Path, timeout: Duration) -> Result<fs::File, LockError> {
    let file = open_lock(root).map_err(LockError::Io)?;
    // Only contention is bounded; filesystem calls can still wait on the drive.
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::Error(error)) => {
                return Err(LockError::Io(format!("Could not lock library: {error}")));
            }
            Err(fs::TryLockError::WouldBlock) => {}
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(LockError::LockContended);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
        if started.elapsed() >= timeout {
            return Err(LockError::LockContended);
        }
    }
}

pub(crate) fn read(root: &Path) -> Result<Option<Library>, String> {
    let path = root.join(FILE);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(metadata) if metadata.len() > LIMIT => return Err("library.ldf exceeds 16 MiB".into()),
        Ok(_) => inspect(&path, true)?,
    }
    let mut text = String::new();
    fs::File::open(&path)
        .map_err(|e| e.to_string())?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > LIMIT {
        return Err("library.ldf exceeds 16 MiB".into());
    }
    let library: Library =
        serde_json::from_str(&text).map_err(|e| format!("Invalid JSON library.ldf: {e}"))?;
    validate(&library)?;
    Ok(Some(library))
}

pub(crate) fn validate(library: &Library) -> Result<(), String> {
    if library.format != 1 {
        return Err("Unsupported library.ldf format".into());
    }
    uuid::Uuid::parse_str(&library.library_id).map_err(|_| "Invalid library ID")?;
    let mut ids = HashSet::new();
    let mut folders = HashSet::new();
    for entry in &library.games {
        uuid::Uuid::parse_str(&entry.id).map_err(|_| "Invalid game ID in library")?;
        if !ids.insert(&entry.id) || !folders.insert(entry.installation.folder.to_lowercase()) {
            return Err("Duplicate game or directory in library".into());
        }
        crate::database::required_name(entry.name.clone(), "game name")?;
        let folder = crate::archive_install::safe_relative_path(&entry.installation.folder)?;
        if folder.components().count() != 1 || entry.installation.folder.starts_with('.') {
            return Err("Game folder must be one ordinary directory name".into());
        }
        crate::archive_install::safe_relative_path(&entry.installation.executable)?;
        if !["direct", "legacy"].contains(&entry.installation.archive_layout.as_str()) {
            return Err("Invalid archive layout".into());
        }
        if let Some(update) = &entry.update
            && (update.source_sha256.len() != 64
                || !update
                    .source_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || update.entry_id.is_empty()
                || update.entry_id.len() > 256
                || update.installed_version.trim().is_empty()
                || update.installed_version.len() > 128)
        {
            return Err("Invalid update metadata in library".into());
        }
    }
    Ok(())
}

pub(crate) fn save(root: &Path, library: &Library) -> Result<(), String> {
    validate(library)?;
    let mut content = serde_json::to_vec_pretty(library).map_err(|e| e.to_string())?;
    content.push(b'\n');
    if content.len() as u64 > LIMIT {
        return Err("Library manifest exceeds 16 MiB".into());
    }
    crate::atomic_file::write_atomic(&root.join(FILE), &content).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn lock_times_out() {
        let root = TempDir::new();
        let held = lock(&root).unwrap();
        let timeout = Duration::from_millis(25);
        let started = Instant::now();
        assert!(matches!(
            try_lock_with_timeout(&root, timeout),
            Err(LockError::LockContended)
        ));
        assert!(started.elapsed() >= timeout);
        drop(held);
        assert!(try_lock_with_timeout(&root, Duration::ZERO).is_ok());
    }

    #[test]
    fn lock_reports_io() {
        let root = TempDir::new();
        assert!(matches!(
            try_lock_with_timeout(&root.join("missing"), Duration::ZERO),
            Err(LockError::Io(error)) if error.starts_with("Could not inspect library path:")
        ));
    }
}
