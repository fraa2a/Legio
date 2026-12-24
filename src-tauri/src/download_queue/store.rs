//! Owns the `downloads` table: every status transition and every query that
//! decides whether jobs are still pending goes through this module.

use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use super::{
    DownloadActions, DownloadJob, PartProgress, Transfer,
    status::{
        ACTIVE, DownloadStatus, FINISHED, IN_PROGRESS, INSTALL_PHASE, PauseReason, TRANSFER_PHASE,
        sql_list,
    },
};
use crate::{
    database::{Database, database_error, now_seconds},
    download_resolver::PlainHttp,
    download_selection::MirrorPlan,
};

fn parse_id(id: &str) -> Result<String, String> {
    Ok(Uuid::parse_str(id)
        .map_err(|_| "Download ID is invalid".to_owned())?
        .to_string())
}

fn ids(
    connection: &Connection,
    query: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<String>, String> {
    let mut statement = connection.prepare(query).map_err(database_error)?;
    statement
        .query_map(values, |row| row.get(0))
        .map_err(database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(database_error)
}

fn job_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadJob> {
    let hash: String = row.get(10)?;
    let updated_at: i64 = row.get(12)?;
    let app_id: i64 = row.get(1)?;
    let size: i64 = row.get(4)?;
    let downloaded: i64 = row.get(5)?;
    let speed: i64 = row.get(6)?;
    let eta: Option<i64> = row.get(7)?;
    let plan: Option<String> = row.get(18)?;
    let downloaded_bytes = u64::try_from(downloaded)
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(5, downloaded))?;
    let status: DownloadStatus = row.get(8)?;
    let error: Option<String> = row.get(9)?;
    // An unreadable plan fails the transfer with its own error; the list still shows the job.
    let parts = plan
        .and_then(|plan| MirrorPlan::load(&plan).ok())
        .and_then(|plan| plan.parts)
        .map(|layout| PartProgress {
            current: layout.current(downloaded_bytes),
            total: layout.parts.len(),
        });
    Ok(DownloadJob {
        id: row.get(0)?,
        steam_app_id: u32::try_from(app_id)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(1, app_id))?,
        name: row.get(2)?,
        release_version: row.get(3)?,
        sha256: (!hash.is_empty()).then_some(hash),
        url: row.get(11)?,
        size_bytes: u64::try_from(size)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(4, size))?,
        downloaded_bytes,
        speed_bps: u64::try_from(speed)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(6, speed))?,
        eta_seconds: eta
            .map(|value| {
                u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(7, value))
            })
            .transpose()?,
        // Rows cannot see staging tasks or runtime attempt ids; `list_downloads` adds them.
        attempt_id: 0,
        actions: DownloadActions::new(status, error.is_some(), row.get(19)?),
        status,
        error,
        updated_at,
        target_game_id: row.get(13)?,
        pause_reason: row.get(14)?,
        automatic_update: row.get(15)?,
        source_id: row.get(16)?,
        source_entry_id: row.get(17)?,
        parts,
    })
}

pub(super) fn list(database: &Database) -> Result<Vec<DownloadJob>, String> {
    database.with_connection(|connection| {
        let mut statement = connection
            .prepare(
                "SELECT id, steam_app_id, name, release_version, size_bytes, downloaded_bytes,
                    speed_bps, eta_seconds, status, error, sha256, url, updated_at, target_game_id, pause_reason, automatic_update, source_id, source_entry_id, mirror_plan,
                    EXISTS(SELECT 1 FROM game_update_journals WHERE job_id = downloads.id)
                 FROM downloads ORDER BY queue_position, created_at, id",
            )
            .map_err(database_error)?;
        statement
            .query_map([], job_from_row)
            .map_err(database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)
    })
}

/// A row for a new queued job.
pub(super) struct NewRow<'a> {
    pub id: &'a str,
    pub app_id: u32,
    pub name: &'a str,
    pub release_version: &'a str,
    pub url: &'a str,
    pub sha256: &'a str,
    pub size: i64,
    pub created: i64,
    pub source_verified: bool,
    pub source_id: &'a str,
    pub source_entry_id: Option<&'a str>,
    pub update: Option<super::UpdateTarget<'a>>,
    pub mirror_plan: Option<String>,
    pub published_size: Option<i64>,
    pub library_id: Option<&'a str>,
}

pub(super) fn insert(database: &Database, row: &NewRow<'_>) -> Result<(), String> {
    database.with_connection(|connection| {
        // Checked under the same lock as the insert so a concurrent library removal cannot slip in.
        if let Some(library) = row.library_id {
            let registered: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM game_libraries WHERE id = ?1)",
                    [library],
                    |result| result.get(0),
                )
                .map_err(database_error)?;
            if !registered {
                return Err(crate::game_library::UNAVAILABLE_LIBRARY.to_owned());
            }
        }
        let transaction = connection.unchecked_transaction().map_err(database_error)?;
        if let Some(target) = row.update
            && let Some(old) = target.replaces
        {
            // Release the unique active-update slot only if the failed job is unchanged.
            let changed = transaction.execute(
                "UPDATE downloads SET status = ?1 WHERE id = ?2 AND target_game_id = ?3
                 AND release_version <> ?4 AND (status = ?5 OR (status IN (?6, ?7) AND error IS NOT NULL))
                 AND NOT EXISTS (SELECT 1 FROM game_update_journals WHERE job_id = ?2)",
                params![DownloadStatus::Cancelled, old, target.game_id, row.release_version,
                    DownloadStatus::Failed, DownloadStatus::Downloaded, DownloadStatus::Staged],
            ).map_err(database_error)?;
            if changed != 1 {
                return Err("Update changed before replacement".into());
            }
        }
        transaction
            .execute(
                "INSERT INTO downloads (id, steam_app_id, name, release_version, url, sha256,
             size_bytes, status, created_at, updated_at, source_verified, queue_position, source_id, source_entry_id, target_game_id, automatic_update, mirror_plan, published_size_bytes, library_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?9, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                params![
                    row.id,
                    row.app_id,
                    row.name,
                    row.release_version,
                    row.url,
                    row.sha256,
                    row.size,
                    DownloadStatus::Queued,
                    row.created,
                    row.source_verified,
                    row.source_id,
                    row.source_entry_id,
                    row.update.map(|target| target.game_id),
                    row.update.is_some_and(|target| target.automatic),
                    row.mirror_plan,
                    row.published_size,
                    row.library_id
                ],
            )
            .map_err(database_error)?;
        transaction.commit().map_err(database_error)
    })
}

