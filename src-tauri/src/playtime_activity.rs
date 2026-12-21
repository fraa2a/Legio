use crate::database::{self, Database};
use crate::game_lifecycle::GameLaunchManager;

/// Updates a game's recorded playtime once it is idle and not running externally.
pub(crate) fn set_game_playtime(
    database: &Database,
    manager: &GameLaunchManager,
    game_id: &str,
    total_milliseconds: i64,
) -> Result<(), String> {
    let _operation = manager.operation()?;
    manager.require_idle(game_id)?;
    let game = database.game(game_id)?;
    if let Some(root) = game
        .installation_root
        .as_deref()
        .or(game.steam_install_path.as_deref())
        .map(std::path::Path::new)
        && root.is_dir()
        && crate::download_policy::external_busy(root)?
    {
        return Err("Close the game before changing its playtime".into());
    }
    database.set_playtime(game_id, total_milliseconds, database::now_milliseconds()?)
}

/// Checks that `day_boundaries` are ordered local midnights of at most `max_days` days.
pub(crate) fn validate_day_boundaries(
    day_boundaries: &[i64],
    max_days: usize,
) -> Result<(), String> {
    if !(2..=max_days + 1).contains(&day_boundaries.len())
        || day_boundaries
            .iter()
            .any(|boundary| !(0..=253_402_300_799_999).contains(boundary))
        || day_boundaries
            .windows(2)
            .any(|day| !(20 * 3_600_000..=28 * 3_600_000).contains(&(day[1] - day[0])))
    {
        return Err(format!(
            "expected up to {max_days} ordered local-day intervals"
        ));
    }
    Ok(())
}

/// Splits `start..end` at the day boundaries into `(day index, milliseconds)` parts.
pub(crate) fn day_overlaps(
    day_boundaries: &[i64],
    start: i64,
    end: i64,
) -> impl Iterator<Item = (usize, i64)> + '_ {
    let first = day_boundaries
        .partition_point(|boundary| *boundary <= start)
        .saturating_sub(1);
    (first..day_boundaries.len() - 1)
        .take_while(move |index| day_boundaries[*index] < end)
        .map(move |index| {
            let overlap =
                (end.min(day_boundaries[index + 1]) - start.max(day_boundaries[index])).max(0);
            (index, overlap)
        })
}

pub(crate) fn daily_playtime(
    database: &Database,
    day_boundaries: &[i64],
    now: i64,
) -> Result<Vec<i64>, String> {
    validate_day_boundaries(day_boundaries, 31)?;

    database.with_connection(|connection| {
        let mut statement = connection
            .prepare(
                "SELECT started_at,
                     CASE WHEN game_id IS NULL THEN COALESCE(ended_at, last_seen_at)
                          ELSE MIN(COALESCE(ended_at, ?3), ?3) END
                 FROM game_sessions
                 WHERE started_at < ?2
                   AND CASE WHEN game_id IS NULL THEN COALESCE(ended_at, last_seen_at)
                            ELSE COALESCE(ended_at, ?3) END > ?1",
            )
            .map_err(|error| format!("could not read playtime activity: {error}"))?;
        let rows = statement
            .query_map(
                rusqlite::params![
                    day_boundaries[0],
                    day_boundaries[day_boundaries.len() - 1],
                    now
                ],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .map_err(|error| format!("could not read playtime activity: {error}"))?;
        let mut totals = vec![0i64; day_boundaries.len() - 1];
        for row in rows {
            let (start, end) =
                row.map_err(|error| format!("could not read playtime activity: {error}"))?;
            for (index, overlap) in day_overlaps(day_boundaries, start, end) {
                totals[index] = totals[index]
                    .checked_add(overlap)
                    .ok_or("Playtime activity exceeded the supported range")?;
            }
        }
        Ok(totals)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::CreateGameInput;

    #[test]
    fn activity_splits_sessions_at_local_midnight_and_clips_active_sessions() {
        let directory =
            std::env::temp_dir().join(format!("legio-activity-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Game".to_owned(),
                steam_app_id: None,
            })
            .unwrap();
        let hour = 3_600_000;
        let session = database.start_game_session(&game.id, 22 * hour).unwrap();
        database.end_game_session(&session, 26 * hour).unwrap();
        database.start_game_session(&game.id, 48 * hour).unwrap();
        assert_eq!(
            daily_playtime(
                &database,
                &[hour, 24 * hour, 49 * hour, 73 * hour],
                50 * hour
            )
            .unwrap(),
            vec![2 * hour, 3 * hour, hour]
        );
        assert_eq!(
            daily_playtime(&database, &[72 * hour, 96 * hour], 50 * hour).unwrap(),
            vec![0]
        );
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn activity_rejects_invalid_day_boundaries() {
        let directory =
            std::env::temp_dir().join(format!("legio-activity-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory).unwrap();
        for boundaries in [
            vec![],
            vec![0],
            vec![86_400_000, 0],
            vec![0, 1],
            vec![i64::MIN, i64::MAX],
            vec![0; 33],
        ] {
            assert!(daily_playtime(&database, &boundaries, 0).is_err());
        }
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn activity_preserves_sessions_after_game_removal() {
        let directory =
            std::env::temp_dir().join(format!("legio-activity-{}", uuid::Uuid::new_v4()));
        let database = Database::open(&directory).unwrap();
        let game = database
            .create_game(CreateGameInput {
                name: "Removed".to_owned(),
                steam_app_id: Some(400),
            })
            .unwrap();
        let hour = 3_600_000;
        let session = database.start_game_session(&game.id, 10 * hour).unwrap();
        database.end_game_session(&session, 12 * hour).unwrap();
        database.remove_game(&game.id).unwrap();

        assert_eq!(
            daily_playtime(&database, &[0, 24 * hour], 24 * hour).unwrap(),
            vec![2 * hour]
        );
        drop(database);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
