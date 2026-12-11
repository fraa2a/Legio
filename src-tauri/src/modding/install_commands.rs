//! Installing and updating mods from Thunderstore: the catalog-backed package
//! source, the bridge from the blocking installer to async downloads, and the
//! commands built on them.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tokio::sync::{Semaphore, watch};

use super::{
    archive_cache::{
        PackageOrigin, TempPath, ensure_cached, package_dir, publish_directory, stage_archive,
    },
    cache_management::CACHE_CLEARING,
    catalog_commands::sync_catalog,
    dependencies::{
        InstallRequest, PackageSource, ResolveMode, ResolvedPackage, package_key, resolve_plan,
    },
    ecosystem::EcosystemSchema,
    ecosystem_store::EcosystemStore,
    installer::{
        InstallOutcome, InstallProgress, InstallStage, ModdingContext, install_packages,
        installed_versions,
    },
    loader_install::plan_loader_request,
    package_cache::{PackageCache, PackageVersionRecord},
    package_id::{PackageName, PackageVersionId, Version},
    paths::ModdingPaths,
    profile_commands::{
        progress_emitter, require_profile_not_running, run_modding, with_game_rules,
    },
    profiles::{ProfileLocks, profile_with_directory},
    thunderstore_http::ThunderstoreHttp,
};
use crate::database::Database;

/// Largest package download accepted, whatever the catalog says.
const MAX_PACKAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const SIZE_MARGIN_BYTES: u64 = 1024 * 1024;
const MAX_REQUESTS: usize = 500;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const PREFETCH_CONCURRENCY: usize = 4;

/// A package to install. Without a version the latest one is installed.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModRequest {
    full_name: String,
    version: Option<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModInstallResult {
    /// `Owner-Name-1.2.3` of everything installed or updated, dependencies first.
    installed: Vec<String>,
    /// Packages the profile already had in that version.
    skipped: Vec<String>,
    warnings: Vec<String>,
}

impl From<InstallOutcome> for ModInstallResult {
    fn from(outcome: InstallOutcome) -> Self {
        let names = |ids: Vec<PackageVersionId>| ids.iter().map(ToString::to_string).collect();
        Self {
            installed: names(outcome.installed),
            skipped: names(outcome.skipped),
            warnings: outcome.warnings,
        }
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModUpdate {
    full_name: String,
    installed_version: String,
    latest_version: String,
}

/// Cancellation switches of the installs in progress, one per profile.
#[derive(Default)]
pub(crate) struct InstallCancellations {
    active: Mutex<HashMap<String, watch::Sender<bool>>>,
}

struct InstallSession<'a> {
    registry: &'a InstallCancellations,
    key: String,
    cancel: watch::Receiver<bool>,
}

impl InstallCancellations {
    fn begin(&self, profile_id: &str) -> Result<InstallSession<'_>, String> {
        let key = profile_id.to_lowercase();
        let mut active = self.lock()?;
        if active.contains_key(&key) {
            return Err("Mods are already being downloaded for this profile".to_owned());
        }
        let (sender, cancel) = watch::channel(false);
        active.insert(key.clone(), sender);
        Ok(InstallSession {
            registry: self,
            key,
            cancel,
        })
    }

    /// True while any install or download is in progress.
    pub(crate) fn any_active(&self) -> Result<bool, String> {
        Ok(!self.lock()?.is_empty())
    }

    fn cancel(&self, profile_id: &str) -> Result<(), String> {
        if let Some(sender) = self.lock()?.get(&profile_id.to_lowercase()) {
            sender.send_replace(true);
        }
        Ok(())
    }

    fn lock(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<String, watch::Sender<bool>>>, String> {
        self.active
            .lock()
            .map_err(|_| "Mod download lock was poisoned".to_owned())
    }
}

impl Drop for InstallSession<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.registry.lock() {
            active.remove(&self.key);
        }
    }
}

/// Package metadata from the synced Thunderstore catalog of one game.
struct CatalogSource<'a> {
    cache: &'a PackageCache,
    community: &'a str,
}

impl CatalogSource<'_> {
    /// Excluded packages are not in the catalog lookups; refusing them by name
    /// tells the user why instead of reporting them as missing.
    fn refuse_excluded(&self, package: &PackageName) -> Result<(), String> {
        if self.cache.is_excluded(package) {
            return Err(format!("{package} is not a mod and cannot be installed"));
        }
        Ok(())
    }
}

