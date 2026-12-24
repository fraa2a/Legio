#[cfg(not(any(target_os = "linux", windows)))]
compile_error!("Legio supports Linux and Windows only");

use tauri::{
    Emitter, Manager,
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

mod app_profile;
mod app_update;
mod appearance;
mod application_log;
pub mod archive_install;
mod archive_parts;
mod artwork_display;
mod artwork_publication;
mod artwork_scheduler;
mod atomic_file;
mod background_process;
mod buzzheavier;
mod catalog;
mod changelog;
mod cli;
mod commands;
#[cfg(target_os = "linux")]
mod compatibility_logs;
#[cfg(target_os = "linux")]
mod compatibility_options;
mod data_transfer;
mod database;
mod database_recovery;
mod desktop_shortcuts;
mod diagnostics;
mod discord_presence;
mod disk_usage;
mod download_policy;
mod download_queue;
mod download_resolver;
mod download_selection;
mod download_space;
mod filesystem_copy;
mod finalize_install;
mod folder_size;
mod game_artwork;
mod game_library;
mod game_lifecycle;
mod game_process;
mod game_transfer;
mod game_uninstall;
mod game_updates;
mod gofile;
mod hydra_source;
mod identification_control;
mod image_format;
mod image_response;
mod image_trim;
mod installed_folder;
#[cfg(target_os = "linux")]
mod launch_environment;
mod launch_journal;
mod launcher_import;
pub mod legio_source;
mod legio_source_cache;
mod library_manifest;
mod link_check;
#[cfg(target_os = "linux")]
mod linux_performance;
mod local_source;
mod locale;
mod manual_import;
mod modding;
#[cfg(target_os = "linux")]
mod native_rendering;
mod network;
mod one_fichier;
mod online_fix;
mod overlay_update;
mod playtime_activity;
mod playtime_recap;
#[cfg(target_os = "linux")]
mod process_output;
#[cfg(target_os = "linux")]
mod proton_runtime;
mod protondb;
mod public_address;
mod queue_shutdown;
mod rotating_log;
mod runner_discovery;
#[cfg(any(target_os = "linux", test))]
mod scheme_handler;
mod secret_store;
mod settings;
mod sha256;
mod source_catalog;
mod source_links;
mod source_matching;
mod source_search;
mod startup;
mod startup_recovery;
mod steam_assets;
mod steam_details;
mod steam_import;
mod steam_local;
mod steam_pics;
mod steam_process;
mod steam_shortcuts;
mod steam_shortcuts_export;
mod steam_switch;
mod steam_vdf;
mod steamgriddb;
mod support_bundle;
#[cfg(test)]
mod test_support;
mod tray_menu;
#[cfg(target_os = "linux")]
mod webkit_features;
#[cfg(any(windows, test))]
mod webview_diagnostics;
mod window_scale;

use modding::{
    cache_management, catalog_commands, config_files, exchange_commands, install_commands, launch,
    link_registration, mod_icons, mod_links, package_document, package_page, profile_commands,
    support_report,
};

struct TrayAvailable(bool);
pub(crate) struct CloseToTray(pub(crate) std::sync::atomic::AtomicBool);
struct LaunchEvents(tauri::async_runtime::JoinHandle<()>);
struct TrayMenuUpdates(tauri::async_runtime::JoinHandle<()>);
struct DownloadEvents(tauri::async_runtime::JoinHandle<()>);
#[derive(Default)]
pub(crate) struct StartupLaunch {
    pub game_id: Option<String>,
    pub error: std::sync::Mutex<Option<String>>,
}

pub fn run() -> tauri::Result<()> {
    let mut context = tauri::generate_context!();
    app_profile::configure(context.config_mut(), tauri::is_dev());
    let command = match cli::requested_command(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(error) => std::process::exit(cli::report_error(&error)),
    };
    if command == Some(cli::Command::List) {
        std::process::exit(cli::run_list(&context.config().identifier));
    }
    let log = application_log::initialize(context.config());
    log.record("info", "startup", None, None, true);
    let result = run_application(context, command, log.clone());
    if let Err(error) = &result {
        log.record(
            "error",
            "startup_failure",
            Some(&error.to_string()),
            None,
            true,
        );
    }
    result
}

fn run_application(
    mut context: tauri::Context<tauri::Wry>,
    command: Option<cli::Command>,
    log: application_log::ApplicationLog,
) -> tauri::Result<()> {
    let stop_requested = matches!(command, Some(cli::Command::Stop(_)));
    let shortcut_game_id = match command {
        Some(cli::Command::Launch(id)) => Some(id),
        _ => None,
    };
    if let Some(window) = context
        .config_mut()
        .app
        .windows
        .iter_mut()
        .find(|window| window.label == "main")
    {
        window.transparent = appearance::supports_transparency();
    }

    tauri::Builder::default()
        .manage(log)
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            let handle = app.clone();
            if let Err(error) = app.run_on_main_thread(move || {
                let command =
                    cli::requested_command(args.iter().skip(1).map(std::ffi::OsString::from));
                if !matches!(
                    command,
                    Ok(Some(cli::Command::Stop(_) | cli::Command::Launch(_)))
                ) {
                    show_main_window(&handle);
                }
                if let Err(error) = source_links::forward(&handle, &args) {
                    application_log::failure("forward_source_link", error);
                }
                if let Err(error) = mod_links::forward(&handle, &args) {
                    application_log::failure("forward_mod_link", error);
                }
                match command {
                    Ok(Some(cli::Command::Launch(id))) => launch_shortcut(&handle, id, false),
                    Ok(Some(cli::Command::Stop(id))) => stop_game(&handle, id),
                    Ok(Some(cli::Command::List) | None) => {}
                    Err(error) => application_log::failure("forward_command", error),
                }
            }) {
                application_log::failure("forward_instance", error);
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(move |app| {
            if stop_requested {
                // Reaching setup means no other instance is running, so no game can be stopped.
                std::process::exit(cli::report_error("Legio is not running"));
            }
            setup_links(app);
            let app_data_dir = app.path().app_data_dir()?;
            gofile::initialize(app_data_dir.clone());
            let mut recovery_timings = startup_recovery::RecoveryTimings::default();
            let import_failure = match startup_recovery::RecoveryTimings::measure(
                Some(&mut recovery_timings),
                "staged_import",
                || data_transfer::apply_staged_import(&app_data_dir),
                |result| usize::from(matches!(result, Ok(true))),
            ) {
                Ok(_) => None,
                Err(data_transfer::ImportStartupError::NotApplied(error)) => Some(error),
                Err(data_transfer::ImportStartupError::Unresolved(error)) => {
                    application_log::failure("data_import_recovery", &error);
                    return Err(std::io::Error::other(error).into());
                }
            };
            app.manage(data_transfer::ImportFailure(import_failure));
            let mut database = database::DatabaseState::new(Ok(app_data_dir.clone()));
            let saved = database.database().map(|open| {
                Ok::<_, String>((
                    open.settings()?,
                    open.download_bandwidth_limit()?,
                    open.storage_root(&app_data_dir)?,
                ))
            });
            // A database that cannot open, migrate or read its saved settings starts the
            // recovery screen instead of failing.
            let saved = match saved {
                Ok(Ok(saved)) => Some(saved),
                Ok(Err(error)) => {
                    application_log::failure("read_saved_settings", &error);
                    database = database::DatabaseState::failed(format!(
                        "could not read the saved settings: {error}"
                    ));
                    None
                }
                Err(error) => {
                    application_log::failure("open_database", &error);
                    None
                }
            };
            let database_open = saved.is_some();
            let (initial_settings, bandwidth_limit, storage_root) = match saved {
                Some((settings, limit, root)) => (settings, Some(limit), Some(root)),
                None => (database::Settings::default(), None, None),
            };
            app.state::<application_log::ApplicationLog>()
                .set_enabled(initial_settings.application_logging_enabled);
            // Reclaims the scheme after an update or reinstall moved the executable.
            if database_open
                && initial_settings.thunderstore_links_enabled
                && let Err(error) = link_registration::set_registered(app.handle(), true)
            {
                application_log::failure("register_mod_links", error);
            }
            configure_main_window(app)?;
            let download_changes = database
                .database()
                .ok()
                .map(database::Database::subscribe_downloads_changes);
            app.manage(startup_recovery::StartupRecovery::new());
            app.manage(database);
            let download_queue = download_queue::DownloadQueueState::new(
                Ok(app_data_dir),
                &app.package_info().version.to_string(),
            )
            .map_err(std::io::Error::other)?;
            if let Some(limit) = bandwidth_limit {
                download_queue.set_bandwidth_limit(limit);
            }
            if let Some(storage_root) = storage_root {
                download_queue
                    .set_storage_root(&storage_root)
                    .map_err(std::io::Error::other)?;
            }
            download_queue.set_defer_extraction(initial_settings.defer_extraction_while_playing);
            app.manage(download_queue);
            app.manage(game_lifecycle::GameLaunchManager::with_log_directory(
                app.path().app_log_dir().map_err(|error| error.to_string()),
            ));
            setup_event_streams(app, download_changes);
            setup_services(app, &initial_settings, database_open)?;
            setup_tray(app, &initial_settings)?;

            app.manage(StartupLaunch {
                game_id: shortcut_game_id.clone(),
                error: std::sync::Mutex::new(None),
            });
            startup_recovery::start(app.handle().clone(), recovery_timings);
            if let Some(game_id) = shortcut_game_id {
                launch_shortcut(app.handle(), game_id, true);
            }
            app.state::<application_log::ApplicationLog>().record(
                "info",
                "startup_ready",
                None,
                None,
                true,
            );
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let close_to_tray = window
                    .app_handle()
                    .state::<CloseToTray>()
                    .0
                    .load(std::sync::atomic::Ordering::Relaxed);
                if close_to_tray && window.app_handle().state::<TrayAvailable>().0 {
                    api.prevent_close();
                    if let Err(error) = window
                        .hide()
                        .and_then(|()| window.emit("legio:window-hidden", ()))
                    {
                        application_log::failure("hide_window", error);
                    }
                } else {
                    api.prevent_close();
                    window.app_handle().exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::is_aur_package,
            commands::get_app_info,
            commands::get_startup_recovery_status,
            commands::check_app_update,
            commands::notify_update_available,
            commands::get_changelog,
            commands::refresh_changelog,
            commands::render_markdown,
            commands::get_settings,
            commands::save_settings,
            appearance::import_theme_background,
            appearance::create_theme_code,
            appearance::read_theme_code,
            appearance::export_appearance,
            appearance::import_appearance,
            appearance::get_theme_background,
            appearance::cleanup_theme_backgrounds,
            commands::get_compatibility_defaults,
            commands::save_compatibility_defaults,
            commands::get_game_compatibility_overrides,
            commands::get_game_online_fix_detected,
            commands::save_game_compatibility_overrides,
            commands::get_native_launch_config,
            commands::save_native_launch_config,
            commands::get_steam_launch_config,
            commands::save_steam_launch_config,
            commands::list_games,
            commands::list_hidden_steam_games,
            commands::set_game_hidden,
            commands::get_library_organization,
            commands::set_games_favorite,
            commands::set_games_play_status,
            commands::set_games_collections,
            commands::create_collection,
            commands::rename_collection,
            commands::delete_collection,
            commands::reorder_collections,
            commands::get_playtime_summaries,
            commands::set_game_playtime,
            commands::get_game_libraries,
            commands::add_game_library,
            commands::remove_game_library,
            commands::repair_game_library,
            commands::get_recent_game_ids,
            commands::get_playtime_activity,
            commands::get_playtime_recap,
            commands::get_playtime_recap_years,
            commands::save_playtime_recap_image,
            commands::create_game,
            commands::create_game_shortcut,
            game_transfer::transfer_game,
            commands::set_game_icon,
            commands::get_game_icon,
            commands::reset_game_icon,
            commands::set_game_banner,
            commands::get_game_banner,
            commands::reset_game_banner,
            commands::update_game,
            commands::remove_game,
            game_uninstall::get_game_uninstall_target,
            game_uninstall::uninstall_game,
            commands::launch_game,
            commands::get_launch_profiles,
            commands::create_launch_profile,
            commands::update_launch_profile,
            commands::duplicate_launch_profile,
            commands::delete_launch_profile,
            commands::list_game_launch_states,
            commands::get_compatibility_logs_directory,
            commands::cancel_game_launch,
            commands::stop_game,
            commands::inspect_steam_game_launch,
            commands::list_saved_steam_accounts,
            commands::set_game_steam_account_preference,
            commands::get_game_start_steam,
            commands::set_game_start_steam,
            commands::list_steam_shortcut_accounts,
            commands::preview_steam_shortcuts,
            commands::export_steam_shortcuts,
            commands::remove_exported_steam_shortcuts,
            commands::import_steam_installations,
            commands::scan_launcher_games,
            commands::import_launcher_games,
            commands::scan_game_executables,
            commands::import_manual_game,
            commands::preview_manual_game_steam_app_id,
            commands::set_game_executable,
            commands::get_network_status,
            commands::get_network_log_status,
            commands::get_application_log_status,
            support_bundle::create_support_bundle,
            commands::report_application_event,
            commands::get_legio_source,
            commands::check_game_links,
            commands::assign_source_title,
            commands::remove_source_title,
            commands::add_download_source,
            commands::add_local_download_source,
            commands::remove_download_source,
            commands::stop_source_identification,
            commands::take_source_links,
            download_queue::list_downloads,
            download_queue::queue_download,
            game_updates::list_game_updates,
            game_updates::queue_game_update,
            download_queue::pause_download,
            download_queue::resume_download,
            download_queue::retry_download,
            download_queue::cancel_download,
            download_queue::set_download_bandwidth_limit,
            download_queue::get_download_bandwidth_limit,
            download_queue::remove_download,
            download_queue::remove_finished_downloads,
            download_queue::reorder_downloads,
            download_space::forecast_download_space,
            queue_shutdown::get_queue_shutdown,
            queue_shutdown::set_queue_shutdown,
            installed_folder::open_installed_folder,
            database_recovery::get_database_failure,
            database_recovery::list_database_backups,
            database_recovery::open_data_folder,
            database_recovery::restore_database_backup,
            database_recovery::reset_local_database,
            installed_folder::open_game_folder,
            disk_usage::get_disk_usage,
            disk_usage::refresh_disk_usage,
            disk_usage::cancel_disk_usage,
            disk_usage::get_library_usage,
            data_transfer::export_user_data,
            data_transfer::stage_user_data_import,
            data_transfer::discard_user_data_import,
            installed_folder::get_installed_folder_info,
            commands::refresh_legio_source,
            commands::check_steam_connectivity,
            commands::search_catalog,
            commands::refresh_catalog,
            commands::get_steam_details,
            commands::get_protondb_summary,
            commands::has_steamgriddb_key,
            commands::set_steamgriddb_key,
            commands::clear_steamgriddb_key,
            commands::search_steamgriddb_games,
            commands::list_steamgriddb_artwork,
            commands::apply_steamgriddb_artwork,
            commands::get_steam_asset,
            commands::finish_steam_asset_update,
            commands::set_artwork_game,
            commands::cancel_artwork_request,
            commands::get_artwork_display_width,
            runner_discovery::list_compatibility_runners,
            catalog_commands::list_moddable_games,
            catalog_commands::list_ecosystem_games,
            catalog_commands::bind_game_to_ecosystem,
            catalog_commands::refresh_mod_catalog,
            catalog_commands::search_mods,
            catalog_commands::get_mod_package,
            catalog_commands::list_mod_categories,
            mod_icons::get_mod_icon,
            package_page::open_mod_package_page,
            profile_commands::list_mod_profiles,
            profile_commands::create_mod_profile,
            profile_commands::rename_mod_profile,
            profile_commands::duplicate_mod_profile,
            profile_commands::delete_mod_profile,
            profile_commands::set_active_mod_profile,
            profile_commands::open_mod_profile_folder,
            profile_commands::list_profile_mods,
            install_commands::install_mods,
            install_commands::install_mod_loader,
            install_commands::list_mod_updates,
            install_commands::update_profile_mods,
            install_commands::cancel_mod_install,
            profile_commands::uninstall_profile_mod,
            profile_commands::set_profile_mods_enabled,
            profile_commands::import_local_mod,
            config_files::list_mod_config_files,
            config_files::read_mod_config_file,
            config_files::save_mod_config_text,
            config_files::save_mod_config_entries,
            exchange_commands::export_mod_profile_file,
            exchange_commands::share_mod_profile_code,
            exchange_commands::import_mod_profile_file,
            exchange_commands::import_mod_profile_code,
            launch::get_mod_launch_status,
            launch::restore_modded_game_folder,
            cache_management::get_mod_cache_usage,
            cache_management::clear_mod_cache,
            config_files::delete_mod_config_file,
            config_files::open_mod_config_file,
            support_report::read_mod_log,
            support_report::open_mod_log,
            support_report::build_mod_support_report,
            package_document::get_mod_package_document,
            package_page::open_mod_external_link,
            profile_commands::set_all_profile_mods_enabled,
            mod_links::take_mod_links,
            mod_links::resolve_mod_link,
            link_registration::get_mod_link_handler,
            profile_commands::get_mod_profile_size,
        ])
        .build(context)?
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<application_log::ApplicationLog>()
                    .record("info", "shutdown", None, None, true);
                if let Some(presence) = app.try_state::<discord_presence::PresenceService>() {
                    presence.shutdown();
                }
                app.state::<LaunchEvents>().0.abort();
                app.state::<DownloadEvents>().0.abort();
                if let Some(updates) = app.try_state::<TrayMenuUpdates>() {
                    updates.0.abort();
                }
            }
        });
    Ok(())
}

