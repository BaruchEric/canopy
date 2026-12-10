import { describe, expect, test } from "bun:test";
import { qualify, split, type Reg } from "./backends";
import type { StandingManager } from "../../src/core/standing";
import {
  mergeHistory,
  qDevice,
  qEvent,
  qFleet,
  qFlow,
  qGrep,
  qHistory,
  qJob,
  qKept,
  qManager,
  qMemory,
  qRepo,
  qStatus,
  qRun,
  qScan,
  qSprout,
  qSproutDetail,
  qTask,
  qTerm,
  qWorktrees,
} from "./qualify";
import type {
  Device,
  Fleet,
  TaskInfo,
  Flow,
  HistoryOverview,
  Job,
  KeptShell,
  Repo,
  RepoHistory,
  Run,
  ScanResult,
  ServerEvent,
  Sprout,
  TermInfo,
  WorktreeRepoInfo,
  WorktreesInfo,
} from "../../src/core/types";
import type { Collision } from "../../src/core/touch";

const reg: Reg = { home: "mini", names: ["mini", "mac"] };
const q = (id: string) => qualify(reg, "mac", id);
const back = (id: string) => split(reg, id);

const repo = { id: "a/b", name: "b", path: "/x/a/b", group: "a", source: "launch", status: null } as Repo;
const run = { id: "r1", repoId: "a/b" } as Run;
const flow = { id: "f1", repoId: "a/b", fleetId: "fl1", steps: [{ name: "s", status: "passed", runId: "r1" }, { name: "t", status: "pending" }] } as Flow;
const fleet = { id: "fl1", repos: [{ repoId: "a/b", flowId: "f1" }, { repoId: "c", skipped: "clean" }] } as Fleet;
const job = { id: "j1", repoId: "a/b" } as Job;
const term = { id: "0123456789abcdef0123456789abcdef", repoId: "a/b" } as TermInfo;
const kept = { id: "0123456789abcdef0123456789abcdef", repoId: "a/b" } as KeptShell;
const device = { id: "00ff00ff00ff00ff", name: "phone" } as Device;
const sprout = {
  id: "sp_000000000001",
  repoId: "_incubator/coins",
  flows: [{ workflow: "clarify", flowId: "f1", outcome: "done" }],
  retro: { flowId: "f2" },
  work: { kind: "extend", target: "a/b", remote: "https://github.com/o/b.git", branch: "new/coins" },
} as unknown as Sprout;

