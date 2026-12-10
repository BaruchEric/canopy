/**
 * The manager's top view as drawn from the store: what waits on Eric with
 * its controls in place, the goal picker for a run the page does not hold,
 * and the phone's order. Rendered from the real component with the store
 * seeded the way GateButtons.test.tsx seeds it.
 */
import { afterEach, describe, expect, test } from "bun:test";
import type { ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { RunGroup } from "../../../src/core/group";
import type { StandingManager } from "../../../src/core/standing";
import type { About, CoordTask, Flow, LandEntry, LandingRun, Repo, Run, RunBranch, RunReview, Sprout } from "../../../src/core/types";
import { NO_ROUTES } from "../agents";
import type { BackendState } from "../backends";
import { registry, setRegistry } from "../registry";
import { connOf, useStore, type Conn } from "../store";
import { arcPath, ManagerView } from "./ManagerView";
import { RunPane } from "./RunSheet";

const pristine = useStore.getState();
const pristineRegistry = registry();

/** renders with the store as the test set it: a server render reads the initial state */
function renderCurrent(node: ReactNode): string {
  const initial = useStore.getInitialState();
  const before = { ...initial };
  Object.assign(initial, useStore.getState());
  try {
    return renderToStaticMarkup(node);
  } finally {
    Object.assign(initial, before);
  }
}

// Bun has neither matchMedia nor location; each test that stubs them takes
// them away again, so no later file sees a stub.
const hadMatchMedia = "matchMedia" in globalThis;
const realMatchMedia = globalThis.matchMedia;
afterEach(() => {
  if (hadMatchMedia) globalThis.matchMedia = realMatchMedia;
  else Reflect.deleteProperty(globalThis, "matchMedia");
  Reflect.deleteProperty(globalThis, "location");
  useStore.setState({ runs: pristine.runs, flows: pristine.flows, landing: pristine.landing, prs: pristine.prs, repos: pristine.repos, kit: pristine.kit, sprouts: pristine.sprouts, sproutsReady: pristine.sproutsReady, stages: pristine.stages });
  setRegistry(pristineRegistry.home, [...pristineRegistry.names]);
  useStore.setState({ home: pristine.home, backendOrder: pristine.backendOrder, loaded: pristine.loaded, conns: pristine.conns, agents: pristine.agents, authByBackend: pristine.authByBackend });
  useStore.setState({ managers: pristine.managers, managersRead: pristine.managersRead });
});

const conn = (name: string, state: BackendState): Conn => ({ ...connOf(pristine, "none"), name, status: { state } });

/** The page's backends: home ("mac") loaded and online, and the mini as
 *  given (its state, and whether its runs have come in), or hidden. */
function backends(mini: { state: BackendState; loaded: boolean } | "hidden" | null): void {
  const shown = mini !== null && mini !== "hidden";
  setRegistry("mac", mini === null ? ["mac"] : ["mac", "mini"]);
  useStore.setState({
    home: "mac",
    backendOrder: shown ? ["mac", "mini"] : ["mac"],
    loaded: true,
    conns: { mac: conn("mac", "online"), ...(shown ? { mini: conn("mini", mini.state) } : {}) },
    agents: { mac: NO_ROUTES, ...(shown && mini.loaded ? { mini: NO_ROUTES } : {}) },
  });
}

/** useMedia reads matchMedia as it first renders, so this decides the layout. */
function screen(phone: boolean): void {
  globalThis.matchMedia = ((query: string) => ({
    matches: phone,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof globalThis.matchMedia;
}

/** the page's address, which the view reads its run from */
const at = (search: string): void => void Object.assign(globalThis, { location: { search, pathname: "/" } });

/** every small button in the markup, in order, a star on the strong one */
const buttons = (html: string): string[] =>
  [...html.matchAll(/<button[^>]*class="mini( strong)?"[^>]*>([^<]*)<\/button>/g)].map((m) => `${m[1] ? "*" : ""}${(m[2] ?? "").trim()}`);

/** the markup of the section with that label, empty when there is none */
function section(html: string, label: string): string {
  const start = html.indexOf(`aria-label="${label}"`);
  if (start < 0) return "";
  return html.slice(start, html.indexOf("</section>", start));
}

const br = (id: string, over: Partial<RunBranch> = {}): RunBranch => ({ name: `run/x-${id}`, target: "main", base: "b0", dir: `/w/${id}`, state: "ready", origin: `b-${id}`, ...over });

const run = (id: string, over: Partial<Run> = {}): Run => ({
  id,
  repoId: "canopy",
  action: "ask",
  verb: "Ask",
  progress: "working",
  expectsChange: true,
  chat: false,
  harness: "claude",
  note: "n",
  status: "done",
  startedAt: 1,
  steps: [],
  prompt: null,
  branch: br(id),
  ...over,
});

const card = (id: string, state: CoordTask["state"], over: Partial<CoordTask> = {}): CoordTask => ({ id, title: `card ${id}`, repo: "canopy", note: `the note for ${id}`, action: "ask", state, ...over });

const GOAL = "Buzz my phone once per waiting run";

const coord = (tasks: CoordTask[], over: Partial<Run> = {}): Run =>
  run("k", {
    action: "coordinate",
    verb: "Coordinate",
    chat: true,
    status: "idle",
    branch: undefined,
    note: "the goal as noted",
    startedAt: 100,
    steps: [{ id: "s1", at: 100, kind: "user", text: GOAL }],
    tasks,
    ...over,
  });

/** a flow parked at its last step's gate */
const gated: Flow = {
  id: "f1",
  repoId: "canopy",
  workflow: "ship",
  verb: "ship",
  note: "n",
  status: "gated",
  steps: [
    { name: "Build", status: "passed", runId: "r1" },
    { name: "Review", status: "gated", reason: "the reviewer wants a look", runId: "r2" },
  ],
  current: 1,
  startedAt: 5,
  branch: br("f1", { state: "working" }),
};

const flowCard = card("t1", "running", { flow: "f1", branch: "b-f1", workflow: "ship" });

const rec = (id: string, over: Partial<LandingRun> = {}): LandingRun => ({
  id,
  runId: id.replace(/^b-/, ""),
  repoId: "canopy",
  repoPath: "/r/canopy",
  branch: `run/x-${id}`,
  target: "main",
  base: "b0",
  dir: `/w/${id}`,
  note: "n",
  verb: "Ask",
  harness: "claude",
  state: "ready",
  startedAt: 1,
  ...over,
});

const entry = (id: string, state: LandEntry["state"], over: Partial<LandEntry> = {}): LandEntry => ({
  id,
  repoId: "canopy",
  repoPath: "/r/canopy",
  branch: `run/x-${id}`,
  target: "main",
  dir: `/w/${id}`,
  note: "n",
  state,
  tries: 0,
  queuedAt: 1,
  updatedAt: 60,
  ...over,
});

const review = (verdict: RunReview["verdict"]): RunReview => ({ verdict, files: [], base: "b0", head: "h1", at: 40 });

/** a card whose child run c2 settled on branch b-c2, with what the queue holds of it */
function settled(landing: { runs?: LandingRun[]; entries?: LandEntry[] }): void {
  useStore.setState({
    runs: { k: coord([card("t2", "done", { run: "c2", branch: "b-c2", outcome: "ready" })]), c2: run("c2") },
    landing: { "": { runs: landing.runs ?? [], entries: landing.entries ?? [], orphans: [] } },
  });
}

describe("needs you", () => {
  test("a card's flow parked at a gate shows the gate's buttons in needs you", () => {
    screen(false);
    at("?view=manager&run=k");
    useStore.setState({ runs: { k: coord([flowCard]) }, flows: { f1: gated } });
    const needs = section(renderCurrent(<ManagerView />), "needs you");
    expect(needs).toContain("the reviewer wants a look");
    expect(buttons(needs)).toEqual(["*accept and finish", "retry this step", "stop here"]);
    // a gate as first drawn takes an answer; only a choice on its way or a
    // gate that just moved draws them off (GateButtons.test.tsx)
    expect(needs).toContain('<div class="mgr-need-acts">');
    expect(needs).not.toContain("disabled");
    // a manual step waiting for its go: its start is the gate's own button
    const manual: Flow = { ...gated, steps: [{ name: "Build", status: "passed", runId: "r1" }, { name: "Deploy", status: "held", reason: "Deploy waits for your go" }] };
    useStore.setState({ flows: { f1: manual } });
    expect(buttons(section(renderCurrent(<ManagerView />), "needs you"))).toEqual(["*start Deploy", "retry this step", "stop here"]);
  });

  test("a ready branch whose verdict wants Eric offers land and send back; one that needs approval opens the approve sheet's look", () => {
    screen(false);
    at("?view=manager&run=k");
    settled({ runs: [rec("b-c2", { review: review("land") })] });
    expect(buttons(section(renderCurrent(<ManagerView />), "needs you"))).toEqual(["*land", "send back"]);
    settled({ runs: [rec("b-c2", { review: review("approve") })] });
    expect(buttons(section(renderCurrent(<ManagerView />), "needs you"))).toEqual(["*look and land", "send back"]);
  });

  test("a branch sent back offers fix it, and one waiting on the judge offers land anyway", () => {
    screen(false);
    at("?view=manager&run=k");
    settled({ runs: [rec("b-c2")], entries: [entry("b-c2", "conflict", { reason: "main moved under it" })] });
    expect(buttons(section(renderCurrent(<ManagerView />), "needs you"))).toEqual(["*fix it"]);
    settled({ runs: [rec("b-c2")], entries: [entry("b-c2", "judge", { reason: "a scenario needs a judge" })] });
    expect(buttons(section(renderCurrent(<ManagerView />), "needs you"))).toEqual(["*land anyway"]);
  });

  test("a best-of card whose group needs a pick offers open the group, and its lane opens it too", () => {
    screen(false);
    at("?view=manager&run=k");
    const group: RunGroup = {
      id: "g1",
      repoId: "canopy",
      repoPath: "/r/canopy",
      action: "ask",
      note: "n",
      expectedMembers: 2,
      members: [
        { run: "m1", origin: "b-m1", profile: null },
        { run: "m2", origin: "b-m2", profile: null },
      ],
      state: "needs-you",
      reason: "the reviewers disagree",
      autoLand: false,
      startedAt: 1,
    };
    useStore.setState({
      runs: { k: coord([card("t1", "failed", { outcome: "needs you", times: 2, group: "g1" })]) },
      landing: { "": { runs: [], entries: [], orphans: [], groups: [group] } },
    });
    const html = renderCurrent(<ManagerView />);
    const needs = section(html, "needs you");
    expect(needs).toContain("Best of 2 waits for your pick");
    expect(buttons(needs)).toEqual(["*open the group"]);
    expect(buttons(section(html, "workers"))).toEqual(["say", "open group"]);
  });

  test("proposed cards wait for start these; with nothing waiting, it says so", () => {
    screen(false);
    at("?view=manager&run=k");
    useStore.setState({ runs: { k: coord([card("t1", "proposed")]) } });
    expect(buttons(section(renderCurrent(<ManagerView />), "needs you"))).toEqual(["*start these"]);
    useStore.setState({ runs: { k: coord([card("t1", "done", { outcome: "landed" })]) } });
    expect(section(renderCurrent(<ManagerView />), "needs you")).toContain("Nothing waits on you.");
  });
});

describe("which goal", () => {
  test("a run the store does not hold says the goal ended and lists the live goals", () => {
    screen(false);
    at("?view=manager&run=mini%7Cgone");
    backends({ state: "online", loaded: true });
    useStore.setState({ runs: { k: coord([]) } });
    const html = renderCurrent(<ManagerView />);
    expect(html).toContain("This goal has ended");
    expect(html).toContain(GOAL);
    expect(html).toContain('href="/?view=manager&amp;run=k"');
  });

  test("no run and one live coordinator opens that goal; none live asks to pick", () => {
    screen(false);
    at("?view=manager");
    backends(null);
    useStore.setState({ runs: { k: coord([flowCard]) }, flows: { f1: gated } });
    const html = renderCurrent(<ManagerView />);
    expect(html).toContain(`>${GOAL}</h1>`);
    expect(html).toContain('aria-label="needs you"');
    useStore.setState({ runs: { k: coord([], { status: "done" }) } });
    const none = renderCurrent(<ManagerView />);
    expect(none).toContain("Goals and projects");
    expect(none).toContain("No coordinator is running.");
  });

  test("a goal on a backend still sending its runs is not called ended", () => {
    screen(false);
    at("?view=manager&run=mini%7Cx");
    useStore.setState({ runs: { k: coord([]) } });
    // connecting, and online at its first answer with the runs still on their way
    for (const state of ["connecting", "online"] as const) {
      backends({ state, loaded: false });
      const html = renderCurrent(<ManagerView />);
      expect(html).not.toContain("This goal has ended");
      expect(html).toContain("Waiting for mini");
      expect(html).toContain("This goal is on mini, which is still sending its runs.");
      expect(html).toContain('href="/?view=manager&amp;run=k"');
    }
  });

  test("a goal on a backend that is offline, asks for a sign-in or is hidden says so", () => {
    screen(false);
    at("?view=manager&run=mini%7Cx");
    useStore.setState({ runs: { k: coord([]) } });
    backends({ state: "offline", loaded: false });
    const offline = renderCurrent(<ManagerView />);
    expect(offline).not.toContain("This goal has ended");
    expect(offline).toContain("This goal is on mini, which is not answering; its page waits for it.");
    // once loaded, a backend that drops still holds the page rather than ending the goal
    backends({ state: "offline", loaded: true });
    expect(renderCurrent(<ManagerView />)).toContain("which is not answering");
    backends({ state: "signin", loaded: false });
    expect(renderCurrent(<ManagerView />)).toContain("This goal is on mini, which asks you to sign in; its page waits for that.");
    backends({ state: "permission", loaded: false });
    expect(renderCurrent(<ManagerView />)).toContain("This goal is on mini, which this browser cannot reach until you allow local network access.");
    backends("hidden");
    const hidden = renderCurrent(<ManagerView />);
    expect(hidden).not.toContain("This goal has ended");
    expect(hidden).toContain("This goal is on mini, which this page hides.");
  });

  test("no coordinator is running only once every backend has loaded or is known offline", () => {
    screen(false);
    at("?view=manager");
    useStore.setState({ runs: {} });
    backends({ state: "connecting", loaded: false });
    const loading = renderCurrent(<ManagerView />);
    expect(loading).not.toContain("No coordinator is running.");
    expect(loading).toContain("Looking for goals on mini…");
    backends({ state: "offline", loaded: false });
    const away = renderCurrent(<ManagerView />);
    expect(away).toContain("No coordinator is running.");
    expect(away).toContain("Goals on mini are not listed until this page reaches it.");
    backends({ state: "online", loaded: true });
    const all = renderCurrent(<ManagerView />);
    expect(all).toContain("No coordinator is running.");
    expect(all).not.toContain("not listed");
    // a backend that drops after loading still lists the goals it last sent
    // (two goals, so the picker stays rather than opening the only one)
    backends({ state: "offline", loaded: true });
    useStore.setState({ runs: { k: coord([]), "mini|k2": { ...coord([]), id: "mini|k2" } } });
    const dropped = renderCurrent(<ManagerView />);
    expect(dropped).toContain("Goals and projects");
    expect(dropped).toContain('href="/?view=manager&amp;run=mini%7Ck2"');
    expect(dropped).not.toContain("not listed");
  });

  test("the one goal going opens by itself only once every backend has loaded", () => {
    screen(false);
    at("?view=manager");
    useStore.setState({ runs: { k: coord([]) } });
    backends({ state: "connecting", loaded: false });
    const waiting = renderCurrent(<ManagerView />);
    expect(waiting).not.toContain(`>${GOAL}</h1>`);
    expect(waiting).toContain('href="/?view=manager&amp;run=k"');
    expect(waiting).toContain("Looking for goals on mini…");
    backends({ state: "online", loaded: true });
    expect(renderCurrent(<ManagerView />)).toContain(`>${GOAL}</h1>`);
  });

  test("an ended goal the page still holds shows its rows, with no hold, add or end", () => {
    screen(false);
    at("?view=manager&run=k");
    useStore.setState({ runs: { k: coord([flowCard], { status: "done" }) }, flows: { f1: gated } });
    const html = renderCurrent(<ManagerView />);
    expect(html).toContain("This goal has ended.");
    expect(html).toContain('aria-label="workers"');
    const head = buttons(html.slice(0, html.indexOf('aria-label="rings"')));
    expect(head).not.toContain("hold");
    expect(head).not.toContain("add a task");
    expect(head).not.toContain("end goal");
  });
});

const sprout = (over: Partial<Sprout> = {}): Sprout => ({
  id: "sp_000000000001",
  slug: "coins",
  title: "Coin counter",
  status: "building",
  repoId: "_incubator/coins",
  seedPath: "/root/_incubator/coins",
  prepared: true,
  inputs: [],
  clarified: true,
  reclarify: false,
  flows: [],
  spent: { runs: 0, workMs: 0 },
  createdAt: 1,
  updatedAt: 1,
  ...over,
});

describe("the overview: one new box, the goals and the projects", () => {
  test("one goal going and a project in the incubator keeps the overview, with the goal's row and the project's card", () => {
    screen(false);
    at("?view=manager");
    backends(null);
    useStore.setState({ runs: { k: coord([]) }, sprouts: { sp_000000000001: sprout() }, sproutsReady: true });
    const html = renderCurrent(<ManagerView />);
    expect(html).toContain(">Goals and projects</h1>");
    expect(html).not.toContain(`>${GOAL}</h1>`);
    expect(html).toContain('href="/?view=manager&amp;run=k"');
    const projects = section(html, "projects");
    expect(projects).toContain("Coin counter");
    expect(projects).toContain('class="sprout-card');
  });

  test("a project's link keeps the overview even with one goal and no project loaded yet", () => {
    screen(false);
    at("?view=manager&sprout=sp_000000000001");
    backends(null);
    useStore.setState({ runs: { k: coord([]) } });
    expect(renderCurrent(<ManagerView />)).toContain(">Goals and projects</h1>");
  });

  test("the box starts on a goal: the @ words, start goal, and no links or repo", () => {
    screen(false);
    at("?view=manager&new=1&kind=goal");
    backends(null);
    useStore.setState({ runs: {} });
    const box = section(renderCurrent(<ManagerView />), "new goal or project");
    expect(box).toContain('role="radio" aria-checked="true" title="Work across repos you have');
    expect(box).toContain('placeholder="what should get done? @ names a repo"');
    expect(box).toContain("start goal");
    expect(box).not.toContain('aria-label="Links"');
    expect(box).not.toContain("start project");
  });

  test("the box on a project: the idea, a recorder, links and a repo, and start project held until there is something to send", () => {
    screen(false);
    at("?view=manager&new=1&kind=project");
    backends(null);
    useStore.setState({ runs: {}, stages: { mac: { isolated: true, mode: "runner", waiting: null } } });
    const box = section(renderCurrent(<ManagerView />), "new goal or project");
    expect(box).toContain('role="radio" aria-checked="true" title="Something new');
    expect(box).toContain('placeholder="the idea, in as many words as you like"');
    expect(box).toContain('aria-label="Links"');
    expect(box).toContain('aria-label="A git repo to start from"');
    expect(box).toContain("runs on mac");
    expect(box).not.toContain("coordinate route");
    expect(box).toMatch(/<button type="button" class="mini strong" disabled="" title="⌘↩">start project<\/button>/);
  });

  test("a backend with stages off says why a project started there would never start", () => {
    screen(false);
    at("?view=manager&new=1&kind=project");
    backends(null);
    useStore.setState({ runs: {}, stages: { mac: { isolated: false, mode: "off", waiting: null } } });
    const box = section(renderCurrent(<ManagerView />), "new goal or project");
    expect(box).toContain("mac has nowhere to run a stage");
  });
});

describe("rings and lanes", () => {
  test("a ring per card after the manager's, one arc path each, in waves by after", () => {
    screen(false);
    at("?view=manager&run=k");
    useStore.setState({ runs: { k: coord([flowCard, card("t2", "queued", { after: ["t1"] })]) }, flows: { f1: gated } });
    const rings = section(renderCurrent(<ManagerView />), "rings");
    expect([...rings.matchAll(/class="mgr-ring /g)]).toHaveLength(3);
    // the manager's two cards, t1's two steps, t2's build and land
    expect([...rings.matchAll(/<path class="mgr-arc /g)]).toHaveLength(6);
    expect(rings.indexOf(">manager<")).toBeLessThan(rings.indexOf(">t1<"));
    expect(rings).toContain(">after t1<");
    expect(rings.indexOf(">after t1<")).toBeGreaterThan(rings.indexOf(">t1<"));
    expect(rings.indexOf(">after t1<")).toBeLessThan(rings.indexOf(">t2<"));
    // t1's step in hand, in its centre
    expect(rings).toContain(">2/2<");
  });

  test("an arc spans its share less a 4 degree gap, the long way round for one arc alone", () => {
    // a quarter from the top: 90 less 4 degrees, short way
    expect(arcPath(0, 4)).toMatch(/^M 50(\.00)? 8(\.00)? A 42 42 0 0 1 /);
    expect(arcPath(0, 1)).toContain(" A 42 42 0 1 1 ");
  });

  test("a proposed card on a live goal has equip and start now; a working one has stop and open run", () => {
    screen(false);
    at("?view=manager&run=k");
    useStore.setState({ runs: { k: coord([card("t1", "proposed"), card("t2", "running", { run: "c2", branch: "b-c2" })]), c2: run("c2", { status: "working", branch: br("c2", { state: "working" }) }) } });
    const workers = section(renderCurrent(<ManagerView />), "workers");
    const t1 = buttons(workers.slice(workers.indexOf('id="mgr-lane-t1"'), workers.indexOf('id="mgr-lane-t2"')));
    const t2 = buttons(workers.slice(workers.indexOf('id="mgr-lane-t2"')));
    expect(t1).toEqual(["say", "equip", "start now"]);
    expect(t2).toEqual(["say", "stop", "open run"]);
    expect(workers).toContain('<ol class="step-strip mgr-steps" aria-label="Steps">');
  });

  test("a project card's ring and lane name no model, skills or servers; a run card's still do", () => {
    screen(false);
    at("?view=manager&run=k");
    const project = card("t1", "running", { action: "project", repo: "~goal", title: "A shop", sprout: "sp_0123456789ab", outcome: "in the incubator: building" });
    useStore.setState({ runs: { k: coord([project, card("t2", "proposed")]) } });
    const html = renderCurrent(<ManagerView />);
    const rings = section(html, "rings");
    const t1Ring = rings.slice(rings.indexOf('aria-label="t1,'), rings.indexOf('aria-label="t2,'));
    const t2Ring = rings.slice(rings.indexOf('aria-label="t2,'));
    expect(t1Ring).not.toContain("mgr-ring-model");
    expect(t2Ring).toContain('<span class="mgr-ring-model">default model</span>');
    const workers = section(html, "workers");
    const t1Lane = workers.slice(workers.indexOf('id="mgr-lane-t1"'), workers.indexOf('id="mgr-lane-t2"'));
    const t2Lane = workers.slice(workers.indexOf('id="mgr-lane-t2"'));
    expect(t1Lane).not.toMatch(/class="mgr-chip[ "]/);
    expect(t1Lane).not.toContain("default model");
    expect(t1Lane).toContain("open project");
    expect(t2Lane).toContain('<span class="mgr-chip">0 skills</span>');
  });
});

describe("the layout", () => {
  test("wide, the rings come first, then needs you and the workers, then the chat", () => {
    screen(false);
    at("?view=manager&run=k");
    useStore.setState({ runs: { k: coord([flowCard]) }, flows: { f1: gated } });
    const html = renderCurrent(<ManagerView />);
    const order = ["rings", "needs you", "workers", "manager chat"].map((l) => html.indexOf(`aria-label="${l}"`));
    expect(order.every((i) => i > -1)).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
    expect(html).not.toContain('aria-label="Show"');
  });

  test("on a phone, needs you comes before the rings, and the workers and the chat take turns", () => {
    screen(true);
    at("?view=manager&run=k");
    useStore.setState({ runs: { k: coord([flowCard]) }, flows: { f1: gated } });
    const html = renderCurrent(<ManagerView />);
    const needs = html.indexOf('aria-label="needs you"');
    expect(needs).toBeGreaterThan(-1);
    expect(html.indexOf('aria-label="rings"')).toBeGreaterThan(needs);
    expect(html).toContain('<div class="mgr-switch" role="group" aria-label="Show"><button type="button" class="mini on" aria-pressed="true">workers</button><button type="button" class="mini" aria-pressed="false">chat</button></div>');
    expect(html).toMatch(/<aside class="mgr-chat[^"]*" id="mgr-chat" aria-label="manager chat" hidden="">/);
  });
});

describe("the chat's box", () => {
  const working = coord([], { status: "working" });
  test("aimed at a worker, it has no interrupt or stop & send, which would cut the manager's turn, and its placeholder names the worker", () => {
    const html = renderCurrent(<RunPane run={working} repo={undefined} onSend={async () => {}} hint="say to t1; it reads this at its next step" />);
    expect(html).toContain('placeholder="say to t1; it reads this at its next step"');
    expect(buttons(html)).toEqual(["*send"]);
    expect(html).not.toContain("is at work: steer it");
  });

  test("aimed at the manager, it steers the manager's turn as before", () => {
    const html = renderCurrent(<RunPane run={working} repo={undefined} />);
    expect(html).toContain("Claude Code is at work: steer it");
    expect(buttons(html)).toEqual(["interrupt", "*send"]);
  });
});

describe("standing managers (FR-089)", () => {
  const ABOUT: About = { version: "0", commit: null, committedAt: null, dirty: false, startedAt: 0, bun: "", platform: "", arch: "", hostname: "", root: "", homepage: null, coordinator: true };

  /** home ("mac") with no coordinator, and the mini, loaded, which runs one and has answered for its managers */
  function coordMini(managers: StandingManager[]): void {
    backends({ state: "online", loaded: true });
    const conns = useStore.getState().conns;
    const mini = conns["mini"];
    if (mini) useStore.setState({ conns: { ...conns, mini: { ...mini, about: ABOUT } } });
    useStore.setState({ managers: { mini: managers }, managersRead: { mini: true } });
  }

  const repo = (id: string, name: string): Repo => ({ id, name, path: `/r/${name}`, group: "", source: "", status: null });

  const manager = (over: Partial<StandingManager> = {}): StandingManager => ({
    id: "mini|m-a",
    name: "canopy",
    repos: ["mini|dev-tools/canopy", "mini|dev-tools/tailchan"],
    createdAt: 1,
    updatedAt: 1,
    memory: { chars: 0, lines: 0, version: 0, updatedAt: null },
    proposed: [],
    goals: [],
    ...over,
  });

  const miniGoal = (): Run => ({ ...coord([]), id: "mini|k" });

  test("the overview has the section between the new box and the goals; with no coordinator backend there is none", () => {
    screen(false);
    at("?view=manager");
    coordMini([]);
    useStore.setState({ runs: {} });
    const html = renderCurrent(<ManagerView />);
    const box = html.indexOf('aria-label="new goal or project"');
    const standing = html.indexOf('aria-label="standing managers"');
    expect(box).toBeGreaterThan(-1);
    expect(standing).toBeGreaterThan(box);
    expect(html.indexOf("No coordinator is running.")).toBeGreaterThan(standing);
    expect(section(html, "standing managers")).toContain("No standing managers yet.");
    backends(null);
    expect(renderCurrent(<ManagerView />)).not.toContain('aria-label="standing managers"');
  });

  test("the one goal going does not open by itself while a standing manager exists, or before every coordinator backend has said", () => {
    screen(false);
    at("?view=manager");
    coordMini([manager()]);
    useStore.setState({ runs: { "mini|k": miniGoal() } });
    expect(renderCurrent(<ManagerView />)).not.toContain(`>${GOAL}</h1>`);
    useStore.setState({ managers: { mini: [] }, managersRead: {} });
    expect(renderCurrent(<ManagerView />)).not.toContain(`>${GOAL}</h1>`);
    useStore.setState({ managersRead: { mini: true } });
    expect(renderCurrent(<ManagerView />)).toContain(`>${GOAL}</h1>`);
  });

  test("the new goal box from a manager's new goal picks it, says where it plans, and lists a manager with a goal going as off", () => {
    screen(false);
    at("?view=manager&new=1&kind=goal&for=mini%7Cm-a");
    coordMini([manager(), manager({ id: "mini|m-b", name: "tailchan", goals: [{ run: "mini|j", goal: "g", startedAt: 1 }] })]);
    useStore.setState({ runs: {}, repos: [repo("mini|dev-tools/canopy", "canopy"), repo("mini|dev-tools/tailchan", "tailchan")] });
    const box = section(renderCurrent(<ManagerView />), "new goal or project");
    expect(box).toContain('aria-label="The standing manager the goal runs under"');
    expect(box).toContain('<option value="">no standing manager</option>');
    expect(box).toContain('<option value="mini|m-a" selected="">canopy</option>');
    expect(box).toContain('<option value="mini|m-b" disabled="">tailchan · goal going</option>');
    expect(box).toContain("plans in: canopy, tailchan");
  });

  test("without a manager in the address the box picks none, and a backend with no managers shows no pick", () => {
    screen(false);
    at("?view=manager&new=1&kind=goal");
    coordMini([manager()]);
    useStore.setState({ runs: {} });
    const box = section(renderCurrent(<ManagerView />), "new goal or project");
    expect(box).toContain('<option value="" selected="">no standing manager</option>');
    expect(box).not.toContain("plans in");
    coordMini([]);
    expect(section(renderCurrent(<ManagerView />), "new goal or project")).not.toContain("no standing manager");
  });

  test("a goal under a standing manager names it in a chip, offers its memory, and lists each line it proposed in needs you", () => {
    screen(false);
    at("?view=manager&run=mini%7Ck");
    coordMini([
      manager({
        goals: [{ run: "mini|k", goal: GOAL, startedAt: 100 }],
        proposed: [{ id: "p3", text: "Eric wants PRs under 400 lines", at: 200, run: "mini|k" }],
      }),
    ]);
    useStore.setState({ runs: { "mini|k": miniGoal() } });
    const html = renderCurrent(<ManagerView />);
    expect(html).toContain(`>${GOAL}</h1>`);
    expect(html).toContain('<a class="mgr-chip mgr-st-chip" href="/?view=manager"');
    expect(html).toContain("standing manager canopy");
    expect(buttons(html.slice(0, html.indexOf('aria-label="rings"')))).toContain("memory");
    const needs = section(html, "needs you");
    expect(needs).toContain("wants to remember: Eric wants PRs under 400 lines");
    expect(buttons(needs)).toEqual(["*keep", "drop"]);
  });

  test("after the goal ends, the chip and memory stay, and a goal with no standing manager has neither", () => {
    screen(false);
    at("?view=manager&run=mini%7Ck");
    coordMini([manager({ goals: [{ run: "mini|k", goal: GOAL, startedAt: 100, endedAt: 200 }] })]);
    useStore.setState({ runs: { "mini|k": { ...miniGoal(), status: "done" } } });
    const ended = renderCurrent(<ManagerView />);
    expect(ended).toContain("This goal has ended.");
    expect(ended).toContain("standing manager canopy");
    const head = buttons(ended.slice(0, ended.indexOf('aria-label="rings"')));
    expect(head).toEqual(["memory"]);
    coordMini([]);
    const plain = renderCurrent(<ManagerView />);
    expect(plain).not.toContain("mgr-st-chip");
    expect(buttons(plain.slice(0, plain.indexOf('aria-label="rings"')))).not.toContain("memory");
  });
});
