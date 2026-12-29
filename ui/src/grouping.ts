import type { Repo } from "../../src/core/types";
import type { BoardOpen } from "./boardopen";
import type { BoardState } from "./boardstate";
import type { SortMode } from "./settings";
import { identities, stateOf, userKey } from "./util";

export interface RepoGroup {
  key: string;
  /** section heading, in the same voice as the rest of the UI */
  label: string;
  /** tooltip on the heading, when the label leaves something out */
  hint?: string;
  repos: Repo[];
}

const DAY = 86_400;

/** When the repo last committed, in unix seconds. A forge repo has no local
 *  commit to read, so its last push to the forge stands in. */
export const commitAt = (r: Repo): number =>
  r.status?.lastCommit?.at ?? (r.forge?.updated ? r.forge.updated / 1000 : 0);
/** The newest changed file in the working tree, or null with no changes
 *  (or no mtimes, when the stat on a remote repo did not work). */
export function newestEdit(r: Repo): { path: string; at: number } | null {
  let best: { path: string; at: number } | null = null;
  for (const f of r.status?.files ?? []) {
    if (f.mtime !== undefined && (best === null || f.mtime > best.at)) best = { path: f.path, at: f.mtime };
  }
  return best;
}
/** When the remote last got a commit the checkout does not have, or 0. */
export const tipAt = (r: Repo): number => r.status?.tip?.at ?? 0;
/** When the repo last changed anywhere, in unix seconds: the newest of the
 *  last commit, the newest edit and the newest remote-only commit. What the
 *  card's time and the "recent" grouping go by, so a push from another
 *  machine or a cloud agent's branch moves the card too. */
export const changedAt = (r: Repo): number => Math.max(commitAt(r), newestEdit(r)?.at ?? 0, tipAt(r));
const byName = (a: Repo, b: Repo): number =>
  a.name.localeCompare(b.name) || a.id.localeCompare(b.id);
/** newest change first by `at`, then by name */
const byChangeAt =
  (at: (r: Repo) => number) =>
  (a: Repo, b: Repo): number =>
    at(b) - at(a) || byName(a, b);

interface Bucket {
  key: string;
  label: string;
  hint?: string;
}

/** Places each repo in the bucket `keyOf` names, keeps the buckets in the
 *  given order, drops the empty ones, and sorts each bucket with `cmp`. */
function bucket(
  repos: Repo[],
  order: readonly Bucket[],
  keyOf: (r: Repo) => string,
  cmp: (a: Repo, b: Repo) => number,
): RepoGroup[] {
  const members = new Map<string, Repo[]>();
  for (const r of repos) {
    const key = keyOf(r);
    const list = members.get(key);
    if (list) list.push(r);
    else members.set(key, [r]);
  }
  const groups: RepoGroup[] = [];
  for (const b of order) {
    const list = members.get(b.key);
    if (list) groups.push({ ...b, repos: list.sort(cmp) });
  }
  return groups;
}

const ACTIVITY: readonly Bucket[] = [
  { key: "attention", label: "needs attention" },
  { key: "ahead", label: "unpushed" },
  { key: "behind", label: "behind upstream" },
  { key: "quiet", label: "quiet" },
  { key: "forge", label: "on the forge only" },
  { key: "error", label: "unreadable" },
];

function activityKey(r: Repo): string {
  switch (stateOf(r)) {
    case "error":
      return "error";
    case "conflict":
    case "dirty":
      return "attention";
    case "ahead":
      return "ahead";
    case "clean":
      return (r.status?.behind ?? 0) > 0 ? "behind" : "quiet";
    case "forge":
      return "forge";
  }
}

const FAVORITES: readonly Bucket[] = [
  { key: "starred", label: "favorites", hint: "Starred from a card; newest change first" },
  { key: "rest", label: "everything else" },
];

/** What goes on at each card, the most pressing first (boardstate.ts); a
 *  bucket's key is its `BoardState`. */
const STATE: readonly (Bucket & { key: BoardState })[] = [
  { key: "needs", label: "needs you", hint: "An agent, a run or a workflow here waits on your answer" },
  { key: "working", label: "working", hint: "An agent, a run or a workflow here is at work" },
  {
    key: "unread",
    label: "unread",
    hint: "Something finished here and still sits on its card: a run or a workflow not dismissed, a chat Claude answered in, or an agent or a task that ended in the last half hour",
  },
  { key: "idle", label: "idle", hint: "Nothing going and nothing new" },
];

/** What is open on each card, an agent before a shell (boardopen.ts); a
 *  bucket's key is its `BoardOpen`. */
