use super::{SCHEMA_VERSION, database_error};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::path::Path;

#[derive(Clone, Copy)]
enum Migration {
    Sql(&'static str),
    AddColumn(&'static str, &'static str, &'static str),
    Fn(fn(&Transaction<'_>) -> Result<(), String>),
}

const MIGRATIONS: &[(i64, Migration)] = &[
    (
        1,
        Migration::Sql(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE games (
               id TEXT PRIMARY KEY NOT NULL,
               steam_app_id INTEGER,
               automatic_name TEXT,
               name_override TEXT,
               CHECK (steam_app_id IS NULL OR steam_app_id > 0)
             );
             CREATE INDEX games_steam_app_id_idx ON games (steam_app_id);",
        ),
    ),
    (
        2,
        Migration::Sql(
            "CREATE TABLE catalog_games (
                steam_app_id INTEGER PRIMARY KEY CHECK (steam_app_id BETWEEN 1 AND 4294967295),
                name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 512),
                search_name TEXT NOT NULL,
                fetched_at INTEGER NOT NULL
             );
             CREATE TABLE catalog_cache (
                provider TEXT PRIMARY KEY CHECK (provider = 'hydra'),
                query TEXT NOT NULL,
                fetched_at INTEGER NOT NULL,
                remote_count INTEGER NOT NULL CHECK (remote_count >= 0)
             );",
        ),
    ),
    (
        3,
        Migration::Sql("ALTER TABLE games ADD COLUMN steam_install_path TEXT;"),
    ),
    (
        4,
        Migration::Sql(
            "CREATE TABLE steam_details_cache (
                steam_app_id INTEGER PRIMARY KEY CHECK (steam_app_id BETWEEN 1 AND 4294967295),
                details TEXT NOT NULL CHECK (length(CAST(details AS BLOB)) BETWEEN 1 AND 65536),
                fetched_at INTEGER NOT NULL CHECK (fetched_at >= 0)
             );",
        ),
    ),
    (
        5,
        Migration::Sql("ALTER TABLE games ADD COLUMN steam_account_id TEXT;"),
    ),
    (
        6,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS legio_source_cache (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                manifest BLOB NOT NULL CHECK (length(manifest) BETWEEN 1 AND 2097152),
                fetched_at INTEGER NOT NULL CHECK (fetched_at >= 0)
             );",
        ),
    ),
    (
        7,
        Migration::Sql(
            "CREATE TABLE downloads (
                id TEXT PRIMARY KEY NOT NULL,
                steam_app_id INTEGER NOT NULL CHECK (steam_app_id BETWEEN 1 AND 4294967295),
                name TEXT NOT NULL,
                release_version TEXT NOT NULL,
                url TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                etag TEXT,
                size_bytes INTEGER NOT NULL CHECK (size_bytes > 0),
                downloaded_bytes INTEGER NOT NULL DEFAULT 0 CHECK (downloaded_bytes >= 0 AND downloaded_bytes <= size_bytes),
                speed_bps INTEGER NOT NULL DEFAULT 0,
                eta_seconds INTEGER,
                status TEXT NOT NULL CHECK (status IN ('queued', 'downloading', 'paused', 'waiting', 'failed', 'downloaded', 'cancelled')),
                error TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
             );
             CREATE INDEX downloads_status_idx ON downloads (status, created_at);",
        ),
    ),
    (
        8,
        Migration::Sql(
            "ALTER TABLE downloads ADD COLUMN staged_path TEXT;
             CREATE TABLE downloads_v8 (
                id TEXT PRIMARY KEY NOT NULL,
                steam_app_id INTEGER NOT NULL CHECK (steam_app_id BETWEEN 1 AND 4294967295),
                name TEXT NOT NULL,
                release_version TEXT NOT NULL,
                url TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                etag TEXT,
                size_bytes INTEGER NOT NULL CHECK (size_bytes > 0),
                downloaded_bytes INTEGER NOT NULL DEFAULT 0 CHECK (downloaded_bytes >= 0 AND downloaded_bytes <= size_bytes),
                speed_bps INTEGER NOT NULL DEFAULT 0,
                eta_seconds INTEGER,
                status TEXT NOT NULL CHECK (status IN ('queued', 'downloading', 'paused', 'waiting', 'failed', 'downloaded', 'staging', 'staged', 'cancelled')),
                error TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                staged_path TEXT
             );
             INSERT INTO downloads_v8 SELECT id, steam_app_id, name, release_version, url, sha256, etag, size_bytes, downloaded_bytes, speed_bps, eta_seconds, status, error, created_at, updated_at, staged_path FROM downloads;
             DROP TABLE downloads;
             ALTER TABLE downloads_v8 RENAME TO downloads;
             CREATE INDEX downloads_status_idx ON downloads (status, created_at);",
        ),
    ),
    (
        9,
        Migration::Sql(
            "ALTER TABLE games ADD COLUMN executable_path TEXT;
             CREATE UNIQUE INDEX games_executable_path_idx ON games (executable_path) WHERE executable_path IS NOT NULL;",
        ),
    ),
    (
        10,
        Migration::Sql(
            "ALTER TABLE downloads ADD COLUMN final_path TEXT;
             ALTER TABLE downloads ADD COLUMN executable_relative TEXT;
             ALTER TABLE downloads ADD COLUMN install_token TEXT;
             CREATE TABLE downloads_v10 (
                id TEXT PRIMARY KEY NOT NULL,
                steam_app_id INTEGER NOT NULL CHECK (steam_app_id BETWEEN 1 AND 4294967295),
                name TEXT NOT NULL,
                release_version TEXT NOT NULL,
                url TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                etag TEXT,
                size_bytes INTEGER NOT NULL CHECK (size_bytes > 0),
                downloaded_bytes INTEGER NOT NULL DEFAULT 0 CHECK (downloaded_bytes >= 0 AND downloaded_bytes <= size_bytes),
                speed_bps INTEGER NOT NULL DEFAULT 0,
                eta_seconds INTEGER,
                status TEXT NOT NULL CHECK (status IN ('queued', 'downloading', 'paused', 'waiting', 'failed', 'downloaded', 'staging', 'staged', 'finalizing', 'installed', 'cancelled')),
                error TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                staged_path TEXT,
                final_path TEXT,
                executable_relative TEXT,
                install_token TEXT
             );
             INSERT INTO downloads_v10 SELECT id, steam_app_id, name, release_version, url, sha256, etag, size_bytes, downloaded_bytes, speed_bps, eta_seconds, status, error, created_at, updated_at, staged_path, final_path, executable_relative, install_token FROM downloads;
             DROP TABLE downloads;
             ALTER TABLE downloads_v10 RENAME TO downloads;
             CREATE INDEX downloads_status_idx ON downloads (status, created_at);",
        ),
    ),
    (
        11,
        Migration::Sql(
            "CREATE TABLE compatibility_defaults (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                runner_path TEXT,
                prefix_root TEXT,
                arguments_before TEXT NOT NULL,
                arguments_after TEXT NOT NULL,
                working_directory TEXT,
                environment TEXT NOT NULL,
                dll_overrides TEXT NOT NULL
             );
             INSERT INTO compatibility_defaults
                (id, arguments_before, arguments_after, environment, dll_overrides)
             VALUES (1, '[]', '[]', '{}', '{}');
             CREATE TABLE game_compatibility_overrides (
                game_id TEXT PRIMARY KEY NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                runner_path TEXT,
                prefix_path TEXT,
                arguments_before TEXT,
                arguments_after TEXT,
                working_directory TEXT,
                environment TEXT,
                dll_overrides TEXT
             );",
        ),
    ),
    (
        12,
        Migration::Sql(
            "CREATE TABLE game_sessions (
                id INTEGER PRIMARY KEY,
                game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                started_at INTEGER NOT NULL,
                last_seen_at INTEGER NOT NULL,
                ended_at INTEGER,
                end_reason TEXT CHECK (end_reason IN ('finished', 'interrupted')),
                CHECK (last_seen_at >= started_at),
                CHECK (ended_at IS NULL OR ended_at >= started_at)
             );
             CREATE INDEX game_sessions_game_id_started_at_idx
                ON game_sessions (game_id, started_at);",
        ),
    ),
    (
        13,
        Migration::Sql(
            "CREATE TABLE game_native_launch_config (
                game_id TEXT PRIMARY KEY NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                arguments TEXT NOT NULL DEFAULT '[]',
                working_directory TEXT
             );",
        ),
    ),
    (
        14,
        Migration::Sql(
            r#"ALTER TABLE compatibility_defaults ADD COLUMN steam_runtime TEXT NOT NULL DEFAULT '"runner_default"';
               ALTER TABLE compatibility_defaults ADD COLUMN steam_overlay TEXT NOT NULL DEFAULT '"runner_default"';
               ALTER TABLE compatibility_defaults ADD COLUMN graphics_renderer TEXT NOT NULL DEFAULT '"runner_default"';
               ALTER TABLE compatibility_defaults ADD COLUMN wayland TEXT NOT NULL DEFAULT '"runner_default"';
               ALTER TABLE game_compatibility_overrides ADD COLUMN steam_runtime TEXT;
               ALTER TABLE game_compatibility_overrides ADD COLUMN steam_overlay TEXT;
               ALTER TABLE game_compatibility_overrides ADD COLUMN graphics_renderer TEXT;
               ALTER TABLE game_compatibility_overrides ADD COLUMN wayland TEXT;"#,
        ),
    ),
    (
        15,
        Migration::Sql(
            "ALTER TABLE compatibility_defaults
                ADD COLUMN debug_logging INTEGER NOT NULL DEFAULT 0
                CHECK (debug_logging IN (0, 1));
             ALTER TABLE game_compatibility_overrides
                ADD COLUMN debug_logging INTEGER
                CHECK (debug_logging IS NULL OR debug_logging IN (0, 1));",
        ),
    ),
    (
        16,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS game_steam_launch_config (
                game_id TEXT PRIMARY KEY NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                arguments TEXT NOT NULL DEFAULT '[]'
             );
             CREATE TABLE steam_details_cache_v16 (
                steam_app_id INTEGER PRIMARY KEY CHECK (steam_app_id BETWEEN 1 AND 4294967295),
                details TEXT NOT NULL CHECK (length(CAST(details AS BLOB)) BETWEEN 1 AND 524288),
                fetched_at INTEGER NOT NULL CHECK (fetched_at >= 0)
             );
             INSERT INTO steam_details_cache_v16 (steam_app_id, details, fetched_at)
             SELECT steam_app_id, details, fetched_at FROM steam_details_cache;
             DROP TABLE steam_details_cache;
             ALTER TABLE steam_details_cache_v16 RENAME TO steam_details_cache;",
        ),
    ),
    (
        17,
        Migration::AddColumn(
            "game_compatibility_overrides",
            "launch_via_steam",
            "INTEGER CHECK (launch_via_steam IS NULL OR launch_via_steam IN (0, 1))",
        ),
    ),
    (
        18,
        Migration::Sql(
            "ALTER TABLE compatibility_defaults DROP COLUMN steam_runtime;
             ALTER TABLE compatibility_defaults DROP COLUMN steam_overlay;
             ALTER TABLE game_compatibility_overrides DROP COLUMN steam_runtime;
             ALTER TABLE game_compatibility_overrides DROP COLUMN steam_overlay;",
        ),
    ),
    (
        19,
        Migration::AddColumn(
            "game_compatibility_overrides",
            "online_fix",
            "INTEGER CHECK (online_fix IS NULL OR online_fix IN (0, 1))",
        ),
    ),
    (20, Migration::Fn(migrate_v20)),
    (
        21,
        Migration::AddColumn("downloads", "queue_position", "INTEGER NOT NULL DEFAULT 0"),
    ),
    (22, Migration::Fn(migrate_v22)),
    (
        23,
        Migration::AddColumn(
            "game_native_launch_config",
            "environment",
            "TEXT NOT NULL DEFAULT '{}'",
        ),
    ),
    (
        24,
        Migration::AddColumn("game_compatibility_overrides", "linux_performance", "TEXT"),
    ),
    (
        25,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS download_sources (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL UNIQUE,
                manifest BLOB NOT NULL CHECK (length(manifest) BETWEEN 1 AND 2097152),
                fetched_at INTEGER NOT NULL CHECK (fetched_at >= 0),
                warning TEXT
             );
             DELETE FROM legio_source_cache;",
        ),
    ),
    (26, Migration::Fn(migrate_v26)),
    (27, Migration::Fn(migrate_v27)),
    (28, Migration::Fn(migrate_v28)),
    (
        29,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS hidden_games (
                game_id TEXT PRIMARY KEY NOT NULL REFERENCES games(id) ON DELETE CASCADE
             );",
        ),
    ),
    // Source caches now use a format-aware envelope.
    (30, Migration::Sql("")),
    (31, Migration::AddColumn("downloads", "mirror_plan", "TEXT")),
    (32, Migration::Fn(migrate_v32)),
    (
        33,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS link_checks (
                url TEXT PRIMARY KEY NOT NULL,
                size_bytes INTEGER,
                error TEXT,
                checked_at INTEGER NOT NULL
             );",
        ),
    ),
    (
        34,
        Migration::Sql(
            "ALTER TABLE game_transfers RENAME TO game_transfers_legacy;
             CREATE TABLE game_transfers (
                game_id TEXT PRIMARY KEY REFERENCES games(id) ON DELETE RESTRICT,
                source TEXT NOT NULL, destination TEXT NOT NULL, temporary TEXT NOT NULL,
                executable_relative TEXT NOT NULL,
                phase TEXT NOT NULL CHECK (phase IN ('prepared', 'moving', 'copied', 'committed'))
             );
             INSERT INTO game_transfers (game_id, source, destination, temporary, executable_relative, phase)
                SELECT game_id, source, destination, temporary, executable_relative, phase FROM game_transfers_legacy;
             DROP TABLE game_transfers_legacy;",
        ),
    ),
    (35, Migration::AddColumn("downloads", "library_id", "TEXT")),
    (
        36,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS mod_profiles (
                id TEXT PRIMARY KEY NOT NULL,
                game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                UNIQUE (game_id, name COLLATE NOCASE)
             );
             CREATE TABLE IF NOT EXISTS game_modding (
                game_id TEXT PRIMARY KEY NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                ecosystem_game_id TEXT NOT NULL,
                active_profile_id TEXT REFERENCES mod_profiles(id) ON DELETE SET NULL
             );
             CREATE TABLE IF NOT EXISTS mod_profile_mods (
                profile_id TEXT NOT NULL REFERENCES mod_profiles(id) ON DELETE CASCADE,
                full_name TEXT NOT NULL,
                version TEXT NOT NULL,
                enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
                online_source INTEGER NOT NULL CHECK (online_source IN (0, 1)),
                installed_at INTEGER NOT NULL,
                install_order INTEGER NOT NULL,
                PRIMARY KEY (profile_id, full_name)
             );
             CREATE TABLE IF NOT EXISTS mod_profile_files (
                profile_id TEXT NOT NULL REFERENCES mod_profiles(id) ON DELETE CASCADE,
                full_name TEXT NOT NULL,
                relative_path TEXT NOT NULL,
                PRIMARY KEY (profile_id, relative_path)
             );
             CREATE INDEX IF NOT EXISTS mod_profile_files_mod_idx
                ON mod_profile_files (profile_id, full_name);
             CREATE TABLE IF NOT EXISTS game_mod_deployed_files (
                game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                relative_path TEXT NOT NULL,
                PRIMARY KEY (game_id, relative_path)
             );",
        ),
    ),
    (
        37,
        Migration::AddColumn("mod_profile_mods", "dependencies", "TEXT"),
    ),
    (38, Migration::Fn(migrate_v38)),
    // Content key of the cached files of a mod imported from an archive.
    // Older local imports keep NULL and their name and version path.
    (
        39,
        Migration::AddColumn("mod_profile_mods", "local_cache_key", "TEXT"),
    ),
    (40, Migration::Fn(migrate_v40)),
    // Launch profiles: named overrides of a game's launch settings, plus the
    // profile each game launched last. A missing selection means the base settings.
    (
        41,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS launch_profiles (
                id TEXT PRIMARY KEY NOT NULL,
                game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 48),
                position INTEGER NOT NULL,
                overrides TEXT NOT NULL,
                UNIQUE (game_id, name COLLATE NOCASE)
             );
             CREATE TABLE IF NOT EXISTS game_last_launch_profile (
                game_id TEXT PRIMARY KEY NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                profile_id TEXT NOT NULL REFERENCES launch_profiles(id) ON DELETE CASCADE
             );",
        ),
    ),
    // Whether Legio starts Steam and waits for sign-in before a non-Steam game with a Steam App ID.
    (
        42,
        Migration::AddColumn(
            "games",
            "start_steam",
            "INTEGER NOT NULL DEFAULT 1 CHECK (start_steam IN (0, 1))",
        ),
    ),
    // The removed news feed kept its cache in the settings table.
    (
        43,
        Migration::Sql("DELETE FROM settings WHERE key = 'news_cache';"),
    ),
    (
        44,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS mod_profile_swaps (
                target_profile_id TEXT PRIMARY KEY NOT NULL REFERENCES mod_profiles(id) ON DELETE CASCADE,
                game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                built_profile_id TEXT NOT NULL,
                had_folder INTEGER NOT NULL CHECK (had_folder IN (0, 1)),
                phase TEXT NOT NULL CHECK (phase IN ('pending', 'committed'))
             );",
        ),
    ),
    (
        45,
        Migration::AddColumn(
            "mod_profiles",
            "is_staging",
            "INTEGER NOT NULL DEFAULT 0 CHECK (is_staging IN (0, 1))",
        ),
    ),
    (46, Migration::Fn(migrate_v46)),
    // Reconcile legacy sessions before enforcing a single live monitor per game.
    (
        47,
        Migration::Sql(
            "WITH open_sessions AS MATERIALIZED (
                 SELECT id, LEAD(started_at) OVER (PARTITION BY game_id ORDER BY started_at, id) AS next_start
                 FROM game_sessions WHERE ended_at IS NULL
             )
             UPDATE game_sessions SET end_reason = 'interrupted',
                 ended_at = MIN(last_seen_at, COALESCE(open_sessions.next_start, last_seen_at))
             FROM open_sessions WHERE game_sessions.id = open_sessions.id;
             CREATE UNIQUE INDEX IF NOT EXISTS game_sessions_one_open
                 ON game_sessions(game_id) WHERE ended_at IS NULL;",
        ),
    ),
    (
        48,
        Migration::Sql(
            "CREATE TABLE IF NOT EXISTS source_title_overrides (
                source_id TEXT NOT NULL REFERENCES download_sources(id) ON DELETE CASCADE,
                title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 512),
                steam_app_id INTEGER NOT NULL CHECK (steam_app_id BETWEEN 1 AND 4294967295),
                PRIMARY KEY (source_id, title)
             );",
        ),
    ),
    (
        49,
        Migration::Sql(
            "CREATE TABLE game_sessions_v49 (
                id INTEGER PRIMARY KEY,
                game_id TEXT REFERENCES games(id) ON DELETE SET NULL,
                historical_game_id TEXT,
                game_name TEXT,
                steam_app_id INTEGER CHECK (steam_app_id IS NULL OR steam_app_id > 0),
                started_at INTEGER NOT NULL,
                last_seen_at INTEGER NOT NULL,
                ended_at INTEGER,
                end_reason TEXT CHECK (end_reason IN ('finished', 'interrupted')),
                CHECK (last_seen_at >= started_at),
                CHECK (ended_at IS NULL OR ended_at >= started_at)
             );
             INSERT INTO game_sessions_v49 (id, game_id, historical_game_id, game_name, steam_app_id, started_at, last_seen_at, ended_at, end_reason)
             SELECT s.id, s.game_id, s.game_id, COALESCE(g.name_override, g.automatic_name), g.steam_app_id,
                    s.started_at, s.last_seen_at, s.ended_at, s.end_reason
             FROM game_sessions s LEFT JOIN games g ON g.id = s.game_id;
             DROP TABLE game_sessions;
             ALTER TABLE game_sessions_v49 RENAME TO game_sessions;
             CREATE INDEX game_sessions_game_id_started_at_idx
                ON game_sessions (game_id, started_at);
             CREATE INDEX game_sessions_started_at_ended_at_idx
                ON game_sessions (started_at, ended_at);
             CREATE UNIQUE INDEX game_sessions_one_open
                ON game_sessions (game_id) WHERE ended_at IS NULL AND game_id IS NOT NULL;",
        ),
    ),
    (
        50,
        Migration::AddColumn(
            "mod_profiles",
            "staging_kind",
            "TEXT CHECK (staging_kind IN ('update', 'import'))",
        ),
    ),
    (
        51,
        Migration::AddColumn("download_sources", "http_validators", "TEXT"),
    ),
    (
        52,
        // NULL until a transfer records its policy.
        Migration::AddColumn(
            "downloads",
            "hash_required",
            "INTEGER CHECK (hash_required IN (0, 1))",
        ),
    ),
];

