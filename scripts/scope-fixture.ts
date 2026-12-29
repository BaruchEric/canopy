/**
 * Writes rust/crates/canopy-core/tests/fixtures/scope.json: what the wall a
 * team's folders make (src/core/scope.ts) answers, so the Rust wall in
 * canopy-core's scope.rs is checked against it row by row. It holds:
 *
 *   - the rule every filed route falls under, in several spellings and each
 *     HTTP method, the lists the rules are built from, and the two refusals;
 *   - which of those paths have a cut, and which bodies a filed write refuses;
 *   - who is held to folders, and what a folder holds;
 *   - what each cut answers for a sample of every list the board reads, and
 *     what a scoped stream hears of every event ServerEvent names.
 *
 * The page keeps to the TypeScript table (ui/src/scopeGate.ts) and the
 * backend to the Rust one. A route filed in one and not the other is a call
 * the page never sends, or one it sends and the backend refuses.
 *
 * Run it after any change to src/core/scope.ts, or a new event in ServerEvent
 * (src/core/types.ts), together with the same change in scope.rs:
 *
 *   bun run scope-fixture            write the file
 *   bun run scope-fixture --check    write nothing, exit 1 when it is stale
 *
 * `cargo test -p canopy-core --test scope_parity` then proves the Rust agrees.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Role, Team } from "../src/core/people";
import { hasCut, inScope, SCOPE_CLOSED, SCOPE_LANE_CLOSED, SCOPE_OUTSIDE, SCOPED_REPO_READS, SCOPED_REPO_WRITES, SCOPED_ROUTES, scopeAnswer, scopeBodyRefusal, scopeEvent, scopeOf, scopeRule, type ScopeRule, type ScopeView } from "../src/core/scope";
import type { ServerEvent } from "../src/core/types";

const ROOT = join(import.meta.dir, "..");
const TYPES = join(ROOT, "src/core/types.ts");
export const SCOPE_FIXTURE = join(ROOT, "rust/crates/canopy-core/tests/fixtures/scope.json");

const METHODS = ["GET", "HEAD", "POST", "DELETE", "PATCH", "PUT", "OPTIONS"];

/* ---------- the routes ---------- */

/** A rule as the fixture keeps it: "-" for a route nobody filed. */
type Cell = "-" | "any" | "own" | "filter" | { from: "query" | "body"; keys: readonly string[]; maybe: readonly string[]; self: boolean; fresh: boolean } | { path: string };

const cell = (rule: ScopeRule | null): Cell => {
  if (rule === null) return "-";
  if (rule.hold !== "ids") return rule.hold;
  if (rule.from === "path") return { path: rule.id };
  return { from: rule.from, keys: rule.keys, maybe: rule.maybe, self: rule.self, fresh: rule.fresh };
};

// paths the lists in scope.ts do not give: the roots, a run read by its id,
// repo actions left out on purpose, names that only look like a filed one,
// and routes the wall keeps closed
const ODD = [
  "", "/", "/api", "//api/tree", "/api//tree", "/API/tree", "/api/tree?x=1", "/api/runs/r-1a2b3c", "/api/runs/r-1a2b3c/exports",
  "/api/runs/r-1a2b3c/export/replay", "/api/runs/a b", "/api/runs/a\nb", "/api/runs/r\n", "/api/runs/caf%C3%A9", "/api/runs/café",
  "/api/runs/\u{1F332}", "/api/repos", "/api/repos/Commit", "/api/repos/commit-all", "/api/repos/commit2", "/api/repos/commit\n",
  "/api/repos/archive", "/api/repos/move", "/api/repos/build", "/api/repos/launch", "/api/repos/open", "/api/repos/coordinate",
  "/api/repos/tasks/log/x", "/api/managers", "/api/managers/status", "/api/managers/m-1a2b3c/memory", "/api/notes", "/api/clips",
  "/api/kit", "/api/secrets", "/api/sources", "/api/work", "/api/sweep", "/api/browse", "/api/grep", "/api/coordinator/new",
  "/api/incubator", "/api/tailchan/send", "/api/people/add", "/api/auth", "/api/library", "/library/manifest", "/index.html",
  "/assets/index-abc123.js",
];

const pathOf = (key: string): string => key.slice(key.indexOf(" ") + 1);

