use std::{fs, time::Duration};

use rusqlite::params;

use super::*;
use crate::{
    database::database_error,
    download_queue::{
        store::{change_status, list},
        test_support::*,
    },
    download_resolver::PlainHttp,
};

#[test]
fn stage_command_persists_verified_path_for_recovery() {
    let (database, queue, job, directory) = downloaded_fixture();
    let stage = stage_one(&queue, &database, &job.id).unwrap();
    assert_eq!(fs::read(stage.join("Game/data.bin")).unwrap(), b"hello");
    assert_eq!(list(&database).unwrap()[0].status, DownloadStatus::Staged);
    let stored: String = database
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
    assert_eq!(stored, stage.to_string_lossy());
    drop(database);
    let reopened = Database::open(&directory).unwrap();
    assert_eq!(list(&reopened).unwrap()[0].status, DownloadStatus::Staged);
    drop(reopened);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn staging_hash_failure_removes_archive_and_records_failure() {
    let (database, queue, job, directory) = downloaded_fixture();
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET sha256 = ?2 WHERE id = ?1",
                    params![job.id, "0".repeat(64)],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    assert!(
        stage_one(&queue, &database, &job.id)
            .unwrap_err()
            .contains("hash differs")
    );
    assert!(!queue.path(&job.id, "archive").unwrap().exists());
    assert!(!queue.path(&job.id, "stage").unwrap().exists());
    assert_eq!(list(&database).unwrap()[0].status, DownloadStatus::Failed);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn database_failure_removes_stage_and_restart_recovers() {
    let (database, queue, job, directory) = downloaded_fixture();
    database.with_connection(|connection| {
        connection.execute_batch("CREATE TRIGGER reject_staged BEFORE UPDATE ON downloads WHEN NEW.status = 'staged' BEGIN SELECT RAISE(FAIL, 'db failure'); END;").map_err(database_error)
    }).unwrap();
    assert!(
        stage_one(&queue, &database, &job.id)
            .unwrap_err()
            .contains("Could not save staged download")
    );
    assert!(!queue.path(&job.id, "stage").unwrap().exists());
    assert_eq!(list(&database).unwrap()[0].status, DownloadStatus::Staging);
    recover_staging(&queue, &database).unwrap();
    assert_eq!(
        list(&database).unwrap()[0].status,
        DownloadStatus::Downloaded
    );
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unverified_releases_without_hash_are_distinct_and_skip_verification() {
    let (database, directory) = database_with_source();
    let mut manifest = serde_json::to_value(
        crate::game_updates::sources(&database)
            .unwrap()
            .remove(0)
            .manifest,
    )
    .unwrap();
    let mut entry = manifest["verified"][0].clone();
    entry["download"].as_object_mut().unwrap().remove("sha256");
    let mut second = entry.clone();
    second["release"]["version"] = serde_json::json!("2");
    manifest["verified"] = serde_json::json!([]);
    manifest["unverified"] = serde_json::json!([entry, second]);
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE download_sources SET manifest = ?1",
                    [serde_json::to_vec(&manifest).unwrap()],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    *database.source_cache.lock().unwrap() = None;
    let url = "https://example.invalid/portal.zip";
    assert!(queue_release(&database, url, "1", false).is_err());
    let first = queue_release(&database, url, "1", true).unwrap();
    let second = queue_release(&database, url, "2", true).unwrap();
    assert_eq!(first.sha256, None);
    assert_eq!(first.release_version, "1");
    assert_eq!(second.release_version, "2");
    assert_ne!(first.id, second.id);
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    fs::write(
        queue.path(&first.id, "archive").unwrap(),
        archive_fixture().0,
    )
    .unwrap();
    set_status(&database, &first.id, DownloadStatus::Downloaded);
    stage_one(&queue, &database, &first.id).unwrap();
    assert_eq!(
        status(&database, &first.id).unwrap(),
        DownloadStatus::Staged
    );
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn migration_recovers_unverified_trust_for_existing_downloads() {
    let (database, _queue, job, directory) = downloaded_fixture();
    let mut manifest = serde_json::to_value(
        crate::game_updates::sources(&database)
            .unwrap()
            .remove(0)
            .manifest,
    )
    .unwrap();
    manifest["unverified"] = manifest["verified"].clone();
    manifest["verified"] = serde_json::json!([]);
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "INSERT INTO legio_source_cache (id, manifest, fetched_at) VALUES (1, ?1, 1)",
                    [serde_json::to_vec(&manifest).unwrap()],
                )
                .map_err(database_error)?;
            connection
                .execute_batch(
                    "ALTER TABLE downloads DROP COLUMN source_verified; PRAGMA user_version = 19;",
                )
                .map_err(database_error)
        })
        .unwrap();
    drop(database);
    let database = Database::open(&directory).unwrap();
    let verified: bool = database
        .with_connection(|connection| {
            connection
                .query_row(
                    "SELECT source_verified FROM downloads WHERE id = ?1",
                    [&job.id],
                    |row| row.get(0),
                )
                .map_err(database_error)
        })
        .unwrap();
    assert!(!verified);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

fn set_verification(database: &Database, enabled: bool) {
    database
        .save_settings(crate::database::Settings {
            verify_verified_downloads: enabled,
            ..crate::database::Settings::default()
        })
        .unwrap();
}

/// Starts the transfer of a job whose archive is already on disk, then marks it downloaded.
fn transfer(database: &Database, id: &str) -> PlainHttp {
    set_status(database, id, DownloadStatus::Queued);
    let policy = store::claim(database).unwrap().unwrap().plain_http;
    set_status(database, id, DownloadStatus::Downloaded);
    policy
}

/// Gives a verified job without any byte a hash that never matches its archive.
fn set_wrong_hash(database: &Database, id: &str) {
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET sha256 = ?1, downloaded_bytes = 0 WHERE id = ?2",
                    params![TEST_HASH, id],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn hash_requirement_survives_settings_changes_and_resume() {
    let (database, queue, job, directory) = downloaded_fixture();
    set_wrong_hash(&database, &job.id);
    set_verification(&database, true);
    assert_eq!(transfer(&database, &job.id), PlainHttp::Allowed);
    set_verification(&database, false);
    assert_eq!(transfer(&database, &job.id), PlainHttp::Allowed);
    assert!(stage_one(&queue, &database, &job.id).is_err());

    // Without any file left, a retry follows the current setting.
    store::restart_mirror_plan(&database, &job.id, true).unwrap();
    assert_eq!(transfer(&database, &job.id), PlainHttp::Refused);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn enabling_verification_during_a_transfer_checks_the_hash() {
    let (database, queue, job, directory) = downloaded_fixture();
    set_wrong_hash(&database, &job.id);
    set_verification(&database, false);
    assert_eq!(transfer(&database, &job.id), PlainHttp::Refused);
    set_verification(&database, true);
    assert!(stage_one(&queue, &database, &job.id).is_err());
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn bytes_without_a_recorded_policy_require_the_hash() {
    let (database, queue, job, directory) = downloaded_fixture();
    set_wrong_hash(&database, &job.id);
    set_verification(&database, false);
    database
        .with_connection(|connection| {
            connection
                .execute("UPDATE downloads SET downloaded_bytes = 1", [])
                .map_err(database_error)
        })
        .unwrap();
    assert_eq!(transfer(&database, &job.id), PlainHttp::Allowed);
    assert!(stage_one(&queue, &database, &job.id).is_err());
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn staging_hash_policy_respects_trust_and_the_global_setting() {
    // The stored hash never matches the archive, so staging succeeds only when verification is skipped.
    for (verified, enabled) in [(false, true), (false, false), (true, true), (true, false)] {
        let (database, queue, job, directory) = downloaded_fixture();
        database
            .save_settings(crate::database::Settings {
                verify_verified_downloads: enabled,
                ..crate::database::Settings::default()
            })
            .unwrap();
        database
            .with_connection(|connection| {
                connection
                    .execute(
                        "UPDATE downloads SET sha256 = ?1, source_verified = ?2, downloaded_bytes = 0 WHERE id = ?3",
                        params![TEST_HASH, verified, job.id],
                    )
                    .map_err(database_error)?;
                Ok(())
            })
            .unwrap();
        transfer(&database, &job.id);
        let skipped = verified && !enabled;
        assert_eq!(stage_one(&queue, &database, &job.id).is_ok(), skipped);
        assert_eq!(queue.path(&job.id, "archive").unwrap().exists(), skipped);
        assert_eq!(
            status(&database, &job.id).unwrap(),
            if skipped {
                DownloadStatus::Staged
            } else {
                DownloadStatus::Failed
            }
        );
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }
}

#[test]
fn plain_http_link_is_verified_when_checking_is_disabled() {
    // Only the alternative link is plain HTTP; the stored hash never matches the archive.
    let (database, queue, job, directory) = downloaded_fixture();
    database
        .save_settings(crate::database::Settings {
            verify_verified_downloads: false,
            ..crate::database::Settings::default()
        })
        .unwrap();
    let plan = crate::download_selection::MirrorPlan::new(
        vec![
            "https://example.invalid/portal.zip".to_owned(),
            "http://example.invalid/portal.zip".to_owned(),
        ],
        None,
    );
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET sha256 = ?1, source_verified = 1, mirror_plan = ?2, downloaded_bytes = 0 WHERE id = ?3",
                    params![TEST_HASH, plan.save().unwrap(), job.id],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(transfer(&database, &job.id), PlainHttp::Allowed);
    assert!(stage_one(&queue, &database, &job.id).is_err());
    assert_eq!(status(&database, &job.id).unwrap(), DownloadStatus::Failed);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn verified_download_still_requires_a_hash_when_checking_is_disabled() {
    let (database, queue, job, directory) = downloaded_fixture();
    database
        .save_settings(crate::database::Settings {
            verify_verified_downloads: false,
            ..crate::database::Settings::default()
        })
        .unwrap();
    database
        .with_connection(|connection| {
            connection
                .execute("UPDATE downloads SET sha256 = '' WHERE id = ?1", [&job.id])
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    assert!(
        stage_one(&queue, &database, &job.id)
            .unwrap_err()
            .contains("required")
    );
    assert_eq!(status(&database, &job.id).unwrap(), DownloadStatus::Failed);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn inaccessible_staging_storage_is_a_retryable_job_failure() {
    let (database, queue, job, directory) = downloaded_fixture();
    database
        .with_connection(|c| {
            c.execute(
                "UPDATE downloads SET status='staging' WHERE id=?1",
                [&job.id],
            )
            .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let blocked = directory.join("unavailable-storage");
    fs::write(&blocked, b"not a directory").unwrap();
    queue.set_storage_root(&blocked).unwrap();
    recover_staging(&queue, &database).unwrap();
    assert_eq!(status(&database, &job.id).unwrap(), DownloadStatus::Failed);
    queue.set_storage_root(&directory).unwrap();
    change_status(
        &database,
        &job.id,
        &[DownloadStatus::Failed],
        DownloadStatus::Downloaded,
    )
    .unwrap();
    stage_one(&queue, &database, &job.id).unwrap();
    assert_eq!(status(&database, &job.id).unwrap(), DownloadStatus::Staged);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn automatic_staging_waits_for_the_previous_extraction() {
    let (database, _queue, job, directory) = downloaded_fixture();
    let app = test_app(&directory);
    let queue = app.state::<DownloadQueueState>();
    let staging = queue.staging.lock().await;

    spawn_staging(app.handle(), &job.id);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        status(&database, &job.id).unwrap(),
        DownloadStatus::Downloaded
    );

    drop(staging);
    wait_for_status(&database, &job.id, DownloadStatus::Staged);
    assert_eq!(
        fs::read(queue.path(&job.id, "stage").unwrap().join("Game/data.bin")).unwrap(),
        b"hello"
    );
    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}

#[tokio::test]
async fn idle_staging_does_not_wake_the_policy() {
    let (database, _queue, job, directory) = downloaded_fixture();
    let app = test_app(&directory);
    let queue = app.state::<DownloadQueueState>();
    let changes = queue.policy_changes.subscribe();
    let settle = || async {
        while !queue.processing.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };

    // Nothing to stage, as when extraction is deferred.
    set_status(&database, &job.id, DownloadStatus::Queued);
    spawn_staging(app.handle(), &job.id);
    settle().await;
    assert!(!changes.has_changed().unwrap());

    set_status(&database, &job.id, DownloadStatus::Downloaded);
    spawn_staging(app.handle(), &job.id);
    settle().await;
    assert_eq!(status(&database, &job.id).unwrap(), DownloadStatus::Staged);
    assert!(changes.has_changed().unwrap());
    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}
