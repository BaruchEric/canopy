import type { RunGroup } from "../../src/core/group";
import type {
  AdviceOffer,
  Device,
  Fleet,
  Flow,
  GrepRepoResult,
  HealthCheck,
  HistoryOverview,
  Job,
  KeptShell,
  LandingInfo,
  PrWatch,
  Repo,
  Run,
  ScanResult,
  TaskInfo,
  ServerEvent,
  SourceState,
  Sprout,
  SproutDetail,
  TermInfo,
  WorktreesInfo,
  BranchTreesInfo,
} from "../../src/core/types";
import type { TriggerEvent } from "../../src/core/trigger";
import type { QuickNote } from "../../src/core/notes";
import type { Clip } from "../../src/core/clips";
import type { Collision } from "../../src/core/touch";
import type { ManagerMemory, ManagerStatus, StandingManager } from "../../src/core/standing";
export { mergeHistory } from "../../src/core/historymerge";

/* What one backend sends, with every id it minted given the backend's name
   (through `q`), so two backends' ids never meet. Pure; the api layer is
   the only caller outside the tests. Paths, names and settings maps keyed
   by path pass through: they belong to the backend and are kept per
   backend by the store. */

/** An id mapper: `qualify` with the registry and a backend filled in. */
export type Q = (id: string) => string;

/** a retro lesson on offer, keyed under the backend that keeps it */
export const qAdvice = (q: Q, o: AdviceOffer): AdviceOffer => ({ ...o, key: q(o.key) });

export const qRepo = (q: Q, r: Repo): Repo => ({
  ...r,
  id: q(r.id),
  source: q(r.source),
  ...(r.forge?.clonedAs !== undefined ? { forge: { ...r.forge, clonedAs: q(r.forge.clonedAs) } } : {}),
});

export const qSource = (q: Q, s: SourceState): SourceState => ({ ...s, id: q(s.id) });

export const qScan = (q: Q, t: ScanResult): ScanResult => ({
  ...t,
  repos: t.repos.map((r) => qRepo(q, r)),
  sources: t.sources.map((s) => qSource(q, s)),
});

export const qGroup = (q: Q, g: RunGroup): RunGroup => ({
  ...g, id: q(g.id), repoId: q(g.repoId),
  members: g.members.map(m => ({ ...m, run: q(m.run), origin: q(m.origin) })),
  ...(g.winner ? { winner: q(g.winner) } : {}),
  ...(g.scores ? { scores: Object.fromEntries(Object.entries(g.scores).map(([id, score]) => [q(id), score])) } : {}),
  ...(g.review ? { review: { ...g.review, run: q(g.review.run) } } : {}),
  ...(g.secondReview ? { secondReview: { ...g.secondReview, run: q(g.secondReview.run) } } : {}),
  ...(g.keptUntil ? { keptUntil: Object.fromEntries(Object.entries(g.keptUntil).map(([id, at]) => [q(id), at])) } : {}),
});

export const qRun = (q: Q, r: Run): Run => ({
  ...r,
  id: q(r.id),
  repoId: q(r.repoId),
  ...(r.group ? { group: q(r.group) } : {}),
  ...(r.branch ? { branch: { ...r.branch, origin: q(r.branch.origin), ...(r.branch.group ? { group: q(r.branch.group) } : {}) } } : {}),
  // a coordinator's child names it, and its cards name their repos, runs,
  // groups, flows and branches (after names cards, which are not ids)
  ...(r.parent !== undefined ? { parent: q(r.parent) } : {}),
  // a workspace run names the other members it works in (FR-073)
  ...(r.alsoIn ? { alsoIn: r.alsoIn.map(q) } : {}),
  // a fork names the run it was forked from (FR-043 plan 3)
  ...(r.forkOf ? { forkOf: { ...r.forkOf, run: q(r.forkOf.run) } } : {}),
  // a side question names the run it was asked beside (FR-077)
  ...(r.sideOf ? { sideOf: { ...r.sideOf, run: q(r.sideOf.run) } } : {}),
  ...(r.tasks
    ? {
        tasks: r.tasks.map((t) => ({
          ...t,
          repo: q(t.repo),
          ...(t.run !== undefined ? { run: q(t.run) } : {}),
          // a project card's sprout is the backend's, like the store's sprout keys
          ...(t.sprout !== undefined ? { sprout: q(t.sprout) } : {}),
          ...(t.group !== undefined ? { group: q(t.group) } : {}),
          ...(t.flow !== undefined ? { flow: q(t.flow) } : {}),
          ...(t.branch !== undefined ? { branch: q(t.branch) } : {}),
          // the tree's own repo is the backend's; `tree` is a git branch name and stays
          ...(t.treeRepo !== undefined ? { treeRepo: q(t.treeRepo) } : {}),
        })),
      }
    : {}),
});