pub(super) fn migrate(connection: &Connection) -> Result<(), String> {
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(database_error)?;
    if version > SCHEMA_VERSION {
        return Err(format!(
            "local database schema version {version} is newer than this Legio build supports"
        ));
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }

    let transaction = connection.unchecked_transaction().map_err(database_error)?;
    for &(target, migration) in MIGRATIONS {
        if version >= target {
            continue;
        }
        match migration {
            Migration::Sql(sql) => {
                if !sql.is_empty() {
                    transaction.execute_batch(sql).map_err(database_error)?;
                }
            }
            Migration::AddColumn(table, column, definition) => {
                add_column_if_missing(&transaction, table, column, definition)?;
            }
            Migration::Fn(run) => run(&transaction)?,
        }
        transaction
            .pragma_update(None, "user_version", target)
            .map_err(database_error)?;
    }
    transaction.commit().map_err(database_error)
}

fn has_column(transaction: &Transaction<'_>, table: &str, column: &str) -> Result<bool, String> {
    transaction
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1)"),
            [column],
            |row| row.get(0),
        )
        .map_err(database_error)
}

fn add_column_if_missing(
    transaction: &Transaction<'_>,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<bool, String> {
    if has_column(transaction, table, column)? {
        return Ok(false);
    }
    transaction
        .execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition};"
        ))
        .map_err(database_error)?;
    Ok(true)
}

