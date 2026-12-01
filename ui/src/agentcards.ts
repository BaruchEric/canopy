/**
 * The agent registry as the page shows it (agents spec, phase 3): which
 * broker cards belong to a repo card, the words a row says, and the groups
 * the registry tab shows them in. Pure, so it is tested. (The spec calls
 * this ui/src/registry.ts; that name is the multi-backend registry's.)
 */
import { AGENT_STATUSES, agentStatus, statusFromState, statusWord, type AgentStatus, type StatusFacts } from "../../src/core/agentstatus";
import { isLiveAgent, type AgentCard, type Repo } from "../../src/core/types";
import { webUrl } from "../../src/core/remote";
import { cardStatus, type StatusOf } from "./agentstatus";
import type { RepoCard } from "./checkouts";

const DAY = 86_400_000;

/** A web url as the key cards join on, the one `remoteKey` makes for a
 *  repo card: lowercase host and path, no `.git`, no trailing slash. */
export function urlKey(url: string | null | undefined): string | null {
  if (!url) return null;
  try {
    const u = new URL(url);
    return `${u.host}${u.pathname}`.toLowerCase().replace(/\/+$/, "").replace(/\.git$/, "");
  } catch {
    return null;
  }
}

/** every key a checkout answers to: its link and each remote's web page,
 *  since a hook takes origin first and a repo card the first that maps */
export function repoKeys(repo: Repo): string[] {
  const keys = new Set<string>();
  for (const url of [repo.link, ...(repo.remotes ?? []).map(webUrl)]) {
    const k = urlKey(url);
    if (k) keys.add(k);
  }
  return [...keys];
}

const under = (cwd: string, path: string): boolean => {
  const p = path.replace(/\/+$/, "");
  return p !== "" && (cwd === p || cwd.startsWith(`${p}/`));
};

/** Whether a card is about a checkout: by its repo's web url, or, for a
 *  card that names no repo, by its folder being under a local checkout's,
 *  on the same backend when the card says which (a canopy shell's). */
export function cardOnRepo(card: AgentCard, repo: Repo, backend = ""): boolean {
  const key = urlKey(card.repo);
  if (key) return repoKeys(repo).includes(key);
  if (repo.host || repo.forge || !card.cwd) return false;
  const on = card.where.canopy?.backend;
  if (on && backend && on !== backend) return false;
  return under(card.cwd, repo.path);
}

/** the cards about any checkout on a repo card, running first */
export function cardsFor(repoCard: RepoCard, cards: readonly AgentCard[], backendOf: (id: string) => string = () => ""): AgentCard[] {
  return orderCards(cards.filter((c) => repoCard.checkouts.some((r) => cardOnRepo(c, r, backendOf(r.id)))));
}

/** the repo a card is about among `repos`, the deepest folder when its
 *  match is by folder */
export function repoOfCard(card: AgentCard, repos: readonly Repo[]): Repo | undefined {
  const hits = repos.filter((r) => cardOnRepo(card, r));
  return hits.sort((a, b) => b.path.length - a.path.length)[0];
}

/** the statuses in order of need: what waits on you, what stalled, what
 *  works, what runs in the background, the rest (core/agentstatus) */
const RANK: Record<AgentStatus, number> = { waiting: 0, stalled: 1, working: 2, background: 3, idle: 4, lost: 5, ended: 6 };

/** whether a canopy run's card is a chat's; the page knows from its runs */
export type IsChat = (c: AgentCard) => boolean;
const noChat: IsChat = () => false;

/** Whether an agent is a session someone drives: a canopy shell, a hooked
 *  terminal anywhere, a scan's find, or a canopy chat. A canopy run that is
 *  no chat (a job, a flow's step, a coordinator) goes on without you. */
export const isSession = (c: AgentCard, chat: IsChat = noChat): boolean => c.origin !== "canopy-run" || chat(c);

/** Where a card sorts before its state does: a running session first, then
 *  a run at work or waiting, then the rest (an idle run, the lost, the
 *  ended). */
export function tierOf(c: AgentCard, chat: IsChat = noChat): number {
  if (!isLiveAgent(c)) return 2;
  if (isSession(c, chat)) return 0;
  return c.state === "idle" ? 2 : 1;
}

/** running sessions first, then runs at work or waiting, then the rest;
 *  in each by status (waiting on you, stalled, working, background, idle,
 *  lost, ended), newest start first */
