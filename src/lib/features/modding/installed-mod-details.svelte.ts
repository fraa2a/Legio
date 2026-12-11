import { untrack } from "svelte";
import type { PackageDetails, ProfileMod } from "../../services/modding";
import { packageDetails } from "../../stores/modding";
import { modKey } from "./modding-model";

// Fetches and caches Thunderstore package details for installed mods,
// deduplicating in-flight requests and resetting when the community changes.
export class InstalledModDetailsCache {
  details = $state<Record<string, PackageDetails | null>>({});

  #community: string | null = null;
  #generation = 0;
  #destroyed = false;
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- must not become an effect dependency
  #pending = new Set<string>();

  sync(community: string, list: readonly ProfileMod[]): void {
    if (this.#community !== community) {
      this.#community = community;
      this.#generation += 1;
      this.#pending.clear();
      this.details = {};
    }

    const generation = this.#generation;
    const known = untrack(() => this.details);
    for (const mod of list) {
      const key = modKey(mod.fullName);
      if (!mod.onlineSource || key in known || this.#pending.has(key)) continue;
      this.#pending.add(key);
      packageDetails(community, mod.fullName).then(
        (value) => {
          if (!this.#destroyed && generation === this.#generation) {
            this.details = { ...this.details, [key]: value };
          }
        },
        (error: unknown) => {
          console.warn("Could not read mod details", error);
          if (!this.#destroyed && generation === this.#generation) {
            this.details = { ...this.details, [key]: null };
          }
        },
      ).finally(() => {
        if (generation === this.#generation) this.#pending.delete(key);
      });
    }
  }

  get(fullName: string): PackageDetails | null {
    return this.details[modKey(fullName)] ?? null;
  }

  destroy(): void {
    this.#destroyed = true;
    this.#pending.clear();
  }
}