describe("shapes", () => {
  test("a repo, its source and a forge clone's id", () => {
    const out = qRepo(q, { ...repo, forge: { clonedAs: "a/c" } } as Repo);
    expect(out.id).toBe("mac|a/b");
    expect(out.source).toBe("mac|launch");
    expect(out.forge?.clonedAs).toBe("mac|a/c");
    expect(back(out.id)).toEqual(["mac", "a/b"]);
    expect(repo.id).toBe("a/b");
  });
  test("a scan's repos and sources", () => {
    const scan = { root: "/x", repos: [repo], sources: [{ id: "launch", label: "x" }], scannedAt: 1, backend: { openers: false, sshHost: null } } as unknown as ScanResult;
    const out = qScan(q, scan);
    expect(out.repos[0]?.id).toBe("mac|a/b");
    expect(out.sources[0]?.id).toBe("mac|launch");
    expect(out.root).toBe("/x");
  });
  test("runs, flows, fleets, jobs, shells, kept shells, devices", () => {
    expect(qRun(q, run)).toMatchObject({ id: "mac|r1", repoId: "mac|a/b" });
    // a workspace run's other members are repo ids too (FR-073)
    expect(qRun(q, { ...run, alsoIn: ["c/d"] }).alsoIn).toEqual(["mac|c/d"]);
    expect(qRun(q, run).alsoIn).toBeUndefined();
    const coord = qRun(q, {
      ...run,
      tasks: [
        { id: "t1", title: "x", repo: "a/b", note: "n", action: "ask", state: "running", run: "r2" },
        { id: "t2", title: "y", repo: "c", note: "n", action: "propose", state: "proposed" },
        { id: "t3", title: "z", repo: "a/b", note: "n", action: "ask", state: "running", flow: "f1", branch: "b1", after: ["t1"] },
      ],
    } as Run);
    expect(coord.tasks?.map((t) => [t.id, t.repo, t.run])).toEqual([
      ["t1", "mac|a/b", "mac|r2"],
      ["t2", "mac|c", undefined],
      ["t3", "mac|a/b", undefined],
    ]);
    // a card's flow and branch are the backend's ids; after names cards, not ids
    expect(coord.tasks?.[2]).toMatchObject({ flow: "mac|f1", branch: "mac|b1", after: ["t1"] });
    expect(coord.tasks?.[0]?.flow).toBeUndefined();
    // a project card's sprout is the backend's, like the store's sprout keys
    const proj = qRun(q, { ...run, tasks: [{ id: "t1", title: "x", repo: "~goal", note: "n", action: "project", state: "running", sprout: "sp_0123456789ab" }] } as Run);
    expect(proj.tasks?.[0]).toMatchObject({ repo: "mac|~goal", sprout: "mac|sp_0123456789ab" });
    // a tree card's own repo id is the backend's; its branch is a git name and stays
    const treed = qRun(q, { ...run, tasks: [{ id: "t1", title: "x", repo: "a/b", note: "n", action: "ask", state: "running", tree: "feat/x", treeRepo: "trees:app/feat-x" }] } as Run);
    expect(treed.tasks?.[0]).toMatchObject({ tree: "feat/x", treeRepo: "mac|trees:app/feat-x" });
    expect(coord.tasks?.[0]?.branch).toBeUndefined();
    expect(qRun(q, { ...run, parent: "r0" } as Run).parent).toBe("mac|r0");
    expect(qRun(q, { ...run, forkOf: { run: "r0", step: "s3", at: 3, how: "cut" } } as Run).forkOf).toEqual({ run: "mac|r0", step: "s3", at: 3, how: "cut" });
    // a side question names the run it was asked beside (FR-077)
    expect(qRun(q, { ...run, sideOf: { run: "r0", title: "the parent" } }).sideOf).toEqual({ run: "mac|r0", title: "the parent" });
    const f = qFlow(q, flow);
    expect(f).toMatchObject({ id: "mac|f1", repoId: "mac|a/b", fleetId: "mac|fl1" });
    expect(f.steps[0]?.runId).toBe("mac|r1");
    expect(f.steps[1]?.runId).toBeUndefined();
    const fl = qFleet(q, fleet);
    expect(fl.id).toBe("mac|fl1");
    expect(fl.repos).toEqual([{ repoId: "mac|a/b", flowId: "mac|f1" }, { repoId: "mac|c", skipped: "clean" }]);
    expect(qJob(q, job)).toMatchObject({ id: "mac|j1", repoId: "mac|a/b" });
    expect(qTerm(q, term)).toMatchObject({ id: `mac|${term.id}`, repoId: "mac|a/b" });
    expect(qKept(q, kept)).toMatchObject({ id: `mac|${kept.id}`, repoId: "mac|a/b" });
    expect(qDevice(q, device).id).toBe("mac|00ff00ff00ff00ff");
  });
  test("history keys and grep rows", () => {
    const h = { available: true, days: [], maxDay: 0, fetchedAt: 1, repos: { "a/b": {} as RepoHistory } } as HistoryOverview;
    const out = qHistory(q, h);
    expect(out.available && Object.keys(out.repos)).toEqual(["mac|a/b"]);
    const off: HistoryOverview = { available: false, reason: "x", fetchedAt: 1 };
    expect(qHistory(q, off)).toBe(off);
    expect(qGrep(q, { repo: "a/b", hits: [], truncated: false }).repo).toBe("mac|a/b");
  });
});

describe("sprouts", () => {
  test("a sprout's id, seed, flows, retro flow and extend target", () => {
    const out = qSprout(q, sprout);
    expect(out.id).toBe("mac|sp_000000000001");
    expect(out.repoId).toBe("mac|_incubator/coins");
    expect(out.flows.map((f) => f.flowId)).toEqual(["mac|f1"]);
    expect(out.retro?.flowId).toBe("mac|f2");
    expect(out.work?.kind === "extend" && out.work.target).toBe("mac|a/b");
    expect(sprout.id).toBe("sp_000000000001");
  });
  test("one with no retro or work gains none", () => {
    const out = qSprout(q, { ...sprout, retro: undefined, work: undefined });
    expect("retro" in out && out.retro !== undefined).toBe(false);
    expect(out.work).toBeUndefined();
  });
  test("a detail's sprout", () => {
    const out = qSproutDetail(q, { sprout, brief: null, intent: "x", inputsIndex: "", research: null, retro: null });
    expect(out.sprout.id).toBe("mac|sp_000000000001");
    expect(out.intent).toBe("x");
  });
});