function tablePaths(): string[] {
  const bases = new Set<string>(ODD);
  for (const key of [...SCOPED_ROUTES, ...SCOPE_LANE_CLOSED]) bases.add(pathOf(key));
  // a repo action under its own root, and where it would be a route of the
  // board's or a run's id
  for (const action of [...SCOPED_REPO_READS, ...SCOPED_REPO_WRITES]) for (const root of ["/api/repos", "/api", "/api/runs"]) bases.add(`${root}/${action}`);
  const paths = new Set<string>();
  for (const b of bases) for (const v of [b, `${b}/`, `${b}//`, `${b}/x`, `${b}x`, `${b}/export`, `${b}/replay`]) paths.add(v);
  return [...paths].sort();
}

// what a filed write's body may ask for, and what it may not
const REFUSAL_CASES: readonly (readonly [string, string, unknown])[] = [
  ["POST", "/api/repos/run", { action: "coordinate" }],
  ["POST", "/api/repos/run", { action: "coordinate", prompt: "split this up" }],
  ["POST", "/api/repos/run", { action: "run" }],
  ["POST", "/api/repos/run", { action: "Coordinate" }],
  ["POST", "/api/repos/run", { action: ["coordinate"] }],
  ["POST", "/api/repos/run", {}],
  ["POST", "/api/repos/run", ["coordinate"]],
  ["POST", "/api/repos/run", "coordinate"],
  ["POST", "/api/repos/run", null],
  ["GET", "/api/repos/run", { action: "coordinate" }],
  ["HEAD", "/api/repos/run", { action: "coordinate" }],
  ["POST", "/api/repos/run/", { action: "coordinate" }],
  ["POST", "/api/repos/flow", { action: "coordinate" }],
  ["POST", "/api/runs/child", { action: "coordinate" }],
];

/* ---------- who is held, and what a folder holds ---------- */

const RIO: Team = { id: "t-rioriori", name: "Rio", folders: ["/srv/rio"], created: 1 };
const LAB: Team = { id: "t-lablabla", name: "Lab", folders: ["/srv/lab", "/srv/rio"], created: 1 };
const BARE: Team = { id: "t-barebare", name: "Bare", folders: [], created: 1 };
const TEAMS: readonly Team[] = [RIO, LAB, BARE];

const SCOPE_CASES: readonly (readonly [Role, string[]])[] = [
  ["member", [RIO.id]],
  ["viewer", [RIO.id, LAB.id]],
  ["member", [LAB.id, RIO.id]],
  ["viewer", [LAB.id]],
  ["owner", [RIO.id]],
  ["admin", [RIO.id, LAB.id]],
  ["member", []],
  ["viewer", [BARE.id]],
  ["member", [BARE.id, RIO.id]],
  ["member", ["t-nosuchte"]],
];

const FOLDER_CASES: readonly (readonly [string[], string])[] = [
  [["/srv/rio"], "/srv/rio"],
  [["/srv/rio"], "/srv/rio/app"],
  [["/srv/rio"], "/srv/rio/"],
  [["/srv/rio"], "/srv/riot"],
  [["/srv/rio"], "/srv"],
  [["/srv/rio"], ""],
  [["/srv/rio"], "ssh://box/srv/rio/app"],
  [["/srv/rio/"], "/srv/rio/app"],
  [["/srv/lab", "/srv/rio"], "/srv/rio/web/site"],
  [["ssh://box/srv"], "ssh://box/srv/app"],
  [["ssh://box/srv"], "/srv/app"],
  [["/"], "/srv"],
  [["/"], "/"],
  [["/"], "ssh://box/srv"],
  [[""], "/srv"],
  [[], "/srv/rio"],
];

/* ---------- the cuts ---------- */

// The scoped person every cut below is made for. A repo's id and the name
// the activity log keeps are answered apart, so "attic" is theirs by name only.
const HELD = { person: "p-averyave", teams: [RIO.id], folders: ["/srv/rio"], repos: ["app", "site"], names: ["app", "site", "attic"] };

const view: ScopeView = {
  person: HELD.person,
  teams: HELD.teams,
  folders: HELD.folders,
  repo: (id) => HELD.repos.includes(id),
  named: (name) => HELD.names.includes(name),
};

// Each stand-in carries what its cut reads and a field or two it must keep.
const repo = (id: string, path: string): Record<string, unknown> => ({ id, name: id, path, branch: "main" });
const REPOS = [repo("app", "/srv/rio/app"), repo("site", "/srv/rio/web/site"), repo("tool", "/srv/lab/tool"), repo("riot", "/srv/riot"), repo("far", "ssh://box/srv/rio/far")];