impl PackageSource for CatalogSource<'_> {
    fn latest(&self, package: &PackageName) -> Result<Option<ResolvedPackage>, String> {
        self.refuse_excluded(package)?;
        Ok(self
            .cache
            .latest_version(self.community, package)?
            .map(resolved))
    }

    fn exact(&self, id: &PackageVersionId) -> Result<Option<ResolvedPackage>, String> {
        self.refuse_excluded(&id.package)?;
        Ok(self.cache.version(self.community, id)?.map(resolved))
    }
}

fn resolved(record: PackageVersionRecord) -> ResolvedPackage {
    ResolvedPackage {
        id: record.id,
        dependencies: record.dependencies,
        download_url: record.download_url,
        file_size: record.file_size,
    }
}

/// The network side of an install, used from a blocking thread.
struct Online<'a> {
    app: &'a AppHandle,
    cache: PackageCache,
    http: ThunderstoreHttp,
    community: &'a str,
    operation_id: Option<String>,
    cancel: watch::Receiver<bool>,
}

impl Online<'_> {
    fn source(&self) -> CatalogSource<'_> {
        CatalogSource {
            cache: &self.cache,
            community: self.community,
        }
    }

    /// Downloads `package` to `destination`, reporting bytes as install progress.
    fn download(
        &self,
        profile_id: &str,
        package: &ResolvedPackage,
        destination: &Path,
        position: (usize, usize),
    ) -> Result<(), String> {
        let emit = progress_emitter(self.app, self.operation_id.clone());
        let mut last_report: Option<Instant> = None;
        let on_progress = |received: u64, total: Option<u64>| {
            let finished = total == Some(received);
            if !finished && last_report.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) {
                return;
            }
            last_report = Some(Instant::now());
            emit(&InstallProgress {
                downloaded_bytes: Some(received),
                total_bytes: total,
                ..InstallProgress::new(
                    profile_id,
                    Some(&package.id),
                    InstallStage::Downloading,
                    position,
                )
            });
        };
        // Runs on a blocking thread, never on an executor thread.
        tauri::async_runtime::block_on(self.http.download_to_file(
            &package.download_url,
            destination,
            download_limit(package.file_size),
            on_progress,
            self.cancel.clone(),
        ))
        .map_err(|error| error.to_string())
    }
}

/// The catalog size plus some margin, never above the absolute ceiling.
fn download_limit(file_size: u64) -> u64 {
    if file_size == 0 {
        return MAX_PACKAGE_BYTES;
    }
    file_size
        .saturating_add(file_size / 10)
        .saturating_add(SIZE_MARGIN_BYTES)
        .min(MAX_PACKAGE_BYTES)
}

fn require_synced(cache: &PackageCache, community: &str) -> Result<(), String> {
    cache.status(community)?.map(|_| ()).ok_or_else(|| {
        "The mod catalog of this game is not available yet. Try again in a moment".to_owned()
    })
}

/// Runs `download` unless the catalog is already there, so the first install
/// of a game does not depend on the user refreshing the catalog by hand.
async fn ensure_synced<F>(is_synced: bool, download: impl FnOnce() -> F) -> Result<(), String>
where
    F: Future<Output = Result<(), String>>,
{
    if is_synced {
        return Ok(());
    }
    download()
        .await
        .map_err(|error| format!("The mod catalog could not be downloaded: {error}"))
}

/// Downloads the catalog of the profile's game when it never was.
async fn ensure_catalog(
    app: &AppHandle,
    schema: &EcosystemSchema,
    profile_id: &str,
) -> Result<(), String> {
    let profile_id = profile_id.to_owned();
    let (community, is_synced) = run_modding(app.clone(), move |app, database, paths, _| {
        let (profile, _) = profile_with_directory(database, paths, &profile_id)?;
        let community = database
            .game_modding(&profile.game_id)?
            .ok_or_else(|| "The game is not set up for mods".to_owned())?
            .ecosystem_game_id;
        let is_synced = app.state::<PackageCache>().status(&community)?.is_some();
        Ok((community, is_synced))
    })
    .await?;
    ensure_synced(is_synced, || async {
        sync_catalog(
            app,
            schema,
            &app.state::<PackageCache>(),
            &app.state::<ThunderstoreHttp>(),
            &community,
            false,
        )
        .await
        .map(|_| ())
    })
    .await
}

