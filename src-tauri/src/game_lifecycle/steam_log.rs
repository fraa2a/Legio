//! Follows Steam's console log to see how a Steam launch progresses.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

const LOG_READ_LIMIT: u64 = 128 * 1024;
const LOG_LINE_LIMIT: usize = 8 * 1024;

pub(super) struct SteamLaunchLog {
    path: PathBuf,
    offset: u64,
    pending: Vec<u8>,
    cursor: usize,
    read_error_logged: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SteamLaunchEvent {
    Failed(String),
    Completed,
    ProcessAdded,
    ProcessUpdated,
    ProcessRemoved,
}

#[derive(Default)]
pub(super) struct SteamLaunchProgress {
    pub(super) completed: bool,
    pub(super) active_processes: usize,
}

impl SteamLaunchProgress {
    pub(super) fn observe(&mut self, event: SteamLaunchEvent) -> Option<String> {
        match event {
            SteamLaunchEvent::Failed(error) => Some(error),
            SteamLaunchEvent::Completed => {
                self.completed = true;
                None
            }
            SteamLaunchEvent::ProcessAdded => {
                self.active_processes = self.active_processes.saturating_add(1);
                None
            }
            SteamLaunchEvent::ProcessUpdated => {
                self.active_processes = self.active_processes.max(1);
                None
            }
            SteamLaunchEvent::ProcessRemoved => {
                self.active_processes = self.active_processes.saturating_sub(1);
                None
            }
        }
    }
}

impl SteamLaunchLog {
    pub(super) fn new(path: PathBuf) -> Self {
        let offset = fs::metadata(&path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        Self {
            path,
            offset,
            pending: Vec::new(),
            cursor: 0,
            read_error_logged: false,
        }
    }

    pub(super) fn launch_event(&mut self, app_id: u32) -> Option<SteamLaunchEvent> {
        match self.read_launch_event(app_id) {
            Ok(event) => event,
            // Steam creates the log on its first write.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                if !self.read_error_logged {
                    self.read_error_logged = true;
                    crate::application_log::failure("read_steam_launch_log", error);
                }
                None
            }
        }
    }