pub(super) fn status(database: &Database, id: &str) -> Result<DownloadStatus, String> {
    find_status(database, id)?.ok_or_else(|| "Download was not found".to_owned())
}

pub(super) fn find_status(database: &Database, id: &str) -> Result<Option<DownloadStatus>, String> {
    database.with_connection(|connection| {
        connection
            .query_row("SELECT status FROM downloads WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()
            .map_err(database_error)
    })
}

pub(super) fn removal_state(
    database: &Database,
    id: &str,
) -> Result<Option<(DownloadStatus, bool, bool)>, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                "SELECT status, error IS NOT NULL, EXISTS(SELECT 1 FROM game_update_journals WHERE job_id = ?1)
                 FROM downloads WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(database_error)
    })
}

pub(super) fn has_status(database: &Database, status: DownloadStatus) -> Result<bool, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM downloads WHERE status = ?1)",
                [status],
                |row| row.get(0),
            )
            .map_err(database_error)
    })
}

pub(crate) fn ids_with_status(
    database: &Database,
    status: DownloadStatus,
) -> Result<Vec<String>, String> {
    database.with_connection(|connection| {
        ids(
            connection,
            "SELECT id FROM downloads WHERE status = ?1 ORDER BY queue_position, created_at, id",
            [status],
        )
    })
}

/// Moves `id` from one of `from` to `to`, applying `assignments` (a fixed
/// `, column = value` fragment) in the same UPDATE, and returns the previous status.
fn transition(
    database: &Database,
    id: &str,
    from: &[DownloadStatus],
    to: DownloadStatus,
    assignments: &'static str,
) -> Result<DownloadStatus, String> {
    let id = parse_id(id)?;
    let updated = now_seconds()?;
    database.with_connection(|connection| {
        let status: Option<DownloadStatus> = connection
            .query_row("SELECT status FROM downloads WHERE id = ?1", [&id], |row| {
                row.get(0)
            })
            .optional()
            .map_err(database_error)?;
        let Some(status) = status else {
            return Err("Download was not found".to_owned());
        };
        if !from.contains(&status) {
            return Err(format!("Cannot {to} a {status} download"));
        }
        connection
            .execute(
                &format!("UPDATE downloads SET status = ?2, error = NULL, speed_bps = 0, eta_seconds = NULL, updated_at = ?3{assignments} WHERE id = ?1 AND status = ?4"),
                params![id, to, updated, status],
            )
            .map_err(database_error)?;
        Ok(status)
    })
}

/// Moves `id` from one of `from` to `to` and returns the previous status.
pub(super) fn change_status(
    database: &Database,
    id: &str,
    from: &[DownloadStatus],
    to: DownloadStatus,
) -> Result<DownloadStatus, String> {
    transition(database, id, from, to, "")
}

/// A user pause clears any policy hold so the job stays paused until resumed.
pub(super) fn pause_manual(
    database: &Database,
    id: &str,
    from: &[DownloadStatus],
) -> Result<DownloadStatus, String> {
    transition(
        database,
        id,
        from,
        DownloadStatus::Paused,
        ", pause_reason = NULL, interrupted_by_game = 0",
    )
}

/// A user resume overrides the playing policy and turns an automatic update into a manual one.
pub(super) fn resume_manual(
    database: &Database,
    id: &str,
    from: &[DownloadStatus],
) -> Result<DownloadStatus, String> {
    transition(
        database,
        id,
        from,
        DownloadStatus::Queued,
        ", manual_override = 1, automatic_update = 0, pause_reason = NULL",
    )
}

/// Starts the next queued job. The hash requirement its requests rely on is saved with the job:
/// once set it outlives pauses and settings changes, until no transferred byte is left.
pub(super) fn claim(database: &Database) -> Result<Option<Transfer>, String> {
    // Read first: the settings use the same connection.
    let verification = database.settings()?.verify_verified_downloads;
    database.with_connection(|connection| {
        type Row = (
            String,
            String,
            i64,
            Option<String>,
            String,
            bool,
            Option<String>,
            bool,
        );
        let row: Option<Row> = connection
            .query_row(
                // Bytes without a recorded policy may have come over plain HTTP.
                "SELECT id, url, size_bytes, etag, sha256, source_verified, mirror_plan,
                    COALESCE(hash_required, downloaded_bytes > 0)
                 FROM downloads WHERE status = ?1 ORDER BY queue_position, created_at, id LIMIT 1",
                [DownloadStatus::Queued],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                },
            )
            .optional()
            .map_err(database_error)?;
        let Some((id, url, size, etag, hash, verified, plan, already_required)) = row else {
            return Ok(None);
        };
        let hash_required = !hash.is_empty()
            && (already_required
                || verification
                || !verified
                || has_plain_http_link(&url, plan.as_deref()));
        let plain_http = if hash_required {
            PlainHttp::Allowed
        } else {
            PlainHttp::Refused
        };
        connection
            .execute(
                "UPDATE downloads SET status = ?2, updated_at = ?3, hash_required = ?5 WHERE id = ?1 AND status = ?4",
                params![id, DownloadStatus::Downloading, now_seconds()?, DownloadStatus::Queued, hash_required],
            )
            .map_err(database_error)?;
        Ok(Some(Transfer {
            id,
            url,
            size: u64::try_from(size).map_err(|_| "Invalid stored download size".to_owned())?,
            etag,
            plain_http,
        }))
    })
}

