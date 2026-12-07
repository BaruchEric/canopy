/**
 * Writes the prompts canopy-core's actions tests compare byte for byte:
 * each case's inputs and what the TypeScript's buildPrompt or branchPrompt
 * makes of them. From the repo root:
 *   bun rust/crates/canopy-core/scripts/gen-prompts.ts src rust/crates/canopy-core/src/actions/prompts.json
 */
import { writeFileSync } from "node:fs";
import { resolve } from "node:path";

const src = process.argv[2];
const out = process.argv[3];
if (!src || !out) throw new Error("usage: bun gen-prompts.ts <src root> <out file>");
const { ACTIONS, buildPrompt, branchPrompt } = await import(resolve(src, "core/actions.ts"));

const status = {
  branch: "main",
  upstream: "origin/main",
  ahead: 2,
  behind: 1,
  files: [
    { path: "a.ts", index: ".", worktree: "M", untracked: false, conflicted: false },
    { path: "b.ts", index: "?", worktree: "?", untracked: true, conflicted: false },
  ],
  lastCommit: null,
  user: null,
};
const repos = [
  { id: "apps/orchard", name: "orchard", path: "/tmp/grove/apps/orchard", group: "apps", source: "launch", status },
  { id: "apps/orchard", name: "orchard", path: "/tmp/grove/apps/orchard", group: "apps", source: "launch", status: null },
  { id: "x", name: "x", path: "/x", group: "", source: "launch", status: { ...status, ahead: 0, behind: 0, upstream: null, files: [status.files[0]] } },
];
const scopes = [
  { workspace: "bike-trips", primary: "/tmp/grove/apps/orchard", others: ["/w/trips-analysis", "/w/api"], skipped: [] },
  { workspace: "solo", primary: "/tmp/grove/apps/orchard", others: [], skipped: [] },
];
const branches = [
  { name: "run/w-test2345-add-a-test", target: "main", base: "abc", dir: "/w/x", state: "working", origin: "o1", work: "w-test2345" },
  { name: "run/o2-fix", target: "trunk", base: "def", dir: "/w/y", state: "working", origin: "o2" },
];
const notes = ["", "  fix the build\n\nthen push  "];

const cases: unknown[] = [];
const build = (action: string, spec: object, repo: object, note: string, scope: object | null, stage: boolean, shared: boolean, brief: string | null) =>
  cases.push({ kind: "build", action, repo, note, scope, stage, shared, brief, expected: buildPrompt(repo, brief ? { ...spec, brief } : spec, note, scope ?? undefined, stage, shared) });

// a job: no built-in action is one but compare, so a spec a flow's step gives
const specs: [string, object][] = [...Object.entries(ACTIONS) as [string, object][], ["job", { ...ACTIONS.ask, mode: "job", task: "Task: commit the current changes." }]];
for (const [action, spec] of specs) {
  for (const repo of repos) {
    for (const note of notes) {
      for (const shared of [false, true]) build(action, spec, repo, note, null, false, shared, null);
    }
  }
  for (const scope of scopes) for (const note of notes) build(action, spec, repos[0]!, note, scope, false, false, null);
  for (const note of notes) build(action, spec, repos[0]!, note, null, true, false, null);
  build(action, spec, repos[0]!, "hello", null, false, false, "TOOLS BRIEF");
  build(action, spec, repos[0]!, "hello", scopes[0]!, true, true, "TOOLS BRIEF");
  for (const b of branches) {
    for (const note of notes) cases.push({ kind: "branch", action, repo: repos[0], note, branch: b, expected: branchPrompt(repos[0], spec, note, b) });
  }
}
writeFileSync(out, `${JSON.stringify(cases)}\n`);
console.log(`${cases.length} cases`);
