use std::fs;

use rusqlite::params;

use super::*;
use crate::{
    database::database_error,
    download_queue::{
        store::{claim, finished_ids},
        test_support::*,
    },
};

#[test]
fn queues_exact_release_for_shared_app_id() {
    let (database, directory) = database_with_source();
    let second_hash = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    let manifest = format!(
        "{{\"schemaVersion\":1,\"generatedAt\":\"2026-09-22T00:00:00Z\",\"verified\":[{{\"steamAppId\":400,\"name\":\"Portal\",\"release\":{{\"version\":\"1\",\"publishedAt\":\"2026-09-22T00:00:00Z\"}},\"download\":{{\"url\":\"https://example.invalid/one.zip\",\"sha256\":\"{TEST_HASH}\",\"sizeBytes\":10}}}},{{\"steamAppId\":400,\"name\":\"Portal moddato\",\"release\":{{\"version\":\"2\",\"publishedAt\":\"2026-09-22T00:00:00Z\"}},\"download\":{{\"url\":\"https://example.invalid/two.zip\",\"sha256\":\"{second_hash}\",\"sizeBytes\":20}}}}],\"unverified\":[]}}"
    );
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE download_sources SET manifest = ?1 WHERE id = 'test-source'",
                    [manifest.as_bytes()],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();

    let second = queue_release(&database, "https://example.invalid/two.zip", "2", false).unwrap();
    let first = queue_release(&database, "https://example.invalid/one.zip", "1", false).unwrap();
    assert_ne!(first.id, second.id);
    assert_eq!(
        (
            second.name.as_str(),
            second.release_version.as_str(),
            second.sha256.as_deref().unwrap()
        ),
        ("Portal moddato", "2", second_hash)
    );
    assert_eq!(
        (first.name.as_str(), first.release_version.as_str()),
        ("Portal", "1")
    );
    assert!(queue_release(&database, "https://example.invalid/missing.zip", "1", false).is_err());

    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn reordering_rewrites_the_queue_order_and_worker_priority() {
    let (database, directory) = database_with_source();
    let first = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let second =
        queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();

    reorder(&database, &[second.id.clone(), first.id.clone()]).unwrap();
    let ordered: Vec<String> = list(&database)
        .unwrap()
        .into_iter()
        .map(|job| job.id)
        .collect();
    assert_eq!(ordered, vec![second.id.clone(), first.id.clone()]);

    assert_eq!(claim(&database).unwrap().unwrap().id, second.id);
    assert_eq!(
        reorder(&database, &[first.id.clone(), second.id.clone()]).unwrap_err(),
        "Cannot reorder a downloading download"
    );
    assert_eq!(
        reorder(&database, &[first.id.clone(), first.id.clone()]).unwrap_err(),
        "The queue lists a download twice"
    );
    assert_eq!(
        reorder(&database, &["not-a-uuid".to_owned()]).unwrap_err(),
        "Download ID is invalid"
    );
    let ordered: Vec<String> = list(&database)
        .unwrap()
        .into_iter()
        .map(|job| job.id)
        .collect();
    assert_eq!(ordered, vec![second.id.clone(), first.id.clone()]);

    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn reorder_rolls_back_when_a_later_update_fails() {
    let (database, directory) = database_with_source();
    let first = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let mut second = first.clone();
    second.id = Uuid::new_v4().to_string();
    database.with_connection(|connection| {
        connection.execute("INSERT INTO downloads (id, steam_app_id, name, release_version, url, sha256, size_bytes, status, created_at, updated_at) SELECT ?2, steam_app_id, name, release_version, url, sha256, size_bytes, status, created_at, updated_at FROM downloads WHERE id = ?1", params![first.id, second.id]).map_err(database_error)?;
        Ok(())
    }).unwrap();
    database.with_connection(|connection| {
        connection.execute("UPDATE downloads SET queue_position = 5 WHERE id = ?1", [&first.id]).map_err(database_error)?;
        connection.execute("UPDATE downloads SET queue_position = 6 WHERE id = ?1", [&second.id]).map_err(database_error)?;
        connection.execute_batch(&format!("CREATE TRIGGER fail_reorder BEFORE UPDATE OF queue_position ON downloads WHEN OLD.id = '{}' BEGIN SELECT RAISE(ABORT, 'injected'); END;", second.id)).map_err(database_error)
    }).unwrap();
    assert!(reorder(&database, &[first.id.clone(), second.id.clone()]).is_err());
    let position: i64 = database
        .with_connection(|connection| {
            connection
                .query_row(
                    "SELECT queue_position FROM downloads WHERE id = ?1",
                    [&first.id],
                    |row| row.get(0),
                )
                .map_err(database_error)
        })
        .unwrap();
    assert_eq!(position, 5);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn removes_a_cancelled_entry_with_its_queued_files() {
    let (database, queue, job, directory) = downloaded_fixture();
    set_status(&database, &job.id, DownloadStatus::Cancelled);
    let partial = queue.path(&job.id, "part").unwrap();
    let stage = queue.path(&job.id, "stage").unwrap();
    fs::write(&partial, b"partial").unwrap();
    fs::create_dir_all(stage.join("Game")).unwrap();
    fs::write(stage.join("Game/game.exe"), b"binary").unwrap();

    remove_entry(&queue, &database, &job.id).unwrap();

    assert_eq!(status_of(&database, &job.id), None);
    assert!(list(&database).unwrap().is_empty());
    assert!(!partial.exists());
    assert!(!queue.path(&job.id, "archive").unwrap().exists());
    assert!(!stage.exists());
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn refuses_to_remove_an_entry_that_can_still_progress() {
    let (database, queue, job, directory) = downloaded_fixture();
    for status in [
        DownloadStatus::Downloaded,
        DownloadStatus::Staged,
        DownloadStatus::Finalizing,
        DownloadStatus::Downloading,
    ] {
        set_status(&database, &job.id, status);
        let error = remove_entry(&queue, &database, &job.id).unwrap_err();
        assert_eq!(error, format!("Cannot remove a {status} download"));
        assert_eq!(status_of(&database, &job.id), Some(status));
    }
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn job_actions_follow_the_command_rules() {
    use crate::download_queue::DownloadActions;
    use DownloadStatus::*;
    let actions = |status, error, processing| {
        let DownloadActions {
            pause,
            resume,
            retry,
            cancel,
            remove,
            reorder,
        } = DownloadActions::new(status, error, processing);
        [pause, resume, retry, cancel, remove, reorder]
    };
    // [pause, resume, retry, cancel, remove, reorder]
    assert_eq!(
        actions(Queued, false, false),
        [true, false, false, true, false, true]
    );
    assert_eq!(
        actions(Downloading, false, false),
        [true, false, false, true, false, false]
    );
    assert_eq!(
        actions(Waiting, false, false),
        [true, true, false, true, false, true]
    );
    assert_eq!(
        actions(Paused, false, false),
        [false, true, false, true, false, true]
    );
    assert_eq!(
        actions(Failed, true, false),
        [false, false, true, true, true, true]
    );
    assert_eq!(
        actions(Installed, false, false),
        [false, false, false, false, true, false]
    );
    assert_eq!(
        actions(Cancelled, false, false),
        [false, false, false, false, true, false]
    );
    for status in [Downloaded, Staging, Staged, Finalizing] {
        assert_eq!(actions(status, false, false), [false; 6], "{status:?}");
    }
    assert_eq!(
        actions(Downloaded, true, false),
        [false, false, true, false, true, false]
    );
    assert_eq!(
        actions(Downloaded, true, true),
        [false, false, true, false, false, false]
    );
    assert_eq!(
        actions(Staged, true, false),
        [false, false, true, false, true, false]
    );
    assert_eq!(
        actions(Staged, true, true),
        [false, false, true, false, false, false]
    );
    assert_eq!(
        actions(Finalizing, true, false),
        [false, false, true, false, false, false]
    );
    assert_eq!(actions(Staging, true, false), [false; 6]);
    assert_eq!(
        actions(Installed, true, false),
        [false, false, false, false, true, false]
    );
    assert_eq!(actions(Installed, true, true), [false; 6]);
}

#[test]
fn removes_a_downloaded_entry_after_staging_failed() {
    let (database, queue, job, directory) = downloaded_fixture();
    set_error(&database, &job.id, "Settings are unreadable");
    queue.processing.lock().unwrap().insert(job.id.clone());
    assert!(remove_entry(&queue, &database, &job.id).is_err());
    queue.processing.lock().unwrap().clear();

    cancel_for_removal(&queue, &database, &job.id).unwrap();
    assert_eq!(
        status_of(&database, &job.id),
        Some(DownloadStatus::Cancelled)
    );
    assert!(queue.path(&job.id, "archive").unwrap().exists());

    remove_entry(&queue, &database, &job.id).unwrap();

    assert_eq!(status_of(&database, &job.id), None);
    assert!(!queue.path(&job.id, "archive").unwrap().exists());
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn retry_restarts_missing_archives() {
    for status in [DownloadStatus::Downloaded, DownloadStatus::Failed] {
        let (database, queue, job, directory) = downloaded_fixture();
        fs::remove_file(queue.path(&job.id, "archive").unwrap()).unwrap();
        let app = test_app(&directory);
        assert!(list(&database).unwrap()[0].downloaded_bytes > 0);
        set_status(&database, &job.id, status);
        set_error(&database, &job.id, "Corrupt archive removed");
        retry_job(app.handle(), &job.id).unwrap();
        let retried = list(&database).unwrap().remove(0);
        assert_eq!(retried.status, DownloadStatus::Queued);
        assert_eq!(retried.downloaded_bytes, 0);
        crate::database::close_test_database(&app.state::<DatabaseState>());
        drop(app);
        drop(database);
        remove_directory(directory);
    }
}

#[test]
fn retry_finishes_an_interrupted_discard() {
    let (database, queue, job, directory) = downloaded_fixture();
    fs::remove_file(queue.path(&job.id, "archive").unwrap()).unwrap();
    let survivor = queue.path(&job.id, "2.archive").unwrap();
    let marker = queue.path(&job.id, "1.discard").unwrap();
    fs::write(&survivor, b"part").unwrap();
    fs::write(&marker, b"").unwrap();
    set_status(&database, &job.id, DownloadStatus::Failed);
    let app = test_app(&directory);

    retry_job(app.handle(), &job.id).unwrap();

    assert!(!survivor.exists());
    assert!(!marker.exists());
    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}

#[tokio::test]
async fn retry_stages_a_downloaded_entry_after_staging_failed() {
    let (database, _queue, job, directory) = downloaded_fixture();
    set_error(&database, &job.id, "Settings are unreadable");
    let app = test_app(&directory);
    let policy = crate::download_policy::start(app.handle().clone());

    retry_download(app.handle().clone(), job.id.clone())
        .await
        .unwrap();

    wait_for_status(&database, &job.id, DownloadStatus::Staged);
    policy.abort();
    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}

#[test]
fn removing_an_installed_entry_keeps_the_installed_game() {
    let (database, queue, job, directory) = downloaded_fixture();
    set_status(&database, &job.id, DownloadStatus::Installed);
    let installed = directory.join("installed").join(&job.id);
    fs::create_dir_all(installed.join("bin")).unwrap();
    let executable = installed.join("bin/game.exe");
    fs::write(&executable, b"binary").unwrap();
    fs::write(installed.join("OnlineFix64.dll"), b"fix").unwrap();
    database.with_connection(|connection| {
        connection.execute("INSERT INTO games (id, automatic_name, executable_path) VALUES (?1, 'Game', ?2)", params![job.id, executable.to_string_lossy()]).map_err(database_error)?;
        connection.execute("UPDATE downloads SET final_path = ?2 WHERE id = ?1", params![job.id, installed.to_string_lossy()]).map_err(database_error)?;
        Ok(())
    }).unwrap();

    remove_entry(&queue, &database, &job.id).unwrap();

    assert_eq!(status_of(&database, &job.id), None);
    assert!(executable.exists());
    let game = database.game(&job.id).unwrap();
    assert_eq!(game.installation_root.as_deref(), installed.to_str());
    assert!(crate::online_fix::detected(&database, &game).unwrap());
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn refuses_to_remove_an_entry_still_installing() {
    let (database, queue, job, directory) = downloaded_fixture();
    set_status(&database, &job.id, DownloadStatus::Installed);
    let reservation = queue.reserve_processing(&job.id).unwrap();

    assert!(remove_entry(&queue, &database, &job.id).is_err());
    drop(reservation);
    remove_entry(&queue, &database, &job.id).unwrap();

    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn finished_cleanup_keeps_retryable_failures() {
    let (database, _queue, cancelled, directory) = downloaded_fixture();
    let mut ids = vec![cancelled.id.clone()];
    for _ in 0..2 {
        ids.push(
            queue_release(&database, "https://example.invalid/portal.zip", "1", false)
                .unwrap()
                .id,
        );
    }
    let installed = ids[1].clone();
    let failed = ids[2].clone();
    set_status(&database, &cancelled.id, DownloadStatus::Cancelled);
    set_status(&database, &installed, DownloadStatus::Installed);
    set_status(&database, &failed, DownloadStatus::Failed);

    let mut selected = finished_ids(&database).unwrap();
    selected.sort();
    let mut expected = vec![cancelled.id.clone(), installed.clone()];
    expected.sort();
    assert_eq!(selected, expected);
    for id in [cancelled.id.clone(), installed.clone()] {
        remove_entry(&_queue, &database, &id).unwrap();
    }

    assert_eq!(status_of(&database, &cancelled.id), None);
    assert_eq!(status_of(&database, &installed), None);
    assert_eq!(status_of(&database, &failed), Some(DownloadStatus::Failed));
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn refuses_to_remove_a_symlinked_stage_directory() {
    use std::os::unix::fs::symlink;

    let (database, queue, job, directory) = downloaded_fixture();
    set_status(&database, &job.id, DownloadStatus::Cancelled);
    let outside = directory.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.bin"), b"keep").unwrap();
    symlink(&outside, queue.path(&job.id, "stage").unwrap()).unwrap();

    let error = remove_entry(&queue, &database, &job.id).unwrap_err();
    assert!(error.contains("preserved for inspection"), "{error}");

    assert_eq!(fs::read(outside.join("keep.bin")).unwrap(), b"keep");
    assert_eq!(
        status_of(&database, &job.id),
        Some(DownloadStatus::Cancelled)
    );
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}