describe("qEvent", () => {
  test("every event that carries an id comes out qualified", () => {
    const cases: [ServerEvent, (e: ServerEvent) => string[]][] = [
      [{ type: "repo", repo }, (e) => (e.type === "repo" ? [e.repo.id] : [])],
      [{ type: "run", run }, (e) => (e.type === "run" ? [e.run.id, e.run.repoId] : [])],
      [{ type: "run-gone", id: "r1" }, (e) => (e.type === "run-gone" ? [e.id] : [])],
      [{ type: "flow", flow }, (e) => (e.type === "flow" ? [e.flow.id, e.flow.repoId] : [])],
      [{ type: "flow-gone", id: "f1" }, (e) => (e.type === "flow-gone" ? [e.id] : [])],
      [{ type: "fleet", fleet }, (e) => (e.type === "fleet" ? [e.fleet.id, ...e.fleet.repos.map((r) => r.repoId)] : [])],
      [{ type: "fleet-gone", id: "fl1" }, (e) => (e.type === "fleet-gone" ? [e.id] : [])],
      [{ type: "job", job }, (e) => (e.type === "job" ? [e.job.id, e.job.repoId] : [])],
      [{ type: "job-gone", id: "j1" }, (e) => (e.type === "job-gone" ? [e.id] : [])],
      [{ type: "builds", repoId: "a/b", what: "built", build: "local" }, (e) => (e.type === "builds" ? [e.repoId] : [])],
      [{ type: "scenarios", repoId: "a/b", names: [{ name: "checkout", kind: "command" }], errors: [] }, (e) => (e.type === "scenarios" ? [e.repoId] : [])],
      [{ type: "terms", terms: [term] }, (e) => (e.type === "terms" ? e.terms.flatMap((t) => [t.id, t.repoId]) : [])],
      [{ type: "devices", devices: [device] }, (e) => (e.type === "devices" ? e.devices.map((d) => d.id) : [])],
      [{ type: "kept", kept: [kept] }, (e) => (e.type === "kept" ? e.kept.flatMap((k) => [k.id, k.repoId]) : [])],
      [{ type: "notes", notes: [{ id: "n-aaaaaaaa", text: "t", createdAt: 1, repoId: "a/b" }] }, (e) => (e.type === "notes" ? e.notes.flatMap((n) => [n.id, n.repoId ?? "x"]) : [])],
      [{ type: "clips", put: ["c-aaaaaaaa"], gone: ["c-bbbbbbbb"] }, (e) => (e.type === "clips" ? [...e.put, ...e.gone] : [])],
      [{ type: "incubator", sprout }, (e) => (e.type === "incubator" ? [e.sprout.id, e.sprout.repoId, ...e.sprout.flows.map((f) => f.flowId)] : [])],
      [{ type: "incubator-gone", id: "sp_000000000001" }, (e) => (e.type === "incubator-gone" ? [e.id] : [])],
      // a retro lesson is answered on the backend that keeps it (FR-062)
      [{ type: "advice", advice: [{ key: "clarify-asks-less", lesson: "Ask less.", count: 2, titles: ["a"], lastAt: 1 }] }, (e) => (e.type === "advice" ? e.advice.map((o) => o.key) : [])],
      [
        {
          type: "landing",
          landing: {
            runs: [{ id: "b1", runId: "r1", repoId: "a/b", repoPath: "/x/a/b", branch: "run/x-b1", target: "main", base: "h", dir: "/w/b1", note: "", verb: "Ask", harness: "claude", state: "ready", startedAt: 1 }],
            entries: [{ id: "b1", repoId: "a/b", repoPath: "/x/a/b", branch: "run/x-b1", target: "main", dir: "/w/b1", note: "", state: "red", tries: 0, queuedAt: 1, updatedAt: 1, fixing: "r2" }],
            orphans: [],
          },
        },
        (e) => (e.type === "landing" ? [...e.landing.runs.flatMap((r) => [r.id, r.runId, r.repoId]), ...e.landing.entries.flatMap((x) => [x.id, x.repoId, x.fixing ?? ""])] : []),
      ],
      [{ type: "run", run: { ...run, branch: { name: "run/x-b1", target: "main", base: "h", dir: "/w/b1", state: "ready", origin: "b1" } } }, (e) => (e.type === "run" && e.run.branch ? [e.run.branch.origin] : [])],
    ];
    for (const [ev, ids] of cases) {
      const out = ids(qEvent(q, ev));
      expect(out.length).toBeGreaterThan(0);
      for (const id of out) expect(back(id)[0]).toBe("mac");
    }
  });
  test("a foreign landing event qualifies collision pairs and both sides", () => {
    const collisions: Collision[] = [
      { id: "r1+r2", repoId: "a/b", run: "r1", name: "run/x-one", with: { kind: "run", run: "r2", verb: "Ask", name: "run/x-two" }, paths: ["a.ts"], at: 1 },
      { id: "r1+branch:b1", repoId: "a/b", run: "r1", name: "run/x-one", with: { kind: "branch", origin: "b1", branch: "run/x-branch" }, paths: ["b.ts"], at: 2 },
    ];
    const out = qEvent(q, { type: "landing", landing: { runs: [], entries: [], orphans: [], collisions } });

    expect(out.type === "landing" ? out.landing.collisions : []).toEqual([
      { id: "mac|r1+r2", repoId: "mac|a/b", run: "mac|r1", name: "run/x-one", with: { kind: "run", run: "mac|r2", verb: "Ask", name: "run/x-two" }, paths: ["a.ts"], at: 1 },
      { id: "mac|r1+branch:b1", repoId: "mac|a/b", run: "mac|r1", name: "run/x-one", with: { kind: "branch", origin: "mac|b1", branch: "run/x-branch" }, paths: ["b.ts"], at: 2 },
    ]);
  });
  test("a foreign worktrees event qualifies repo and run ids but preserves local paths and slot names", () => {
    const repoInfo: WorktreeRepoInfo = {
      repoId: "a/b",
      repoPath: "/work/a/b",
      want: 1,
      fileWarm: 2,
      runs: [{ dir: "/w/a/b/b1", id: "b1", runId: "r1", branch: "run/x-b1", state: "working" }],
      warm: [{ dir: "/w/a/b/warm-1", name: "warm-1", base: "deadbeef", madeAt: 1, size: 2, lockfile: null }],
      refilling: null,
      fails: [{ name: "warm-2", why: "setup failed", at: 2, fails: 1 }],
      orphans: ["/w/a/b/orphan"],
    };
    const worktrees: WorktreesInfo = { root: "/config/worktrees", free: 42, repos: [repoInfo] };
    const event: ServerEvent = { type: "worktrees", worktrees };
    expect(qEvent(q, event)).toEqual({ type: "worktrees", worktrees: qWorktrees(q, worktrees) });
    expect(qEvent(q, event)).toEqual({
      type: "worktrees",
      worktrees: {
        root: "/config/worktrees",
        free: 42,
        repos: [{
          ...repoInfo,
          repoId: "mac|a/b",
          runs: [{ dir: "/w/a/b/b1", id: "mac|b1", runId: "mac|r1", branch: "run/x-b1", state: "working" }],
        }],
      },
    });
  });
  test("a scan event qualifies its repos", () => {
    const scan = { root: "/x", repos: [repo], sources: [], scannedAt: 1, backend: { openers: false, sshHost: null } } as unknown as ScanResult;
    const out = qEvent(q, { type: "scan", result: scan });
    expect(out.type === "scan" && out.result.repos[0]?.id).toBe("mac|a/b");
  });
  test("events keyed by path or by name pass through", () => {
    for (const ev of [
      { type: "agents", agents: {} },
      { type: "launchers", launchers: {} },
      { type: "workspaces", workspaces: [] },
      { type: "work", items: [] },
      { type: "helpers", helpers: [] },
      { type: "peers", seen: [] },
      { type: "registry", cards: [], gone: ["claude:s1"] },
    ] as ServerEvent[]) {
      expect(qEvent(q, ev)).toBe(ev);
    }
  });
  test("a capacity event qualifies held start identifiers", () => {
    const info = {
      capacity: [],
      held: [{ id: "h1", what: "run", repoId: "a/b", priority: "normal" as const, why: "low window", since: 1 }],
      settings: { lowHold: 0.7, normalHold: 0.9, weeklyLowHold: 0.85, observedFiveHourUsd: null },
    };
    expect(qEvent(q, { type: "capacity", capacity: info })).toMatchObject({
      type: "capacity",
      capacity: { held: [{ id: "mac|h1", repoId: "mac|a/b" }] },
    });
  });
});