fn migrate_v20(transaction: &Transaction<'_>) -> Result<(), String> {
    add_column_if_missing(
        transaction,
        "downloads",
        "source_verified",
        "INTEGER NOT NULL DEFAULT 1 CHECK (source_verified IN (0, 1))",
    )?;
    let bytes: Option<Vec<u8>> = transaction
        .query_row(
            "SELECT manifest FROM legio_source_cache WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    if let Some(bytes) = bytes {
        match crate::legio_source::parse_manifest(&bytes) {
            Ok(manifest) => {
                for entry in manifest.unverified {
                    transaction
                        .execute(
                            "UPDATE downloads SET source_verified = 0 WHERE steam_app_id = ?1 AND url = ?2 AND release_version = ?3",
                            params![entry.steam_app_id, entry.download.url, entry.release.version],
                        )
                        .map_err(database_error)?;
                }
            }
            Err(error) => crate::application_log::failure("classify_download_sources", error),
        }
    }
    Ok(())
}

fn migrate_v22(transaction: &Transaction<'_>) -> Result<(), String> {
    add_column_if_missing(transaction, "games", "installation_root", "TEXT")?;
    if !has_column(transaction, "steam_details_cache", "language")? {
        transaction
            .execute_batch(
                "ALTER TABLE steam_details_cache RENAME TO steam_details_legacy;
                 CREATE TABLE steam_details_cache (steam_app_id INTEGER NOT NULL, details TEXT NOT NULL, fetched_at INTEGER NOT NULL, language TEXT NOT NULL DEFAULT 'en' CHECK (language IN ('it', 'en')), PRIMARY KEY (steam_app_id, language));
                 INSERT INTO steam_details_cache (steam_app_id, details, fetched_at) SELECT steam_app_id, details, fetched_at FROM steam_details_legacy;
                 DROP TABLE steam_details_legacy;",
            )
            .map_err(database_error)?;
    }
    transaction
        .execute_batch(
            "UPDATE games SET installation_root = (SELECT final_path FROM downloads WHERE downloads.id = games.id AND status = 'installed') WHERE installation_root IS NULL;
             CREATE TABLE IF NOT EXISTS game_transfers (
                game_id TEXT PRIMARY KEY REFERENCES games(id) ON DELETE RESTRICT,
                source TEXT NOT NULL, destination TEXT NOT NULL, temporary TEXT NOT NULL,
                executable_relative TEXT NOT NULL,
                phase TEXT NOT NULL CHECK (phase IN ('prepared', 'copied', 'committed'))
             );",
        )
        .map_err(database_error)
}

