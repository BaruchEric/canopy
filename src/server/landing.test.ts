import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { CapacityHeldError } from "../core/capacity";
import { exec } from "../core/exec";
import { pickWinner } from "../core/group";
import type { GroupDry, RunGroup } from "../core/group";
import type { EvidenceFile, LandEntry, LandingInfo, LandingRun, Repo, Run, RunBranchState, RunStep, ScenarioAnswers, ScenarioRun, ServerEvent } from "../core/types";
import { fixPrompt } from "../core/landing";
import { touchedOf, type Touched } from "../core/touch";
import { addRunTree, repoAtPath, revOf, runTreeDir } from "../core/worktree";
import { LandingHub, type CheckOutcome } from "./landing";
import { CollisionHub } from "./collisions";
import { setDirOf } from "./scenarios";

let root = "";
const sh = async (cwd: string, ...args: string[]): Promise<string> => {
  const r = await exec(["git", ...args], { cwd });
  if (r.code !== 0) throw new Error(`git ${args.join(" ")}: ${r.stderr}`);
  return r.stdout.trim();
};
const commit = async (cwd: string, name: string, body: string): Promise<string> => {
  await mkdir(join(cwd, name, ".."), { recursive: true });
  await writeFile(join(cwd, name), body);
  await sh(cwd, "add", "-A");
  await sh(cwd, "commit", "-q", "-m", `c ${name}`);
  return sh(cwd, "rev-parse", "HEAD");
};

let n = 0;
interface World {
  repo: Repo;
  hub: LandingHub;
  events: ServerEvent[];
  checks: [string, string][];
  fixes: [LandingRun, LandEntry][];
  /** who each fix was started as: its priority, interactive when unsaid */
  priorities: string[];
  /** set, the governor holds every fix that is not interactive with these words */
  hold: string | null;
  wts: string;
  dir: string;
  /** gate line → what it answers; a function may act first (move main) */
  answers: Map<string, (cwd: string) => Promise<CheckOutcome> | CheckOutcome>;
  active: Set<string>;
  /** branches the hub asked to open a PR for, and ones it dropped */
  opened: string[];
  dropped: string[];
  treeRemoved: string[];
  /** folders `stopTree` was called on, and whether each still stood then */
  stopped: [string, boolean][];
  stopLines: string[];
  stopFails: boolean;
  busy: Set<string>;
  /** side questions at work in a folder, as the runner counts them */
  sides: Map<string, number>;
  held: Set<string>;
  /** where the scenario sets live */
  scenRoot: string;
  /** the scenario runner's calls: worktree, line, set copy, timeout */
  scenarios: [string, string, string, number][];
  /** order of gate and scenario calls */
  order: string[];
  /** judge evidence reads: worktree and requested paths */
  evidence: [string, string[]][];
  working: Touched[];
  /** scenario line → what it answers; a function may act first */
  scenAnswers: Map<string, CheckOutcome | (() => CheckOutcome | Promise<CheckOutcome>)>;
  judged: string[];
  judgeAnswer: ScenarioAnswers | (() => ScenarioAnswers | Promise<ScenarioAnswers>);
  notes: string[];
  closes: string[];
  landingObserver?: (info: LandingInfo) => void;
}

/** A repo with one commit on main, gates from package.json, and a hub. */
async function world(opts: { gates?: string[]; noPackage?: boolean; judge?: false; evidence?: boolean; groupBulkEligible?: (rec: LandingRun) => boolean } = {}): Promise<World> {
  const path = join(root, `repo${++n}`);
  await exec(["git", "init", "-q", "-b", "main", path]);
  await sh(path, "config", "user.email", "t@t");
  await sh(path, "config", "user.name", "t");
  await commit(path, "a.txt", "one\ntwo\nthree\n");
  if (!opts.noPackage) {
    const scripts = Object.fromEntries((opts.gates ?? ["lint", "test"]).map((g) => [g, `echo ${g}`]));
    await commit(path, "package.json", JSON.stringify({ scripts }));
  }
  const repo: Repo = { id: `repo${n}`, name: `repo${n}`, path, group: "", source: "root", status: null };
  const w: World = {
    repo,
    events: [],
    checks: [],
    fixes: [],
    priorities: [],
    hold: null,
    wts: join(root, `wts${n}`),
    dir: join(root, `landing${n}`),
    answers: new Map(),
    active: new Set(),
    opened: [],
    dropped: [],
    treeRemoved: [],
    stopped: [],
    stopLines: [],
    stopFails: false,
    busy: new Set(),
    sides: new Map(),
    held: new Set(),
    scenRoot: join(root, `scen${n}`),
    scenarios: [],
    order: [],
    evidence: [],
    working: [],
    scenAnswers: new Map(),
    judged: [],
    judgeAnswer: { satisfied: { choice: "yes", probabilities: { yes: 1 } }, evidence: { probability: 0.8 } },
    notes: [],
    closes: [],
    hub: null as unknown as LandingHub,
  };
  let fixN = 0;
  w.hub = new LandingHub({
    broadcast: (ev) => {
      w.events.push(ev);
      if (ev.type === "landing") w.landingObserver?.(ev.landing);
    },
    treeRemoved: (path) => w.treeRemoved.push(path),
    stopTree: async (dir) => {
      w.stopped.push([dir, existsSync(dir)]);
      if (w.stopFails) throw new Error("tmux said no");
      return w.stopLines;
    },
    treeBusy: (dir) => w.busy.has(dir),
    sidesIn: (dir) => w.sides.get(dir) ?? 0,
    repo: (id) => (id === repo.id ? repo : undefined),
    repoByPath: (p) => repoAtPath([repo], p),
    check: async (cwd, line) => {
      w.checks.push([cwd, line]);
      w.order.push(`check:${line}`);
      const a = w.answers.get(line);
      return a ? a(cwd) : { exit: 0, output: "" };
    },
    startFix: (rec, entry, how) => {
      const priority = how?.priority ?? "interactive";
      if (w.hold !== null && priority !== "interactive") throw new CapacityHeldError({ hold: "window", until: null, why: w.hold });
      w.fixes.push([rec, entry]);
      w.priorities.push(priority);
      const run = { ...fakeRun(rec.repoId, { name: rec.branch, target: rec.target, base: rec.base, dir: rec.dir, origin: rec.id }, "working"), id: `fix${++fixN}` };
      // the runner reports a run the moment it starts
      w.hub.onRun(run);
      return run;
    },
    runActive: (id) => w.active.has(id),
    ...(opts.groupBulkEligible ? { groupBulkEligible: opts.groupBulkEligible } : {}),
    openPr: (id) => {
      w.opened.push(id);
    },
    dropped: (id) => w.dropped.push(id),
    prHeld: (id) => w.held.has(id),
    working: () => w.working,
    scenario: async (cwd, line, setDir, ms) => {
      w.scenarios.push([cwd, line, setDir, ms]);
      w.order.push(`scenario:${line}`);
      const a = w.scenAnswers.get(line);
      return typeof a === "function" ? await a() : (a ?? { exit: 0, output: "" });
    },
    ...(opts.evidence ? { evidence: async (cwd: string, paths: string[]): Promise<EvidenceFile[]> => {
      w.evidence.push([cwd, paths]);
      return paths.map((path) => ({ path, text: `observed ${path}` }));
    } } : {}),
    scenariosRoot: w.scenRoot,
    judge: opts.judge === false ? null : async state => {
      w.judged.push(state);
      return typeof w.judgeAnswer === "function" ? await w.judgeAnswer() : w.judgeAnswer;
    },
    dir: w.dir,
    worktrees: w.wts,
    work: {
      note: (id, text) => w.notes.push(`${id} ${text}`),
      close: (id, state, text) => w.closes.push(`${id} ${state} ${text}`),
      link: () => {},
    },
  });
  return w;
}

const fakeRun = (repoId: string, b: { name: string; target: string; base: string; dir: string; origin: string; work?: string; group?: string }, state: RunBranchState): Run => ({
  id: b.origin,
  repoId,
  action: "propose",
  verb: "Plan, then build",
  progress: "building",
  expectsChange: true,
  chat: false,
  harness: "claude",
  session: `sess-${b.origin}`,
  note: `work ${b.origin}`,
  status: state === "working" ? "working" : "done",
  startedAt: 1,
  ...(state === "working" ? {} : { endedAt: 2 }),
  steps: [],
  prompt: null,
  branch: { ...b, state },
});

/** A finished branch run whose worktree holds one commit writing `file`. */
async function readyRun(w: World, id: string, file: string, body: string, work?: string, group?: string): Promise<Run> {
  const dir = runTreeDir(w.repo.path, id, w.wts);
  const base = (await revOf(w.repo.path, "main"))!;
  const name = `run/x-${id}`;
  await addRunTree(w.repo.path, dir, name, base);
  await commit(dir, file, body);
  const run = fakeRun(w.repo.id, { name, target: "main", base, dir, origin: id, ...(work ? { work } : {}), ...(group ? { group } : {}) }, "ready");
  w.hub.onRun(run);
  return run;
}

const entryOf = (w: World, id: string): LandEntry | undefined => w.hub.info().entries.find((e) => e.id === id);

/** A second hub on the same records and worktrees, as after a restart. */
const rehub = (w: World): LandingHub =>
  new LandingHub({
    broadcast: () => {},
    repo: (id) => (id === w.repo.id ? w.repo : undefined),
    repoByPath: (p) => repoAtPath([w.repo], p),
    check: async () => ({ exit: 0, output: "" }),
    startFix: () => {
      throw new Error("no fix here");
    },
    runActive: () => false,
    scenario: async () => ({ exit: 0, output: "" }),
    scenariosRoot: w.scenRoot,
    judge: null,
    dir: w.dir,
    worktrees: w.wts,
    work: {
      note: (id, text) => w.notes.push(`${id} ${text}`),
      close: (id, state, text) => w.closes.push(`${id} ${state} ${text}`),
      link: () => {},
    },
  });

/** A scenario file in the world's set: a command one running `run`, or `text` as written. */
async function addScenario(w: World, name: string, run?: string, text?: string): Promise<void> {
  const dir = setDirOf(w.scenRoot, w.repo.path);
  await mkdir(dir, { recursive: true });
  await writeFile(join(dir, `${name}.md`), text ?? `---\nname: ${name}\nkind: command\n${run ? `run: ${run}\n` : ""}---\n`);
}

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), "canopy-land-"));
});
afterAll(async () => {
  await rm(root, { recursive: true, force: true });
});