/** The landing queue: a branch's id, its runs' and its repo's under the
 *  backend's name. Folders stay the backend's own. */
export const qLanding = (q: Q, l: LandingInfo): LandingInfo => ({
  runs: l.runs.map((r) => ({ ...r, id: q(r.id), runId: q(r.runId), repoId: q(r.repoId), ...(r.group ? { group: q(r.group) } : {}) })),
  ...(l.groups ? { groups: l.groups.map(g => qGroup(q, g)) } : {}),
  entries: l.entries.map((e) => ({ ...e, id: q(e.id), repoId: q(e.repoId), ...(e.fixing !== undefined ? { fixing: q(e.fixing) } : {}) })),
  orphans: l.orphans,
  notices: (l.notices ?? []).map((n) => ({ ...n, id: q(n.id), entry: q(n.entry), repoId: q(n.repoId) })),
  ...(l.collisions !== undefined ? {
    collisions: l.collisions.map((collision): Collision => ({
      ...collision,
      id: q(collision.id),
      repoId: q(collision.repoId),
      run: q(collision.run),
      with: collision.with.kind === "run"
        ? { ...collision.with, run: q(collision.with.run) }
        : collision.with.kind === "branch"
          ? { ...collision.with, origin: q(collision.with.origin) }
          : collision.with,
    })),
  } : {}),
});

/** Pool and run ids belong to the backend; paths and warm slots stay local. */
/** The kept worktrees (FR-051): each repo's id under the backend's name;
 *  the folders stay the backend's own. */
export const qTrees = (q: Q, info: BranchTreesInfo): BranchTreesInfo => ({
  ...info,
  repos: info.repos.map((repo) => ({ ...repo, repoId: q(repo.repoId) })),
});

export const qWorktrees = (q: Q, info: WorktreesInfo): WorktreesInfo => ({
  ...info,
  repos: info.repos.map(repo => ({
    ...repo,
    repoId: q(repo.repoId),
    runs: repo.runs.map(run => ({ ...run, id: q(run.id), runId: q(run.runId) })),
  })),
});

/** The PR watches: a branch's id, its run's and its repo's under the
 *  backend's name, and the fix run going. Folders stay the backend's own. */
export const qPrs = (q: Q, prs: readonly PrWatch[]): PrWatch[] =>
  prs.map((w) => ({ ...w, id: q(w.id), runId: q(w.runId), repoId: q(w.repoId), ...(w.fixing ? { fixing: { ...w.fixing, run: q(w.fixing.run) } } : {}) }));

/** a clip's id, by the page's ids (FR-054); a clip names no repo */
export const qClips = (q: Q, clips: readonly Clip[]): Clip[] => clips.map((c) => ({ ...c, id: q(c.id) }));

/** a note's own id and its repo's, by the page's ids (FR-020) */
export const qNotes = (q: Q, notes: readonly QuickNote[]): QuickNote[] =>
  notes.map((n) => ({ ...n, id: q(n.id), ...(n.repoId !== undefined ? { repoId: q(n.repoId) } : {}) }));

/** Trigger events: the event's id, its repo's, its run's and its branch's
 *  under the backend's name. */