/// Ends a transfer that is still running; a job paused or cancelled meanwhile keeps its status.
pub(super) fn finish(
    database: &Database,
    id: &str,
    to: DownloadStatus,
    error: Option<String>,
) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET status = ?2, error = ?3, speed_bps = 0, eta_seconds = NULL,
             updated_at = ?4 WHERE id = ?1 AND status = ?5",
                params![id, to, error, now_seconds()?, DownloadStatus::Downloading],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

/// Requeues transfers interrupted by the previous run.
pub(super) fn recover(database: &Database) -> Result<usize, String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET status = ?1, speed_bps = 0, eta_seconds = NULL WHERE status = ?2",
                params![DownloadStatus::Queued, DownloadStatus::Downloading],
            )
            .map_err(database_error)
    })
}

/// Requeues every job waiting for connectivity. Returns whether any was waiting.
pub(super) fn wake_waiting(database: &Database) -> Result<bool, String> {
    database.with_connection(|connection| {
        let count = connection
            .execute(
                "UPDATE downloads SET status = ?2, error = NULL, updated_at = ?1 WHERE status = ?3",
                params![
                    now_seconds()?,
                    DownloadStatus::Queued,
                    DownloadStatus::Waiting
                ],
            )
            .map_err(database_error)?;
        Ok(count > 0)
    })
}

pub(super) fn update_progress(
    database: &Database,
    id: &str,
    bytes: u64,
    speed: u64,
    remaining: Option<u64>,
    etag: Option<&str>,
) -> Result<(), String> {
    let bytes =
        i64::try_from(bytes).map_err(|_| "Download exceeds local storage limits".to_owned())?;
    let speed = i64::try_from(speed).unwrap_or(i64::MAX);
    let remaining = remaining.and_then(|value| i64::try_from(value).ok());
    database.with_quiet_downloads_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET downloaded_bytes = ?2, speed_bps = ?3, eta_seconds = ?4,
             etag = ?5, updated_at = ?6 WHERE id = ?1 AND status = ?7",
                params![
                    id,
                    bytes,
                    speed,
                    remaining,
                    etag,
                    now_seconds()?,
                    DownloadStatus::Downloading
                ],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

pub(super) fn mirror_plan(database: &Database, id: &str) -> Result<Option<String>, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                "SELECT mirror_plan FROM downloads WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .map_err(database_error)
    })
}

/// Saves the mirror plan of a running transfer. `reset` also switches it to
/// the plan's current link and discards the progress made on the previous one.
/// Returns false when the job is no longer downloading.
pub(super) fn save_mirror_state(
    database: &Database,
    job: &Transfer,
    plan: &str,
    reset: bool,
) -> Result<bool, String> {
    database.with_connection(|connection| {
        let changed = if reset {
            let size = i64::try_from(job.size).map_err(|_| "Download exceeds local storage limits")?;
            connection
                .execute(
                    "UPDATE downloads SET url = ?2, size_bytes = ?3, downloaded_bytes = 0, speed_bps = 0, eta_seconds = NULL, etag = NULL, mirror_plan = ?4 WHERE id = ?1 AND status = ?5",
                    params![job.id, job.url, size, plan, DownloadStatus::Downloading],
                )
                .map_err(database_error)?
        } else {
            connection
                .execute(
                    "UPDATE downloads SET mirror_plan = ?2 WHERE id = ?1 AND status = ?3",
                    params![job.id, plan, DownloadStatus::Downloading],
                )
                .map_err(database_error)?
        };
        Ok(changed > 0)
    })
}

/// Starts every link of a failed job's mirror plan again. `reset` is for a job without any
/// file left, whose next transfer decides again whether the hash is required.
pub(super) fn restart_mirror_plan(
    database: &Database,
    id: &str,
    reset: bool,
) -> Result<(), String> {
    database.with_connection(|connection| {
        let stored: Option<String> = connection
            .query_row(
                "SELECT mirror_plan FROM downloads WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .map_err(database_error)?;
        let mut plan = stored.as_deref().map(MirrorPlan::load).transpose()?;
        if let Some(plan) = &mut plan {
            plan.restart();
            if reset {
                plan.parts = None;
            }
        }
        connection
            .execute(
                "UPDATE downloads SET mirror_plan = ?2,
             downloaded_bytes = CASE WHEN ?3 THEN 0 ELSE downloaded_bytes END,
             hash_required = CASE WHEN ?3 THEN NULL ELSE hash_required END,
             etag = CASE WHEN ?3 THEN NULL ELSE etag END WHERE id = ?1",
                params![id, plan.as_ref().map(MirrorPlan::save).transpose()?, reset],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

pub(super) fn published_size(database: &Database, id: &str) -> Result<Option<i64>, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                "SELECT published_size_bytes FROM downloads WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .map_err(database_error)
    })
}

pub(super) fn set_size(database: &Database, id: &str, size: i64) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET size_bytes = ?2 WHERE id = ?1",
                params![id, size],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

pub(super) fn clear_error(database: &Database, id: &str) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute("UPDATE downloads SET error = NULL WHERE id = ?1", [id])
            .map_err(database_error)?;
        Ok(())
    })
}

/// Records an error without changing the status.
pub(crate) fn set_error(database: &Database, id: &str, error: &str) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET error = ?2 WHERE id = ?1",
                params![id, error],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

