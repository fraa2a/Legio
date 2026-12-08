import type { DownloadJob } from "../../services/downloads";
import type { InstalledSource, ReleaseLinks, SourceEntry } from "../../services/legio-source";
import type { ReleaseOption } from "../library/ReleasePicker.svelte";
import { releaseLinksFor, sourceNameFor, sourceReleaseId, type SourceReleaseStatus } from "./source-status";

// Once the links are checked, only releases with a reachable link remain.
export function reachableReleases(releases: SourceReleaseStatus[], links: ReleaseLinks[] | null): SourceReleaseStatus[] {
  if (links === null) return releases;
  return releases.filter((release) => (releaseLinksFor(release.entry, links)?.uris.length ?? 0) > 0);
}

export function storeReleaseOptions(
  releases: SourceReleaseStatus[],
  links: ReleaseLinks[] | null,
  sources: InstalledSource[],
  versionLabel: (version: string) => string,
): ReleaseOption[] {
  return releases.map((release) => ({
    id: sourceReleaseId(release.entry),
    name: release.entry.name,
    sourceName: sourceNameFor(release.entry, sources),
    subtitle: versionLabel(release.entry.release.version),
    sizeBytes: releaseLinksFor(release.entry, links ?? [])?.sizeBytes ?? release.entry.download.sizeBytes ?? null,
    availability: release.availability,
  }));
}

// The unfinished download of a release. Jobs that record their source entry match by it,
// older jobs by download URL and version.
export function activeReleaseJob(jobs: readonly DownloadJob[], steamAppId: number, entry: SourceEntry): DownloadJob | null {
  return jobs.find((job) => {
    if (job.steamAppId !== steamAppId || job.status === "installed" || job.status === "cancelled") return false;
    if (job.sourceId && job.sourceEntryId) return job.sourceId === entry.sourceId && job.sourceEntryId === entry.id;
    return job.url === entry.download.url && job.releaseVersion === entry.release.version;
  }) ?? null;
}