fn with_online<T>(
    app: &AppHandle,
    community: &str,
    profile_id: &str,
    operation_id: Option<&str>,
    work: impl FnOnce(&Online<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let cache = app.state::<PackageCache>().inner().clone();
    require_synced(&cache, community)?;
    let cancellations = app.state::<InstallCancellations>();
    let session = cancellations.begin(profile_id)?;
    // Checked after registering the session: clearing the cache sets its flag
    // first and then looks at the sessions, so one of the two sees the other.
    if app.state::<ProfileLocks>().is_exclusive()? {
        return Err(CACHE_CLEARING.to_owned());
    }
    let online = Online {
        app,
        cache,
        http: app.state::<ThunderstoreHttp>().inner().clone(),
        community,
        operation_id: operation_id.map(str::to_owned),
        cancel: session.cancel.clone(),
    };
    work(&online)
}

/// Installs packages from the Thunderstore catalog of `community`. Progress
/// events carry `operation_id`.
pub(crate) fn install_from_catalog(
    app: &AppHandle,
    ctx: &ModdingContext<'_>,
    community: &str,
    profile_id: &str,
    operation_id: Option<&str>,
    requests: &[InstallRequest],
    mode: ResolveMode,
) -> Result<InstallOutcome, String> {
    with_online(app, community, profile_id, operation_id, |online| {
        let emit = progress_emitter(app, operation_id.map(str::to_owned));
        let position = Cell::new((0, 0));
        let progress = |progress: &InstallProgress| {
            position.set((progress.current, progress.total));
            emit(progress);
        };
        install_packages(
            ctx,
            profile_id,
            requests,
            &online.source(),
            &|package, destination| {
                online.download(profile_id, package, destination, position.get())
            },
            mode,
            &progress,
        )
        .map_err(|error| error.to_string())
    })
}

/// Downloads a package version again into the package cache, for an
/// installed mod whose stored files were lost.
pub(crate) fn redownload_package(
    app: &AppHandle,
    ctx: &ModdingContext<'_>,
    community: &str,
    profile_id: &str,
    id: &PackageVersionId,
) -> Result<(), String> {
    with_online(app, community, profile_id, None, |online| {
        let package = online
            .source()
            .exact(id)?
            .ok_or_else(|| format!("{id} is no longer available on Thunderstore"))?;
        ensure_cached(
            ctx.paths,
            &package,
            &|package, destination| online.download(profile_id, package, destination, (1, 1)),
            &|_| {},
        )
        .map(|_| ())
    })
}

fn parse_requests(packages: &[ModRequest]) -> Result<Vec<InstallRequest>, String> {
    if packages.is_empty() {
        return Err("Choose at least one mod to install".to_owned());
    }
    if packages.len() > MAX_REQUESTS {
        return Err("Too many mods were requested at once".to_owned());
    }
    packages
        .iter()
        .map(|request| {
            Ok(InstallRequest {
                package: request.full_name.parse()?,
                version: request.version.as_deref().map(str::parse).transpose()?,
            })
        })
        .collect()
}

/// Online mods whose catalog has a newer version than the profile's.
fn find_updates(
    database: &Database,
    cache: &PackageCache,
    community: &str,
    profile_id: &str,
) -> Result<Vec<ModUpdate>, String> {
    let mut updates = Vec::new();
    for record in database.profile_mods(profile_id)? {
        if !record.online_source {
            continue;
        }
        let installed: Version = record.version.parse()?;
        let package: PackageName = record.full_name.parse()?;
        if let Some(latest) = cache.latest_version(community, &package)?
            && latest.id.version > installed
        {
            updates.push(ModUpdate {
                full_name: record.full_name,
                installed_version: record.version,
                latest_version: latest.id.version.to_string(),
            });
        }
    }
    Ok(updates)
}

/// Updates the named mods, or every mod with an update when `full_names` is
/// absent, to their latest catalog version. Disabled mods stay disabled.
fn update_from_catalog(
    app: &AppHandle,
    ctx: &ModdingContext<'_>,
    community: &str,
    profile_id: &str,
    full_names: Option<&[String]>,
    operation_id: Option<&str>,
) -> Result<InstallOutcome, String> {
    let wanted: Option<HashSet<String>> =
        full_names.map(|names| names.iter().map(|name| name.to_lowercase()).collect());
    let requests = find_updates(
        ctx.database,
        &app.state::<PackageCache>(),
        community,
        profile_id,
    )?
    .into_iter()
    .filter(|update| {
        wanted
            .as_ref()
            .is_none_or(|wanted| wanted.contains(&update.full_name.to_lowercase()))
    })
    .map(|update| {
        Ok(InstallRequest {
            package: update.full_name.parse()?,
            version: Some(update.latest_version.parse()?),
        })
    })
    .collect::<Result<Vec<_>, String>>()?;
    if requests.is_empty() {
        return Ok(InstallOutcome {
            installed: Vec::new(),
            skipped: Vec::new(),
            warnings: Vec::new(),
        });
    }
    install_from_catalog(
        app,
        ctx,
        community,
        profile_id,
        operation_id,
        &requests,
        ResolveMode::Latest,
    )
}

/// Downloads and extracts uncached packages from `requests` asynchronously with
/// bounded concurrency, without holding `ProfileLocks` or blocking executor threads.
async fn prefetch_requests(
    app: &AppHandle,
    profile_id: &str,
    operation_id: Option<&str>,
    requests: &[InstallRequest],
    mode: ResolveMode,
) -> Result<(), String> {
    let profile_id_owned = profile_id.to_owned();
    let requests_owned = requests.to_vec();
    let (paths, missing, total) = run_modding(app.clone(), move |app, database, paths, _| {
        require_profile_not_running(app, database, paths, &profile_id_owned)?;
        let (profile, _) = profile_with_directory(database, paths, &profile_id_owned)?;
        let community = database
            .game_modding(&profile.game_id)?
            .ok_or_else(|| "The game is not set up for mods".to_owned())?
            .ecosystem_game_id;
        let cache = app.state::<PackageCache>().inner().clone();
        require_synced(&cache, &community)?;
        let versions = installed_versions(&database.profile_mods(&profile.id)?);
        let source = CatalogSource {
            cache: &cache,
            community: &community,
        };
        let plan = resolve_plan(&requests_owned, &source, mode, &versions)
            .map_err(|error| error.to_string())?;
        let total = plan.packages.len();
        let missing: Vec<(usize, ResolvedPackage)> = plan
            .packages
            .into_iter()
            .enumerate()
            .filter(|(_, package)| {
                versions.get(&package_key(&package.id.package)) != Some(&package.id.version)
                    && !package_dir(paths, &package.id, PackageOrigin::Thunderstore).is_dir()
            })
            .collect();
        Ok((paths.clone(), missing, total))
    })
    .await?;

    if missing.is_empty() {
        return Ok(());
    }

    let cancellations = app.state::<InstallCancellations>();
    let session = cancellations.begin(profile_id)?;
    if app.state::<ProfileLocks>().is_exclusive()? {
        return Err(CACHE_CLEARING.to_owned());
    }
    let http = app.state::<ThunderstoreHttp>().inner().clone();
    let semaphore = Arc::new(Semaphore::new(PREFETCH_CONCURRENCY));
    let mut tasks = tokio::task::JoinSet::new();

    for (index, package) in missing {
        let permit = Arc::clone(&semaphore)
            .acquire_owned()
            .await
            .map_err(|_| "Mod prefetch queue closed unexpectedly".to_owned())?;
        let app = app.clone();
        let http = http.clone();
        let paths: ModdingPaths = paths.clone();
        let profile_id = profile_id.to_owned();
        let operation_id = operation_id.map(str::to_owned);
        let cancel = session.cancel.clone();
        let position = (index + 1, total);

        tasks.spawn(async move {
            let _permit = permit;
            let target = package_dir(&paths, &package.id, PackageOrigin::Thunderstore);
            if target.is_dir() {
                return Ok(());
            }
            let archive = TempPath::new(&paths, ".zip")?;
            let emit = progress_emitter(&app, operation_id.clone());
            emit(&InstallProgress::new(
                &profile_id,
                Some(&package.id),
                InstallStage::Downloading,
                position,
            ));
            let mut last_report: Option<Instant> = None;
            let on_progress = |received: u64, total_bytes: Option<u64>| {
                let finished = total_bytes == Some(received);
                if !finished && last_report.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) {
                    return;
                }
                last_report = Some(Instant::now());
                emit(&InstallProgress {
                    downloaded_bytes: Some(received),
                    total_bytes,
                    ..InstallProgress::new(
                        &profile_id,
                        Some(&package.id),
                        InstallStage::Downloading,
                        position,
                    )
                });
            };
            http.download_to_file(
                &package.download_url,
                archive.path(),
                download_limit(package.file_size),
                on_progress,
                cancel,
            )
            .await
            .map_err(|error| error.to_string())?;
            emit(&InstallProgress::new(
                &profile_id,
                Some(&package.id),
                InstallStage::Extracting,
                position,
            ));
            tauri::async_runtime::spawn_blocking(move || {
                let stage = stage_archive(&paths, archive.path())?;
                drop(archive);
                publish_directory(stage, &target)
            })
            .await
            .map_err(|error| format!("Mod extraction task failed: {error}"))?
        });
    }

    while let Some(result) = tasks.join_next().await {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tasks.abort_all();
                return Err(error);
            }
            Err(error) => {
                tasks.abort_all();
                return Err(format!("Mod prefetch task failed: {error}"));
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn install_mods(
    app: AppHandle,
    profile_id: String,
    packages: Vec<ModRequest>,
    operation_id: Option<String>,
) -> Result<ModInstallResult, String> {
    let requests = parse_requests(&packages)?;
    let schema = app.state::<EcosystemStore>().schema().await?;
    ensure_catalog(&app, &schema, &profile_id).await?;
    prefetch_requests(
        &app,
        &profile_id,
        operation_id.as_deref(),
        &requests,
        ResolveMode::Latest,
    )
    .await?;
    run_modding(app, move |app, database, paths, locks| {
        require_profile_not_running(app, database, paths, &profile_id)?;
        with_game_rules(
            database,
            paths,
            locks,
            &schema,
            &profile_id,
            |ctx, community| {
                install_from_catalog(
                    app,
                    ctx,
                    community,
                    &profile_id,
                    operation_id.as_deref(),
                    &requests,
                    ResolveMode::Latest,
                )
                .map(ModInstallResult::from)
            },
        )
    })
    .await
}

/// Installs the newest version of the game's mod loader into the profile.
#[tauri::command]
pub async fn install_mod_loader(
    app: AppHandle,
    profile_id: String,
    operation_id: Option<String>,
) -> Result<ModInstallResult, String> {
    let schema = app.state::<EcosystemStore>().schema().await?;
    ensure_catalog(&app, &schema, &profile_id).await?;
    let profile_for_plan = profile_id.clone();
    let schema_for_plan = schema.clone();
    let request = run_modding(app.clone(), move |app, database, paths, locks| {
        require_profile_not_running(app, database, paths, &profile_for_plan)?;
        with_game_rules(
            database,
            paths,
            locks,
            &schema_for_plan,
            &profile_for_plan,
            |ctx, community| {
                let cache = app.state::<PackageCache>();
                plan_loader_request(
                    ctx,
                    &CatalogSource {
                        cache: &cache,
                        community,
                    },
                )
            },
        )
    })
    .await?;
    let requests = [request];
    prefetch_requests(
        &app,
        &profile_id,
        operation_id.as_deref(),
        &requests,
        ResolveMode::Latest,
    )
    .await?;
    run_modding(app, move |app, database, paths, locks| {
        require_profile_not_running(app, database, paths, &profile_id)?;
        with_game_rules(
            database,
            paths,
            locks,
            &schema,
            &profile_id,
            |ctx, community| {
                install_from_catalog(
                    app,
                    ctx,
                    community,
                    &profile_id,
                    operation_id.as_deref(),
                    &requests,
                    ResolveMode::Latest,
                )
                .map(ModInstallResult::from)
            },
        )
    })
    .await
}

#[tauri::command]
pub async fn list_mod_updates(
    app: AppHandle,
    profile_id: String,
) -> Result<Vec<ModUpdate>, String> {
    run_modding(app, move |app, database, paths, _| {
        let (profile, _) = profile_with_directory(database, paths, &profile_id)?;
        let community = database
            .game_modding(&profile.game_id)?
            .ok_or_else(|| "The game is not set up for mods".to_owned())?
            .ecosystem_game_id;
        find_updates(
            database,
            &app.state::<PackageCache>(),
            &community,
            &profile.id,
        )
    })
    .await
}

/// Updates the given mods, or every mod with an update when `full_names` is
/// absent. Mods that were disabled stay disabled.
#[tauri::command]
pub async fn update_profile_mods(
    app: AppHandle,
    profile_id: String,
    full_names: Option<Vec<String>>,
    operation_id: Option<String>,
) -> Result<ModInstallResult, String> {
    let schema = app.state::<EcosystemStore>().schema().await?;
    ensure_catalog(&app, &schema, &profile_id).await?;
    let profile_for_plan = profile_id.clone();
    let names_for_plan = full_names.clone();
    let requests = run_modding(app.clone(), move |app, database, paths, _| {
        require_profile_not_running(app, database, paths, &profile_for_plan)?;
        let (profile, _) = profile_with_directory(database, paths, &profile_for_plan)?;
        let community = database
            .game_modding(&profile.game_id)?
            .ok_or_else(|| "The game is not set up for mods".to_owned())?
            .ecosystem_game_id;
        let wanted: Option<HashSet<String>> = names_for_plan
            .as_deref()
            .map(|names| names.iter().map(|name| name.to_lowercase()).collect());
        find_updates(
            database,
            &app.state::<PackageCache>(),
            &community,
            &profile.id,
        )?
        .into_iter()
        .filter(|update| {
            wanted
                .as_ref()
                .is_none_or(|wanted| wanted.contains(&update.full_name.to_lowercase()))
        })
        .map(|update| {
            Ok(InstallRequest {
                package: update.full_name.parse()?,
                version: Some(update.latest_version.parse()?),
            })
        })
        .collect::<Result<Vec<_>, String>>()
    })
    .await?;
    if !requests.is_empty() {
        prefetch_requests(
            &app,
            &profile_id,
            operation_id.as_deref(),
            &requests,
            ResolveMode::Latest,
        )
        .await?;
    }
    run_modding(app, move |app, database, paths, locks| {
        require_profile_not_running(app, database, paths, &profile_id)?;
        with_game_rules(
            database,
            paths,
            locks,
            &schema,
            &profile_id,
            |ctx, community| {
                update_from_catalog(
                    app,
                    ctx,
                    community,
                    &profile_id,
                    full_names.as_deref(),
                    operation_id.as_deref(),
                )
                .map(ModInstallResult::from)
            },
        )
    })
    .await
}

/// Stops the downloads of the profile's running install.
#[tauri::command]
pub fn cancel_mod_install(
    cancellations: State<'_, InstallCancellations>,
    profile_id: String,
) -> Result<(), String> {
    cancellations.cancel(&profile_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        modding::{dependencies::resolve_plan, mod_exclusions::ModExclusions},
        test_support::TempDir,
    };

    #[test]
    fn limits_downloads_by_declared_size() {
        assert_eq!(download_limit(0), MAX_PACKAGE_BYTES);
        assert_eq!(download_limit(1000), 1000 + 100 + SIZE_MARGIN_BYTES);
        assert_eq!(download_limit(u64::MAX), MAX_PACKAGE_BYTES);
        assert_eq!(download_limit(MAX_PACKAGE_BYTES), MAX_PACKAGE_BYTES);
    }

    #[test]
    fn refuses_excluded_packages_as_roots_and_dependencies() {
        let directory = TempDir::new();
        let list = directory.path().join("exclusions.md");
        std::fs::write(
            &list,
            "ebkr-r2modman
",
        )
        .unwrap();
        let cache = PackageCache::new(
            directory.path().join("packages.sqlite3"),
            ModExclusions::new(list, "http://127.0.0.1:9/exclusions"),
        );
        let source = CatalogSource {
            cache: &cache,
            community: "lethal-company",
        };
        let manager: PackageName = "Ebkr-R2modman".parse().unwrap();
        let id = PackageVersionId::new(manager.clone(), Version::new(3, 2, 21));
        for error in [
            source.latest(&manager).unwrap_err(),
            source.exact(&id).unwrap_err(),
        ] {
            assert_eq!(error, "Ebkr-R2modman is not a mod and cannot be installed");
        }
        let request = InstallRequest {
            package: manager,
            version: None,
        };
        let error =
            resolve_plan(&[request], &source, ResolveMode::Latest, &HashMap::new()).unwrap_err();
        assert!(error.contains("not a mod"), "{error}");
        assert_eq!(source.latest(&"Good-Mod".parse().unwrap()), Ok(None));
    }

    #[test]
    fn cancels_only_the_running_profile() {
        let registry = InstallCancellations::default();
        let session = registry.begin("A").unwrap();
        assert!(registry.begin("a").is_err());
        let other = registry.begin("B").unwrap();
        registry.cancel("a").unwrap();
        assert!(*session.cancel.borrow());
        assert!(!*other.cancel.borrow());
        drop(session);
        assert!(registry.begin("A").is_ok());
    }
}