describe("mergeHistory", () => {
  const h = (days: number[]): RepoHistory => ({
    project: "p",
    sessions: 1,
    costUsd: 0,
    tokens: 0,
    commits: 0,
    first: null,
    last: null,
    days,
    daySessions: days,
  });
  const home: HistoryOverview = { available: true, days: ["2026-09-24", "2026-09-25", "2026-09-26"], maxDay: 5, fetchedAt: 1, repos: { a: h([1, 2, 3]) } };
  const mac: HistoryOverview = { available: true, days: ["2026-09-25", "2026-09-26", "2026-09-27"], maxDay: 9, fetchedAt: 2, repos: { "mac|a": h([7, 8, 9]) } };
  test("lines the others up on the first one's days", () => {
    const out = mergeHistory([home, mac]);
    expect(out?.available).toBe(true);
    if (!out?.available) return;
    expect(out.days).toEqual(home.days);
    expect(out.repos["a"]?.days).toEqual([1, 2, 3]);
    expect(out.repos["mac|a"]?.days).toEqual([0, 7, 8]);
    expect(out.repos["mac|a"]?.daySessions).toEqual([0, 7, 8]);
    expect(out.maxDay).toBe(9);
  });
  test("one overview is itself, none is null, unavailable ones step aside", () => {
    expect(mergeHistory([home])).toBe(home);
    expect(mergeHistory([])).toBeNull();
    const off: HistoryOverview = { available: false, reason: "x", fetchedAt: 1 };
    expect(mergeHistory([off])).toBe(off);
    expect(mergeHistory([off, mac])?.available).toBe(true);
  });
});

