//! Cached on-disk size of installed games and per-library usage.
//!
//! Sizes are measured lazily, in the background, only when a view asks. Results
//! live in a small JSON file in the app cache folder, keyed by game ID, so they
//! survive restarts without touching the database schema.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::{
    database::{Database, DatabaseState},
    folder_size::{self, Measurement},
    game_library::{self, LibraryGameRow},
    installed_folder,
};

const CACHE_FILE: &str = "disk-usage.json";
const CACHE_VERSION: u32 = 1;
// Installs change in ways a folder timestamp does not always show, such as a
// file replaced deep in the tree, so an entry also expires.
const MAX_AGE_SECONDS: u64 = 7 * 24 * 60 * 60;
// Pause between games, so a full pass does not hammer the disk back to back.
const GAME_PAUSE: Duration = Duration::from_millis(50);
const CHANGED_EVENT: &str = "legio:disk-usage-changed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    path: String,
    bytes: u64,
    partial: bool,
    /// Folder modification time in epoch seconds, the cheap invalidation signal.
    modified: Option<u64>,
    measured_at: u64,
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    games: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GameSize {
    game_id: String,
    bytes: u64,
    partial: bool,
    measured_at: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiskUsageSnapshot {
    games: Vec<GameSize>,
    computing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibraryUsage {
    library_id: String,
    total_bytes: Option<u64>,
    free_bytes: Option<u64>,
    /// Sum of the measured games. Games not measured yet are left out.
    legio_bytes: u64,
    /// Used space that does not belong to a measured game.
    other_bytes: Option<u64>,
    /// Some game is still unmeasured or only partly readable.
    estimated: bool,
}

#[derive(Default)]
struct CacheEntries {
    generation: u64,
    loaded: bool,
    map: BTreeMap<String, Entry>,
    #[cfg(test)]
    persist_count: usize,
}

impl CacheEntries {
    fn forget(&mut self, game_ids: &[&str]) -> bool {
        // Even a cache miss invalidates a scan that may be measuring that game.
        self.generation += 1;
        let mut removed = false;
        for id in game_ids {
            removed |= self.map.remove(*id).is_some();
        }
        removed
    }
}

pub(crate) struct DiskUsageState {
    cache_file: Option<PathBuf>,
    entries: Mutex<CacheEntries>,
    cancel: Mutex<Option<Arc<AtomicBool>>>,
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn modified_seconds(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs())
}

fn is_fresh(entry: &Entry, path: &Path, modified: Option<u64>, now: u64) -> bool {
    Path::new(&entry.path) == path
        && entry.modified == modified
        && now.saturating_sub(entry.measured_at) <= MAX_AGE_SECONDS
}

/// Folder holding each game's files, for games Legio already knows about. Steam
/// games count only when their install folder is already recorded.
fn game_folders(rows: &[LibraryGameRow]) -> Vec<(String, PathBuf)> {
    rows.iter()
        .filter_map(|game| {
            let folder = game
                .steam_install_path
                .as_deref()
                .or(game.installation_root.as_deref())?;
            Some((game.id.clone(), PathBuf::from(folder)))
        })
        .collect()
}

fn load_cache(file: &Path) -> BTreeMap<String, Entry> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
        Err(error) => {
            crate::application_log::failure("read_disk_usage_cache", error);
            return BTreeMap::new();
        }
    };
    match serde_json::from_slice::<CacheFile>(&bytes) {
        Ok(cache) if cache.version == CACHE_VERSION => cache.games,
        // A cache from another version or a damaged file is only a cache: measure again.
        Ok(_) => BTreeMap::new(),
        Err(error) => {
            crate::application_log::failure("parse_disk_usage_cache", error);
            BTreeMap::new()
        }
    }
}

impl DiskUsageState {
    pub(crate) fn new(cache_dir: Result<PathBuf, tauri::Error>) -> Self {
        let cache_file = cache_dir.ok().map(|directory| directory.join(CACHE_FILE));
        Self {
            cache_file,
            entries: Mutex::default(),
            cancel: Mutex::new(None),
        }
    }

