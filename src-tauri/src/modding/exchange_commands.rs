//! Commands that move mod profiles in and out of Legio as `.r2z` files and
//! Thunderstore profile codes.

use std::{fs, io, path::PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use super::catalog_commands::sync_catalog;
use super::dependencies::{InstallRequest, ResolveMode};
use super::ecosystem::EcosystemSchema;
use super::ecosystem_store::EcosystemStore;
use super::install_commands::install_from_catalog;
use super::installer::{GameRules, InstallError, InstallOutcome, ModdingContext, set_mod_enabled};
use super::package_cache::PackageCache;
use super::package_id::PackageVersionId;
use super::paths::ModdingPaths;
use super::profile_codes::{DEFAULT_BASE_URL, create_profile_code, fetch_profile_code};
use super::profile_commands::{require_profile_not_running, run_modding};
use super::profile_exchange::{
    ExportedMod, ProfileImport, apply_import_files, export_profile, export_profile_to_file,
    read_r2z, read_r2z_file,
};
use super::profiles::{create_profile_with_kind, profile_for_game};
use super::thunderstore_http::ThunderstoreHttp;
use crate::database::{Database, ModProfile, StagingKind};

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProfileImportOutcome {
    profile: ModProfile,
    /// `Owner-Name-1.2.3` of the mods installed in the new profile.
    installed: Vec<String>,
    /// Archive entries that were not imported because they are not allowed
    /// config files in the BepInEx config folder.
    skipped_files: Vec<String>,
    /// Mods of the export that Thunderstore no longer has, in `Owner-Name-1.2.3` form.
    missing_packages: Vec<String>,
    warnings: Vec<String>,
}

/// What an export contains. Mods imported from local archives are left out:
/// nobody else can download them.
struct ExportInput {
    profile: ModProfile,
    directory: PathBuf,
    mods: Vec<ExportedMod>,
}

fn export_input(
    database: &Database,
    paths: &ModdingPaths,
    game_id: &str,
    profile_id: &str,
) -> Result<ExportInput, String> {
    let (profile, directory) = profile_for_game(database, paths, game_id, profile_id)?;
    let mods = database
        .profile_mods(&profile.id)?
        .into_iter()
        .filter(|entry| entry.online_source)
        .map(|entry| {
            Ok(ExportedMod {
                package: entry.full_name.parse()?,
                version: entry.version.parse()?,
                enabled: entry.enabled,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(ExportInput {
        profile,
        directory,
        mods,
    })
}

fn require_absolute(path: &str, what: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("{what} paths must be absolute"))
    }
}

#[tauri::command]
pub async fn export_mod_profile_file(
    app: AppHandle,
    game_id: String,
    profile_id: String,
    destination_path: String,
) -> Result<(), String> {
    let destination = require_absolute(&destination_path, "Profile export")?;
    run_modding(app, move |_, database, paths, _| {
        let input = export_input(database, paths, &game_id, &profile_id)?;
        export_profile_to_file(
            &input.directory,
            &input.profile.name,
            &input.mods,
            &destination,
        )
    })
    .await
}

/// Uploads the profile to Thunderstore and returns the code others can import.
#[tauri::command]
pub async fn share_mod_profile_code(
    app: AppHandle,
    game_id: String,
    profile_id: String,
) -> Result<String, String> {
    let archive = run_modding(app.clone(), move |_, database, paths, _| {
        let input = export_input(database, paths, &game_id, &profile_id)?;
        export_profile(&input.directory, &input.profile.name, &input.mods)
    })
    .await?;
    let http = app.state::<ThunderstoreHttp>().inner().clone();
    create_profile_code(&http, DEFAULT_BASE_URL, &archive).await
}

/// Imports an `.r2z` file. Without `target_profile_id` a new profile is
/// created, named `profile_name` or after the file, made unique when the game
/// already has it. With it, that profile is updated instead (see
/// [`update_profile`]) and `profile_name` is ignored.
#[tauri::command]
pub async fn import_mod_profile_file(
    app: AppHandle,
    game_id: String,
    path: String,
    profile_name: Option<String>,
    operation_id: Option<String>,
    target_profile_id: Option<String>,
) -> Result<ProfileImportOutcome, String> {
    crate::startup_recovery::wait(&app).await?;
    let path = require_absolute(&path, "Profile import")?;
    let import = tauri::async_runtime::spawn_blocking(move || read_r2z_file(&path))
        .await
        .map_err(|error| format!("Profile file task failed: {error}"))??;
    import_profile_into_game(
        app,
        game_id,
        import,
        profile_name,
        target_profile_id,
        operation_id,
    )
    .await
}

/// Imports a Thunderstore profile code, like [`import_mod_profile_file`].
#[tauri::command]
pub async fn import_mod_profile_code(
    app: AppHandle,
    game_id: String,
    code: String,
    profile_name: Option<String>,
    operation_id: Option<String>,
    target_profile_id: Option<String>,
) -> Result<ProfileImportOutcome, String> {
    crate::startup_recovery::wait(&app).await?;
    let http = app.state::<ThunderstoreHttp>().inner().clone();
    let archive = fetch_profile_code(&http, DEFAULT_BASE_URL, &code).await?;
    let import = tauri::async_runtime::spawn_blocking(move || read_r2z(&archive))
        .await
        .map_err(|error| format!("Profile data task failed: {error}"))??;
    import_profile_into_game(
        app,
        game_id,
        import,
        profile_name,
        target_profile_id,
        operation_id,
    )
    .await
}

async fn import_profile_into_game(
    app: AppHandle,
    game_id: String,
    import: ProfileImport,
    profile_name: Option<String>,
    target_profile_id: Option<String>,
    operation_id: Option<String>,
) -> Result<ProfileImportOutcome, String> {
    let schema = app.state::<EcosystemStore>().schema().await?;
    let refresh_warning = refresh_catalog_for_import(&app, &schema, &game_id, &import).await?;
    let mut outcome = run_modding(app, move |app, database, paths, locks| {
        let modding = database
            .game_modding(&game_id)?
            .ok_or_else(|| "The game is not set up for mods".to_owned())?;
        let community = modding.ecosystem_game_id;
        let rules = GameRules::from_schema(&schema, &community)?;
        let ctx = rules.context(database, paths, locks);
        let catalog = app.state::<PackageCache>();
        let is_available = |id: &PackageVersionId| Ok(catalog.version(&community, id)?.is_some());
        let install = |requests: &[InstallRequest], profile_id: &str| {
            install_from_catalog(
                app,
                &ctx,
                &community,
                profile_id,
                operation_id.as_deref(),
                requests,
                ResolveMode::Exact,
            )
        };
        match target_profile_id {
            None => import_profile(
                &ctx,
                &game_id,
                import,
                profile_name.as_deref(),
                is_available,
                install,
            ),
            Some(target) => update_profile(
                &ctx,
                &game_id,
                &target,
                import,
                is_available,
                install,
                || require_profile_not_running(app, database, paths, &target),
            ),
        }
    })
    .await?;
    if let Some(warning) = refresh_warning {
        outcome.warnings.insert(0, warning);
    }
    Ok(outcome)
}

/// How much of an import the local catalog can resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogCoverage {
    /// Never downloaded.
    Missing,
    /// Downloaded, but without some mod or version of the import.
    Incomplete,
    Complete,
}

fn catalog_coverage(
    is_synced: bool,
    wanted: &[PackageVersionId],
    is_available: impl Fn(&PackageVersionId) -> Result<bool, String>,
) -> Result<CatalogCoverage, String> {
    if !is_synced {
        return Ok(CatalogCoverage::Missing);
    }
    for id in wanted {
        if !is_available(id)? {
            return Ok(CatalogCoverage::Incomplete);
        }
    }
    Ok(CatalogCoverage::Complete)
}

/// A failed refresh only stops the import when there is no catalog at all.
/// Otherwise the import goes on with the older catalog and says so.
fn refresh_failure(coverage: CatalogCoverage, error: String) -> Result<Option<String>, String> {
    if coverage == CatalogCoverage::Missing {
        Err(error)
    } else {
        Ok(Some(format!(
            "The mod catalog could not be refreshed, so recent mods may be reported as missing: {error}"
        )))
    }
}

/// Refreshes the game's catalog once when it was never downloaded or lacks a
/// mod of the import, so the import does not report mods as missing just
/// because the local copy is old. Returns a warning when an existing catalog
/// could not be refreshed.
async fn refresh_catalog_for_import(
    app: &AppHandle,
    schema: &EcosystemSchema,
    game_id: &str,
    import: &ProfileImport,
) -> Result<Option<String>, String> {
    let ids: Vec<PackageVersionId> = import.mods.iter().map(|entry| entry.id.clone()).collect();
    let game_id = game_id.to_owned();
    let (community, coverage) = run_modding(app.clone(), move |app, database, _, _| {
        let community = database
            .game_modding(&game_id)?
            .ok_or_else(|| "The game is not set up for mods".to_owned())?
            .ecosystem_game_id;
        let catalog = app.state::<PackageCache>();
        let coverage = catalog_coverage(catalog.status(&community)?.is_some(), &ids, |id| {
            Ok(catalog.version(&community, id)?.is_some())
        })?;
        Ok((community, coverage))
    })
    .await?;
    if coverage == CatalogCoverage::Complete {
        return Ok(None);
    }
    let packages = app.state::<PackageCache>();
    let http = app.state::<ThunderstoreHttp>();
    match sync_catalog(app, schema, &packages, &http, &community, true).await {
        Ok(_) => Ok(None),
        Err(error) => refresh_failure(coverage, error),
    }
}

/// Builds a profile from `import`. Mods that `is_available` rejects are
/// reported instead of installed. A failure removes the half-built profile.
fn import_profile(
    ctx: &ModdingContext<'_>,
    game_id: &str,
    import: ProfileImport,
    requested_name: Option<&str>,
    is_available: impl Fn(&PackageVersionId) -> Result<bool, String>,
    install: impl FnOnce(&[InstallRequest], &str) -> Result<InstallOutcome, String>,
) -> Result<ProfileImportOutcome, String> {
    let (name, kind) = match requested_name {
        Some(name) => (name.to_owned(), StagingKind::Import),
        None => (import.profile_name.clone(), StagingKind::AutoNamedImport),
    };
    build_profile(ctx, game_id, import, &name, kind, is_available, install)
}

fn build_profile(
    ctx: &ModdingContext<'_>,
    game_id: &str,
    import: ProfileImport,
    name: &str,
    kind: StagingKind,
    is_available: impl Fn(&PackageVersionId) -> Result<bool, String>,
    install: impl FnOnce(&[InstallRequest], &str) -> Result<InstallOutcome, String>,
) -> Result<ProfileImportOutcome, String> {
    let mut available = Vec::new();
    let mut missing_packages = Vec::new();
    for imported in &import.mods {
        if is_available(&imported.id)? {
            available.push(imported);
        } else {
            missing_packages.push(imported.id.to_string());
        }
    }

    let profile = create_profile_with_kind(ctx.database, ctx.paths, game_id, name, Some(kind))?;
    let requests: Vec<InstallRequest> = available
        .iter()
        .map(|imported| InstallRequest {
            package: imported.id.package.clone(),
            version: Some(imported.id.version),
        })
        .collect();
    let populated = install(&requests, &profile.id).and_then(|outcome| {
        for imported in available.iter().filter(|imported| !imported.enabled) {
            // The loader cannot be disabled and simply stays on.
            match set_mod_enabled(ctx, &profile.id, &imported.id.package.to_string(), false) {
                Ok(()) | Err(InstallError::LoaderCannotBeDisabled(_)) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        let directory = ctx.paths.profile_dir(game_id, &profile.id)?;
        apply_import_files(&import, &directory)?;
        if matches!(kind, StagingKind::Import | StagingKind::AutoNamedImport) {
            ctx.database
                .publish_profile(&profile.id, Some(&profile.name))?;
        }
        Ok(outcome)
    });
    match populated {
        Ok(outcome) => Ok(ProfileImportOutcome {
            profile,
            installed: outcome.installed.iter().map(ToString::to_string).collect(),
            skipped_files: import.skipped,
            missing_packages,
            warnings: outcome.warnings,
        }),
        Err(error) => Err(discard_staged_profile(ctx, &profile, error)),
    }
}

/// Replaces the mods and imported config files of an existing profile with
/// the content of `import`, keeping its id, name and place as the game's
/// active profile. Like r2modman, the whole profile is replaced: its current
/// mods, local ones included, and all its other files are discarded.
///
/// The new content is built as a separate temporary profile and only swapped
/// in once complete, under the target's lock, so a failure leaves the target
/// exactly as it was. An import with mods that cannot be found fails before
/// anything is built, so working mods are never replaced by a partial copy.
/// `ensure_idle` runs once the lock is held and must fail while the game
/// uses the profile.
fn update_profile(
    ctx: &ModdingContext<'_>,
    game_id: &str,
    target_id: &str,
    import: ProfileImport,
    is_available: impl Fn(&PackageVersionId) -> Result<bool, String>,
    install: impl FnOnce(&[InstallRequest], &str) -> Result<InstallOutcome, String>,
    ensure_idle: impl FnOnce() -> Result<(), String>,
) -> Result<ProfileImportOutcome, String> {
    let (target, _) = profile_for_game(ctx.database, ctx.paths, game_id, target_id)?;
    let Some(_guard) = ctx.locks.try_lock(&target.id)? else {
        return Err("The profile is being changed by another operation".to_owned());
    };
    ensure_idle()?;
    let mut unavailable = Vec::new();
    for imported in &import.mods {
        if !is_available(&imported.id)? {
            unavailable.push(imported.id.to_string());
        }
    }
    if !unavailable.is_empty() {
        return Err(unavailable_packages_error(&unavailable));
    }

    let temporary_name = format!("import-{}", uuid::Uuid::new_v4());
    let mut outcome = build_profile(
        ctx,
        game_id,
        import,
        &temporary_name,
        StagingKind::Update,
        is_available,
        install,
    )?;
    let built = outcome.profile.clone();
    match swap_in_built_profile(ctx, &target, &built) {
        Ok(leftover) => {
            outcome.profile = target;
            outcome.warnings.extend(leftover);
            Ok(outcome)
        }
        Err((error, keep_participants)) => Err(if keep_participants {
            error
        } else {
            discard_staged_profile(ctx, &built, error)
        }),
    }
}

const MAX_LISTED_PACKAGES: usize = 10;

fn unavailable_packages_error(packages: &[String]) -> String {
    let mut listed = packages
        .iter()
        .take(MAX_LISTED_PACKAGES)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if packages.len() > MAX_LISTED_PACKAGES {
        listed.push_str(&format!(" (+{})", packages.len() - MAX_LISTED_PACKAGES));
    }
    format!("These mods could not be found, so the profile was not changed: {listed}")
}

/// Moves the folder and records of `built` into `target`. On failure both
/// profiles are back as they were. A previous folder that cannot be deleted
/// afterwards is reported, not treated as a failure. On error, the boolean
/// flag indicates whether the staging participants must be kept for startup
/// journal reconciliation.
fn swap_in_built_profile(
    ctx: &ModdingContext<'_>,
    target: &ModProfile,
    built: &ModProfile,
) -> Result<Option<String>, (String, bool)> {
    let target_dir = ctx
        .paths
        .profile_dir(&target.game_id, &target.id)
        .map_err(|error| (error, false))?;
    let built_dir = ctx
        .paths
        .profile_dir(&built.game_id, &built.id)
        .map_err(|error| (error, false))?;
    let backup = target_dir.with_file_name(format!("{}.replaced", target.id));
    if backup.try_exists().map_err(|error| {
        (
            format!("Cannot inspect {}: {error}", backup.display()),
            false,
        )
    })? {
        return Err((
            format!(
                "Cannot replace the profile while an unreconciled backup exists at {}",
                backup.display()
            ),
            false,
        ));
    }

    let had_folder = target_dir.try_exists().map_err(|error| {
        (
            format!("Cannot inspect {}: {error}", target_dir.display()),
            false,
        )
    })?;
    ctx.database
        .insert_profile_swap(&target.id, &target.game_id, &built.id, had_folder)
        .map_err(|error| (error, false))?;

    let moved_target = if had_folder {
        match fs::rename(&target_dir, &backup) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => {
                let journal_cleared = ctx.database.delete_profile_swap(&target.id).is_ok();
                return Err((
                    format!(
                        "Cannot replace the profile folder {}: {error}",
                        target_dir.display()
                    ),
                    !journal_cleared,
                ));
            }
        }
    } else {
        false
    };
    let restore_backup = || {
        if moved_target {
            fs::rename(&backup, &target_dir)
        } else {
            Ok(())
        }
    };
    if let Err(error) = fs::rename(&built_dir, &target_dir) {
        let restored = restore_backup();
        let journal_cleared =
            restored.is_ok() && ctx.database.delete_profile_swap(&target.id).is_ok();
        return Err((
            with_restore_error(
                format!(
                    "Cannot replace the profile folder {}: {error}",
                    target_dir.display()
                ),
                restored,
            ),
            !journal_cleared,
        ));
    }
    if let Err(error) = ctx.database.replace_profile_contents(&built.id, &target.id) {
        let restored = fs::rename(&target_dir, &built_dir).and_then(|()| restore_backup());
        let journal_cleared =
            restored.is_ok() && ctx.database.delete_profile_swap(&target.id).is_ok();
        return Err((with_restore_error(error, restored), !journal_cleared));
    }
    if !moved_target {
        if let Err(error) = ctx.database.delete_profile_swap(&target.id) {
            crate::application_log::failure("delete_profile_swap_journal", &error);
        }
        return Ok(None);
    }
    match fs::remove_dir_all(&backup) {
        Ok(()) => {
            if let Err(error) = ctx.database.delete_profile_swap(&target.id) {
                crate::application_log::failure("delete_profile_swap_journal", &error);
            }
            Ok(None)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Err(error) = ctx.database.delete_profile_swap(&target.id) {
                crate::application_log::failure("delete_profile_swap_journal", &error);
            }
            Ok(None)
        }
        Err(error) => {
            let message = format!(
                "The previous profile folder could not be removed ({}): {error}",
                backup.display()
            );
            crate::application_log::failure("remove_replaced_profile_directory", &message);
            Ok(Some(message))
        }
    }
}

/// Reconciles any mod profile swap interrupted by a crash or shutdown.
pub(crate) fn recover_profile_swaps(
    database: &crate::database::Database,
    paths: &super::paths::ModdingPaths,
) -> Result<usize, String> {
    let swaps = database.list_profile_swaps()?;
    let swap_count = swaps.len();
    let mut first_error = None;
    for swap in swaps {
        if let Err(error) = recover_swap(database, paths, &swap) {
            crate::application_log::failure("recover_profile_swap", &error);
            first_error.get_or_insert(error);
        }
    }
    let orphans = database.orphaned_staging_profiles()?;
    for (orphan, legacy) in &orphans {
        if let Err(error) = recover_orphan(database, paths, orphan, *legacy) {
            crate::application_log::failure("recover_orphan_profile", &error);
            first_error.get_or_insert(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(swap_count + orphans.len()),
    }
}

fn recover_swap(
    database: &Database,
    paths: &ModdingPaths,
    swap: &crate::database::ModProfileSwap,
) -> Result<(), String> {
    let target_dir = paths.profile_dir(&swap.game_id, &swap.target_profile_id)?;
    let built_dir = paths.profile_dir(&swap.game_id, &swap.built_profile_id)?;
    let backup = target_dir.with_file_name(format!("{}.replaced", swap.target_profile_id));
    match swap.phase {
        crate::database::SwapPhase::Pending => {
            // Only treat `target_dir` as the staging folder with positive evidence:
            // either the original folder is still at `backup`, or `target_dir` had no
            // folder before and the staging profile record still exists.
            let target_is_staging = if swap.had_folder {
                backup.exists() && target_dir.exists() && !built_dir.exists()
            } else {
                target_dir.exists()
                    && !built_dir.exists()
                    && database.mod_profile(&swap.built_profile_id)?.is_some()
            };
            if target_is_staging {
                fs::rename(&target_dir, &built_dir).map_err(|error| {
                    format!(
                        "Cannot restore staging profile folder {}: {error}",
                        built_dir.display()
                    )
                })?;
            }
            if swap.had_folder && backup.exists() {
                // Opening the profile can recreate its folder empty. Only an empty one is removed.
                if target_dir.exists() {
                    fs::remove_dir(&target_dir).map_err(|error| {
                        format!(
                            "Cannot replace profile folder {} with its backup: {error}",
                            target_dir.display()
                        )
                    })?;
                }
                fs::rename(&backup, &target_dir).map_err(|error| {
                    format!(
                        "Cannot restore previous profile folder {}: {error}",
                        target_dir.display()
                    )
                })?;
            }
            if swap.had_folder && !target_dir.exists() {
                return Err(format!(
                    "Active profile folder {} could not be verified after swap recovery",
                    target_dir.display()
                ));
            }
            database.finish_profile_rollback(swap)
        }
        crate::database::SwapPhase::Committed => {
            if let Err(error) = fs::remove_dir_all(&backup)
                && error.kind() != io::ErrorKind::NotFound
            {
                return Err(format!(
                    "Cannot remove replaced profile folder {}: {error}",
                    backup.display()
                ));
            }
            database.delete_profile_swap(&swap.target_profile_id)
        }
    }
}

fn recover_orphan(
    database: &Database,
    paths: &ModdingPaths,
    orphan: &ModProfile,
    legacy: bool,
) -> Result<(), String> {
    let dir = paths.profile_dir(&orphan.game_id, &orphan.id)?;
    if !legacy {
        return cleanup_staging_profile(database, &orphan.id, &dir);
    }
    // Legacy rows cannot distinguish user imports from abandoned updates.
    database.publish_profile(&orphan.id, None)?;
    fs::create_dir_all(&dir).map_err(|error| {
        format!(
            "Cannot restore the profile folder {}: {error}",
            dir.display()
        )
    })
}

fn cleanup_staging_profile(
    database: &crate::database::Database,
    profile_id: &str,
    directory: &std::path::Path,
) -> Result<(), String> {
    if let Err(error) = fs::remove_dir_all(directory)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(format!(
            "Cannot remove staging folder {}: {error}",
            directory.display()
        ));
    }
    if database.mod_profile(profile_id)?.is_some() {
        database.delete_mod_profile(profile_id)?;
    }
    Ok(())
}

fn with_restore_error(error: String, restored: io::Result<()>) -> String {
    match restored {
        Ok(()) => error,
        Err(restore) => format!("{error}; the profile folder could not be restored: {restore}"),
    }
}

fn discard_staged_profile(ctx: &ModdingContext<'_>, profile: &ModProfile, error: String) -> String {
    let cleanup = ctx.locks.lock(&profile.id).and_then(|_guard| {
        let dir = ctx.paths.profile_dir(&profile.game_id, &profile.id)?;
        cleanup_staging_profile(ctx.database, &profile.id, &dir)
    });
    match cleanup {
        Ok(()) => error,
        Err(cleanup) => format!("{error}; the unfinished profile could not be removed: {cleanup}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modding::{
        dependencies::PackageSource,
        profile_exchange::{ImportedFile, ImportedMod},
        test_support::{Env, FakeRepo},
    };

    const LOADER: &str = "BepInEx-BepInExPack-5.4.2100";

    fn repo() -> FakeRepo {
        let mut repo = FakeRepo::default();
        repo.add(
            LOADER,
            &[],
            &[
                ("manifest.json", "{}"),
                ("BepInExPack/winhttp.dll", "winhttp"),
                ("BepInExPack/BepInEx/core/BepInEx.dll", "core"),
            ],
        );
        repo.add(
            "Owner-Mod-1.0.0",
            &[LOADER],
            &[
                ("manifest.json", "{}"),
                ("Mod.dll", "mod"),
                ("config/Mod.cfg", "default config"),
            ],
        );
        repo
    }

    fn imported(id: &str, enabled: bool) -> ImportedMod {
        ImportedMod {
            id: id.parse().unwrap(),
            enabled,
        }
    }

    fn import(mods: Vec<ImportedMod>) -> ProfileImport {
        ProfileImport {
            profile_name: "Shared".to_owned(),
            mods,
            files: vec![ImportedFile {
                relative_path: "BepInEx/config/Mod.cfg".to_owned(),
                contents: b"imported config".to_vec(),
            }],
            skipped: vec!["Mod.dll".to_owned()],
        }
    }

    fn run(
        env: &Env,
        repo: &FakeRepo,
        import: ProfileImport,
        name: Option<&str>,
    ) -> Result<ProfileImportOutcome, String> {
        import_profile(
            &env.ctx(),
            &env.game_id,
            import,
            name,
            |id| Ok(repo.exact(id)?.is_some()),
            |requests, profile_id| {
                crate::modding::installer::install_packages(
                    &env.ctx(),
                    profile_id,
                    requests,
                    repo,
                    &|package, destination| repo.fetch(package, destination),
                    ResolveMode::Exact,
                    &|_| {},
                )
                .map_err(|error| error.to_string())
            },
        )
    }

    #[test]
    fn named_import_stays_visible() {
        let env = Env::new();
        let repo = repo();
        let outcome = run(
            &env,
            &repo,
            import(vec![
                imported(LOADER, true),
                imported("Owner-Mod-1.0.0", true),
            ]),
            Some("My profile"),
        )
        .unwrap();
        let listed = || {
            env.database
                .mod_profiles(&env.game_id)
                .unwrap()
                .contains(&outcome.profile)
        };
        assert!(listed());
        recover_profile_swaps(&env.database, &env.paths).unwrap();
        assert!(listed());
    }

    #[test]
    fn rescues_legacy_import() {
        let env = Env::new();
        let name = format!("import-{}", uuid::Uuid::new_v4());
        let profile = run(
            &env,
            &repo(),
            import(vec![imported(LOADER, true)]),
            Some(&name),
        )
        .unwrap()
        .profile;
        env.database
            .with_connection(|db| {
                db.execute(
                    "UPDATE mod_profiles SET is_staging = 1 WHERE id = ?1",
                    [&profile.id],
                )
                .map_err(crate::database::database_error)?;
                Ok(())
            })
            .unwrap();
        recover_profile_swaps(&env.database, &env.paths).unwrap();

        assert!(
            env.database
                .mod_profiles(&env.game_id)
                .unwrap()
                .contains(&profile)
        );
        let dir = env.paths.profile_dir(&env.game_id, &profile.id).unwrap();
        assert_eq!(
            fs::read(dir.join("BepInEx/config/Mod.cfg")).unwrap(),
            b"imported config"
        );
    }

    #[test]
    fn interrupted_import_reserves_name_until_recovery() {
        let env = Env::new();
        let db = &env.database;
        let hidden = create_profile_with_kind(
            db,
            &env.paths,
            &env.game_id,
            "Pack",
            Some(StagingKind::Import),
        )
        .unwrap();
        let dir = env.paths.profile_dir(&env.game_id, &hidden.id).unwrap();
        let taken = "A mod profile named \"pack\" already exists";
        assert_eq!(
            db.create_mod_profile(&env.game_id, "pack", 0).unwrap_err(),
            taken
        );
        assert_eq!(
            db.rename_mod_profile(&env.profile.id, "pack").unwrap_err(),
            taken
        );
        assert_eq!(
            run(&env, &repo(), import(vec![]), Some("pack")).unwrap_err(),
            taken
        );
        assert!(!db.mod_profiles(&env.game_id).unwrap().contains(&hidden));
        recover_profile_swaps(db, &env.paths).unwrap();
        assert!(db.mod_profile(&hidden.id).unwrap().is_none());
        assert!(!dir.exists());
    }

    #[test]
    fn failed_swap_does_not_block_orphans() {
        let env = Env::new();
        let db = &env.database;
        let stage = |name: &str| {
            db.insert_mod_profile(&env.game_id, name, 0, Some(StagingKind::Update))
                .unwrap()
        };
        let built = stage("Built");
        let orphan = stage("Other");
        fs::remove_dir(env.profile_dir()).unwrap();
        db.insert_profile_swap(&env.profile.id, &env.game_id, &built.id, true)
            .unwrap();
        // The second swap has its original folder in the backup and an empty one in its place.
        let target = db.create_mod_profile(&env.game_id, "Target", 0).unwrap();
        let second = stage("Second");
        let dir = env.paths.profile_dir(&env.game_id, &target.id).unwrap();
        let backup = dir.with_file_name(format!("{}.replaced", target.id));
        let built_dir = env.paths.profile_dir(&env.game_id, &second.id).unwrap();
        for folder in [&dir, &backup, &built_dir] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(backup.join("original.txt"), "original").unwrap();
        db.insert_profile_swap(&target.id, &env.game_id, &second.id, true)
            .unwrap();

        assert!(recover_profile_swaps(db, &env.paths).is_err());
        let pending = db.list_profile_swaps().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].target_profile_id, env.profile.id);
        assert!(dir.join("original.txt").exists());
        assert!(!backup.exists());
        assert!(db.mod_profile(&second.id).unwrap().is_none());
        assert!(db.mod_profile(&built.id).unwrap().is_some());
        assert!(db.mod_profile(&orphan.id).unwrap().is_none());
    }

    #[test]
    fn continues_after_orphan_failure() {
        let env = Env::new();
        let db = &env.database;
        let stage = |name: &str| {
            db.insert_mod_profile(&env.game_id, name, 0, Some(StagingKind::Import))
                .unwrap()
        };
        let blocked = stage("Blocked");
        let other = stage("Other");
        fs::remove_dir(env.profile_dir()).unwrap();
        db.insert_profile_swap(&env.profile.id, &env.game_id, &blocked.id, false)
            .unwrap();
        let built_dir = env.paths.profile_dir(&env.game_id, &blocked.id).unwrap();
        fs::create_dir_all(&built_dir).unwrap();
        db.with_connection(|connection| {
            connection
                .execute_batch(
                    "UPDATE mod_profiles SET staging_kind = NULL WHERE name = 'Blocked';
                 CREATE TEMP TRIGGER block_delete BEFORE DELETE ON mod_profiles
                 WHEN OLD.name = 'Blocked' BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
                )
                .map_err(crate::database::database_error)
        })
        .unwrap();

        assert!(recover_profile_swaps(db, &env.paths).is_err());
        assert!(db.mod_profile(&blocked.id).unwrap().is_some());
        assert!(db.mod_profile(&other.id).unwrap().is_none());
        assert!(db.list_profile_swaps().unwrap().is_empty());
        assert!(!built_dir.exists());
        db.with_connection(|db| {
            db.execute_batch("DROP TRIGGER block_delete")
                .map_err(crate::database::database_error)
        })
        .unwrap();
        let new_file = env.profile_dir().join("new.txt");
        fs::create_dir_all(env.profile_dir()).unwrap();
        fs::write(&new_file, "new").unwrap();
        recover_profile_swaps(db, &env.paths).unwrap();
        assert!(db.mod_profile(&blocked.id).unwrap().is_none());
        assert!(new_file.exists());
    }

    #[test]
    fn removes_abandoned_update() {
        let env = Env::new();
        let name = format!("import-{}", uuid::Uuid::new_v4());
        let built = create_profile_with_kind(
            &env.database,
            &env.paths,
            &env.game_id,
            &name,
            Some(StagingKind::Update),
        )
        .unwrap();
        let dir = env.paths.profile_dir(&env.game_id, &built.id).unwrap();
        recover_profile_swaps(&env.database, &env.paths).unwrap();

        assert!(env.database.mod_profile(&built.id).unwrap().is_none());
        assert!(!dir.exists());
    }

    #[test]
    fn imports_mods_and_config() {
        let env = Env::new();
        let repo = repo();
        let outcome = run(
            &env,
            &repo,
            import(vec![
                imported(LOADER, true),
                imported("Owner-Mod-1.0.0", false),
                imported("Gone-Mod-1.0.0", true),
            ]),
            None,
        )
        .unwrap();

        assert_eq!(outcome.profile.name, "Shared");
        assert_eq!(outcome.installed, [LOADER, "Owner-Mod-1.0.0"]);
        assert_eq!(outcome.skipped_files, ["Mod.dll"]);
        assert_eq!(outcome.missing_packages, ["Gone-Mod-1.0.0"]);
        let directory = env
            .paths
            .profile_dir(&env.game_id, &outcome.profile.id)
            .unwrap();
        assert_eq!(
            std::fs::read(directory.join("BepInEx/config/Mod.cfg")).unwrap(),
            b"imported config"
        );
        let mods = env.database.profile_mods(&outcome.profile.id).unwrap();
        let disabled: Vec<_> = mods
            .iter()
            .filter(|record| !record.enabled)
            .map(|record| record.full_name.as_str())
            .collect();
        assert_eq!(disabled, ["Owner-Mod"]);
        assert!(!directory.join("BepInEx/plugins/Owner-Mod/Mod.dll").exists());
    }

    fn run_update(
        env: &Env,
        repo: &FakeRepo,
        import: ProfileImport,
        ensure_idle: impl FnOnce() -> Result<(), String>,
    ) -> Result<ProfileImportOutcome, String> {
        update_profile(
            &env.ctx(),
            &env.game_id,
            &env.profile.id,
            import,
            |id| Ok(repo.exact(id)?.is_some()),
            |requests, profile_id| {
                crate::modding::installer::install_packages(
                    &env.ctx(),
                    profile_id,
                    requests,
                    repo,
                    &|package, destination| repo.fetch(package, destination),
                    ResolveMode::Exact,
                    &|_| {},
                )
                .map_err(|error| error.to_string())
            },
            ensure_idle,
        )
    }

    /// The profile holds the loader and Owner-Mod, plus a file nobody tracks.
    fn populated_env(repo: &FakeRepo) -> Env {
        let env = Env::new();
        env.install(repo, &["Owner-Mod"], ResolveMode::Latest)
            .unwrap();
        let local = env.profile_dir().join("BepInEx/config/local.cfg");
        std::fs::write(local, "local").unwrap();
        env
    }

    fn mod_names(env: &Env) -> Vec<String> {
        env.mods()
            .into_iter()
            .map(|record| record.full_name)
            .collect()
    }

    fn profile_folders(env: &Env) -> usize {
        std::fs::read_dir(env.profile_dir().parent().unwrap())
            .unwrap()
            .count()
    }

    #[test]
    fn update_keeps_the_profile_and_replaces_its_content() {
        let repo = repo();
        let env = populated_env(&repo);
        let before = env.profile.clone();

        let outcome =
            run_update(&env, &repo, import(vec![imported(LOADER, true)]), || Ok(())).unwrap();

        assert_eq!(outcome.profile, before);
        assert_eq!(outcome.installed, [LOADER]);
        assert!(outcome.missing_packages.is_empty());
        assert_eq!(mod_names(&env), ["BepInEx-BepInExPack"]);
        assert_eq!(
            std::fs::read(env.profile_dir().join("BepInEx/config/Mod.cfg")).unwrap(),
            b"imported config"
        );
        assert!(!env.exists("BepInEx/plugins/Owner-Mod/Mod.dll"));
        assert!(!env.exists("BepInEx/config/local.cfg"));
        assert!(env.exists("BepInEx/core/BepInEx.dll"));
        assert!(env.files_of("Owner-Mod").is_empty());
        assert_eq!(
            env.database.mod_profiles(&env.game_id).unwrap(),
            std::slice::from_ref(&before)
        );
        assert_eq!(profile_folders(&env), 1);
    }

    #[test]
    fn update_with_unresolved_mods_is_refused() {
        let repo = repo();
        let env = populated_env(&repo);
        let mods = env.mods();
        let files = env.files_of("Owner-Mod");

        let error = run_update(
            &env,
            &repo,
            import(vec![
                imported(LOADER, true),
                imported("Gone-Mod-1.0.0", true),
                imported("Lost-Mod-2.0.0", true),
            ]),
            || Ok(()),
        )
        .unwrap_err();

        assert_eq!(
            error,
            "These mods could not be found, so the profile was not changed: Gone-Mod-1.0.0, Lost-Mod-2.0.0"
        );
        assert_eq!(env.mods(), mods);
        assert_eq!(env.files_of("Owner-Mod"), files);
        assert!(env.exists("BepInEx/plugins/Owner-Mod/Mod.dll"));
        assert!(env.exists("BepInEx/config/local.cfg"));
        assert_eq!(env.database.mod_profiles(&env.game_id).unwrap().len(), 1);
        assert_eq!(profile_folders(&env), 1);
    }

    #[test]
    fn update_failure_leaves_the_profile_untouched() {
        let repo = repo();
        let env = populated_env(&repo);
        let mods = env.mods();
        let files = env.files_of("Owner-Mod");
        // Available in the catalog check but impossible to install without its loader.
        let mut incomplete = FakeRepo::default();
        incomplete.add("Other-Mod-1.0.0", &[LOADER], &[("manifest.json", "{}")]);

        let error = run_update(
            &env,
            &incomplete,
            import(vec![imported("Other-Mod-1.0.0", true)]),
            || Ok(()),
        )
        .unwrap_err();

        assert!(error.contains("not found"), "{error}");
        assert_eq!(env.mods(), mods);
        assert_eq!(env.files_of("Owner-Mod"), files);
        assert!(env.exists("BepInEx/plugins/Owner-Mod/Mod.dll"));
        assert!(env.exists("BepInEx/config/local.cfg"));
        assert_eq!(env.database.mod_profiles(&env.game_id).unwrap().len(), 1);
        assert_eq!(profile_folders(&env), 1);
    }

    #[test]
    fn update_is_refused_while_busy_or_in_use() {
        let repo = repo();
        let env = populated_env(&repo);
        let mods = env.mods();

        let busy = env.locks.lock(&env.profile.id).unwrap();
        let error = run_update(&env, &repo, import(Vec::new()), || Ok(())).unwrap_err();
        assert!(error.contains("another operation"), "{error}");
        drop(busy);

        let error = run_update(&env, &repo, import(Vec::new()), || {
            Err("The game is running".to_owned())
        })
        .unwrap_err();
        assert_eq!(error, "The game is running");
        assert_eq!(env.mods(), mods);
        assert!(env.exists("BepInEx/plugins/Owner-Mod/Mod.dll"));
        assert_eq!(env.database.mod_profiles(&env.game_id).unwrap().len(), 1);
        assert_eq!(profile_folders(&env), 1);
    }

    #[test]
    fn update_rejects_a_profile_of_another_game() {
        let repo = repo();
        let env = Env::new();
        let error = update_profile(
            &env.ctx(),
            "other-game",
            &env.profile.id,
            import(Vec::new()),
            |id| Ok(repo.exact(id)?.is_some()),
            |_, _| unreachable!("nothing is installed"),
            || Ok(()),
        )
        .unwrap_err();
        assert!(error.contains("does not belong"), "{error}");
    }

    #[test]
    fn removes_the_profile_when_the_install_fails() {
        let env = Env::new();
        // The loader the mod depends on is missing from the repository.
        let mut incomplete = FakeRepo::default();
        incomplete.add("Owner-Mod-1.0.0", &[LOADER], &[("manifest.json", "{}")]);
        let error = run(
            &env,
            &incomplete,
            import(vec![imported("Owner-Mod-1.0.0", true)]),
            Some("Broken"),
        )
        .unwrap_err();
        assert!(error.contains("not found"), "{error}");
        let profiles = env.database.mod_profiles(&env.game_id).unwrap();
        assert!(profiles.iter().all(|profile| profile.name != "Broken"));
        let folders = std::fs::read_dir(env.profile_dir().parent().unwrap())
            .unwrap()
            .count();
        assert_eq!(folders, profiles.len());
    }

    #[test]
    fn numbers_imports_around_hidden_names() {
        use crate::database::MAX_PROFILE_NAME_CHARS;
        let env = Env::new();
        let long = "x".repeat(MAX_PROFILE_NAME_CHARS);
        env.database
            .insert_mod_profile(&env.game_id, &long, 0, Some(StagingKind::Import))
            .unwrap();
        let mut archive = import(vec![imported(LOADER, true)]);
        archive.profile_name = long.to_ascii_uppercase();
        let name = run(&env, &repo(), archive, None).unwrap().profile.name;
        assert_eq!(name.chars().count(), MAX_PROFILE_NAME_CHARS);
        assert!(name.ends_with(" (2)"));
    }

    #[test]
    fn refuses_swap_when_unreconciled_backup_exists() {
        let env = Env::new();
        let target = env
            .database
            .mod_profiles(&env.game_id)
            .unwrap()
            .pop()
            .unwrap();
        let built = env
            .database
            .create_mod_profile(&env.game_id, "Staging", 0)
            .unwrap();
        let target_dir = env.paths.profile_dir(&env.game_id, &target.id).unwrap();
        let built_dir = env.paths.profile_dir(&env.game_id, &built.id).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::create_dir_all(&built_dir).unwrap();
        let backup = target_dir.with_file_name(format!("{}.replaced", target.id));
        let _ = std::fs::remove_dir_all(&target_dir);
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("keep.txt"), "important").unwrap();

        let (error, _) = swap_in_built_profile(&env.ctx(), &target, &built).unwrap_err();
        assert!(error.contains("unreconciled backup"), "{error}");
        assert!(backup.join("keep.txt").is_file());
    }

    #[test]
    fn recovers_interrupted_swap_after_first_rename() {
        let env = Env::new();
        let target = env
            .database
            .mod_profiles(&env.game_id)
            .unwrap()
            .pop()
            .unwrap();
        let built = env
            .database
            .insert_mod_profile(&env.game_id, "Staging", 0, Some(StagingKind::Update))
            .unwrap();
        assert_eq!(env.database.mod_profiles(&env.game_id).unwrap().len(), 1);
        let target_dir = env.paths.profile_dir(&env.game_id, &target.id).unwrap();
        let built_dir = env.paths.profile_dir(&env.game_id, &built.id).unwrap();
        let backup = target_dir.with_file_name(format!("{}.replaced", target.id));
        let _ = std::fs::remove_dir_all(&target_dir);
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("old.txt"), "old").unwrap();
        std::fs::create_dir_all(&built_dir).unwrap();
        std::fs::write(built_dir.join("new.txt"), "new").unwrap();
        env.database
            .insert_profile_swap(&target.id, &env.game_id, &built.id, true)
            .unwrap();

        recover_profile_swaps(&env.database, &env.paths).unwrap();
        assert!(target_dir.join("old.txt").is_file());
        assert!(!built_dir.exists());
        assert!(!backup.exists());
        assert!(env.database.list_profile_swaps().unwrap().is_empty());
        assert_eq!(env.database.mod_profiles(&env.game_id).unwrap().len(), 1);
        assert!(env.database.mod_profile(&built.id).unwrap().is_none());
    }

    #[test]
    fn recovers_interrupted_swap_after_second_rename() {
        let env = Env::new();
        let target = env
            .database
            .mod_profiles(&env.game_id)
            .unwrap()
            .pop()
            .unwrap();
        let built = env
            .database
            .insert_mod_profile(&env.game_id, "Staging", 0, Some(StagingKind::Update))
            .unwrap();
        let target_dir = env.paths.profile_dir(&env.game_id, &target.id).unwrap();
        let built_dir = env.paths.profile_dir(&env.game_id, &built.id).unwrap();
        let backup = target_dir.with_file_name(format!("{}.replaced", target.id));
        let _ = std::fs::remove_dir_all(&target_dir);
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("old.txt"), "old").unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(target_dir.join("new.txt"), "new").unwrap();
        env.database
            .insert_profile_swap(&target.id, &env.game_id, &built.id, true)
            .unwrap();

        recover_profile_swaps(&env.database, &env.paths).unwrap();
        assert!(target_dir.join("old.txt").is_file());
        assert!(!built_dir.exists());
        assert!(!backup.exists());
        assert!(env.database.list_profile_swaps().unwrap().is_empty());
        assert!(env.database.mod_profile(&built.id).unwrap().is_none());
    }

    #[test]
    fn cleans_up_backup_when_restarting_after_commit() {
        let env = Env::new();
        let target = env
            .database
            .mod_profiles(&env.game_id)
            .unwrap()
            .pop()
            .unwrap();
        let built = env
            .database
            .create_mod_profile(&env.game_id, "Staging", 0)
            .unwrap();
        let target_dir = env.paths.profile_dir(&env.game_id, &target.id).unwrap();
        let backup = target_dir.with_file_name(format!("{}.replaced", target.id));
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(target_dir.join("new.txt"), "new").unwrap();
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("old.txt"), "old").unwrap();
        env.database
            .insert_profile_swap(&target.id, &env.game_id, &built.id, true)
            .unwrap();
        env.database
            .replace_profile_contents(&built.id, &target.id)
            .unwrap();

        recover_profile_swaps(&env.database, &env.paths).unwrap();
        assert!(target_dir.join("new.txt").is_file());
        assert!(!backup.exists());
        assert!(env.database.list_profile_swaps().unwrap().is_empty());
    }

    #[test]
    fn pending_recovery_does_not_move_restored_target_when_journal_delete_failed() {
        let env = Env::new();
        let target = env
            .database
            .mod_profiles(&env.game_id)
            .unwrap()
            .pop()
            .unwrap();
        let built = env
            .database
            .insert_mod_profile(&env.game_id, "Staging", 0, Some(StagingKind::Update))
            .unwrap();
        let target_dir = env.paths.profile_dir(&env.game_id, &target.id).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(target_dir.join("keep.txt"), "original").unwrap();
        // Simulate rollback succeeded & staging discarded, but journal delete failed.
        env.database
            .insert_profile_swap(&target.id, &env.game_id, &built.id, true)
            .unwrap();

        // Reopen database and run recovery twice.
        let reopened = crate::database::Database::open(env.directory.path()).unwrap();
        recover_profile_swaps(&reopened, &env.paths).unwrap();
        recover_profile_swaps(&reopened, &env.paths).unwrap();

        assert!(target_dir.join("keep.txt").is_file());
        assert!(reopened.list_profile_swaps().unwrap().is_empty());
        assert!(reopened.mod_profile(&built.id).unwrap().is_none());
        let profiles = reopened.mod_profiles(&env.game_id).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].id, target.id);
    }
}