describe("landing", () => {
  test("an entry joining the queue is marked when a working run's set holds its files", async () => {
    const w = await world();
    await readyRun(w, "ov1", "b.txt", "b\n");
    w.working = [touchedOf({ id: "k", verb: "Ask", steps: [{ id: "1", at: 1, kind: "tool", tool: { name: "Write", title: "", status: "ok", paths: ["b.txt"] } }] })];
    await w.hub.land("ov1");
    expect(entryOf(w, "ov1")?.overlap).toEqual({ with: "Ask run k", paths: ["b.txt"] });
    expect(w.hub.info().collisions).toEqual([]);
  });

  test("a ready run lands: gates in its worktree in order, main fast-forwards, branch and worktree go", async () => {
    const w = await world();
    const run = await readyRun(w, "aa11", "b.txt", "b\n");
    const tip = await revOf(run.branch!.dir, "HEAD");
    await w.hub.land("aa11");
    await w.hub.idle();
    const e = entryOf(w, "aa11")!;
    expect(e.state).toBe("landed");
    expect(e.head).toBe(tip!);
    expect(await revOf(w.repo.path, "HEAD")).toBe(tip);
    expect(w.checks).toEqual([
      [run.branch!.dir, "bun run lint"],
      [run.branch!.dir, "bun run test"],
    ]);
    expect(existsSync(run.branch!.dir)).toBe(false);
    expect(await revOf(w.repo.path, "run/x-aa11")).toBeNull();
    expect(w.hub.info().runs).toEqual([]);
    // the events carried each state on the way
    const states = w.events.flatMap((ev) => (ev.type === "landing" ? ev.landing.entries.filter((x) => x.id === "aa11").map((x) => x.state + (x.gate ? `:${x.gate}` : "")) : []));
    expect([...new Set(states)]).toEqual(["queued", "rebasing", "gate:lint", "gate:test", "landing", "landed"]);
  });

  test("a flow's held steps keep the record but sort nothing until the flow hands the branch over", async () => {
    const w = await world();
    const dir = runTreeDir(w.repo.path, "fl11", w.wts);
    const base = (await revOf(w.repo.path, "main"))!;
    await addRunTree(w.repo.path, dir, "run/x-fl11", base);
    await commit(dir, "b.txt", "b\n");
    const b = { name: "run/x-fl11", target: "main", base, dir, origin: "fl11", openPr: true as const };
    const step = fakeRun(w.repo.id, b, "ready");
    w.hub.onRun({ ...step, branch: { ...b, state: "ready", held: true } });
    await w.hub.idle();
    expect(recOf(w, "fl11")).toMatchObject({ state: "ready", openPr: true });
    expect(w.opened).toEqual([]);
    w.hub.handOver({ ...step, branch: { ...b, state: "ready", held: true } });
    await w.hub.idle();
    expect(w.opened).toEqual([]);
    w.hub.handOver({ ...step, branch: { ...b, state: "ready" } });
    await w.hub.idle();
    expect(w.opened).toEqual(["fl11"]);
  });

  test("only a ready run lands, and not while it runs", async () => {
    const w = await world();
    const run = await readyRun(w, "bb22", "b.txt", "b\n");
    w.hub.onRun({ ...run, branch: { ...run.branch!, state: "uncommitted" } });
    await expect(w.hub.land("bb22")).rejects.toThrow("only a ready run lands");
    w.hub.onRun(run);
    w.active.add(run.id);
    await expect(w.hub.land("bb22")).rejects.toThrow("still going");
    await expect(w.hub.land("nope")).rejects.toThrow("no branch run");
  });

  test("two runs on the same line: the first lands, the second comes back with the file", async () => {
    const w = await world();
    await readyRun(w, "cc01", "a.txt", "one\nTWO first\nthree\n");
    await readyRun(w, "cc02", "a.txt", "one\nTWO second\nthree\n");
    await w.hub.land("cc01");
    await w.hub.land("cc02");
    await w.hub.idle();
    expect(entryOf(w, "cc01")?.state).toBe("landed");
    const back = entryOf(w, "cc02")!;
    expect([back.state, back.files]).toEqual(["conflict", ["a.txt"]]);
    expect(back.reason).toBe("conflicts with main in a.txt");
    // nothing of the second reached main, and its worktree stays for the fix
    expect(await sh(w.repo.path, "show", "HEAD:a.txt")).toBe("one\nTWO first\nthree");
    expect(existsSync(runTreeDir(w.repo.path, "cc02", w.wts))).toBe(true);
  });

  test("live branch overlap survives the first landing and names it in the later conflict fix", async () => {
    const w = await world();
    await w.hub.adopt();
    const first = await readyRun(w, "hist-c", "notes.md", "from C\n");
    const second = await readyRun(w, "hist-d", "notes.md", "from D\n");
    await w.hub.idle();

    const live = new Map<string, Run>();
    const collisions = new CollisionHub({
      runs: () => [...live.values()],
      repo: (id) => id === w.repo.id ? w.repo : undefined,
      landing: () => w.hub.info(),
      note: (id, text) => w.notes.push(`${id} ${text}`),
      say: () => {},
      notify: (notice) => w.hub.notice(notice),
      publish: () => w.hub.republish(),
      rememberOverlap: (origin, overlap) => w.hub.rememberOverlap(origin, overlap),
      now: () => 10_000,
    });
    w.landingObserver = (info) => collisions.onLanding(info);
    const observe = (run: Run): void => {
      live.set(run.id, run);
      w.hub.onRun(run);
      collisions.onRun(run);
      w.working = collisions.working(w.repo.id);
    };
    const edit = (run: Run): Run => {
      if (!run.branch) throw new Error("expected a branch run");
      const { endedAt: _endedAt, ...active } = run;
      const step: RunStep = { id: `edit-${run.id}`, at: 3, kind: "tool", tool: { name: "Edit", title: "Edit notes.md", status: "ok", paths: ["notes.md"] } };
      return { ...active, status: "working", branch: { ...run.branch, state: "working" }, steps: [step] };
    };
    const ready = (run: Run): Run => {
      if (!run.branch) throw new Error("expected a branch run");
      return { ...run, status: "done", endedAt: 4, branch: { ...run.branch, state: "ready" } };
    };

    const firstWorking = edit(first);
    const secondWorking = edit(second);
    observe(firstWorking);
    observe(secondWorking);
    await w.hub.flushed();
    expect(w.hub.record("hist-c")?.overlap).toEqual({ with: second.branch!.name, paths: ["notes.md"] });
    expect(w.hub.record("hist-d")?.overlap).toEqual({ with: first.branch!.name, paths: ["notes.md"] });
    const recordPath = join(w.dir, "runs", "hist-d.json");
    const saved = JSON.parse(await readFile(recordPath, "utf8")) as LandingRun;
    expect(saved.overlap).toEqual({ with: first.branch!.name, paths: ["notes.md"] });
    const eventCount = w.events.length;
    const fileBefore = await stat(recordPath);
    collisions.onRun(secondWorking);
    expect(w.hub.rememberOverlap("hist-d", { with: first.branch!.name, paths: ["notes.md"] })).toBe(false);
    await w.hub.flushed();
    const fileAfter = await stat(recordPath);
    expect(w.events).toHaveLength(eventCount);
    expect(fileAfter.ino).toBe(fileBefore.ino);

    observe(ready(firstWorking));
    await w.hub.idle();
    await w.hub.land("hist-c");
    await w.hub.idle();
    expect(entryOf(w, "hist-c")?.state).toBe("landed");
    expect(w.hub.record("hist-c")).toBeUndefined();
    expect(w.hub.rememberOverlap("hist-c", { with: second.branch!.name, paths: ["notes.md"] })).toBe(false);
    expect(w.hub.record("hist-d")?.overlap).toEqual({ with: first.branch!.name, paths: ["notes.md"] });

    observe(ready(secondWorking));
    await w.hub.idle();
    expect(collisions.working(w.repo.id)).toEqual([]);
    expect(w.working).toEqual([]);
    await w.hub.land("hist-d");
    await w.hub.idle();

    const conflict = entryOf(w, "hist-d");
    expect(conflict).toMatchObject({ state: "conflict", overlap: { with: first.branch!.name, paths: ["notes.md"] } });
    if (!conflict) throw new Error("expected the second branch to conflict");
    await w.hub.fix("hist-d");
    const fixEntry = w.fixes[0]?.[1];
    if (!fixEntry) throw new Error("expected the fix to receive its sent-back entry");
    expect(fixPrompt(fixEntry)).toContain(`canopy saw ${first.branch!.name} editing these files while you worked: notes.md.`);
  });

  test("two fix its sent together start one run, and the second hears that a fix is going", async () => {
    const w = await world();
    await readyRun(w, "de01", "a.txt", "one\nTWO first\nthree\n");
    await readyRun(w, "de02", "a.txt", "one\nTWO second\nthree\n");
    await w.hub.land("de01");
    await w.hub.land("de02");
    await w.hub.idle();
    // the second comes while the first's run starts, before the entry names it
    const [first, second] = await Promise.allSettled([w.hub.fix("de02"), w.hub.fix("de02")]);
    expect(first.status).toBe("fulfilled");
    expect(second.status).toBe("rejected");
    expect(second.status === "rejected" ? String(second.reason) : "").toContain("a fix is going already");
    expect(w.fixes.map(([r]) => r.id)).toEqual(["de02"]);
  });

  test("fix it resumes on the branch, and a ready fix rejoins the queue at the end", async () => {
    const w = await world();
    await readyRun(w, "dd01", "a.txt", "one\nTWO first\nthree\n");
    const second = await readyRun(w, "dd02", "a.txt", "one\nTWO second\nthree\n");
    await w.hub.land("dd01");
    await w.hub.land("dd02");
    await w.hub.idle();
    const fix = await w.hub.fix("dd02");
    expect(w.fixes.map(([r, e]) => [r.id, r.session, e.state])).toEqual([["dd02", "sess-dd02", "conflict"]]);
    expect(entryOf(w, "dd02")?.fixing).toBe(fix.id);
    w.active.add(fix.id);
    await expect(w.hub.fix("dd02")).rejects.toThrow("a fix is going already");
    await expect(w.hub.land("dd02")).rejects.toThrow("still going");
    w.active.delete(fix.id);
    // the fix rebases and resolves in the worktree, then settles ready
    const dir = second.branch!.dir;
    await sh(dir, "reset", "-q", "--hard", "main");
    await commit(dir, "a.txt", "one\nTWO both\nthree\n");
    w.hub.onRun({ ...fix, status: "done", endedAt: 5, branch: { ...fix.branch!, state: "ready" } });
    await w.hub.idle();
    expect(entryOf(w, "dd02")?.state).toBe("landed");
    expect(await sh(w.repo.path, "show", "HEAD:a.txt")).toBe("one\nTWO both\nthree");
  });

  test("a fix that stops at the plan's usage limit waits, starts again the same way on a wake that says go, and stops on a second limit (FR-036 plan 2)", async () => {
    const w = await world();
    await readyRun(w, "lf01", "a.txt", "one\nTWO first\nthree\n");
    await readyRun(w, "lf02", "a.txt", "one\nTWO second\nthree\n");
    await w.hub.land("lf01");
    await w.hub.land("lf02");
    await w.hub.idle();
    const text = "You've hit your limit · resets 3pm";
    const fix = await w.hub.fix("lf02");
    w.hub.onRun({ ...fix, status: "limited", error: text, limited: { at: Date.now(), text }, endedAt: 5, branch: { ...fix.branch!, state: "uncommitted" } });
    await w.hub.idle();
    let e = entryOf(w, "lf02");
    expect([e?.state, e?.fixing, e?.limitedFixes, e?.waiting?.startsWith("waiting for capacity")]).toEqual(["conflict", undefined, 1, true]);
    expect(w.hub.heldStarts().map((h) => [h.id, h.priority])).toEqual([["fix:lf02", "normal"]]);
    w.hub.wake(() => false);
    await w.hub.idle();
    expect(w.fixes).toHaveLength(1);
    w.hub.wake(() => true);
    await w.hub.idle();
    expect(w.fixes).toHaveLength(2);
    // the fix Eric asked for went as interactive; the one the wake started asks the governor
    expect(w.priorities).toEqual(["interactive", "normal"]);
    e = entryOf(w, "lf02");
    expect([e?.waiting, e?.limitedFixes, typeof e?.fixing]).toEqual([undefined, 1, "string"]);
    const again = { ...fix, id: e!.fixing! };
    w.hub.onRun({ ...again, status: "limited", error: text, limited: { at: Date.now(), text }, endedAt: 6, branch: { ...fix.branch!, state: "uncommitted" } });
    await w.hub.idle();
    e = entryOf(w, "lf02");
    expect([e?.waiting, e?.limitedFixes]).toEqual([undefined, 2]);
    expect(w.hub.info().notices?.at(-1)).toMatchObject({ kind: "held", entry: "lf02", why: `the fix stopped at the plan's usage limit twice in a row: ${text}` });
  });

  test("a fix the governor holds on a wake keeps waiting with the governor's words, and starts anyway as interactive", async () => {
    const w = await world();
    await readyRun(w, "lh01", "a.txt", "one\nTWO first\nthree\n");
    await readyRun(w, "lh02", "a.txt", "one\nTWO second\nthree\n");
    await w.hub.land("lh01");
    await w.hub.land("lh02");
    await w.hub.idle();
    const text = "You've hit your limit · resets 3pm";
    const fix = await w.hub.fix("lh02");
    w.hub.onRun({ ...fix, status: "limited", error: text, limited: { at: Date.now(), text }, endedAt: 5, branch: { ...fix.branch!, state: "uncommitted" } });
    await w.hub.idle();
    w.hold = "the 5-hour window is spent (resets 15:00)";
    w.hub.wake(() => true);
    await w.hub.idle();
    let e = entryOf(w, "lh02");
    expect(w.fixes).toHaveLength(1);
    expect([e?.fixing, e?.waiting]).toEqual([undefined, "waiting for capacity: the 5-hour window is spent (resets 15:00)"]);
    expect(w.hub.heldStarts().map((h) => h.why)).toEqual(["waiting for capacity: the 5-hour window is spent (resets 15:00)"]);
    // "start anyway" is Eric's own fix: interactive, which no hold stops
    await w.hub.fix("lh02");
    e = entryOf(w, "lh02");
    expect([w.priorities, e?.waiting, typeof e?.fixing]).toEqual([["interactive", "interactive"], undefined, "string"]);
    expect(w.hub.heldStarts()).toEqual([]);
  });

  test("a red gate comes back with the end of its output", async () => {
    const w = await world();
    await readyRun(w, "ee11", "b.txt", "b\n");
    w.answers.set("bun run test", () => ({ exit: 1, output: "x".repeat(5000) + "\n1 fail" }));
    await w.hub.land("ee11");
    await w.hub.idle();
    const e = entryOf(w, "ee11")!;
    expect([e.state, e.gate]).toEqual(["red", "test"]);
    expect(e.reason?.endsWith("1 fail")).toBe(true);
    expect(e.reason?.length).toBe(4000);
    expect(await revOf(w.repo.path, "HEAD")).not.toBe(await revOf(runTreeDir(w.repo.path, "ee11", w.wts), "HEAD"));
  });

  test("main moving while the gates run sends it round again, then it lands on the new main", async () => {
    const w = await world();
    await readyRun(w, "ff11", "b.txt", "b\n");
    let once = false;
    w.answers.set("bun run test", async () => {
      if (!once) {
        once = true;
        await commit(w.repo.path, "c.txt", "c\n");
      }
      return { exit: 0, output: "" };
    });
    await w.hub.land("ff11");
    await w.hub.idle();
    const e = entryOf(w, "ff11")!;
    expect([e.state, e.tries]).toEqual(["landed", 1]);
    expect(await sh(w.repo.path, "log", "--format=%s", "-3")).toBe("c b.txt\nc c.txt\nc package.json");
  });

  test("a busy main checkout holds the entry with the files, and a retry lands it once it clears", async () => {
    const w = await world();
    await readyRun(w, "gg11", "a.txt", "one\nchanged\nthree\n");
    await writeFile(join(w.repo.path, "a.txt"), "one\nlocal\nthree\n");
    await w.hub.land("gg11");
    await w.hub.idle();
    const e = entryOf(w, "gg11")!;
    expect([e.state, e.reason]).toEqual(["waiting", "main checkout busy: a.txt"]);
    await sh(w.repo.path, "checkout", "--", "a.txt");
    w.hub.retry();
    await w.hub.idle();
    expect(entryOf(w, "gg11")?.state).toBe("landed");
  });

  test("a checkout off the target branch holds the whole queue", async () => {
    const w = await world();
    await readyRun(w, "hh11", "b.txt", "b\n");
    await sh(w.repo.path, "checkout", "-q", "-b", "elsewhere");
    await w.hub.land("hh11");
    await w.hub.idle();
    expect(entryOf(w, "hh11")).toMatchObject({ state: "waiting", reason: "checkout not on main" });
    expect(w.checks).toEqual([]);
  });

  test("a repo with no gates lands and the entry says so", async () => {
    const w = await world({ noPackage: true });
    await readyRun(w, "ii11", "b.txt", "b\n");
    await w.hub.land("ii11");
    await w.hub.idle();
    expect(entryOf(w, "ii11")).toMatchObject({ state: "landed", noGates: true });
  });

  test("a broken gates file holds the queue with its reason", async () => {
    const w = await world();
    await mkdir(join(w.repo.path, ".canopy"), { recursive: true });
    await writeFile(join(w.repo.path, ".canopy", "gates.json"), "{");
    await readyRun(w, "jj11", "b.txt", "b\n");
    await w.hub.land("jj11");
    await w.hub.idle();
    expect(entryOf(w, "jj11")?.state).toBe("waiting");
    expect(entryOf(w, "jj11")?.reason).toContain("not JSON");
  });

  test("setup runs again after a rebase that brought in a lockfile change", async () => {
    const w = await world();
    await mkdir(join(w.repo.path, ".canopy"), { recursive: true });
    await commit(w.repo.path, ".canopy/gates.json", JSON.stringify({ setup: "bun install", gates: [{ name: "test", run: "bun test" }] }));
    await readyRun(w, "kk11", "b.txt", "b\n");
    await commit(w.repo.path, "bun.lock", "lock\n");
    await w.hub.land("kk11");
    await w.hub.idle();
    expect(w.checks.map(([, l]) => l)).toEqual(["bun install", "bun test"]);
    expect(entryOf(w, "kk11")?.state).toBe("landed");
  });

  test("the routes", async () => {
    const w = await world();
    await readyRun(w, "ll11", "b.txt", "b\n");
    const post = (path: string, body: unknown) => w.hub.handle(new Request(`http://x${path}`, { method: "POST", body: JSON.stringify(body) }), new URL(`http://x${path}`));
    const got = await w.hub.handle(new Request("http://x/api/landing"), new URL("http://x/api/landing"));
    expect(((await got!.json()) as { runs: LandingRun[] }).runs.map((r) => r.id)).toEqual(["ll11"]);
    expect((await post("/api/landing/land", {}))!.status).toBe(400);
    expect((await post("/api/landing/land", { run: "zz" }))!.status).toBe(404);
    expect((await post("/api/landing/fix", { id: "ll11" }))!.status).toBe(404);
    expect((await post("/api/landing/land", { run: "ll11" }))!.status).toBe(200);
    expect((await post("/api/landing/land", { run: "ll11" }))!.status).toBe(409);
    await w.hub.idle();
    expect(await w.hub.handle(new Request("http://x/api/other"), new URL("http://x/api/other"))).toBeNull();
  });
});