    fn lock_entries(&self) -> std::sync::MutexGuard<'_, CacheEntries> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !entries.loaded {
            if let Some(file) = &self.cache_file {
                entries.map = load_cache(file);
            }
            entries.loaded = true;
        }
        entries
    }

    fn running(&self) -> std::sync::MutexGuard<'_, Option<Arc<AtomicBool>>> {
        self.cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // Keep the entries locked through the write so an older snapshot cannot win.
    fn persist(&self, entries: &mut CacheEntries) {
        let Some(file) = &self.cache_file else {
            return;
        };
        #[cfg(test)]
        {
            entries.persist_count += 1;
        }
        let cache = CacheFile {
            version: CACHE_VERSION,
            games: entries.map.clone(),
        };
        let result = serde_json::to_vec(&cache)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                if let Some(parent) = file.parent() {
                    fs::create_dir_all(parent)?;
                }
                crate::atomic_file::write_atomic(file, &bytes)
            });
        if let Err(error) = result {
            crate::application_log::failure("write_disk_usage_cache", error);
        }
    }

    fn fresh_entry(&self, id: &str, path: &Path, now: u64) -> Option<Entry> {
        let entry = self.lock_entries().map.get(id)?.clone();
        is_fresh(&entry, path, modified_seconds(path), now).then_some(entry)
    }

    fn snapshot(&self, folders: &[(String, PathBuf)]) -> DiskUsageSnapshot {
        let now = now_seconds();
        DiskUsageSnapshot {
            games: folders
                .iter()
                .filter_map(|(id, path)| {
                    let entry = self.fresh_entry(id, path, now)?;
                    Some(GameSize {
                        game_id: id.clone(),
                        bytes: entry.bytes,
                        partial: entry.partial,
                        measured_at: entry.measured_at,
                    })
                })
                .collect(),
            computing: self.running().is_some(),
        }
    }

    fn store(
        &self,
        id: &str,
        path: &Path,
        measurement: Measurement,
        expected_generation: u64,
    ) -> bool {
        let entry = Entry {
            path: path.to_string_lossy().into_owned(),
            bytes: measurement.bytes,
            partial: measurement.partial,
            modified: modified_seconds(path),
            measured_at: now_seconds(),
        };
        let mut entries = self.lock_entries();
        if entries.generation != expected_generation {
            return false;
        }
        entries.map.insert(id.to_owned(), entry);
        true
    }

    fn begin(&self) -> Option<(Arc<AtomicBool>, u64)> {
        let generation = self.lock_entries().generation;
        let mut running = self.running();
        if running.is_some() {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *running = Some(cancel.clone());
        Some((cancel, generation))
    }

    fn finish(&self) {
        *self.running() = None;
    }

    fn cancel(&self) {
        if let Some(cancel) = self.running().as_ref() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn forget(&self, id: &str) {
        self.forget_many(&[id]);
    }

    pub(crate) fn forget_many(&self, game_ids: &[&str]) {
        let mut entries = self.lock_entries();
        if entries.forget(game_ids) {
            self.persist(&mut entries);
        }
    }

    /// Removes an entry immediately in memory. Flush after a batch of removals.
    fn forget_in_memory(&self, game_id: &str) -> bool {
        self.lock_entries().forget(&[game_id])
    }

    fn flush_cache(&self) {
        self.persist(&mut self.lock_entries());
    }

    #[cfg(test)]
    pub(crate) fn cached_ids(&self) -> Vec<String> {
        self.lock_entries().map.keys().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn persist_count(&self) -> usize {
        self.lock_entries().persist_count
    }
}

/// Invalidates each game synchronously, then persists any removals together.
/// Dropping the batch on a partial failure still saves the completed removals.
pub(crate) struct DeferredInvalidation<'a, R: Runtime> {
    app: &'a AppHandle<R>,
    changed: bool,
}

impl<'a, R: Runtime> DeferredInvalidation<'a, R> {
    pub(crate) fn new(app: &'a AppHandle<R>) -> Self {
        Self {
            app,
            changed: false,
        }
    }

    pub(crate) fn invalidate(&mut self, game_id: &str) {
        if let Some(state) = self.app.try_state::<DiskUsageState>() {
            self.changed |= state.forget_in_memory(game_id);
            publish(self.app);
        }
    }
}

impl<R: Runtime> Drop for DeferredInvalidation<'_, R> {
    fn drop(&mut self) {
        if self.changed
            && let Some(state) = self.app.try_state::<DiskUsageState>()
        {
            state.flush_cache();
        }
    }
}

