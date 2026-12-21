use uuid::Uuid;

use super::{DownloadActions, DownloadJob, DownloadStatus, store};
use crate::{
    database::{Database, now_seconds},
    download_selection::{self, MirrorPlan},
    game_updates::{Origin, find_download_in, sources},
    legio_source::SourceEntry,
    link_check::LinkResults,
};

/// A source release resolved once for queueing: where it comes from and the
/// links it can be downloaded from.
pub(crate) struct DownloadOffer {
    source_id: String,
    /// The release, with `download.url` set to the link the job records.
    entry: SourceEntry,
    verified: bool,
    hydra: bool,
    /// Every link the source publishes for the release.
    candidates: Vec<String>,
    /// The supported candidates in preference order. Never empty.
    links: Vec<String>,
    /// False only for a single native CDN link, which downloads without a mirror plan.
    mirrored: bool,
    /// Size the host reported for the recorded link, once the links were checked.
    checked_size: Option<u64>,
}

impl DownloadOffer {
    /// Finds the release that publishes `url` and keeps its supported links.
    /// Unsupported links can never be downloaded, so a release without a
    /// supported link cannot be queued.
    pub(crate) fn resolve(
        database: &Database,
        app_id: u32,
        url: &str,
        version: &str,
        source_id: Option<&str>,
        release_id: Option<&str>,
        accept_unverified: bool,
    ) -> Result<Self, String> {
        Self::resolve_in(
            &sources(database)?,
            app_id,
            url,
            version,
            source_id,
            release_id,
            accept_unverified,
        )
    }

    pub(crate) fn resolve_in(
        origins: &[Origin],
        app_id: u32,
        url: &str,
        version: &str,
        source_id: Option<&str>,
        release_id: Option<&str>,
        accept_unverified: bool,
    ) -> Result<Self, String> {
        let (source_id, entry, verified) =
            find_download_in(origins, app_id, url, version, source_id, release_id)?;
        if !verified && !accept_unverified {
            return Err("Confirm the unverified source before downloading".to_owned());
        }
        let source = origins
            .iter()
            .find(|source| source.id == source_id)
            .ok_or("Download source is unavailable")?;
        let candidates = entry
            .id
            .as_ref()
            .and_then(|id| source.catalog.candidates.get(id))
            .cloned()
            .unwrap_or_else(|| vec![entry.download.url.clone()]);
        let hydra = source.catalog.format == crate::source_catalog::SourceFormat::Hydra;
        let links: Vec<String> = candidates
            .iter()
            .filter(|uri| download_selection::supported(uri))
            .cloned()
            .collect();
        if links.is_empty() {
            return Err("No supported download links are available".to_owned());
        }
        let mirrored = hydra || links.len() > 1 || !download_selection::native_cdn(&links[0]);
        Ok(Self {
            source_id,
            entry,
            verified,
            hydra,
            candidates,
            links,
            mirrored,
            checked_size: None,
        })
    }

    /// Tries `uri` before the other links.
    pub(crate) fn prefer(&mut self, uri: &str) -> Result<(), String> {
        if !self.candidates.iter().any(|candidate| candidate == uri) {
            return Err("Selected link is not part of this source release".to_owned());
        }
        if let Some(index) = self.links.iter().position(|link| link == uri) {
            let preferred = self.links.remove(index);
            self.links.insert(0, preferred);
        }
        Ok(())
    }

    /// Whether the job downloads through a mirror plan, so its links are
    /// worth checking before queueing.
    pub(crate) fn is_mirrored(&self) -> bool {
        self.mirrored
    }

    /// The supported links in preference order.
    pub(crate) fn links(&self) -> &[String] {
        &self.links
    }

    /// Size each link must match. Hydra sources publish no trustworthy size.
    pub(crate) fn expected_size(&self) -> Option<u64> {
        if self.hydra {
            None
        } else {
            self.entry.download.size_bytes
        }
    }

    pub(crate) fn sha256(&self) -> Option<&str> {
        self.entry.download.sha256.as_deref()
    }