describe("the work ledger (FR-037)", () => {
  test("the record carries the branch's item, and the queue writes its lines on it", async () => {
    const w = await world();
    await readyRun(w, "wk1", "b.txt", "b\n", "w-test2345");
    await w.hub.idle();
    expect(w.hub.record("wk1")?.work).toBe("w-test2345");
    expect(w.notes).toHaveLength(1);
    expect(w.notes[0]).toMatch(/^w-test2345 branch ready, /);
    await w.hub.land("wk1");
    await w.hub.idle();
    expect(w.notes.slice(1)).toEqual(["w-test2345 queued to land"]);
    expect(w.closes).toEqual(["w-test2345 landed landed on main"]);
  });

  test("sent back, fix it and a drop each write a line; a record without an item writes none", async () => {
    const w = await world();
    await readyRun(w, "wk2", "a.txt", "two\n");
    await readyRun(w, "wk3", "a.txt", "three\n", "w-fix23456");
    await w.hub.idle();
    await w.hub.land("wk2");
    await w.hub.idle();
    await w.hub.land("wk3");
    await w.hub.idle();
    expect(entryOf(w, "wk3")?.state).toBe("conflict");
    expect(w.notes).toEqual([expect.stringMatching(/^w-fix23456 branch ready, /), "w-fix23456 queued to land", "w-fix23456 sent back: conflict in 1 file"]);
    expect(w.closes).toEqual([]);
    await w.hub.fix("wk3");
    expect(w.notes.at(-1)).toBe("w-fix23456 fix started: conflict");
    await w.hub.drop("wk3");
    expect(w.closes).toEqual(["w-fix23456 dropped dropped with its worktree"]);
  });

  test("a working record read after a restart says it was cut off", async () => {
    const w = await world();
    await w.hub.adopt();
    w.hub.onRun(fakeRun(w.repo.id, { name: "run/w-test2345-x", target: "main", base: "b", dir: join(w.wts, "x"), origin: "wk4", work: "w-test2345" }, "working"));
    await w.hub.flushed();
    const again = rehub(w);
    await again.adopt();
    expect(again.record("wk4")?.state).toBe("stopped");
    expect(w.notes).toEqual(["w-test2345 cut off by a restart"]);
  });
});

/** `.canopy/review.json` committed on main. */
const rulesOn = async (w: World, rules: unknown): Promise<void> => {
  await mkdir(join(w.repo.path, ".canopy"), { recursive: true });
  await commit(w.repo.path, ".canopy/review.json", JSON.stringify(rules));
};
/** A branch run still working when canopy stopped, its worktree left as
 *  `leave` makes it, and the hub that took the records back after. */
async function stoppedRun(w: World, id: string, leave: (dir: string) => Promise<unknown>): Promise<{ hub: LandingHub; dir: string }> {
  await w.hub.adopt();
  w.hub.stop();
  const dir = runTreeDir(w.repo.path, id, w.wts);
  const base = (await revOf(w.repo.path, "main"))!;
  await addRunTree(w.repo.path, dir, `run/x-${id}`, base);
  w.hub.onRun(fakeRun(w.repo.id, { name: `run/x-${id}`, target: "main", base, dir, origin: id }, "working"));
  await leave(dir);
  await w.hub.flushed();
  const hub = rehub(w);
  await hub.adopt();
  await hub.idle();
  return { hub, dir };
}

const recOf = (w: World, id: string): LandingRun | undefined => w.hub.info().runs.find((r) => r.id === id);
const RULES = { autoLand: ["docs", "comments", "format"], approve: ["secret/**"] };