const SCAN = {
  root: "/srv",
  scannedAt: 1,
  backend: { name: "mini" },
  repos: REPOS,
  sources: [
    { kind: "local", path: "/srv", id: "launch", label: "srv", launch: true, repos: 4, scannedAt: 1 },
    { kind: "local", path: "/srv/rio/web", id: "web", label: "web", launch: false, repos: 1, scannedAt: 1 },
    { kind: "local", path: "/srv/lab", id: "lab", label: "lab", launch: false, repos: 1, scannedAt: 1 },
    { kind: "ssh", host: "box", path: "/srv/rio", id: "box", label: "box", launch: false, repos: 1, scannedAt: 1 },
  ],
};

const BY_REPO = [{ id: "r1", repoId: "app", state: "running" }, { id: "r2", repoId: "tool" }, { id: "k1", repo: "site" }, { id: "k2", repo: "tool" }, { id: "n1", repoId: 7, repo: "app" }, { id: "x" }, "junk", null];

const FLEETS = [
  { id: "f1", repos: [{ repoId: "app" }, { repoId: "site" }] },
  { id: "f2", repos: [{ repoId: "app" }, { repoId: "tool" }] },
  { id: "f3", repos: [] },
  { id: "f4", repos: [{ repoId: "app" }, "junk"] },
  { id: "f5" },
  "junk",
];

const DEVICES = [{ id: "d1", name: "Mac" }, { id: "d2", name: "Fold", person: "p-averyave" }, { id: "d3", person: "p-emmaemma" }, { id: "d4", person: 7 }, "junk", null];

const PEOPLE = {
  people: [
    { id: "owner", name: "Owner", role: "owner", teams: [], created: 0, devices: [{ id: "d1", name: "Mac", platform: "mac" }], at: ["tool", "app"], invited: 3 },
    { id: "p-averyave", name: "Avery", role: "member", teams: [RIO.id], created: 1, devices: [], at: ["site"], invited: 1 },
    { id: "p-emmaemma", name: "Emma", role: "viewer", teams: [LAB.id, RIO.id], color: 120, created: 1, devices: [], at: ["tool"], invited: 2 },
  ],
  teams: [RIO, LAB, BARE],
};

const LINES = [
  { at: 1, person: "owner", kind: "page", what: "pushed", repo: "tool" },
  { at: 2, person: "owner", kind: "page", what: "pushed", repo: "app" },
  { at: 3, person: "p-averyave", kind: "cli", what: "changed a setting" },
  { at: 4, person: "owner", kind: "page", what: "added a person" },
  // another team's repo that shares a name: the id decides
  { at: 5, person: "owner", kind: "page", what: "pushed", repo: "app", repoId: "app-lab" },
  { at: 6, person: "owner", kind: "page", what: "pushed", repo: "tool", repoId: "app" },
  // a line older than ids, in a repo only its name tells
  { at: 7, person: "owner", kind: "page", what: "pushed", repo: "attic" },
  { at: 8, person: "p-emmaemma", kind: "run", what: "started a run", repoId: "site" },
  { at: 9, person: "owner" },
  { at: 10, what: "pushed", repo: "app" },
  "junk",
  null,
];

const KEPT = { keeping: true, kept: [{ id: "a", repoId: "tool" }, { id: "b", repoId: "app", label: "dev" }] };
const TREES = { root: "/t", ports: "", repos: [{ repoId: "tool", trees: [] }, { repoId: "site", trees: [{ branch: "fix" }] }] };

// an answer of the right shape for each route with a cut
const ANSWERS: readonly (readonly [string, unknown])[] = [
  ["/api/tree", SCAN],
  ["/api/tree", { repos: [], sources: [] }],
  ["/api/tree", { repos: "all of them", sources: [] }],
  ["/api/rescan", SCAN],
  ["/api/runs", BY_REPO],
  ["/api/runs/", BY_REPO],
  ["/api/flows", BY_REPO],
  ["/api/jobs", BY_REPO],
  ["/api/terms", BY_REPO],
  ["/api/tasks", BY_REPO],
  ["/api/fleets", FLEETS],
  ["/api/helpers", [{ name: "mac", platform: "darwin", openers: [] }]],
  ["/api/terms/kept", KEPT],
  ["/api/terms/kept", { keeping: false }],
  ["/api/trees", TREES],
  ["/api/trees", { root: "/t" }],
  ["/api/devices", DEVICES],
  ["/api/people", PEOPLE],
  ["/api/people", { ...PEOPLE, invites: [{ person: "p-emmaemma" }], extra: 1 }],
  ["/api/people", { people: [], teams: "x" }],
  ["/api/people/activity", { lines: LINES }],
  ["/api/people/activity", { lines: "x" }],
  // no cut: nothing passes whole
  ["/api/events", BY_REPO],
  ["/api/landing", { queue: [1] }],
  ["/api/agents", { profiles: [] }],
];

