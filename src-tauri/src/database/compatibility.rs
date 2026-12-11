use super::*;

impl Database {
    pub fn steam_launch_config(&self, game_id: &str) -> Result<SteamLaunchConfig, String> {
        let game = self.game(game_id)?;
        if game.steam_install_path.is_none() {
            return Err("Steam launch settings require a Steam-managed game".to_owned());
        }
        self.with_connection(|connection| {
            let arguments: Option<String> = connection
                .query_row(
                    "SELECT arguments FROM game_steam_launch_config WHERE game_id = ?1",
                    [game.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(database_error)?;
            arguments.map_or_else(
                || Ok(SteamLaunchConfig::default()),
                |arguments| {
                    serde_json::from_str(&arguments)
                        .map(|arguments| SteamLaunchConfig { arguments })
                        .map_err(|error| {
                            format!("stored Steam launch arguments are invalid: {error}")
                        })
                },
            )
        })
    }

    pub fn save_steam_launch_config(
        &self,
        game_id: &str,
        config: SteamLaunchConfig,
    ) -> Result<SteamLaunchConfig, String> {
        let game = self.game(game_id)?;
        if game.steam_install_path.is_none() {
            return Err("Steam launch settings require a Steam-managed game".to_owned());
        }
        if config
            .arguments
            .iter()
            .any(|argument| argument.contains('\0'))
        {
            return Err("Steam launch arguments cannot contain null characters".to_owned());
        }
        let arguments = encode_json(&config.arguments, "Steam launch arguments")?;
        self.with_connection(|connection| {
            connection
                .execute(
                    "INSERT INTO game_steam_launch_config (game_id, arguments) VALUES (?1, ?2)
                     ON CONFLICT(game_id) DO UPDATE SET arguments = excluded.arguments",
                    params![game.id, arguments],
                )
                .map_err(database_error)?;
            Ok(config)
        })
    }

    pub fn native_launch_config(&self, game_id: &str) -> Result<NativeLaunchConfig, String> {
        let game_id = parse_game_id(game_id)?;
        self.with_connection(|connection| {
            let exists: bool = connection
                .query_row("SELECT EXISTS(SELECT 1 FROM games WHERE id = ?1)", [&game_id], |row| row.get(0))
                .map_err(database_error)?;
            if !exists {
                return Err("game was not found".to_owned());
            }
            let config: Option<(String, Option<String>, String)> = connection
                .query_row(
                    "SELECT arguments, working_directory, environment FROM game_native_launch_config WHERE game_id = ?1",
                    [&game_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(database_error)?;
            config.map_or_else(
                || Ok(NativeLaunchConfig::default()),
                |(arguments, working_directory, environment)| {
                    let arguments = serde_json::from_str(&arguments)
                        .map_err(|error| format!("stored native launch arguments are invalid: {error}"))?;
                    let environment = decode_json(&environment, "native launch environment")?;
                    Ok(NativeLaunchConfig { arguments, working_directory, environment })
                },
            )
        })
    }

    pub fn save_native_launch_config(
        &self,
        game_id: &str,
        config: NativeLaunchConfig,
    ) -> Result<NativeLaunchConfig, String> {
        let game_id = parse_game_id(game_id)?;
        if config
            .arguments
            .iter()
            .any(|argument| argument.contains('\0'))
            || config
                .working_directory
                .as_deref()
                .is_some_and(|path| path.contains('\0'))
        {
            return Err(
                "Native launch settings contain an invalid argument, path, or environment variable"
                    .to_owned(),
            );
        }
        crate::game_process::validate_environment_variables(
            &config.environment,
            "Launch environment",
        )?;
        let arguments = encode_json(&config.arguments, "native launch arguments")?;
        let environment = encode_json(&config.environment, "native launch environment")?;
        self.with_connection(|connection| {
            let changed = connection.execute(
                "INSERT INTO game_native_launch_config (game_id, arguments, working_directory, environment)
                 SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM games WHERE id = ?1)
                 ON CONFLICT(game_id) DO UPDATE SET arguments = excluded.arguments, working_directory = excluded.working_directory, environment = excluded.environment",
                params![game_id, arguments, config.working_directory, environment],
            ).map_err(database_error)?;
            if changed == 0 { return Err("game was not found".to_owned()); }
            Ok(config)
        })
    }

    /// Loads the global compatibility defaults, or their empty defaults on a new database.
    pub fn compatibility_defaults(&self) -> Result<CompatibilityDefaults, String> {
        self.with_connection(load_compatibility_defaults)
    }

    /// Resolves global defaults and per-game overrides in one database read.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn effective_compatibility_config(
        &self,
        game_id: &str,
    ) -> Result<EffectiveCompatibilityConfig, String> {
        let game_id = parse_game_id(game_id)?;
        self.with_connection(|connection| {
            let defaults = load_compatibility_defaults(connection)?;
            let overrides = load_game_compatibility_overrides(connection, &game_id)?;
            Ok(merge_compatibility_config(defaults, overrides))
        })
    }

    /// Saves the global compatibility defaults.
    pub fn save_compatibility_defaults(
        &self,
        mut defaults: CompatibilityDefaults,
    ) -> Result<CompatibilityDefaults, String> {
        defaults.prefix_root =
            normalize_prefix_path(defaults.prefix_root)?.filter(|path| !path.is_empty());
        #[cfg(target_os = "linux")]
        crate::game_lifecycle::validate_saved_compatibility(
            &defaults.environment,
            &defaults.dll_overrides,
            defaults.debug_logging,
        )?;
        let arguments_before = encode_json(&defaults.arguments_before, "compatibility setting")?;
        let arguments_after = encode_json(&defaults.arguments_after, "compatibility setting")?;
        let environment = encode_json(&defaults.environment, "compatibility setting")?;
        let dll_overrides = encode_json(&defaults.dll_overrides, "compatibility setting")?;
        let graphics_renderer = encode_json(&defaults.graphics_renderer, "compatibility setting")?;
        let wayland = encode_json(&defaults.wayland, "compatibility setting")?;
        self.with_connection(|connection| {
            connection
                .execute(
                    "INSERT INTO compatibility_defaults
                        (id, runner_path, prefix_root, arguments_before,
                         arguments_after, working_directory, environment, dll_overrides,
                         graphics_renderer, wayland, debug_logging)
                     VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(id) DO UPDATE SET
                        runner_path = excluded.runner_path,
                        prefix_root = excluded.prefix_root,
                        arguments_before = excluded.arguments_before,
                        arguments_after = excluded.arguments_after,
                        working_directory = excluded.working_directory,
                        environment = excluded.environment,
                        dll_overrides = excluded.dll_overrides,
                        graphics_renderer = excluded.graphics_renderer,
                        wayland = excluded.wayland,
                        debug_logging = excluded.debug_logging",
                    params![
                        defaults.runner_path,
                        defaults.prefix_root,
                        arguments_before,
                        arguments_after,
                        defaults.working_directory,
                        environment,
                        dll_overrides,
                        graphics_renderer,
                        wayland,
                        defaults.debug_logging
                    ],
                )
                .map_err(database_error)?;
            Ok(defaults)
        })
    }

    /// Loads a game's compatibility overrides. Missing fields inherit global defaults.
    pub fn game_compatibility_overrides(
        &self,
        game_id: &str,
    ) -> Result<GameCompatibilityOverrides, String> {
        let game_id = parse_game_id(game_id)?;
        self.with_connection(|connection| load_game_compatibility_overrides(connection, &game_id))
    }

    /// Replaces a game's compatibility overrides. `None` fields inherit defaults;
    /// empty collections are retained and explicitly clear inherited collections.
    pub fn save_game_compatibility_overrides(
        &self,
        game_id: &str,
        mut overrides: GameCompatibilityOverrides,
    ) -> Result<GameCompatibilityOverrides, String> {
        overrides.prefix_path = normalize_prefix_path(overrides.prefix_path)?;
        overrides.linux_performance.validate()?;
        #[cfg(not(target_os = "linux"))]
        if overrides.linux_performance != LinuxPerformance::default() {
            return Err("Linux performance options are available on Linux only".to_owned());
        }
        #[cfg(not(target_os = "linux"))]
        if overrides.launch_via_steam == Some(true) {
            return Err("Launch via Steam is available on Linux only".to_owned());
        }
        let game_id = parse_game_id(game_id)?;
        if overrides.launch_via_steam == Some(true) {
            let game = self.game(&game_id)?;
            if game.steam_install_path.is_some() {
                return Err("Launch via Steam requires a manually imported game".to_owned());
            }
        }
        #[cfg(target_os = "linux")]
        {
            let empty = BTreeMap::new();
            let debug_logging = match overrides.debug_logging {
                Some(enabled) => enabled,
                None => self.compatibility_defaults()?.debug_logging,
            };
            crate::game_lifecycle::validate_saved_compatibility(
                overrides.environment.as_ref().unwrap_or(&empty),
                overrides.dll_overrides.as_ref().unwrap_or(&empty),
                debug_logging,
            )?;
        }
        let arguments_before =
            encode_optional_json(&overrides.arguments_before, "compatibility setting")?;
        let arguments_after =
            encode_optional_json(&overrides.arguments_after, "compatibility setting")?;
        let environment = encode_optional_json(&overrides.environment, "compatibility setting")?;
        let dll_overrides =
            encode_optional_json(&overrides.dll_overrides, "compatibility setting")?;
        let graphics_renderer =
            encode_optional_json(&overrides.graphics_renderer, "compatibility setting")?;
        let wayland = encode_optional_json(&overrides.wayland, "compatibility setting")?;
        let linux_performance = encode_json(&overrides.linux_performance, "compatibility setting")?;
        self.with_connection(|connection| {
            let changed = connection
                .execute(
                    "INSERT INTO game_compatibility_overrides
                        (game_id, runner_path, prefix_path, arguments_before,
                         arguments_after, working_directory, environment, dll_overrides,
                         graphics_renderer, wayland, debug_logging, launch_via_steam, online_fix, linux_performance)
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14
                     WHERE EXISTS (SELECT 1 FROM games WHERE id = ?1)
                     ON CONFLICT(game_id) DO UPDATE SET
                        runner_path = excluded.runner_path,
                        prefix_path = excluded.prefix_path,
                        arguments_before = excluded.arguments_before,
                        arguments_after = excluded.arguments_after,
                        working_directory = excluded.working_directory,
                        environment = excluded.environment,
                        dll_overrides = excluded.dll_overrides,
                        graphics_renderer = excluded.graphics_renderer,
                        wayland = excluded.wayland,
                        debug_logging = excluded.debug_logging,
                        launch_via_steam = excluded.launch_via_steam,
                        online_fix = excluded.online_fix,
                        linux_performance = excluded.linux_performance",
                    params![
                        game_id,
                        overrides.runner_path,
                        overrides.prefix_path,
                        arguments_before,
                        arguments_after,
                        overrides.working_directory,
                        environment,
                        dll_overrides,
                        graphics_renderer,
                        wayland,
                        overrides.debug_logging,
                        overrides.launch_via_steam,
                        overrides.online_fix,
                        linux_performance
                    ],
                )
                .map_err(database_error)?;
            if changed == 0 {
                return Err("game was not found".to_owned());
            }
            Ok(overrides)
        })
    }
}

fn load_compatibility_defaults(connection: &Connection) -> Result<CompatibilityDefaults, String> {
    let (
        runner_path,
        prefix_root,
        arguments_before,
        arguments_after,
        working_directory,
        environment,
        dll_overrides,
        graphics_renderer,
        wayland,
        debug_logging,
    ) = connection
        .query_row(
            "SELECT runner_path, prefix_root, arguments_before,
                    arguments_after, working_directory, environment, dll_overrides,
                    graphics_renderer, wayland, debug_logging
             FROM compatibility_defaults WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, bool>(9)?,
                ))
            },
        )
        .map_err(database_error)?;
    Ok(CompatibilityDefaults {
        runner_path,
        prefix_root,
        arguments_before: decode_json(&arguments_before, "compatibility setting")?,
        arguments_after: decode_json(&arguments_after, "compatibility setting")?,
        working_directory,
        environment: decode_json(&environment, "compatibility setting")?,
        dll_overrides: decode_json(&dll_overrides, "compatibility setting")?,
        graphics_renderer: decode_json(&graphics_renderer, "compatibility setting")?,
        wayland: decode_json(&wayland, "compatibility setting")?,
        debug_logging,
    })
}