describe("review rules", () => {
  test("a docs run joins on its own, lands, and leaves a notice", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    await readyRun(w, "ra11", "notes.md", "words\n");
    await w.hub.idle();
    const e = entryOf(w, "ra11")!;
    expect([e.state, e.auto]).toEqual(["landed", true]);
    expect(w.hub.info().notices).toEqual([expect.objectContaining({ kind: "landed", entry: "ra11", branch: "run/x-ra11", head: e.head })]);
    expect(await sh(w.repo.path, "show", "HEAD:notes.md")).toBe("words");
  });

  test("a logic run waits for land, and Eric's land queues it with no flags", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    await readyRun(w, "rb11", "b.ts", "export const b = 1;\n");
    await w.hub.idle();
    expect(entryOf(w, "rb11")).toBeUndefined();
    expect(recOf(w, "rb11")?.review).toMatchObject({ verdict: "land", files: [{ path: "b.ts", cls: "logic" }] });
    const e = await w.hub.land("rb11");
    expect([e.auto, e.approved]).toEqual([undefined, undefined]);
    await w.hub.idle();
    expect(entryOf(w, "rb11")?.state).toBe("landed");
    expect(w.hub.info().notices).toEqual([]);
  });

  test("a sensitive run lands only with the id it was sorted at, and the approval survives a rebase", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    await readyRun(w, "rc11", "secret/k.txt", "k\n");
    await w.hub.idle();
    const review = recOf(w, "rc11")!.review!;
    expect([review.verdict, review.files[0]?.sensitive]).toEqual(["approve", "matches secret/** in .canopy/review.json"]);
    await expect(w.hub.land("rc11")).rejects.toThrow("it needs your approval: 1 sensitive file; look at the files and approve");
    await expect(w.hub.land("rc11", "stale")).rejects.toThrow("the branch changed since you looked");
    // main moves before its turn: the rebase leaves the sensitive diff alone
    w.hub.stop();
    const e = await w.hub.land("rc11", review.sensitiveId);
    expect(e.approved).toBe(review.sensitiveId!);
    await commit(w.repo.path, "other.txt", "o\n");
    w.hub.start();
    w.hub.kick(w.repo.id);
    await w.hub.idle();
    w.hub.stop();
    expect(entryOf(w, "rc11")?.state).toBe("landed");
    expect(await sh(w.repo.path, "show", "HEAD:secret/k.txt")).toBe("k");
  });

  test("land all queues the runs that need no approval and names the one that does", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    await readyRun(w, "rd01", "b.ts", "export const b = 1;\n");
    await readyRun(w, "rd02", "c.ts", "export const c = 1;\n");
    await readyRun(w, "rd03", "secret/k.txt", "k\n");
    await w.hub.idle();
    w.hub.stop();
    const got = await w.hub.landAll(w.repo.id);
    expect(got).toEqual({ queued: ["rd01", "rd02"], skipped: [{ id: "rd03", branch: "run/x-rd03", why: "needs your approval: 1 sensitive file" }] });
    expect(w.hub.info().entries.map((e) => [e.id, e.state])).toEqual([
      ["rd01", "queued"],
      ["rd02", "queued"],
    ]);
  });

  test("rules narrowed on main while an auto entry waits hold it back with a notice", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    w.hub.stop();
    await readyRun(w, "re11", "notes.md", "words\n");
    await w.hub.idle();
    expect(entryOf(w, "re11")).toMatchObject({ state: "queued", auto: true });
    await rulesOn(w, { autoLand: [], approve: [] });
    w.hub.start();
    w.hub.kick(w.repo.id);
    await w.hub.idle();
    w.hub.stop();
    expect(entryOf(w, "re11")).toBeUndefined();
    expect(recOf(w, "re11")).toMatchObject({ state: "ready", review: { verdict: "land" } });
    expect(w.hub.info().notices).toEqual([expect.objectContaining({ kind: "held", entry: "re11", why: "after the rebase it needs your land" })]);
    expect(await sh(w.repo.path, "log", "--format=%s", "-1")).toBe("c .canopy/review.json");
  });

  test("a fix that changes an approved sensitive file waits for a new approval", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    const run = await readyRun(w, "rf11", "secret/k.txt", "k\n");
    await w.hub.idle();
    w.answers.set("bun run test", () => ({ exit: 1, output: "1 fail" }));
    await w.hub.land("rf11", recOf(w, "rf11")!.review!.sensitiveId);
    await w.hub.idle();
    expect(entryOf(w, "rf11")?.state).toBe("red");
    w.answers.delete("bun run test");
    const fix = await w.hub.fix("rf11");
    await commit(run.branch!.dir, "secret/k.txt", "k2\n");
    w.hub.onRun({ ...fix, status: "done", endedAt: 5, branch: { ...fix.branch!, state: "ready" } });
    await w.hub.idle();
    expect(entryOf(w, "rf11")).toBeUndefined();
    expect(recOf(w, "rf11")?.state).toBe("ready");
    expect(w.hub.info().notices?.[0]).toMatchObject({ kind: "held", entry: "rf11", why: "the fix changed the sensitive files you approved; look again" });
  });

  test("the routes: land with an id, land all, the diff of a listed file only, seen", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    await readyRun(w, "rg11", "secret/k.txt", "k\n");
    await w.hub.idle();
    w.hub.stop();
    const call = (method: string, path: string, body?: unknown) =>
      w.hub.handle(new Request(`http://x${path}`, { method, ...(body === undefined ? {} : { body: JSON.stringify(body) }) }), new URL(`http://x${path}`));
    const diff = await call("GET", "/api/landing/diff?id=rg11&path=secret/k.txt");
    expect(diff!.status).toBe(200);
    expect(((await diff!.json()) as { diff: string }).diff).toContain("+k");
    expect((await call("GET", "/api/landing/diff?id=rg11&path=a.txt"))!.status).toBe(404);
    expect((await call("GET", "/api/landing/diff?id=rg11&path=../../etc/passwd"))!.status).toBe(404);
    expect((await call("GET", "/api/landing/diff?id=rg11"))!.status).toBe(400);
    expect((await call("POST", "/api/landing/land", { run: "rg11" }))!.status).toBe(409);
    expect((await call("POST", "/api/landing/land", { run: "rg11", approve: 3 }))!.status).toBe(400);
    expect((await call("POST", "/api/landing/land", { run: "rg11", approve: recOf(w, "rg11")!.review!.sensitiveId }))!.status).toBe(200);
    expect((await call("POST", "/api/landing/land-all", {}))!.status).toBe(400);
    expect(await (await call("POST", "/api/landing/land-all", { repo: w.repo.id }))!.json()).toEqual({ queued: [], skipped: [] });
    expect((await call("POST", "/api/landing/seen", { ids: "x" }))!.status).toBe(400);
    expect((await call("POST", "/api/landing/seen", { ids: ["x"] }))!.status).toBe(200);
  });

  test("notices and sorts read back after a restart, and a plan 1 record is sorted at adopt", async () => {
    const w = await world();
    await w.hub.adopt();
    await rulesOn(w, RULES);
    await readyRun(w, "rh01", "notes.md", "words\n");
    await readyRun(w, "rh02", "b.ts", "export const b = 1;\n");
    await w.hub.idle();
    w.hub.stop();
    await w.hub.flushed();
    // a record from plan 1 has no sort
    const file = join(w.dir, "runs", "rh02.json");
    const { review: _r, ...plain } = JSON.parse(await Bun.file(file).text()) as LandingRun;
    await writeFile(file, JSON.stringify(plain));
    const again = rehub(w);
    await again.adopt();
    await again.idle();
    again.stop();
    expect(again.info().notices).toEqual([expect.objectContaining({ kind: "landed", entry: "rh01" })]);
    expect(again.info().runs.find((r) => r.id === "rh02")?.review?.verdict).toBe("land");
    again.seen([again.info().notices![0]!.id]);
    await again.flushed();
    expect(existsSync(join(w.dir, "notices.json"))).toBe(false);
  });
});

describe("restarts", () => {
  test("records come back: a working run reads stopped, a mid-turn entry starts again and lands, an unknown worktree is an orphan", async () => {
    const w = await world();
    await w.hub.adopt();
    w.hub.stop();
    await readyRun(w, "mm11", "b.txt", "b\n");
    // a run still working when canopy stopped
    const dir2 = runTreeDir(w.repo.path, "mm22", w.wts);
    await addRunTree(w.repo.path, dir2, "run/x-mm22", "main");
    w.hub.onRun(fakeRun(w.repo.id, { name: "run/x-mm22", target: "main", base: "main", dir: dir2, origin: "mm22" }, "working"));
    // the first entry was mid-gate when the server died: the stopped hub
    // takes it into its queue without working it, and the file says gate
    await w.hub.land("mm11");
    await w.hub.flushed();
    const queueFile = join(w.dir, "queue", (await readdir(join(w.dir, "queue")))[0]!);
    const entries = JSON.parse(await Bun.file(queueFile).text()) as LandEntry[];
    expect(entries.map((e) => [e.id, e.state])).toEqual([["mm11", "queued"]]);
    await writeFile(queueFile, JSON.stringify(entries.map((e) => ({ ...e, state: "gate", gate: "test" }))));
    expect(existsSync(join(w.dir, "runs", "mm22.json"))).toBe(true);
    // an orphan: a worktree on disk that no record names
    const orphanDir = runTreeDir(w.repo.path, "oo11", w.wts);
    await addRunTree(w.repo.path, orphanDir, "run/x-oo11", "main");
    await commit(orphanDir, "o.txt", "o\n");

    const again = rehub(w);
    await again.adopt();
    await again.idle();
    const info = again.info();
    expect(info.runs.find((r) => r.id === "mm22")?.state).toBe("stopped");
    expect(info.entries.find((e) => e.id === "mm11")?.state).toBe("landed");
    expect(info.orphans).toEqual([{ dir: orphanDir, repoPath: await sh(w.repo.path, "rev-parse", "--show-toplevel"), branch: "run/x-oo11", queueable: true }]);
    await again.orphan(orphanDir, "queue");
    await again.idle();
    again.stop();
    expect(again.info().entries.find((e) => e.id === "oo11")?.state).toBe("landed");
    expect(again.info().orphans).toEqual([]);
  }, 20_000);

  test("a run a restart stopped lands when its work is whole: committed, with only ignored files left", async () => {
    const w = await world();
    const { hub, dir } = await stoppedRun(w, "sa11", async (d) => {
      await commit(d, ".gitignore", "*.log\n");
      await commit(d, "b.txt", "b\n");
      await writeFile(join(d, "out.log"), "noise\n");
    });
    const rec = hub.info().runs.find((r) => r.id === "sa11");
    expect(rec).toMatchObject({ state: "stopped", whole: { ok: true }, review: { verdict: "land" } });
    // looked at, not saved
    expect(JSON.parse(await Bun.file(join(w.dir, "runs", "sa11.json")).text())).not.toHaveProperty("whole");
    const tip = await revOf(dir, "HEAD");
    await hub.land("sa11");
    await hub.idle();
    hub.stop();
    expect(hub.info().entries.find((e) => e.id === "sa11")).toMatchObject({ state: "landed", head: tip });
    expect(await sh(w.repo.path, "show", "HEAD:b.txt")).toBe("b");
    expect(existsSync(dir)).toBe(false);
    expect(hub.info().runs).toEqual([]);
  });

  test("a stopped run with changes left uncommitted is refused with the reason, and lands once they are committed", async () => {
    const w = await world();
    const { hub, dir } = await stoppedRun(w, "sb11", async (d) => {
      await commit(d, "b.txt", "b\n");
      await writeFile(join(d, "half.txt"), "half\n");
    });
    expect(hub.info().runs.find((r) => r.id === "sb11")?.whole).toEqual({ ok: false, why: "changes left uncommitted" });
    await expect(hub.land("sb11")).rejects.toThrow("a restart stopped it and it cannot land: changes left uncommitted");
    expect(hub.info().entries).toEqual([]);
    // the worktree is looked at when land asks, not once at adopt
    await sh(dir, "add", "-A");
    await sh(dir, "commit", "-q", "-m", "the rest");
    await hub.land("sb11");
    await hub.idle();
    hub.stop();
    expect(hub.info().entries.find((e) => e.id === "sb11")?.state).toBe("landed");
    expect(await sh(w.repo.path, "show", "HEAD:half.txt")).toBe("half");
  });

  test("a stopped run with no commits is refused, and the info says so until it has one", async () => {
    const w = await world();
    const { hub, dir } = await stoppedRun(w, "sc11", async () => {});
    await expect(hub.land("sc11")).rejects.toThrow("a restart stopped it and it cannot land: no commits main lacks");
    expect(hub.info().entries).toEqual([]);
    const get = async () => ((await (await hub.handle(new Request("http://x/api/landing"), new URL("http://x/api/landing")))!.json()) as LandingInfo).runs.find((r) => r.id === "sc11");
    expect((await get())?.whole).toEqual({ ok: false, why: "no commits main lacks" });
    await commit(dir, "b.txt", "b\n");
    expect((await get())?.whole).toEqual({ ok: true });
    await hub.idle();
    hub.stop();
  });

  test("a hub that never adopted keeps nothing on disk", async () => {
    const w = await world();
    await readyRun(w, "nn11", "b.txt", "b\n");
    await w.hub.land("nn11");
    await w.hub.idle();
    expect(existsSync(w.dir)).toBe(false);
  });

  test("drop gives up a sent-back branch with its worktree", async () => {
    const w = await world();
    await readyRun(w, "pp11", "b.txt", "b\n");
    w.answers.set("bun run lint", () => ({ exit: 1, output: "lint failed" }));
    await w.hub.land("pp11");
    await w.hub.idle();
    expect(entryOf(w, "pp11")?.state).toBe("red");
    await w.hub.drop("pp11");
    expect(entryOf(w, "pp11")).toBeUndefined();
    expect(existsSync(runTreeDir(w.repo.path, "pp11", w.wts))).toBe(false);
    expect(await revOf(w.repo.path, "run/x-pp11")).toBeNull();
    expect(w.dropped).toEqual(["pp11"]);
  });
});