fn migrate_v26(transaction: &Transaction<'_>) -> Result<(), String> {
    for (column, definition) in [
        ("source_id", "TEXT"),
        ("source_entry_id", "TEXT"),
        ("target_game_id", "TEXT"),
        ("pause_reason", "TEXT"),
        ("manual_override", "INTEGER NOT NULL DEFAULT 0"),
        ("automatic_update", "INTEGER NOT NULL DEFAULT 0"),
        ("interrupted_by_game", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        add_column_if_missing(transaction, "downloads", column, definition)?;
    }
    transaction
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS game_source_installs (
                game_id TEXT PRIMARY KEY REFERENCES games(id) ON DELETE CASCADE,
                source_id TEXT NOT NULL, entry_id TEXT,
                installed_version TEXT NOT NULL, accepted_unverified INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS game_update_journals (
                job_id TEXT PRIMARY KEY REFERENCES downloads(id) ON DELETE RESTRICT,
                game_id TEXT NOT NULL REFERENCES games(id) ON DELETE RESTRICT,
                target TEXT NOT NULL, backup TEXT NOT NULL, manifest TEXT NOT NULL,
                committed INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS downloads_update_target ON downloads(target_game_id, status);
             CREATE UNIQUE INDEX IF NOT EXISTS downloads_active_update ON downloads(target_game_id) WHERE target_game_id IS NOT NULL AND status NOT IN ('installed','cancelled');",
        )
        .map_err(database_error)
}

fn migrate_v27(transaction: &Transaction<'_>) -> Result<(), String> {
    for (table, column, definition) in [
        ("games", "archive_layout", "TEXT NOT NULL DEFAULT 'direct'"),
        ("games", "playtime_adjustment", "INTEGER NOT NULL DEFAULT 0"),
        ("download_sources", "url_sha256", "TEXT"),
        ("game_source_installs", "source_sha256", "TEXT"),
    ] {
        add_column_if_missing(transaction, table, column, definition)?;
    }
    let installs: Vec<(String, String)> = {
        let mut query = transaction
            .prepare("SELECT id, installation_root FROM games WHERE installation_root IS NOT NULL")
            .map_err(database_error)?;
        query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(database_error)?
            .collect::<Result<_, _>>()
            .map_err(database_error)?
    };
    for (id, root) in installs {
        if Path::new(&root)
            .file_name()
            .is_some_and(|name| name == id.as_str())
        {
            transaction
                .execute(
                    "UPDATE games SET archive_layout = 'legacy' WHERE id = ?1",
                    [&id],
                )
                .map_err(database_error)?;
        }
    }
    let sources: Vec<(String, String)> = {
        let mut query = transaction
            .prepare("SELECT id, url FROM download_sources")
            .map_err(database_error)?;
        query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(database_error)?
            .collect::<Result<_, _>>()
            .map_err(database_error)?
    };
    for (id, url) in sources {
        let hash = crate::game_library::source_hash(&url)?;
        transaction
            .execute(
                "UPDATE download_sources SET url_sha256 = ?2 WHERE id = ?1",
                params![id, hash],
            )
            .map_err(database_error)?;
    }
    transaction
        .execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS download_sources_hash ON download_sources(url_sha256);
             UPDATE game_source_installs SET source_sha256 = (SELECT url_sha256 FROM download_sources s WHERE s.id = source_id) WHERE source_sha256 IS NULL;
             CREATE TABLE IF NOT EXISTS game_libraries (id TEXT PRIMARY KEY, root TEXT NOT NULL UNIQUE, dirty INTEGER NOT NULL DEFAULT 1, warning TEXT, manifest_hash TEXT);",
        )
        .map_err(database_error)?;
    for event in ["INSERT", "UPDATE", "DELETE"] {
        let records: &[&str] = match event {
            "INSERT" => &["NEW"],
            "DELETE" => &["OLD"],
            _ => &["OLD", "NEW"],
        };
        let roots = records
            .iter()
            .map(|record| {
                format!(
                    "substr(replace({record}.installation_root, char(92), '/'),1,length(replace(root,char(92),'/'))+1)=replace(root,char(92),'/')||'/'"
                )
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        transaction
            .execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS library_dirty_games_{event} AFTER {event} ON games BEGIN UPDATE game_libraries SET dirty=dirty+1 WHERE {roots}; END;"
            ))
            .map_err(database_error)?;
        let games = records
            .iter()
            .map(|record| format!("g.id={record}.game_id"))
            .collect::<Vec<_>>()
            .join(" OR ");
        transaction
            .execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS library_dirty_game_source_installs_{event} AFTER {event} ON game_source_installs BEGIN UPDATE game_libraries SET dirty=dirty+1 WHERE EXISTS(SELECT 1 FROM games g WHERE ({games}) AND substr(replace(g.installation_root,char(92),'/'),1,length(replace(root,char(92),'/'))+1)=replace(root,char(92),'/')||'/'); END;"
            ))
            .map_err(database_error)?;
    }
    Ok(())
}

