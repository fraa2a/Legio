import type { Game } from "../../services/local-state";
import type { PlaytimeSummary } from "../../services/playtime";

// The backend orders and deduplicates the recent games; this pairs its ids with aggregated playtime.
export function recentGames(games: Game[], summaries: PlaytimeSummary[], recentIds: readonly string[]) {
  const gameById = new Map<string, Game>();
  const gamesBySteamAppId = new Map<number, Game[]>();
  for (const game of games) {
    gameById.set(game.id, game);
    if (game.steamAppId !== null) {
      const peers = gamesBySteamAppId.get(game.steamAppId);
      if (peers === undefined) gamesBySteamAppId.set(game.steamAppId, [game]);
      else peers.push(game);
    }
  }
  const summaryById = new Map(summaries.map((summary) => [summary.gameId, summary]));
  return recentIds.flatMap((id) => {
    const game = gameById.get(id);
    if (game === undefined) return [];
    const peers = game.steamAppId === null ? [game] : (gamesBySteamAppId.get(game.steamAppId) ?? [game]);
    let totalMilliseconds = 0;
    let activeSessions = 0;
    let lastPlayedAt: number | null = null;
    let foundSummary = false;
    for (const peer of peers) {
      const peerSummary = summaryById.get(peer.id);
      if (peerSummary === undefined) continue;
      foundSummary = true;
      totalMilliseconds += peerSummary.totalMilliseconds;
      activeSessions += peerSummary.activeSessions;
      if (peerSummary.lastPlayedAt !== null && (lastPlayedAt === null || peerSummary.lastPlayedAt > lastPlayedAt)) {
        lastPlayedAt = peerSummary.lastPlayedAt;
      }
    }
    return foundSummary ? [{ game, summary: { gameId: game.id, totalMilliseconds, activeSessions, lastPlayedAt } }] : [];
  });
}

export function monthCalendar(year: number, month: number) {
  const first = new Date(year, month, 1);
  const days = new Date(year, month + 1, 0).getDate();
  const offset = (first.getDay() + 6) % 7;
  const boundaries = Array.from({ length: days + 1 }, (_, day) => new Date(year, month, day + 1).getTime());
  const cells = Array.from({ length: Math.max(5, Math.ceil((offset + days) / 7)) * 7 }, (_, index) => {
    const day = index - offset + 1;
    return day > 0 && day <= days ? day : null;
  });
  return { first, boundaries, cells };
}

export function formatPlaytime(milliseconds: number): string {
  const minutes = Math.floor(Math.max(0, milliseconds) / 60000);
  if (minutes < 60) return `${minutes} min`;
  return `${Math.floor(minutes / 60)} h${minutes % 60 === 0 ? "" : ` ${minutes % 60} min`}`;
}

export function activityIntensity(milliseconds: number): number {
  return Math.min(1, Math.max(0, milliseconds / (8 * 3600000)));
}

// Playtime first, then the last session; a never-played game has no second part.
export function heroStats(summary: PlaytimeSummary, describeLastPlayed: (lastPlayedAt: number) => string): string[] {
  const parts = [formatPlaytime(summary.totalMilliseconds)];
  if (summary.lastPlayedAt !== null) parts.push(describeLastPlayed(summary.lastPlayedAt));
  return parts;
}