export const qTriggers = (q: Q, events: readonly TriggerEvent[]): TriggerEvent[] =>
  events.map((e) => ({
    ...e,
    id: q(e.id),
    repoId: q(e.repoId),
    ...(e.runId !== undefined ? { runId: q(e.runId) } : {}),
    ...(e.branch !== undefined ? { branch: q(e.branch) } : {}),
  }));

export const qFlow = (q: Q, f: Flow): Flow => ({
  ...f,
  id: q(f.id),
  repoId: q(f.repoId),
  ...(f.branch ? { branch: { ...f.branch, origin: q(f.branch.origin), ...(f.branch.group ? { group: q(f.branch.group) } : {}) } } : {}),
  ...(f.fleetId !== undefined ? { fleetId: q(f.fleetId) } : {}),
  steps: f.steps.map((st) => (st.runId !== undefined ? { ...st, runId: q(st.runId) } : st)),
});

export const qFleet = (q: Q, f: Fleet): Fleet => ({
  ...f,
  id: q(f.id),
  repos: f.repos.map((r) => ({
    ...r,
    repoId: q(r.repoId),
    ...(r.flowId !== undefined ? { flowId: q(r.flowId) } : {}),
  })),
});

export const qTask = (q: Q, t: TaskInfo): TaskInfo => ({ ...t, repoId: q(t.repoId), termId: q(t.termId) });
export const qJob = (q: Q, j: Job): Job => ({ ...j, id: q(j.id), repoId: q(j.repoId) });

export const qTerm = (q: Q, t: TermInfo): TermInfo => ({ ...t, id: q(t.id), repoId: q(t.repoId) });

export const qKept = (q: Q, k: KeptShell): KeptShell => ({ ...k, id: q(k.id), repoId: q(k.repoId) });

/** A device's id is the browser's own, the same on every backend; qualified,
 *  one browser on two backends is two rows, each with its backend's word. */
export const qDevice = (q: Q, d: Device): Device => ({ ...d, id: q(d.id) });

/** A sprout's own id, its seed's repo id, the flows it ran and an extend's
 *  target are all the backend's, so a sheet opens the right flow. */
export const qSprout = (q: Q, s: Sprout): Sprout => ({
  ...s,
  id: q(s.id),
  repoId: q(s.repoId),
  flows: s.flows.map((f) => ({ ...f, flowId: q(f.flowId) })),
  ...(s.retro ? { retro: { ...s.retro, ...(s.retro.flowId !== undefined ? { flowId: q(s.retro.flowId) } : {}) } } : {}),
  ...(s.work?.kind === "extend" ? { work: { ...s.work, target: q(s.work.target) } } : {}),
});

export const qSproutDetail = (q: Q, d: SproutDetail): SproutDetail => ({ ...d, sprout: qSprout(q, d.sprout) });

export const qHistory = (q: Q, h: HistoryOverview): HistoryOverview =>
  h.available ? { ...h, repos: Object.fromEntries(Object.entries(h.repos).map(([id, v]) => [q(id), v])) } : h;

export const qGrep = (q: Q, g: GrepRepoResult): GrepRepoResult => ({ ...g, repo: q(g.repo) });

/** A standing manager (FR-089): its own id, its repos, the runs of its
 *  goals and of the lines they proposed, under the backend's name, as qRun
 *  qualifies a run's. A goal's run then matches the coordinator's id on the
 *  page. */
export const qManager = (q: Q, m: StandingManager): StandingManager => ({
  ...m,
  id: q(m.id),
  repos: m.repos.map(q),
  goals: m.goals.map((g) => ({ ...g, run: q(g.run) })),
  proposed: m.proposed.map((p) => ({ ...p, run: q(p.run) })),
});

/** a manager's memory names the manager; its versions and path are the backend's */
export const qMemory = (q: Q, m: ManagerMemory): ManagerMemory => ({ ...m, id: q(m.id) });

/** a status digest names the manager it covers, when there is one */
export const qStatus = (q: Q, st: ManagerStatus): ManagerStatus => (st.manager ? { ...st, manager: { ...st.manager, id: q(st.manager.id) } } : st);