fn setup_links(app: &tauri::App) {
    let source_links = source_links::SourceLinks::default();
    if let Err(error) = source_links.enqueue(std::env::args_os().skip(1)) {
        application_log::failure("enqueue_source_link", error);
    }
    if !tauri::is_dev()
        && !cfg!(debug_assertions)
        && let Err(error) = source_links::register(app.handle())
    {
        application_log::failure("register_source_links", &error);
        if let Err(error) = source_links.registration_failed(error) {
            application_log::failure("record_source_link_registration", error);
        }
    }
    app.manage(source_links);
    let mod_links = mod_links::ModLinks::default();
    if let Err(error) = mod_links.enqueue(std::env::args_os().skip(1)) {
        application_log::failure("enqueue_mod_link", error);
    }
    app.manage(mod_links);
}

fn configure_main_window(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };
    window_scale::install(&window)?;
    let log = app
        .state::<application_log::ApplicationLog>()
        .inner()
        .clone();
    #[cfg(target_os = "linux")]
    native_rendering::configure(&window, log, appearance::supports_transparency())?;
    #[cfg(windows)]
    webview_diagnostics::install(&window, log);
    Ok(())
}

fn setup_event_streams(
    app: &tauri::App,
    download_changes: Option<tokio::sync::watch::Receiver<()>>,
) {
    let launch_manager = app.state::<game_lifecycle::GameLaunchManager>();
    let mut changes = launch_manager.subscribe_changes();
    let events_app = app.handle().clone();
    app.manage(LaunchEvents(tauri::async_runtime::spawn(async move {
        while changes.changed().await.is_ok() {
            match events_app
                .state::<game_lifecycle::GameLaunchManager>()
                .list()
            {
                Ok(states) => {
                    if let Err(error) = events_app.emit("legio:game-launch-states", states) {
                        application_log::failure("publish_game_activity", error);
                    }
                }
                Err(error) => application_log::failure("read_game_activity", error),
            }
        }
    })));
    let download_events_app = app.handle().clone();
    let mut progress_changes = app
        .state::<download_queue::DownloadQueueState>()
        .subscribe_progress();
    app.manage(DownloadEvents(tauri::async_runtime::spawn(async move {
        let progress_app = download_events_app.clone();
        let progress_task = tauri::async_runtime::spawn(async move {
            while progress_changes.changed().await.is_ok() {
                let delta = progress_changes.borrow_and_update().clone();
                if let Some(delta) = delta
                    && let Err(error) = progress_app.emit("legio:download-progress", delta)
                {
                    application_log::failure("publish_download_progress", error);
                }
                // Progress is persisted twice a second; one event per second matches the UI.
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
        let Some(mut download_changes) = download_changes else {
            if let Err(error) = progress_task.await {
                application_log::failure("download_progress_task", error);
            }
            return;
        };
        while download_changes.changed().await.is_ok() {
            if let Err(error) = download_events_app.emit("legio:downloads-changed", ()) {
                application_log::failure("publish_download_changes", error);
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        progress_task.abort();
    })));
}

fn setup_services(
    app: &tauri::App,
    initial_settings: &database::Settings,
    database_open: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let diagnostics = diagnostics::Diagnostics::with_enabled(
        app.path().app_log_dir().map_err(|error| error.to_string()),
        initial_settings.diagnostics_enabled,
    );
    let assets = steam_assets::AssetCacheState::new(app.path().app_cache_dir());
    app.manage(artwork_display::ArtworkDisplayState::default());
    artwork_display::refresh(app.handle());
    let maintenance = assets.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = maintenance.maintain() {
            application_log::failure("image_cache_maintenance", error);
        }
    });
    app.manage(assets.scheduler.clone());
    app.manage(assets);
    app.manage(disk_usage::DiskUsageState::new(app.path().app_cache_dir()));
    app.manage(steam_details::DetailsFetchState::default());
    app.manage(steamgriddb::SteamGridDb::new(std::sync::Arc::new(
        secret_store::SystemKeychain::for_app(
            &app.config().identifier,
            !tauri::is_dev(),
            steamgriddb::KEY_ACCOUNT,
        ),
    )));
    app.manage(game_artwork::GameArtworkStore::new(
        app.path().app_data_dir().map_err(|error| error.to_string()),
    ));
    app.manage(
        network::NetworkState::new(&app.package_info().version.to_string(), diagnostics.clone())
            .map_err(std::io::Error::other)?,
    );
    let modding_paths = modding::paths::ModdingPaths::new(&app.path().app_data_dir()?);
    let thunderstore = modding::thunderstore_http::ThunderstoreHttp::new(
        &app.package_info().version.to_string(),
        diagnostics.clone(),
    )
    .map_err(std::io::Error::other)?;
    app.manage(modding::ecosystem_store::EcosystemStore::new(
        thunderstore.clone(),
        modding_paths.ecosystem_cache(),
        modding::ecosystem_store::SCHEMA_URL,
    ));
    app.manage(modding::package_cache::PackageCache::new(
        modding_paths.package_db(),
        modding::mod_exclusions::ModExclusions::new(
            modding_paths.exclusions_cache(),
            modding::thunderstore_http::MOD_EXCLUSIONS_URL,
        ),
    ));
    app.manage(thunderstore);
    app.manage(diagnostics);
    app.manage(identification_control::IdentificationControl::default());
    app.manage(queue_shutdown::QueueShutdownState::default());
    app.manage(game_library::LibraryReservations::default());
    app.manage(modding::profiles::ProfileLocks::default());
    app.manage(modding::install_commands::InstallCancellations::default());
    queue_shutdown::start(app.handle().clone());
    if database_open {
        match discord_presence::PresenceService::start(app.handle()) {
            Ok(presence) => {
                app.manage(presence);
            }
            Err(error) => application_log::failure("start_discord_presence", error),
        }
    }
    Ok(())
}

fn setup_tray(
    app: &tauri::App,
    initial_settings: &database::Settings,
) -> Result<(), Box<dyn std::error::Error>> {
    let tray_model = tray_menu::TrayMenuModel::initial(initial_settings.language);
    let menu = tray_menu::build(app.handle(), &tray_model)?;
    let icon = image::load_from_memory(include_bytes!("../icons/tray.png"))
        .map_err(std::io::Error::other)?
        .to_rgba8();
    let (width, height) = icon.dimensions();
    let icon = tauri::image::Image::new_owned(icon.into_raw(), width, height);
    let tray_result = TrayIconBuilder::with_id("main-tray")
        .icon_templated(icon)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main_window(app),
            "quit" => app.exit(0),
            id => tray_menu::handle_event(app, id),
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app);
    if let Err(error) = &tray_result {
        application_log::failure("create_tray", error);
    }
    app.manage(TrayAvailable(tray_result.is_ok()));
    app.manage(CloseToTray(std::sync::atomic::AtomicBool::new(
        initial_settings.close_to_tray,
    )));
    if tray_result.is_ok() {
        app.manage(TrayMenuUpdates(
            tray_menu::start(app.handle(), tray_model).map_err(std::io::Error::other)?,
        ));
    }
    if std::env::args_os().any(|argument| argument == "--minimized") {
        let minimized = initial_settings.onboarding_completed
            && initial_settings.launch_on_system_start
            && initial_settings.launch_minimized;
        if minimized
            && tray_result.is_ok()
            && let Some(window) = app.get_webview_window("main")
        {
            window.hide()?;
        }
    }
    Ok(())
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main")
        && let Err(error) = window.show().and_then(|()| window.set_focus())
    {
        application_log::failure("show_window", error);
    }
}

fn launch_shortcut(app: &tauri::AppHandle, game_id: String, startup: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = startup_recovery::wait(&app).await {
            application_log::failure("startup_recovery", error);
            return;
        }
        let worker_app = app.clone();
        let result =
            tauri::async_runtime::spawn_blocking(move || prepare_shortcut(&worker_app, &game_id))
                .await
                .map_err(|error| format!("Shortcut preparation task failed: {error}"))
                .and_then(|result| result);
        if let Err(error) = result {
            application_log::failure("launch_shortcut", &error);
            if startup {
                match app.state::<StartupLaunch>().error.lock() {
                    Ok(mut saved) => *saved = Some(error.clone()),
                    Err(lock_error) => {
                        application_log::failure("save_shortcut_failure", lock_error)
                    }
                }
            } else {
                let ui = app.clone();
                let _ = app.run_on_main_thread(move || show_main_window(&ui));
            }
            if let Err(event_error) = app.emit("legio:shortcut-launch-failed", error) {
                application_log::failure("publish_shortcut_failure", event_error);
            }
        }
    });
}

fn stop_game(app: &tauri::AppHandle, game_id: String) {
    let manager = app
        .state::<game_lifecycle::GameLaunchManager>()
        .inner()
        .clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = manager.stop(&game_id) {
            application_log::failure("stop_game_command", error);
        }
    });
}

fn prepare_shortcut(app: &tauri::AppHandle, game_id: &str) -> Result<(), String> {
    app.state::<game_lifecycle::GameLaunchManager>().launch(
        app,
        game_id,
        game_lifecycle::LaunchProfileChoice::LastUsed,
        false,
    )
}