fn publish<R: Runtime>(app: &AppHandle<R>) {
    if let Err(error) = app.emit(CHANGED_EVENT, ()) {
        crate::application_log::failure("publish_disk_usage", error);
    }
}

/// Drops the cached size after an install, update, transfer or uninstall.
pub(crate) fn invalidate<R: Runtime>(app: &AppHandle<R>, game_id: &str) {
    if let Some(state) = app.try_state::<DiskUsageState>() {
        state.forget(game_id);
        publish(app);
    }
}

/// Measures every listed game that has no fresh size, one after the other.
fn run_pass(
    app: &AppHandle,
    folders: Vec<(String, PathBuf)>,
    cancel: &AtomicBool,
    generation: u64,
) {
    let state = app.state::<DiskUsageState>();
    let mut measured_any = false;
    for (id, path) in folders {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if state.fresh_entry(&id, &path, now_seconds()).is_some() || !path.is_dir() {
            continue;
        }
        let Some(measurement) = folder_size::measure(&path, cancel) else {
            break;
        };
        if !state.store(&id, &path, measurement, generation) {
            break;
        }
        measured_any = true;
        publish(app);
        std::thread::sleep(GAME_PAUSE);
    }
    if measured_any {
        state.flush_cache();
    }
    state.finish();
    publish(app);
}

/// Pure sum behind the library bar: `sizes` holds one `(bytes, partial)` per
/// game that has a measurement, `game_count` is how many games the library has.
fn library_usage(
    library_id: &str,
    space: Option<(u64, u64)>,
    sizes: &[(u64, bool)],
    game_count: usize,
) -> LibraryUsage {
    let legio_bytes = sizes
        .iter()
        .fold(0_u64, |sum, (bytes, _)| sum.saturating_add(*bytes));
    let (free_bytes, total_bytes) = match space {
        Some((free, total)) => (Some(free), Some(total)),
        None => (None, None),
    };
    LibraryUsage {
        library_id: library_id.to_owned(),
        total_bytes,
        free_bytes,
        legio_bytes,
        other_bytes: space
            .map(|(free, total)| total.saturating_sub(free).saturating_sub(legio_bytes)),
        estimated: sizes.len() < game_count || sizes.iter().any(|(_, partial)| *partial),
    }
}

#[tauri::command]
pub async fn get_disk_usage(app: AppHandle) -> Result<DiskUsageSnapshot, String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let rows = app
            .state::<DatabaseState>()
            .database()?
            .library_game_rows()?;
        let folders = game_folders(&rows);
        Ok(app.state::<DiskUsageState>().snapshot(&folders))
    })
    .await
    .map_err(|error| format!("Disk usage task failed: {error}"))?
}

/// Starts measuring in the background and returns at once. With `game_id` only
/// that game is measured. Does nothing while a pass is already running.
#[tauri::command]
pub async fn refresh_disk_usage(app: AppHandle, game_id: Option<String>) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let rows = app
            .state::<DatabaseState>()
            .database()?
            .library_game_rows()?;
        let mut folders = game_folders(&rows);
        if let Some(id) = game_id {
            folders.retain(|(candidate, _)| *candidate == id);
        }
        let Some((cancel, generation)) = app.state::<DiskUsageState>().begin() else {
            return Ok(());
        };
        let worker = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            run_pass(&worker, folders, &cancel, generation)
        });
        publish(&app);
        Ok(())
    })
    .await
    .map_err(|error| format!("Disk usage task failed: {error}"))?
}

#[tauri::command]
pub fn cancel_disk_usage(app: AppHandle) {
    app.state::<DiskUsageState>().cancel();
}

#[tauri::command]
pub async fn get_library_usage(app: AppHandle) -> Result<Vec<LibraryUsage>, String> {
    crate::startup_recovery::wait(&app).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DatabaseState>();
        library_usages(state.database()?, &app.state::<DiskUsageState>())
    })
    .await
    .map_err(|error| format!("Library usage task failed: {error}"))?
}

