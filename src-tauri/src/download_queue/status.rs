use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};
use serde::Serialize;

/// Lifecycle state of a download job, stored as text in `downloads.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DownloadStatus {
    Queued,
    Downloading,
    Waiting,
    Paused,
    Failed,
    Downloaded,
    Staging,
    Staged,
    Finalizing,
    Installed,
    Cancelled,
}

impl DownloadStatus {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Waiting => "waiting",
            Self::Paused => "paused",
            Self::Failed => "failed",
            Self::Downloaded => "downloaded",
            Self::Staging => "staging",
            Self::Staged => "staged",
            Self::Finalizing => "finalizing",
            Self::Installed => "installed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "queued" => Self::Queued,
            "downloading" => Self::Downloading,
            "waiting" => Self::Waiting,
            "paused" => Self::Paused,
            "failed" => Self::Failed,
            "downloaded" => Self::Downloaded,
            "staging" => Self::Staging,
            "staged" => Self::Staged,
            "finalizing" => Self::Finalizing,
            "installed" => Self::Installed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}

impl std::fmt::Display for DownloadStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl ToSql for DownloadStatus {
    fn to_sql(&self, assignment: Assign) -> rusqlite::Result<()> {
        self.as_str().to_sql(assignment)
    }
}

impl FromSql for DownloadStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;
        Self::parse(text).ok_or_else(|| invalid_text("download status", text))
    }
}

/// Why the game policy holds a paused job. `None` in the column means the user paused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PauseReason {
    /// The update's target game is running, so its files must not change.
    GameRunning,
    /// A game is running and downloads wait while playing.
    Playing,
    /// An automatic update while automatic updates are turned off.
    AutomaticDisabled,
}

impl PauseReason {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::GameRunning => "game_running",
            Self::Playing => "playing",
            Self::AutomaticDisabled => "automatic_disabled",
        }
    }
}

impl ToSql for PauseReason {
    fn to_sql(&self, assignment: Assign) -> rusqlite::Result<()> {
        self.as_str().to_sql(assignment)
    }
}

impl FromSql for PauseReason {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "game_running" => Ok(Self::GameRunning),
            "playing" => Ok(Self::Playing),
            "automatic_disabled" => Ok(Self::AutomaticDisabled),
            text => Err(invalid_text("pause reason", text)),
        }
    }
}

fn invalid_text(kind: &str, value: &str) -> FromSqlError {
    FromSqlError::Other(Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("Unknown {kind}: {value}"),
    )))
}

/// Jobs still downloading or held before their transfer finished.
pub(crate) const TRANSFER_PHASE: [DownloadStatus; 4] = [
    DownloadStatus::Queued,
    DownloadStatus::Downloading,
    DownloadStatus::Waiting,
    DownloadStatus::Paused,
];

/// Jobs whose archive is complete and still on its way into the library.
pub(crate) const INSTALL_PHASE: [DownloadStatus; 4] = [
    DownloadStatus::Downloaded,
    DownloadStatus::Staging,
    DownloadStatus::Staged,
    DownloadStatus::Finalizing,
];

/// Jobs that are neither failed nor done: they still reserve disk space.
pub(crate) const IN_PROGRESS: [DownloadStatus; 8] = [
    DownloadStatus::Queued,
    DownloadStatus::Downloading,
    DownloadStatus::Waiting,
    DownloadStatus::Paused,
    DownloadStatus::Downloaded,
    DownloadStatus::Staging,
    DownloadStatus::Staged,
    DownloadStatus::Finalizing,
];

/// Jobs that run or wait to run without a user decision.
pub(crate) const ACTIVE: [DownloadStatus; 3] = [
    DownloadStatus::Queued,
    DownloadStatus::Downloading,
    DownloadStatus::Waiting,
];

/// Statuses that carry no pending work and no error worth reading.
pub(crate) const FINISHED: [DownloadStatus; 2] =
    [DownloadStatus::Cancelled, DownloadStatus::Installed];

/// `'a','b'` for an SQL `IN (...)` list. Only built from these fixed enums.
pub(crate) fn sql_list(statuses: &[DownloadStatus]) -> String {
    statuses
        .iter()
        .map(|status| format!("'{}'", status.as_str()))
        .collect::<Vec<_>>()
        .join(",")
}