/// Records an error only while the job is still in `status`.
pub(crate) fn set_error_in(
    database: &Database,
    id: &str,
    status: DownloadStatus,
    error: &str,
) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET error = ?2, updated_at = ?3 WHERE id = ?1 AND status = ?4",
                params![id, error, now_seconds()?, status],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

pub(crate) fn clear_error_in(
    database: &Database,
    id: &str,
    status: DownloadStatus,
) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET error = NULL WHERE id = ?1 AND status = ?2",
                params![id, status],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

/// Downloaded jobs, and staged jobs whose installation is pending, without an error.
pub(super) fn installable_ids(database: &Database) -> Result<Vec<String>, String> {
    database.with_connection(|connection| {
        ids(
            connection,
            "SELECT id FROM downloads WHERE status IN (?1, ?2) AND error IS NULL ORDER BY queue_position, created_at, id",
            [DownloadStatus::Downloaded, DownloadStatus::Staged],
        )
    })
}

/// Whether the job's link or any link of its plan is not HTTPS. An unreadable plan counts as plain HTTP.
fn has_plain_http_link(url: &str, plan: Option<&str>) -> bool {
    let is_plain = |uri: &str| !reqwest::Url::parse(uri).is_ok_and(|uri| uri.scheme() == "https");
    is_plain(url)
        || plan.is_some_and(|plan| {
            MirrorPlan::load(plan)
                .ok()
                .is_none_or(|plan| plan.uris.iter().any(|uri| is_plain(uri)))
        })
}

/// Moves a downloaded job to staging and returns its hash, whether its source is verified
/// and whether its transfer requires checking that hash.
pub(super) fn mark_staging(database: &Database, id: &str) -> Result<(String, bool, bool), String> {
    database.with_connection(|connection| {
        let row: Option<(String, DownloadStatus, bool, bool)> = connection
            .query_row(
                // Without a recorded policy the bytes may have come over plain HTTP.
                "SELECT sha256, status, source_verified, COALESCE(hash_required, 1) FROM downloads WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(database_error)?;
        let Some((hash, status, verified, hash_required)) = row else {
            return Err("Download was not found".into());
        };
        if status != DownloadStatus::Downloaded {
            return Err(format!("Cannot stage a {status} download"));
        }
        connection
            .execute(
                "UPDATE downloads SET status = ?2, error = NULL, updated_at = ?3 WHERE id = ?1 AND status = ?4",
                params![id, DownloadStatus::Staging, now_seconds()?, DownloadStatus::Downloaded],
            )
            .map_err(database_error)?;
        Ok((hash, verified, hash_required))
    })
}

pub(super) fn mark_staged(database: &Database, id: &str, stage: &str) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET status = ?2, staged_path = ?3, updated_at = ?4 WHERE id = ?1 AND status = ?5",
                params![id, DownloadStatus::Staged, stage, now_seconds()?, DownloadStatus::Staging],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

/// Ends staging with `next`: failed on an error, or back to downloaded or
/// queued when a restart interrupted it.
pub(super) fn end_staging(
    database: &Database,
    id: &str,
    next: DownloadStatus,
    error: Option<&str>,
) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET status = ?2, error = ?3, staged_path = NULL, updated_at = ?4 WHERE id = ?1 AND status = ?5",
                params![id, next, error, now_seconds()?, DownloadStatus::Staging],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

/// Records an automatic installation failure; a job still staging fails, others keep their status.
pub(super) fn record_install_failure(
    database: &Database,
    id: &str,
    error: &str,
) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET error = ?2, status = CASE WHEN status = ?3 THEN ?4 ELSE status END WHERE id = ?1",
                params![id, error, DownloadStatus::Staging, DownloadStatus::Failed],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

pub(super) fn installed_name(database: &Database, id: &str) -> Result<Option<String>, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                "SELECT name FROM downloads WHERE id = ?1 AND status = ?2",
                params![id, DownloadStatus::Installed],
                |row| row.get(0),
            )
            .optional()
            .map_err(database_error)
    })
}

/// True while any job can still progress or finish installing. Failed jobs,
/// extraction or installation errors and disabled automatic updates are left
/// for the user and do not count.
pub(super) fn has_unfinished_work(database: &Database) -> Result<bool, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM downloads WHERE status IN ({}) OR (status = ?1 AND pause_reason IS NOT ?2) OR (status IN ({}) AND error IS NULL))",
                    sql_list(&ACTIVE),
                    sql_list(&INSTALL_PHASE)
                ),
                params![DownloadStatus::Paused, PauseReason::AutomaticDisabled],
                |row| row.get(0),
            )
            .map_err(database_error)
    })
}

/// Whether any job is neither failed nor done, including jobs held by the game policy.
pub(crate) fn has_jobs_in_progress(database: &Database) -> Result<bool, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM downloads WHERE status IN ({}))",
                    sql_list(&IN_PROGRESS)
                ),
                [],
                |row| row.get(0),
            )
            .map_err(database_error)
    })
}

/// A job that still reserves disk space: its status, size, downloaded bytes and library.
pub(crate) struct Reservation {
    pub status: DownloadStatus,
    pub size: i64,
    pub downloaded: i64,
    pub library: Option<String>,
}

pub(crate) fn reserving_jobs(database: &Database) -> Result<Vec<Reservation>, String> {
    database.with_connection(|connection| {
        let mut statement = connection
            .prepare(&format!(
                "SELECT status, size_bytes, downloaded_bytes, library_id FROM downloads WHERE status IN ({})",
                sql_list(&IN_PROGRESS)
            ))
            .map_err(database_error)?;
        statement
            .query_map([], |row| {
                Ok(Reservation {
                    status: row.get(0)?,
                    size: row.get(1)?,
                    downloaded: row.get(2)?,
                    library: row.get(3)?,
                })
            })
            .map_err(database_error)?
            .collect::<Result<_, _>>()
            .map_err(database_error)
    })
}