fn library_usages(
    database: &Database,
    state: &DiskUsageState,
) -> Result<Vec<LibraryUsage>, String> {
    let libraries = game_library::libraries(database)?;
    if libraries.is_empty() {
        return Ok(Vec::new());
    }
    let rows = database.library_game_rows()?;
    let groups = game_library::group_library_games(&libraries, &rows);
    let snapshot = state.snapshot(&game_folders(&rows));
    let sizes_by_id: HashMap<_, _> = snapshot
        .games
        .iter()
        .map(|size| (size.game_id.as_str(), (size.bytes, size.partial)))
        .collect();
    let mut usages = Vec::with_capacity(libraries.len());
    for library in libraries {
        let root = Path::new(&library.root);
        let games = &groups[root];
        let sizes: Vec<_> = games
            .iter()
            .filter_map(|game| sizes_by_id.get(game.id.as_str()).copied())
            .collect();
        let space = if root.is_dir() {
            installed_folder::disk_space(root).ok()
        } else {
            None
        };
        usages.push(library_usage(&library.id, space, &sizes, games.len()));
    }
    Ok(usages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn entry(path: &str, modified: Option<u64>, measured_at: u64) -> Entry {
        Entry {
            path: path.to_owned(),
            bytes: 10,
            partial: false,
            modified,
            measured_at,
        }
    }

    fn write_cache(file: &Path, games: BTreeMap<String, Entry>) {
        let cache = CacheFile {
            version: CACHE_VERSION,
            games,
        };
        fs::write(file, serde_json::to_vec(&cache).unwrap()).unwrap();
    }

    #[test]
    fn loads_cache_on_snapshot() {
        let directory = TempDir::new();
        let state = DiskUsageState::new(Ok(directory.path().to_owned()));
        let path = directory.join("game");
        let cached = entry(
            path.to_str().unwrap(),
            modified_seconds(&path),
            now_seconds(),
        );
        write_cache(
            &directory.join(CACHE_FILE),
            BTreeMap::from([("game".to_owned(), cached.clone())]),
        );
        let folders = [("game".to_owned(), path)];
        let expected = [GameSize {
            game_id: "game".to_owned(),
            bytes: cached.bytes,
            partial: cached.partial,
            measured_at: cached.measured_at,
        }];
        assert_eq!(state.snapshot(&folders).games, expected);
        fs::remove_file(directory.join(CACHE_FILE)).unwrap();
        assert_eq!(state.snapshot(&folders).games, expected);
    }

    #[test]
    fn forget_loads_cache_first() {
        let directory = TempDir::new();
        let file = directory.join(CACHE_FILE);
        let cached = entry("/games/a", Some(5), 7);
        let mut expected = BTreeMap::from([
            ("a".to_owned(), cached.clone()),
            ("b".to_owned(), cached.clone()),
            ("keep".to_owned(), cached),
        ]);
        write_cache(&file, expected.clone());

        let single = DiskUsageState::new(Ok(directory.path().to_owned()));
        single.forget("a");
        expected.remove("a");
        assert_eq!(load_cache(&file), expected);
        assert_eq!(single.lock_entries().persist_count, 1);

        let bulk = DiskUsageState::new(Ok(directory.path().to_owned()));
        bulk.forget_many(&["missing", "b", "b"]);
        expected.remove("b");
        assert_eq!(load_cache(&file), expected);
        assert_eq!(bulk.lock_entries().persist_count, 1);
        bulk.forget_many(&["missing"]);
        assert_eq!(bulk.lock_entries().persist_count, 1);
    }

    #[test]
    fn entry_is_fresh_when_nothing_changed() {
        let cached = entry("/games/a", Some(5), 1_000);
        assert!(is_fresh(&cached, Path::new("/games/a"), Some(5), 1_500));
    }

    #[test]
    fn entry_expires_on_path_mtime_or_age() {
        let cached = entry("/games/a", Some(5), 1_000);
        assert!(!is_fresh(&cached, Path::new("/games/b"), Some(5), 1_500));
        assert!(!is_fresh(&cached, Path::new("/games/a"), Some(6), 1_500));
        assert!(!is_fresh(&cached, Path::new("/games/a"), None, 1_500));
        assert!(is_fresh(
            &cached,
            Path::new("/games/a"),
            Some(5),
            1_000 + MAX_AGE_SECONDS
        ));
        assert!(!is_fresh(
            &cached,
            Path::new("/games/a"),
            Some(5),
            1_001 + MAX_AGE_SECONDS
        ));
    }

    #[test]
    fn forgetting_a_game_blocks_an_older_walk() {
        let state = DiskUsageState::new(Err(tauri::Error::UnknownPath));
        let directory = std::env::temp_dir();
        let measurement = Measurement {
            bytes: 1,
            partial: false,
        };
        let (_, generation) = state.begin().unwrap();
        assert!(state.store("game", &directory, measurement, generation));
        state.forget("game");
        assert!(!state.store("game", &directory, measurement, generation));
        assert!(state.lock_entries().map.is_empty());

        state.finish();
        let (_, generation) = state.begin().unwrap();
        state.forget("missing");
        assert!(!state.store("missing", &directory, measurement, generation));
    }

    #[test]
    fn bulk_forget_persists_once() {
        let directory = TempDir::new();
        let file = directory.join(CACHE_FILE);
        let ids: Vec<_> = (0..500).map(|id| format!("game-{id}")).collect();
        let cached = entry("/games/a", Some(5), 7);
        write_cache(
            &file,
            ids.iter().map(|id| (id.clone(), cached.clone())).collect(),
        );
        let state = DiskUsageState::new(Ok(directory.path().to_owned()));
        let (_, generation) = state.begin().unwrap();
        let removed: Vec<_> = ids[..100].iter().map(String::as_str).collect();
        let id = removed[0];
        let path = directory.path();
        let measurement = Measurement {
            bytes: 42,
            partial: false,
        };

        std::thread::scope(|scope| {
            let (forgot, wait) = std::sync::mpsc::channel();
            let state = &state;
            let scan = scope.spawn(move || {
                wait.recv().unwrap();
                state.store(id, path, measurement, generation)
            });
            state.forget_many(&removed);
            forgot.send(()).unwrap();
            assert!(!scan.join().unwrap());
        });

        let expected: BTreeMap<_, _> = ids[100..]
            .iter()
            .map(|id| (id.clone(), cached.clone()))
            .collect();
        assert_eq!(load_cache(&file), expected);
        {
            let entries = state.lock_entries();
            assert_eq!(entries.map, expected);
            assert_eq!(entries.persist_count, 1);
        }

        state.finish();
        let (_, next_generation) = state.begin().unwrap();
        assert_eq!(next_generation, generation + 1);
        assert!(state.store(id, path, measurement, next_generation));
        let stale = Measurement {
            bytes: 1,
            ..measurement
        };
        assert!(!state.store(id, path, stale, generation));
        state.flush_cache();
        let reinstalled = load_cache(&file);
        assert_eq!(reinstalled.len(), 401);
        assert_eq!(reinstalled[id].bytes, measurement.bytes);
    }

    #[test]
    fn deferred_forget_flushes_removals() {
        let directory = TempDir::new();
        let file = directory.join(CACHE_FILE);
        let cached = entry("/games/a", Some(5), 7);
        let mut expected = BTreeMap::from([
            ("a".to_owned(), cached.clone()),
            ("b".to_owned(), cached.clone()),
            ("keep".to_owned(), cached),
        ]);
        write_cache(&file, expected.clone());
        let state = DiskUsageState::new(Ok(directory.path().to_owned()));
        assert!(state.forget_in_memory("a"));
        assert!(state.forget_in_memory("b"));
        assert!(!state.forget_in_memory("missing"));
        assert_eq!(load_cache(&file), expected);
        expected.remove("a");
        expected.remove("b");
        {
            let entries = state.lock_entries();
            assert_eq!(entries.map, expected);
            assert_eq!(entries.generation, 3);
            assert_eq!(entries.persist_count, 0);
        }
        state.flush_cache();
        assert_eq!(load_cache(&file), expected);
        assert_eq!(state.lock_entries().persist_count, 1);
    }

    #[test]
    fn cache_file_round_trips_and_ignores_damage() {
        let directory = TempDir::new();
        let state = DiskUsageState::new(Ok(directory.path().to_owned()));
        state
            .lock_entries()
            .map
            .insert("game".to_owned(), entry("/games/a", Some(5), 7));
        state.flush_cache();
        let reloaded = DiskUsageState::new(Ok(directory.path().to_owned()));
        assert_eq!(
            reloaded.lock_entries().map.get("game"),
            Some(&entry("/games/a", Some(5), 7))
        );
        fs::write(directory.join(CACHE_FILE), b"not json").unwrap();
        assert!(
            DiskUsageState::new(Ok(directory.path().to_owned()))
                .lock_entries()
                .map
                .is_empty()
        );
    }

    #[test]
    fn only_one_pass_runs_and_cancel_reaches_it() {
        let state = DiskUsageState::new(Err(tauri::Error::UnknownPath));
        let (cancel, _) = state.begin().unwrap();
        assert!(state.begin().is_none());
        state.cancel();
        assert!(cancel.load(Ordering::Relaxed));
        state.finish();
        assert!(state.begin().is_some());
    }

    #[test]
    fn library_usage_matches_sizes() {
        use crate::database::database_error;
        use rusqlite::params;

        let directory = std::env::temp_dir().join(format!("legio-usage-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory).unwrap();
        let state = DiskUsageState::new(Err(tauri::Error::UnknownPath));
        let root = directory.join("a");
        let hidden = root.join("hidden");
        let steam = directory.join("steam");
        database.with_connection(|c| {
            for (id, path) in [("z", directory.join("z")), ("a", root.clone())] {
                c.execute("INSERT INTO game_libraries (id, root) VALUES (?1, ?2)", params![id, path.to_string_lossy()])
                    .map_err(database_error)?;
            }
            for (id, path, steam_path) in [
                ("hidden", hidden.clone(), None),
                ("unmeasured", root.join("unmeasured"), None),
                ("steam", root.join("other"), Some(steam.to_string_lossy())),
            ] {
                c.execute("INSERT INTO games (id, automatic_name, installation_root, steam_install_path) VALUES (?1, ?1, ?2, ?3)", params![id, path.to_string_lossy(), steam_path])
                    .map_err(database_error)?;
            }
            c.execute("INSERT INTO hidden_games (game_id) VALUES ('hidden'), ('steam')", []).map_err(database_error)?;
            Ok(())
        }).unwrap();
        let generation = state.lock_entries().generation;
        for (id, path, bytes) in [("hidden", &hidden, 10), ("steam", &steam, 100)] {
            state.store(
                id,
                path,
                Measurement {
                    bytes,
                    partial: false,
                },
                generation,
            );
        }
        let rows = database.library_game_rows().unwrap();
        assert_eq!(state.snapshot(&game_folders(&rows)).games.len(), 2);
        let usages = library_usages(&database, &state).unwrap();
        assert_eq!(
            usages,
            [
                library_usage("a", None, &[(10, false)], 2),
                library_usage("z", None, &[], 0),
            ]
        );
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn library_usage_splits_used_space() {
        let usage = library_usage("lib", Some((300, 1_000)), &[(200, false), (100, false)], 2);
        assert_eq!(usage.legio_bytes, 300);
        assert_eq!(usage.other_bytes, Some(400));
        assert_eq!(usage.free_bytes, Some(300));
        assert!(!usage.estimated);
    }

    #[test]
    fn library_usage_is_estimated_when_incomplete() {
        assert!(library_usage("lib", Some((0, 10)), &[(1, false)], 2).estimated);
        assert!(library_usage("lib", Some((0, 10)), &[(1, true)], 1).estimated);
    }

    #[test]
    fn library_usage_never_underflows() {
        let usage = library_usage("lib", Some((900, 1_000)), &[(500, false)], 1);
        assert_eq!(usage.other_bytes, Some(0));
        let unreachable = library_usage("lib", None, &[(500, false)], 1);
        assert_eq!(unreachable.other_bytes, None);
        assert_eq!(unreachable.total_bytes, None);
    }
}
