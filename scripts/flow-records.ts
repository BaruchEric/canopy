#!/usr/bin/env bun
/** Writes the flow records the TypeScript engine leaves on disk, one per
 *  scenario, to rust/crates/canopy-core/testdata/flows, with scenarios.json
 *  naming each. canopy-core's tests read every one back and write it again
 *  byte for byte (flowstore), and run the same scenario on the Rust engine
 *  and compare its record with this one, the two `Date.now()` stamps
 *  (startedAt, endedAt) masked (flow/tests/records.rs). Rerun it after a
 *  change to what flow.ts records:
 *
 *    bun scripts/flow-records.ts
 *
 *  Each scenario drives the engine through a runner that starts nothing,
 *  as flow.test.ts's FakeRunner does, on a fixed clock and a fixed flow id. */

import { mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Flows, type CheckResult, type FlowRecord, type FlowRunner } from "../src/core/flow";
import { FlowFiles } from "../src/core/flowstore";
import { StageAwayError } from "../src/core/stagewire";
import { parseWorkflow } from "../src/core/workflow";
import { DEFAULT_AGENT, type AgentSettings, type JudgeAnswers, type Repo, type RepoStatus, type Run, type VerdictAnswers, type Workflow } from "../src/core/types";
import type { ActionSpec } from "../src/core/actions";
import type { BranchStart } from "../src/core/runner";

const OUT = join(import.meta.dir, "../rust/crates/canopy-core/testdata/flows");
const ROOT = "/work";
const NOW = 1_790_000_000_000;

const flush = () => new Promise<void>((r) => setTimeout(r, 0));

function wf(text: string): Workflow {
  const e = parseWorkflow(text, { name: "t", source: "bundled", file: "/t.md" });
  if (!e.ok) throw new Error(e.error);
  return e.workflow;
}

const TWO = wf("---\nname: two\nverb: do two\nblurb: b\nexpects-change: true\n---\n\n## First\ngate: ask\n\nDo the first.\n\n## Second\n\nDo the second.\n");
const CHECKED = wf("---\nname: checked\nverb: fix\nblurb: b\nexpects-change: true\n---\n\n## Triage\n\nLook first.\n\n## Fix\ncheck: bun test\nretries: 1\n\nFix it.\n");
const CHECKED_RETRY = wf("---\nblurb: b\n---\n\n## Build\n\nBuild it.\n\n## Test\ncheck: bun test\nretries: 2\nback: Build\n");
const VERDICT = wf("---\nblurb: b\n---\n\n## One\ngate: verdict\n\nx\n\n## Two\n\ny\n");
const JUDGED = wf("---\nblurb: b\n---\n\n## Build\n\nBuild.\n\n## Accept\ngate: judge\nretries: 1\nback: Build\n\nJudge.\n");
const FAN_TEXT = "---\nname: fan\nverb: fan\nblurb: b\n---\n\n## Build\ntools: git-read, git-commit\n\nbuild\n\n## Lint\nafter: Build\ntools: git-read\n\nlint\n\n## Docs\nafter: Build\ntools: read\n\ndocs\n\n## Ship\nafter: Lint, Docs\ntools: git-push\n\nship\n";
const FAN = wf(FAN_TEXT);
const FAN_ASKS = wf(FAN_TEXT.replace("tools: git-read\n\nlint", "tools: git-read\ngate: ask\n\nlint"));
const ABC = wf("---\nblurb: b\nbudget: 1 run, 9h\n---\n\n## A\n\na\n\n## B\n\nb\n\n## C\n\nc\n");
const THREE = wf("---\nblurb: b\n---\n\n## Build\n\nBuild.\n\n## Test\n\nTest.\n\n## Wrap\n\nWrap.\n");
const BUILD_CHECKED = wf("---\nblurb: b\n---\n\n## Build\ncheck: bun test\nretries: 1\n\nBuild it.\n\n## Ship\n\nShip it.\n");
const AUTOMATIC: Workflow = { ...TWO, steps: TWO.steps.map((s) => ({ ...s, gate: "continue" })) };

const repo = (): Repo => ({ id: "r", name: "r", path: "/tmp/r", group: "", source: "root", status: null });
const seed = (): Repo => ({ ...repo(), id: "_incubator/coin", name: "coin", path: "/tmp/_incubator/coin" });