const OPEN: readonly (Bucket & { key: BoardOpen })[] = [
  { key: "agent", label: "agent open", hint: "An agent still runs here, in a shell or as a chat or a run: at work, waiting on you, or idle at its prompt. A card with a bare shell as well is here" },
  { key: "shell", label: "shell open", hint: "A shell is open here with no agent in it, and no agent runs here" },
  { key: "none", label: "nothing open", hint: "No agent and no shell" },
];

/** Age buckets for the last change, commit or edit; the last one holds what
 *  has neither. */
const RECENT: readonly (Bucket & { within?: number })[] = [
  { key: "today", label: "today", within: DAY },
  { key: "week", label: "this week", within: 7 * DAY },
  { key: "month", label: "this month", within: 30 * DAY },
  { key: "season", label: "this season", within: 90 * DAY },
  { key: "dormant", label: "dormant" },
  { key: "none", label: "untouched" },
];

/** The age bucket a moment falls in, or `none` for no moment at all. */
function ageKey(at: number, now: number): string {
  if (!at) return "none";
  const age = Math.max(0, now - at);
  for (const b of RECENT) {
    if (b.within !== undefined && age < b.within) return b.key;
  }
  return "dormant";
}

/** The key a folded section is remembered under. Modes keep their own, so
 *  folding "dormant" leaves the folder view alone. */
export const sectionKey = (mode: SortMode, key: string): string =>
  `${mode}:${key}`;

/** `collapsed` with every one of `keys` folded (`fold`) or open, every other
 *  key as it was; the same array when nothing changes */
export function foldGroups(collapsed: string[], keys: readonly string[], fold: boolean): string[] {
  if (fold) {
    const add = keys.filter((k, i) => !collapsed.includes(k) && keys.indexOf(k) === i);
    return add.length ? [...collapsed, ...add] : collapsed;
  }
  const left = collapsed.filter((k) => !keys.includes(k));
  return left.length === collapsed.length ? collapsed : left;
}

/**
 * Groups already-filtered repos for the tree and the grid. Both views call
 * this with the same mode, so a heading in one is the same heading in the
 * other. `now` is unix seconds; it only matters for "recent". `at` is when
 * a repo changed, for "recent" and the newest-first order: a card with
 * several checkouts passes its newest one's. `fav` says whether a repo is
 * starred, for "favorites": a card passes whether any checkout is. `state`
 * says what goes on at a repo's card, for "state" (the store's
 * `boardStates`); without it every card is idle. `open` says what is open
 * on it, for "open" (the store's `boardOpens`); without it no card has
 * anything open.
 */
export function groupRepos(
  repos: Repo[],
  mode: SortMode,
  now: number = Date.now() / 1000,
  at: (r: Repo) => number = changedAt,
  fav: (r: Repo) => boolean = (r) => r.favorite === true,
  state: (r: Repo) => BoardState = () => "idle",
  open: (r: Repo) => BoardOpen = () => "none",
): RepoGroup[] {
  const byChange = byChangeAt(at);
  switch (mode) {
    case "folder": {
      const folders = [...new Set(repos.map((r) => r.group || "."))]
        .sort((a, b) => a.localeCompare(b))
        .map((f) => ({ key: f, label: f }));
      return bucket(repos, folders, (r) => r.group || ".", byName);
    }
    case "activity":
      // each group newest change first: what was touched last is what the
      // hand is most likely still in
      return bucket(repos, ACTIVITY, activityKey, byChange);
    case "recent":
      return bucket(repos, RECENT, (r) => ageKey(at(r), now), byChange);
    case "favorites":
      return bucket(repos, FAVORITES, (r) => (fav(r) ? "starred" : "rest"), byChange);
    case "state":
      return bucket(repos, STATE, state, byChange);
    case "open":
      return bucket(repos, OPEN, open, byChange);
    case "name":
      return bucket(
        repos,
        [{ key: "all", label: "a to z" }],
        () => "all",
        byName,
      );
    case "user": {
      // one bucket per identity, named after the person; repos that commit
      // as nobody and repos git cannot read bring up the rear
      const people = identities(repos)
        .map((u) => ({ key: u.key, label: u.label, hint: u.email || undefined }))
        .sort((a, b) => a.label.localeCompare(b.label));
      return bucket(
        repos,
        [
          ...people,
          { key: "none", label: "no identity" },
          { key: "error", label: "unreadable" },
        ],
        (r) => (r.error ? "error" : (userKey(r) ?? "none")),
        byName,
      );
    }
  }
}