fn load_game_compatibility_overrides(
    connection: &Connection,
    game_id: &str,
) -> Result<GameCompatibilityOverrides, String> {
    let stored = connection
        .query_row(
            "SELECT o.runner_path, o.prefix_path, o.arguments_before,
                    o.arguments_after, o.working_directory, o.environment, o.dll_overrides,
                    o.graphics_renderer, o.wayland,
                    o.debug_logging, o.launch_via_steam, o.online_fix, o.linux_performance
             FROM games AS g
             LEFT JOIN game_compatibility_overrides AS o ON o.game_id = g.id
             WHERE g.id = ?1",
            [game_id],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<bool>>(9)?,
                    row.get::<_, Option<bool>>(10)?,
                    row.get::<_, Option<bool>>(11)?,
                    row.get::<_, Option<String>>(12)?,
                ))
            },
        )
        .optional()
        .map_err(database_error)?;
    let Some((
        runner_path,
        prefix_path,
        arguments_before,
        arguments_after,
        working_directory,
        environment,
        dll_overrides,
        graphics_renderer,
        wayland,
        debug_logging,
        launch_via_steam,
        online_fix,
        linux_performance,
    )) = stored
    else {
        return Err("game was not found".to_owned());
    };
    Ok(GameCompatibilityOverrides {
        runner_path,
        prefix_path,
        arguments_before: decode_optional_json(arguments_before, "compatibility setting")?,
        arguments_after: decode_optional_json(arguments_after, "compatibility setting")?,
        working_directory,
        environment: decode_optional_json(environment, "compatibility setting")?,
        dll_overrides: decode_optional_json(dll_overrides, "compatibility setting")?,
        graphics_renderer: decode_optional_json(graphics_renderer, "compatibility setting")?,
        wayland: decode_optional_json(wayland, "compatibility setting")?,
        debug_logging,
        launch_via_steam,
        online_fix,
        linux_performance: decode_optional_json(linux_performance, "compatibility setting")?
            .unwrap_or_default(),
    })
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn merge_compatibility_config(
    defaults: CompatibilityDefaults,
    overrides: GameCompatibilityOverrides,
) -> EffectiveCompatibilityConfig {
    let mut environment = defaults.environment;
    if let Some(override_values) = overrides.environment {
        if override_values.is_empty() {
            environment.clear();
        } else {
            environment.extend(override_values);
        }
    }

    let mut dll_overrides = defaults.dll_overrides;
    if let Some(override_values) = overrides.dll_overrides {
        if override_values.is_empty() {
            dll_overrides.clear();
        } else {
            dll_overrides.extend(override_values);
        }
    }

    EffectiveCompatibilityConfig {
        runner_path: overrides
            .runner_path
            .or(defaults.runner_path)
            .filter(|value| !value.is_empty()),
        prefix_root: defaults.prefix_root.filter(|value| !value.is_empty()),
        prefix_path: overrides.prefix_path.filter(|value| !value.is_empty()),
        arguments_before: overrides
            .arguments_before
            .unwrap_or(defaults.arguments_before),
        arguments_after: overrides
            .arguments_after
            .unwrap_or(defaults.arguments_after),
        working_directory: overrides
            .working_directory
            .filter(|value| !value.is_empty()),
        environment,
        dll_overrides,
        graphics_renderer: overrides
            .graphics_renderer
            .unwrap_or(defaults.graphics_renderer),
        wayland: overrides.wayland.unwrap_or(defaults.wayland),
        debug_logging: overrides.debug_logging.unwrap_or(defaults.debug_logging),
        online_fix: overrides.online_fix.unwrap_or(false),
        linux_performance: overrides.linux_performance,
    }
}

fn normalize_prefix_path(value: Option<String>) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    let value = value.trim();
    if value.is_empty() {
        return Ok(Some(String::new()));
    }
    let path = Path::new(value);
    if !path.is_absolute() || value.chars().any(char::is_control) {
        return Err(
            "Compatibility prefix paths must be absolute and contain no control characters"
                .to_owned(),
        );
    }
    let normalized = match fs::canonicalize(path) {
        Ok(path) => {
            if !path.is_dir() {
                return Err("Compatibility prefix path is not a directory".to_owned());
            }
            path
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => path.components().collect(),
        Err(error) => {
            return Err(format!(
                "Could not resolve compatibility prefix path: {error}"
            ));
        }
    };
    Ok(Some(normalized.to_string_lossy().into_owned()))
}