class FakeRunner implements FlowRunner {
  runs = new Map<string, Run>();
  onChange: (run: Run) => void = () => {};
  stopKeeps = false;
  away = false;
  private n = 0;
  start(r: Repo, action: string, spec: ActionSpec, note: string, agent: AgentSettings = DEFAULT_AGENT, _by?: string, _scope?: undefined, branch?: BranchStart): Run {
    if (this.away) throw new StageAwayError();
    this.n += 1;
    const run: Run = {
      id: `run${this.n}`, repoId: r.id, action, verb: spec.verb, progress: spec.progress,
      expectsChange: spec.expectsChange, chat: false, harness: agent.harness, note, status: "working",
      startedAt: 0, steps: [], prompt: null,
      ...(branch ? { branch: { ...branch.branch, state: "working" as const } } : {}),
    };
    this.runs.set(run.id, run);
    return run;
  }
  whenReleased() { return null; }
  get(id: string) { return this.runs.get(id); }
  busyFor(repoId: string) { return [...this.runs.values()].find((r) => r.repoId === repoId && r.status === "working"); }
  activeRunsFor(repoId: string) { return [...this.runs.values()].filter((r) => (r.status === "working" || r.status === "waiting") && r.repoId === repoId); }
  stop(id: string): Run {
    const run = this.runs.get(id);
    if (!run) throw new Error(id);
    return this.stopKeeps ? run : this.end(id, "stopped");
  }
  dismiss() {}
  end(id: string, status: Run["status"], text = "", error?: string): Run {
    const run = this.runs.get(id);
    if (!run) throw new Error(id);
    run.status = status;
    if (text) run.result = { text, costUsd: 0, durationMs: 0, turns: 1 };
    if (error) run.error = error;
    this.onChange(run);
    return run;
  }
  session(id: string, session: string): void {
    const run = this.runs.get(id);
    if (!run) throw new Error(id);
    run.session = session;
    this.onChange(run);
  }
}

type Opts = {
  check?: () => CheckResult;
  evaluator?: VerdictAnswers;
  judge?: JudgeAnswers;
  branchState?: "ready" | "uncommitted" | "nothing";
  status?: boolean;
};

const CLEAN: RepoStatus = { branch: "main", upstream: "o/main", ahead: 0, behind: 0, files: [], lastCommit: null, user: null };

function setup(opts: Opts = {}) {
  const runner = new FakeRunner();
  const saved: FlowRecord[] = [];
  const { evaluator, judge, branchState } = opts;
  const flows = new Flows(runner, {
    onChange: () => {},
    onGone: () => {},
    onFleet: () => {},
    onFleetGone: () => {},
    check: async () => (opts.check ? opts.check() : { exit: 0, output: "" }),
    evaluator: evaluator ? async () => evaluator : null,
    judge: judge ? async () => judge : null,
    ...(branchState ? { branchState: async () => branchState } : {}),
    ...(opts.status ? { status: async () => CLEAN } : {}),
    now: () => NOW,
    save: (rec) => saved.push(JSON.parse(JSON.stringify(rec)) as FlowRecord),
  });
  runner.onChange = (run) => flows.onRun(run);
  return { runner, flows, saved };
}

const at = (id: string) => ({ id });
const partial: VerdictAnswers = { outcome: { choice: "partial", probabilities: { partial: 0.8, done: 0.15 } }, needsYou: { probability: 0.05 }, offScope: { probability: 0.1 } };
const partly: JudgeAnswers = { fit: { choice: "partly", probabilities: { partly: 0.9 } }, evidence: { probability: 0.9 }, rules: { probability: 0 } };