// every route with a cut also answers these, none of them its shape
const WRONG: readonly unknown[] = [null, "x", 7, true, [], {}];

function answerRows(): (readonly [string, unknown])[] {
  // the filed routes whose answer is cut; the event stream is one, cut frame
  // by frame, so it has no answer of a right shape
  const cut = [...new Set(SCOPED_ROUTES.map(pathOf))].filter(hasCut);
  const bare = cut.filter((p) => p !== "/api/events" && !ANSWERS.some(([path]) => path === p));
  if (bare.length > 0) throw new Error(`ANSWERS in scripts/scope-fixture.ts has no sample for a route the wall cuts: ${bare.join(", ")}`);
  return [...ANSWERS, ...cut.flatMap((p) => WRONG.map((v): readonly [string, unknown] => [p, v]))];
}

/* ---------- the event stream ---------- */

// frames for the events the wall cuts or passes. An event with none here is
// tried bare and with FULL, and must come back closed either way.
const FRAMES: Readonly<Record<string, readonly unknown[]>> = {
  repo: REPOS.map((r) => ({ type: "repo", repo: r })),
  scan: [{ type: "scan", result: SCAN }, { type: "scan", result: { root: "/srv", repos: [], sources: [] } }],
  run: [{ type: "run", run: { id: "r1", repoId: "site", state: "running" } }, { type: "run", run: { id: "r2", repoId: "tool" } }],
  "run-gone": [{ type: "run-gone", id: "r2" }],
  flow: [{ type: "flow", flow: { id: "w1", repoId: "app" } }, { type: "flow", flow: { id: "w2", repoId: "tool" } }],
  "flow-gone": [{ type: "flow-gone", id: "w2" }],
  fleet: [
    { type: "fleet", fleet: { id: "f1", repos: [{ repoId: "app" }, { repoId: "site" }] } },
    { type: "fleet", fleet: { id: "f2", repos: [{ repoId: "app" }, { repoId: "tool" }] } },
    { type: "fleet", fleet: { id: "f3", repos: [] } },
  ],
  "fleet-gone": [{ type: "fleet-gone", id: "f2" }],
  job: [{ type: "job", job: { id: "j1", repoId: "app", kind: "build" } }, { type: "job", job: { id: "j2", repoId: "tool" } }],
  "job-gone": [{ type: "job-gone", id: "j2" }],
  terms: [{ type: "terms", terms: [{ id: "a", repoId: "tool" }, { id: "b", repoId: "app", label: "dev" }] }, { type: "terms", terms: [] }],
  kept: [{ type: "kept", kept: [{ id: "a", repoId: "tool" }, { id: "b", repoId: "site" }] }, { type: "kept", kept: [{ id: "a", repoId: "tool" }] }],
  tasks: [{ type: "tasks", repoId: "app", tasks: [{ id: "t1", name: "dev" }], trees: [] }, { type: "tasks", repoId: "tool", tasks: [] }],
  trees: [{ type: "trees", trees: TREES }],
  people: [{ type: "people", ...PEOPLE }, { type: "people", people: [], teams: [LAB] }],
  devices: [{ type: "devices", devices: [{ id: "d1" }, { id: "d2", person: "p-averyave" }, { id: "d3", person: "p-emmaemma" }] }],
};

// what a closed event could carry that is the scoped person's own: none of
// it opens the event
const FULL = {
  id: "r1",
  repoId: "app",
  person: HELD.person,
  repo: REPOS[0],
  run: { id: "r1", repoId: "app" },
  flow: { id: "w1", repoId: "app" },
  job: { id: "j1", repoId: "app" },
  fleet: { id: "f1", repos: [{ repoId: "app" }] },
  result: SCAN,
  terms: [{ id: "b", repoId: "app" }],
  kept: [{ id: "b", repoId: "app" }],
  trees: TREES,
  devices: [{ id: "d2", person: HELD.person }],
  people: [],
  teams: [],
};

