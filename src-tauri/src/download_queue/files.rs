use std::{
    fs,
    path::{Path, PathBuf},
};

use uuid::Uuid;

use super::{DownloadQueueState, DownloadStatus, store};
use crate::{
    archive_install,
    database::Database,
    download_selection::{MirrorPlan, PartLayout},
    finalize_install,
};

/// The download files of one job, named after its validated ID.
#[derive(Debug, Clone)]
pub(super) struct JobFiles {
    directory: PathBuf,
    id: Uuid,
}

#[derive(PartialEq, Eq)]
pub(super) enum ArchiveState {
    Missing,
    Partial,
    Complete,
}

impl JobFiles {
    pub(super) fn archive_state(
        &self,
        layout: Option<&PartLayout>,
    ) -> Result<ArchiveState, String> {
        let exists = |path: PathBuf| {
            path.try_exists()
                .map_err(|error| format!("Cannot inspect download: {error}"))
        };
        if let Some(layout) = layout {
            for index in 0..layout.parts.len() {
                if !exists(self.part_path(index, true))? {
                    return Ok(if index > 0 || exists(self.part_path(index, false))? {
                        ArchiveState::Partial
                    } else {
                        ArchiveState::Missing
                    });
                }
            }
            Ok(ArchiveState::Complete)
        } else if exists(self.path("archive"))? {
            Ok(ArchiveState::Complete)
        } else if exists(self.path("part"))? {
            Ok(ArchiveState::Partial)
        } else {
            Ok(ArchiveState::Missing)
        }
    }

    pub(super) fn path(&self, extension: &str) -> PathBuf {
        self.directory.join(format!("{}.{extension}", self.id))
    }

    /// `<id>.<n>.archive` once part `n` (from 1) is complete, `<id>.<n>.part` before.
    pub(super) fn part_path(&self, index: usize, finished: bool) -> PathBuf {
        let kind = if finished { "archive" } else { "part" };
        self.path(&format!("{}.{kind}", index + 1))
    }

    /// Removes the part files while no transfer holds them open.
    pub(super) fn remove_parts(&self, which: PartFiles) -> Result<(), String> {
        remove_part_files(&self.directory, &self.id.to_string(), which, false)
    }

    /// Completes an interrupted removal of rejected parts. Runs before any part is reused.
    pub(super) fn finish_discard(&self) -> Result<(), String> {
        let marked = archive_install::discard_marker(&self.part_path(0, true))
            .try_exists()
            .map_err(|error| format!("Cannot inspect download: {error}"))?;
        if marked {
            self.remove_parts(PartFiles::All)?;
        }
        Ok(())
    }
}

impl DownloadQueueState {
    pub(super) fn job_files(&self, id: &str) -> Result<JobFiles, String> {
        let id = Uuid::parse_str(id).map_err(|_| "Download ID is invalid".to_owned())?;
        Ok(JobFiles {
            directory: self.directory()?,
            id,
        })
    }

    pub(super) fn path(&self, id: &str, extension: &str) -> Result<PathBuf, String> {
        Ok(self.job_files(id)?.path(extension))
    }

    pub(super) fn part_paths(&self, id: &str, layout: &PartLayout) -> Result<Vec<PathBuf>, String> {
        let files = self.job_files(id)?;
        Ok((0..layout.parts.len())
            .map(|index| files.part_path(index, true))
            .collect())
    }
}

/// Which part files of a job to remove.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PartFiles {
    All,
    /// Only unfinished parts; completed ones may still be reused.
    Unfinished,
}

/// Part files of job `id` in `directory`, finished or not.
pub(crate) fn part_files(directory: &Path, id: &str) -> std::io::Result<Vec<PathBuf>> {
    let id = Uuid::parse_str(id).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Download ID is invalid")
    })?;
    let prefix = format!("{id}.");
    let mut found = Vec::new();
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|name| name.strip_prefix(&prefix)) else {
            continue;
        };
        let is_part = rest.split_once('.').is_some_and(|(number, kind)| {
            !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
                && matches!(kind, "archive" | "part")
        });
        if is_part {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// A part still open by an active transfer may refuse removal when `in_use`; the
/// transfer removes it itself when it stops.
pub(super) fn remove_part_files(
    directory: &Path,
    id: &str,
    which: PartFiles,
    in_use: bool,
) -> Result<(), String> {
    let files = part_files(directory, id)
        .map_err(|error| format!("Could not list download parts: {error}"))?;
    for path in files {
        if which == PartFiles::Unfinished && path.extension().is_some_and(|kind| kind == "archive")
        {
            continue;
        }
        if let Err(error) = remove_partial(&path)
            && (error.kind() != std::io::ErrorKind::PermissionDenied || !in_use)
        {
            return Err(format!("Could not remove download parts: {error}"));
        }
    }
    if which == PartFiles::All {
        // Last, so it stays while any part is left.
        let first = JobFiles {
            directory: directory.to_path_buf(),
            id: Uuid::parse_str(id).map_err(|_| "Download ID is invalid".to_owned())?,
        }
        .part_path(0, true);
        remove_partial(&archive_install::discard_marker(&first))
            .map_err(|error| format!("Could not remove download parts: {error}"))?;
    }
    Ok(())
}

pub(super) fn stored_layout(database: &Database, id: &str) -> Result<Option<PartLayout>, String> {
    store::mirror_plan(database, id)?
        .map(|stored| MirrorPlan::load(&stored).map(|plan| plan.parts))
        .transpose()
        .map(Option::flatten)
}

pub(super) fn remove_partial(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// A part file still open by an active transfer may refuse removal; the
/// transfer removes it itself when it stops.
pub(super) fn remove_cancelled_files(
    queue: &DownloadQueueState,
    id: &str,
    was_downloading: bool,
) -> Result<(), String> {
    if let Err(error) = remove_partial(&queue.path(id, "part")?)
        && (error.kind() != std::io::ErrorKind::PermissionDenied || !was_downloading)
    {
        return Err(format!("Could not remove partial download: {error}"));
    }
    remove_partial(&queue.path(id, "archive")?)
        .map_err(|error| format!("Could not remove download files: {error}"))?;
    remove_part_files(&queue.directory()?, id, PartFiles::All, was_downloading)?;
    finalize_install::remove_stage_directory(&queue.path(id, "stage")?)
}

pub(super) fn clean_cancelled(
    queue: &DownloadQueueState,
    database: &Database,
) -> Result<usize, String> {
    let ids = store::ids_with_status(database, DownloadStatus::Cancelled)?;
    for id in &ids {
        if let Err(error) = remove_cancelled_files(queue, id, false) {
            store::set_error_in(database, id, DownloadStatus::Cancelled, &error)?;
        }
    }
    Ok(ids.len())
}