fn migrate_v28(transaction: &Transaction<'_>) -> Result<(), String> {
    for (table, columns) in [
        (
            "games",
            &[
                "automatic_name",
                "name_override",
                "installation_root",
                "executable_path",
                "steam_app_id",
                "steam_install_path",
                "archive_layout",
            ][..],
        ),
        (
            "game_source_installs",
            &[
                "game_id",
                "source_id",
                "source_sha256",
                "entry_id",
                "installed_version",
            ][..],
        ),
    ] {
        let changed = columns
            .iter()
            .map(|name| format!("OLD.{name} IS NOT NEW.{name}"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let affected = if table == "games" {
            "substr(replace(OLD.installation_root,char(92),'/'),1,length(replace(root,char(92),'/'))+1)=replace(root,char(92),'/')||'/' OR substr(replace(NEW.installation_root,char(92),'/'),1,length(replace(root,char(92),'/'))+1)=replace(root,char(92),'/')||'/'".to_owned()
        } else {
            "EXISTS(SELECT 1 FROM games g WHERE (g.id=OLD.game_id OR g.id=NEW.game_id) AND substr(replace(g.installation_root,char(92),'/'),1,length(replace(root,char(92),'/'))+1)=replace(root,char(92),'/')||'/')".to_owned()
        };
        transaction
            .execute_batch(&format!(
                "DROP TRIGGER IF EXISTS library_dirty_{table}_UPDATE; CREATE TRIGGER library_dirty_{table}_UPDATE AFTER UPDATE OF {} ON {table} WHEN {changed} BEGIN UPDATE game_libraries SET dirty=dirty+1 WHERE {affected}; END;",
                columns.join(",")
            ))
            .map_err(database_error)?;
    }
    Ok(())
}

fn migrate_v32(transaction: &Transaction<'_>) -> Result<(), String> {
    if add_column_if_missing(transaction, "downloads", "published_size_bytes", "INTEGER")? {
        transaction
            .execute_batch(
                "UPDATE downloads SET published_size_bytes = size_bytes WHERE mirror_plan IS NULL;",
            )
            .map_err(database_error)?;
    }
    transaction
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS game_uninstalls (game_id TEXT PRIMARY KEY NOT NULL REFERENCES games(id) ON DELETE CASCADE, installation_root TEXT NOT NULL);",
        )
        .map_err(database_error)
}

fn migrate_v38(transaction: &Transaction<'_>) -> Result<(), String> {
    // SQLite cannot alter a CHECK constraint, so rebuild the table.
    // Nothing references download_sources by foreign key.
    transaction
        .execute_batch(&format!(
            "CREATE TABLE download_sources_new (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL UNIQUE,
                manifest BLOB NOT NULL CHECK (length(manifest) BETWEEN 1 AND {max_manifest_bytes}),
                fetched_at INTEGER NOT NULL CHECK (fetched_at >= 0),
                warning TEXT,
                url_sha256 TEXT
            );
            INSERT INTO download_sources_new (id, url, manifest, fetched_at, warning, url_sha256)
                SELECT id, url, manifest, fetched_at, warning, url_sha256 FROM download_sources;
            DROP TABLE download_sources;
            ALTER TABLE download_sources_new RENAME TO download_sources;
            CREATE UNIQUE INDEX download_sources_hash ON download_sources(url_sha256);",
            // Must match source_catalog::encode_cache.
            max_manifest_bytes = crate::source_catalog::MAX_CACHE_BYTES
        ))
        .map_err(database_error)
}