describe("PR runs (FR-011)", () => {
  test("drop refuses a branch whose PR is open and watched, and takes it once the watch lets go", async () => {
    const w = await world();
    await readyRun(w, "pd01", "b.txt", "b\n");
    await w.hub.idle();
    w.hub.stop();
    w.hub.markPr("pd01", 12);
    w.held.add("pd01");
    await expect(w.hub.drop("pd01")).rejects.toThrow("PR #12 is open and canopy watches it; close the PR from its run's sheet first");
    expect(existsSync(runTreeDir(w.repo.path, "pd01", w.wts))).toBe(true);
    expect(w.dropped).toEqual([]);
    // swept, or its watch dropped after 30 days: the branch may go
    w.held.delete("pd01");
    await w.hub.drop("pd01");
    expect(recOf(w, "pd01")).toBeUndefined();
    expect(w.dropped).toEqual(["pd01"]);
  });

  test("a run with a PR never lands: land refuses, land all skips it, and it never joins on its own", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    await readyRun(w, "pr01", "b.ts", "export const b = 1;\n");
    await readyRun(w, "pr02", "c.ts", "export const c = 1;\n");
    await w.hub.idle();
    w.hub.stop();
    w.hub.markPr("pr01", 12);
    expect(recOf(w, "pr01")?.pr).toBe(12);
    await expect(w.hub.land("pr01")).rejects.toThrow("it opened PR #12; a run lands or opens a PR, never both");
    expect((await w.hub.landAll(w.repo.id)).queued).toEqual(["pr02"]);
    expect(w.hub.queueHold("pr02")).toBe("it is in the queue already");
    expect(w.hub.queueHold("pr01")).toBeNull();
    // a docs fix on the PR's branch settles ready: no auto join
    const dir = runTreeDir(w.repo.path, "pr01", w.wts);
    await commit(dir, "notes.md", "n\n");
    w.hub.onRun({ ...fakeRun(w.repo.id, { name: "run/x-pr01", target: "main", base: "", dir, origin: "pr01" }, "ready"), id: "fix-pr01" });
    await w.hub.idle();
    expect(entryOf(w, "pr01")).toBeUndefined();
    w.hub.markPr("pr01", null);
    expect(recOf(w, "pr01")?.pr).toBeUndefined();
  });

  test("a run whose pre-flight said open a PR asks for one when it settles ready, and does not queue", async () => {
    const w = await world();
    await rulesOn(w, RULES);
    const dir = runTreeDir(w.repo.path, "pr11", w.wts);
    const base = (await revOf(w.repo.path, "main"))!;
    await addRunTree(w.repo.path, dir, "run/x-pr11", base);
    await commit(dir, "notes.md", "words\n");
    const run = fakeRun(w.repo.id, { name: "run/x-pr11", target: "main", base, dir, origin: "pr11" }, "ready");
    w.hub.onRun({ ...run, branch: { ...run.branch!, openPr: true } });
    await w.hub.idle();
    expect(recOf(w, "pr11")?.openPr).toBe(true);
    expect(w.opened).toEqual(["pr11"]);
    expect(entryOf(w, "pr11")).toBeUndefined();
    // the PR closed: the run may land here, and never opens another on its own
    w.hub.markPr("pr11", 4);
    w.hub.markPr("pr11", null);
    expect(recOf(w, "pr11")?.openPr).toBeUndefined();
    await commit(dir, "more.md", "more\n");
    w.hub.onRun({ ...fakeRun(w.repo.id, { name: "run/x-pr11", target: "main", base, dir, origin: "pr11" }, "ready"), id: "fix-pr11" });
    await w.hub.idle();
    expect(w.opened).toEqual(["pr11"]);
  });

  test("a PR that fails to open on its own leaves the run ready with a notice that says why", async () => {
    const w = await world();
    (w.hub as unknown as { deps: { openPr: () => Promise<void> } }).deps.openPr = async () => {
      throw new Error("gh is not logged in on this machine");
    };
    const dir = runTreeDir(w.repo.path, "pr12", w.wts);
    const base = (await revOf(w.repo.path, "main"))!;
    await addRunTree(w.repo.path, dir, "run/x-pr12", base);
    await commit(dir, "notes.md", "words\n");
    const run = fakeRun(w.repo.id, { name: "run/x-pr12", target: "main", base, dir, origin: "pr12" }, "ready");
    w.hub.onRun({ ...run, branch: { ...run.branch!, openPr: true } });
    await w.hub.idle();
    expect(recOf(w, "pr12")?.state).toBe("ready");
    expect(w.hub.info().notices).toEqual([expect.objectContaining({ kind: "held", entry: "pr12", why: "its PR did not open: gh is not logged in on this machine" })]);
  });

  test("forget takes a merged branch's record away and leaves the queue alone", async () => {
    const w = await world();
    await readyRun(w, "pr21", "b.txt", "b\n");
    w.hub.markPr("pr21", 3);
    await w.hub.forget("pr21");
    expect(recOf(w, "pr21")).toBeUndefined();
    expect(w.hub.record("pr21")).toBeUndefined();
  });
});

describe("scenarios (FR-032)", () => {
  test("the scenarios run after the last gate, in the worktree, with a copy of the set, then the branch lands", async () => {
    const w = await world();
    await addScenario(w, "checkout", "make checkout");
    await addScenario(w, "refund");
    const run = await readyRun(w, "sc11", "b.txt", "b\n");
    const states: string[] = [];
    w.scenAnswers.set("make checkout", () => {
      states.push(entryOf(w, "sc11")?.state + ":" + entryOf(w, "sc11")?.gate);
      return { exit: 0, output: "ok" };
    });
    await w.hub.land("sc11");
    await w.hub.idle();
    expect(w.checks.map((c) => c[1])).toEqual(["bun run lint", "bun run test"]);
    expect(w.scenarios.map(([cwd, line, , ms]) => [cwd, line, ms])).toEqual([
      [run.branch!.dir, "make checkout", 600_000],
      [run.branch!.dir, 'bun test "$SCENARIO_DIR"', 600_000],
    ]);
    expect(states).toEqual(["scenarios:checkout"]);
    expect(w.scenarios[0]![2]).not.toBe(setDirOf(w.scenRoot, w.repo.path));
    expect(existsSync(w.scenarios[0]![2])).toBe(false);
    expect(entryOf(w, "sc11")?.state).toBe("landed");
    expect(entryOf(w, "sc11")?.noGates).toBeUndefined();
  });

  test("a red scenario comes back with its name and the output tail, never its text, and the record keeps the pass", async () => {
    const w = await world();
    // the hub writes records only once it holds them
    await w.hub.adopt();
    await addScenario(w, "checkout", "make checkout", "---\nname: checkout\nkind: command\nrun: make checkout\n---\nSECRET STORY\n");
    await readyRun(w, "sc12", "b.txt", "b\n");
    w.scenAnswers.set("make checkout", { exit: 1, output: "x".repeat(5000) + "\n1 fail" });
    await w.hub.land("sc12");
    await w.hub.idle();
    const e = entryOf(w, "sc12")!;
    expect([e.state, e.gate]).toEqual(["red", "scenario: checkout"]);
    expect(e.reason?.length).toBe(4000);
    expect(JSON.stringify(w.hub.info())).not.toContain("SECRET STORY");
    const rec = w.hub.record("sc12")!;
    expect(rec.scenarios).toMatchObject({ total: 1, passed: 0, score: 0, results: [{ name: "checkout", ok: false }] });
    expect(rec.scenarios?.head).toBe((await revOf(runTreeDir(w.repo.path, "sc12", w.wts), "HEAD")) ?? "no worktree HEAD");
    // the fix prompt carries the observation, not the story
    await w.hub.fix("sc12");
    expect(w.fixes).toHaveLength(1);
    w.hub.stop();
    await w.hub.flushed();
    const again = rehub(w);
    await again.adopt();
    expect(again.record("sc12")?.scenarios?.results[0]?.name).toBe("checkout");
  });

  test("main moving under the entry runs the scenarios again on the new head", async () => {
    const w = await world();
    await addScenario(w, "a", "make a");
    await readyRun(w, "sc13", "b.txt", "b\n");
    let moved = false;
    w.scenAnswers.set("make a", async () => {
      if (!moved) {
        moved = true;
        await commit(w.repo.path, "c.txt", "c\n");
      }
      return { exit: 0, output: "" };
    });
    await w.hub.land("sc13");
    await w.hub.idle();
    expect(entryOf(w, "sc13")?.state).toBe("landed");
    expect(w.scenarios.filter((c) => c[1] === "make a")).toHaveLength(2);
  });

  test("no set runs no pass; a judge-only set is judged without a command", async () => {
    const w = await world({ noPackage: true });
    await readyRun(w, "sc14", "b.txt", "b\n");
    await w.hub.land("sc14");
    await w.hub.idle();
    expect([entryOf(w, "sc14")?.state, entryOf(w, "sc14")?.noGates, w.scenarios]).toEqual(["landed", true, []]);
    const w2 = await world({ noPackage: true });
    await addScenario(w2, "j", undefined, "---\nname: j\nkind: judge\n---\nstory\n");
    await readyRun(w2, "sc15", "b.txt", "b\n");
    await w2.hub.land("sc15");
    await w2.hub.idle();
    expect([entryOf(w2, "sc15")?.state, entryOf(w2, "sc15")?.noGates, w2.scenarios]).toEqual(["landed", undefined, []]);
    expect(w2.judged).toHaveLength(1);
  });

  test("a docs run with scenarios and no gates joins on its own and lands", async () => {
    const w = await world({ noPackage: true });
    await rulesOn(w, RULES);
    await addScenario(w, "a", "make a");
    await readyRun(w, "sc16", "notes.md", "words\n");
    await w.hub.idle();
    expect(entryOf(w, "sc16")?.auto).toBe(true);
    expect(entryOf(w, "sc16")?.state).toBe("landed");
    expect(w.scenarios.map((c) => c[1])).toEqual(["make a"]);
  });

  test("a broken .canopy/scenarios.json holds the queue with its reason", async () => {
    const w = await world();
    await commit(w.repo.path, ".canopy/scenarios.json", '{"timeout": 5000}');
    await readyRun(w, "sc17", "b.txt", "b\n");
    await w.hub.land("sc17");
    await w.hub.idle();
    expect(entryOf(w, "sc17")?.state).toBe("waiting");
    expect(entryOf(w, "sc17")?.reason).toContain("timeout must be at most 1800 seconds");
  });

  test("a runner that throws holds the entry and nothing lands", async () => {
    const w = await world();
    await addScenario(w, "a", "make a");
    await readyRun(w, "sc18", "b.txt", "b\n");
    w.scenAnswers.set("make a", () => {
      throw new Error("no worktree");
    });
    await w.hub.land("sc18");
    await w.hub.idle();
    expect(entryOf(w, "sc18")?.state).toBe("waiting");
    expect(entryOf(w, "sc18")?.reason).toBe("scenarios could not run: no worktree");
    expect(await revOf(w.repo.path, "HEAD")).not.toBe(await revOf(runTreeDir(w.repo.path, "sc18", w.wts), "HEAD"));
  });
});

