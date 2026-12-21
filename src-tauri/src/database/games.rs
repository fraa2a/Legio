use super::*;

impl Database {
    pub fn games(&self) -> Result<Vec<Game>, String> {
        self.list_games(false)
    }

    pub fn visible_games(&self) -> Result<Vec<Game>, String> {
        self.list_games(true)
    }

    fn list_games(&self, visible_only: bool) -> Result<Vec<Game>, String> {
        self.with_connection(|connection| {
            let query = if visible_only {
                format!(
                    "SELECT {GAME_COLUMNS}
                 FROM games WHERE id NOT IN (SELECT game_id FROM hidden_games)
                 ORDER BY COALESCE(name_override, automatic_name), id"
                )
            } else {
                format!(
                    "SELECT {GAME_COLUMNS}
                 FROM games ORDER BY COALESCE(name_override, automatic_name), id"
                )
            };
            let mut statement = connection.prepare(&query).map_err(database_error)?;
            let rows = statement
                .query_map([], game_from_row)
                .map_err(database_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(database_error)
        })
    }

    pub(crate) fn library_game_rows(
        &self,
    ) -> Result<Vec<crate::game_library::LibraryGameRow>, String> {
        self.with_connection(|connection| {
            // Hidden games still occupy disk space.
            let mut statement = connection
                .prepare(
                    "SELECT id, COALESCE(name_override, automatic_name), installation_root, steam_install_path
                     FROM games
                     WHERE installation_root IS NOT NULL OR steam_install_path IS NOT NULL
                     ORDER BY COALESCE(name_override, automatic_name), id",
                )
                .map_err(database_error)?;
            let rows = statement
                .query_map([], |row| {
                    Ok(crate::game_library::LibraryGameRow {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        installation_root: row.get(2)?,
                        steam_install_path: row.get(3)?,
                    })
                })
                .map_err(database_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(database_error)
        })
    }

    pub fn hidden_steam_games(&self) -> Result<Vec<Game>, String> {
        self.with_connection(|connection| {
            let mut statement = connection
                .prepare(
                    &format!("SELECT {GAME_COLUMNS}
                     FROM games WHERE id IN (SELECT game_id FROM hidden_games) AND steam_install_path IS NOT NULL
                     ORDER BY COALESCE(name_override, automatic_name), id"),
                )
                .map_err(database_error)?;
            let rows = statement.query_map([], game_from_row).map_err(database_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(database_error)
        })
    }

    pub fn set_game_hidden(&self, id: &str, hidden: bool) -> Result<(), String> {
        let id = parse_game_id(id)?;
        self.with_connection(|connection| {
            let steam_install_path: Option<Option<String>> = connection
                .query_row(
                    "SELECT steam_install_path FROM games WHERE id = ?1",
                    [&id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(database_error)?;
            match steam_install_path {
                None => return Err("game was not found".to_owned()),
                Some(None) => return Err("Only Steam-installed games can be hidden".to_owned()),
                Some(Some(_)) => {}
            }
            if hidden {
                connection
                    .execute(
                        "INSERT OR IGNORE INTO hidden_games (game_id) VALUES (?1)",
                        [&id],
                    )
                    .map_err(database_error)?;
            } else {
                connection
                    .execute("DELETE FROM hidden_games WHERE game_id = ?1", [&id])
                    .map_err(database_error)?;
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn game(&self, id: &str) -> Result<Game, String> {
        let id = parse_game_id(id)?;
        self.with_connection(|connection| {
            connection
                .query_row(
                    &format!("SELECT {GAME_COLUMNS} FROM games WHERE id = ?1"),
                    [id],
                    game_from_row,
                )
                .optional()
                .map_err(database_error)?
                .ok_or_else(|| "game was not found".to_owned())
        })
    }

    pub fn create_game(&self, input: CreateGameInput) -> Result<Game, String> {
        let name = required_name(input.name, "name")?;
        let game = Game {
            id: Uuid::new_v4().to_string(),
            steam_app_id: input.steam_app_id,
            automatic_name: None,
            name_override: Some(name.clone()),
            name,
            steam_install_path: None,
            steam_account_id: None,
            executable_path: None,
            installation_root: None,
        };

        self.with_connection(|connection| {
            ensure_unique_game_name(connection, game.steam_app_id, &game.name, None)?;
            connection
                .execute(
                    "INSERT INTO games (id, steam_app_id, automatic_name, name_override)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        game.id,
                        game.steam_app_id,
                        game.automatic_name,
                        game.name_override
                    ],
                )
                .map_err(database_error)?;
            Ok(game)
        })
    }

    pub fn update_game(&self, input: UpdateGameInput) -> Result<Game, String> {
        let id = parse_game_id(&input.id)?;
        let automatic_name = optional_name(input.automatic_name, "automatic name")?;
        let name_override = optional_name(input.name_override, "name override")?;
        let name = effective_name(&automatic_name, &name_override)?;

        self.with_connection(|connection| {
            if crate::download_queue::store::blocks_steam_identity_change(connection, &id, input.steam_app_id)? { return Err("Cancel the pending update before changing the game's Steam identity".into()); }
            ensure_unique_game_name(connection, input.steam_app_id, &name, Some(&id))?;
            connection
                .query_row(
                    &format!("UPDATE games
                     SET steam_install_path = CASE WHEN steam_app_id IS ?2 THEN steam_install_path ELSE NULL END,
                         steam_account_id = CASE WHEN steam_app_id IS ?2 THEN steam_account_id ELSE NULL END,
                         steam_app_id = ?2, automatic_name = ?3, name_override = ?4
                     WHERE id = ?1
                     RETURNING {GAME_COLUMNS}"),
                    params![id, input.steam_app_id, automatic_name, name_override],
                    game_from_row,
                )
                .optional()
                .map_err(database_error)?
                .ok_or_else(|| "game was not found".to_owned())
        })
    }

    pub fn set_game_steam_account(
        &self,
        game_id: &str,
        steam_id: Option<&str>,
    ) -> Result<Game, String> {
        let game_id = parse_game_id(game_id)?;
        if let Some(steam_id) = steam_id {
            parse_steam_id(steam_id)?;
        }
        self.with_connection(|connection| {
            connection.query_row(
                &format!("UPDATE games SET steam_account_id = ?2 WHERE id = ?1 AND (steam_app_id IS NOT NULL OR ?2 IS NULL)
                 RETURNING {GAME_COLUMNS}"),
                params![game_id, steam_id], game_from_row,
            ).optional().map_err(database_error)?.ok_or_else(|| "game was not found or has no Steam App ID".to_owned())
        })
    }

    /// Whether Steam is started, and signed in, before launching this game outside Steam.
    pub fn start_steam_before_launch(&self, game_id: &str) -> Result<bool, String> {
        let game_id = parse_game_id(game_id)?;
        self.with_connection(|connection| {
            connection
                .query_row(
                    "SELECT start_steam FROM games WHERE id = ?1",
                    [&game_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(database_error)?
                .ok_or_else(|| "game was not found".to_owned())
        })
    }

    pub fn set_start_steam_before_launch(
        &self,
        game_id: &str,
        enabled: bool,
    ) -> Result<(), String> {
        let game_id = parse_game_id(game_id)?;
        self.with_connection(|connection| {
            let changed = connection
                .execute(
                    "UPDATE games SET start_steam = ?2 WHERE id = ?1",
                    params![game_id, enabled],
                )
                .map_err(database_error)?;
            if changed == 0 {
                return Err("game was not found".to_owned());
            }
            Ok(())
        })
    }

    pub fn remove_game(&self, id: &str) -> Result<(), String> {
        let id = parse_game_id(id)?;

        if self.settings()?.sync_steam_games && self.game(&id)?.steam_install_path.is_some() {
            return Err("Disable Sync Steam games before removing a Steam game, or hide it from the library".to_owned());
        }

        self.with_connection(|connection| {
            let transaction = connection.unchecked_transaction().map_err(database_error)?;
            snapshot_and_close_sessions_for_game(&transaction, &id)?;
            let changed = transaction
                .execute("DELETE FROM games WHERE id = ?1", [&id])
                .map_err(database_error)?;
            if changed == 0 {
                return Err("game was not found".to_owned());
            }
            transaction.commit().map_err(database_error)
        })?;
        crate::game_library::flush_registered(self);
        Ok(())
    }
}

/// Snapshots identity metadata and closes any open session at `last_seen_at` before a game row is deleted.
pub(crate) fn snapshot_and_close_sessions_for_game(
    transaction: &rusqlite::Transaction<'_>,
    game_id: &str,
) -> Result<(), String> {
    transaction
        .execute(
            "UPDATE game_sessions
             SET historical_game_id = COALESCE(historical_game_id, game_id),
                 game_name = COALESCE((SELECT COALESCE(name_override, automatic_name) FROM games WHERE id = ?1), game_name),
                 steam_app_id = COALESCE((SELECT steam_app_id FROM games WHERE id = ?1), steam_app_id),
                 ended_at = COALESCE(ended_at, last_seen_at),
                 end_reason = COALESCE(end_reason, 'interrupted')
             WHERE game_id = ?1",
            [game_id],
        )
        .map_err(database_error)?;
    Ok(())
}

/// The `games` columns that `game_from_row` reads, in its order.
pub(crate) const GAME_COLUMNS: &str = "id, steam_app_id, automatic_name, name_override, steam_install_path, steam_account_id, executable_path, installation_root";

pub(crate) fn game_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Game> {
    let steam_app_id = row
        .get::<_, Option<i64>>(1)?
        .map(|value| {
            u32::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(1, value))
        })
        .transpose()?;
    let automatic_name: Option<String> = row.get(2)?;
    let name_override: Option<String> = row.get(3)?;
    let name = name_override
        .clone()
        .or_else(|| automatic_name.clone())
        .ok_or(rusqlite::Error::InvalidQuery)?;

    Ok(Game {
        id: row.get(0)?,
        steam_app_id,
        automatic_name,
        name_override,
        name,
        steam_install_path: row.get(4)?,
        steam_account_id: row.get(5)?,
        executable_path: row.get(6)?,
        installation_root: row.get(7)?,
    })
}

pub(crate) fn required_name(value: String, field: &str) -> Result<String, String> {
    optional_name(Some(value), field)?.ok_or_else(|| format!("{field} is required"))
}

fn optional_name(value: Option<String>, field: &str) -> Result<Option<String>, String> {
    value
        .map(|value| {
            let value = value.trim().to_owned();
            if value.is_empty() {
                return Err(format!("{field} cannot be blank"));
            }
            if value.chars().count() > 200 {
                return Err(format!("{field} cannot exceed 200 characters"));
            }
            Ok(value)
        })
        .transpose()
}

fn effective_name(
    automatic_name: &Option<String>,
    name_override: &Option<String>,
) -> Result<String, String> {
    name_override
        .clone()
        .or_else(|| automatic_name.clone())
        .ok_or_else(|| "a game needs an automatic name or a name override".to_owned())
}

fn ensure_unique_game_name(
    connection: &Connection,
    steam_app_id: Option<u32>,
    name: &str,
    excluded_id: Option<&str>,
) -> Result<(), String> {
    let Some(steam_app_id) = steam_app_id else {
        return Ok(());
    };
    let duplicate = connection
        .query_row(
            "SELECT 1 FROM games
             WHERE steam_app_id = ?1 AND COALESCE(name_override, automatic_name) = ?2 COLLATE NOCASE
               AND (?3 IS NULL OR id != ?3)
             LIMIT 1",
            params![steam_app_id, name, excluded_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(database_error)?;
    if duplicate.is_some() {
        // The frontend translates this exact text through `knownErrors` in src/lib/utils/errors.ts.
        return Err(
            "This name is already used for this Steam game. Choose a different name".to_owned(),
        );
    }
    Ok(())
}

impl Database {
    /// Checks that no download, update or transfer is active for `game_id`, then
    /// returns every registered game library root.
    pub(crate) fn uninstall_library_roots(&self, game_id: &str) -> Result<Vec<String>, String> {
        self.with_connection(|connection| {
            let busy = crate::download_queue::store::blocks_game_change(connection, game_id)?
                || connection
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM game_transfers WHERE game_id = ?1)
                         OR EXISTS(SELECT 1 FROM game_update_journals WHERE game_id = ?1)",
                        [game_id],
                        |row| row.get::<_, bool>(0),
                    )
                    .map_err(database_error)?;
            if busy {
                return Err(
                    "Finish or cancel this game's download, update or transfer before uninstalling"
                        .into(),
                );
            }
            let mut query = connection
                .prepare("SELECT root FROM game_libraries")
                .map_err(database_error)?;
            query
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(database_error)
        })
    }

    pub(crate) fn record_pending_uninstall(
        &self,
        game_id: &str,
        installation_root: &Path,
    ) -> Result<(), String> {
        self.with_connection(|connection| {
            connection
                .execute(
                    "INSERT INTO game_uninstalls (game_id, installation_root)
                     VALUES (?1, ?2)
                     ON CONFLICT(game_id) DO NOTHING",
                    params![game_id, installation_root.to_string_lossy()],
                )
                .map_err(database_error)?;
            Ok(())
        })
    }

    pub(crate) fn pending_uninstall_root(
        &self,
        game_id: &str,
    ) -> Result<Option<std::path::PathBuf>, String> {
        self.with_connection(|connection| {
            connection
                .query_row(
                    "SELECT installation_root FROM game_uninstalls WHERE game_id = ?1",
                    [game_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map(|value| value.map(std::path::PathBuf::from))
                .map_err(database_error)
        })
    }
}