/** Every event the union in types.ts names, in its order. */
function eventTypes(): string[] {
  const text = readFileSync(TYPES, "utf8");
  const start = text.indexOf("export type ServerEvent =");
  const end = start < 0 ? -1 : text.indexOf("\nexport ", start + 1);
  const types = start < 0 || end < 0 ? [] : [...text.slice(start, end).matchAll(/^\s*\|\s*\(?\{\s*type:\s*"([^"]+)"/gm)].flatMap((m) => (m[1] === undefined ? [] : [m[1]]));
  if (types.length < 40) throw new Error(`found ${types.length} events in ServerEvent (src/core/types.ts); the union is no longer written the way this script reads it`);
  return types;
}

// A stand-in frame is JSON holding only what the cut reads, the way the
// backend's own frames reach the Rust cut untyped. scopeEvent takes the typed
// union, which a stand-in is not a whole member of, so this cast says so in
// one place, as the page's stream does for a frame it has parsed.
const frame = (f: unknown): ServerEvent => f as ServerEvent;

function heard(f: unknown): ServerEvent | null {
  try {
    return scopeEvent(frame(f), view);
  } catch (err) {
    throw new Error(`the wall could not cut this frame; give FRAMES in scripts/scope-fixture.ts one for its event: ${JSON.stringify(f)}`, { cause: err });
  }
}

function eventRows(): [unknown, unknown][] {
  const types = eventTypes();
  const gone = Object.keys(FRAMES).filter((t) => !types.includes(t));
  if (gone.length > 0) throw new Error(`FRAMES in scripts/scope-fixture.ts has frames for events ServerEvent no longer names: ${gone.join(", ")}`);
  const frames: unknown[] = [];
  for (const type of types) frames.push(...(FRAMES[type] ?? [{ type }, { ...FULL, type }]));
  // and frames of no event canopy sends
  frames.push({ ...FULL, type: "no-such-event" }, { ...FULL, type: 7 }, {});
  return frames.map((f) => [f, heard(f)]);
}

/* ---------- the file ---------- */

/** a list with one row to a line, so a change reads as its rows in a diff */
const rows = (list: readonly unknown[]): string => (list.length === 0 ? "[]" : `[\n${list.map((r) => JSON.stringify(r)).join(",\n")}\n]`);

function build(): { text: string; count: number } {
  const paths = tablePaths();
  const table = paths.map((p) => [p, METHODS.map((m) => cell(scopeRule(m, p)))]);
  const answers = answerRows();
  const events = eventRows();
  const parts: [string, string][] = [
    ["methods", JSON.stringify(METHODS)],
    ["table", rows(table)],
    ["cuts", JSON.stringify(paths.filter(hasCut))],
    ["routes", rows([...SCOPED_ROUTES].sort())],
    ["repoReads", JSON.stringify(SCOPED_REPO_READS)],
    ["repoWrites", JSON.stringify(SCOPED_REPO_WRITES)],
    ["laneClosed", JSON.stringify(SCOPE_LANE_CLOSED)],
    ["closed", JSON.stringify(SCOPE_CLOSED)],
    ["outside", JSON.stringify(SCOPE_OUTSIDE)],
    ["refusals", rows(REFUSAL_CASES.map(([m, p, body]) => [m, p, body, scopeBodyRefusal(m, p, body)]))],
    ["teams", JSON.stringify(TEAMS)],
    ["scopes", rows(SCOPE_CASES.map(([role, teams]) => [role, teams, scopeOf({ teams: [...TEAMS] }, { role, teams })]))],
    ["inScope", rows(FOLDER_CASES.map(([folders, path]) => [folders, path, inScope(folders, path)]))],
    ["view", JSON.stringify(HELD)],
    ["answers", rows(answers.map(([p, v]) => [p, v, scopeAnswer(p, v, view)]))],
    ["events", rows(events)],
  ];
  const text = `{\n${parts.map(([k, v]) => `${JSON.stringify(k)}: ${v}`).join(",\n")}\n}\n`;
  return { text, count: table.length + answers.length + events.length };
}

/** The exact text scope.json must hold for the wall as it is now. */
export function scopeFixture(): string {
  return build().text;
}

if (import.meta.main) {
  const { text, count } = build();
  if (process.argv.includes("--check")) {
    if (readFileSync(SCOPE_FIXTURE, "utf8") === text) {
      console.log("scope.json is current");
    } else {
      console.log("scope.json is stale: run `bun run scope-fixture`");
      process.exit(1);
    }
  } else {
    writeFileSync(SCOPE_FIXTURE, text);
    console.log(`wrote scope.json, ${count} rows`);
  }
}