    fn read_launch_event(&mut self, app_id: u32) -> std::io::Result<Option<SteamLaunchEvent>> {
        let mut file = File::open(&self.path)?;
        let len = file.metadata()?.len();
        if len < self.offset {
            self.offset = 0;
            self.pending.clear();
            self.cursor = 0;
        }
        if let Some(event) = self.pending_event(app_id) {
            return Ok(Some(event));
        }
        if self.cursor > 0 {
            self.pending.drain(..self.cursor);
            self.cursor = 0;
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut chunk = Vec::new();
        file.take(LOG_READ_LIMIT).read_to_end(&mut chunk)?;
        self.offset += chunk.len() as u64;
        self.pending.extend_from_slice(&chunk);

        Ok(self.pending_event(app_id))
    }

    fn pending_event(&mut self, app_id: u32) -> Option<SteamLaunchEvent> {
        while let Some(end) = self.pending[self.cursor..]
            .iter()
            .position(|byte| *byte == b'\n')
        {
            let end = self.cursor + end + 1;
            let event = std::str::from_utf8(&self.pending[self.cursor..end])
                .ok()
                .and_then(|line| parse_launch_event(line, app_id));
            self.cursor = end;
            if event.is_some() {
                return event;
            }
        }
        if self.pending.len() - self.cursor > LOG_LINE_LIMIT {
            self.pending.clear();
            self.cursor = 0;
        }
        None
    }
}

fn parse_launch_event(line: &str, app_id: u32) -> Option<SteamLaunchEvent> {
    for (marker, event) in [
        (
            "Game process added : AppID ",
            SteamLaunchEvent::ProcessAdded,
        ),
        (
            "Game process updated : AppID ",
            SteamLaunchEvent::ProcessUpdated,
        ),
        (
            "Game process removed: AppID ",
            SteamLaunchEvent::ProcessRemoved,
        ),
    ] {
        if line
            .split_once(marker)
            .and_then(|(_, detail)| detail.split_once(' '))
            .is_some_and(|(id, _)| id.parse::<u32>() == Ok(app_id))
        {
            return Some(event);
        }
    }
    let action = line.split_once("GameAction [AppID ")?.1;
    let (id, action) = action.split_once(", ActionID ")?;
    if id.parse::<u32>() != Ok(app_id) {
        return None;
    }
    let action = action.split_once("] : LaunchApp ")?.1;
    if let Some(detail) = action.strip_prefix("failed with ") {
        let code = detail.split_whitespace().next()?;
        if code.starts_with("AppError_")
            && code.len() <= 32
            && code
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Some(SteamLaunchEvent::Failed(format!(
                "Steam refused to launch this game ({code})"
            )));
        }
        return Some(SteamLaunchEvent::Failed(
            "Steam refused to launch this game".to_owned(),
        ));
    }
    if action.starts_with("changed task to Failed") {
        return Some(SteamLaunchEvent::Failed(
            "Steam reported that this game launch failed".to_owned(),
        ));
    }
    action
        .starts_with("changed task to Completed")
        .then_some(SteamLaunchEvent::Completed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::thread;

    #[test]
    fn reads_only_new_failures_for_the_requested_app() {
        let path = std::env::temp_dir().join(format!(
            "legio-steam-launch-log-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        fs::write(
            &path,
            b"[time] GameAction [AppID 42, ActionID 1] : LaunchApp failed with AppError_5 with \"\"\n",
        )
        .unwrap();
        let mut watch = SteamLaunchLog::new(path.clone());
        assert_eq!(watch.launch_event(42), None);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(
            b"[time] GameAction [AppID 43, ActionID 2] : LaunchApp failed with AppError_5 with \"\"\n",
        )
        .unwrap();
        assert_eq!(watch.launch_event(42), None);
        file.write_all(
            b"[time] GameAction [AppID 42, ActionID 3] : LaunchApp failed with AppError_5 with \"\"\n",
        )
        .unwrap();
        assert_eq!(
            watch.launch_event(42),
            Some(SteamLaunchEvent::Failed(
                "Steam refused to launch this game (AppError_5)".to_owned()
            ))
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn parse_failure_never_echoes_untrusted_steam_log_content() {
        assert_eq!(
            parse_launch_event(
                "GameAction [AppID 42, ActionID 1] : LaunchApp failed with secret=value with \"\"",
                42,
            ),
            Some(SteamLaunchEvent::Failed(
                "Steam refused to launch this game".to_owned()
            ))
        );
        assert_eq!(
            parse_launch_event(
                "GameAction [AppID 42, ActionID 1] : LaunchApp changed task to Failed with \"\"",
                42,
            ),
            Some(SteamLaunchEvent::Failed(
                "Steam reported that this game launch failed".to_owned()
            ))
        );
        assert_eq!(
            parse_launch_event(
                "GameAction [AppID 42, ActionID 1] : LaunchApp changed task to Completed with \"\"",
                42,
            ),
            Some(SteamLaunchEvent::Completed)
        );
    }

    #[test]
    fn reads_failure_after_steam_log_is_truncated() {
        let path = std::env::temp_dir().join(format!(
            "legio-steam-truncated-log-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        fs::write(&path, vec![b'x'; 1024]).unwrap();
        let mut watch = SteamLaunchLog::new(path.clone());
        fs::write(
            &path,
            b"GameAction [AppID 42, ActionID 1] : LaunchApp failed with AppError_5 with \"\"\n",
        )
        .unwrap();
        assert_eq!(
            watch.launch_event(42),
            Some(SteamLaunchEvent::Failed(
                "Steam refused to launch this game (AppError_5)".to_owned()
            ))
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reads_completed_launch_only_for_requested_app() {
        let path = std::env::temp_dir().join(format!(
            "legio-steam-completed-log-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        fs::write(&path, b"").unwrap();
        let mut watch = SteamLaunchLog::new(path.clone());
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(
            b"GameAction [AppID 43, ActionID 1] : LaunchApp changed task to Completed with \"\"\n",
        )
        .unwrap();
        assert_eq!(watch.launch_event(42), None);
        file.write_all(
            b"GameAction [AppID 42, ActionID 2] : LaunchApp changed task to Completed with \"\"\n",
        )
        .unwrap();
        assert_eq!(watch.launch_event(42), Some(SteamLaunchEvent::Completed));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn steam_process_log_preserves_event_order_around_completion() {
        let path = std::env::temp_dir().join(format!(
            "legio-steam-process-log-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        fs::write(&path, b"").unwrap();
        let mut watch = SteamLaunchLog::new(path.clone());
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(concat!(
            "Game process added : AppID 42 \"steam-launch-wrapper\", ProcID 10\n",
            "GameAction [AppID 42, ActionID 1] : LaunchApp changed task to Completed with \"\"\n",
            "Game process updated : AppID 42 \"steam-launch-wrapper\", ProcID 11\n",
            "Game process removed: AppID 42 \"steam-launch-wrapper\", ProcID 11\n",
        ).as_bytes())
        .unwrap();
        assert_eq!(watch.launch_event(42), Some(SteamLaunchEvent::ProcessAdded));
        assert_eq!(watch.launch_event(42), Some(SteamLaunchEvent::Completed));
        assert_eq!(
            watch.launch_event(42),
            Some(SteamLaunchEvent::ProcessUpdated)
        );
        assert_eq!(
            watch.launch_event(42),
            Some(SteamLaunchEvent::ProcessRemoved)
        );
        assert_eq!(watch.launch_event(42), None);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn steam_progress_tracks_completion_and_saturating_process_counts() {
        let mut progress = SteamLaunchProgress::default();
        for (event, count, completed) in [
            (SteamLaunchEvent::ProcessAdded, 1, false),
            (SteamLaunchEvent::ProcessAdded, 2, false),
            (SteamLaunchEvent::Completed, 2, true),
            (SteamLaunchEvent::ProcessUpdated, 2, true),
            (SteamLaunchEvent::ProcessRemoved, 1, true),
            (SteamLaunchEvent::ProcessRemoved, 0, true),
            (SteamLaunchEvent::ProcessRemoved, 0, true),
            (SteamLaunchEvent::ProcessUpdated, 1, true),
        ] {
            assert_eq!(progress.observe(event), None);
            assert_eq!(progress.active_processes, count);
            assert_eq!(progress.completed, completed);
        }
    }
}
