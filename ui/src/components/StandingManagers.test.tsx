/**
 * The standing managers in the manager's overview (FR-089), drawn from the
 * store: the quiet line with none, a row each with its facts and actions,
 * a manager on a backend that is not home, the section's absence where no
 * backend can hold one, and the form's save held until it can go.
 */
import { afterEach, describe, expect, test } from "bun:test";
import type { ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { StandingManager } from "../../../src/core/standing";
import type { About, Repo } from "../../../src/core/types";
import type { BackendState } from "../backends";
import { registry, setRegistry } from "../registry";
import { connOf, useStore, type Conn } from "../store";
import { ManagerForm, StandingManagers } from "./StandingManagers";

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

afterEach(() => {
  Reflect.deleteProperty(globalThis, "location");
  setRegistry(pristineRegistry.home, [...pristineRegistry.names]);
  useStore.setState({ home: pristine.home, backendOrder: pristine.backendOrder, conns: pristine.conns, repos: pristine.repos, managers: pristine.managers, managersRead: pristine.managersRead });
});

const ABOUT: About = { version: "0", commit: null, committedAt: null, dirty: false, startedAt: 0, bun: "", platform: "", arch: "", hostname: "", root: "", homepage: null, coordinator: true };

const conn = (name: string, state: BackendState, coordinator: boolean): Conn => ({ ...connOf(pristine, "none"), name, status: { state }, about: coordinator ? ABOUT : null });

/** home ("mac") with no coordinator, and the mini, which runs one */
function backends(miniRuns = true): void {
  setRegistry("mac", ["mac", "mini"]);
  useStore.setState({ home: "mac", backendOrder: ["mac", "mini"], conns: { mac: conn("mac", "online", false), mini: conn("mini", "online", miniRuns) } });
  Object.assign(globalThis, { location: { search: "?view=manager", pathname: "/" } });
}

const repo = (id: string, name: string): Repo => ({ id, name, path: `/r/${name}`, group: "", source: "", status: null });

const manager = (id: string, name: string, over: Partial<StandingManager> = {}): StandingManager => ({
  id,
  name,
  repos: [],
  createdAt: 1,
  updatedAt: 1,
  memory: { chars: 0, lines: 0, version: 0, updatedAt: null },
  proposed: [],
  goals: [],
  ...over,
});

/** every small button and link in the markup, in order, a star on a strong one and a dash on a disabled one */
const controls = (html: string): string[] =>
  [...html.matchAll(/<(?:button|a)[^>]*class="mini( strong)?[^"]*"([^>]*)>([^<]*)<\/(?:button|a)>/g)].map((m) => `${m[1] ? "*" : ""}${/ disabled=""/.test(m[2] ?? "") ? "-" : ""}${(m[3] ?? "").trim()}`);

describe("the standing managers section", () => {
  test("with none yet, one quiet line and add a manager", () => {
    backends();
    useStore.setState({ managers: { mini: [] } });
    const html = renderCurrent(<StandingManagers />);
    expect(html).toContain('aria-label="standing managers"');
    expect(html).toContain("No standing managers yet. One stays with a set of repos across goals and keeps a memory you can edit.");
    expect(controls(html)).toEqual(["add a manager"]);
  });

  test("no section where no backend runs a coordinator, or where the backend never said (a page its teams hold)", () => {
    backends(false);
    useStore.setState({ managers: { mini: [] } });
    expect(renderCurrent(<StandingManagers />)).toBe("");
    backends(true);
    useStore.setState({ managers: {} });
    expect(renderCurrent(<StandingManagers />)).toBe("");
  });

  test("two managers on the mini: one with a goal going links to it, one with lines waiting shows them", () => {
    backends();
    const now = Date.now();
    useStore.setState({
      repos: [repo("mini|dev-tools/canopy", "canopy"), repo("mini|dev-tools/tailchan", "tailchan")],
      managers: {
        mini: [
          manager("mini|m-a", "canopy", {
            repos: ["mini|dev-tools/canopy", "mini|dev-tools/tailchan"],
            memory: { chars: 300, lines: 12, version: 4, updatedAt: now },
            goals: [
              { run: "mini|k", goal: "fix the scan", startedAt: now - 60_000 },
              { run: "mini|j", goal: "first goal", startedAt: now - 3 * 86_400_000, endedAt: now - 2 * 86_400_000, cards: { done: 4, failed: 1 } },
            ],
          }),
          manager("mini|m-b", "tailchan", {
            repos: ["mini|dev-tools/tailchan"],
            proposed: [
              { id: "p1", text: "Eric wants PRs under 400 lines", at: now, run: "mini|j" },
              { id: "p2", text: "the broker runs on the mini", at: now, run: "mini|j" },
            ],
            goals: [{ run: "mini|j", goal: "first goal", startedAt: now - 2 * 86_400_000, endedAt: now - 86_400_000 }],
          }),
        ],
      },
    });
    const html = renderCurrent(<StandingManagers />);
    const [first = "", second = ""] = html.split('<li class="mgr-st-row">').slice(1);
    expect(first).toContain(">canopy</span>");
    expect(first).toContain("canopy, tailchan");
    expect(first).toContain("2 goals, last 1 minute ago");
    expect(first).toContain("12 lines remembered");
    expect(first).toContain("on mini");
    expect(first).not.toContain("mgr-st-proposed");
    expect(first).toContain('href="/?view=manager&amp;run=mini%7Ck"');
    // a goal going holds new goal: one at a time
    expect(controls(first)).toEqual(["*goal going", "status", "memory", "-new goal", "earlier goals", "edit", "remove"]);
    expect(second).toContain("1 goal, last 2 days ago");
    expect(second).toContain("nothing remembered");
    expect(second).toContain('class="mgr-chip mgr-st-proposed"');
    expect(second).toContain("2 proposed");
    expect(controls(second)).toEqual(["status", "memory", "new goal", "earlier goals", "edit", "remove"]);
    expect(html).toContain('<span class="mgr-count">2</span>');
  });

  test("a manager whose backend went away is listed with no edit, and none can be added", () => {
    backends();
    useStore.setState({ conns: { ...useStore.getState().conns, mini: conn("mini", "offline", true) }, managers: { mini: [manager("mini|m-a", "canopy")] } });
    const html = renderCurrent(<StandingManagers />);
    expect(html).toContain(">canopy</span>");
    expect(controls(html)).toEqual(["status", "memory", "new goal", "earlier goals", "remove"]);
  });
});

describe("the form", () => {
  const repos = (n: number): Repo[] => Array.from({ length: n }, (_, i) => repo(`mini|r${i}`, `repo ${i}`));

  test("add: save is held with no name and no repo, the backend's repos are a checklist, and more than twelve take a filter", () => {
    backends();
    useStore.setState({ repos: [...repos(3), repo("mac|elsewhere", "elsewhere")], managers: { mini: [] } });
    const html = renderCurrent(<ManagerForm backends={["mini"]} onDone={() => {}} />);
    expect(html).toMatch(/<button type="button" class="mini strong" disabled=""[^>]*>add<\/button>/);
    expect(html).toContain("repos on mini");
    expect(html).toContain("0 of at most 20");
    expect([...html.matchAll(/type="checkbox"/g)].length).toBe(3);
    expect(html).not.toContain("elsewhere");
    expect(html).not.toContain('aria-label="Filter the repos"');
    useStore.setState({ repos: repos(13) });
    expect(renderCurrent(<ManagerForm backends={["mini"]} onDone={() => {}} />)).toContain('aria-label="Filter the repos"');
  });

  test("add on two backends asks which; edit starts from the manager and can save", () => {
    backends();
    useStore.setState({ conns: { ...useStore.getState().conns, mac: conn("mac", "online", true) }, repos: repos(2) });
    expect(renderCurrent(<ManagerForm backends={["mac", "mini"]} onDone={() => {}} />)).toContain('aria-label="The backend it stays on"');
    const m = manager("mini|m-a", "canopy", { repos: ["mini|r0"] });
    useStore.setState({ managers: { mini: [m] } });
    const html = renderCurrent(<ManagerForm manager={m} backends={["mini"]} onDone={() => {}} />);
    expect(html).toContain('value="canopy"');
    expect(html).not.toContain('aria-label="The backend it stays on"');
    expect(html).toContain("1 of at most 20");
    expect(html).toMatch(/<button type="button" class="mini strong"[^>]*>save<\/button>/);
    expect(html).not.toMatch(/class="mini strong" disabled=""/);
  });

  test("a name another manager on the backend has says so under the field", () => {
    backends();
    const m = manager("mini|m-a", "canopy", { repos: ["mini|r0"] });
    const other = manager("mini|m-b", "Tailchan", { repos: ["mini|r0"] });
    useStore.setState({ repos: repos(1), managers: { mini: [m, other] } });
    const html = renderCurrent(<ManagerForm manager={{ ...m, name: "tailchan" }} backends={["mini"]} onDone={() => {}} />);
    expect(html).toContain("another standing manager has that name");
    expect(html).toMatch(/class="mini strong" disabled=""/);
  });
});