const judgeStory = (name: string, run?: string) => `---\nname: ${name}\nkind: judge\n${run ? `run: ${run}\n` : ""}evidence: b.txt\n---\nSECRET STORY ${name}\n`;
const lastScenarioPass = (w: World, id: string): ScenarioRun | undefined => w.events.flatMap(ev=>ev.type === "landing" ? ev.landing.runs : []).filter(rec=>rec.id===id && rec.scenarios).at(-1)?.scenarios;
const pickDryWinner = (dry: GroupDry, origin: string): string | null => {
  const member: RunGroup["members"][number] = { run: origin, origin, profile: null };
  const group: RunGroup = {
    id: "g-dry-check",
    repoId: "repo-dry-check",
    repoPath: "/repo-dry-check",
    action: "propose",
    note: "dry check",
    expectedMembers: 1,
    members: [member],
    state: "scoring",
    autoLand: false,
    startedAt: 1,
    scores: {
      [origin]: {
        branch: dry.branch,
        base: dry.base,
        state: "ready",
        gates: dry.gates,
        ...(dry.scenarios ? { scenarios: dry.scenarios } : {}),
      },
    },
  };
  return pickWinner(group, [dry.branch], dry.minimum);
};

describe("judge scenarios plan 2", () => {
  test("a landed entry retains its skipped judge pass in the final API event and after adoption", async () => {
    const w = await world({ noPackage: true, judge: false });
    await w.hub.adopt();
    await addScenario(w, "refund", undefined, judgeStory("refund"));
    const run = await readyRun(w, "sj-retained", "b.txt", "b");
    await w.hub.land("sj-retained");
    await w.hub.idle();
    const held = entryOf(w, "sj-retained");
    await w.hub.land("sj-retained", undefined, true);
    await w.hub.idle();
    await w.hub.flushed();

    const pass = { total: 0, passed: 0, score: 1, results: [], skipped: ["refund"] };
    const landed = { id: "sj-retained", state: "landed", scenarios: pass };
    const url = new URL("http://x/api/landing");
    const response = await w.hub.handle(new Request(url.href), url);
    expect(await response?.json()).toMatchObject({ runs: [], entries: [landed] });
    expect(w.events.flatMap(ev => ev.type === "landing" ? [ev.landing] : []).at(-1)).toMatchObject({ runs: [], entries: [landed] });
    expect(held).toMatchObject({ state: "judge", scenarios: { total: 1, results: [{ name: "refund", unjudged: "no gateway key" }] } });
    expect(w.hub.record("sj-retained")).toBeUndefined();
    if (!run.branch) throw new Error("missing branch");
    expect(existsSync(run.branch.dir)).toBe(false);
    expect(JSON.stringify(w.events)).not.toContain("SECRET STORY");
    expect(JSON.stringify(w.hub.info().entries)).not.toContain("SECRET STORY");
    w.hub.detach();

    const restored = rehub(w);
    await restored.adopt();
    await restored.idle();
    expect(restored.info()).toMatchObject({ runs: [], entries: [landed] });
    expect(JSON.stringify(restored.info())).not.toContain("SECRET STORY");
    restored.detach();
  });
  test("a judged-only set counts as a pass and can land at its configured minimum", async () => {
    const w = await world({ noPackage: true });
    await commit(w.repo.path, ".canopy/scenarios.json", '{"minimum":0.9}');
    await addScenario(w, "refund", undefined, judgeStory("refund", "observe"));
    w.judgeAnswer = { satisfied: { choice: "yes", probabilities: { yes: 0.9 } }, evidence: { probability: 0.8 } };
    w.scenAnswers.set("observe", { exit: 7, output: "refund granted" });
    await readyRun(w, "sj1", "b.txt", "refund implementation");
    await w.hub.land("sj1");
    await w.hub.idle();
    expect(entryOf(w,"sj1")?.state).toBe("landed");
    expect(entryOf(w,"sj1")?.noGates).toBeUndefined();
    expect(w.judged[0]).toContain("SECRET STORY refund");
    expect(w.judged[0]).toContain("refund implementation");
    expect(lastScenarioPass(w,"sj1")).toMatchObject({ total: 1, passed: 1, score: 0.9 });
    expect(JSON.stringify(w.events)).not.toContain("SECRET STORY");
  });
  test("a missing judge holds through retry and adoption; land anyway reruns commands only", async () => {
    const w = await world({ judge: false });
    await w.hub.adopt();
    await addScenario(w, "command", "check");
    await addScenario(w, "refund", undefined, judgeStory("refund", "observe"));
    await readyRun(w, "sj2", "b.txt", "b");
    await w.hub.land("sj2");
    await w.hub.idle();
    const held = entryOf(w,"sj2");
    expect(held).toMatchObject({ state: "judge", reason: "scenario refund needs a judge: no gateway key" });
    w.hub.retry();
    await w.hub.idle();
    expect(entryOf(w,"sj2")?.state).toBe("judge");
    await readyRun(w,"sj3","c.txt","c");
    await w.hub.land("sj3");
    await w.hub.idle();
    expect(entryOf(w,"sj3")?.state).toBe("judge");
    await w.hub.flushed();
    const restored = rehub(w);
    await restored.adopt();
    await restored.idle();
    expect(restored.info().entries.find(e=>e.id==="sj2")?.state).toBe("judge");
    restored.detach();
    const before = w.scenarios.length;
    const queued = await w.hub.land("sj2", undefined, true);
    expect(queued).toMatchObject({ skipJudge: true, queuedAt: held?.queuedAt });
    await w.hub.idle();
    expect(entryOf(w,"sj2")?.state).toBe("landed");
    expect(w.scenarios.slice(before).map(c=>c[1])).toEqual(["check"]);
    expect(lastScenarioPass(w,"sj2")).toMatchObject({ total: 1, score: 1, skipped: ["refund"] });
    expect(JSON.stringify(w.events)).not.toContain("SECRET STORY");
    w.hub.detach();
  });
  test("minimum still applies when each judge passed; fix prompts carry only observations", async () => {
    const w = await world();
    await addScenario(w,"refund",undefined,judgeStory("refund","observe"));
    w.judgeAnswer = { satisfied: { choice: "yes", probabilities: { yes: 0.9 } }, evidence: { probability: 0.8 } };
    w.scenAnswers.set("observe",{exit:0,output:"refund granted"});
    await readyRun(w,"sj4","b.txt","b","w-score234");
    await w.hub.land("sj4");
    await w.hub.idle();
    const entry = entryOf(w,"sj4");
    expect(entry).toMatchObject({ state:"red",gate:"satisfaction 0.90 < 1", reason:"scenario refund: satisfaction 0.90\nrefund granted", scenarios: { score: 0.9, results: [{ name: "refund", p: 0.9 }] } });
    if(!entry) throw Error("missing red entry");
    expect(fixPrompt(entry)).toContain("holdout scenarios scored satisfaction 0.90 < 1");
    expect(fixPrompt(entry)).not.toContain("SECRET STORY");
    expect(JSON.stringify(w.events)).not.toContain("SECRET STORY");
    expect(w.notes).toContain("w-score234 sent back: satisfaction 0.90 < 1 failed");
    expect(JSON.stringify(w.notes)).not.toContain("SECRET STORY");
  });
  test("judge off permits drop; land anyway and route types are strictly checked", async () => {
    const w = await world();
    await commit(w.repo.path,".canopy/scenarios.json",'{"judge":"off"}');
    await addScenario(w,"refund",undefined,judgeStory("refund"));
    await readyRun(w,"sj5","b.txt","b");
    await expect(w.hub.land("sj5",undefined,true)).rejects.toThrow("no entry by that id");
    await w.hub.land("sj5");
    await w.hub.idle();
    expect(entryOf(w,"sj5")?.state).toBe("judge");
    expect(w.judged).toEqual([]);
    const url = new URL("http://x/api/landing/land");
    const response = await w.hub.handle(new Request(url.href,{method:"POST",body:JSON.stringify({run:"sj5",skipJudge:"yes"})}),url);
    expect(response?.status).toBe(400);
    await w.hub.drop("sj5");
    expect(entryOf(w,"sj5")).toBeUndefined();
    expect(existsSync(runTreeDir(w.repo.path,"sj5",w.wts))).toBe(false);
    await expect(w.hub.land("missing",undefined,true)).rejects.toThrow("no entry by that id");
  });
});