export function qEvent(q: Q, ev: ServerEvent): ServerEvent {
  switch (ev.type) {
    case "repo":
      return { ...ev, repo: qRepo(q, ev.repo) };
    case "scan":
      return { ...ev, result: qScan(q, ev.result) };
    case "run":
      return { ...ev, run: qRun(q, ev.run) };
    case "flow":
      return { ...ev, flow: qFlow(q, ev.flow) };
    case "fleet":
      return { ...ev, fleet: qFleet(q, ev.fleet) };
    case "job":
      return { ...ev, job: qJob(q, ev.job) };
    case "run-gone":
    case "flow-gone":
    case "fleet-gone":
    case "job-gone":
      return { ...ev, id: q(ev.id) };
    case "builds":
    case "scenarios":
      return { ...ev, repoId: q(ev.repoId) };
    case "terms":
      return { ...ev, terms: ev.terms.map((t) => qTerm(q, t)) };
    case "devices":
      return { ...ev, devices: ev.devices.map((d) => qDevice(q, d)) };
    case "kept":
      return { ...ev, kept: ev.kept.map((k) => qKept(q, k)) };
    case "tasks":
      return { ...ev, repoId: q(ev.repoId), tasks: ev.tasks.map((t) => qTask(q, t)), ...(ev.trees ? { trees: ev.trees.map((t) => qTask(q, t)) } : {}) };
    case "incubator":
      return { ...ev, sprout: qSprout(q, ev.sprout) };
    case "incubator-gone":
      return { ...ev, id: q(ev.id) };
    case "workspaces":
    case "agents":
    case "launchers":
    case "work":
    // a repo scope is an absolute path, a step's a workflow's name: no id to qualify
    case "remembered":
    case "helpers":
    case "peers":
    case "chan":
    // the registry's cards and the asks are the broker's, named by the
    // broker's own ids; only home's are read (the store drops any other
    // backend's)
    case "registry":
    case "asks":
    // where a backend runs stages is kept per backend by the store
    case "stages":
    // the ranger's ids are its backend's own; the store qualifies its tab
    case "ranger":
    // the sweep is the home backend's alone, like the ranger
    case "sweep":
      return ev;
    case "health":
      return { ...ev, checks: ev.checks.map((c) => qCheck(q, c)) };
    // each backend keeps its own lessons, answered there by key (FR-062)
    case "advice":
      return { ...ev, advice: ev.advice.map((o) => qAdvice(q, o)) };
    case "capacity":
      return {
        ...ev,
        capacity: {
          ...ev.capacity,
          held: ev.capacity.held.map((h) => ({ ...h, id: q(h.id), repoId: q(h.repoId) })),
        },
      };
    case "landing":
      return { ...ev, landing: qLanding(q, ev.landing) };
    case "worktrees":
      return { ...ev, worktrees: qWorktrees(q, ev.worktrees) };
    case "trees":
      return { ...ev, trees: qTrees(q, ev.trees) };
    case "prs":
      return { ...ev, prs: qPrs(q, ev.prs) };
    case "triggers":
      return { ...ev, events: qTriggers(q, ev.events) };
    case "notes":
      return { ...ev, notes: qNotes(q, ev.notes) };
    case "managers":
      return { ...ev, managers: ev.managers.map((m) => qManager(q, m)) };
    case "clips":
      return { ...ev, put: ev.put.map(q), gone: ev.gone.map(q) };
    // the kit names machines, not repos: nothing to qualify
    case "kit":
    case "secrets":
    // pair ids are the backend's own and name no repo
    case "auth":
    // a roster is kept under its backend, its people's open repos by the ids
    // that backend knows (FR-074)
    case "people":
    // keep awake names no repo; the store files it under its backend
    case "awake":
    // a pulse names registry cards, whose ids are the broker's, not a backend's
    case "pulse":
    // a person's id is the backend's own and names no repo
    case "quick-replies":
      return ev;
  }
}

/** a repo's check names its repo as this page does */
export const qCheck = (q: Q, c: HealthCheck): HealthCheck => (c.scope.kind === "repo" ? { ...c, scope: { kind: "repo", repoId: q(c.scope.repoId) } } : c);