/// Whether any download or update can still change the game's files. Failed
/// jobs count because a retry would write into the game.
pub(crate) fn blocks_game_change(connection: &Connection, game_id: &str) -> Result<bool, String> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM downloads WHERE (id = ?1 OR target_game_id = ?1) AND status NOT IN (?2, ?3))",
            params![game_id, DownloadStatus::Installed, DownloadStatus::Cancelled],
            |row| row.get(0),
        )
        .map_err(database_error)
}

/// Whether an unfinished update targets the game while its Steam identity changes to `steam_app_id`.
pub(crate) fn blocks_steam_identity_change(
    connection: &Connection,
    game_id: &str,
    steam_app_id: Option<u32>,
) -> Result<bool, String> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM downloads d JOIN games g ON g.id = d.target_game_id WHERE g.id = ?1 AND g.steam_app_id IS NOT ?2 AND d.status NOT IN (?3, ?4))",
            params![game_id, steam_app_id, DownloadStatus::Installed, DownloadStatus::Cancelled],
            |row| row.get(0),
        )
        .map_err(database_error)
}

/// Whether a job still installs into the library. Unlike `blocks_game_change`,
/// failed jobs do not count: removal moves their retry to the default library.
pub(crate) fn blocks_library_removal(
    connection: &Connection,
    library_id: &str,
) -> Result<bool, String> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM downloads WHERE library_id = ?1 AND status NOT IN (?2, ?3, ?4))",
            params![
                library_id,
                DownloadStatus::Installed,
                DownloadStatus::Cancelled,
                DownloadStatus::Failed
            ],
            |row| row.get(0),
        )
        .map_err(database_error)
}

/// Whether a job still uses the download directory, including installed jobs
/// whose staged files were not cleaned up yet.
pub(crate) fn blocks_storage_move(connection: &Connection) -> Result<bool, String> {
    connection
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM downloads WHERE status NOT IN ({}) OR (status = ?1 AND staged_path IS NOT NULL))",
                sql_list(&FINISHED)
            ),
            [DownloadStatus::Installed],
            |row| row.get(0),
        )
        .map_err(database_error)
}

/// The unfinished update job of a game, failed ones included.
pub(crate) fn open_update(database: &Database, game_id: &str) -> Result<Option<String>, String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                "SELECT id FROM downloads WHERE target_game_id = ?1 AND status NOT IN (?2, ?3) LIMIT 1",
                params![game_id, DownloadStatus::Installed, DownloadStatus::Cancelled],
                |row| row.get(0),
            )
            .optional()
            .map_err(database_error)
    })
}