    /// Record the first available mirror and keep untested mirrors for fallback.
    pub(crate) fn keep_checked(&mut self, checked: &LinkResults) -> Result<(), String> {
        let mut first_error = None;
        let mut usable = Vec::new();
        for uri in &self.links {
            match checked.get(uri) {
                Some(Ok(size)) => usable.push((uri.clone(), *size)),
                Some(Err(error)) => {
                    first_error.get_or_insert_with(|| error.clone());
                }
                None => {}
            }
        }
        let Some((uri, size)) = usable.first() else {
            return Err(
                first_error.unwrap_or_else(|| "No supported download links are available".into())
            );
        };
        self.entry.download.url = uri.clone();
        self.checked_size = Some(*size);
        self.links
            .retain(|uri| checked.get(uri).is_none_or(Result::is_ok));
        Ok(())
    }

    fn mirror_plan(&self) -> Option<MirrorPlan> {
        self.mirrored
            .then(|| MirrorPlan::new(self.links.clone(), self.expected_size()))
    }
}

/// The game an update download replaces and whether it was queued automatically.
#[derive(Debug, Clone, Copy)]
pub(crate) struct UpdateTarget<'a> {
    pub game_id: &'a str,
    pub automatic: bool,
    pub replaces: Option<&'a str>,
}

pub(crate) struct NewDownload<'a> {
    pub offer: DownloadOffer,
    pub update: Option<UpdateTarget<'a>>,
    pub library_id: Option<&'a str>,
}

/// Adds a queued job for the offer.
pub(crate) fn enqueue(
    database: &Database,
    download: NewDownload<'_>,
) -> Result<DownloadJob, String> {
    let NewDownload {
        offer,
        update,
        library_id,
    } = download;
    let entry = &offer.entry;
    if let Some(actual) = offer.checked_size
        && !download_selection::size_matches(entry.download.size_bytes, actual)
    {
        return Err("Download does not match the size published by the source".into());
    }
    let exact_size = offer
        .checked_size
        .or(crate::link_check::cached_size(
            database,
            &entry.download.url,
            crate::download_resolver::PlainHttp::for_hash(offer.sha256()),
        )?)
        .or(entry.download.size_bytes)
        .filter(|size| *size > 0)
        .ok_or("The host did not provide a download size")?;
    let size = i64::try_from(exact_size)
        .map_err(|_| "Download size exceeds local storage limits".to_owned())?;
    let published_size = entry
        .download
        .size_bytes
        .map(i64::try_from)
        .transpose()
        .map_err(|_| "Published download size exceeds local storage limits".to_owned())?;
    let mirror_plan = offer.mirror_plan().map(|plan| plan.save()).transpose()?;
    let id = Uuid::new_v4().to_string();
    let created = now_seconds()?;
    store::insert(
        database,
        &store::NewRow {
            id: &id,
            app_id: entry.steam_app_id,
            name: &entry.name,
            release_version: &entry.release.version,
            url: &entry.download.url,
            sha256: entry.download.sha256.as_deref().unwrap_or(""),
            size,
            created,
            source_verified: offer.verified,
            source_id: &offer.source_id,
            source_entry_id: entry.id.as_deref(),
            update,
            mirror_plan,
            published_size,
            library_id,
        },
    )?;
    Ok(DownloadJob {
        id,
        steam_app_id: entry.steam_app_id,
        name: entry.name.clone(),
        release_version: entry.release.version.clone(),
        sha256: entry.download.sha256.clone(),
        url: entry.download.url.clone(),
        size_bytes: exact_size,
        downloaded_bytes: 0,
        speed_bps: 0,
        eta_seconds: None,
        attempt_id: 0,
        status: DownloadStatus::Queued,
        error: None,
        updated_at: created,
        target_game_id: update.map(|target| target.game_id.to_owned()),
        pause_reason: None,
        automatic_update: update.is_some_and(|target| target.automatic),
        source_id: Some(offer.source_id.clone()),
        source_entry_id: entry.id.clone(),
        parts: None,
        actions: DownloadActions::new(DownloadStatus::Queued, false, false),
    })
}