export function orderCards(cards: readonly AgentCard[], chat: IsChat = noChat, status: StatusOf = cardStatus): AgentCard[] {
  return [...cards].sort(
    (a, b) => tierOf(a, chat) - tierOf(b, chat) || RANK[status(a)] - RANK[status(b)] || b.startedAt - a.startedAt || a.id.localeCompare(b.id),
  );
}

export const liveCount = (cards: readonly AgentCard[]): number => cards.filter(isLiveAgent).length;

/** whether any of them waits on you: a permission, a question, an ask */
export const anyWaiting = (cards: readonly AgentCard[], status: StatusOf = cardStatus): boolean => cards.some((c) => status(c) === "waiting");

/** The agents section's header: the running agents by status, waiting
 *  first ("1 waiting · 2 working · 1 idle"), or with none running how many
 *  stopped within the day ("3 earlier"), or nothing. */
export function agentsHead(live: readonly AgentCard[], past: readonly AgentCard[], status: StatusOf = cardStatus): { state: AgentStatus | "past"; text: string }[] {
  const out: { state: AgentStatus | "past"; text: string }[] = [];
  for (const state of AGENT_STATUSES) {
    const n = live.filter((c) => status(c) === state).length;
    if (n) out.push({ state, text: `${n} ${state}` });
  }
  if (out.length === 0 && past.length > 0) out.push({ state: "past", text: `${past.length} earlier` });
  return out;
}

/** The running cards, and the ones that ended or were lost within `span`
 *  of `now`; anything older is left out. Each in `orderCards` order. */
export function splitRecent(
  cards: readonly AgentCard[],
  now: number,
  chat: IsChat = noChat,
  o: { span?: number; status?: StatusOf } = {},
): { live: AgentCard[]; past: AgentCard[] } {
  const span = o.span ?? DAY;
  const live: AgentCard[] = [];
  const past: AgentCard[] = [];
  for (const c of cards) {
    if (isLiveAgent(c)) live.push(c);
    else if ((c.endedAt ?? c.seenAt) >= now - span) past.push(c);
  }
  return { live: orderCards(live, chat, o.status), past: orderCards(past, chat, o.status) };
}

/** what a row calls an agent: its handle, or for a scan card (no handle,
 *  nothing reads a DM for it) its harness and pid */
export const cardName = (c: AgentCard): string => c.handle || `${c.harness}${c.where.pid !== null ? ` pid ${c.where.pid}` : ""}`;

/** "working: Bash", "waiting on you: permission", "background: 1 shell",
 *  "idle", "lost" (core/agentstatus `statusWord`) */
export const stateWord = (c: AgentCard, f: StatusFacts = {}): string => statusWord(c, f);

/** the machine a card runs on, as the page names it: a canopy backend's
 *  own name when the card came from one, else the tailnet node */
export const machineOf = (c: AgentCard): string => c.where.canopy?.backend || c.node;

/** "canopy shell on mini", "kitty on ericmac", "container on mini", "scan on mini" */
export function whereWord(c: AgentCard): string {
  const cw = c.where.canopy;
  if (cw?.term) return `canopy shell on ${cw.backend || c.node}`;
  if (cw?.run) return `canopy run on ${cw.backend || c.node}`;
  if (c.origin === "scan") return `scan on ${c.node}`;
  if (c.where.container) return `container on ${c.node}`;
  if (c.where.term) return `${c.where.term} on ${c.node}`;
  return `on ${c.node}`;
}

/** "me/app" off a repo's web url, the host dropped */
export function repoName(url: string | null): string | null {
  if (!url) return null;
  try {
    return new URL(url).pathname.replace(/^\/+|\/+$/g, "").replace(/\.git$/, "") || null;
  } catch {
    return null;
  }
}

/** "me/app · main", or the folder's last part for a card that names no repo */
export function repoWord(c: AgentCard): string {
  const name = repoName(c.repo) ?? (c.cwd ? c.cwd.replace(/\/+$/, "").split("/").pop() || c.cwd : "");
  return [name, c.branch].filter(Boolean).join(" · ");
}

function span(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < DAY / 1000) return `${Math.floor(s / 3600)}h`;
  return `${Math.floor(s / 86400)}d`;
}

/** a run's length as a person says it, to the minute: "45s", "12m",
 *  "1h 12m", "2d 3h" */
