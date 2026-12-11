mod app;
mod artwork;
mod import;
mod launch;
mod library;
mod playtime;
mod settings;
mod sources;
mod steam;

pub use app::*;
pub use artwork::*;
pub use import::*;
pub use launch::*;
pub use library::*;
pub use playtime::*;
pub use settings::*;
pub use sources::*;
pub use steam::*;

/// Runs blocking work off the async executor. `task` names the work in the error a panic produces.
pub(crate) async fn run_blocking<T: Send + 'static>(
    task: &'static str,
    operation: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(operation)
        .await
        .map_err(|error| format!("{task} task failed: {error}"))?
}
