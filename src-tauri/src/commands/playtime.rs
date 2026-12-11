use tauri::{AppHandle, Manager};

use super::run_blocking;
use crate::database::{self, DatabaseState};

#[tauri::command]
pub async fn get_playtime_summaries(
    app: AppHandle,
) -> Result<Vec<database::PlaytimeSummary>, String> {
    run_blocking("Playtime summary", move || {
        app.state::<DatabaseState>()
            .database()?
            .playtime_summaries(database::now_milliseconds()?)
    })
    .await
}

#[tauri::command]
pub async fn set_game_playtime(
    app: AppHandle,
    game_id: String,
    total_milliseconds: i64,
) -> Result<(), String> {
    crate::startup_recovery::wait(&app).await?;
    run_blocking("Playtime edit", move || {
        let manager = app.state::<crate::game_lifecycle::GameLaunchManager>();
        let state = app.state::<DatabaseState>();
        crate::playtime_activity::set_game_playtime(
            state.database()?,
            &manager,
            &game_id,
            total_milliseconds,
        )
    })
    .await
}

#[tauri::command]
pub async fn get_playtime_activity(
    app: AppHandle,
    day_boundaries: Vec<i64>,
) -> Result<Vec<i64>, String> {
    run_blocking("Playtime activity", move || {
        let state = app.state::<DatabaseState>();
        crate::playtime_activity::daily_playtime(
            state.database()?,
            &day_boundaries,
            database::now_milliseconds()?,
        )
    })
    .await
}

#[tauri::command]
pub async fn get_playtime_recap(
    app: AppHandle,
    year: i32,
    month: Option<u32>,
    day_boundaries: Vec<i64>,
) -> Result<crate::playtime_recap::PlaytimeRecap, String> {
    run_blocking("Playtime recap", move || {
        let state = app.state::<DatabaseState>();
        crate::playtime_recap::playtime_recap(
            state.database()?,
            year,
            month,
            &day_boundaries,
            database::now_milliseconds()?,
        )
    })
    .await
}

#[tauri::command]
pub async fn get_playtime_recap_years(app: AppHandle) -> Result<Vec<i32>, String> {
    run_blocking("Playtime years", move || {
        let state = app.state::<DatabaseState>();
        crate::playtime_recap::playtime_years(state.database()?, database::now_milliseconds()?)
    })
    .await
}

#[tauri::command]
pub async fn save_playtime_recap_image(path: String, png_base64: String) -> Result<(), String> {
    run_blocking("Recap image save", move || {
        crate::playtime_recap::write_recap_image(std::path::Path::new(&path), &png_base64)
    })
    .await
}