/** Each scenario returns the engine's last record for its flow. */
const SCENARIOS: Record<string, [string, () => Promise<FlowRecord[]>]> = {
  a0000001: ["gated at an ask gate", async () => {
    const s = setup();
    s.flows.start(repo(), TWO, "note", DEFAULT_AGENT, at("a0000001"));
    s.runner.end("run1", "done", "first done");
    await flush();
    return s.saved;
  }],
  a0000002: ["caught mid-step with a session", async () => {
    const s = setup();
    s.flows.start(repo(), TWO, "", DEFAULT_AGENT, at("a0000002"));
    s.runner.session("run1", "s1");
    return s.saved;
  }],
  a0000003: ["a card's flow on a branch, stopped and read", async () => {
    const s = setup({ branchState: "uncommitted" });
    const branch: BranchStart = { branch: { name: "run/fix-b1", target: "main", base: "abc", dir: "/cfg/worktrees/r-b1", state: "working", origin: "b1", openPr: true } };
    const equip = { loadout: "quick", model: "haiku", effort: "low" as const, skills: [], mcp: ["s"], off: 0 };
    s.flows.start(repo(), CHECKED, "an issue", DEFAULT_AGENT, { id: "a0000003", branch, equip, request: "a".repeat(32), who: "eric", priority: "low" });
    s.runner.end("run1", "done", "triaged");
    await flush();
    s.runner.session("run2", "sess-fix");
    s.flows.stop("a0000003");
    await flush();
    await flush();
    return s.saved;
  }],
  a0000004: ["a failed check rewound to its back step", async () => {
    const s = setup({ check: () => ({ exit: 1, output: "2 fail" }) });
    s.flows.start(repo(), CHECKED_RETRY, "", DEFAULT_AGENT, at("a0000004"));
    s.runner.end("run1", "done", "built");
    await flush();
    return s.saved;
  }],
  a0000005: ["a verdict of partial parked", async () => {
    const s = setup({ evaluator: partial });
    s.flows.start(repo(), VERDICT, "", DEFAULT_AGENT, at("a0000005"));
    s.runner.end("run1", "done", "half of it");
    await flush();
    return s.saved;
  }],
  a0000006: ["a judge's no out of retries, with backTo", async () => {
    const s = setup({ judge: partly });
    s.flows.start(repo(), JUDGED, "", DEFAULT_AGENT, at("a0000006"));
    for (const [id, said] of [["run1", "built"], ["run2", "no export"], ["run3", "built again"], ["run4", "still\nno export"]] as const) {
      s.runner.end(id, "done", said);
      await flush();
    }
    return s.saved;
  }],
  a0000007: ["a gate and a capacity park on siblings", async () => {
    const s = setup();
    s.flows.start(repo(), FAN_ASKS, "", DEFAULT_AGENT, at("a0000007"));
    s.runner.end("run1", "done", "built");
    await flush();
    s.runner.end("run3", "limited");
    await flush();
    s.runner.end("run2", "done", "linted");
    await flush();
    return s.saved;
  }],
  a0000008: ["a stop recorded while two runs drain", async () => {
    const s = setup();
    s.runner.stopKeeps = true;
    s.flows.start(repo(), FAN, "", DEFAULT_AGENT, at("a0000008"));
    s.runner.end("run1", "done", "built");
    await flush();
    s.flows.stop("a0000008");
    return s.saved;
  }],
  a0000009: ["a budget park", async () => {
    const s = setup();
    s.flows.start(repo(), ABC, "", DEFAULT_AGENT, at("a0000009"));
    s.runner.end("run1", "done", "a");
    await flush();
    return s.saved;
  }],
  a000000a: ["an old record taken back as the chain it ran as", async () => {
    const a = setup();
    const flow = a.flows.start(repo(), TWO, "", DEFAULT_AGENT, at("a000000a"));
    const old = { ...TWO, steps: TWO.steps.map(({ after: _a, when: _w, mode: _m, ...st }) => st) };
    const rec: FlowRecord = { v: 1, flow: structuredClone(flow), repoPath: "/tmp/r", workflow: old, before: "", savedAt: 0 };
    const b = setup();
    b.flows.restore([rec], () => repo(), () => () => DEFAULT_AGENT);
    return b.saved;
  }],
  a000000b: ["a seed's failed run parked", async () => {
    const s = setup();
    s.flows.start(seed(), THREE, "", DEFAULT_AGENT, at("a000000b"));
    s.runner.end("run1", "done", "built");
    await flush();
    s.runner.end("run2", "failed", "", "API Error: 529 overloaded");
    await flush();
    return s.saved;
  }],
  a000000c: ["a seed's check that found the stage runner away", async () => {
    const s = setup({ check: () => ({ exit: 127, output: "the stage runner is not answering", away: true }) });
    s.flows.start(seed(), BUILD_CHECKED, "", DEFAULT_AGENT, at("a000000c"));
    s.runner.end("run1", "done", "built it");
    await flush();
    return s.saved;
  }],
  a000000d: ["done, with its outcome", async () => {
    const s = setup({ status: true });
    s.flows.start(repo(), AUTOMATIC, "", DEFAULT_AGENT, at("a000000d"));
    s.runner.end("run1", "done", "first");
    await flush();
    s.runner.end("run2", "done", "second");
    await flush();
    await flush();
    return s.saved;
  }],
  a000000e: ["a step parked at its start for the stage runner", async () => {
    const s = setup();
    s.runner.away = true;
    s.flows.start(seed(), TWO, "", DEFAULT_AGENT, at("a000000e"));
    return s.saved;
  }],
};

rmSync(OUT, { recursive: true, force: true });
mkdirSync(OUT, { recursive: true });
const files = new FlowFiles(ROOT, OUT);
const names: Record<string, string> = {};
for (const [id, [name, run]] of Object.entries(SCENARIOS)) {
  const saved = await run();
  const rec = saved.filter((r) => r.flow.id === id).at(-1);
  if (!rec) throw new Error(`${id} saved no record`);
  files.save(rec);
  names[id] = name;
}
await files.idle();
writeFileSync(join(OUT, "scenarios.json"), `${JSON.stringify(names, null, 2)}\n`);
console.log(`wrote ${readdirSync(OUT).length - 1} records to ${OUT}`);