test("a task's repo and session ids are qualified", () => {
  const q = (id: string) => `mini|${id}`;
  const info: TaskInfo = { name: "dev", cmd: "x", repoId: "app", source: "detected", termId: "a".repeat(32), status: "idle", live: false, restarts: 0, viewers: [] };
  expect(qTask(q, info)).toMatchObject({ repoId: "mini|app", termId: `mini|${"a".repeat(32)}` });
  expect(qEvent(q, { type: "tasks", repoId: "app", tasks: [info] })).toMatchObject({ repoId: "mini|app", tasks: [{ repoId: "mini|app" }] });
});

test("branch origins, flow slots and both run group pointers share foreign qualification", () => {
  const branch = { name: "run/a", target: "main", base: "b", dir: "/a", state: "working" as const, origin: "a", group: "g", work: "work-a" };
  expect(qRun(q, { ...run, group: "g", branch })).toMatchObject({ group: "mac|g", branch: { origin: "mac|a", group: "mac|g", work: "work-a", name: "run/a" } });
  expect(qFlow(q, { ...flow, branch }).branch).toMatchObject({ origin: "mac|a", group: "mac|g" });
});

describe("standing managers (FR-089)", () => {
  const plainManager: StandingManager = {
    id: "m-k3f9a2bq",
    name: "canopy",
    repos: ["dev-tools/canopy", "dev-tools/tailchan"],
    createdAt: 1,
    updatedAt: 2,
    memory: { chars: 30, lines: 1, version: 3, updatedAt: 2 },
    proposed: [{ id: "p3", text: "Eric wants PRs under 400 lines", at: 2, run: "r-abc" }],
    goals: [{ run: "r-abc", goal: "fix the scan", startedAt: 1, endedAt: 2, cards: { done: 4 } }],
  };

  test("a manager's id, repos, goals' runs and proposals' runs go under the backend's name", () => {
    const m = qManager(q, plainManager);
    expect(m.id).toBe("mac|m-k3f9a2bq");
    expect(m.repos).toEqual(["mac|dev-tools/canopy", "mac|dev-tools/tailchan"]);
    expect(m.goals[0]).toEqual({ run: "mac|r-abc", goal: "fix the scan", startedAt: 1, endedAt: 2, cards: { done: 4 } });
    expect(m.proposed[0]).toEqual({ id: "p3", text: "Eric wants PRs under 400 lines", at: 2, run: "mac|r-abc" });
    expect(m.name).toBe("canopy");
    expect(m.memory).toEqual(plainManager.memory);
  });

  test("the managers frame qualifies every manager, and the memory and the digest name theirs", () => {
    expect(qEvent(q, { type: "managers", managers: [plainManager] })).toEqual({ type: "managers", managers: [qManager(q, plainManager)] });
    expect(qMemory(q, { id: "m-k3f9a2bq", text: "x", version: 1, versions: [], path: "/c/managers/m-k3f9a2bq/memory.md" })).toMatchObject({ id: "mac|m-k3f9a2bq", path: "/c/managers/m-k3f9a2bq/memory.md" });
    expect(qStatus(q, { text: "t", at: 1, manager: { id: "m-k3f9a2bq", name: "canopy" } }).manager).toEqual({ id: "mac|m-k3f9a2bq", name: "canopy" });
    expect(qStatus(q, { text: "t", at: 1 })).toEqual({ text: "t", at: 1 });
  });
});
