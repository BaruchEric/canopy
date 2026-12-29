import type { Repo } from "../../src/core/types";
import type { RepoCard } from "../../src/core/cards";
import { isTreeCard } from "../../src/core/treewords";
import { changedAt } from "./grouping";
export { joinRepos, remoteKey, type RepoCard } from "../../src/core/cards";

/** The checkout a card shows and opens: the one last used for it while
 *  its backend is online, else the first online one, else the last used,
 *  else the first. */
export function leadOf(
  card: RepoCard,
  pref: string | undefined,
  online: (backend: string) => boolean,
  backendOf: (id: string) => string,
): Repo {
  const on = (c: Repo) => online(backendOf(c.id));
  const mine = (c: Repo) => backendOf(c.id) === pref;
  return (
    card.checkouts.find((c) => mine(c) && on(c)) ??
    card.checkouts.find(on) ??
    card.checkouts.find(mine) ??
    (card.checkouts[0] as Repo)
  );
}

/** When anything on the card last changed: its newest checkout's change. */
/** A card is a favorite when any of its checkouts is starred. */
export const cardFavorite = (card: RepoCard): boolean => card.checkouts.some((r) => r.favorite === true);
export const cardChangedAt = (card: RepoCard): number => Math.max(0, ...card.checkouts.map(changedAt));

/** The names more than one card carries, lowercase. A kept worktree's card is
 *  left out: it has a tag of its own that tells it from its repo's. */
export function sharedNames(cards: readonly RepoCard[]): ReadonlySet<string> {
  const seen = new Set<string>();
  const shared = new Set<string>();
  for (const card of cards) {
    if (card.checkouts.some(isTreeCard)) continue;
    const name = card.name.toLowerCase();
    if (seen.has(name)) shared.add(name);
    seen.add(name);
  }
  return shared;
}

/** The folder a repo is filed in under its source, with a slash at its end,
 *  and an extra source's label ahead of it. Null for a repo at the top of the
 *  launch root, a kept worktree, and one that lives only on a forge. */
export function repoFolder(repo: Repo, split: (id: string) => [string, string]): string | null {
  if (repo.forge || isTreeCard(repo)) return null;
  const plain = split(repo.id)[1];
  const prefix = `${split(repo.source)[1]}:`;
  const extra = plain.startsWith(prefix);
  const rel = extra ? plain.slice(prefix.length) : plain;
  const dir = rel.slice(0, rel.lastIndexOf("/") + 1);
  if (!extra) return dir || null;
  // an extra source's group is its label, then the repo's top folder
  const top = rel === "." ? "" : `/${rel.split("/")[0]}`;
  const label = top && repo.group.endsWith(top) ? repo.group.slice(0, -top.length) : repo.group;
  return `${label}/${dir}`;
}