pub(crate) fn can_replace_update(
    database: &Database,
    queue: &super::DownloadQueueState,
    id: &str,
    version: &str,
) -> Result<bool, String> {
    let (status, has_error, eligible): (DownloadStatus, bool, bool) =
        database.with_connection(|connection| {
            connection
                .query_row(
                    "SELECT status, error IS NOT NULL, release_version <> ?2
                     AND NOT EXISTS (SELECT 1 FROM game_update_journals WHERE job_id = ?1)
                     FROM downloads WHERE id = ?1",
                    params![id, version],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(database_error)
        })?;
    let failed = status == DownloadStatus::Failed
        || (has_error && matches!(status, DownloadStatus::Downloaded | DownloadStatus::Staged));
    let processing = queue.is_processing(id)?;
    Ok(eligible && failed && super::is_removable(status, has_error, processing))
}

/// Whether any job can be paused, and whether any was paused by the user.
pub(crate) fn pause_overview(database: &Database) -> Result<(bool, bool), String> {
    database.with_connection(|connection| {
        connection
            .query_row(
                &format!(
                    "SELECT COALESCE(MAX(status IN ({})), 0),
                    COALESCE(MAX(status = ?1 AND pause_reason IS NULL), 0)
                 FROM downloads",
                    sql_list(&ACTIVE)
                ),
                [DownloadStatus::Paused],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(database_error)
    })
}

pub(super) fn active_ids(database: &Database) -> Result<Vec<String>, String> {
    database.with_connection(|connection| {
        ids(
            connection,
            &format!(
                "SELECT id FROM downloads WHERE status IN ({}) ORDER BY queue_position, created_at, id",
                sql_list(&ACTIVE)
            ),
            [],
        )
    })
}

pub(super) fn user_paused_ids(database: &Database) -> Result<Vec<String>, String> {
    database.with_connection(|connection| {
        ids(
            connection,
            "SELECT id FROM downloads WHERE status = ?1 AND pause_reason IS NULL ORDER BY queue_position, created_at, id",
            [DownloadStatus::Paused],
        )
    })
}

pub(super) fn finished_ids(database: &Database) -> Result<Vec<String>, String> {
    database.with_connection(|connection| {
        ids(
            connection,
            &format!(
                "SELECT id FROM downloads WHERE status IN ({}) ORDER BY queue_position, created_at, id",
                sql_list(&FINISHED)
            ),
            [],
        )
    })
}

/// Deletes the entry. An installed game keeps the folder it was installed to.
pub(super) fn delete(database: &Database, id: &str) -> Result<(), String> {
    database.with_connection(|connection| {
        let transaction = connection.unchecked_transaction().map_err(database_error)?;
        transaction
            .execute(
                "UPDATE games SET installation_root = COALESCE(installation_root, (SELECT final_path FROM downloads WHERE id = ?1 AND status = ?2)) WHERE id = ?1",
                params![id, DownloadStatus::Installed],
            )
            .map_err(database_error)?;
        transaction
            .execute("DELETE FROM downloads WHERE id = ?1", [id])
            .map_err(database_error)?;
        transaction.commit().map_err(database_error)
    })
}

/// Rewrites the queue order; every listed job must be in one of `allowed`.
pub(super) fn reorder(
    database: &Database,
    requested: &[String],
    allowed: &[DownloadStatus],
) -> Result<(), String> {
    database.with_connection(|connection| {
        let transaction = connection.unchecked_transaction().map_err(database_error)?;
        for id in requested {
            let status: Option<DownloadStatus> = transaction
                .query_row("SELECT status FROM downloads WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(database_error)?;
            let Some(status) = status else {
                return Err("Download was not found".to_owned());
            };
            if !allowed.contains(&status) {
                return Err(format!("Cannot reorder a {status} download"));
            }
        }
        // Only replace the requested slots, including when old positions tie.
        let mut order = ids(
            &transaction,
            "SELECT id FROM downloads ORDER BY queue_position, created_at, id",
            [],
        )?;
        let mut replacements = requested.iter();
        for id in &mut order {
            if requested.contains(id)
                && let Some(next) = replacements.next()
            {
                id.clone_from(next);
            }
        }
        for (index, id) in order.iter().enumerate() {
            let position =
                i64::try_from(index).map_err(|_| "The queue is too long to reorder".to_owned())?;
            transaction
                .execute(
                    "UPDATE downloads SET queue_position = ?2 WHERE id = ?1",
                    params![id, position],
                )
                .map_err(database_error)?;
        }
        transaction.commit().map_err(database_error)
    })
}

/// A job the game policy may hold or release.
pub(crate) struct PolicyRow {
    pub id: String,
    pub target: Option<String>,
    pub status: DownloadStatus,
    pub pause_reason: Option<PauseReason>,
    pub manual: bool,
    pub automatic: bool,
    pub interrupted: bool,
}

pub(crate) fn policy_jobs(database: &Database) -> Result<Vec<PolicyRow>, String> {
    database.with_connection(|connection| {
        let mut query = connection
            .prepare(&format!(
                "SELECT id, target_game_id, status, pause_reason, manual_override, automatic_update, interrupted_by_game FROM downloads WHERE status IN ({}) ORDER BY queue_position, created_at, id",
                sql_list(&TRANSFER_PHASE)
            ))
            .map_err(database_error)?;
        query
            .query_map([], |row| {
                Ok(PolicyRow {
                    id: row.get(0)?,
                    target: row.get(1)?,
                    status: row.get(2)?,
                    pause_reason: row.get(3)?,
                    manual: row.get(4)?,
                    automatic: row.get(5)?,
                    interrupted: row.get(6)?,
                })
            })
            .map_err(database_error)?
            .collect::<Result<_, _>>()
            .map_err(database_error)
    })
}

/// How the game policy moves one job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PolicyTransition {
    /// The update target cannot be checked.
    Fail { id: String, error: String },
    /// Pauses the job. `interrupted` remembers that a running game stopped it,
    /// so it regains its queue position once released.
    Hold {
        id: String,
        reason: PauseReason,
        interrupted: bool,
    },
    /// Turns a game hold into a user pause: the job stays paused but no longer waits for the game.
    ClearHold { id: String },
    /// Requeues a held job. `promote` moves it to the front of the queue.
    Release { id: String, promote: bool },
    /// Stops a running transfer so a promoted job can start first.
    Yield { id: String },
}

/// Applies the policy's transitions in one transaction. Each only applies
/// while the job is still in a status the policy manages.
pub(crate) fn apply_policy(
    database: &Database,
    transitions: &[PolicyTransition],
) -> Result<(), String> {
    if transitions.is_empty() {
        return Ok(());
    }
    let managed = sql_list(&TRANSFER_PHASE);
    database.with_connection(|connection| {
        let transaction = connection.unchecked_transaction().map_err(database_error)?;
        for transition in transitions {
            let result = match transition {
                PolicyTransition::Fail { id, error } => transaction.execute(
                    &format!("UPDATE downloads SET status = ?2, error = ?3, pause_reason = NULL, speed_bps = 0, eta_seconds = NULL WHERE id = ?1 AND status IN ({managed})"),
                    params![id, DownloadStatus::Failed, error],
                ),
                PolicyTransition::Hold { id, reason, interrupted } => transaction.execute(
                    &format!("UPDATE downloads SET status = ?2, pause_reason = ?3, speed_bps = 0, eta_seconds = NULL, interrupted_by_game = interrupted_by_game OR ?4 WHERE id = ?1 AND status IN ({managed})"),
                    params![id, DownloadStatus::Paused, reason, interrupted],
                ),
                PolicyTransition::ClearHold { id } => transaction.execute(
                    "UPDATE downloads SET pause_reason = NULL WHERE id = ?1 AND status = ?2",
                    params![id, DownloadStatus::Paused],
                ),
                PolicyTransition::Release { id, promote } => {
                    transaction
                        .execute(
                            &format!("UPDATE downloads SET status = ?2, pause_reason = NULL, error = NULL WHERE id = ?1 AND status IN ({managed})"),
                            params![id, DownloadStatus::Queued],
                        )
                        .map_err(database_error)?;
                    if *promote {
                        transaction.execute(
                            "UPDATE downloads SET queue_position = (SELECT COALESCE(MIN(queue_position), 0) - 1 FROM downloads), interrupted_by_game = 0 WHERE id = ?1",
                            [id],
                        )
                    } else {
                        Ok(0)
                    }
                }
                PolicyTransition::Yield { id } => transaction.execute(
                    "UPDATE downloads SET status = ?2, speed_bps = 0, eta_seconds = NULL WHERE id = ?1 AND status = ?3",
                    params![id, DownloadStatus::Queued, DownloadStatus::Downloading],
                ),
            };
            result.map_err(database_error)?;
        }
        transaction.commit().map_err(database_error)
    })
}

/// Holds every transfer of the game's updates while it launches and returns their ids.
pub(crate) fn hold_for_launch(database: &Database, game_id: &str) -> Result<Vec<String>, String> {
    database.with_connection(|connection| {
        let held = ids(
            connection,
            &format!(
                "SELECT id FROM downloads WHERE target_game_id = ?1 AND status IN ({})",
                sql_list(&TRANSFER_PHASE)
            ),
            [game_id],
        )?;
        connection
            .execute(
                &format!(
                    "UPDATE downloads SET status = ?2, pause_reason = ?3, interrupted_by_game = interrupted_by_game OR (status != ?2 OR pause_reason IS NOT NULL), speed_bps = 0, eta_seconds = NULL WHERE target_game_id = ?1 AND status IN ({})",
                    sql_list(&TRANSFER_PHASE)
                ),
                params![game_id, DownloadStatus::Paused, PauseReason::GameRunning],
            )
            .map_err(database_error)?;
        Ok(held)
    })
}

/// Lets a job the user started run while a game is playing.
pub(crate) fn set_manual_override(database: &Database, id: &str) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET manual_override = 1 WHERE id = ?1",
                [id],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

/// Claims a staged job for installation into `target`, recording the
/// executable and the token that marks the files as ours.
pub(crate) fn mark_finalizing(
    connection: &Connection,
    id: &str,
    target: &str,
    executable: &str,
    token: &str,
) -> Result<(), String> {
    connection
        .execute(
            "UPDATE downloads SET status = ?2, final_path = ?3, executable_relative = ?4, install_token = ?5, error = NULL, updated_at = ?6 WHERE id = ?1 AND status = ?7",
            params![
                id,
                DownloadStatus::Finalizing,
                target,
                executable,
                token,
                now_seconds()?,
                DownloadStatus::Staged
            ],
        )
        .map_err(database_error)?;
    Ok(())
}

/// Marks the job installed when it is still in `from`. Returns whether it changed.
pub(crate) fn mark_installed(
    connection: &Connection,
    id: &str,
    from: DownloadStatus,
) -> Result<bool, String> {
    let changed = connection
        .execute(
            "UPDATE downloads SET status = ?2, error = NULL, updated_at = ?3 WHERE id = ?1 AND status = ?4",
            params![id, DownloadStatus::Installed, now_seconds()?, from],
        )
        .map_err(database_error)?;
    Ok(changed == 1)
}

/// Recovery may discard backups only once the staged job cannot automatically retry.
pub(crate) fn restore_staged(database: &Database, id: &str, error: &str) -> Result<(), String> {
    // Durable because the caller deletes the backup next.
    database.with_durable_connection(|connection| {
        let transaction = connection.unchecked_transaction().map_err(database_error)?;
        let changed = transaction
            .execute(
                "UPDATE downloads SET error = ?3 WHERE id = ?1 AND status = ?2",
                params![id, DownloadStatus::Staged, error],
            )
            .map_err(database_error)?;
        if changed != 1 {
            return Err("Update state changed during rollback".into());
        }
        transaction
            .execute(
                "UPDATE game_update_journals SET committed = 1 WHERE job_id = ?1 AND committed = 0",
                [id],
            )
            .map_err(database_error)?;
        transaction.commit().map_err(database_error)
    })
}

pub(crate) const STAGE_CLEANUP: &str = "Staging cleanup";
pub(crate) const METADATA_CLEANUP: &str = "Install metadata cleanup";
pub(crate) const BACKUP_CLEANUP: &str = "Update backup cleanup";

/// One line per warning lets startup retire only the cleanup warning.
pub(crate) fn install_warning(database: &Database, id: &str, step: &str, error: &str) {
    let message = format!(
        "{step}: {}",
        error.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    crate::application_log::failure("install_warning", &message);
    if let Err(error) = database.with_connection(|connection| {
        connection.execute(
            "UPDATE downloads SET error = COALESCE(error || char(10), '') || ?2, updated_at = ?3
             WHERE id = ?1 AND status = ?4 AND instr(char(10) || COALESCE(error, '') || char(10), char(10) || ?2 || char(10)) = 0",
            params![id, message, now_seconds()?, DownloadStatus::Installed],
        ).map_err(database_error)?;
        Ok(())
    }) {
        crate::application_log::failure("save_install_warning", error);
    }
}

/// The job's warnings without the lines of `step`.
fn warnings_without(connection: &Connection, id: &str, step: &str) -> Result<String, String> {
    let warning: Option<String> = connection
        .query_row("SELECT error FROM downloads WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .map_err(database_error)?;
    let prefix = format!("{step}: ");
    Ok(warning
        .as_deref()
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.starts_with(&prefix))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Retires the warning of a step that has since succeeded.
pub(crate) fn clear_install_warning(database: &Database, id: &str, step: &str) {
    if let Err(error) = database.with_connection(|connection| {
        let remaining = warnings_without(connection, id, step)?;
        connection
            .execute(
                "UPDATE downloads SET error = NULLIF(?2, ''), updated_at = ?3
                 WHERE id = ?1 AND status = ?4 AND error IS NOT NULLIF(?2, '')",
                params![id, remaining, now_seconds()?, DownloadStatus::Installed],
            )
            .map_err(database_error)?;
        Ok(())
    }) {
        crate::application_log::failure("clear_install_warning", error);
    }
}

/// Forgets the staged files of an installed job once they are removed.
pub(crate) fn finish_stage_cleanup(database: &Database, id: &str) -> Result<(), String> {
    database.with_connection(|connection| {
        let remaining = warnings_without(connection, id, STAGE_CLEANUP)?;
        connection
            .execute(
                "UPDATE downloads SET staged_path = NULL, error = NULLIF(?4, ''), updated_at = ?2 WHERE id = ?1 AND status = ?3",
                params![id, now_seconds()?, DownloadStatus::Installed, remaining],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

/// Installed jobs whose staged files still need to be removed.
pub(crate) fn uncleaned_installs(database: &Database) -> Result<Vec<String>, String> {
    database.with_connection(|connection| {
        ids(
            connection,
            "SELECT id FROM downloads WHERE status = ?1 AND staged_path IS NOT NULL",
            [DownloadStatus::Installed],
        )
    })
}

pub(crate) fn set_installed_final_path(
    connection: &Connection,
    id: &str,
    path: &str,
) -> Result<(), String> {
    connection
        .execute(
            "UPDATE downloads SET final_path = ?2 WHERE id = ?1 AND status = ?3",
            params![id, path, DownloadStatus::Installed],
        )
        .map_err(database_error)?;
    Ok(())
}

pub(crate) fn clear_install_token(database: &Database, id: &str) -> Result<(), String> {
    database.with_connection(|connection| {
        connection
            .execute(
                "UPDATE downloads SET install_token = NULL WHERE id = ?1",
                [id],
            )
            .map_err(database_error)?;
        Ok(())
    })
}

/// Moves the library's jobs to the default library.
pub(crate) fn detach_library(connection: &Connection, library_id: &str) -> Result<(), String> {
    connection
        .execute(
            "UPDATE downloads SET library_id = NULL WHERE library_id = ?1",
            [library_id],
        )
        .map_err(database_error)?;
    Ok(())
}

pub(crate) fn set_source(
    connection: &Connection,
    id: &str,
    source_id: &str,
    entry_id: Option<&str>,
) -> Result<(), String> {
    connection
        .execute(
            "UPDATE downloads SET source_id = ?2, source_entry_id = ?3 WHERE id = ?1",
            params![id, source_id, entry_id],
        )
        .map_err(database_error)?;
    Ok(())
}

/// A download row for tests in any module: defaults plus the fields a test needs.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct TestDownload {
    id: String,
    status: DownloadStatus,
    app_id: u32,
    name: String,
    version: String,
    sha256: String,
    size: i64,
    downloaded: i64,
    target_game_id: Option<String>,
    queue_position: i64,
    automatic_update: bool,
    staged_path: Option<String>,
    final_path: Option<String>,
    install_token: Option<String>,
    library_id: Option<String>,
}

#[cfg(test)]
impl TestDownload {
    pub(crate) fn new(id: &str, status: DownloadStatus) -> Self {
        Self {
            id: id.to_owned(),
            status,
            app_id: 42,
            name: "Game".to_owned(),
            version: "1".to_owned(),
            sha256: String::new(),
            size: 1,
            downloaded: 0,
            target_game_id: None,
            queue_position: 0,
            automatic_update: false,
            staged_path: None,
            final_path: None,
            install_token: None,
            library_id: None,
        }
    }

    pub(crate) fn app(mut self, app_id: u32) -> Self {
        self.app_id = app_id;
        self
    }

    pub(crate) fn name(mut self, name: &str) -> Self {
        name.clone_into(&mut self.name);
        self
    }

    pub(crate) fn version(mut self, version: &str) -> Self {
        version.clone_into(&mut self.version);
        self
    }

    pub(crate) fn sha256(mut self, sha256: &str) -> Self {
        sha256.clone_into(&mut self.sha256);
        self
    }

    pub(crate) fn size(mut self, size: i64) -> Self {
        self.size = size;
        self
    }

    pub(crate) fn downloaded(mut self, bytes: i64) -> Self {
        self.downloaded = bytes;
        self
    }

    /// Makes the row an update of an installed game.
    pub(crate) fn update_of(mut self, game_id: &str) -> Self {
        self.target_game_id = Some(game_id.to_owned());
        self
    }

    pub(crate) fn automatic(mut self) -> Self {
        self.automatic_update = true;
        self
    }

    pub(crate) fn position(mut self, position: i64) -> Self {
        self.queue_position = position;
        self
    }

    pub(crate) fn staged_at(mut self, path: &std::path::Path) -> Self {
        self.staged_path = Some(path.to_string_lossy().into_owned());
        self
    }

    pub(crate) fn installed_at(mut self, path: &std::path::Path) -> Self {
        self.final_path = Some(path.to_string_lossy().into_owned());
        self
    }

    pub(crate) fn install_token(mut self, token: &str) -> Self {
        self.install_token = Some(token.to_owned());
        self
    }

    pub(crate) fn library(mut self, library_id: &str) -> Self {
        self.library_id = Some(library_id.to_owned());
        self
    }

    pub(crate) fn insert(&self, database: &Database) -> Result<(), String> {
        database.with_connection(|connection| {
            connection
                .execute(
                    "INSERT INTO downloads (id, steam_app_id, name, release_version, url, sha256,
                     size_bytes, downloaded_bytes, status, created_at, updated_at, target_game_id,
                     queue_position, automatic_update, staged_path, final_path, install_token,
                     library_id)
                     VALUES (?1, ?2, ?3, ?4, 'https://example.test/game.zip', ?5, ?6, ?7, ?8, 1, 1,
                     ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                    params![
                        self.id,
                        self.app_id,
                        self.name,
                        self.version,
                        self.sha256,
                        self.size,
                        self.downloaded,
                        self.status,
                        self.target_game_id,
                        self.queue_position,
                        self.automatic_update,
                        self.staged_path,
                        self.final_path,
                        self.install_token,
                        self.library_id,
                    ],
                )
                .map_err(database_error)?;
            Ok(())
        })
    }
}
