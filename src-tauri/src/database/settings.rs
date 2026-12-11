use super::*;

impl Database {
    pub fn settings(&self) -> Result<Settings, String> {
        if let Some(settings) = self.settings_cache().clone() {
            return Ok(settings);
        }
        let connection = self.lock_connection()?;
        let (settings, stored) = load_settings(&connection)?;
        // Unstored preferences depend on the games table, so only stored ones are cached.
        if stored {
            *self.settings_cache() = Some(settings.clone());
        }
        Ok(settings)
    }

    pub fn save_settings(&self, mut settings: Settings) -> Result<Settings, String> {
        crate::appearance::validate(&settings.appearance)?;
        validate_steam_library_poll_minutes(settings.steam_library_poll_minutes)?;
        validate_library_view(&settings.library_view)?;
        if settings
            .pending_update_notes
            .as_ref()
            .is_some_and(|pending| pending.notes.chars().count() > MAX_UPDATE_NOTES_CHARS)
        {
            return Err("Update notes are too long".to_owned());
        }
        // Starting minimized only applies to launches at system startup.
        settings.launch_minimized &= settings.launch_on_system_start;
        if let Some(path) = &settings.download_path {
            let path = Path::new(path);
            if !path.is_absolute()
                || path.to_str().is_none()
                || path.to_string_lossy().chars().any(char::is_control)
            {
                return Err(
                    "Download path must be an absolute directory without control characters"
                        .to_owned(),
                );
            }
        }
        let preferences = encode_json(&settings, "application preferences")?;
        let connection = self.lock_connection()?;
        let stored = store_settings(&connection, &settings, preferences);
        // Cache exactly what a read returns. A failed save or reload leaves the cache empty
        // so the next settings() call reads and reports the database state.
        let cached = match stored {
            Ok(()) => load_settings(&connection)
                .ok()
                .map(|(settings, _)| settings),
            Err(_) => None,
        };
        *self.settings_cache() = cached;
        stored.map(|()| settings)
    }

    /// Loads the persistent download bandwidth limit. Zero means unlimited.
    pub fn download_bandwidth_limit(&self) -> Result<u64, String> {
        self.with_connection(|connection| {
            let value: Option<String> = connection
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    [DOWNLOAD_BANDWIDTH_LIMIT_KEY],
                    |row| row.get(0),
                )
                .optional()
                .map_err(database_error)?;
            let Some(value) = value else {
                return Ok(0);
            };
            let parsed = value
                .parse::<u64>()
                .map_err(|_| "stored download bandwidth limit is invalid".to_owned())?;
            if parsed > i64::MAX as u64 {
                return Err("stored download bandwidth limit is too large".to_owned());
            }
            Ok(parsed)
        })
    }

    /// Stores the global download bandwidth limit. Zero means unlimited.
    pub fn save_download_bandwidth_limit(&self, bytes_per_second: u64) -> Result<(), String> {
        if bytes_per_second > i64::MAX as u64 {
            return Err("Bandwidth limit is too large".to_owned());
        }
        self.with_connection(|connection| {
            connection
                .execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![DOWNLOAD_BANDWIDTH_LIMIT_KEY, bytes_per_second.to_string()],
                )
                .map_err(database_error)?;
            Ok(())
        })
    }
}

/// Writes all three settings entries in one transaction.
fn store_settings(
    connection: &Connection,
    settings: &Settings,
    preferences: String,
) -> Result<(), String> {
    let transaction = connection.unchecked_transaction().map_err(database_error)?;
    let current: Option<String> = transaction
        .query_row(
            "SELECT value FROM settings WHERE key = 'app_preferences'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    let old_path = current
        .map(|value| {
            serde_json::from_str::<Settings>(&value)
                .map(|stored| stored.download_path)
                .map_err(|error| format!("stored application preferences are invalid: {error}"))
        })
        .transpose()?
        .flatten();
    if old_path != settings.download_path
        && crate::download_queue::store::blocks_storage_move(&transaction)?
    {
        return Err(
            "Finish or remove active downloads before changing the download directory".to_owned(),
        );
    }
    transaction
        .execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![THEME_KEY, settings.theme.as_str()],
        )
        .map_err(database_error)?;
    transaction
        .execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![
                STEAM_LIBRARY_POLL_MINUTES_KEY,
                settings.steam_library_poll_minutes.to_string()
            ],
        )
        .map_err(database_error)?;
    transaction.execute(
        "INSERT INTO settings (key, value) VALUES ('app_preferences', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [preferences],
    ).map_err(database_error)?;
    transaction.commit().map_err(database_error)
}

/// Reads the stored settings and whether the `app_preferences` entry exists.
fn load_settings(connection: &Connection) -> Result<(Settings, bool), String> {
    let stored_preferences: Option<String> = connection
        .query_row(
            "SELECT value FROM settings WHERE key = 'app_preferences'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    let stored_theme: Option<String> = connection
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [THEME_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    let stored_poll_minutes: Option<String> = connection
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [STEAM_LIBRARY_POLL_MINUTES_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    let existing = stored_theme.is_some()
        || stored_poll_minutes.is_some()
        || connection
            .query_row("SELECT EXISTS(SELECT 1 FROM games)", [], |row| {
                row.get::<_, bool>(0)
            })
            .map_err(database_error)?;
    let theme = stored_theme.map_or(Ok(Theme::System), |value| Theme::parse(&value))?;
    let steam_library_poll_minutes =
        stored_poll_minutes.map_or(Ok(DEFAULT_STEAM_LIBRARY_POLL_MINUTES), |value| {
            value
                .parse::<u32>()
                .map_err(|error| format!("stored Steam library poll interval is invalid: {error}"))
        })?;
    validate_steam_library_poll_minutes(steam_library_poll_minutes)?;
    let stored = stored_preferences.is_some();
    let mut settings = stored_preferences.map_or_else(
        || {
            Ok(Settings {
                onboarding_completed: existing,
                ..Settings::default()
            })
        },
        |value| {
            serde_json::from_str::<Settings>(&value)
                .map_err(|error| format!("stored application preferences are invalid: {error}"))
        },
    )?;
    settings.theme = theme;
    settings.steam_library_poll_minutes = steam_library_poll_minutes;
    crate::appearance::validate(&settings.appearance)?;
    Ok((settings, stored))
}

/// Persists first-run detection before background Steam import can add games.
pub(super) fn initialize_preferences(connection: &Connection) -> Result<(), String> {
    // Invalid stored values are left in place for settings() to report.
    let Ok((settings, false)) = load_settings(connection) else {
        return Ok(());
    };
    let preferences = serde_json::to_string(&settings).map_err(|error| error.to_string())?;
    connection
        .execute(
            "INSERT INTO settings (key, value) VALUES ('app_preferences', ?1)",
            [preferences],
        )
        .map_err(database_error)?;
    Ok(())
}