fn migrate_v40(transaction: &Transaction<'_>) -> Result<(), String> {
    // Library organization: favorites, play status, insertion time and collections.
    // Existing games keep a NULL added_at because their insertion time is unknown.
    for (column, definition) in [
        (
            "favorite",
            "INTEGER NOT NULL DEFAULT 0 CHECK (favorite IN (0, 1))",
        ),
        (
            "play_status",
            "TEXT NOT NULL DEFAULT 'none' CHECK (play_status IN ('none', 'backlog', 'playing', 'completed', 'on_hold', 'dropped'))",
        ),
        ("added_at", "INTEGER"),
    ] {
        add_column_if_missing(transaction, "games", column, definition)?;
    }
    transaction
        .execute_batch(
            "CREATE TRIGGER IF NOT EXISTS games_added_at AFTER INSERT ON games
             WHEN NEW.added_at IS NULL BEGIN
                UPDATE games SET added_at = CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)
                WHERE id = NEW.id;
             END;
             CREATE TABLE IF NOT EXISTS collections (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
                position INTEGER NOT NULL,
                UNIQUE (name COLLATE NOCASE)
             );
             CREATE TABLE IF NOT EXISTS collection_games (
                collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
                game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                PRIMARY KEY (collection_id, game_id)
             );
             CREATE INDEX IF NOT EXISTS collection_games_game_idx ON collection_games (game_id);",
        )
        .map_err(database_error)
}