export function durationWord(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`;
  const d = Math.floor(h / 24);
  return h % 24 ? `${d}d ${h % 24}h` : `${d}d`;
}

/** when a card's run stopped: its end, its last beat once lost, else now */
export const runEnd = (c: AgentCard, now: number): number => (c.state === "ended" ? (c.endedAt ?? c.seenAt) : c.state === "lost" ? c.seenAt : now);

/** how long it has run, or ran */
export const runMs = (c: AgentCard, now: number): number => Math.max(0, runEnd(c, now) - c.startedAt);

/** how long: "1h 12m" running, "ran 42m, ended 3h ago", "ran 2h, lost 5m
 *  ago" (since its last beat) */
export function ageWord(c: AgentCard, now: number): string {
  if (c.state === "ended") return `ran ${durationWord(runMs(c, now))}, ended ${span(now - (c.endedAt ?? c.seenAt))} ago`;
  if (c.state === "lost") return `ran ${durationWord(runMs(c, now))}, lost ${span(now - c.seenAt)} ago`;
  return durationWord(runMs(c, now));
}

/** local midnight of the day `now` is in */
export function dayStartOf(now: number): number {
  const d = new Date(now);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** the part of a card's run since `dayStart` */
export const todayMs = (c: AgentCard, now: number, dayStart: number): number => Math.max(0, runEnd(c, now) - Math.max(c.startedAt, dayStart));

/** The registry tab's summary: the live agents by state, the machines and
 *  repos they are on, the day's starts and ends, every agent's time since
 *  midnight added up, the longest running and the harnesses. */
export interface RegistrySummary {
  live: number;
  /** the live ones by status (core/agentstatus) */
  working: number;
  stalled: number;
  waiting: number;
  background: number;
  idle: number;
  machines: number;
  repos: number;
  startedToday: number;
  endedToday: number;
  lostToday: number;
  todayMs: number;
  longest: AgentCard | null;
  harnesses: { harness: AgentCard["harness"]; count: number }[];
}

export function registrySummary(cards: readonly AgentCard[], now: number, dayStart = dayStartOf(now), status: StatusOf = cardStatus): RegistrySummary {
  const out: RegistrySummary = {
    live: 0,
    working: 0,
    stalled: 0,
    waiting: 0,
    background: 0,
    idle: 0,
    machines: 0,
    repos: 0,
    startedToday: 0,
    endedToday: 0,
    lostToday: 0,
    todayMs: 0,
    longest: null,
    harnesses: [],
  };
  const machines = new Set<string>();
  const repos = new Set<string>();
  const harnesses = new Map<AgentCard["harness"], number>();
  for (const c of cards) {
    if (c.startedAt >= dayStart) out.startedToday++;
    if (c.state === "ended" && (c.endedAt ?? c.seenAt) >= dayStart) out.endedToday++;
    if (c.state === "lost" && c.seenAt >= dayStart) out.lostToday++;
    out.todayMs += todayMs(c, now, dayStart);
    if (!isLiveAgent(c)) continue;
    out.live++;
    const s = status(c);
    if (s === "working" || s === "stalled" || s === "waiting" || s === "background") out[s]++;
    else out.idle++;
    machines.add(machineOf(c));
    const repo = urlKey(c.repo) ?? (c.cwd || null);
    if (repo) repos.add(repo);
    harnesses.set(c.harness, (harnesses.get(c.harness) ?? 0) + 1);
    if (!out.longest || c.startedAt < out.longest.startedAt) out.longest = c;
  }
  out.machines = machines.size;
  out.repos = repos.size;
  out.harnesses = [...harnesses].map(([harness, count]) => ({ harness, count })).sort((a, b) => b.count - a.count || a.harness.localeCompare(b.harness));
  return out;
}

/** one agent's run on the day's timeline, cut at its left edge */
export interface Lane {
  card: AgentCard;
  start: number;
  end: number;
  /** it started before the timeline does */
  clipped: boolean;
}

export interface Timeline {
  from: number;
  to: number;
  lanes: Lane[];
  ticks: { at: number; label: string }[];
}

/** how many lanes the timeline draws: the live ones first, then the latest
 *  to stop */
export const TIMELINE_LANES = 24;
const HOUR = 3_600_000;
const TICK_STEPS = [15, 30, 60, 120, 180, 360].map((m) => m * 60_000);

const pad2 = (n: number): string => String(n).padStart(2, "0");

/** "09:30", local */
export function clockWord(ms: number): string {
  const d = new Date(ms);
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

/** The day's runs as lanes over time, earliest start first: every live card
 *  and every one that stopped since `dayStart`. It spans from the earliest
 *  start (never before midnight, a run from before cut there) to now, an
 *  hour at least; ticks fall on the local clock, eight at most. */
export function timelineOf(cards: readonly AgentCard[], now: number, dayStart = dayStartOf(now), max = TIMELINE_LANES): Timeline {
  const kept = cards
    .filter((c) => isLiveAgent(c) || runEnd(c, now) >= dayStart)
    .sort((a, b) => Number(isLiveAgent(b)) - Number(isLiveAgent(a)) || runEnd(b, now) - runEnd(a, now) || a.id.localeCompare(b.id))
    .slice(0, max);
  const earliest = Math.min(now, ...kept.map((c) => c.startedAt));
  const from = Math.min(Math.max(dayStart, earliest), now - HOUR);
  const lanes = kept
    .map((card) => {
      const start = Math.max(card.startedAt, from);
      return { card, start, end: Math.max(start, runEnd(card, now)), clipped: card.startedAt < from };
    })
    .sort((a, b) => a.start - b.start || a.card.id.localeCompare(b.card.id));
  const step = TICK_STEPS.find((s) => (now - from) / s <= 8) ?? TICK_STEPS[TICK_STEPS.length - 1]!;
  const base = dayStartOf(from);
  const ticks: Timeline["ticks"] = [];
  for (let at = base + Math.ceil((from - base) / step) * step; at <= now; at += step) ticks.push({ at, label: clockWord(at) });
  return { from, to: now, lanes, ticks };
}

/** The backend that can read a card's transcript: the canopy backend it
 *  ran under, else one the page shows on the same machine, learned from
 *  another card that ran under a canopy backend on that node or by a
 *  backend named as the node is. Null for a card with no session (a scan's)
 *  or another harness, and for a machine no backend here is on. */
export function readerOf(card: AgentCard, shown: readonly string[], cards: readonly AgentCard[]): string | null {
  if (!card.session || card.harness === "other") return null;
  const own = card.where.canopy?.backend;
  if (own && shown.includes(own)) return own;
  for (const c of cards) {
    const b = c.where.canopy?.backend;
    if (b && c.node === card.node && shown.includes(b)) return b;
  }
  const node = card.node.toLowerCase();
  return shown.find((b) => b.toLowerCase() === node) ?? null;
}

/** a state the page saw a card take, and when */
export interface TrailMark {
  state: AgentCard["state"];
  at: number;
  /** what it waited on, for a wait */
  waiting?: string;
}

/** how many marks a card keeps, the oldest dropped */
export const TRAIL_CAP = 24;
/** a card first heard of this soon after its start is a start the page saw */
const FRESH = 2 * 60_000;

/** What the page saw of each card's states, laid over `trail`: a mark on
 *  each change of state (a new wait counts), and one for a card heard of
 *  within `FRESH` of its start; a card the page met later has no mark
 *  until it changes, since when it took its state is not known. `after` is
 *  the registry with `cards` laid in, so one it passed over (older than
 *  the card held) marks nothing; `gone` are dropped. The same object when
 *  nothing moved. */
export function markTrail(
  trail: Record<string, TrailMark[]>,
  before: Record<string, AgentCard>,
  after: Record<string, AgentCard>,
  cards: readonly AgentCard[],
  at: number,
  gone: readonly string[] = [],
): Record<string, TrailMark[]> {
  let next: Record<string, TrailMark[]> | null = null;
  for (const c of cards) {
    if (after[c.id] !== c) continue;
    const prev = Object.hasOwn(before, c.id) ? before[c.id] : undefined;
    const moved = prev ? prev.state !== c.state || (c.state === "waiting" && c.waiting !== prev.waiting) : isLiveAgent(c) && at - c.startedAt <= FRESH;
    if (!moved) continue;
    const mark: TrailMark = { state: c.state, at };
    if (c.state === "waiting" && c.waiting) mark.waiting = c.waiting;
    next ??= { ...trail };
    const list = [...(next[c.id] ?? []), mark];
    next[c.id] = list.length > TRAIL_CAP ? list.slice(-TRAIL_CAP) : list;
  }
  for (const id of gone) {
    if (!Object.hasOwn(next ?? trail, id)) continue;
    next ??= { ...trail };
    delete next[id];
  }
  return next ?? trail;
}

/** the stretch a status counts its time in: background is time at the
 *  prompt, and a stall is time at work */
const stretchOf = (s: AgentStatus): AgentStatus => (s === "background" ? "idle" : s === "stalled" ? "working" : s);

/**
 * Since when a live card has been as its status says, when the page saw it
 * change; null when it did not. A stall counts from its pulse's quiet. Idle
 * runs from the turn's end, so the "your turn" notice Claude sends a minute
 * later starts no new stretch. Each wait on you is its own: a wait that
 * names a new thing counts from then.
 */
export function stateSince(c: AgentCard, marks: readonly TrailMark[] | undefined, f: StatusFacts = {}): number | null {
  if (!isLiveAgent(c)) return null;
  const now = agentStatus(c, f);
  if (now === "stalled" && f.pulse && f.pulse.stalledSince !== null) return f.pulse.stalledSince;
  const want = stretchOf(now);
  const list = marks ?? [];
  let since: number | null = null;
  for (let i = list.length - 1; i >= 0; i--) {
    const m = list[i];
    if (!m || stretchOf(statusFromState(m.state, m.waiting)) !== want) break;
    since = m.at;
    if (want === "waiting") break;
  }
  return since;
}

export type CardGrouping = "machine" | "repo";

export interface CardGroup {
  key: string;
  label: string;
  cards: AgentCard[];
  live: number;
}

/** Cards in groups by machine or by repo, each group's cards in the order
 *  given, so the order `splitRecent` gave them with the pulses' statuses
 *  stands (a sort here would read the card's own status alone); groups
 *  with more running first, then by name, cards with no repo last. `chat`
 *  is kept for the callers that pass it. */
export function groupCards(cards: readonly AgentCard[], by: CardGrouping, _chat: IsChat = noChat): CardGroup[] {
  const groups = new Map<string, CardGroup>();
  for (const c of cards) {
    const key = by === "machine" ? machineOf(c) : (urlKey(c.repo) ?? "");
    const label = by === "machine" ? key : (repoName(c.repo) ?? "no repo");
    const g = groups.get(key) ?? { key, label, cards: [], live: 0 };
    g.cards.push(c);
    if (isLiveAgent(c)) g.live++;
    groups.set(key, g);
  }
  return [...groups.values()]
    .sort((a, b) => Number(a.key === "") - Number(b.key === "") || b.live - a.live || a.label.localeCompare(b.label));
}

/** The shell a card runs in, qualified for this page, when it is a canopy
 *  shell on a backend the page shows; null for any other card. */
export function joinTarget(c: AgentCard, shown: readonly string[], qual: (backend: string, id: string) => string): string | null {
  const cw = c.where.canopy;
  if (!cw?.term || !cw.backend || !shown.includes(cw.backend)) return null;
  return qual(cw.backend, cw.term);
}

/** a path from one folder to another, `..` where they part */
export function relPath(from: string, to: string): string {
  const a = from.split("/").filter(Boolean);
  const b = to.split("/").filter(Boolean);
  let i = 0;
  while (i < a.length && i < b.length && a[i] === b[i]) i++;
  return [...a.slice(i).map(() => ".."), ...b.slice(i)].join("/");
}

/** Where a card's transcript opens: through a home checkout (the openers
 *  take a repo and a path in it), when the agent ran in a canopy shell or
 *  run on the home backend, so the file is on the machine the openers
 *  reach; null otherwise, since a path on another machine opens nothing. */
export function transcriptTarget(c: AgentCard, home: string, homeRepos: readonly Repo[]): { repoId: string; file: string } | null {
  if (!c.transcript?.startsWith("/") || c.where.canopy?.backend !== home) return null;
  const local = homeRepos.filter((r) => !r.host && !r.forge);
  const repo =
    local.filter((r) => c.cwd && under(c.cwd, r.path)).sort((a, b) => b.path.length - a.path.length)[0] ?? repoOfCard(c, local);
  return repo ? { repoId: repo.id, file: relPath(repo.path, c.transcript) } : null;
}

/** Cards held by id with `incoming` laid over them, a card older than the
 *  one held (a list that raced an event) passed over, and `gone` dropped;
 *  the same object when nothing moved. */
export function mergeCards(held: Record<string, AgentCard>, incoming: readonly AgentCard[], gone: readonly string[] = []): Record<string, AgentCard> {
  let next: Record<string, AgentCard> | null = null;
  for (const c of incoming) {
    const had = held[c.id];
    if (had && (had.seenAt > c.seenAt || had === c)) continue;
    next ??= { ...held };
    next[c.id] = c;
  }
  for (const id of gone) {
    if (!(id in (next ?? held))) continue;
    next ??= { ...held };
    delete next[id];
  }
  return next ?? held;
}

/** A whole list read as the cards held: what it names, each unless the one
 *  held is newer. `since` names the cards an event told of while the list
 *  was on its way: what the event said stands, whatever the list says (the
 *  broker marks a card lost without a new beat, so a tie is no proof), a
 *  card it brought in is kept though the list lacks it, and one it said
 *  was gone stays gone. */
export function replaceCards(
  held: Record<string, AgentCard>,
  list: readonly AgentCard[],
  since: (id: string) => boolean = () => false,
): Record<string, AgentCard> {
  const out: Record<string, AgentCard> = {};
  for (const c of list) {
    const had = Object.hasOwn(held, c.id) ? held[c.id] : undefined;
    if (since(c.id)) {
      if (had) out[c.id] = had;
      continue;
    }
    out[c.id] = had && had.seenAt > c.seenAt ? had : c;
  }
  for (const [id, had] of Object.entries(held)) if (!Object.hasOwn(out, id) && since(id)) out[id] = had;
  return out;
}

/** A folder and every folder it sits in, itself first: the paths `under`
 *  matches it to ("/a/b" for "/a/b/c" and for "/a/b/"). */
function folders(cwd: string): string[] {
  const out = [cwd];
  for (let i = cwd.lastIndexOf("/"); i > 0; i = cwd.lastIndexOf("/", i - 1)) out.push(cwd.slice(0, i));
  return out;
}

/** Every repo card's agents at once, by the repo card's key, the way
 *  `cardsFor` finds them one card at a time: the url keys looked up in one
 *  map, and a card that names no repo by its folder and the ones above it
 *  looked up in a map of the local checkouts. The registry keeps every
 *  ended session (1,330 cards with no repo on 2026-12-01), so testing each
 *  of them against each checkout cost the board ~180 ms a repo event. */
export function cardsByRepoCard(repoCards: readonly RepoCard[], cards: readonly AgentCard[], backendOf: (id: string) => string = () => ""): Map<string, AgentCard[]> {
  const byKey = new Map<string, AgentCard[]>();
  const loose: AgentCard[] = [];
  for (const c of cards) {
    const k = urlKey(c.repo);
    if (!k) {
      loose.push(c);
      continue;
    }
    const list = byKey.get(k);
    if (list) list.push(c);
    else byKey.set(k, [c]);
  }
  // the checkouts `cardOnRepo` matches by folder: local ones, by path
  const byPath = new Map<string, { repo: Repo; backend: string }[]>();
  for (const rc of repoCards) {
    for (const r of rc.checkouts) {
      const p = r.path.replace(/\/+$/, "");
      if (r.host || r.forge || p === "") continue;
      const at = { repo: r, backend: backendOf(r.id) };
      const list = byPath.get(p);
      if (list) list.push(at);
      else byPath.set(p, [at]);
    }
  }
  const looseOn = new Map<Repo, AgentCard[]>();
  for (const c of loose) {
    if (!c.cwd) continue;
    const on = c.where.canopy?.backend;
    for (const p of folders(c.cwd)) {
      for (const { repo, backend } of byPath.get(p) ?? []) {
        if (on && backend && on !== backend) continue;
        const list = looseOn.get(repo);
        if (list) list.push(c);
        else looseOn.set(repo, [c]);
      }
    }
  }
  const out = new Map<string, AgentCard[]>();
  for (const rc of repoCards) {
    const found = new Set<AgentCard>();
    for (const r of rc.checkouts) {
      for (const k of repoKeys(r)) for (const c of byKey.get(k) ?? []) found.add(c);
      for (const c of looseOn.get(r) ?? []) found.add(c);
    }
    if (found.size) out.set(rc.key, orderCards([...found]));
  }
  return out;
}

/** What `cardsByRepoCard` reads of the repo cards, as one string: each
 *  card's key and its checkouts' ids, folders, links, remotes and whether
 *  each lives on another host or a forge. A repo event that only moves a
 *  checkout's git status leaves it the same, so the join need not run. */
export function joinKey(repoCards: readonly RepoCard[]): string {
  const parts: string[] = [];
  for (const rc of repoCards) {
    parts.push(`#${rc.key}`);
    for (const r of rc.checkouts) parts.push(r.id, r.path, r.link ?? "", (r.remotes ?? []).join(" "), r.host ? `h:${r.host}` : "", r.forge ? "f" : "");
  }
  return parts.join("\n");
}
