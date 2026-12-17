//! Fixtures shared by the download queue tests.

use std::{thread, time::Instant};

use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{store::list, *};
use crate::database::database_error;

pub(super) const TEST_HASH: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

pub(super) fn online() -> std::future::Ready<bool> {
    std::future::ready(true)
}

pub(super) fn test_app(directory: &Path) -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = format!("org.legio.test.{}", Uuid::new_v4());
    let state = DatabaseState::new(Ok(directory.to_path_buf()));
    if let Ok(database) = state.database() {
        let mut settings = database.settings().unwrap();
        settings.download_notifications = false;
        database.save_settings(settings).unwrap();
    }
    let app = tauri::test::mock_builder()
        .manage(state)
        .manage(crate::game_lifecycle::GameLaunchManager::new())
        .manage(crate::game_artwork::GameArtworkStore::new(Err(
            "No shortcut artwork in download fixture".into(),
        )))
        .manage(DownloadQueueState::new(Ok(directory.to_path_buf()), "test").unwrap())
        .build(context)
        .unwrap();
    // Fixtures stand in for a completed startup recovery.
    app.state::<DownloadQueueState>()
        .starting
        .store(false, Ordering::Release);
    app
}

// Windows keeps files locked until detached staging work releases them.
pub(super) fn remove_directory(directory: PathBuf) {
    let started = Instant::now();
    while let Err(error) = fs::remove_dir_all(&directory) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "could not remove {}: {error}",
            directory.display()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

pub(super) fn wait_for_status(database: &Database, id: &str, expected: DownloadStatus) {
    let started = Instant::now();
    loop {
        let current = status(database, id).unwrap();
        if current == expected {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "download did not reach {expected}, current status is {current}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn database_with_source() -> (Database, PathBuf) {
    let directory = std::env::temp_dir().join(format!("legio-download-test-{}", Uuid::new_v4()));
    let database = Database::open(&directory).unwrap();
    let manifest = br#"{"schemaVersion":1,"generatedAt":"2026-09-22T00:00:00Z","verified":[{"steamAppId":400,"name":"Portal","release":{"version":"1","publishedAt":"2026-09-22T00:00:00Z"},"download":{"url":"https://example.invalid/portal.zip","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","sizeBytes":10}}],"unverified":[]}"#;
    database.with_connection(|connection| {
        connection.execute("INSERT INTO download_sources (id, url, manifest, fetched_at) VALUES ('test-source', 'https://example.invalid/games.json', ?1, 1)", [manifest.as_slice()]).map_err(database_error)?;
        Ok(())
    }).unwrap();
    (database, directory)
}

/// Queues a manual download of a Steam app 400 release.
pub(super) fn queue_release(
    database: &Database,
    url: &str,
    version: &str,
    accept_unverified: bool,
) -> Result<DownloadJob, String> {
    let offer = DownloadOffer::resolve(database, 400, url, version, None, None, accept_unverified)?;
    enqueue(
        database,
        NewDownload {
            offer,
            update: None,
            library_id: None,
        },
    )
}

pub(super) fn archive_fixture() -> (&'static [u8], String) {
    let bytes: &'static [u8] = include_bytes!("../../test-fixtures/archive/safe.zip");
    (bytes, crate::sha256::hex_digest(bytes))
}

// Name and content of the executable inside `install_archive_fixture`.
#[cfg(not(windows))]
pub(super) const FIXTURE_EXECUTABLE: (&str, &[u8]) = ("start.sh", b"#!/bin/sh\nexit 0\n");
#[cfg(windows)]
pub(super) const FIXTURE_EXECUTABLE: (&str, &[u8]) = ("start.exe", b"game");

pub(super) fn install_archive_fixture() -> (&'static [u8], String) {
    // The checked-in archive holds a shell script, which Windows does not treat as a game executable.
    #[cfg(not(windows))]
    let bytes: &'static [u8] = include_bytes!("../../test-fixtures/archive/executable.zip");
    #[cfg(windows)]
    let bytes: &'static [u8] = {
        use std::io::Write as _;
        use zip::{ZipWriter, write::SimpleFileOptions};
        let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file(
                format!("Game/{}", FIXTURE_EXECUTABLE.0),
                SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(FIXTURE_EXECUTABLE.1).unwrap();
        Box::leak(writer.finish().unwrap().into_inner().into_boxed_slice())
    };
    (bytes, crate::sha256::hex_digest(bytes))
}

pub(super) fn wait_for_installation(
    app: &tauri::App<tauri::test::MockRuntime>,
    database: &Database,
    id: &str,
) {
    wait_for_status(database, id, DownloadStatus::Installed);
    let started = Instant::now();
    while app
        .state::<DownloadQueueState>()
        .processing
        .lock()
        .unwrap()
        .contains(id)
    {
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "installation did not settle"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        list(database)
            .unwrap()
            .into_iter()
            .find(|job| job.id == id)
            .unwrap()
            .error
            .as_deref(),
        Some("Could not create application-menu shortcut: No shortcut artwork in download fixture")
    );
}

pub(super) fn archive_response(archive: &[u8]) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        archive.len()
    )
    .into_bytes()
    .into_iter()
    .chain(archive.iter().copied())
    .collect()
}

pub(super) fn downloaded_fixture() -> (Database, DownloadQueueState, DownloadJob, PathBuf) {
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let (bytes, hash) = archive_fixture();
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    fs::write(queue.path(&job.id, "archive").unwrap(), bytes).unwrap();
    database.with_connection(|connection| {
        connection.execute(
            "UPDATE downloads SET status = 'downloaded', sha256 = ?2, size_bytes = ?3, published_size_bytes = ?3, downloaded_bytes = ?3 WHERE id = ?1",
            params![job.id, hash, bytes.len() as i64],
        ).map_err(database_error)?;
        Ok(())
    }).unwrap();
    (database, queue, job, directory)
}

pub(super) fn set_status(database: &Database, id: &str, status: DownloadStatus) {
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET status = ?2 WHERE id = ?1",
                    params![id, status],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
}

pub(super) fn status_of(database: &Database, id: &str) -> Option<DownloadStatus> {
    database
        .with_connection(|connection| {
            connection
                .query_row("SELECT status FROM downloads WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(database_error)
        })
        .unwrap()
}

pub(super) fn set_error(database: &Database, id: &str, error: &str) {
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET error = ?2 WHERE id = ?1",
                    params![id, error],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
}