fn migrate_v46(tx: &Transaction<'_>) -> Result<(), String> {
    if !add_column_if_missing(tx, "mod_profile_files", "path_key", "TEXT")? {
        return Ok(());
    }
    // SQLite NOCASE is ASCII-only. Backfill with the same rule as the planner.
    let mut read = tx
        .prepare("SELECT rowid, relative_path FROM mod_profile_files")
        .map_err(database_error)?;
    let rows = read
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(database_error)?;
    let mut write = tx
        .prepare("UPDATE mod_profile_files SET path_key = ?2 WHERE rowid = ?1")
        .map_err(database_error)?;
    for (row, path) in rows {
        write
            .execute(params![row, crate::modding::paths::profile_path_key(&path)])
            .map_err(database_error)?;
    }
    // Preserve all conflicting owners. A NULL key blocks mutation of that
    // profile instead of picking a winner or preventing the app from opening.
    tx.execute_batch(
        "UPDATE mod_profile_files SET path_key = NULL
         WHERE (profile_id, path_key) IN (
            SELECT profile_id, path_key FROM mod_profile_files
            GROUP BY profile_id, path_key HAVING COUNT(*) > 1
         );
         CREATE UNIQUE INDEX mod_profile_files_path_key ON mod_profile_files(profile_id, path_key);
         CREATE TRIGGER mod_profile_files_require_key BEFORE INSERT ON mod_profile_files
         WHEN NEW.path_key IS NULL BEGIN
            SELECT RAISE(ABORT, 'Mod file ownership key is required');
         END;",
    )
    .map_err(database_error)
}
