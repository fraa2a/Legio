use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc,
    thread,
    time::Instant,
};

use rusqlite::params;

use super::{
    store::{change_status, list, update_progress},
    test_support::*,
    *,
};
use crate::database::database_error;

#[test]
fn kick_waits_for_startup_recovery() {
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let app = tauri::test::mock_builder()
        .manage(DatabaseState::new(Ok(directory.clone())))
        .manage(DownloadQueueState::new(Ok(directory.clone()), "test").unwrap())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();

    kick(app.handle().clone());

    assert!(
        !app.state::<DownloadQueueState>()
            .running
            .load(Ordering::Acquire)
    );
    assert_eq!(status_of(&database, &job.id), Some(DownloadStatus::Queued));
    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}

#[test]
fn download_writes_notify_subscribers() {
    let (database, directory) = database_with_source();
    let mut changes = database.subscribe_downloads_changes();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    database
        .with_connection(|connection| {
            connection
                .query_row("SELECT COUNT(*) FROM downloads", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    assert!(!changes.has_changed().unwrap());
    claim(&database).unwrap();
    update_progress(&database, &job.id, 5, 1, None, None).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    database
        .with_connection(|connection| {
            connection
                .execute("DELETE FROM downloads WHERE id = ?1", [&job.id])
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    assert!(changes.has_changed().unwrap());
    drop(database);
    remove_directory(directory);
}

#[test]
fn startup_schedules_completed_downloads_and_preserves_queued_and_failed_jobs() {
    let (database, queue, completed, directory) = downloaded_fixture();
    let (archive, hash) = install_archive_fixture();
    fs::write(queue.path(&completed.id, "archive").unwrap(), archive).unwrap();
    database.with_connection(|connection| {
        connection.execute(
            "UPDATE downloads SET sha256 = ?2, size_bytes = ?3, published_size_bytes = ?3, downloaded_bytes = ?3 WHERE id = ?1",
            params![completed.id, hash, archive.len() as i64],
        ).map_err(database_error)?;
        Ok(())
    }).unwrap();
    let queued =
        queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let failed =
        queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    set_status(&database, &failed.id, DownloadStatus::Failed);
    let app = test_app(&directory);

    let policy = crate::download_policy::start(app.handle().clone());
    wait_for_installation(&app, &database, &completed.id);
    policy.abort();

    let game = database.game(&completed.id).unwrap();
    assert_eq!(
        fs::read(game.executable_path.unwrap()).unwrap(),
        FIXTURE_EXECUTABLE.1
    );
    assert_eq!(
        status_of(&database, &queued.id),
        Some(DownloadStatus::Queued)
    );
    assert_eq!(
        status_of(&database, &failed.id),
        Some(DownloadStatus::Failed)
    );
    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}

#[test]
fn schema_v8_preserves_existing_downloads() {
    let (database, _, job, directory) = downloaded_fixture();
    database
        .with_connection(|connection| {
            connection
                .execute_batch(
                    "ALTER TABLE downloads DROP COLUMN source_verified;
                     ALTER TABLE downloads DROP COLUMN queue_position;
                     ALTER TABLE downloads DROP COLUMN install_token;
                     ALTER TABLE downloads DROP COLUMN executable_relative;
                     ALTER TABLE downloads DROP COLUMN final_path;
                     ALTER TABLE downloads DROP COLUMN staged_path;
                     DROP INDEX games_executable_path_idx;
                     DROP TRIGGER IF EXISTS library_dirty_games_UPDATE; ALTER TABLE games DROP COLUMN executable_path;
                     DROP TABLE game_native_launch_config; DROP TABLE game_sessions;
                     DROP TABLE game_compatibility_overrides;
                     DROP TABLE compatibility_defaults;
                     PRAGMA user_version = 7;",
                )
                .map_err(database_error)
        })
        .unwrap();
    drop(database);
    let reopened = Database::open(&directory).unwrap();
    assert_eq!(list(&reopened).unwrap()[0].id, job.id);
    assert_eq!(
        list(&reopened).unwrap()[0].status,
        DownloadStatus::Downloaded
    );
    let staged_path: Option<String> = reopened
        .with_connection(|connection| {
            connection
                .query_row(
                    "SELECT staged_path FROM downloads WHERE id = ?1",
                    [&job.id],
                    |row| row.get(0),
                )
                .map_err(database_error)
        })
        .unwrap();
    assert_eq!(staged_path, None);
    drop(reopened);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn queue_survives_reopen_and_recovers_interrupted_transfer() {
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    assert_eq!(claim(&database).unwrap().unwrap().id, job.id);
    drop(database);
    let reopened = Database::open(&directory).unwrap();
    recover(&reopened).unwrap();
    assert_eq!(list(&reopened).unwrap()[0].status, DownloadStatus::Queued);
    change_status(
        &reopened,
        &job.id,
        &[DownloadStatus::Queued],
        DownloadStatus::Paused,
    )
    .unwrap();
    assert_eq!(list(&reopened).unwrap()[0].status, DownloadStatus::Paused);
    drop(reopened);
    fs::remove_dir_all(directory).unwrap();
}

#[tokio::test(start_paused = true)]
async fn waiting_download_waits_for_connectivity_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/archive", listener.local_addr().unwrap());
    let (archive, hash) = install_archive_fixture();
    let response = archive_response(archive);
    let (request_sent, request_received) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        request_sent
            .send(String::from_utf8(request).unwrap())
            .unwrap();
        stream.write_all(&response).unwrap();
    });

    let (database, directory) = database_with_source();
    let app = test_app(&directory);
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET mirror_plan = NULL, url = ?2, status = 'waiting', error = 'Network: unavailable',
                     sha256 = ?3, size_bytes = ?4, published_size_bytes = ?4 WHERE id = ?1",
                    params![job.id, url, hash, archive.len() as i64],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();

    let app_handle = app.handle().clone();
    let policy = crate::download_policy::start(app_handle.clone());
    kick(app_handle.clone());
    tokio::time::sleep(Duration::from_millis(1)).await;
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(matches!(
        request_received.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    assert_eq!(status(&database, &job.id).unwrap(), DownloadStatus::Waiting);
    assert!(
        app.state::<DownloadQueueState>()
            .running
            .load(Ordering::Acquire)
    );

    resume_waiting(app_handle.clone()).await.unwrap();
    let request = request_received
        .recv_timeout(Duration::from_secs(3))
        .expect("connectivity retry should resume the waiting download");
    assert!(request.starts_with("GET /archive HTTP/1.1"));
    wait_for_installation(&app, &database, &job.id);
    policy.abort();
    server.join().unwrap();

    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}

#[tokio::test(start_paused = true)]
async fn remote_download_waits_then_retries_after_connectivity() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/archive", listener.local_addr().unwrap());
    let (archive, hash) = install_archive_fixture();
    let (request_sent, request_received) = mpsc::channel();
    let server = thread::spawn(move || {
        for (index, response) in [
            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec(),
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            archive_response(archive),
        ]
        .into_iter()
        .enumerate()
        {
            let deadline = Instant::now() + Duration::from_secs(15);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(connection) => break connection,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("download request {index} was not received: {error}"),
                }
            };
            // Windows sockets inherit the listener's non-blocking mode.
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            request_sent
                .send((index, String::from_utf8(request).unwrap()))
                .unwrap();
            stream.write_all(&response).unwrap();
        }
    });

    let (database, directory) = database_with_source();
    let app = test_app(&directory);
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET mirror_plan = NULL, url = ?2, sha256 = ?3, size_bytes = ?4, published_size_bytes = ?4 WHERE id = ?1",
                    params![job.id, url, hash, archive.len() as i64],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();

    let app_handle = app.handle().clone();
    let policy = crate::download_policy::start(app_handle.clone());
    kick(app_handle.clone());
    let (index, request) = request_received
        .recv_timeout(Duration::from_secs(3))
        .expect("first remote request should reach the controlled server");
    assert_eq!(index, 0);
    assert!(request.starts_with("GET /archive HTTP/1.1"));
    wait_for_status(&database, &job.id, DownloadStatus::Waiting);
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(matches!(
        request_received.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    assert_eq!(status(&database, &job.id).unwrap(), DownloadStatus::Waiting);

    resume_waiting(app_handle.clone()).await.unwrap();
    let (index, _) = request_received
        .recv_timeout(Duration::from_secs(3))
        .expect("connectivity retry should issue one request");
    assert_eq!(index, 1);
    wait_for_status(&database, &job.id, DownloadStatus::Failed);
    assert!(
        list(&database).unwrap()[0]
            .error
            .as_deref()
            .unwrap()
            .starts_with("HTTP 404")
    );

    retry_download(app_handle.clone(), job.id.clone())
        .await
        .unwrap();
    let (index, _) = request_received
        .recv_timeout(Duration::from_secs(3))
        .expect("manual retry should issue one request");
    assert_eq!(index, 2);
    wait_for_installation(&app, &database, &job.id);
    policy.abort();
    assert!(retry_download(app_handle, job.id.clone()).await.is_err());
    assert_eq!(
        status(&database, &job.id).unwrap(),
        DownloadStatus::Installed
    );
    server.join().unwrap();

    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}

#[test]
fn enqueue_stores_only_a_registered_library() {
    let (database, directory) = database_with_source();
    let enqueue_into = |library: &str| -> Result<DownloadJob, String> {
        let offer = DownloadOffer::resolve(
            &database,
            400,
            "https://example.invalid/portal.zip",
            "1",
            None,
            false,
        )?;
        enqueue(
            &database,
            NewDownload {
                offer,
                update: None,
                library_id: Some(library),
            },
        )
    };
    assert_eq!(
        enqueue_into("missing").err(),
        Some(crate::game_library::UNAVAILABLE_LIBRARY.to_owned())
    );
    assert!(list(&database).unwrap().is_empty());
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "INSERT INTO game_libraries (id, root) VALUES ('library', '/library')",
                    [],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let job = enqueue_into("library").unwrap();
    let stored: Option<String> = database
        .with_connection(|connection| {
            connection
                .query_row(
                    "SELECT library_id FROM downloads WHERE id = ?1",
                    [&job.id],
                    |row| row.get(0),
                )
                .map_err(database_error)
        })
        .unwrap();
    assert_eq!(stored.as_deref(), Some("library"));
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unfinished_work_ignores_failures_and_user_decided_states() {
    let (database, directory) = database_with_source();
    let queue = DownloadQueueState::new(Ok(directory), "test").unwrap();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let unfinished = |status: &str, reason: Option<&str>, error: Option<&str>| {
        database
            .with_connection(|connection| {
                connection.execute(
                "UPDATE downloads SET status = ?2, pause_reason = ?3, error = ?4 WHERE id = ?1",
                params![job.id, status, reason, error],
            ).map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        has_unfinished_work(&queue, &database).unwrap()
    };
    for status in [
        "queued",
        "downloading",
        "waiting",
        "downloaded",
        "staging",
        "staged",
        "finalizing",
    ] {
        assert!(unfinished(status, None, None), "{status}");
    }
    assert!(unfinished("paused", None, None));
    assert!(unfinished("paused", Some("game_running"), None));
    assert!(!unfinished("paused", Some("automatic_disabled"), None));
    for status in ["downloaded", "staged", "finalizing"] {
        assert!(
            !unfinished(status, None, Some("extraction failed")),
            "{status}"
        );
    }
    for status in ["failed", "installed", "cancelled"] {
        assert!(!unfinished(status, None, None), "{status}");
    }
    queue.processing.lock().unwrap().insert(job.id.clone());
    assert!(has_unfinished_work(&queue, &database).unwrap());
}

#[test]
fn terminal_transitions_notify_immediately_while_progress_stays_quiet() {
    let (database, directory) = database_with_source();
    let mut changes = database.subscribe_downloads_changes();
    let first = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let claimed = claim(&database).unwrap().unwrap();
    assert_eq!(claimed.id, first.id);
    changes.borrow_and_update();

    update_progress(&database, &first.id, 5, 1, Some(2), None).unwrap();
    assert!(
        !changes.has_changed().unwrap(),
        "byte progress updates must stay on the quiet path"
    );

    finish(&database, &first.id, DownloadStatus::Downloaded, None).unwrap();
    assert!(
        changes.has_changed().unwrap(),
        "transition to downloaded must notify immediately"
    );
    changes.borrow_and_update();

    let second =
        queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let claimed = claim(&database).unwrap().unwrap();
    assert_eq!(claimed.id, second.id);
    changes.borrow_and_update();
    finish(
        &database,
        &second.id,
        DownloadStatus::Failed,
        Some("disk full".to_owned()),
    )
    .unwrap();
    assert!(
        changes.has_changed().unwrap(),
        "transition to failed must notify immediately"
    );
    changes.borrow_and_update();

    let third = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    changes.borrow_and_update();
    change_status(
        &database,
        &third.id,
        &[DownloadStatus::Queued],
        DownloadStatus::Cancelled,
    )
    .unwrap();
    assert!(
        changes.has_changed().unwrap(),
        "transition to cancelled must notify immediately"
    );

    drop(database);
    remove_directory(directory);
}

#[tokio::test]
async fn attempt_id_serializes_camel_case_and_advances_across_retry() {
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    assert_eq!(job.attempt_id, 0);
    let serialized_job = serde_json::to_value(&job).unwrap();
    assert_eq!(serialized_job["attemptId"], serde_json::json!(0));

    let delta = DownloadProgressDelta {
        id: job.id.clone(),
        attempt_id: 7,
        downloaded_bytes: 256,
        speed_bps: 128,
        eta_seconds: Some(4),
    };
    let serialized_delta = serde_json::to_value(&delta).unwrap();
    assert_eq!(serialized_delta["attemptId"], serde_json::json!(7));

    set_status(&database, &job.id, DownloadStatus::Failed);
    let app = test_app(&directory);
    let queue = app.state::<DownloadQueueState>();
    // Keep kick from starting a transfer, which would advance attemptId again.
    queue.starting.store(true, Ordering::Release);
    let first_attempt = queue.advance_attempt(&job.id).unwrap();
    assert_eq!(first_attempt, 1);

    retry_download(app.handle().clone(), job.id.clone())
        .await
        .unwrap();
    let after_retry = queue.attempt_id(&job.id).unwrap();
    assert_eq!(after_retry, first_attempt + 1);

    let mut listed = list(&database).unwrap();
    queue.apply_attempt_ids(&mut listed).unwrap();
    assert_eq!(listed[0].status, DownloadStatus::Queued);
    assert_eq!(listed[0].attempt_id, after_retry);

    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}