describe("best-of-N dry gates", () => {
  test("runs setup, gates, and scenarios on the ready worktree, then saves the dry pass", async () => {
    const w = await world();
    await commit(w.repo.path, ".canopy/gates.json", JSON.stringify({ setup: "bun install", gates: [{ name: "lint", run: "bun run lint" }, { name: "test", run: "bun run test" }] }));
    await commit(w.repo.path, ".canopy/scenarios.json", '{"minimum":0.75,"timeout":2}');
    await addScenario(w, "checkout", "make checkout");
    const run = await readyRun(w, "dry1", "bun.lock", "lock\n");
    const mainHead = await revOf(w.repo.path, "HEAD");
    await w.hub.adopt();
    await w.hub.idle();

    const dry = await w.hub.dryGates("dry1");
    await w.hub.flushed();

    const branch = run.branch;
    if (!branch || !branch.base) throw new Error("missing branch base");
    const head = await revOf(branch.dir, "HEAD");
    if (!head) throw new Error("missing branch head");
    expect(dry).toEqual({ branch: branch.name, base: branch.base, head, gates: { ok: true }, scenarios: { score: 1, passed: 1, total: 1 }, minimum: 0.75 });
    expect(w.order).toEqual([
      "check:bun install",
      "check:bun run lint",
      "check:bun run test",
      'scenario:make checkout',
    ]);
    expect(w.scenarios).toMatchObject([[run.branch!.dir, "make checkout", expect.any(String), 2000]]);
    expect(w.hub.record("dry1")).toMatchObject({ state: "ready", dry: { head, gates: { ok: true }, scenarios: { score: 1, passed: 1, total: 1 }, minimum: 0.75 } });
    const saved = JSON.parse(await readFile(join(w.dir, "runs", "dry1.json"), "utf8")) as LandingRun;
    expect(saved.dry).toMatchObject({ head, gates: { ok: true }, scenarios: { score: 1, passed: 1, total: 1 }, minimum: 0.75 });
    expect(w.hub.info().entries).toEqual([]);
    expect(await revOf(w.repo.path, "HEAD")).toBe(mainHead);
    expect(await revOf(run.branch!.dir, "HEAD")).toBe(head);
  });

  test("setup failure is recorded red and leaves the branch ready", async () => {
    const w = await world();
    await commit(w.repo.path, ".canopy/gates.json", JSON.stringify({ setup: "bun install", gates: [{ name: "test", run: "bun test" }] }));
    await addScenario(w, "checkout", "make checkout");
    const run = await readyRun(w, "dry2", "bun.lock", "lock\n");
    const mainHead = await revOf(w.repo.path, "HEAD");
    const branchHead = await revOf(run.branch!.dir, "HEAD");
    await w.hub.idle();
    w.answers.set("bun install", () => ({ exit: 1, output: "setup failed" }));

    const dry = await w.hub.dryGates("dry2");

    expect(dry.gates).toEqual({ ok: false, red: "setup", tail: "setup failed" });
    expect(w.checks.map(([, line]) => line)).toEqual(["bun install"]);
    expect(w.scenarios).toEqual([]);
    expect(w.hub.record("dry2")).toMatchObject({ state: "ready", dry: { gates: { ok: false, red: "setup" } } });
    expect(entryOf(w, "dry2")).toBeUndefined();
    expect(await revOf(w.repo.path, "HEAD")).toBe(mainHead);
    expect(await revOf(run.branch!.dir, "HEAD")).toBe(branchHead);
  });

  test("a red gate is recorded without landing or changing ready state", async () => {
    const w = await world();
    await commit(w.repo.path, ".canopy/gates.json", JSON.stringify({ gates: [{ name: "lint", run: "bun run lint" }, { name: "test", run: "bun run test" }] }));
    await addScenario(w, "checkout", "make checkout");
    const run = await readyRun(w, "dry3", "b.txt", "b\n");
    const mainHead = await revOf(w.repo.path, "HEAD");
    const branchHead = await revOf(run.branch!.dir, "HEAD");
    await w.hub.idle();
    w.answers.set("bun run lint", () => ({ exit: 2, output: "lint failed" }));

    const dry = await w.hub.dryGates("dry3");

    expect(dry.gates).toEqual({ ok: false, red: "lint", tail: "lint failed" });
    expect(w.checks.map(([, line]) => line)).toEqual(["bun run lint"]);
    expect(w.scenarios).toEqual([]);
    expect(w.hub.record("dry3")).toMatchObject({ state: "ready", dry: { gates: { ok: false, red: "lint" } } });
    expect(entryOf(w, "dry3")).toBeUndefined();
    expect(await revOf(w.repo.path, "HEAD")).toBe(mainHead);
    expect(await revOf(run.branch!.dir, "HEAD")).toBe(branchHead);
  });

  test("scenario score below minimum is saved even when every judge passed", async () => {
    const w = await world({ evidence: true });
    await commit(w.repo.path, ".canopy/scenarios.json", '{"minimum":0.9,"timeout":3}');
    await addScenario(w, "refund-a", undefined, judgeStory("refund-a"));
    await addScenario(w, "refund-b", undefined, judgeStory("refund-b"));
    w.judgeAnswer = { satisfied: { choice: "yes", probabilities: { yes: 0.8 } }, evidence: { probability: 0.8 } };
    const run = await readyRun(w, "dry4", "b.txt", "refund implementation\n");
    await w.hub.idle();

    const dry = await w.hub.dryGates("dry4");

    expect(dry).toMatchObject({ gates: { ok: true }, scenarios: { score: 0.8, passed: 2, total: 2 }, minimum: 0.9 });
    expect(w.hub.record("dry4")).toMatchObject({ state: "ready", dry: { minimum: 0.9, scenarios: { score: 0.8, passed: 2, total: 2, results: [{ ok: true, p: 0.8 }, { ok: true, p: 0.8 }] } } });
    expect(w.evidence).toEqual([[run.branch!.dir, ["b.txt"]], [run.branch!.dir, ["b.txt"]]]);
    expect(w.judged).toHaveLength(2);
    expect(w.judged[0]).toContain("SECRET STORY refund-a");
    expect(w.judged[0]).toContain("observed b.txt");
    expect(JSON.stringify(w.hub.info())).not.toContain("SECRET STORY");
    expect(JSON.stringify(w.events)).not.toContain("SECRET STORY");
  });

  test("an absent scenario set has no scenario score and does not run setup without a changed lockfile", async () => {
    const w = await world();
    await commit(w.repo.path, ".canopy/gates.json", JSON.stringify({ setup: "bun install", gates: [{ name: "test", run: "bun test" }] }));
    await readyRun(w, "dry5", "b.txt", "b\n");
    await w.hub.idle();

    const dry = await w.hub.dryGates("dry5");

    expect(dry).toMatchObject({ gates: { ok: true }, minimum: 1 });
    expect(dry.scenarios).toBeUndefined();
    expect(w.checks.map(([, line]) => line)).toEqual(["bun test"]);
    expect(w.scenarios).toEqual([]);
    expect(w.hub.record("dry5")).toMatchObject({ state: "ready", dry: { gates: { ok: true }, minimum: 1 } });
  });

  test("a failed command scenario stays ineligible at a permissive minimum", async () => {
    const w = await world();
    await commit(w.repo.path, ".canopy/scenarios.json", '{"minimum":0.5}');
    await addScenario(w, "a-pass", "first passes");
    await addScenario(w, "b-red", "second fails");
    w.scenAnswers.set("first passes", () => ({ exit: 0, output: "passed" }));
    w.scenAnswers.set("second fails", () => ({ exit: 1, output: "command failed" }));
    const run = await readyRun(w, "dry6", "b.txt", "b\n");
    const branchHead = await revOf(run.branch!.dir, "HEAD");
    await w.hub.idle();

    const dry = await w.hub.dryGates("dry6");

    expect(dry).toMatchObject({ gates: { ok: false, red: "scenario: b-red", tail: "command failed" }, scenarios: { score: 0.5, passed: 1, total: 2 }, minimum: 0.5 });
    expect(pickDryWinner(dry, "dry6")).toBeNull();
    expect(w.hub.record("dry6")).toMatchObject({ state: "ready", dry: { scenarios: { score: 0.5, passed: 1, total: 2 } } });
    expect(entryOf(w, "dry6")).toBeUndefined();
    expect(await revOf(run.branch!.dir, "HEAD")).toBe(branchHead);
  });

  test("an unjudged scenario stays ineligible when the minimum is zero", async () => {
    const w = await world({ judge: false });
    await commit(w.repo.path, ".canopy/scenarios.json", '{"minimum":0}');
    await addScenario(w, "refund", undefined, judgeStory("refund"));
    const run = await readyRun(w, "dry7", "b.txt", "b\n");
    const branchHead = await revOf(run.branch!.dir, "HEAD");
    await w.hub.idle();

    const dry = await w.hub.dryGates("dry7");

    expect(dry).toMatchObject({ gates: { ok: false, red: "scenario: refund", tail: "no gateway key" }, scenarios: { score: 0, passed: 0, total: 1 }, minimum: 0 });
    expect(pickDryWinner(dry, "dry7")).toBeNull();
    expect(w.hub.record("dry7")).toMatchObject({ state: "ready", dry: { scenarios: { results: [{ unjudged: "no gateway key" }] } } });
    expect(JSON.stringify(w.hub.info())).not.toContain("SECRET STORY");
    expect(JSON.stringify(w.events)).not.toContain("SECRET STORY");
    expect(entryOf(w, "dry7")).toBeUndefined();
    expect(await revOf(run.branch!.dir, "HEAD")).toBe(branchHead);
  });

  test("a known partial judgment can win when its mean meets the minimum", async () => {
    const w = await world();
    await commit(w.repo.path, ".canopy/scenarios.json", '{"minimum":0.5}');
    await addScenario(w, "refund", undefined, judgeStory("refund"));
    w.judgeAnswer = { satisfied: { choice: "partly", probabilities: { yes: 0.6 } }, evidence: { probability: 0.8 } };
    await readyRun(w, "dry8", "b.txt", "b\n");
    await w.hub.idle();

    const dry = await w.hub.dryGates("dry8");

    expect(dry).toMatchObject({ gates: { ok: true }, scenarios: { score: 0.6, passed: 0, total: 1 }, minimum: 0.5 });
    expect(pickDryWinner(dry, "dry8")).toBe("dry8");
    expect(w.hub.record("dry8")).toMatchObject({ state: "ready", dry: { scenarios: { results: [{ ok: false, p: 0.6 }] } } });
  });
});

describe("best-of-N quiet loser drops", () => {
  test("a group drop records a held-style quiet line while normal drops stay quiet", async () => {
    const w = await world();
    await w.hub.adopt();
    const loser = await readyRun(w, "not-picked", "loser.txt", "loser");
    await w.hub.idle();
    await w.hub.drop(loser.id, "another member won");
    expect(w.hub.info().notices).toEqual([expect.objectContaining({ kind: "held", entry: loser.id, why: `not picked: ${loser.branch?.name}, another member won` })]);
    expect(JSON.parse(await readFile(join(w.dir, "notices.json"), "utf8"))).toEqual(w.hub.info().notices);
    const normal = await readyRun(w, "normal-drop", "normal.txt", "normal");
    await w.hub.idle();
    await w.hub.drop(normal.id);
    expect(w.hub.info().notices?.length).toBe(1);
  });
});

describe("best-of-N member dispatch belongs to selection", () => {
  test("even an auto-sorted PR-marked member stays ready without opening or queueing", async () => {
    const w = await world(); await w.hub.adopt();
    await commit(w.repo.path, ".canopy/review.json", JSON.stringify({ autoLand: ["docs"], approve: [] }));
    const base = await revOf(w.repo.path, "main"); if (!base) throw new Error("missing base");
    const origin = "group-member"; const name = `run/${origin}`; const dir = runTreeDir(w.repo.path, origin, w.wts);
    await addRunTree(w.repo.path, dir, name, base); await commit(dir, "member.md", "some documentation\n");
    const run: Run = { ...fakeRun(w.repo.id, { name, target: "main", base, dir, origin }, "ready"), group: "g-a1b2c3d4", branch: { name, target: "main", base, dir, origin, state: "ready", group: "g-a1b2c3d4", openPr: true } };
    w.hub.onRun(run); await w.hub.idle();
    expect(w.hub.record(origin)).toMatchObject({ state: "ready", group: "g-a1b2c3d4", review: { verdict: "auto" } });
    expect(w.hub.info().entries).toEqual([]); expect(w.opened).toEqual([]);
  });
});

test("bulk landing default-denies grouped records without selection facts, preserving individual land", async () => {
  const w = await world();
  await readyRun(w, "bulk-group", "group.md", "group\n", undefined, "g-missing");
  await readyRun(w, "bulk-single", "single.md", "single\n");
  await w.hub.idle();
  w.hub.stop();
  expect(await w.hub.landAll(w.repo.id)).toMatchObject({ queued: ["bulk-single"], skipped: [{ id: "bulk-group" }] });
  expect((await w.hub.land("bulk-group")).id).toBe("bulk-group");
});

test("bulk group winner selection is rechecked after sorting and approval stays mandatory", async () => {
  let checks = 0;
  const w = await world({ groupBulkEligible: () => ++checks === 1 });
  await readyRun(w, "bulk-race", "race.md", "race\n", undefined, "g-race");
  await w.hub.idle();
  w.hub.stop();
  expect((await w.hub.landAll(w.repo.id)).queued).toEqual([]);
  expect(checks).toBeGreaterThanOrEqual(2);
  const approved = await world({ groupBulkEligible: () => true });
  await rulesOn(approved, RULES);
  await readyRun(approved, "bulk-approve", "secret/k.txt", "k\n", undefined, "g-picked");
  await approved.hub.idle();
  approved.hub.stop();
  expect(await approved.hub.landAll(approved.repo.id)).toEqual({ queued: [], skipped: [{ id: "bulk-approve", branch: "run/x-bulk-approve", why: "needs your approval: 1 sensitive file" }] });
});

for (const change of ["switch", "detach"]) {
  test(`orphan removal refuses a cached branch after ${change}`, async () => {
    const w = await world();
    const dir = runTreeDir(w.repo.path, `changed-${change}`, w.wts);
    await addRunTree(w.repo.path, dir, "run/old-orphan", "main");
    const tip = await revOf(w.repo.path, "refs/heads/run/old-orphan");
    await w.hub.adopt();
    await sh(dir, "checkout", "-q", ...(change === "switch" ? ["-b", "run/new-orphan"] : ["--detach"]));
    await expect(w.hub.orphan(dir, "remove")).rejects.toThrow("branch");
    expect(existsSync(dir)).toBe(true);
    expect(await revOf(w.repo.path, "refs/heads/run/old-orphan")).toBe(tip);
    w.hub.stop();
  });
}

test("orphan removal rechecks the caller's ownership after reading the live branch", async () => {
  const w = await world();
  const dir = runTreeDir(w.repo.path, "guard-orphan", w.wts);
  await addRunTree(w.repo.path, dir, "run/guard-orphan", "main");
  await w.hub.adopt();
  let checks = 0;
  await expect(w.hub.orphan(dir, "remove", () => {
    if (++checks === 2) throw new Error("ownership revoked");
  })).rejects.toThrow("ownership revoked");
  expect(existsSync(dir)).toBe(true);
  expect(await revOf(w.repo.path, "refs/heads/run/guard-orphan")).not.toBeNull();
  expect(w.hub.info().orphans.some((orphan) => orphan.dir === dir)).toBe(true);
  w.hub.stop();
});

test("a land and a drop tell the pool which repo lost a worktree", async () => {
  const w = await world();
  await readyRun(w, "wt1", "b.txt", "b\n");
  await w.hub.land("wt1");
  await w.hub.idle();
  expect(entryOf(w, "wt1")?.state).toBe("landed");
  expect(w.treeRemoved).toEqual([w.repo.path]);
  await readyRun(w, "wt2", "c.txt", "c\n");
  await w.hub.idle();
  await w.hub.drop("wt2");
  expect(w.treeRemoved).toEqual([w.repo.path, w.repo.path]);
});

test("a land and a drop end what runs in the worktree before the folder goes, and tell the work item", async () => {
  const w = await world();
  w.stopLines = ["stopped dev"];
  await readyRun(w, "st1", "b.txt", "b\n", "item1");
  await w.hub.land("st1");
  await w.hub.idle();
  expect(entryOf(w, "st1")?.state).toBe("landed");
  const landed = runTreeDir(w.repo.path, "st1", w.wts);
  expect(w.stopped).toEqual([[landed, true]]);
  expect(existsSync(landed)).toBe(false);
  expect(w.notes).toContain("item1 stopped dev");
  await readyRun(w, "st2", "c.txt", "c\n", "item2");
  await w.hub.idle();
  await w.hub.drop("st2");
  const dropped = runTreeDir(w.repo.path, "st2", w.wts);
  expect(w.stopped.at(-1)).toEqual([dropped, true]);
  expect(existsSync(dropped)).toBe(false);
  expect(w.notes).toContain("item2 stopped dev");
});

test("a stop that fails undoes no landing: the branch stays landed and a busy worktree is kept", async () => {
  const w = await world();
  await readyRun(w, "st3", "b.txt", "b\n", "item3");
  const dir = runTreeDir(w.repo.path, "st3", w.wts);
  w.stopFails = true;
  w.busy.add(dir);
  await w.hub.land("st3");
  await w.hub.idle();
  expect(entryOf(w, "st3")?.state).toBe("landed");
  expect(existsSync(dir)).toBe(true);
  expect(w.treeRemoved).toEqual([]);
  expect(w.notes).toContain("item3 could not stop what runs in the worktree: tmux said no");
  expect(w.notes).toContain(`item3 a task still runs in ${dir}, so the worktree was kept`);
});

test("a landed worktree stays while a side question works in it and goes when the last one ends (FR-077)", async () => {
  const w = await world();
  await readyRun(w, "sq1", "b.txt", "b\n", "item1");
  const dir = runTreeDir(w.repo.path, "sq1", w.wts);
  w.sides.set(dir, 2);
  await w.hub.land("sq1");
  await w.hub.idle();
  expect(entryOf(w, "sq1")?.state).toBe("landed");
  expect(existsSync(dir)).toBe(true);
  expect(w.treeRemoved).toEqual([]);
  expect(w.notes).toContain("item1 a side question still works in the worktree, so it goes when that chat ends");
  const side = (status: Run["status"]): Run => ({ ...fakeRun(w.repo.id, { name: "x", target: "main", base: "x", dir, origin: "side1" }, "ready"), branch: undefined, chat: true, action: "chat", status, sideOf: { run: "sq1", title: "work sq1" } });
  // one of the two ends: the other still works there
  w.sides.set(dir, 1);
  w.hub.onRun(side("stopped"));
  await Bun.sleep(50);
  expect(existsSync(dir)).toBe(true);
  // a turn of the last one is no end
  w.hub.onRun(side("working"));
  await Bun.sleep(50);
  expect(existsSync(dir)).toBe(true);
  w.sides.set(dir, 0);
  w.hub.onRun(side("stopped"));
  for (let i = 0; i < 100 && w.treeRemoved.length === 0; i++) await Bun.sleep(20);
  expect(existsSync(dir)).toBe(false);
  expect(w.treeRemoved).toEqual([w.repo.path]);
});

test("a drop is refused while a task still runs in the worktree", async () => {
  const w = await world();
  await readyRun(w, "st4", "b.txt", "b\n");
  await w.hub.idle();
  const dir = runTreeDir(w.repo.path, "st4", w.wts);
  w.busy.add(dir);
  await expect(w.hub.drop("st4")).rejects.toThrow("a task still runs in that worktree");
  expect(existsSync(dir)).toBe(true);
  w.busy.clear();
  await w.hub.drop("st4");
  expect(existsSync(dir)).toBe(false);
});

test("removing an orphan ends what runs in it first", async () => {
  const w = await world();
  const dir = runTreeDir(w.repo.path, "task-orphan", w.wts);
  await addRunTree(w.repo.path, dir, "run/task-orphan", "main");
  await w.hub.adopt();
  w.busy.add(dir);
  await expect(w.hub.orphan(dir, "remove")).rejects.toThrow("a task still runs");
  expect(existsSync(dir)).toBe(true);
  w.busy.clear();
  await w.hub.orphan(dir, "remove");
  expect(w.stopped.at(-1)).toEqual([dir, true]);
  expect(existsSync(dir)).toBe(false);
});

test("removing an orphan tells the pool which repo lost a worktree", async () => {
  const w = await world();
  const dir = runTreeDir(w.repo.path, "pool-orphan", w.wts);
  await addRunTree(w.repo.path, dir, "run/pool-orphan", "main");
  await w.hub.adopt();
  expect(w.hub.info().orphans.some((orphan) => orphan.dir === dir)).toBe(true);
  await w.hub.orphan(dir, "remove");
  expect(w.treeRemoved).toEqual([await sh(w.repo.path, "rev-parse", "--show-toplevel")]);
  expect(existsSync(dir)).toBe(false);
});


test("record adoption makes hints available and defers observed run effects until activation", async () => {
  const w = await world();
  const record: LandingRun = { id: "paused-origin", runId: "paused-run", repoId: w.repo.id, repoPath: w.repo.path, branch: "run/paused", target: "main", base: "abc", dir: w.repo.path, note: "recovery hint", verb: "Build", harness: "claude", state: "ready", startedAt: 1, openPr: true };
  const queue: LandEntry = { id: "paused-origin", repoId: w.repo.id, repoPath: w.repo.path, branch: "run/paused", target: "main", dir: w.repo.path, note: "queue", state: "queued", tries: 0, queuedAt: 1, updatedAt: 1 };
  await mkdir(join(w.dir, "runs"), { recursive: true });
  await mkdir(join(w.dir, "queue"), { recursive: true });
  await writeFile(join(w.dir, "runs/paused-origin.json"), JSON.stringify(record));
  await writeFile(join(w.dir, "runs/stopped-origin.json"), JSON.stringify({ ...record, id: "stopped-origin", runId: "stopped-run", state: "working", openPr: undefined } satisfies LandingRun));
  await writeFile(join(w.dir, "queue/paused.json"), JSON.stringify([queue]));
  let sorts = 0;
  let checks = 0;
  const opened: string[] = [];
  const hub = new LandingHub({ broadcast: () => {}, repo: () => w.repo, repoByPath: () => w.repo, check: async () => { checks++; return { exit: 0, output: "" }; }, startFix: () => { throw new Error("no fix"); }, runActive: () => false, dir: w.dir, worktrees: w.wts, judge: null, scenario: async () => ({ exit: 0, output: "" }),
    sort: async () => { sorts++; return { verdict: "land", why: "review", files: [], base: "abc", head: "def", at: 1 }; }, openPr: (id) => { opened.push(id); } });
  await hub.adoptRecords();
  expect(hub.record("paused-run")?.note).toBe("recovery hint");
  // The restored run can report before ordinary adoption activates work.
  hub.onRun({ ...fakeRun(w.repo.id, { name: "run/new", target: "main", base: "abc", dir: w.repo.path, origin: "new-origin" }, "ready"), branch: { name: "run/new", target: "main", base: "abc", dir: w.repo.path, origin: "new-origin", state: "ready", openPr: true } });
  hub.republish(); hub.kick(w.repo.id);
  await hub.idle();
  expect(sorts).toBe(0); expect(opened).toEqual([]); expect(checks).toBe(0);
  expect(hub.info().entries[0]?.state).toBe("queued");
  expect(hub.info().runs.find((r) => r.id === "stopped-origin")?.whole).toBeUndefined();
  // Keep this test's existing queue paused, while activation replays new observations.
  hub.stop();
  await hub.adopt(); await hub.idle();
  expect(opened).toEqual(["new-origin"]);
  expect(sorts).toBe(2); expect(checks).toBe(0);
  expect(hub.info().runs.find((r) => r.id === "stopped-origin")?.whole).toBeDefined();
  await hub.flushed();
});
