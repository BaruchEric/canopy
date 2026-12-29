import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import {
  PANEL_TERM,
  agentFor,
  agentsOn,
  activeFilterCount,
  headingAgentsOn,
  canAnswer,
  archivedCount,
  attentionItems,
  cardOf,
  changed,
  closedIn,
  closedSectionsOf,
  connOf,
  favoriteCount,
  inboxItems,
  isFavorite,
  isHarness,
  keepNote,
  passNotes,
  isOnline,
  layoutOf,
  loadDock,
  loadLayout,
  multi,
  panelTermHeightFor,
  pruneByRepo,
  scopedRepos,
  sectionsFor,
  setClaimEvery,
  setRetryFirst,
  foldAllIn,
  toggleIn,
  unfoldAllIn,
  panelTabsOf,
  showSectionIn,
  unfoldIn,
  useStore,
  visibleCards,
  visibleRepos,
  arrangementOf,
  dockShapeOf,
  failedItems,
  turnItems,
  waitingCount,
  flowFor,
  activeFlowFor,
  harnessNoticeOf,
  screenLayoutOf,
  tokenChanged,
  wantsSignIn,
} from "./store";
import { applyQuery } from "./filters";
import { cellOf, columnOf, panelsOf, type DockLayout } from "./grid";
import { projectFront } from "./front";
import { api, onBackendSignal, setStreamWaits } from "./api";
import { setBase, setRegistry } from "./registry";
import type { BackendAuth } from "./callerToken";
import { hasOtherBackend, RETRY_FIRST } from "./backends";
import { WAITING_PANEL } from "./waiting";
import { popupPanel, runPanel } from "./itempanel";
import { agentPanel } from "./agentpanel";
import { CLI_PANEL } from "./cli";
import { itemTabId } from "./sectiontabs";
import { DEFAULT_CAPACITY, emptyCapacity } from "../../src/core/capacity";
import { needs } from "../../src/core/callers";
import type { PersonHere, Role } from "../../src/core/people";
import {
  DEFAULT_AGENT,
  type AdviceOffer,
  type AgentCard,
  type AgentSettings,
  type Ask,
  type CapacityInfo,
  type HistoryOverview,
  type RepoHistory,
  type LandingInfo,
  type KeptShell,
  type PeerSeen,
  type RangerInfo,
  type RememberedRule,
  type Repo,
  type Run,
  type RunStep,
  type ScanResult,
  type SourceState,
  type Sprout,
  type SweepInfo,
  type SweepLogEntry,
  type TaskInfo,
  type TermInfo,
  type WorktreesInfo,
} from "../../src/core/types";
import type { Collision } from "../../src/core/touch";

describe("closedSectionsOf", () => {
  test("a layout from before the launch and peers sections folds them", () => {
    expect(closedSectionsOf(["search", "history", "claude"], ["search", "history", "claude"])).toEqual([
      "search",
      "history",
      "claude",
      "launch",
      "peers",
      "spec",
      "preview",
      "map",
      "agents",
      "files",
      "health",
    ]);
  });
  test("a section the reader unfolded stays unfolded once the layout knows it", () => {
    const saved = ["search", "history", "claude"];
    expect(closedSectionsOf(saved, ["search", "history", "claude", "launch", "peers", "spec", "preview", "map", "agents", "files", "health"])).toBe(saved);
  });
  test("a stored fold is not doubled", () => {
    expect(closedSectionsOf(["launch"], [])).toEqual(["launch", "search", "history", "claude", "peers", "spec", "preview", "map", "agents", "files", "health"]);
  });
});

describe("per-repo folds", () => {
  test("a repo nobody has touched folds the defaults", () => {
    expect(sectionsFor({}, "a")).toEqual(["search", "history", "claude", "launch", "peers", "spec", "preview", "map", "agents", "files", "health"]);
    expect(closedIn({ closedSections: {} }, "a", "history")).toBe(true);
    expect(closedIn({ closedSections: {} }, "a", "changes")).toBe(false);
  });
  test("a toggle touches one repo and leaves the rest alone", () => {
    const one = toggleIn({}, "a", "history");
    expect(sectionsFor(one, "a")).toEqual(["search", "claude", "launch", "peers", "spec", "preview", "map", "agents", "files", "health"]);
    expect(sectionsFor(one, "b")).toEqual(["search", "history", "claude", "launch", "peers", "spec", "preview", "map", "agents", "files", "health"]);
    // the "waiting on you" panel starts with its unpushed and behind repos folded
    expect(sectionsFor({}, WAITING_PANEL)).toEqual(["unpushed", "behind"]);
    const two = toggleIn(one, "a", "changes");
    expect(closedIn({ closedSections: two }, "a", "changes")).toBe(true);
    expect(closedIn({ closedSections: two }, "b", "changes")).toBe(false);
  });
  test("unfolding hands back the same object when nothing is folded", () => {
    const closed = { a: ["search"] };
    expect(unfoldIn(closed, "a", "history")).toBe(closed);
    expect(sectionsFor(unfoldIn(closed, "a", "search"), "a")).toEqual([]);
    expect(sectionsFor(unfoldIn({}, "b", "launch"), "b")).toEqual(["search", "history", "claude", "peers", "spec", "preview", "map", "agents", "files", "health"]);
  });
  test("folding every section keeps the other folds and writes the entry out", () => {
    const keys = ["changes", "tasks", "search", "shell"];
    const all = foldAllIn({}, "a", keys);
    // the defaults stay folded, and the new keys join them once each
    expect(sectionsFor(all, "a")).toEqual(["search", "history", "claude", "launch", "peers", "spec", "preview", "map", "agents", "files", "health", "changes", "tasks", "shell"]);
    expect(all["b"]).toBeUndefined();
    expect(foldAllIn(all, "a", keys)).toBe(all);
    // an absent entry folded to exactly the defaults is still written out
    expect(foldAllIn({}, "c", ["search"])).toEqual({ c: ["search", "history", "claude", "launch", "peers", "spec", "preview", "map", "agents", "files", "health"] });
  });
  test("unfolding every section leaves an empty list, not a missing entry", () => {
    const keys = ["changes", "search", "history", "claude", "launch", "peers", "spec", "preview", "map", "agents", "files", "health", "tasks", "shell"];
    const none = unfoldAllIn({}, "a", keys);
    expect(none).toEqual({ a: [] });
    expect(closedIn({ closedSections: none }, "a", "search")).toBe(false);
    expect(unfoldAllIn(none, "a", keys)).toBe(none);
    // a key left out (hidden, or held by the bench) keeps its fold
    expect(sectionsFor(unfoldAllIn({ a: ["search", "preview"] }, "a", ["search"]), "a")).toEqual(["preview"]);
  });
});

describe("panel tabs", () => {
  test("a saved map keeps only strings by repo", () => {
    expect(panelTabsOf({ a: "history", b: 3, c: "" })).toEqual({ a: "history" });
    expect(panelTabsOf(null)).toEqual({});
    expect(panelTabsOf(["history"])).toEqual({});
  });
  test("showing a section unfolds it for the stack and picks it for the tabs", () => {
    const shown = showSectionIn({ closedSections: { a: ["history", "files"] }, panelTabs: { a: "files", b: "tasks" } }, "a", "history");
    expect(sectionsFor(shown.closedSections, "a")).toEqual(["files"]);
    expect(shown.panelTabs).toEqual({ a: "history", b: "tasks" });
  });
});

describe("waiting attention collisions", () => {
  const pristine = useStore.getState();
  afterEach(() => useStore.setState({ repos: pristine.repos, landing: pristine.landing, settings: pristine.settings, activeWs: pristine.activeWs, workspaces: pristine.workspaces }));
  test("a landing collision refreshes the waiting panel's cached attention detail", () => {
    const repo: Repo = {
      id: "app",
      name: "app",
      path: "/dev/app",
      group: "",
      source: "launch",
      status: { branch: "main", upstream: "origin/main", ahead: 0, behind: 0, files: [{ path: "x.ts", index: ".", worktree: "M", untracked: false, conflicted: false }], lastCommit: null, user: null },
    };
    const collision: Collision = { id: "run+checkout", repoId: "app", run: "run", name: "run/x-a", with: { kind: "checkout" }, paths: ["x.ts"], at: 1 };
    const info: LandingInfo = { runs: [], entries: [], orphans: [], collisions: [collision] };
    useStore.setState({ repos: [repo], landing: { home: info } });
    expect(attentionItems(useStore.getState())[0]?.detail).toBe("1 file · your uncommitted changes to x.ts overlap run/x-a; the landing will wait for them");
    useStore.setState({ landing: { home: { ...info, collisions: [] } } });
    expect(attentionItems(useStore.getState())[0]?.detail).toBe("1 file");
  });
});

describe("changed", () => {
  test("names only the fields whose value moved", () => {
    const arr = ["x"];
    expect(changed({ a: 1, b: arr, c: null }, { a: 1, b: arr, c: null })).toEqual({});
    expect(changed({ a: 2, b: ["x"], c: null }, { a: 1, b: arr, c: null })).toEqual({ a: 2, b: ["x"] });
  });
});

describe("pruneByRepo", () => {
  const repos = [{ id: "a" }, { id: "b" }] as Repo[];
  test("drops the entries whose repo left the scan", () => {
    expect(pruneByRepo({ a: 1, gone: 2 }, repos)).toEqual({ a: 1 });
  });
  test("is the same object when every entry still has a repo", () => {
    const map = { a: ["search"], b: [] };
    expect(pruneByRepo(map, repos)).toBe(map);
  });
});

describe("panelTermHeightFor", () => {
  test("a repo's own height, else the default", () => {
    expect(panelTermHeightFor({ panelTermHeights: { a: 240 } }, "a")).toBe(240);
    expect(panelTermHeightFor({ panelTermHeights: { a: 240 } }, "b")).toBe(PANEL_TERM.initial);
  });
});

describe("moving a panel", () => {
  const pristine = useStore.getState();
  afterEach(() => useStore.setState({ panels: pristine.panels, activePanel: pristine.activePanel }));
  test("movePanel reorders the open panels and keeps the active one", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "b" });
    useStore.getState().movePanel("c", 0);
    expect(useStore.getState().panels).toEqual(["c", "a", "b"]);
    expect(useStore.getState().activePanel).toBe("b");
  });
});

describe("shells this window ends or restores", () => {
  const app = { id: "app", name: "app", path: "/dev/app", group: "", source: "launch", status: null } as unknown as Repo;
  const tab = (id: string, exit?: number | null) => ({ id, repoId: "app", name: "app", path: "/dev/app", place: "strip" as const, ...(exit === undefined ? {} : { exit }) });
  const info = (id: string): TermInfo => ({ id, repoId: "app", path: "/dev/app", place: "strip", attached: false, viewers: [], startedAt: 1 });
  const realFetch = globalThis.fetch;
  const calls: string[] = [];
  const answer = (body: unknown) =>
    (async (url: string | URL | Request, init?: RequestInit) => {
      calls.push(`${init?.method ?? "GET"} ${String(url)}`);
      return new Response(JSON.stringify(body), { status: 200 });
    }) as unknown as typeof fetch;
  afterEach(() => {
    globalThis.fetch = realFetch;
    calls.length = 0;
  });

  test("a closed tab is not taken back from a list that still names its shell", () => {
    globalThis.fetch = answer({ ok: true });
    const closing = "c".repeat(32);
    const other = "d".repeat(32);
    useStore.setState({ repos: [app], panels: [], terms: [tab(closing)], activeTerm: closing });
    useStore.getState().closeTerm(closing);
    expect(calls).toEqual([`DELETE /api/terms?term=${closing}`]);
    // the list the closing socket set off, which the server sent before the end landed
    useStore.getState().applyEvent({ type: "terms", terms: [info(closing), info(other)] });
    expect(useStore.getState().terms.map((t) => t.id)).toEqual([other]);
  });

  describe("a × on a shell with an agent in it", () => {
    const g = globalThis as unknown as { window?: unknown };
    const closing = "e".repeat(32);
    const refuseThenEnd = () => {
      const real = globalThis.fetch;
      globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) =>
        String(input).includes("force=1")
          ? real(input, init)
          : Promise.resolve(new Response(JSON.stringify({ error: "an agent is running in that shell" }), { status: 409 }))) as typeof fetch;
    };
    const settle = () => new Promise((r) => setTimeout(r, 0));
    afterEach(() => {
      delete g.window;
    });

    test("a no keeps the shell running, hidden here", async () => {
      globalThis.fetch = answer({ ok: true });
      refuseThenEnd();
      g.window = { confirm: () => false, location: { search: "" } };
      useStore.setState({ repos: [app], panels: [], terms: [tab(closing)], activeTerm: closing, hiddenTerms: [] });
      useStore.getState().closeTerm(closing);
      await settle();
      expect(useStore.getState().hiddenTerms).toEqual([closing]);
      expect(calls.filter((c) => c.includes("force=1"))).toEqual([]);
    });

    test("a yes ends it with force", async () => {
      globalThis.fetch = answer({ ok: true });
      refuseThenEnd();
      g.window = { confirm: () => true, location: { search: "" } };
      useStore.setState({ repos: [app], panels: [], terms: [tab(closing)], activeTerm: closing, hiddenTerms: [] });
      useStore.getState().closeTerm(closing);
      await settle();
      await settle();
      expect(useStore.getState().hiddenTerms).toEqual([]);
      expect(calls).toContain(`DELETE /api/terms?term=${closing}&force=1`);
    });
  });

  test("a rename after the socket URL was sent survives the first shell list", async () => {
    const id = "b".repeat(32);
    globalThis.fetch = answer({ ok: true, label: "after" });
    const current = useStore.getState();
    const conn = connOf(current, current.home);
    useStore.setState({
      repos: [app],
      panels: [],
      terms: [{ ...tab(id), label: "before" }],
      shells: [],
      pendingTermLabels: {},
      conns: { ...current.conns, [current.home]: { ...conn, backend: { ...conn.backend, labels: true } } },
    });

    useStore.getState().renameTerm(id, "after");
    expect(useStore.getState().terms.find((t) => t.id === id)?.label).toBe("after");
    expect(calls).toEqual([]);

    // The socket already carried "before" when the user renamed the tab.
    useStore.getState().applyEvent({ type: "terms", terms: [{ ...info(id), label: "before" }] });
    expect(useStore.getState().terms.find((t) => t.id === id)?.label).toBe("after");
    expect(calls.some((call) => call.includes("/api/terms/label"))).toBe(true);
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    expect(useStore.getState().pendingTermLabels[id]).toBeUndefined();
  });

  test("a second rename after the ticket resolves uses the label the socket actually sent", async () => {
    const id = "d".repeat(32);
    globalThis.fetch = answer({ ok: true, label: "C" });
    const current = useStore.getState();
    const conn = connOf(current, current.home);
    useStore.setState({
      repos: [app],
      panels: [],
      terms: [{ ...tab(id), label: "A" }],
      shells: [],
      pendingTermLabels: {},
      conns: { ...current.conns, [current.home]: { ...conn, backend: { ...conn.backend, labels: true } } },
    });

    useStore.getState().renameTerm(id, "B");
    useStore.getState().termSocketLabelSent(id, "B");
    useStore.getState().renameTerm(id, "C");
    useStore.getState().applyEvent({ type: "terms", terms: [{ ...info(id), label: "B" }] });

    expect(useStore.getState().terms.find((t) => t.id === id)?.label).toBe("C");
    expect(calls.some((call) => call.includes("/api/terms/label"))).toBe(true);
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    expect(useStore.getState().pendingTermLabels[id]).toBeUndefined();
  });

  test("a later label from another device wins over a pending startup rename", () => {
    const id = "c".repeat(32);
    globalThis.fetch = answer({ ok: true });
    const current = useStore.getState();
    const conn = connOf(current, current.home);
    useStore.setState({
      repos: [app],
      panels: [],
      terms: [{ ...tab(id), label: "before" }],
      shells: [],
      pendingTermLabels: {},
      conns: { ...current.conns, [current.home]: { ...conn, backend: { ...conn.backend, labels: true } } },
    });

    useStore.getState().renameTerm(id, "local rename");
    useStore.getState().applyEvent({ type: "terms", terms: [{ ...info(id), label: "other device" }] });

    expect(useStore.getState().terms.find((t) => t.id === id)?.label).toBe("other device");
    expect(calls).toEqual([]);
  });

  test("restoring over a tab whose shell went starts that tab's view over", async () => {
    const id = "e".repeat(32);
    const kept: KeptShell = { id, repoId: "app", path: "/dev/app", place: "strip", startedAt: 1, savedAt: 2, lines: 3, agent: null };
    globalThis.fetch = answer({ ...info(id), restoredAt: 3 });
    useStore.setState({ repos: [app], panels: [], terms: [tab(id, 1)], kept: [kept], activeTerm: id });
    await useStore.getState().restoreShell(id);
    const after = useStore.getState().terms.find((t) => t.id === id);
    expect(after?.exit).toBeUndefined();
    expect(after?.gen).toBe(1);
    expect(useStore.getState().kept).toEqual([]);
  });

  test("restoring a shell whose repo left the scan says so and asks nothing of the server", async () => {
    const id = "f".repeat(32);
    const kept: KeptShell = { id, repoId: "gone", path: "/dev/gone", place: "strip", startedAt: 1, savedAt: 2, lines: 3, agent: null };
    globalThis.fetch = answer({ ...info(id), restoredAt: 3 });
    useStore.setState({ repos: [app], panels: [], terms: [], kept: [kept], activeTerm: null });
    await expect(useStore.getState().restoreShell(id)).rejects.toThrow("the repo that shell was in is not in the scan: gone");
    expect(calls).toEqual([]);
    expect(useStore.getState().kept).toEqual([kept]);
  });

  test("restoring a shell no longer on offer says so", async () => {
    globalThis.fetch = answer({ ok: true });
    useStore.setState({ repos: [app], panels: [], terms: [], kept: [], activeTerm: null });
    await expect(useStore.getState().restoreShell("a".repeat(32))).rejects.toThrow("that shell is not on offer any more");
    expect(calls).toEqual([]);
  });

  test("closing a task tab sends no DELETE, and a click revives an ended one", () => {
    globalThis.fetch = answer({ ok: true });
    const id = "a".repeat(32);
    const def = { name: "dev", termId: id, live: true } as unknown as TaskInfo;
    useStore.setState({ repos: [app], panels: [], terms: [], hiddenTerms: [], activeTerm: null });
    useStore.getState().openTaskTab("app", def, "strip");
    expect(useStore.getState().terms[0]).toMatchObject({ id, task: "dev" });
    useStore.getState().endTerm(id, null);
    useStore.getState().openTaskTab("app", def, "strip");
    const revived = useStore.getState().terms.find((t) => t.id === id);
    expect(revived?.exit).toBeUndefined();
    expect(revived?.gen).toBe(1);
    useStore.getState().closeTerm(id);
    expect(calls).toEqual([]);
    expect(useStore.getState().terms).toEqual([]);
  });

  test("closing a panel leaves its shells running and its reopening brings them back", () => {
    globalThis.fetch = answer({ ok: true });
    const shell = "f".repeat(32);
    const panelTab = { id: shell, repoId: "app", name: "app", path: "/dev/app", place: "panel" as const };
    const held: TermInfo = { ...info(shell), place: "panel" };
    useStore.setState({ repos: [app], panels: ["app"], activePanel: "app", terms: [panelTab], shells: [held], hiddenTerms: [] });
    useStore.getState().closePanel("app");
    // opening the panel may ask to start its tasks; closing it ends nothing
    expect(calls.filter((c) => c.startsWith("DELETE"))).toEqual([]);
    expect(useStore.getState().terms).toEqual([]);
    // the server still lists it; with its panel closed it waits
    useStore.getState().applyEvent({ type: "terms", terms: [held] });
    expect(useStore.getState().terms).toEqual([]);
    useStore.getState().openPanel("app");
    expect(useStore.getState().terms.map((t) => t.id)).toEqual([shell]);
  });
});

describe("popping a panel out and back", () => {
  const app = { id: "app", name: "app", path: "/dev/app", group: "", source: "launch", status: null } as unknown as Repo;
  const shell = "9".repeat(32);
  const panelTab = { id: shell, repoId: "app", name: "app", path: "/dev/app", place: "panel" as const };
  const held: TermInfo = { id: shell, repoId: "app", path: "/dev/app", place: "panel", attached: false, viewers: [], startedAt: 1 };
  const realFetch = globalThis.fetch;
  const g = globalThis as unknown as { window?: unknown };
  beforeEach(() => {
    // opening a panel asks to start its tasks
    globalThis.fetch = (async () => new Response(JSON.stringify({ tasks: [], errors: [] }), { status: 200 })) as unknown as typeof fetch;
  });
  afterEach(() => {
    globalThis.fetch = realFetch;
    delete g.window;
    useStore.setState({ repos: [], panels: [], activePanel: null, terms: [], shells: [], hiddenTerms: [], popped: {}, recalled: [], loaded: false });
  });
  /** a window whose window.open answers with `win`, recording each call */
  const stubWindow = (win: { focus: () => void } | null) => {
    const opened: { url: string; name: string }[] = [];
    g.window = {
      location: { href: "http://a.test/", search: "" },
      open: (url: string, name: string) => {
        opened.push({ url, name });
        return win;
      },
    };
    return opened;
  };

  test("pop out opens the panel's own window, then takes it out of the dock with its slot", () => {
    const opened = stubWindow({ focus: () => {} });
    useStore.setState({ repos: [app], panels: ["x", "app", "y"], activePanel: "app", terms: [panelTab], shells: [held], hiddenTerms: [], popped: {} });
    useStore.getState().popOut("app");
    const s = useStore.getState();
    expect(opened).toHaveLength(1);
    expect(opened[0]?.name).toBe("canopy:pop:app");
    const u = new URL(opened[0]?.url ?? "");
    expect([u.searchParams.get("repo"), u.searchParams.get("view"), u.searchParams.get("popped")]).toEqual(["app", "solo", "1"]);
    expect(s.panels).toEqual(["x", "y"]);
    expect(s.popped).toEqual({ app: 1 });
    // the shell runs on, held, with no tab in the dock
    expect(s.terms).toEqual([]);
    expect(s.shells).toEqual([held]);
  });

  test("a blocked pop-out leaves the panel where it was", () => {
    stubWindow(null);
    useStore.setState({ repos: [app], panels: ["x", "app", "y"], activePanel: "app", terms: [panelTab], shells: [held], hiddenTerms: [], popped: {} });
    useStore.getState().popOut("app");
    const s = useStore.getState();
    expect(s.panels).toEqual(["x", "app", "y"]);
    expect(s.popped).toEqual({});
    expect(s.terms).toEqual([panelTab]);
  });

  test("returning puts the panel back at its slot, in front, with its shell", () => {
    useStore.setState({ repos: [app], panels: ["x", "y"], activePanel: "x", terms: [], shells: [held], hiddenTerms: [], popped: { app: 1 } });
    useStore.getState().returnPanel("app");
    const s = useStore.getState();
    expect(s.panels).toEqual(["x", "app", "y"]);
    expect(s.popped).toEqual({});
    expect(s.activePanel).toBe("app");
    expect(s.terms.map((t) => t.id)).toEqual([shell]);
    // a panel no window popped is not this one's to bring back
    useStore.getState().returnPanel("x");
    expect(useStore.getState().panels).toEqual(["x", "app", "y"]);
  });

  test("a pop-out shows its own panel's shells, a plain solo window none", () => {
    const lib = { ...app, id: "lib", name: "lib", path: "/dev/lib" } as unknown as Repo;
    const theirs: TermInfo = { ...held, id: "8".repeat(32), repoId: "lib", path: "/dev/lib" };
    const strip: TermInfo = { ...held, id: "7".repeat(32), place: "strip" };
    const live = [held, theirs, strip];
    g.window = { location: { href: "http://a.test/?repo=app&view=solo&popped=1", search: "?repo=app&view=solo&popped=1" } };
    useStore.setState({ repos: [app, lib], panels: ["lib"], activePanel: "lib", terms: [], shells: [], hiddenTerms: [], popped: {} });
    useStore.getState().applyEvent({ type: "terms", terms: live });
    expect(useStore.getState().terms.map((t) => t.id)).toEqual([shell]);
    // the same window without the marker keeps none
    g.window = { location: { href: "http://a.test/?repo=app&view=solo", search: "?repo=app&view=solo" } };
    useStore.setState({ terms: [], shells: [] });
    useStore.getState().applyEvent({ type: "terms", terms: live });
    expect(useStore.getState().terms).toEqual([]);
  });

  test("a popped panel docked again here is no longer out, and a later bye leaves it be", () => {
    useStore.setState({ repos: [app], panels: ["x", "y"], activePanel: "x", terms: [], shells: [held], hiddenTerms: [], popped: { app: 1 } });
    useStore.getState().openPanel("app");
    expect(useStore.getState().popped).toEqual({});
    // closed in the dock, then its window goes: the panel stays closed
    useStore.getState().closePanel("app");
    useStore.getState().returnPanel("app");
    expect(useStore.getState().panels).toEqual(["x", "y"]);
    // any other way into the dock does the same (a shell, the bench)
    useStore.setState({ popped: { app: 1 } });
    useStore.getState().bringProject("app");
    expect(useStore.getState().popped).toEqual({});
  });

  test("closing a panel forgets any slot it had", () => {
    // a dock and a slot at once, as a layout from before this saved it
    useStore.setState({ repos: [app], panels: ["x", "app"], activePanel: "app", terms: [], shells: [], hiddenTerms: [], popped: { app: 1, y: 0 } });
    useStore.getState().closePanel("app");
    expect(useStore.getState().popped).toEqual({ y: 0 });
    useStore.getState().returnPanel("app");
    expect(useStore.getState().panels).toEqual(["x"]);
  });

  test("a window claiming a docked panel takes it out and keeps its slot", () => {
    useStore.setState({ repos: [app], panels: ["x", "app", "y"], activePanel: "app", terms: [panelTab], shells: [held], hiddenTerms: [], popped: {} });
    useStore.getState().claimPanel("app");
    let s = useStore.getState();
    expect(s.panels).toEqual(["x", "y"]);
    expect(s.popped).toEqual({ app: 1 });
    expect(s.terms).toEqual([]);
    expect(s.shells).toEqual([held]);
    // a claim on a panel already out changes nothing
    useStore.getState().claimPanel("app");
    s = useStore.getState();
    expect(s.panels).toEqual(["x", "y"]);
    expect(s.popped).toEqual({ app: 1 });
  });

  test("a panel docked by hand ignores the hello of its pop-out still open", () => {
    useStore.setState({ repos: [app], panels: ["x", "y"], activePanel: "x", terms: [], shells: [held], hiddenTerms: [], popped: { app: 1 } });
    useStore.getState().openPanel("app");
    expect(useStore.getState().recalled).toEqual(["app"]);
    // the old window reloads and says hello: the panel stays docked
    useStore.getState().heardHello("app");
    const s = useStore.getState();
    expect(s.panels).toEqual(["x", "y", "app"]);
    expect(s.popped).toEqual({});
  });

  test("a panel the bye timer or the sweep brought back is a later hello's again", () => {
    // a pop-out back from the back-forward cache, or one slow to reload
    useStore.setState({ repos: [app], panels: ["x", "y"], activePanel: "x", terms: [], shells: [held], hiddenTerms: [], popped: { app: 1 } });
    useStore.getState().returnPanel("app");
    expect(useStore.getState().recalled).toEqual([]);
    useStore.getState().heardHello("app");
    const s = useStore.getState();
    expect(s.panels).toEqual(["x", "y"]);
    expect(s.popped).toEqual({ app: 1 });
  });

  test("popping out again after a hand dock makes the new window's hello count", () => {
    stubWindow({ focus: () => {} });
    useStore.setState({ repos: [app], panels: ["x", "y"], activePanel: "x", terms: [], shells: [held], hiddenTerms: [], popped: { app: 1 } });
    useStore.getState().openPanel("app");
    useStore.getState().popOut("app");
    expect(useStore.getState().recalled).toEqual([]);
    expect(useStore.getState().popped).toEqual({ app: 2 });
    // its window goes into the back-forward cache, the bye returns it, Back
    useStore.getState().returnPanel("app");
    useStore.getState().heardHello("app");
    expect(useStore.getState().panels).toEqual(["x", "y"]);
  });

  test("closing a popped panel by hand also recalls it, and only a popped one", () => {
    useStore.setState({ repos: [app], panels: ["x", "app"], activePanel: "app", terms: [], shells: [], hiddenTerms: [], popped: { app: 1 } });
    useStore.getState().closePanel("x");
    expect(useStore.getState().recalled).toEqual([]);
    useStore.getState().closePanel("app");
    expect(useStore.getState().recalled).toEqual(["app"]);
  });

  test("a pop-out's close forgets its slot, so its bye brings nothing back", () => {
    useStore.setState({ repos: [app], panels: ["x", "y"], activePanel: "x", terms: [], shells: [held], hiddenTerms: [], popped: { app: 1, y: 0 } });
    useStore.getState().forgetPopped("app");
    expect(useStore.getState().popped).toEqual({ y: 0 });
    useStore.getState().returnPanel("app");
    expect(useStore.getState().panels).toEqual(["x", "y"]);
  });

  test("a home panel whose repo left the scan does not come back", () => {
    useStore.setState({ repos: [], loaded: true, panels: ["x"], activePanel: "x", terms: [], shells: [], hiddenTerms: [], popped: { app: 0 } });
    useStore.getState().returnPanel("app");
    expect(useStore.getState().panels).toEqual(["x"]);
    // before the first tree, an empty list of repos says nothing yet
    useStore.setState({ loaded: false });
    useStore.getState().returnPanel("app");
    expect(useStore.getState().panels).toEqual(["app", "x"]);
  });
});

describe("a panel's tasks start once per open, by any path", () => {
  const realFetch = globalThis.fetch;
  const started: string[] = [];
  const repo = (id: string) => ({ id, name: id, path: `/dev/${id}`, group: "", source: "launch", status: null }) as unknown as Repo;
  const settle = () => new Promise((r) => setTimeout(r, 10));
  afterEach(() => {
    globalThis.fetch = realFetch;
    started.length = 0;
  });

  test("a click, the top bar, the launch section and a restored panel each start it once", async () => {
    globalThis.fetch = (async (url: string | URL | Request, init?: RequestInit) => {
      const u = new URL(String(url), "http://x");
      if (init?.method === "POST" && u.pathname === "/api/repos/tasks" && String(init.body).includes('"panel"')) started.push(u.searchParams.get("id") ?? "");
      return new Response(JSON.stringify({ tasks: [], errors: [] }), { status: 200 });
    }) as unknown as typeof fetch;
    // a reload brings a panel back before the scan says what its repo is
    useStore.setState({ repos: [], panels: ["p-a"], activePanel: "p-a" });
    await settle();
    expect(started).toEqual([]);
    useStore.setState({ repos: ["p-a", "p-b", "p-c", "p-d"].map(repo) });
    await settle();
    expect(started).toEqual(["p-a"]);
    useStore.getState().showTasks("p-b");
    useStore.getState().showLaunch("p-c");
    useStore.getState().openPanel("p-d");
    await settle();
    expect(started).toEqual(["p-a", "p-b", "p-c", "p-d"]);
    // a rescan, or a panel opened again while open, asks nothing more
    useStore.setState({ repos: ["p-a", "p-b", "p-c", "p-d"].map(repo) });
    useStore.getState().openPanel("p-b");
    await settle();
    expect(started).toEqual(["p-a", "p-b", "p-c", "p-d"]);
    // closed and opened again is a new open
    useStore.getState().closePanel("p-b");
    useStore.getState().showTasks("p-b");
    await settle();
    expect(started).toEqual(["p-a", "p-b", "p-c", "p-d", "p-b"]);
  });
});

describe("a panel opens its own shell", () => {
  const pristine = useStore.getState();
  const repo = (id: string) => ({ id, name: id, path: `/dev/${id}`, group: "", source: "launch", status: null }) as unknown as Repo;
  const held = (id: string, repoId: string) =>
    ({ id, repoId, path: `/dev/${repoId}`, place: "panel", attached: false, viewers: [], startedAt: 0 }) as TermInfo;
  const online = () => {
    const s = useStore.getState();
    return { ...s.conns, [s.home]: { ...connOf(s), status: { state: "online" as const } } };
  };
  afterEach(() => useStore.setState(pristine, true));

  test("once per open, starting the agent at intermediate, and never beside a shell the backend holds", () => {
    const settings = { ...pristine.settings, level: "intermediate" as const };
    useStore.setState({ terms: [], settings, conns: online(), repos: ["a", "b"].map(repo), shells: [held("h".repeat(32), "b")], panels: ["a", "b"] });
    const s = useStore.getState();
    expect(s.terms.map((t) => [t.repoId, t.place, t.start])).toEqual([["a", "panel", "agent"]]);
    // a rescan asks nothing more
    useStore.setState({ repos: ["a", "b"].map(repo) });
    expect(useStore.getState().terms).toHaveLength(1);
  });

  test("none at intermediate where agents open as chats, the plain one at advanced still (FR-091)", () => {
    const settings = { ...pristine.settings, level: "intermediate" as const, agentIn: "chat" as const };
    useStore.setState({ terms: [], settings, conns: online(), repos: ["q", "r"].map(repo), shells: [], panels: ["q"] });
    expect(useStore.getState().terms).toEqual([]);
    useStore.setState({ settings: { ...settings, level: "advanced" }, panels: ["q", "r"] });
    expect(useStore.getState().terms.map((t) => [t.repoId, t.start])).toEqual([["r", undefined]]);
  });

  test("a shell opened to take a prompt carries it for its first socket", () => {
    useStore.setState({ terms: [], conns: online(), repos: [repo("e")], panels: ["e"], shells: [held("e".repeat(32), "e")] });
    useStore.getState().openTerm("e", "panel", "agent", "fix it");
    expect(useStore.getState().terms.map((t) => [t.start, t.prompt])).toEqual([["agent", "fix it"]]);
  });

  test("a harness or a profile picked at launch rides on the tab", () => {
    useStore.setState({ terms: [], conns: online(), repos: [repo("e")], panels: ["e"], shells: [held("e".repeat(32), "e")] });
    useStore.getState().openTerm("e", "panel", "agent", undefined, { harness: "codex" });
    useStore.getState().openTerm("e", "panel", "agent", undefined, { profile: "deep" });
    expect(useStore.getState().terms.map((t) => [t.start, t.harness, t.profile])).toEqual([
      ["agent", "codex", undefined],
      ["agent", undefined, "deep"],
    ]);
  });

  test("a plain shell at advanced, and none for a backend not online", () => {
    useStore.setState({ terms: [], settings: { ...pristine.settings, level: "advanced" }, repos: [repo("c")], panels: ["c"] });
    expect(useStore.getState().terms).toEqual([]);
    useStore.setState({ conns: online(), repos: [repo("c")] });
    expect(useStore.getState().terms.map((t) => [t.repoId, t.start])).toEqual([["c", undefined]]);
  });
});

describe("a project's bench in front", () => {
  const realFetch = globalThis.fetch;
  const repo = (id: string) => ({ id, name: id, path: `/dev/${id}`, group: "", source: "launch", status: null }) as unknown as Repo;
  beforeEach(() => {
    globalThis.fetch = (async () => new Response(JSON.stringify({ tasks: [], errors: [] }), { status: 200 })) as unknown as typeof fetch;
    useStore.setState({ repos: [repo("f-a"), repo("f-b")], panels: [], activePanel: null, terms: [], front: { kind: "strip" } });
  });
  afterEach(() => {
    globalThis.fetch = realFetch;
  });

  test("a task brought to the front opens its panel's bench and takes the front from the strip, leaving the folds alone", () => {
    useStore.setState({ closedSections: { "f-a": ["tasks"] } });
    useStore.getState().bringTask("f-a", "dev");
    const s = useStore.getState();
    expect(s.panels).toContain("f-a");
    expect(s.activePanel).toBe("f-a");
    expect(closedIn(s, "f-a", "tasks")).toBe(true);
    expect(s.front).toEqual(projectFront("f-a", "dev"));
  });

  test("the strip takes the front back, and a tasks section going keeps the bench", () => {
    useStore.getState().bringTask("f-a");
    expect(useStore.getState().front).toEqual(projectFront("f-a"));
    useStore.getState().setFront({ kind: "strip" });
    expect(useStore.getState().front).toEqual({ kind: "strip" });
    useStore.getState().bringTask("f-b", "test");
    useStore.getState().dropBenchTask("f-b");
    expect(useStore.getState().front).toEqual(projectFront("f-b"));
    useStore.getState().bringProject(null);
    expect(useStore.getState().front).toBeNull();
  });

  test("a part fills the bench and gives it back; another project's bench starts whole", () => {
    useStore.getState().bringProject("f-a");
    useStore.getState().soloBench("f-a", "shell");
    expect(useStore.getState().front).toEqual(projectFront("f-a", null, null, "shell"));
    // a task asked for in the same bench takes the room for its log
    useStore.getState().bringTask("f-a", "dev");
    expect(useStore.getState().front).toEqual(projectFront("f-a", "dev", null, "log"));
    // another project's part asks nothing of this bench
    useStore.getState().soloBench("f-b", "app");
    expect(useStore.getState().front).toEqual(projectFront("f-a", "dev", null, "log"));
    useStore.getState().soloBench("f-a", null);
    expect(useStore.getState().front).toEqual(projectFront("f-a", "dev"));
    useStore.getState().soloBench("f-a", "app");
    useStore.getState().bringProject("f-b");
    expect(useStore.getState().front).toEqual(projectFront("f-b"));
    useStore.getState().bringProject(null);
    useStore.getState().soloBench("f-a", "app");
    expect(useStore.getState().front).toBeNull();
  });

  test("a double-click on a card or a row brings the bench where a click opens the panel here", () => {
    const set = (openIn: "dock" | "tabs" | "tab" | "window") => useStore.setState({ settings: { ...useStore.getState().settings, openIn } });
    set("dock");
    useStore.getState().bringOnDouble("f-a");
    expect(useStore.getState().front).toEqual(projectFront("f-a"));
    expect(useStore.getState().panels).toContain("f-a");
    set("tabs");
    useStore.getState().bringOnDouble("f-b");
    expect(useStore.getState().front).toEqual(projectFront("f-b"));
    // a click that opens a window or a tab has gone there already
    useStore.getState().bringProject(null);
    set("window");
    useStore.getState().bringOnDouble("f-a");
    expect(useStore.getState().front).toBeNull();
    // a forge repo has no bench, and an unknown id brings nothing
    set("dock");
    useStore.setState({ repos: [...useStore.getState().repos, { ...repo("f-c"), forge: { host: "github.com" } } as unknown as Repo] });
    useStore.getState().bringOnDouble("f-c");
    useStore.getState().bringOnDouble("nope");
    expect(useStore.getState().front).toBeNull();
  });

  test("closing the panel ends its bench; another panel's close leaves it", () => {
    useStore.getState().openPanel("f-b");
    useStore.getState().bringProject("f-a");
    useStore.getState().closePanel("f-b");
    expect(useStore.getState().front).toEqual(projectFront("f-a"));
    useStore.getState().closePanel("f-a");
    expect(useStore.getState().front).toBeNull();
  });
});


describe("a peers event re-reads the mode", () => {
  const realFetch = globalThis.fetch;
  afterEach(() => {
    globalThis.fetch = realFetch;
  });
  const seen = (at: number): PeerSeen[] => [{ name: "mini", ok: true, at }];
  const settle = () => new Promise((r) => setTimeout(r, 10));

  test("the mode follows the config, and the event's seen list lands at once", async () => {
    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ self: "mac", peers: [], seen: seen(2), sync: "on" }), { status: 200 })) as unknown as typeof fetch;
    useStore.setState({ peerSync: "off", peerSeen: [] });
    useStore.getState().applyEvent({ type: "peers", seen: seen(1) });
    expect(useStore.getState().peerSeen).toEqual(seen(1));
    await settle();
    expect(useStore.getState().peerSync).toBe("on");
    expect(useStore.getState().peerSeen).toEqual(seen(2));
  });

  test("an answer that comes back late never overwrites a newer one", async () => {
    const answers: Array<(sync: string, at: number) => void> = [];
    globalThis.fetch = (() =>
      new Promise<Response>((resolve) => {
        answers.push((sync, at) => resolve(new Response(JSON.stringify({ self: "mac", peers: [], seen: seen(at), sync }), { status: 200 })));
      })) as unknown as typeof fetch;
    useStore.setState({ peerSync: "off", peerSeen: [] });
    useStore.getState().applyEvent({ type: "peers", seen: seen(1) });
    useStore.getState().applyEvent({ type: "peers", seen: seen(2) });
    answers[1]?.("dry", 2);
    await settle();
    answers[0]?.("on", 1);
    await settle();
    expect(useStore.getState().peerSync).toBe("dry");
    expect(useStore.getState().peerSeen).toEqual(seen(2));
  });
});

/* ---------- several backends ---------- */

type Answer = (path: string, init?: RequestInit) => unknown;

/** A fetch stub by URL: relative urls are the home backend `a`, and
 *  `http://b.test/...` is `b`. A route either answers JSON, or throws, or
 *  returns a Response of its own. */
function stubFetch(home: Answer, b: Answer, calls: string[]): typeof fetch {
  return (async (url: string | URL | Request, init?: RequestInit) => {
    const u = String(url);
    calls.push(u);
    const onB = u.startsWith("http://b.test");
    const path = onB ? u.slice("http://b.test".length) : u;
    if (!onB && /^https?:/.test(u)) throw new Error(`unexpected ${u}`);
    const body = (onB ? b : home)(path, init);
    if (body instanceof Response) return body;
    if (body instanceof Promise) return body as Promise<Response>;
    return new Response(JSON.stringify(body), { status: 200 });
  }) as unknown as typeof fetch;
}

class FakeEventSource {
  static opened: FakeEventSource[] = [];
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((m: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  closed = false;
  constructor(
    public url: string,
    public opts?: { withCredentials?: boolean },
  ) {
    FakeEventSource.opened.push(this);
  }
  addEventListener(): void {}
  close(): void {
    this.closed = true;
  }
}

const source = (id: string, label: string): SourceState => ({ id, label, kind: "local", path: `/${label}`, launch: true, repos: 1, scannedAt: 1 });
const repo = (id: string, extra: Partial<Repo> = {}) =>
  ({ id, name: id, path: `/dev/${id}`, group: "", source: "launch", status: null, ...extra }) as unknown as Repo;
const scanOf = (root: string, repos: Repo[]): ScanResult => ({ root, sources: [source("launch", "launch")], repos, scannedAt: 1, backend: { openers: true, sshHost: null } });
const runOf = (id: string, repoId: string) => ({ id, repoId, action: "chat", status: "done", startedAt: 1 });
const activeReplayRun = (id: string): Run => ({ id, repoId: "proj", action: "chat", verb: "chat", progress: "working", expectsChange: false, chat: true, harness: "claude", note: "", status: "working", startedAt: 1, steps: [], prompt: null });
const settle = (ms = 20) => new Promise((r) => setTimeout(r, ms));

/** What every backend answers at load, for a tree and a run of its own. */
function backendAnswers(tree: unknown, runs: unknown[], extra: Record<string, unknown> = {}): Answer {
  return (path) => {
    const p = path.split("?")[0] ?? "";
    if (p in extra) return extra[p];
    switch (p) {
      case "/api/tree":
        return tree;
      case "/api/runs":
        return runs;
      case "/api/workspaces":
      case "/api/flows":
      case "/api/fleets":
      case "/api/jobs":
      case "/api/terms":
      case "/api/helpers":
      case "/api/devices":
        return [];
      case "/api/agents":
      case "/api/launchers":
        return {};
      case "/api/verdict":
        return { ready: false };
      case "/api/client":
        return { address: "", local: false, shared: false };
      case "/api/terms/kept":
        return { keeping: false, kept: [] };
      case "/api/history":
        return { available: false, reason: "none", fetchedAt: 1 };
      case "/api/peers":
        return { self: null, peers: [], seen: [], sync: "off" };
      case "/api/tailchan":
        return { ready: false, reason: "none" };
      case "/api/about":
        return { version: "0", startedAt: 1 };
      default:
        return { ok: true };
    }
  };
}

const twoBackends = { self: "a", backends: [{ name: "a", tailnet: "http://a.test" }, { name: "b", tailnet: "http://b.test" }] };
const capacityInfo = (used: number): CapacityInfo => ({
  capacity: [
    { ...emptyCapacity("claude"), fiveHour: { used, resetsAt: null, readAt: 1 }, source: "observed" },
    emptyCapacity("codex"),
  ],
  held: [],
  settings: DEFAULT_CAPACITY,
});

describe("a sheet a form holds (FR-062)", () => {
  const pristine = useStore.getState();
  afterEach(() => useStore.setState(pristine, true));

  test("Escape or the backdrop asks first while a form holds the user's words, and a no keeps the sheet", () => {
    const asked: string[] = [];
    useStore.getState().showSprout("sp_0123456789ab");
    useStore.getState().holdSheet("Close the form and lose the idea?");
    expect(useStore.getState().leaveSheet((q) => (asked.push(q), false))).toBe(false);
    expect(useStore.getState().sheet).toEqual({ kind: "sprout", id: "sp_0123456789ab" });
    expect(asked).toEqual(["Close the form and lose the idea?"]);
    expect(useStore.getState().leaveSheet(() => true)).toBe(true);
    expect(useStore.getState().sheet).toBeNull();
    // the hold went with the sheet, so the next one closes without a word
    expect(useStore.getState().sheetHold).toBeNull();
    useStore.getState().showSprout("sp_0123456789ab");
    expect(useStore.getState().leaveSheet(() => { throw new Error("asked with nothing held"); })).toBe(true);
    expect(useStore.getState().sheet).toBeNull();
  });

  test("the sheet's own close and cancel never ask, and clear the hold", () => {
    useStore.getState().showSprout("sp_0123456789ab");
    useStore.getState().holdSheet("Close the form and lose the idea?");
    useStore.getState().closeSheet();
    expect(useStore.getState().sheet).toBeNull();
    expect(useStore.getState().sheetHold).toBeNull();
  });
});

describe("several backends", () => {
  const pristine = useStore.getState();
  const realFetch = globalThis.fetch;
  const g = globalThis as unknown as { EventSource?: unknown; localStorage?: unknown; sessionStorage?: unknown; location?: unknown };
  const realES = g.EventSource;
  const calls: string[] = [];
  let cleanup: (() => void) | null = null;

  beforeEach(() => {
    FakeEventSource.opened = [];
    g.EventSource = FakeEventSource;
    useStore.setState(pristine, true);
  });
  afterEach(() => {
    cleanup?.();
    cleanup = null;
    globalThis.fetch = realFetch;
    g.EventSource = realES;
    delete g.localStorage;
    delete g.location;
    calls.length = 0;
    setRegistry("", []);
    setBase("b", "");
    setRetryFirst(RETRY_FIRST);
    setClaimEvery(2_000);
    setStreamWaits(1_000, 2_000);
    onBackendSignal(() => {});
    useStore.setState(pristine, true);
  });

  async function start(home: Answer, b: Answer): Promise<void> {
    globalThis.fetch = stubFetch(home, b, calls);
    cleanup = await useStore.getState().init();
  }

  async function replayPage(): Promise<void> {
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), backendAnswers(scanOf("/b", [repo("proj")]), []));
    await settle();
  }

  function keptReads() {
    const pending: { url: string; finish: (response: Response) => void }[] = [];
    const previous = globalThis.fetch;
    globalThis.fetch = Object.assign(async (input: string | URL | Request, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/api/runs/")) return new Promise<Response>(finish => { pending.push({ url, finish }); });
      return previous(input, init);
    }, { preconnect: realFetch.preconnect });
    const finish = (index: number, id: string, status = 200) => {
      const read = pending[index];
      if (!read) throw new Error("expected a kept-run GET");
      read.finish(new Response(JSON.stringify(status === 200 ? { ...runOf(id, "proj"), kept: true } : { error: "gone" }), { status }));
    };
    return { pending, finish };
  }

  test("showRun loads a missing run on its own backend and opens its kept sheet", async () => {
    await replayPage();
    const reads = keptReads();
    useStore.getState().showRun("b|old");
    expect(reads.pending.map(r => r.url)).toEqual(["http://b.test/api/runs/old"]);
    reads.finish(0, "old");
    await settle();
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "b|old" });
    expect(useStore.getState().runs["b|old"]).toMatchObject({ id: "b|old", repoId: "b|proj", kept: true });
  });

  test("a failed kept GET leaves the sheet and run map unchanged; a held run opens without a GET", async () => {
    await replayPage();
    const reads = keptReads();
    useStore.getState().openSearch();
    const before = useStore.getState();
    const loading = useStore.getState().loadKeptRun("b|gone");
    reads.finish(0, "gone", 404);
    await loading;
    expect(useStore.getState().sheet).toBe(before.sheet);
    expect(useStore.getState().runs).toBe(before.runs);
    useStore.getState().applyEvent({ type: "run", run: { ...activeReplayRun("live"), status: "working" } });
    useStore.getState().showRun("live");
    expect(reads.pending).toHaveLength(1);
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "live" });
  });

  test("a tab reading its run's record leaves the sheet alone, and an open on the way too (FR-091)", async () => {
    await replayPage();
    const reads = keptReads();
    const opening = useStore.getState().loadKeptRun("b|old");
    const tab = useStore.getState().loadKeptRun("b|new", false);
    reads.finish(1, "new"); await tab;
    expect(useStore.getState().runs["b|new"]).toMatchObject({ kept: true });
    expect(useStore.getState().sheet).toBeNull();
    reads.finish(0, "old"); await opening;
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "b|old" });
  });

  test("rapid kept opens cannot let an older GET replace the newer selection", async () => {
    await replayPage();
    const reads = keptReads();
    const older = useStore.getState().loadKeptRun("b|old");
    const newer = useStore.getState().loadKeptRun("b|new");
    reads.finish(1, "new"); await newer;
    reads.finish(0, "old"); await older;
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "b|new" });
    expect(useStore.getState().runs["b|old"]).toBeUndefined();
  });

  test("closing an empty sheet or choosing another sheet cancels its pending kept open", async () => {
    await replayPage();
    const reads = keptReads();
    const closed = useStore.getState().loadKeptRun("b|old");
    useStore.getState().closeSheet();
    reads.finish(0, "old"); await closed;
    expect(useStore.getState().sheet).toBeNull();
    const other = useStore.getState().loadKeptRun("b|new");
    useStore.getState().openSearch();
    reads.finish(1, "new"); await other;
    expect(useStore.getState().sheet).toEqual({ kind: "search" });
    expect(useStore.getState().runs).toEqual({});
  });

  test("a newer live run selection cancels a pending kept GET", async () => {
    await replayPage();
    const reads = keptReads();
    const loading = useStore.getState().loadKeptRun("b|old");
    useStore.getState().applyEvent({ type: "run", run: activeReplayRun("live") });
    useStore.getState().showRun("live");
    reads.finish(0, "old"); await loading;
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "live" });
    expect(useStore.getState().runs["b|old"]).toBeUndefined();
  });

  test("a kept GET opens newer SSE data without replacing it, and cannot resurrect a run-gone", async () => {
    await replayPage();
    const reads = keptReads();
    const loading = useStore.getState().loadKeptRun("b|old");
    useStore.getState().applyEvent({ type: "run", run: { ...activeReplayRun("b|old"), repoId: "b|proj" } }, "b");
    const live = useStore.getState().runs["b|old"];
    reads.finish(0, "old"); await loading;
    expect(useStore.getState().runs["b|old"]).toBe(live);
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "b|old" });
    const gone = useStore.getState().loadKeptRun("b|gone");
    useStore.getState().applyEvent({ type: "run-gone", id: "b|gone" }, "b");
    reads.finish(1, "gone"); await gone;
    expect(useStore.getState().runs["b|gone"]).toBeUndefined();
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "b|old" });
  });

  test("kept runs never send answer, say, stop or dismiss mutations even when active-looking", async () => {
    await replayPage();
    const run: Run = { ...activeReplayRun("old"), kept: true, prompt: { id: "p", kind: "proposal", plan: "recorded", auto: true } };
    useStore.setState({ runs: { old: run }, sheet: { kind: "run", runId: "old" } });
    const sent: string[] = [];
    globalThis.fetch = Object.assign(async (input: string | URL | Request) => { sent.push(String(input)); return new Response(JSON.stringify(run)); }, { preconnect: realFetch.preconnect });
    await useStore.getState().answerRun("old", "p", { kind: "approve", auto: false });
    await useStore.getState().sayRun("old", "more");
    await useStore.getState().stopRun("old");
    await useStore.getState().dismissRun("old");
    expect(sent).toEqual([]);
    expect(useStore.getState().runs.old).toBe(run);
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "old" });
  });

  /** The stop route answers with the run as it was when the stop began, so
   *  an idle chat's answer still says idle. Its end comes over the stream,
   *  and on a page where that event beat the answer, the answer used to
   *  put the ended chat back to "your turn" (the 2026-11-13 check). */
  function heldMutation(path: string) {
    let finish: (run: Run) => void = () => {};
    const previous = globalThis.fetch;
    globalThis.fetch = Object.assign(async (input: string | URL | Request, init?: RequestInit) => {
      if (String(input).endsWith(path)) return new Promise<Response>(r => { finish = (run) => r(new Response(JSON.stringify(run))); });
      return previous(input, init);
    }, { preconnect: realFetch.preconnect });
    return (run: Run) => finish(run);
  }

  test("a stop's late answer never puts back a run the stream already ended", async () => {
    await replayPage();
    const idle: Run = { ...activeReplayRun("chat"), status: "idle" };
    useStore.getState().applyEvent({ type: "run", run: idle });
    const answer = heldMutation("/api/runs/stop");
    const stopping = useStore.getState().stopRun("chat");
    const note: RunStep = { id: "s1", kind: "note", text: "ended from a page", at: 2 };
    useStore.getState().applyEvent({ type: "run", run: { ...idle, steps: [note] } });
    useStore.getState().applyEvent({ type: "run", run: { ...idle, status: "done", steps: [note], endedAt: 3 } });
    answer({ ...idle, steps: [note] });
    await stopping;
    expect(useStore.getState().runs.chat?.status).toBe("done");
  });

  test("a stop's answer lands when the stream said nothing in between", async () => {
    await replayPage();
    const idle: Run = { ...activeReplayRun("chat"), status: "idle" };
    useStore.getState().applyEvent({ type: "run", run: idle });
    const answer = heldMutation("/api/runs/stop");
    const stopping = useStore.getState().stopRun("chat");
    answer({ ...idle, status: "done", endedAt: 3 });
    await stopping;
    expect(useStore.getState().runs.chat?.status).toBe("done");
  });

  test("a message's late answer never puts back a chat the stream already moved on", async () => {
    await replayPage();
    const idle: Run = { ...activeReplayRun("chat"), status: "idle" };
    useStore.getState().applyEvent({ type: "run", run: idle });
    const answer = heldMutation("/api/runs/say");
    const saying = useStore.getState().sayRun("chat", "more");
    useStore.getState().applyEvent({ type: "run", run: { ...idle, status: "working" } });
    useStore.getState().applyEvent({ type: "run", run: { ...idle, status: "idle", steps: [{ id: "s2", kind: "text", text: "done", at: 4 }] } });
    answer({ ...idle, status: "working" });
    await saying;
    expect(useStore.getState().runs.chat?.status).toBe("idle");
  });

  test("a reconnect invalidates a kept GET that began on the old event stream", async () => {
    await replayPage();
    const reads = keptReads();
    const loading = useStore.getState().loadKeptRun("b|old");
    const stream = FakeEventSource.opened.find(e => e.url.startsWith("http://b.test"));
    if (!stream?.onopen) throw new Error("expected the backend event stream");
    stream.onopen();
    stream.onopen();
    reads.finish(0, "old"); await loading;
    expect(useStore.getState().sheet).toBeNull();
    expect(useStore.getState().runs["b|old"]).toBeUndefined();
  });

  test("a removed and reconnected backend cannot receive its older kept GET", async () => {
    await replayPage();
    const reads = keptReads();
    const loading = useStore.getState().loadKeptRun("b|old");
    useStore.getState().hideBackend("b", true);
    useStore.getState().hideBackend("b", false);
    await settle();
    reads.finish(0, "old"); await loading;
    expect(useStore.getState().sheet).toBeNull();
    expect(useStore.getState().runs["b|old"]).toBeUndefined();
    useStore.getState().hideBackend("b", true);
    await useStore.getState().loadKeptRun("b|inactive");
    expect(reads.pending).toHaveLength(1);
  });

  test("page cleanup invalidates its pending kept GET", async () => {
    await replayPage();
    const reads = keptReads();
    const loading = useStore.getState().loadKeptRun("b|old");
    cleanup?.(); cleanup = null;
    reads.finish(0, "old"); await loading;
    expect(useStore.getState().sheet).toBeNull();
    expect(useStore.getState().runs["b|old"]).toBeUndefined();
  });

  test("a registry of one talks to nothing but the page's own origin", async () => {
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": { self: "a", backends: [] } }), () => {
      throw new Error("b asked");
    });
    await settle();
    expect(calls.filter((u) => /^https?:/.test(u))).toEqual([]);
    // what a page asked before there were several backends, plus the list
    // and what home runs (held against a later answer to offer a reload)
    expect([...new Set(calls.map((u) => u.split("?")[0]))].sort()).toEqual(
      [
        "/api/about",
        "/api/backends",
        "/api/capacity",
        "/api/tree",
        "/api/trees",
        "/api/workspaces",
        "/api/runs",
        "/api/agents",
        "/api/agents/pulse",
        "/api/flows",
        "/api/fleets",
        "/api/verdict",
        "/api/launchers",
        "/api/jobs",
        "/api/terms",
        "/api/client",
        "/api/helpers",
        "/api/devices",
        "/api/terms/kept",
        "/api/history",
        "/api/peers",
        "/api/people",
        "/api/prs",
        "/api/triggers",
        "/api/work",
        "/api/auth",
        "/api/tailchan",
        "/api/registry",
        "/api/asks",
        "/api/incubator",
        "/api/incubator/advice",
        "/api/incubator/stages",
        "/api/ranger",
        "/api/health",
        "/api/tasks",
        "/api/layouts",
        "/api/kit",
        "/api/managers",
        "/api/landing",
        "/api/worktrees",
        "/api/secrets",
        "/api/notes",
        "/api/clips",
        "/api/quick-replies",
      ].sort(),
    );
    const s = useStore.getState();
    expect(Object.keys(s.conns)).toEqual(["a"]);
    expect(multi(s)).toBe(false);
    expect(FakeEventSource.opened.length).toBe(1);
    expect(FakeEventSource.opened[0]?.url.startsWith("/api/events")).toBe(true);
    expect(FakeEventSource.opened[0]?.opts?.withCredentials).toBeFalsy();
    expect(connOf(s).status.state).toBe("online");
  });

  test("a registry that lists only self is the same as no registry: no backends chip either", async () => {
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": { self: "a", backends: [{ name: "a", tailnet: "http://a.test" }] } }), () => {
      throw new Error("b asked");
    });
    await settle();
    expect(calls.filter((u) => /^https?:/.test(u))).toEqual([]);
    const s = useStore.getState();
    expect(s.backendOrder).toEqual(["a"]);
    expect(multi(s)).toBe(false);
    expect(hasOtherBackend(s.settings.backends, s.home)).toBe(false);
  });

  test("two backends: each one's repos and runs, and a stream to each", async () => {
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [runOf("r1", "proj")], { "/api/backends": twoBackends }),
      backendAnswers(scanOf("/b", [repo("proj")]), [runOf("r1", "proj")]),
    );
    await settle();
    const s = useStore.getState();
    expect(s.repos.map((r) => r.id)).toEqual(["proj", "b|proj"]);
    expect(Object.keys(s.runs).sort()).toEqual(["b|r1", "r1"]);
    expect(s.runs["b|r1"]?.repoId).toBe("b|proj");
    expect(multi(s)).toBe(true);
    expect(s.backendOrder).toEqual(["a", "b"]);
    expect(FakeEventSource.opened.length).toBe(2);
    const bs = FakeEventSource.opened.find((e) => e.url.startsWith("http://b.test"));
    expect(bs?.url.startsWith("http://b.test/api/events")).toBe(true);
    expect(bs?.opts?.withCredentials).toBe(true);
    expect(connOf(s, "b").status.state).toBe("online");
  });

  test("worktrees loads at init and connect, then SSE replaces it without feed or queue counts", async () => {
    const info: WorktreesInfo = { root: "/w", free: 42, repos: [{ repoId: "proj", repoPath: "/dev/proj", want: 1, runs: [], warm: [], refilling: "warm-1", fails: [], orphans: [] }] };
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/worktrees": info }),
      backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/worktrees": info }),
    );
    await settle();
    expect(useStore.getState().worktrees.a).toEqual(info);
    expect(useStore.getState().worktrees.b?.repos[0]?.repoId).toBe("b|proj");
    const before = useStore.getState();
    const fresh: WorktreesInfo = { ...info, free: 99, repos: info.repos.map(r => ({ ...r, refilling: null })) };
    FakeEventSource.opened.find(e => e.url.startsWith("http://b.test"))?.onmessage?.({ data: JSON.stringify({ type: "worktrees", worktrees: fresh }) });
    expect(useStore.getState().worktrees.b).toEqual({ ...fresh, repos: fresh.repos.map(r => ({ ...r, repoId: "b|proj" })) });
    expect(useStore.getState().feed).toBe(before.feed);
    expect(inboxItems(useStore.getState())).toEqual(inboxItems(before));
    const stream = FakeEventSource.opened.find(e => e.url.startsWith("http://b.test"));
    const reads = calls.filter(u => u === "http://b.test/api/worktrees").length;
    stream?.onopen?.();
    stream?.onopen?.();
    await settle();
    expect(calls.filter(u => u === "http://b.test/api/worktrees").length).toBe(reads + 1);
    useStore.getState().hideBackend("b", true);
    expect(useStore.getState().worktrees.b).toBeUndefined();
  });

  test("late worktrees GET cannot replace newer SSE or restore a hidden backend", async () => {
    const empty: WorktreesInfo = { root: "/w", free: 1, repos: [] };
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/worktrees": empty }),
      backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/worktrees": empty }),
    );
    await settle();
    let finish: (r: Response) => void = () => { throw new Error("no worktrees request"); };
    globalThis.fetch = Object.assign(async () => new Promise<Response>(resolve => { finish = resolve; }), { preconnect: realFetch.preconnect });
    const pending = useStore.getState().loadWorktrees("b");
    useStore.getState().applyEvent({ type: "worktrees", worktrees: { ...empty, free: 2 } }, "b");
    finish(new Response(JSON.stringify(empty)));
    await pending;
    expect(useStore.getState().worktrees.b?.free).toBe(2);
    const hidden = useStore.getState().loadWorktrees("b");
    useStore.getState().hideBackend("b", true);
    finish(new Response(JSON.stringify(empty)));
    await hidden;
    expect(useStore.getState().worktrees.b).toBeUndefined();
    useStore.getState().applyEvent({ type: "worktrees", worktrees: empty }, "b");
    expect(useStore.getState().worktrees.b).toBeUndefined();
  });

  test("a reconnect worktrees GET wins over an older initial GET completed last", async () => {
    const initial: WorktreesInfo = { root: "/w", free: 1, repos: [] };
    const current: WorktreesInfo = { ...initial, free: 3 };
    const pending: ((r: Response) => void)[] = [];
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/worktrees": initial }),
      (path, init) => {
        if (path === "/api/worktrees") return new Promise<Response>(resolve => { pending.push(resolve); });
        return backendAnswers(scanOf("/b", [repo("proj")]), [])(path, init);
      },
    );
    await settle();
    const stream = FakeEventSource.opened.find(e => e.url.startsWith("http://b.test"));
    if (!stream) throw new Error("no foreign stream");
    stream.onopen?.();
    stream.onopen?.();
    // a reconnect may be a change of teams (FR-074): its reads wait for the
    // auth read that says whether the page is held
    await settle();
    const [older, newer] = pending;
    if (!older || !newer || pending.length !== 2) throw new Error("expected initial and reconnect pool reads");
    newer(new Response(JSON.stringify(current)));
    await settle();
    expect(useStore.getState().worktrees.b).toEqual(current);
    older(new Response(JSON.stringify(initial)));
    await settle();
    expect(useStore.getState().worktrees.b).toEqual(current);
  });

  test("a worktrees GET from before removal cannot overwrite a reconnected backend", async () => {
    const fresh: WorktreesInfo = { root: "/w", free: 3, repos: [] };
    let reads = 0;
    let releaseOld: ((r: Response) => void) | undefined;
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/worktrees": fresh }),
      (path, init) => {
        if (path === "/api/worktrees" && ++reads === 2) return new Promise<Response>(resolve => { releaseOld = resolve; });
        return backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/worktrees": fresh })(path, init);
      },
    );
    await settle();
    const old = useStore.getState().loadWorktrees("b");
    if (!releaseOld) throw new Error("no old pool read");
    useStore.getState().hideBackend("b", true);
    useStore.getState().hideBackend("b", false);
    await settle();
    expect(reads).toBe(3);
    releaseOld(new Response(JSON.stringify({ ...fresh, free: 1 })));
    await old;
    expect(useStore.getState().worktrees.b).toEqual(fresh);
  });

  test("an older backend without worktrees stays quiet", async () => {
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/worktrees": new Response("not found", { status: 404 }) }),
      backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/worktrees": new Response("not found", { status: 404 }) }),
    );
    await settle();
    expect(useStore.getState().worktrees).toEqual({});
  });

  test("history sends a window to its backend and qualifies the overview's repo ids", async () => {
    setRegistry("a", ["a", "b"]);
    setBase("b", "http://b.test");
    const overview: HistoryOverview = {
      available: true,
      days: [],
      maxDay: 0,
      fetchedAt: 1,
      repos: {
        proj: { project: "p1", sessions: 0, costUsd: 0, tokens: 0, commits: 0, first: null, last: null, days: [], daySessions: [] },
      },
    };
    globalThis.fetch = Object.assign(
      async (input: string | URL | Request, _init?: RequestInit) => {
        calls.push(String(input));
        return new Response(JSON.stringify(overview), { status: 200 });
      },
      { preconnect: globalThis.fetch.preconnect },
    );

    const got = await api.history(true, "b", "90d");

    expect(calls).toEqual(["http://b.test/api/history?refresh=1&window=90d"]);
    if (!got.available) throw new Error(got.reason);
    expect(Object.keys(got.repos)).toEqual(["b|proj"]);
  });

  test("harnessRepo marks one checkout and clears every marked checkout on the card", async () => {
    setRegistry("a", ["a", "b"]);
    setBase("b", "http://b.test");
    useStore.setState({
      home: "a",
      backendOrder: ["a", "b"],
      repos: [repo("proj", { harness: true }), repo("b|proj", { harness: true })],
    });
    const payloads: unknown[] = [];
    globalThis.fetch = Object.assign(
      async (input: string | URL | Request, init?: RequestInit) => {
        const target = String(input);
        calls.push(target);
        const body: unknown = JSON.parse(String(init?.body));
        if (body === null || typeof body !== "object" || !("harness" in body) || typeof body.harness !== "boolean") {
          throw new Error("the harness request did not contain a boolean");
        }
        payloads.push(body);
        const url = new URL(target, "http://a.test");
        const plain = url.searchParams.get("id");
        if (!plain) throw new Error("the harness request had no repo id");
        const id = url.origin === "http://b.test" ? `b|${plain}` : plain;
        const found = useStore.getState().repos.find((r) => r.id === id);
        if (!found) throw new Error(`no fixture repo for ${id}`);
        const answer: Repo = { ...found, id: plain };
        if (body.harness) answer.harness = true;
        else delete answer.harness;
        return new Response(JSON.stringify(answer), { status: 200 });
      },
      { preconnect: globalThis.fetch.preconnect },
    );

    await useStore.getState().harnessRepo("proj", false);

    expect(calls).toEqual([
      "/api/repos/harness?id=proj",
      "http://b.test/api/repos/harness?id=proj",
    ]);
    expect(payloads).toEqual([{ harness: false }, { harness: false }]);
    expect(useStore.getState().repos.map((r) => r.harness)).toEqual([undefined, undefined]);
    expect(isHarness(useStore.getState(), "proj")).toBe(false);

    await useStore.getState().harnessRepo("b|proj", true);

    expect(calls[2]).toBe("http://b.test/api/repos/harness?id=proj");
    expect(payloads[2]).toEqual({ harness: true });
    expect(isHarness(useStore.getState(), "proj")).toBe(true);
  });

  test("a newer capacity event survives a pending read on that backend", async () => {
    const homeCapacity = capacityInfo(0.25);
    const oldRemoteCapacity = capacityInfo(0.1);
    const newerRemoteCapacity = capacityInfo(0.8);
    let releaseRemote: ((response: Response) => void) | undefined;
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/capacity": homeCapacity }),
      (path, init) => {
        if (path.split("?")[0] === "/api/capacity") {
          return new Promise<Response>((resolve) => (releaseRemote = resolve));
        }
        return backendAnswers(scanOf("/b", [repo("proj")]), [])(path, init);
      },
    );
    await settle();
    if (!releaseRemote) throw new Error("the remote capacity read did not reach the fetch stub");

    useStore.getState().applyEvent({ type: "capacity", capacity: newerRemoteCapacity }, "b");
    releaseRemote(new Response(JSON.stringify(oldRemoteCapacity), { status: 200 }));
    await settle();

    expect(useStore.getState().capacity).toEqual({ a: homeCapacity, b: newerRemoteCapacity });
  });

  test("a backend without the capacity route has no capacity entry", async () => {
    const homeCapacity = capacityInfo(0.25);
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/capacity": homeCapacity }),
      backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/capacity": new Response("not found", { status: 404 }) }),
    );
    await settle();

    expect(useStore.getState().capacity).toEqual({ a: homeCapacity });
  });

  test("remembered rules are read per backend, kept by each one's event, and forgotten where they live", async () => {
    const rule = (id: string, path: string): RememberedRule => ({ id, rule: "Bash(ls:*)", scope: { kind: "repo", path }, at: 1 });
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], {
        "/api/backends": twoBackends,
        "/api/remembered": { rules: [rule("ra", "/a/proj")] },
      }),
      // b is an older canopy with no remembered rules to say
      backendAnswers(scanOf("/b", [repo("proj")]), [], {
        "/api/remembered": () => {
          throw new Error("404");
        },
        "/api/remembered/forget": { rules: [] },
      }),
    );
    await settle();
    await useStore.getState().loadRemembered();
    expect(useStore.getState().remembered).toEqual({ a: [rule("ra", "/a/proj")] });
    expect(Object.keys(useStore.getState().remembered)).toEqual(["a"]);
    useStore.getState().applyEvent({ type: "remembered", rules: [rule("rb", "/b/proj")] }, "b");
    expect(useStore.getState().remembered).toEqual({ a: [rule("ra", "/a/proj")], b: [rule("rb", "/b/proj")] });
    await useStore.getState().forgetRemembered("b", "rb");
    expect(useStore.getState().remembered["b"]).toEqual([]);
    expect(calls.some((u) => u.startsWith("http://b.test/api/remembered/forget"))).toBe(true);
  });

  test("an event from b changes b's checkout and leaves home's alone", async () => {
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }),
      backendAnswers(scanOf("/b", [repo("proj")]), []),
    );
    await settle();
    const home = useStore.getState().repos.find((r) => r.id === "proj");
    useStore.getState().applyEvent({ type: "repo", repo: repo("b|proj", { name: "changed", source: "b|launch" }) }, "b");
    const after = useStore.getState().repos;
    expect(after.find((r) => r.id === "proj")).toBe(home);
    expect(after.find((r) => r.id === "b|proj")?.name).toBe("changed");
  });

  test("the agent registry is home's alone, and a card joins the repo card by its remote", async () => {
    const card = (id: string, over: Partial<AgentCard> = {}): AgentCard => ({
      id,
      handle: "proj-0123",
      node: "a",
      harness: "claude",
      session: "s",
      origin: "canopy-shell",
      cwd: "/a/proj",
      repo: "https://github.com/me/proj",
      branch: "main",
      model: null,
      mode: null,
      state: "working",
      waiting: null,
      caps: [],
      offers: [],
      notifyIdle: false,
      where: { os: "linux", container: false, pid: 1, term: null, canopy: null },
      transcript: null,
      startedAt: 1,
      seenAt: 2,
      endedAt: null,
      ...over,
    });
    const proj = repo("proj", { remotes: ["git@github.com:me/proj.git"], link: "https://github.com/me/proj" });
    await start(
      backendAnswers(scanOf("/a", [proj]), [], { "/api/backends": twoBackends, "/api/registry": { ready: true, cards: [card("claude:one")] } }),
      backendAnswers(scanOf("/b", []), []),
    );
    await settle();
    let s = useStore.getState();
    expect(s.registryReady).toBe(true);
    expect(agentsOn(s, "proj").map((c) => c.id)).toEqual(["claude:one"]);
    // b's broker is not this page's registry
    useStore.getState().applyEvent({ type: "registry", cards: [card("claude:two")] }, "b");
    expect(Object.keys(useStore.getState().registry)).toEqual(["claude:one"]);
    // home's is: a new card lands, a lagging reading of one held does not
    useStore.getState().applyEvent({ type: "registry", cards: [card("claude:two", { state: "waiting" }), card("claude:one", { state: "idle", seenAt: 1 })] }, "a");
    s = useStore.getState();
    expect(s.registry["claude:one"]?.state).toBe("working");
    expect(agentsOn(s, "proj").map((c) => [c.id, c.state])).toEqual([
      ["claude:two", "waiting"],
      ["claude:one", "working"],
    ]);
    useStore.getState().applyEvent({ type: "registry", cards: [], gone: ["claude:two"] }, "a");
    expect(Object.keys(useStore.getState().registry)).toEqual(["claude:one"]);
    // a panel for a repo the board leaves out, archived or outside the
    // workspace, still shows the agents working in it
    useStore.setState((st) => ({
      repos: st.repos.map((r) => (r.id === "proj" ? { ...r, archived: "canopy" as const } : r)),
      settings: { ...st.settings, hideArchived: true },
    }));
    expect(visibleCards(useStore.getState()).some((c) => c.checkouts.some((r) => r.id === "proj"))).toBe(false);
    expect(agentsOn(useStore.getState(), "proj").map((c) => c.id)).toEqual(["claude:one"]);
    useStore.setState((st) => ({ settings: { ...st.settings, hideArchived: false }, workspaces: [{ name: "w", repos: [] }], activeWs: "w" }));
    expect(agentsOn(useStore.getState(), "proj").map((c) => c.id)).toEqual(["claude:one"]);
    useStore.setState({ activeWs: null, workspaces: [] });
  });

  test("a section heading counts the runs no registry card names, and a scan of one only once", async () => {
    const proj = repo("proj", { remotes: ["git@github.com:me/proj.git"], link: "https://github.com/me/proj" });
    const scan: AgentCard = {
      id: "scan:a:claude:7",
      handle: "",
      node: "a",
      harness: "claude",
      session: null,
      origin: "scan",
      cwd: "/dev/proj",
      repo: "https://github.com/me/proj",
      branch: "main",
      model: null,
      mode: null,
      state: "working",
      waiting: null,
      caps: [],
      offers: [],
      notifyIdle: false,
      where: { os: "linux", container: false, pid: 7, term: null, canopy: null },
      transcript: null,
      startedAt: 5,
      seenAt: 6,
      endedAt: null,
    };
    await start(
      backendAnswers(scanOf("/a", [proj]), [], { "/api/backends": twoBackends, "/api/registry": { ready: true, cards: [scan] } }),
      backendAnswers(scanOf("/b", [proj]), []),
    );
    await settle();
    expect(headingAgentsOn(useStore.getState(), "proj").map((c) => c.id)).toEqual(["scan:a:claude:7"]);
    // b's run on its own checkout of the card counts there; started after the
    // scan's agent, it is not that agent
    useStore.setState({ runs: { "b|r1": { ...activeReplayRun("b|r1"), repoId: "b|proj", startedAt: 10 } } });
    expect(headingAgentsOn(useStore.getState(), "proj").map((c) => c.id)).toEqual(["scan:a:claude:7", "run:b|r1"]);
    // home's run in the scan's folder, started before it, is the scan: counted once
    useStore.setState({ runs: { r2: { ...activeReplayRun("r2"), startedAt: 1 } } });
    expect(headingAgentsOn(useStore.getState(), "proj").map((c) => c.id)).toEqual(["run:r2"]);
    // the registry's own list is untouched
    expect(agentsOn(useStore.getState(), "proj").map((c) => c.id)).toEqual(["scan:a:claude:7"]);
    useStore.setState({ runs: {} });
  });

  test("asks are home's alone, and an answer goes back the way its item came", async () => {
    const open: Ask = {
      id: "a1",
      agent: "claude:one",
      handle: "proj-0123",
      node: "a",
      kind: "permission",
      tool: "Bash",
      title: "Bash: ls",
      detail: "{}",
      route: "remote",
      waitUntil: Date.now() + 60_000,
      state: "open",
      createdAt: 1,
    };
    const waiting = { ...runOf("b|r1", "b|proj"), status: "waiting", steps: [], prompt: { id: "p1", kind: "permission", tool: "Bash", title: "ls", detail: "ls" } };
    const posted: { path: string; body: unknown; key: string | null }[] = [];
    const record = (path: string, init?: RequestInit) => {
      if (init?.method === "POST") {
        const key = new Headers(init.headers).get("x-canopy-answer-key");
        posted.push({ path, body: JSON.parse(String(init.body ?? "null")), key });
      }
      return undefined;
    };
    await start(
      (path, init) =>
        record(path, init) ??
        backendAnswers(scanOf("/a", [repo("proj")]), [], {
          "/api/backends": twoBackends,
          "/api/asks": { ready: true, canAnswer: true, asks: [open], presence: { state: "here", at: 1, pinned: false } },
          "/api/asks/answer": { ...open, state: "answered", answer: { behavior: "allow" }, answeredBy: "x@canopy" },
        })(path, init),
      (path, init) => record(`b:${path}`, init) ?? backendAnswers(scanOf("/b", [repo("proj")]), [{ ...waiting, id: "r1", repoId: "proj" }], { "/api/runs/answer": { ...waiting, id: "r1", repoId: "proj", status: "working", prompt: null } })(path, init),
    );
    await settle();
    let s = useStore.getState();
    expect(s.asksReady).toBe(true);
    // without a key of its own this page shows the asks read-only
    expect(canAnswer(s)).toBe(false);
    useStore.getState().setAnswerKey("  phone-secret ");
    s = useStore.getState();
    expect(s.answerKey).toBe("phone-secret");
    expect(canAnswer(s)).toBe(true);
    expect(() => useStore.getState().setAnswerKey("two words")).toThrow("one word");
    expect(inboxItems(s).map((i) => i.key)).toEqual(["ask:a1", "run:b|r1"]);
    // b's broker is not this page's
    useStore.getState().applyEvent({ type: "asks", asks: [{ ...open, id: "a2" }] }, "b");
    expect(Object.keys(useStore.getState().asks)).toEqual(["a1"]);
    // an answer to b's run goes to b, as a run's answer
    const run = inboxItems(useStore.getState()).find((i) => i.source === "run")!;
    await useStore.getState().answerInbox(run, { behavior: "allow", always: true });
    expect(posted.find((p) => p.path.startsWith("b:/api/runs/answer"))?.body).toMatchObject({ id: "r1", promptId: "p1", answer: { kind: "allow-all" } });
    // a run's answer carries no key, to any backend
    expect(posted.find((p) => p.path.startsWith("b:/api/runs/answer"))?.key).toBeNull();
    // an answer to an ask goes to home, with this browser's id and key
    const a = inboxItems(useStore.getState()).find((i) => i.source === "ask")!;
    await useStore.getState().answerInbox(a, { behavior: "deny", message: "not now" });
    expect(posted.find((p) => p.path === "/api/asks/answer")?.body).toMatchObject({ id: "a1", behavior: "deny", message: "not now" });
    expect(posted.find((p) => p.path === "/api/asks/answer")?.key).toBe("phone-secret");
    // the feed says how it ended at once, even when the answer beats the event
    expect(useStore.getState().feed.some((l) => l.kind === "ask" && l.text.includes("allowed by x@canopy"))).toBe(true);
    const lines = useStore.getState().feed.length;
    // and the event that follows says nothing twice
    useStore.getState().applyEvent({ type: "asks", asks: [{ ...open, state: "answered", answer: { behavior: "allow" }, answeredBy: "x@canopy" }] });
    expect(useStore.getState().feed.length).toBe(lines);
    useStore.getState().setAnswerKey(null);
    expect(useStore.getState().answerKey).toBeNull();
    s = useStore.getState();
    expect(s.asks["a1"]?.state).toBe("answered");
    expect(inboxItems(s).some((i) => i.key === "ask:a1")).toBe(false);
  });

  const sproutOf = (id: string, updatedAt: number): Sprout => ({
    id, slug: id, title: id, status: "queued", repoId: `_incubator/${id}`, seedPath: `/a/${id}`, prepared: true, inputs: [],
    clarified: true, reclarify: false, flows: [], spent: { runs: 0, workMs: 0 }, createdAt: 1, updatedAt,
  });

  test("a sprout list that lands after a newer event does not undo it", async () => {
    const old = sproutOf("sp_000000000001", 1);
    let release: (r: Response) => void = () => {};
    let mode: "first" | "hold" = "first";
    await start(
      (path, init) => {
        if (path.split("?")[0] === "/api/incubator" && mode === "hold") return new Promise<Response>((r) => (release = r));
        return backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/incubator": [old] })(path, init);
      },
      backendAnswers(scanOf("/b", [repo("proj")]), []),
    );
    await settle();
    mode = "hold";
    const load = useStore.getState().loadSprouts();
    // events while the list is on its way
    useStore.getState().applyEvent({ type: "incubator", sprout: { ...old, title: "newer", updatedAt: 9 } });
    useStore.getState().applyEvent({ type: "incubator", sprout: sproutOf("sp_000000000002", 9) });
    release(new Response(JSON.stringify([old]), { status: 200 }));
    await load;
    const held = useStore.getState().sprouts;
    expect(held[old.id]?.title).toBe("newer");
    expect(Object.keys(held).sort()).toEqual([old.id, "sp_000000000002"]);
  });

  test("an action's answer older than an event that came first does not undo it", async () => {
    const asking: Sprout = { ...sproutOf("sp_000000000001", 5), status: "clarifying", questions: [{ question: "Q?", header: "", options: [], multiSelect: false }], questionsAt: 5 };
    let release: (r: Response) => void = () => {};
    await start(
      (path, init) => {
        if (path.startsWith("/api/incubator/stop")) return new Promise<Response>((r) => (release = r));
        return backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/incubator": [asking] })(path, init);
      },
      backendAnswers(scanOf("/b", [repo("proj")]), []),
    );
    await settle();
    const stopping = useStore.getState().stopSprout(asking.id);
    // the stop's own event, and then a newer one, land before its answer does
    useStore.getState().applyEvent({ type: "incubator", sprout: { ...asking, status: "stopped", questions: undefined, updatedAt: 8 } });
    useStore.getState().applyEvent({ type: "incubator", sprout: { ...asking, status: "stopped", questions: undefined, title: "renamed", updatedAt: 9 } });
    const feed = useStore.getState().feed.length;
    release(new Response(JSON.stringify({ ...asking, status: "stopped", questions: undefined, updatedAt: 7 }), { status: 200 }));
    await stopping;
    expect(useStore.getState().sprouts[asking.id]?.title).toBe("renamed");
    expect(useStore.getState().sprouts[asking.id]?.updatedAt).toBe(9);
    expect(useStore.getState().feed.length).toBe(feed);
  });

  test("an action response from a backend hidden while it was pending stays hidden", async () => {
    const remote = sproutOf("sp_000000000003", 1);
    let release: ((r: Response) => void) | undefined;
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/incubator": [] }),
      (path, init) => {
        if (path.startsWith("/api/incubator/stop")) return new Promise<Response>((resolve) => (release = resolve));
        return backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/incubator": [remote] })(path, init);
      },
    );
    await settle();
    const stopping = useStore.getState().stopSprout(`b|${remote.id}`);
    await settle();
    if (!release) throw new Error("the remote stop did not reach the fetch stub");

    useStore.getState().hideBackend("b", true);
    expect(Object.keys(useStore.getState().sprouts)).toEqual([]);
    release(new Response(JSON.stringify({ ...remote, status: "stopped", updatedAt: 2 }), { status: 200 }));
    await stopping;

    expect(Object.keys(useStore.getState().sprouts)).toEqual([]);
  });

  test("an older sprout list cannot restore a backend after it was hidden and reconnected", async () => {
    const stale = sproutOf("sp_000000000004", 1);
    let bLists = 0;
    let releaseOld: ((r: Response) => void) | undefined;
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/incubator": [] }),
      (path, init) => {
        if (path.split("?")[0] === "/api/incubator") {
          bLists += 1;
          if (bLists === 2) return new Promise<Response>((resolve) => (releaseOld = resolve));
          return backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/incubator": [] })(path, init);
        }
        return backendAnswers(scanOf("/b", [repo("proj")]), [])(path, init);
      },
    );
    await settle();
    const oldLoad = useStore.getState().loadSprouts("b");
    await settle();
    if (!releaseOld) throw new Error("the older list did not reach the fetch stub");

    useStore.getState().hideBackend("b", true);
    useStore.getState().hideBackend("b", false);
    for (let i = 0; i < 40 && bLists < 3; i += 1) await settle();
    if (bLists < 3) throw new Error("the reconnected backend did not reload its sprout list");
    await settle();
    expect(Object.keys(useStore.getState().sprouts)).toEqual([]);

    releaseOld(new Response(JSON.stringify([stale]), { status: 200 }));
    await oldLoad;
    expect(Object.keys(useStore.getState().sprouts)).toEqual([]);
  });

  test("a failed sprout reload keeps the sprouts held", async () => {
    const one = sproutOf("sp_000000000001", 1);
    let fail = false;
    await start(
      (path, init) => {
        if (fail && path.split("?")[0] === "/api/incubator") return new Response("nope", { status: 500 });
        return backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/incubator": [one] })(path, init);
      },
      backendAnswers(scanOf("/b", [repo("proj")]), []),
    );
    await settle();
    fail = true;
    await useStore.getState().loadSprouts();
    expect(Object.keys(useStore.getState().sprouts)).toEqual([one.id]);
    expect(useStore.getState().sproutsReady).toBe(true);
  });

  test("stop on a gate in a project's stage ends the project, as its label says (FR-062)", async () => {
    const gated = { id: "f1", repoId: "_incubator/sp_000000000001", workflow: "scout", verb: "scout", note: "", status: "gated", steps: [{ name: "Eval", status: "gated", reason: "a gate" }], current: 0, startedAt: 1 };
    const parked: Sprout = { ...sproutOf("sp_000000000001", 5), status: "parked", parked: "scout waits after Eval: a gate", flows: [{ workflow: "scout", flowId: "f1" }] };
    const posted: string[] = [];
    await start(
      (path, init) => {
        if (init?.method === "POST") posted.push(path);
        if (path.startsWith("/api/incubator/stop")) return { ...parked, status: "stopped", updatedAt: 6 };
        return backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/incubator": [parked], "/api/flows": [gated] })(path, init);
      },
      backendAnswers(scanOf("/b", [repo("proj")]), []),
    );
    await settle();
    const item = inboxItems(useStore.getState()).find((i) => i.source === "flow");
    if (!item) throw new Error("no gate in the inbox");
    expect(item.gate?.stop).toBe("end the project");
    await useStore.getState().answerInbox(item, { choice: "stop" });
    expect(posted.filter((p) => p.startsWith("/api/incubator") || p.startsWith("/api/flows"))).toEqual([`/api/incubator/stop?id=${parked.id}`]);
    expect(useStore.getState().sprouts[parked.id]?.status).toBe("stopped");
  });

  test("a failed stages read on another backend is said, and the new box's project side asks again (FR-062)", async () => {
    let down = true;
    let reads = 0;
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/incubator/stages": { isolated: true, mode: "runner", waiting: null } }),
      (path, init) => {
        if (path === "/api/incubator/stages") {
          reads += 1;
          if (down) return new Response(JSON.stringify({ error: "the proxy timed out" }), { status: 504 });
          return { isolated: true, mode: "runner", waiting: null };
        }
        return backendAnswers(scanOf("/b", [repo("proj")]), [])(path, init);
      },
    );
    await settle();
    let s = useStore.getState();
    expect(s.stages["b"]).toBeUndefined();
    expect(s.stagesErr["b"]).toBe("the proxy timed out");
    expect(reads).toBe(1);
    down = false;
    useStore.getState().loadMissingStages();
    await settle();
    s = useStore.getState();
    expect(reads).toBe(2);
    expect(s.stages["b"]).toEqual({ isolated: true, mode: "runner", waiting: null });
    expect(s.stagesErr["b"]).toBeUndefined();
    // a backend whose stages are known is not asked again
    useStore.getState().loadMissingStages();
    await settle();
    expect(reads).toBe(2);
  });

  test("a stages event clears a failed read, and hiding the backend forgets it (FR-062)", async () => {
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }),
      (path, init) => (path === "/api/incubator/stages" ? new Response("{}", { status: 500 }) : backendAnswers(scanOf("/b", [repo("proj")]), [])(path, init)),
    );
    await settle();
    expect(useStore.getState().stagesErr["b"]).toBeDefined();
    useStore.getState().applyEvent({ type: "stages", stages: { isolated: false, mode: "unisolated", waiting: null } }, "b");
    expect(useStore.getState().stagesErr["b"]).toBeUndefined();
    await useStore.getState().loadStages("b");
    expect(useStore.getState().stagesErr["b"]).toBeDefined();
    useStore.getState().hideBackend("b", true);
    expect(useStore.getState().stagesErr).toEqual({});
    useStore.getState().hideBackend("b", false);
  });

  test("each backend's retro lessons are in the inbox and answered on their own backend (FR-062)", async () => {
    const offer = (key: string, lastAt: number): AdviceOffer => ({ key, lesson: `Lesson ${key}.`, count: 2, titles: ["Coin counter"], lastAt });
    const postedB: { path: string; body: unknown }[] = [];
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/incubator/advice": [offer("ask-less", 1)] }),
      (path, init) => {
        if (init?.method === "POST" && path === "/api/incubator/advice") {
          postedB.push({ path, body: JSON.parse(String(init.body ?? "null")) });
          return { advice: [] };
        }
        return backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/incubator/advice": [offer("test-first", 2)] })(path, init);
      },
    );
    await settle();
    const lessons = () => inboxItems(useStore.getState()).filter((i) => i.source === "advice");
    expect(lessons().map((i) => [i.key, i.where, i.advice?.map((o) => o.key)])).toEqual([
      ["advice:incubator", "canopy incubator on a", ["ask-less"]],
      ["advice:b|incubator", "canopy incubator on b", ["b|test-first"]],
    ]);
    // b's lesson is answered on b, by the key b knows
    const bItem = lessons()[1];
    if (!bItem) throw new Error("no lessons from b");
    await useStore.getState().answerInbox(bItem, { advice: "b|test-first", accept: false });
    expect(postedB).toEqual([{ path: "/api/incubator/advice", body: { key: "test-first", accept: false } }]);
    expect(lessons().map((i) => i.key)).toEqual(["advice:incubator"]);
    // b's own event lands under b, and leaves home's alone
    useStore.getState().applyEvent({ type: "advice", advice: [offer("b|again", 3)] }, "b");
    expect(lessons().map((i) => i.key)).toEqual(["advice:incubator", "advice:b|incubator"]);
    // hiding b takes its lessons off the page
    useStore.getState().hideBackend("b", true);
    expect(lessons().map((i) => i.key)).toEqual(["advice:incubator"]);
    useStore.getState().hideBackend("b", false);
  });

  test("every backend's incubator is on the page; its questions are in the inbox and answered on their own backend", async () => {
    const asking: Sprout = {
      id: "sp_000000000001",
      slug: "coins",
      title: "Coin counter",
      status: "clarifying",
      repoId: "_incubator/coins",
      seedPath: "/a/_incubator/coins",
      prepared: true,
      inputs: [],
      clarified: true,
      reclarify: false,
      questions: [{ question: "Who counts?", header: "", options: [], multiSelect: false }],
      questionsAt: 5,
      flows: [],
      spent: { runs: 0, workMs: 0 },
      createdAt: 1,
      updatedAt: 5,
    };
    const answered: Sprout = { ...asking, status: "queued", questions: undefined, questionsAt: undefined, updatedAt: 6 };
    // b's own sprout, which ran a clarify flow; b names it by its plain ids
    const theirs: Sprout = { ...asking, id: "sp_000000000002", repoId: "_incubator/rea", flows: [{ workflow: "clarify", flowId: "f1", outcome: "done" }] };
    const theirsAnswered: Sprout = { ...theirs, status: "queued", questions: undefined, questionsAt: undefined, updatedAt: 6 };
    const made: Sprout = { ...theirs, id: "sp_000000000003", status: "queued", questions: undefined, flows: [], updatedAt: 7 };
    const posted: { path: string; body: unknown }[] = [];
    const postedB: { path: string; body: unknown }[] = [];
    await start(
      (path, init) => {
        if (init?.method === "POST") posted.push({ path, body: JSON.parse(String(init.body ?? "null")) });
        return backendAnswers(scanOf("/a", [repo("proj")]), [], {
          "/api/backends": twoBackends,
          "/api/incubator": [asking],
          "/api/incubator/stages": { isolated: false, mode: "off", waiting: "stages need the stage runner" },
          "/api/incubator/answer": answered,
        })(path, init);
      },
      (path, init) => {
        if (init?.method === "POST" && path === "/api/incubator") {
          postedB.push({ path, body: null });
          return new Response(JSON.stringify(made), { status: 201 });
        }
        if (init?.method === "POST") postedB.push({ path, body: JSON.parse(String(init.body ?? "null")) });
        return backendAnswers(scanOf("/b", [repo("proj")]), [], {
          "/api/incubator": [theirs],
          "/api/incubator/stages": { isolated: true, mode: "runner", waiting: null },
          "/api/incubator/answer": theirsAnswered,
        })(path, init);
      },
    );
    await settle();
    let s = useStore.getState();
    expect(s.sproutsReady).toBe(true);
    expect(Object.keys(s.sprouts).sort()).toEqual(["b|sp_000000000002", asking.id]);
    // b's ids come qualified, the flows it ran among them
    expect(s.sprouts["b|sp_000000000002"]?.repoId).toBe("b|_incubator/rea");
    expect(s.sprouts["b|sp_000000000002"]?.flows[0]?.flowId).toBe("b|f1");
    expect(s.stages).toEqual({
      a: { isolated: false, mode: "off", waiting: "stages need the stage runner" },
      b: { isolated: true, mode: "runner", waiting: null },
    });
    const item = inboxItems(s).find((i) => i.source === "sprout" && i.id === asking.id);
    if (!item) throw new Error("no sprout item in the inbox");
    expect(item.key).toBe(`sprout:${asking.id}`);
    const bItem = inboxItems(s).find((i) => i.source === "sprout" && i.id === "b|sp_000000000002");
    if (!bItem) throw new Error("no sprout item from b in the inbox");
    expect(bItem.where).toBe("canopy incubator on b");
    // each backend's stages events land on its own
    useStore.getState().applyEvent({ type: "stages", stages: { isolated: false, mode: "runner", waiting: null } }, "b");
    expect(useStore.getState().stages["b"]?.isolated).toBe(false);
    expect(useStore.getState().stages["a"]?.mode).toBe("off");
    // a reload of a's list leaves b's sprouts where they are
    await useStore.getState().loadSprouts();
    expect(Object.keys(useStore.getState().sprouts).sort()).toEqual(["b|sp_000000000002", asking.id]);
    // going on assumptions is a skip, to home
    await useStore.getState().answerInbox(item, { skip: true });
    expect(posted.find((p) => p.path.startsWith("/api/incubator/answer"))).toEqual({ path: `/api/incubator/answer?id=${asking.id}`, body: { skip: true } });
    // and b's goes to b, with the id b knows
    await useStore.getState().answerInbox(bItem, { skip: true });
    expect(postedB.find((p) => p.path.startsWith("/api/incubator/answer"))).toEqual({ path: "/api/incubator/answer?id=sp_000000000002", body: { skip: true } });
    s = useStore.getState();
    expect(s.sprouts[asking.id]?.status).toBe("queued");
    expect(s.sprouts["b|sp_000000000002"]?.status).toBe("queued");
    // a's stages are off, so its queued project waits on you and says why;
    // b's runner answers, so b's waits its turn with no item (FR-062)
    expect(inboxItems(s).filter((i) => i.source === "sprout").map((i) => [i.id, i.kind, i.detail])).toEqual([[asking.id, "held", "stages need the stage runner"]]);
    expect(s.feed.some((l) => l.kind === "incubator" && l.text === "waiting its turn for research")).toBe(true);
    useStore.getState().applyEvent({ type: "incubator-gone", id: asking.id });
    expect(Object.keys(useStore.getState().sprouts)).toEqual(["b|sp_000000000002"]);
    // a project started on b goes to b and comes back under b's name
    const form = new FormData();
    form.append("text", "a new idea");
    const started = await useStore.getState().createSprout(form, "b");
    expect(postedB.some((p) => p.path === "/api/incubator")).toBe(true);
    expect(posted.some((p) => p.path === "/api/incubator")).toBe(false);
    expect(started.id).toBe("b|sp_000000000003");
    expect(useStore.getState().sprouts["b|sp_000000000003"]?.status).toBe("queued");
    // hiding b takes its sprouts and its stages off the page
    useStore.getState().hideBackend("b", true);
    expect(useStore.getState().sprouts).toEqual({});
    expect(Object.keys(useStore.getState().stages)).toEqual(["a"]);
    useStore.getState().hideBackend("b", false);
  });

  test("a scan from b prunes only b's panels", async () => {
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }),
      backendAnswers(scanOf("/b", [repo("proj")]), []),
    );
    await settle();
    useStore.setState({ panels: ["proj", "b|proj"], activePanel: "b|proj" });
    const bScan = { ...scanOf("/b", []), sources: [source("b|launch", "launch")] };
    useStore.getState().applyEvent({ type: "scan", result: bScan }, "b");
    const s = useStore.getState();
    expect(s.panels).toEqual(["proj"]);
    expect(s.activePanel).toBe("proj");
    expect(s.repos.map((r) => r.id)).toEqual(["proj"]);
    expect(s.root).toBe("/a");
  });

  test("a home scan keeps the waiting on you panel, its width and its folds, and it takes no bench", async () => {
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), backendAnswers(scanOf("/b", [repo("proj")]), []));
    await settle();
    useStore.getState().openPanel("proj");
    useStore.getState().openPanel(WAITING_PANEL);
    useStore.getState().foldSections(WAITING_PANEL, true);
    useStore.setState((s) => ({ panelWidths: { ...s.panelWidths, [WAITING_PANEL]: 600 } }));
    useStore.getState().applyEvent({ type: "scan", result: { ...scanOf("/a", [repo("proj")]), scannedAt: 3 } });
    let s = useStore.getState();
    expect(s.panels).toContain(WAITING_PANEL);
    expect(s.panelWidths[WAITING_PANEL]).toBe(600);
    expect(sectionsFor(s.closedSections, WAITING_PANEL)).toEqual(expect.arrayContaining(["inbox", "repos", "failed"]));
    useStore.getState().bringProject(WAITING_PANEL);
    s = useStore.getState();
    expect(s.panels).toContain(WAITING_PANEL);
    expect(s.front).toBeNull();
    useStore.getState().closePanel(WAITING_PANEL);
    expect(useStore.getState().panels).not.toContain(WAITING_PANEL);
  });

  test("a repo leaving the scan drops its popped slot, and only that backend's", async () => {
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), backendAnswers(scanOf("/b", [repo("proj")]), []));
    await settle();
    useStore.setState({ popped: { proj: 0, "b|proj": 1, "b|gone": 2 } });
    // an event's ids come already qualified, as the stream hands them over
    useStore.getState().applyEvent({ type: "scan", result: { ...scanOf("/b", [repo("b|proj")]), sources: [source("b|launch", "launch")] } }, "b");
    expect(useStore.getState().popped).toEqual({ proj: 0, "b|proj": 1 });
    useStore.setState({ popped: {} });
  });

  test("a repo leaving the scan drops its loaded tasks and the server answers for the top bar list", async () => {
    const t = (repoId: string) => ({ name: "dev", cmd: "x", repoId, source: "detected" as const, termId: "0".repeat(32), status: "running" as const, live: true, restarts: 0, viewers: [] });
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }),
      backendAnswers(scanOf("/b", [repo("proj")]), [], {
        "/api/tasks": [{ ...t("proj"), gone: "repo" }],
      }),
    );
    await settle();
    useStore.setState({ tasks: { proj: [t("proj")], "b|proj": [t("b|proj")] }, taskErrors: { "b|proj": ["x"] }, taskAll: [t("proj"), t("b|proj")] });
    useStore.getState().applyEvent({ type: "scan", result: { ...scanOf("/b", []), sources: [source("b|launch", "launch")] } }, "b");
    const s = useStore.getState();
    expect(Object.keys(s.tasks)).toEqual(["proj"]);
    expect(s.taskErrors).toEqual({});
    await settle();
    // the server still lists b's task, marked gone, and it stays for the popover
    const all = useStore.getState().taskAll.filter((x) => x.repoId === "b|proj");
    expect(all.map((x) => x.gone)).toEqual(["repo"]);
  });

  test("a backend that has not answered keeps its panels and its saved shell tabs", async () => {
    const store = new Map<string, string>();
    g.localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    };
    const bTab = { id: `b|${"a".repeat(32)}`, repoId: "b|x", name: "x", path: "/dev/x", place: "strip" };
    store.set("canopy.layout", JSON.stringify({ panels: ["proj", "b|x"], terms: [bTab] }));
    useStore.setState({ panels: ["proj", "b|x"] });
    // b's answers never come
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), () => new Promise(() => {}));
    await settle();
    useStore.getState().applyEvent({ type: "scan", result: { ...scanOf("/a", [repo("proj")]), scannedAt: 2 } });
    const s = useStore.getState();
    expect(s.panels).toEqual(["proj", "b|x"]);
    // home's panel opens a shell of its own; the other backend's tab stays parked
    expect(s.terms.map((t) => t.repoId)).toEqual(["proj"]);
    expect(s.parkedTerms.map((t) => t.id)).toEqual([bTab.id]);
    expect(layoutOf(s).terms.map((t) => t.id).filter((id) => id.includes("|"))).toEqual([bTab.id]);
    const saved = JSON.parse(store.get("canopy.layout") ?? "{}") as { terms?: { id: string }[]; panels?: string[] };
    // besides the shell home's open panel starts for itself
    expect(saved.terms?.map((t) => t.id).filter((id) => id.includes("|"))).toEqual([bTab.id]);
    expect(saved.panels).toEqual(["proj", "b|x"]);
  });

  test("b's parked tab comes in once b answers with its shell", async () => {
    const store = new Map<string, string>();
    g.localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    };
    const plain = "a".repeat(32);
    const bTab = { id: `b|${plain}`, repoId: "b|x", name: "x", path: "/dev/x", place: "strip" };
    store.set("canopy.layout", JSON.stringify({ terms: [bTab] }));
    const held = { id: plain, repoId: "x", path: "/dev/x", place: "strip", attached: false, viewers: [], startedAt: 1 };
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }),
      backendAnswers(scanOf("/b", [repo("x")]), [], { "/api/terms": [held] }),
    );
    await settle();
    const s = useStore.getState();
    expect(s.terms.map((t) => t.id)).toEqual([bTab.id]);
    expect(s.parkedTerms).toEqual([]);
    expect(s.shells.map((t) => t.id)).toEqual([bTab.id]);
  });

  test("b not answering marks it offline, a sign-in page marks it signin, home stays online", async () => {
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), () => {
      throw new Error("down");
    });
    await settle();
    expect(connOf(useStore.getState(), "b").status.state).toBe("offline");
    expect(connOf(useStore.getState(), "a").status.state).toBe("online");
    expect(isOnline(useStore.getState(), "a")).toBe(true);
    expect(isOnline(useStore.getState(), "b")).toBe(false);

    globalThis.fetch = stubFetch(
      backendAnswers(scanOf("/a", [repo("proj")]), []),
      () => new Response(JSON.stringify({ error: "sign in", login: "https://gate.test/login" }), { status: 401 }),
      calls,
    );
    await useStore.getState().retryBackend("b");
    await settle();
    const b = connOf(useStore.getState(), "b").status;
    expect(b.state).toBe("signin");
    expect(b.login).toBe("https://gate.test/login");
    expect(connOf(useStore.getState(), "a").status.state).toBe("online");
  });

  test("a backend's token rides to that backend alone", async () => {
    g.location = { origin: "http://a.test", protocol: "http:", host: "a.test", href: "http://a.test/", search: "" };
    const kept = new Map([["canopy.token.http://a.test", "cnp_page_a"]]);
    g.localStorage = { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) };
    const sent: [string, string | null][] = [];
    const heard = (who: string, answers: Answer): Answer => (path, init) => {
      sent.push([who, new Headers(init?.headers).get("x-canopy-token")]);
      return answers(path, init);
    };
    const auth = { mode: "log", refused: { count: 0, recent: [] }, callers: [], pending: [], you: "page", youId: "c1" };
    await start(
      heard("a", backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/auth": auth })),
      heard("b", backendAnswers(scanOf("/b", [repo("x")]), [])),
    );
    await settle();
    await api.rescan("b").catch(() => {});
    await api.rescan("a").catch(() => {});
    const a = sent.filter(([w]) => w === "a");
    const b = sent.filter(([w]) => w === "b");
    expect(a.length).toBeGreaterThan(0);
    expect(b.length).toBeGreaterThan(0);
    expect(a.every(([, t]) => t === "cnp_page_a")).toBe(true);
    expect(b.every(([, t]) => t === null)).toBe(true);
    expect(useStore.getState().authByBackend["a"]?.you).toBe("page");
  });

  /* ---------- people (FR-074) ---------- */

  const INVITE = `cnv_${"a".repeat(24)}`;
  const person = (id: string, name: string, role: Role, extra: Partial<PersonHere> = {}): PersonHere => ({ id, name, role, teams: [], created: 1, devices: [], at: [], invited: 0, ...extra });
  /** a page at `search`, with what its storage holds and every URL its history was handed */
  function pageAt(search: string, kept = new Map<string, string>()): { kept: Map<string, string>; replaced: string[]; done: () => void } {
    const h = globalThis as unknown as { history?: unknown };
    const replaced: string[] = [];
    g.location = { origin: "http://a.test", protocol: "http:", host: "a.test", href: `http://a.test/${search}`, search };
    g.localStorage = { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) };
    h.history = { state: null, replaceState: (_s: unknown, _t: string, url: string) => void replaced.push(url) };
    return { kept, replaced, done: () => delete h.history };
  }

  test("an invite in the link is traded before the first read, leaves the URL, and the page loads as that person", async () => {
    const page = pageAt(`?view=people&join=${INVITE}`);
    try {
      const sent: [string, string | null][] = [];
      const answers = backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": { self: "a", backends: [] }, "/api/auth/join": { token: "cnp_page_avery", person: "Avery" } });
      await start(
        (path, init) => {
          sent.push([path.split("?")[0] ?? "", new Headers(init?.headers).get("x-canopy-token")]);
          if (path === "/api/auth/join") expect(JSON.parse(String(init?.body))).toMatchObject({ code: INVITE, kind: "page" });
          return answers(path, init);
        },
        () => {
          throw new Error("b asked");
        },
      );
      await settle();
      expect(sent[0]).toEqual(["/api/auth/join", null]);
      expect(sent.slice(1).every(([, token]) => token === "cnp_page_avery")).toBe(true);
      expect(page.replaced).toEqual(["/?view=people"]);
      expect(page.kept.get("canopy.token.http://a.test")).toBe("cnp_page_avery");
      expect(useStore.getState().joined).toEqual({ ok: true, words: "Signed in as Avery." });
    } finally {
      page.done();
    }
  });

  test("a page the backend already knows keeps its session and leaves the invite unused", async () => {
    const page = pageAt(`?join=${INVITE}`, new Map([["canopy.token.http://a.test", "cnp_page_eric"]]));
    try {
      const auth = { mode: "enforce", refused: { count: 0, recent: [] }, callers: [], pending: [], you: "page", youId: "c1", person: { id: "owner", name: "Eric", role: "owner" }, rights: ["read", "admin"] };
      await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": { self: "a", backends: [] }, "/api/auth": auth }), () => {
        throw new Error("b asked");
      });
      await settle();
      expect(calls).not.toContain("/api/auth/join");
      expect(page.replaced).toEqual(["/"]);
      expect(page.kept.get("canopy.token.http://a.test")).toBe("cnp_page_eric");
      expect(useStore.getState().joined?.ok).toBe(false);
      expect(useStore.getState().joined?.words).toContain("already signed in as Eric");
    } finally {
      page.done();
    }
  });

  test("an invite the backend refuses says why and leaves the page as it was", async () => {
    const page = pageAt(`?join=${INVITE}`);
    try {
      const refused = new Response(JSON.stringify({ error: "that invite is not known, or was used or has run out" }), { status: 403 });
      await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": { self: "a", backends: [] }, "/api/auth/join": refused }), () => {
        throw new Error("b asked");
      });
      await settle();
      expect(page.kept.has("canopy.token.http://a.test")).toBe(false);
      expect(useStore.getState().joined?.ok).toBe(false);
      expect(useStore.getState().joined?.words).toContain("was used or has run out");
      expect(useStore.getState().loaded).toBe(true);
    } finally {
      page.done();
    }
  });

  test("the page tells each backend which of its repos are open, once per change", async () => {
    const roster = { people: [person("owner", "Eric", "owner")], teams: [], invites: [] };
    const said: unknown[] = [];
    const answers = backendAnswers(scanOf("/a", [repo("proj"), repo("other")]), [], { "/api/backends": { self: "a", backends: [] }, "/api/people": roster });
    await start(
      (path, init) => {
        if (path === "/api/people/at") said.push(JSON.parse(String(init?.body)).repos);
        return answers(path, init);
      },
      () => {
        throw new Error("b asked");
      },
    );
    await settle();
    expect(said).toEqual([]);
    useStore.getState().openRepo("proj");
    await settle();
    expect(said).toEqual([["proj"]]);
    // a people event that moves nothing here says nothing again
    useStore.getState().applyEvent({ type: "people", people: roster.people, teams: [] });
    await settle();
    expect(said).toEqual([["proj"]]);
    useStore.getState().closePanel("proj");
    await settle();
    expect(said).toEqual([["proj"], []]);
  });

  test("my teams only keeps the repos under the person's team folders, and counts as a filter", async () => {
    await start(backendAnswers(scanOf("/a", [repo("rio", { path: "/srv/rio/app" }), repo("other", { path: "/srv/other" })]), [], { "/api/backends": { self: "a", backends: [] } }), () => {
      throw new Error("b asked");
    });
    await settle();
    const team = { id: "t-aaaaaaaa", name: "Rio", folders: ["/srv/rio"], created: 1 };
    const auth: BackendAuth = { mode: "enforce", refused: { count: 0, recent: [] }, callers: [], pending: [], you: "page", youId: "c1", hasToken: true, needed: false, person: { id: "p-aaaaaaaa", name: "Avery", role: "member" }, rights: ["read", "plan", "operate"] };
    useStore.setState({
      people: { a: { people: [person("owner", "Eric", "owner"), person("p-aaaaaaaa", "Avery", "member", { teams: ["t-aaaaaaaa"] })], teams: [team], invites: [] } },
      authByBackend: { a: auth },
    });
    useStore.getState().setFocusOnly(false);
    expect(visibleCards(useStore.getState()).map((c) => c.key).length).toBe(2);
    useStore.getState().setFocusOnly(true);
    expect(visibleRepos(useStore.getState()).map((r) => r.name)).toEqual(["rio"]);
    expect(activeFilterCount(useStore.getState())).toBe(1);
    // a person on no team with folders has no focus, and sees all there is
    useStore.setState({ authByBackend: { a: { ...auth, person: { id: "owner", name: "Eric", role: "owner" } } } });
    expect(visibleRepos(useStore.getState()).length).toBe(2);
    useStore.getState().clearFilters();
    expect(useStore.getState().focusOnly).toBe(false);
  });

  test("a refusal that names the right it wanted marks the backend's sign-in, not the gate's", async () => {
    const auth = { mode: "enforce", refused: { count: 0, recent: [] }, callers: [], pending: [], you: "none", youId: null };
    const bAnswers = backendAnswers(scanOf("/b", [repo("x")]), [], { "/api/auth": auth });
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), (path, init) =>
      init?.method === "POST" ? new Response(JSON.stringify({ error: "sign in to canopy", need: "admin" }), { status: 403 }) : bAnswers(path, init),
    );
    await settle();
    expect(useStore.getState().authByBackend["b"]).toMatchObject({ mode: "enforce", you: "none", needed: false });
    await expect(api.rescan("b")).rejects.toThrow("sign in to canopy");
    await settle();
    expect(useStore.getState().authByBackend["b"]?.needed).toBe(true);
    expect(connOf(useStore.getState(), "b").status.state).toBe("online");
    expect(connOf(useStore.getState(), "a").status.state).toBe("online");
  });

  describe("a backend that enforces and does not know this page", () => {
    const kept = new Map<string, string>();
    const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
    /** A backend under enforce: who it is and the pairing routes answer
     *  anyone, a ticket and every other route only the token `mine`. */
    const enforcing = (mine: string, answers: Answer, claims: () => Response): Answer => (path, init) => {
      const p = path.split("?")[0] ?? "";
      const token = new Headers(init?.headers).get("x-canopy-token");
      if (p === "/api/auth") return { mode: "enforce", refused: { count: 0, recent: [] }, callers: [], pending: [], you: token === mine ? "page" : "none", youId: token === mine ? "c1" : null };
      if (p === "/api/auth/pair") return { id: "p1", code: "K7QX", secret: "s3" };
      if (p === "/api/auth/claim") return claims();
      if (p === "/api/about") return { version: "0", startedAt: 1 };
      if (token !== mine) return json({ error: "this call needs the read right", need: "read" }, 401);
      if (p === "/api/auth/ticket") return { ticket: `ticket-${++minted}` };
      return answers(path, init);
    };
    let minted = 0;
    beforeEach(() => {
      kept.clear();
      minted = 0;
      setClaimEvery(5);
      g.localStorage = { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) };
    });
    const homeAnswers = backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends });
    const bAnswers = backendAnswers(scanOf("/b", [repo("x")]), []);
    const open = (): Answer => backendAnswers(scanOf("/b", [repo("x")]), []);

    test("home tells the page nothing: it shows its sign-in first, opens no stream, and loads once signed in", async () => {
      let claims: Response[] = [];
      const home = enforcing("cnp_page_a", homeAnswers, () => claims.shift() ?? json({ waiting: true }));
      await start(home, open());
      await settle();
      const s = useStore.getState();
      expect({ loaded: s.loaded, signInFirst: s.signInFirst, loadError: s.loadError }).toEqual({ loaded: false, signInFirst: true, loadError: null });
      expect(s.authByBackend[s.home]).toMatchObject({ mode: "enforce", you: "none", hasToken: false });
      expect(FakeEventSource.opened).toEqual([]);
      // one refused read was enough: the rest of the load is not asked for
      const homeReads = calls.filter((u) => u.startsWith("/api/")).map((u) => u.split("?")[0]);
      expect(homeReads.filter((u) => u !== "/api/auth")).toEqual(["/api/backends"]);
      // signing in is asked of the home backend by the name the page has for it
      claims = [json({ token: "cnp_page_a" })];
      await useStore.getState().signIn(useStore.getState().home);
      expect(kept.get("canopy.token.")).toBe("cnp_page_a");
      expect(useStore.getState().authByBackend[useStore.getState().home]?.you).toBe("page");
      // the app loads again on that (App's effect); here by hand
      cleanup?.();
      cleanup = await useStore.getState().init();
      await settle();
      const after = useStore.getState();
      expect({ loaded: after.loaded, signInFirst: after.signInFirst, home: after.home }).toEqual({ loaded: true, signInFirst: false, home: "a" });
      // and its stream is dialled with a ticket its token asked for
      const stream = FakeEventSource.opened.find((e) => e.url.startsWith("/api/events"));
      expect(stream?.url).toContain("ticket=ticket-");
    });

    test("a token the home backend no longer knows is forgotten, and the page signs in again", async () => {
      kept.set("canopy.token.", "cnp_page_old");
      await start(enforcing("cnp_page_a", homeAnswers, () => json({ waiting: true })), open());
      await settle();
      expect(useStore.getState().signInFirst).toBe(true);
      expect(kept.has("canopy.token.")).toBe(false);
      expect(useStore.getState().authByBackend[useStore.getState().home]).toMatchObject({ you: "none", hasToken: false });
    });

    test("a home that does not answer is still a load error, not a sign-in", async () => {
      await start(() => {
        throw new Error("down");
      }, open());
      await settle();
      const s = useStore.getState();
      expect(s.signInFirst).toBe(false);
      expect(s.loadError).not.toBeNull();
    });

    test("another backend that tells the page nothing waits for its sign-in instead of trying on a timer, and loads when it lands", async () => {
      setRetryFirst(5);
      let claims: Response[] = [];
      const b = enforcing("cnp_page_b", bAnswers, () => claims.shift() ?? json({ waiting: true }));
      await start(homeAnswers, b);
      await settle(60);
      const reads = () => calls.filter((u) => u.startsWith("http://b.test/api/")).map((u) => u.slice("http://b.test".length).split("?")[0]);
      const treeReads = () => reads().filter((u) => u === "/api/tree").length;
      // with no token for it the page asks only who it is taken for: a board
      // read would be refused, and would fill the backend's refused list
      expect(new Set(reads())).toEqual(new Set(["/api/auth"]));
      // it answered, so it is online; what is missing is the sign-in
      expect(connOf(useStore.getState(), "b").status.state).toBe("online");
      expect(wantsSignIn(useStore.getState().authByBackend["b"])).toBe(true);
      expect(FakeEventSource.opened.some((e) => e.url.startsWith("http://b.test"))).toBe(false);
      expect(useStore.getState().repos.some((r) => r.id === "b|x")).toBe(false);
      claims = [json({ token: "cnp_page_b" })];
      await useStore.getState().signIn("b");
      await settle();
      expect(treeReads()).toBe(1);
      expect(connOf(useStore.getState(), "b").status.state).toBe("online");
      expect(useStore.getState().repos.some((r) => r.id === "b|x")).toBe(true);
      expect(FakeEventSource.opened.find((e) => e.url.startsWith("http://b.test/api/events"))?.url).toContain("ticket=ticket-");
    });

    test("another backend that no longer knows this page's token is read once, forgets it, and waits for the sign-in", async () => {
      setRetryFirst(5);
      kept.set("canopy.token.http://b.test", "cnp_page_old");
      await start(homeAnswers, enforcing("cnp_page_b", bAnswers, () => json({ waiting: true })));
      await settle(60);
      const treeReads = calls.filter((u) => u.split("?")[0] === "http://b.test/api/tree").length;
      expect(treeReads).toBe(1);
      expect(kept.has("canopy.token.http://b.test")).toBe(false);
      expect(connOf(useStore.getState(), "b").status.state).toBe("online");
      expect(wantsSignIn(useStore.getState().authByBackend["b"])).toBe(true);
      expect(FakeEventSource.opened.some((e) => e.url.startsWith("http://b.test"))).toBe(false);
    });

    test("each dial of the stream asks for a ticket of its own, and a ticketed stream that drops is dialled again by the page, not the browser", async () => {
      kept.set("canopy.token.http://b.test", "cnp_page_b");
      await start(homeAnswers, enforcing("cnp_page_b", bAnswers, () => json({ waiting: true })));
      await settle();
      const streams = () => FakeEventSource.opened.filter((e) => e.url.startsWith("http://b.test/api/events"));
      expect(streams().map((e) => new URL(e.url).searchParams.get("ticket"))).toEqual(["ticket-1"]);
      const first = streams()[0];
      // the browser would retry the same address, whose ticket is spent
      first?.onerror?.();
      expect(first?.closed).toBe(true);
      for (let i = 0; i < 40 && streams().length < 2; i++) await settle(50);
      expect(streams().map((e) => new URL(e.url).searchParams.get("ticket"))).toEqual(["ticket-1", "ticket-2"]);
      // home enforces nothing here and holds no token: its stream goes bare
      expect(FakeEventSource.opened.find((e) => e.url.startsWith("/api/events"))?.url).not.toContain("ticket=");
    });

    test("a token another window forgot leaves this one taken for nobody: its stream stops asking for tickets and the sign-in shows", async () => {
      setStreamWaits(5, 5);
      kept.set("canopy.token.http://b.test", "cnp_page_b");
      let mine = "cnp_page_b";
      await start(homeAnswers, (path, init) => enforcing(mine, bAnswers, () => json({ waiting: true }))(path, init));
      await settle();
      const tickets = () => calls.filter((u) => u.split("?")[0] === "http://b.test/api/auth/ticket").length;
      expect(tickets()).toBe(1);
      expect(useStore.getState().authByBackend["b"]?.you).toBe("page");
      // another window revoked the token and forgot it, then b's stream drops
      mine = "cnp_page_other";
      kept.delete("canopy.token.http://b.test");
      FakeEventSource.opened.find((e) => e.url.startsWith("http://b.test/api/events"))?.onerror?.();
      await settle(150);
      // one refused ask, then the page waits on its own storage
      expect(tickets()).toBe(2);
      expect(useStore.getState().authByBackend["b"]).toMatchObject({ you: "none", hasToken: false, youId: null });
      expect(wantsSignIn(useStore.getState().authByBackend["b"])).toBe(true);
    });

    test("a refused call that carried a token a sign-in has since replaced forgets nothing", async () => {
      kept.set("canopy.token.http://b.test", "cnp_page_b");
      let release = () => {};
      const gate = new Promise<void>((r) => {
        release = r;
      });
      let held = false;
      const b = enforcing("cnp_page_b", bAnswers, () => json({ waiting: true }));
      await start(homeAnswers, (path, init) => ((path.split("?")[0] ?? "") === "/api/fleets" && held ? gate.then(() => json({ error: "this call needs the read right", need: "read" }, 401)) : b(path, init)));
      await settle();
      held = true;
      const read = api.fleets("b").catch(() => null);
      await settle();
      kept.set("canopy.token.http://b.test", "cnp_page_new");
      release();
      await read;
      expect(kept.get("canopy.token.http://b.test")).toBe("cnp_page_new");
      expect(useStore.getState().authByBackend["b"]).toMatchObject({ you: "page", hasToken: true });
    });

    test("a sign-in in another window loads a backend that stopped at its sign-in here", async () => {
      await start(homeAnswers, enforcing("cnp_page_b", bAnswers, () => json({ waiting: true })));
      await settle(60);
      const treeReads = () => calls.filter((u) => u.split("?")[0] === "http://b.test/api/tree").length;
      expect(treeReads()).toBe(0);
      expect(wantsSignIn(useStore.getState().authByBackend["b"])).toBe(true);
      // a key that is no token's changes nothing
      tokenChanged("canopy.layout");
      await settle();
      expect(treeReads()).toBe(0);
      kept.set("canopy.token.http://b.test", "cnp_page_b");
      tokenChanged("canopy.token.http://b.test");
      await settle();
      expect(treeReads()).toBe(1);
      expect(useStore.getState().repos.some((r) => r.id === "b|x")).toBe(true);
      expect(useStore.getState().authByBackend["b"]?.you).toBe("page");
      expect(FakeEventSource.opened.find((e) => e.url.startsWith("http://b.test/api/events"))?.url).toContain("ticket=ticket-");
      // and a sign-out there is a sign-in chip here
      kept.delete("canopy.token.http://b.test");
      tokenChanged("canopy.token.http://b.test");
      await settle();
      expect(useStore.getState().authByBackend["b"]).toMatchObject({ you: "none", hasToken: false });
    });

    test("a backend from before stream tickets answers 400 to the ask, and its stream is dialled bare", async () => {
      kept.set("canopy.token.http://b.test", "cnp_page_b");
      const older: Answer = (path, init) => ((path.split("?")[0] ?? "") === "/api/auth/ticket" ? json({ error: `for is "term" or "helper"` }, 400) : bAnswers(path, init));
      await start(homeAnswers, older);
      await settle();
      const stream = FakeEventSource.opened.find((e) => e.url.startsWith("http://b.test/api/events"));
      expect(stream).toBeDefined();
      expect(stream?.url).not.toContain("ticket=");
    });
  });

  describe("signing in to b", () => {
    const kept = new Map<string, string>();
    const B_TOKEN = "canopy.token.http://b.test";
    let claims: Response[] = [];
    let pairs = 0;
    const pairBodies: Record<string, unknown>[] = [];
    let authGate: Promise<void> | null = null;
    beforeEach(() => {
      kept.clear();
      claims = [];
      pairs = 0;
      pairBodies.length = 0;
      authGate = null;
      setClaimEvery(5);
      g.localStorage = { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) };
    });
    const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
    const bAnswers = backendAnswers(scanOf("/b", [repo("x")]), []);
    const heard: [string, string | null][] = [];
    const b: Answer = (path, init) => {
      const p = path.split("?")[0] ?? "";
      heard.push([`${init?.method ?? "GET"} ${p}`, new Headers(init?.headers).get("x-canopy-token")]);
      if (p === "/api/auth/pair") {
        pairs += 1;
        pairBodies.push(JSON.parse(String(init?.body)) as Record<string, unknown>);
        return json({ id: "p1", code: "K7QX", secret: "s3" });
      }
      if (p === "/api/auth/claim") return claims.shift() ?? json({ waiting: true });
      if (p === "/api/auth") {
        const token = new Headers(init?.headers).get("x-canopy-token");
        const body = { mode: "enforce", refused: { count: 0, recent: [] }, callers: [], pending: [], you: token === "cnp_page_b" ? "page" : "none", youId: token === "cnp_page_b" ? "c1" : null };
        return authGate ? authGate.then(() => json(body)) : body;
      }
      return bAnswers(path, init);
    };
    const go = () => start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), b);

    test("approved: the token is kept for b, the sign-in clears and b is read again", async () => {
      await go();
      await settle();
      claims = [json({ waiting: true }), json({ token: "cnp_page_b" })];
      const done = useStore.getState().signIn("b");
      await settle(2);
      expect(useStore.getState().signIns["b"]).toEqual({ state: "waiting", id: "p1", code: "K7QX" });
      await done;
      expect(kept.get(B_TOKEN)).toBe("cnp_page_b");
      expect(useStore.getState().signIns["b"]).toBeUndefined();
      expect(useStore.getState().authByBackend["b"]).toMatchObject({ you: "page", hasToken: true, needed: false });
    });

    test("signed in to home, the page reads the sweep at once, so its inbox item and Settings tab need no reload", async () => {
      const homeAnswers = backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends });
      const sweep = { items: [], settings: { on: false, cron: "0 4 * * *", spans: { shell: 1, chat: 1, run: 1, transcript: 1, pr: 1, outside: 1 }, auto: [], prs: false }, lastRun: null, swept: { shells: [], chats: [] }, ask: null };
      let homeClaims: Response[] = [];
      const home: Answer = (path, init) => {
        const p = path.split("?")[0] ?? "";
        if (p === "/api/auth/pair") return json({ id: "p9", code: "H0ME", secret: "s9" });
        if (p === "/api/auth/claim") return homeClaims.shift() ?? json({ waiting: true });
        if (p === "/api/sweep") return sweep;
        return homeAnswers(path, init);
      };
      await start(home, b);
      await settle();
      const before = calls.filter((u) => u.split("?")[0] === "/api/sweep").length;
      expect(useStore.getState().sweep).toBeNull();
      homeClaims = [json({ token: "cnp_page_a" })];
      await useStore.getState().signIn("a");
      await settle();
      expect(calls.filter((u) => u.split("?")[0] === "/api/sweep").length).toBeGreaterThan(before);
      expect(useStore.getState().sweep).toEqual(sweep);
    });

    test("to another origin the token rides on writes, /api/auth and every read the backend wants one for; a read it files open goes bare and is never preflighted", async () => {
      kept.set(B_TOKEN, "cnp_page_b");
      heard.length = 0;
      await go();
      await settle();
      await api.rescan("b").catch(() => {});
      await api.clipFile("b|c-aaaaaaaa").catch(() => {});
      await api.termScreen("b|t-1").catch(() => {});
      await api.moveTranscript("b|t-1", "s-1", "m-1").catch(() => {});
      await api.rawFile("b|proj", ".env", 1000).catch(() => {});
      const of = (call: string) => heard.filter(([c]) => c === call).map(([, t]) => t);
      // the table the backend checks is the one the page reads: only a read
      // it files open is answered without the token
      const keyed = (call: string): boolean => call === "GET /api/auth" || needs("GET", call.slice("GET ".length)) !== "open";
      const reads = heard.filter(([c]) => c.startsWith("GET "));
      expect(reads.filter(([c]) => !keyed(c)).every(([, t]) => t === null)).toBe(true);
      expect(reads.filter(([c]) => keyed(c)).every(([, t]) => t === "cnp_page_b")).toBe(true);
      // the board it loads with takes the token now, the tree first
      expect(of("GET /api/tree")).toContain("cnp_page_b");
      expect(of("GET /api/runs")).toContain("cnp_page_b");
      // what the build is stays open, so it goes bare
      expect(of("GET /api/about")).toEqual(of("GET /api/about").map(() => null));
      expect(of("GET /api/about").length).toBeGreaterThan(0);
      expect(of("GET /api/auth")).toContain("cnp_page_b");
      // reading a clip, or a clip's file, takes the operate right (FR-054)
      expect(of("GET /api/clips")).toContain("cnp_page_b");
      expect(of("GET /api/clips/file")).toEqual(["cnp_page_b"]);
      // and so does a shell's screen; a move's transcript takes the shell right
      expect(of("GET /api/terms/screen")).toEqual(["cnp_page_b"]);
      expect(of("GET /api/terms/move/transcript")).toEqual(["cnp_page_b"]);
      // and whatever is read out of a repo, a file's bytes first
      expect(of("GET /api/repos/raw")).toEqual(["cnp_page_b"]);
      expect(of("POST /api/rescan")).toEqual(["cnp_page_b"]);
      // the stream, which can send no header, asked for its ticket with it
      expect(of("POST /api/auth/ticket")).toContain("cnp_page_b");
    });

    test("a browser that will not keep the token fails the sign-in rather than leave it unkept", async () => {
      await go();
      await settle();
      g.localStorage = {
        getItem: () => null,
        setItem: () => {
          throw new Error("QuotaExceededError");
        },
        removeItem: () => {},
      };
      claims = [json({ token: "cnp_page_b" })];
      await useStore.getState().signIn("b");
      expect(useStore.getState().signIns["b"]).toEqual({ state: "failed", why: "this browser would not keep the token" });
    });

    test("denied or expired: the sign-in fails and keeps no token", async () => {
      await go();
      await settle();
      claims = [json({ error: "no such pair request" }, 404)];
      await useStore.getState().signIn("b");
      expect(useStore.getState().signIns["b"]).toEqual({ state: "failed", why: "no such pair request" });
      expect(kept.has(B_TOKEN)).toBe(false);
    });

    test("asking again after a failed sign-in renews the last pair; once signed in, the next asks fresh", async () => {
      await go();
      await settle();
      claims = [json({ error: "expired" }, 404)];
      await useStore.getState().signIn("b");
      claims = [json({ token: "cnp_page_b" })];
      await useStore.getState().signIn("b");
      expect(pairBodies.at(-1)).toMatchObject({ kind: "page", id: "p1", secret: "s3" });
      claims = [json({ token: "cnp_page_b" })];
      await useStore.getState().signIn("b");
      expect(pairBodies.at(-1)).not.toHaveProperty("id");
    });

    test("a sign-in left waiting before a reload goes on with the same request, and lets go of it once signed in", async () => {
      const held = new Map<string, string>([["canopy.pair.http://b.test", JSON.stringify({ id: "p1", secret: "s3", code: "K7QX", until: Date.now() + 60_000 })]]);
      g.sessionStorage = { getItem: (k: string) => held.get(k) ?? null, setItem: (k: string, v: string) => void held.set(k, v), removeItem: (k: string) => void held.delete(k) };
      try {
        claims = [json({ waiting: true }), json({ token: "cnp_page_b" })];
        await go();
        for (let i = 0; i < 50 && !kept.has(B_TOKEN); i++) await settle();
        expect(pairs).toBe(0);
        expect(kept.get(B_TOKEN)).toBe("cnp_page_b");
        expect(held.size).toBe(0);
      } finally {
        delete g.sessionStorage;
      }
    });

    test("a second press while one waits asks for no second pair", async () => {
      await go();
      await settle();
      claims = [json({ waiting: true }), json({ waiting: true }), json({ token: "cnp_page_b" })];
      await Promise.all([useStore.getState().signIn("b"), useStore.getState().signIn("b")]);
      expect(pairs).toBe(1);
    });

    test("a token b no longer knows is forgotten; one kept while the read was out stays", async () => {
      kept.set(B_TOKEN, "cnp_dead");
      await go();
      await settle();
      expect(kept.has(B_TOKEN)).toBe(false);
      expect(useStore.getState().authByBackend["b"]).toMatchObject({ you: "none", hasToken: false });

      // a read that went out with no token, answered after a sign-in kept one
      let open = () => {};
      authGate = new Promise<void>((r) => {
        open = r;
      });
      const read = useStore.getState().loadAuth("b");
      kept.set(B_TOKEN, "cnp_page_b");
      open();
      await read;
      expect(kept.get(B_TOKEN)).toBe("cnp_page_b");
      expect(useStore.getState().authByBackend["b"]?.hasToken).toBe(true);
    });
  });

  test("a backend down at load comes in by itself once it answers", async () => {
    setRetryFirst(15);
    let up = false;
    const bAnswers = backendAnswers(scanOf("/b", [repo("proj")]), []);
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), (path) => {
      if (!up) throw new Error("down");
      return bAnswers(path);
    });
    await settle();
    expect(connOf(useStore.getState(), "b").status.state).toBe("offline");
    up = true;
    // tries so far waited 15, 30, 60ms; the next lands within 120ms
    await settle(300);
    const s = useStore.getState();
    expect(connOf(s, "b").status.state).toBe("online");
    expect(s.repos.map((r) => r.id)).toEqual(["proj", "b|proj"]);
    // online, it stops trying: no more tree reads at b
    const reads = calls.filter((u) => u.startsWith("http://b.test/api/tree")).length;
    await settle(200);
    expect(calls.filter((u) => u.startsWith("http://b.test/api/tree")).length).toBe(reads);
  });

  test("a hidden backend is not tried again", async () => {
    setRetryFirst(15);
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), () => {
      throw new Error("down");
    });
    await settle();
    useStore.getState().hideBackend("b", true);
    const asked = calls.filter((u) => u.startsWith("http://b.test")).length;
    expect(asked).toBeGreaterThan(0);
    await settle(200);
    expect(calls.filter((u) => u.startsWith("http://b.test")).length).toBe(asked);
  });

  test("agentFor resolves through the repo's own backend's routing", async () => {
    const deep = { ...DEFAULT_AGENT, model: "opus" } as AgentSettings;
    const review = { ...DEFAULT_AGENT, harness: "codex", model: "gpt-5.5" } as AgentSettings;
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], {
        "/api/backends": twoBackends,
        "/api/agents": { profiles: { deep }, roles: { chat: { profile: "deep" } }, repos: {} },
      }),
      backendAnswers(scanOf("/b", [repo("proj")]), [], {
        "/api/agents": { profiles: { review }, roles: {}, repos: { "/dev/proj": { all: { profile: "review" } } } },
      }),
    );
    await settle();
    const s = useStore.getState();
    const home = s.repos.find((r) => r.id === "proj");
    const there = s.repos.find((r) => r.id === "b|proj");
    if (!home || !there) throw new Error("repos missing");
    expect(agentFor(s, home)).toEqual(DEFAULT_AGENT);
    expect(agentFor(s, home, "chat")).toEqual(deep);
    expect(agentFor(s, there)).toEqual(review);
    // b's repo pick covers its chats too, codex and all
    expect(agentFor(s, there, "chat")).toEqual(review);
  });

  test("agentFor reads an older backend's plain settings as the repo's pick", async () => {
    const quick = { ...DEFAULT_AGENT, model: "haiku" } as AgentSettings;
    const slow = { ...DEFAULT_AGENT, model: "opus" } as AgentSettings;
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends, "/api/agents": { "/dev/proj": quick } }),
      backendAnswers(scanOf("/b", [repo("proj")]), [], { "/api/agents": { "/dev/proj": slow } }),
    );
    await settle();
    const s = useStore.getState();
    const home = s.repos.find((r) => r.id === "proj");
    const there = s.repos.find((r) => r.id === "b|proj");
    if (!home || !there) throw new Error("repos missing");
    expect(agentFor(s, home)).toEqual(quick);
    expect(agentFor(s, there)).toEqual(slow);
  });

  test("a shell opened at b's repo is b's", async () => {
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }),
      backendAnswers(scanOf("/b", [repo("proj")]), []),
    );
    await settle();
    useStore.getState().openTerm("b|proj", "strip");
    const tab = useStore.getState().terms.at(-1);
    expect(tab?.id.startsWith("b|")).toBe(true);
    expect(tab?.id.length).toBe(34);
    expect(tab?.repoId).toBe("b|proj");
  });

  test("hiding b drops its slice and parks its tabs; showing it connects again", async () => {
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }),
      backendAnswers(scanOf("/b", [repo("proj")]), [runOf("r1", "proj")]),
    );
    await settle();
    useStore.getState().openTerm("b|proj", "strip");
    const tab = useStore.getState().terms.at(-1);
    useStore.getState().hideBackend("b", true);
    let s = useStore.getState();
    expect(s.repos.map((r) => r.id)).toEqual(["proj"]);
    expect(Object.keys(s.runs)).toEqual([]);
    expect(s.terms).toEqual([]);
    expect(s.parkedTerms.map((t) => t.id)).toEqual([tab?.id ?? ""]);
    expect(s.backendOrder).toEqual(["a"]);
    expect(s.settings.hiddenBackends).toEqual(["b"]);
    expect(FakeEventSource.opened.find((e) => e.url.startsWith("http://b.test"))?.closed).toBe(true);
    useStore.getState().hideBackend("b", false);
    await settle();
    s = useStore.getState();
    expect(s.backendOrder).toEqual(["a", "b"]);
    expect(s.repos.map((r) => r.id)).toEqual(["proj", "b|proj"]);
    expect(s.settings.hiddenBackends).toEqual([]);
  });

  test("an answer that lands after b is hidden does not bring b back", async () => {
    const pending: Array<(body: unknown) => void> = [];
    const later = () =>
      new Promise<Response>((resolve) => {
        pending.push((body) => resolve(new Response(JSON.stringify(body), { status: 200 })));
      });
    const b = backendAnswers(scanOf("/b", [repo("proj")]), [runOf("r1", "proj")]);
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), (path, init) => {
      const p = path.split("?")[0] ?? "";
      if (p === "/api/about" || p === "/api/history" || p === "/api/peers") return later();
      return b(path, init);
    });
    await settle();
    expect(useStore.getState().repos.map((r) => r.id)).toEqual(["proj", "b|proj"]);
    expect(pending.length).toBe(3);
    useStore.getState().hideBackend("b", true);
    for (const answer of pending) answer({ available: false, reason: "late", fetchedAt: 1, version: "0", startedAt: 1, self: null, peers: [], seen: [], sync: "on" });
    await settle();
    // the stream's last word, sent before the hide
    useStore.getState().applyEvent({ type: "scan", result: { ...scanOf("/b", [repo("b|proj", { source: "b|launch" })]), scannedAt: 2 } }, "b");
    const s = useStore.getState();
    expect(s.conns["b"]).toBeUndefined();
    expect(s.histories["b"]).toBeUndefined();
    expect(s.repos.map((r) => r.id)).toEqual(["proj"]);
    expect(s.backendOrder).toEqual(["a"]);
  });

  test("home cannot be hidden", async () => {
    await start(backendAnswers(scanOf("/a", [repo("proj")]), [], { "/api/backends": twoBackends }), backendAnswers(scanOf("/b", []), []));
    await settle();
    useStore.getState().hideBackend("a", true);
    expect(useStore.getState().backendOrder).toEqual(["a", "b"]);
  });

  test("a failed registry read still parks the tabs and keeps the panels of a backend it had named", async () => {
    const store = new Map<string, string>();
    g.localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    };
    const bTab = { id: `b|${"c".repeat(32)}`, repoId: "b|x", name: "x", path: "/dev/x", place: "strip" };
    store.set("canopy.layout", JSON.stringify({ terms: [bTab] }));
    useStore.setState({ panels: ["proj", "b|x"], settings: { ...pristine.settings, backends: twoBackends.backends } });
    await start(
      backendAnswers(scanOf("/home", [repo("proj")]), [], {
        "/api/backends": new Response("{}", { status: 500 }),
      }),
      () => {
        throw new Error("b asked");
      },
    );
    useStore.getState().applyEvent({ type: "scan", result: { ...scanOf("/home", [repo("proj")]), scannedAt: 2 } });
    const s = useStore.getState();
    expect(s.backendOrder).toEqual(["home"]);
    expect(s.panels).toEqual(["proj", "b|x"]);
    expect(s.parkedTerms.map((t) => t.id)).toEqual([bTab.id]);
    const saved = JSON.parse(store.get("canopy.layout") ?? "{}") as { terms?: { id: string }[] };
    // besides the shell home's open panel starts for itself
    expect(saved.terms?.map((t) => t.id).filter((id) => id.includes("|"))).toEqual([bTab.id]);
  });

  test("a server with no backends route is home alone", async () => {
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], {
        "/api/backends": new Response(JSON.stringify({ error: "not found" }), { status: 404 }),
      }),
      () => {
        throw new Error("b asked");
      },
    );
    const s = useStore.getState();
    expect(s.home).toBe("home");
    expect(s.backendOrder).toEqual(["home"]);
    expect(s.loaded).toBe(true);
  });

  test("a fleet that starts on a and fails on b keeps a's fleet and drops only a's repo from the pick", async () => {
    // two unrelated repos, one per backend (not two checkouts of one card),
    // so both are their own visible, pickable repo
    const bFleet: Answer = (path) => {
      if ((path.split("?")[0] ?? "") === "/api/fleet") throw new Error("b did not answer");
      return backendAnswers(scanOf("/b", [repo("other")]), [])(path);
    };
    await start(
      backendAnswers(scanOf("/a", [repo("proj")]), [], {
        "/api/backends": twoBackends,
        "/api/fleet": { id: "f1", workflow: "w", verb: "w", note: "", repos: [{ repoId: "proj" }], status: "working", startedAt: 1 },
      }),
      bFleet,
    );
    await settle();
    useStore.setState({ selecting: true, selected: ["proj", "b|other"] });
    await expect(useStore.getState().startFleet("w", "")).rejects.toThrow();
    const s = useStore.getState();
    expect(s.fleets["f1"]?.repos.map((r) => r.repoId)).toEqual(["proj"]);
    expect(s.selected).toEqual(["b|other"]);
    // the failed backend left selecting on, so the plan can retry just what
    // did not start
    expect(s.selecting).toBe(true);
  });
});

/* ---------- cards ---------- */

describe("cards over several backends", () => {
  const pristine = useStore.getState();
  const conn = (name: string, state: "online" | "offline") => ({ ...connOf(pristine, "none"), name, status: { state } });
  const two = (bState: "online" | "offline" = "online") => {
    setRegistry("a", ["a", "b"]);
    useStore.setState({
      home: "a",
      backendOrder: ["a", "b"],
      conns: { a: conn("a", "online"), b: conn("b", bState) },
      repos: [repo("proj"), repo("other"), repo("b|proj")],
    });
  };
  afterEach(() => {
    setRegistry("", []);
    useStore.setState(pristine, true);
  });

  test("one lead per card: home's, b's once preferred, home's again when b goes offline", () => {
    two();
    const ids = () => visibleRepos(useStore.getState()).map((r) => r.id);
    expect(ids()).toEqual(["proj", "other"]);
    expect(visibleCards(useStore.getState()).map((c) => c.checkouts.map((r) => r.id))).toEqual([["proj", "b|proj"], ["other"]]);
    useStore.getState().setCheckoutPref("rel:proj", "b");
    expect(ids()).toEqual(["b|proj", "other"]);
    useStore.setState({ conns: { ...useStore.getState().conns, b: conn("b", "offline") } });
    expect(ids()).toEqual(["proj", "other"]);
  });

  test("the same state gives the same arrays and the same cards", () => {
    two();
    const s = useStore.getState();
    const repos = visibleRepos(s);
    const cards = visibleCards(s);
    expect(visibleRepos(s)).toBe(repos);
    expect(visibleCards(s)).toBe(cards);
    useStore.setState({ filter: s.filter });
    expect(visibleRepos(useStore.getState())).toBe(repos);
    expect(visibleCards(useStore.getState())).toBe(cards);
    // a change to one repo leaves the other cards as they were
    const other = s.repos.find((r) => r.id === "other") as Repo;
    useStore.setState({ repos: s.repos.map((r) => (r.id === "other" ? { ...other, name: "renamed" } : r)) });
    const next = visibleCards(useStore.getState());
    expect(next).not.toBe(cards);
    expect(next[0]).toBe(cards[0]);
    expect(next[1]).not.toBe(cards[1]);
    expect(cardOf(useStore.getState(), "b|proj")).toBe(cards[0]);
  });

  test("a text filter matches the plain id, never the prefix", () => {
    two();
    useStore.setState({ filter: "b|" });
    expect(visibleRepos(useStore.getState())).toEqual([]);
    useStore.setState({ filter: "proj" });
    expect(visibleRepos(useStore.getState()).map((r) => r.id)).toEqual(["proj"]);
  });

  test("with one backend the board is the filtered repos, element for element", () => {
    const repos = [repo("x"), repo("y", { status: { branch: "dev", files: [], ahead: 1, behind: 0, upstream: null } as unknown as Repo["status"] }), repo("xy")];
    useStore.setState({ repos, filter: "x" });
    const s = useStore.getState();
    const old = applyQuery(scopedRepos(s), { filters: s.filters, users: s.users, attention: s.dirtyOnly, text: s.filter });
    const now = visibleRepos(s);
    expect(now).toHaveLength(old.length);
    now.forEach((r, i) => expect(r).toBe(old[i] as Repo));
    useStore.setState({ filter: "", filters: ["unpushed"] });
    expect(visibleRepos(useStore.getState()).map((r) => r.id)).toEqual(["y"]);
  });

  test("archived repos stay off the board until the setting shows them", () => {
    const repos = [repo("x"), repo("old", { archived: "canopy" }), repo("gh", { archived: "github" })];
    useStore.setState({ repos });
    const ids = () => visibleRepos(useStore.getState()).map((r) => r.id);
    expect(useStore.getState().settings.hideArchived).toBe(true);
    expect(ids()).toEqual(["x"]);
    expect(archivedCount(useStore.getState())).toBe(2);
    useStore.setState((s) => ({ settings: { ...s.settings, hideArchived: false } }));
    expect(ids()).toEqual(["x", "old", "gh"]);
    expect(archivedCount(useStore.getState())).toBe(2);
  });

  test("favorites only leaves the starred cards, counts as a filter, and clears with the rest", () => {
    useStore.setState({ repos: [repo("x"), repo("fav", { favorite: true })] });
    const ids = () => visibleRepos(useStore.getState()).map((r) => r.id);
    expect(favoriteCount(useStore.getState())).toBe(1);
    useStore.getState().setFavoritesOnly(true);
    expect(ids()).toEqual(["fav"]);
    expect(activeFilterCount(useStore.getState())).toBe(1);
    useStore.getState().clearFilters();
    expect(useStore.getState().favoritesOnly).toBe(false);
    expect(ids()).toEqual(["x", "fav"]);
  });

  test("a card is a favorite when any of its checkouts is starred", () => {
    two();
    useStore.setState((s) => ({ repos: s.repos.map((r) => (r.id === "b|proj" ? { ...r, favorite: true as const } : r)) }));
    const s = useStore.getState();
    expect(isFavorite(s, "proj")).toBe(true);
    expect(isFavorite(s, "other")).toBe(false);
    expect(favoriteCount(s)).toBe(1);
    useStore.getState().setFavoritesOnly(true);
    expect(visibleCards(useStore.getState()).map((c) => c.checkouts.map((r) => r.id))).toEqual([["proj", "b|proj"]]);
  });

  test("a card is the harness when any of its checkouts is marked", () => {
    two();
    useStore.setState((s) => ({ repos: s.repos.map((r) => (r.id === "b|proj" ? { ...r, harness: true as const } : r)) }));
    const s = useStore.getState();
    expect(isHarness(s, "proj")).toBe(true);
    expect(isHarness(s, "b|proj")).toBe(true);
    expect(isHarness(s, "other")).toBe(false);
  });

  test("switchCheckout swaps the panel in place and leads the card with it", () => {
    two();
    useStore.setState({ panels: ["other", "proj"], activePanel: "proj" });
    useStore.getState().switchCheckout("proj", "b|proj");
    let s = useStore.getState();
    expect(s.panels).toEqual(["other", "b|proj"]);
    expect(s.activePanel).toBe("b|proj");
    expect(s.checkoutPref["rel:proj"]).toBe("b");
    // a sibling already open keeps its place
    useStore.setState({ panels: ["proj", "other", "b|proj"], activePanel: "other" });
    useStore.getState().switchCheckout("proj", "b|proj");
    s = useStore.getState();
    expect(s.panels).toEqual(["other", "b|proj"]);
    expect(s.activePanel).toBe("other");
  });

  test("switchCheckout to a popped sibling docks it by hand", () => {
    two();
    useStore.setState({ panels: ["other", "proj"], activePanel: "proj", popped: { "b|proj": 0 }, recalled: [] });
    useStore.getState().switchCheckout("proj", "b|proj");
    const s = useStore.getState();
    expect(s.popped).toEqual({});
    expect(s.recalled).toEqual(["b|proj"]);
    useStore.setState({ popped: {}, recalled: [] });
  });

  test("in a solo window the switch goes to the sibling's own solo window", () => {
    two();
    const g = globalThis as unknown as { window?: unknown };
    const went: string[] = [];
    const href = "http://a.test/?repo=proj&view=solo";
    g.window = { location: { search: "?repo=proj&view=solo", href, assign: (u: string) => went.push(u) } };
    try {
      useStore.setState({ panels: ["other"], activePanel: "other" });
      useStore.getState().switchCheckout("proj", "b|proj");
      const s = useStore.getState();
      expect(went).toHaveLength(1);
      const u = new URL(went[0] as string);
      expect([u.searchParams.get("repo"), u.searchParams.get("view")]).toEqual(["b|proj", "solo"]);
      // the grove's dock is not this window's to change
      expect(s.panels).toEqual(["other"]);
      expect(s.activePanel).toBe("other");
      expect(s.checkoutPref["rel:proj"]).toBe("b");
    } finally {
      delete g.window;
    }
  });
});

describe("a repo's agent override on a backend older than routing", () => {
  const realFetch = globalThis.fetch;
  afterEach(() => {
    globalThis.fetch = realFetch;
  });

  test("gets the whole-repo settings alone, and one with routing gets the override whole", async () => {
    const bodies: unknown[] = [];
    globalThis.fetch = (async (_url: string | URL | Request, init?: RequestInit) => {
      bodies.push(JSON.parse(String(init?.body)));
      return new Response(JSON.stringify({}), { status: 200 });
    }) as unknown as typeof fetch;
    const s = useStore.getState();
    const withHarnesses = (harnesses?: ("claude" | "codex")[]) => ({
      ...s.conns,
      [s.home]: { ...connOf(s), backend: { openers: false, sshHost: null, ...(harnesses ? { harnesses } : {}) } },
    });
    const own: AgentSettings = { ...DEFAULT_AGENT, model: "opus" };
    const override = { all: own, roles: { job: { profile: "deep" } } };
    // an older backend reads anything but plain settings as its defaults,
    // and deletes the entry: it gets the whole-repo pick's settings
    useStore.setState({ conns: withHarnesses() });
    await useStore.getState().setAgent("app", override);
    useStore.setState({ conns: withHarnesses(["claude"]) });
    await useStore.getState().setAgent("app", override);
    // no settings of its own there is that backend's reset
    useStore.setState({ conns: withHarnesses() });
    await useStore.getState().setAgent("app", { all: { profile: "deep" } });
    expect(bodies).toEqual([own, override, DEFAULT_AGENT]);
    useStore.setState({ conns: s.conns });
  });
});

describe("the registry after a failed first load", () => {
  const realFetch = globalThis.fetch;
  afterEach(() => {
    globalThis.fetch = realFetch;
    useStore.setState({ registry: {}, registryReady: false });
  });

  test("the first card event reads the whole list again, and a backend with no broker is not asked again", async () => {
    let calls = 0;
    let answer: { status: number; body: unknown } = { status: 502, body: { error: "the broker did not answer" } };
    globalThis.fetch = (async (url: string | URL | Request) => {
      if (new URL(String(url), "http://x").pathname === "/api/registry") calls++;
      return new Response(JSON.stringify(answer.body), { status: answer.status });
    }) as unknown as typeof fetch;
    const full = (id: string): AgentCard => ({
      id,
      handle: id,
      node: "mini",
      harness: "claude",
      session: null,
      origin: "elsewhere",
      cwd: "/a/proj",
      repo: null,
      branch: null,
      model: null,
      mode: null,
      state: "working",
      waiting: null,
      caps: [],
      offers: [],
      notifyIdle: false,
      where: { os: "linux", container: false, pid: 1, term: null, canopy: null },
      transcript: null,
      startedAt: 1,
      seenAt: 2,
      endedAt: null,
    });
    const one = full("claude:one");
    const two = full("claude:two");
    await useStore.getState().loadRegistry();
    expect(useStore.getState().registryReady).toBe(false);
    // the broker is back: its first event brings the list with it
    answer = { status: 200, body: { ready: true, cards: [one, two] } };
    useStore.getState().applyEvent({ type: "registry", cards: [two] });
    await new Promise((r) => setTimeout(r, 20));
    expect(useStore.getState().registryReady).toBe(true);
    expect(Object.keys(useStore.getState().registry).sort()).toEqual(["claude:one", "claude:two"]);
    // no broker at all is a 503, which schedules nothing
    answer = { status: 503, body: { error: "tailchan is not set up on this backend" } };
    const before = calls;
    await useStore.getState().loadRegistry();
    expect(useStore.getState().registryReady).toBe(false);
    expect(calls).toBe(before + 1);
  });
});

describe("the asks list read while events land", () => {
  const realFetch = globalThis.fetch;
  afterEach(() => {
    globalThis.fetch = realFetch;
    useStore.setState({ asks: {}, asksReady: false, presence: null });
  });

  test("an ask an event closed meanwhile is not reopened by the list", async () => {
    const open: Ask = {
      id: "q1",
      agent: "claude:one",
      handle: "proj-0123",
      node: "mini",
      kind: "permission",
      tool: "Bash",
      title: "Bash: ls",
      detail: "ls",
      route: "remote",
      waitUntil: 9e15,
      state: "open",
      createdAt: 1,
    };
    let release: () => void = () => {};
    const gate = new Promise<void>((r) => (release = r));
    globalThis.fetch = (async () => {
      await gate;
      // the list as the backend read it, before the answer
      return new Response(JSON.stringify({ ready: true, canAnswer: true, asks: [open], presence: null }), { status: 200 });
    }) as unknown as typeof fetch;
    useStore.setState({ asks: { q1: open } });
    const loading = useStore.getState().loadAsks();
    useStore.getState().applyEvent({ type: "asks", asks: [{ ...open, state: "answered", answeredBy: "phone@canopy", answeredAt: 2 }] });
    release();
    await loading;
    expect(useStore.getState().asks["q1"]?.state).toBe("answered");
  });
});

describe("the dock as columns of cells", () => {
  const pristine = useStore.getState();
  const realFetch = globalThis.fetch;
  const g = globalThis as unknown as { window?: unknown };
  const cols = (l: DockLayout) => l.columns.map((c) => c.cells.map((x) => x.panels));
  /** the invariant: the flat open list is the layout read in order */
  const mirrored = () => {
    const s = useStore.getState();
    expect(s.panels).toEqual(panelsOf(s.dockLayout));
  };
  const cell = (id: string) => cellOf(useStore.getState().dockLayout, id)?.id ?? "";
  const column = (id: string) => columnOf(useStore.getState().dockLayout, id)?.id ?? "";
  beforeEach(() => {
    globalThis.fetch = (async () => new Response(JSON.stringify({ tasks: [], errors: [] }), { status: 200 })) as unknown as typeof fetch;
  });
  afterEach(() => {
    globalThis.fetch = realFetch;
    delete g.window;
    useStore.setState(
      {
        repos: [],
        panels: [],
        dockLayout: { columns: [] },
        activePanel: null,
        terms: [],
        shells: [],
        popped: {},
        recalled: [],
        panelWidths: {},
        settings: pristine.settings,
        loaded: false,
      },
    );
  });

  test("a screen layout applies through the setters and leaves the open panels open", () => {
    const st = useStore.getState();
    useStore.setState({ panels: [], dockLayout: { columns: [] }, sidebarOpen: false, feedOpen: false });
    st.openPanel("a");
    st.openPanel("b");
    const before = useStore.getState().dockLayout;
    useStore.getState().applyScreenLayout({
      arrange: "columns",
      carousel: true,
      sidebarOpen: true,
      sidebarWidth: 9000,
      columnWidth: 700,
      panelZoom: 1.25,
      termFont: 14,
      level: "advanced",
      sectionsHidden: ["peers"],
      feedOpen: true,
    });
    const s = useStore.getState();
    expect(s.panels).toEqual(["a", "b"]);
    mirrored();
    expect(s.dockLayout.columns.map((c) => c.width)).toEqual([700, 700]);
    // a new layout object even when nothing in it moves, so the screen's
    // slot keeps one and counts as arranged
    expect(s.dockLayout).not.toBe(before);
    expect(s.sidebarOpen).toBe(true);
    expect(s.sidebarWidth).toBe(560);
    expect(s.feedOpen).toBe(true);
    expect(s.settings.dockCarousel).toBe(true);
    expect(s.settings.zoom.panel).toBe(1.25);
    expect(s.settings.termFont).toBe(14);
    expect(s.settings.level).toBe("advanced");
    expect(s.settings.sectionsHidden).toEqual(["peers"]);
    // an empty layout touches nothing but the dock's object
    useStore.getState().applyScreenLayout({});
    expect(useStore.getState().settings.termFont).toBe(14);
    expect(useStore.getState().panels).toEqual(["a", "b"]);
    useStore.setState({ sidebarOpen: pristine.sidebarOpen, sidebarWidth: pristine.sidebarWidth, feedOpen: pristine.feedOpen });
  });


  test("on an ultrawide a new column opens as wide as the room allows, and a narrower window opens it at 440 (FR-009)", () => {
    const st = () => useStore.getState();
    const at = (innerWidth: number) => {
      g.window = { innerWidth, location: { href: "http://a.test/", search: "" }, open: () => ({ focus: () => {} }) };
    };
    const widths = () => st().dockLayout.columns.map((c) => c.width);
    useStore.setState({ panels: [], dockLayout: { columns: [] }, sidebarOpen: true, sidebarWidth: 264, cardsWidth: null, panelWidths: {} });
    at(3440);
    st().openPanel("a");
    st().openPanel("b");
    st().openPanel("c");
    mirrored();
    // the room is 3440 less the tree and two seams; the cards keep a third
    expect(widths()).toEqual([1200, 898, 440]);
    // a column already open keeps its width when another closes
    st().closePanel("b");
    expect(widths()).toEqual([1200, 440]);
    // a width chosen at the cards' seam is what the cards keep
    useStore.setState({ panels: [], dockLayout: { columns: [] }, cardsWidth: 2800, panelWidths: {} });
    st().openPanel("a");
    expect(widths()).toEqual([440]);
    // a laptop opens every column at 440, as before
    useStore.setState({ panels: [], dockLayout: { columns: [] }, cardsWidth: null, panelWidths: {} });
    at(1920);
    st().openPanel("a");
    st().openPanel("b");
    expect(widths()).toEqual([440, 440]);
    // a panel's own width from when it last closed alone still comes first
    useStore.setState({ panels: [], dockLayout: { columns: [] }, panelWidths: { a: 700 } });
    at(3440);
    st().openPanel("a");
    st().openPanel("b");
    expect(widths()).toEqual([700, 1200]);
    useStore.setState({ sidebarOpen: pristine.sidebarOpen, sidebarWidth: pristine.sidebarWidth, cardsWidth: pristine.cardsWidth });
  });
  test("panels always mirror the layout", () => {
    const st = useStore.getState();
    useStore.setState({ panels: [], dockLayout: { columns: [] } });
    st.openPanel("a");
    st.openPanel("b");
    const c = cellOf(useStore.getState().dockLayout, "a")?.id ?? "";
    useStore.getState().dropPanel("b", c, "below");
    expect(useStore.getState().panels).toEqual(panelsOf(useStore.getState().dockLayout));
    useStore.getState().closePanel("a");
    expect(useStore.getState().panels).toEqual(["b"]);
  });

  test("panels set on their own bring the layout with them", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "b" });
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a"]], [["b"]], [["c"]]]);
    // a reorder set straight on the list is the list's
    useStore.setState({ panels: ["c", "a", "b"] });
    mirrored();
    expect(useStore.getState().panels).toEqual(["c", "a", "b"]);
  });

  test("the invariant holds through opens, a drop, pop-out and back, a checkout switch, a scan and a regroup", () => {
    const st = () => useStore.getState();
    g.window = { location: { href: "http://a.test/", search: "" }, open: () => ({ focus: () => {} }) };
    useStore.setState({ repos: [repo("a"), repo("b"), repo("c"), repo("a2")] });
    st().openPanel("a");
    mirrored();
    st().openPanel("b");
    st().openPanel("c");
    mirrored();
    st().dropPanel("b", cell("a"), "below");
    mirrored();
    expect(cols(st().dockLayout)).toEqual([[["a"], ["b"]], [["c"]]]);
    st().popOut("c");
    mirrored();
    expect(st().panels).toEqual(["a", "b"]);
    expect(st().popped).toEqual({ c: 2 });
    st().returnPanel("c");
    mirrored();
    expect(cols(st().dockLayout)).toEqual([[["a"], ["b"]], [["c"]]]);
    // a panel popped out of a split comes back as a column beside its old neighbour
    st().popOut("b");
    mirrored();
    st().returnPanel("b");
    mirrored();
    expect(cols(st().dockLayout)).toEqual([[["a"]], [["b"]], [["c"]]]);
    st().dropPanel("b", cell("a"), "below");
    st().switchCheckout("a", "a2");
    mirrored();
    expect(cols(st().dockLayout)).toEqual([[["a2"], ["b"]], [["c"]]]);
    st().applyEvent({ type: "scan", result: scanOf("/a", [repo("b"), repo("c")]) });
    mirrored();
    expect(cols(st().dockLayout)).toEqual([[["b"]], [["c"]]]);
    st().arrangeDock("tabs");
    mirrored();
    expect(cols(st().dockLayout)).toEqual([[["b", "c"]]]);
    expect(st().settings.openIn).toBe("tabs");
    st().openPanel("a2");
    mirrored();
    expect(cols(st().dockLayout)).toEqual([[["b", "c", "a2"]]]);
    st().arrangeDock("columns");
    mirrored();
    expect(cols(st().dockLayout)).toEqual([[["b"]], [["c"]], [["a2"]]]);
    expect(st().settings.openIn).toBe("dock");
  });

  test("in tabs a new panel joins the cell that was showing, not the last one", () => {
    useStore.setState({ panels: ["a", "b"], activePanel: "a" });
    useStore.getState().dropPanel("b", cell("a"), "below");
    useStore.getState().showPanel("a");
    useStore.setState({ settings: { ...useStore.getState().settings, openIn: "tabs" } });
    useStore.getState().openPanel("c");
    mirrored();
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "c"], ["b"]]]);
    expect(useStore.getState().activePanel).toBe("c");
    expect(cellOf(useStore.getState().dockLayout, "c")?.active).toBe("c");
  });

  test("a hand-docked panel stays docked on its pop-out's hello, with a split open", () => {
    useStore.setState({ panels: ["x", "y"], activePanel: "x", popped: { app: 1 }, recalled: [] });
    useStore.getState().dropPanel("y", cell("x"), "below");
    useStore.getState().openPanel("app");
    expect(useStore.getState().recalled).toEqual(["app"]);
    useStore.getState().heardHello("app");
    mirrored();
    expect(useStore.getState().panels).toEqual(["x", "y", "app"]);
    expect(cols(useStore.getState().dockLayout)).toEqual([[["x"], ["y"]], [["app"]]]);
    expect(useStore.getState().popped).toEqual({});
  });

  test("moving a lone column keeps its width; a tab or a stacked cell moves inside its own place", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "b" });
    useStore.getState().resizeColumn(column("c"), 600);
    useStore.getState().movePanel("c", 0);
    mirrored();
    expect(useStore.getState().panels).toEqual(["c", "a", "b"]);
    expect(useStore.getState().dockLayout.columns.map((c) => c.width)).toEqual([600, 440, 440]);
    // a stacked cell moves up its column
    useStore.getState().dropPanel("b", cell("a"), "below");
    useStore.getState().movePanel("b", 1);
    mirrored();
    expect(cols(useStore.getState().dockLayout)).toEqual([[["c"]], [["b"], ["a"]]]);
    // tabs reorder inside their cell, and the showing tab stays the one showing
    useStore.getState().arrangeDock("tabs");
    useStore.getState().showPanel("b");
    useStore.getState().movePanel("a", 0);
    mirrored();
    expect(useStore.getState().panels).toEqual(["a", "c", "b"]);
    expect(useStore.getState().activePanel).toBe("b");
    expect(cellOf(useStore.getState().dockLayout, "b")?.active).toBe("b");
  });

  test("an edge tab of a cell in a stack moves alone or not at all", () => {
    useStore.setState({ panels: ["a", "b", "c", "d"], activePanel: "a" });
    useStore.getState().dropPanel("b", cell("a"), "center");
    useStore.getState().dropPanel("c", cell("a"), "below");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "b"], ["c"]], [["d"]]]);
    let before = useStore.getState();
    useStore.getState().movePanel("b", 2);
    expect(useStore.getState()).toBe(before);
    // b left stays inside its cell
    useStore.getState().movePanel("b", 0);
    mirrored();
    expect(cols(useStore.getState().dockLayout)).toEqual([[["b", "a"], ["c"]], [["d"]]]);
    // [c] over [b, a]: b's left neighbour is the cell above it
    useStore.getState().movePanel("c", 0);
    mirrored();
    expect(cols(useStore.getState().dockLayout)).toEqual([[["c"], ["b", "a"]], [["d"]]]);
    before = useStore.getState();
    useStore.getState().movePanel("b", 0);
    expect(useStore.getState()).toBe(before);
  });

  test("a lone column's width outlives a close and a pop-out", () => {
    useStore.setState({ repos: [repo("app")], panels: ["x", "app", "y"], activePanel: "app" });
    useStore.getState().resizeColumn(column("app"), 610);
    expect(columnOf(useStore.getState().dockLayout, "app")?.width).toBe(610);
    useStore.getState().claimPanel("app");
    expect(useStore.getState().panelWidths.app).toBe(610);
    useStore.getState().returnPanel("app");
    mirrored();
    expect(useStore.getState().panels).toEqual(["x", "app", "y"]);
    expect(columnOf(useStore.getState().dockLayout, "app")?.width).toBe(610);
    useStore.getState().closePanel("app");
    useStore.getState().openPanel("app");
    expect(columnOf(useStore.getState().dockLayout, "app")?.width).toBe(610);
  });

  test("a scan that drops nothing keeps the very same layout", () => {
    useStore.setState({ repos: [repo("a"), repo("b")], panels: ["a", "b"], activePanel: "a" });
    const before = useStore.getState().dockLayout;
    useStore.getState().applyEvent({ type: "scan", result: scanOf("/a", [repo("a"), repo("b")]) });
    expect(useStore.getState().dockLayout).toBe(before);
  });

  test("a checkout switch keeps the panel's place in a split, and a sibling already open keeps its own", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "b" });
    useStore.getState().dropPanel("b", cell("a"), "below");
    useStore.getState().switchCheckout("b", "b2");
    mirrored();
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a"], ["b2"]], [["c"]]]);
    expect(useStore.getState().activePanel).toBe("b2");
    useStore.getState().switchCheckout("a", "c");
    mirrored();
    expect(cols(useStore.getState().dockLayout)).toEqual([[["b2"]], [["c"]]]);
  });

  test("a resize writes the layout, clamped, and the old width maps are left alone", () => {
    useStore.setState({ panels: ["a"], activePanel: "a" });
    useStore.getState().resizeColumn(column("a"), 99999);
    expect(columnOf(useStore.getState().dockLayout, "a")?.width).toBe(4800);
    useStore.getState().resizeColumn(column("a"), 500);
    expect(columnOf(useStore.getState().dockLayout, "a")?.width).toBe(500);
    expect(useStore.getState().panelWidths).toEqual({});
  });

  test("a seam drag moves the boundary in the layout", () => {
    useStore.setState({ panels: ["a", "b"], activePanel: "a" });
    useStore.getState().dropPanel("b", cell("a"), "below");
    useStore.getState().resizeSeam(column("a"), 0, 0.7);
    expect(useStore.getState().dockLayout.columns[0]?.cells.map((x) => x.share)).toEqual([0.7, 0.3]);
  });

  test("the saved layout is repaired, falls back to the old widths, and matches this window's panels", () => {
    expect(loadDock("bad", ["a", "b"], "b", { a: 500 }, 600, "columns").columns.map((c) => c.width)).toEqual([500, 440]);
    expect(loadDock(undefined, ["a", "b"], "b", {}, 600, "tabs").columns.map((c) => c.width)).toEqual([600]);
    const saved = {
      columns: [{ id: "c1", width: 99999, cells: [{ id: "c2", panels: ["b"], active: "b", share: 1 }, { id: "c3", panels: ["gone", "a"], active: "a", share: 1 }] }],
    };
    const l = loadDock(saved, ["a", "b", "c"], "a", { c: 300 }, 600, "columns");
    expect(cols(l)).toEqual([[["b"], ["a"]], [["c"]]]);
    expect(l.columns.map((c) => c.width)).toEqual([4800, 300]);
  });

  test("a layout that changes alone (another screen's) leads, placed over the open panels", () => {
    useStore.setState({ panels: ["a", "b"], activePanel: "a" });
    const other: DockLayout = {
      columns: [{ id: "c1", width: 500, cells: [{ id: "c2", panels: ["b"], active: "b", share: 0.5 }, { id: "c3", panels: ["gone", "a"], active: "a", share: 0.5 }] }],
    };
    useStore.setState({ dockLayout: other });
    mirrored();
    expect(useStore.getState().panels).toEqual(["b", "a"]);
    expect(cols(useStore.getState().dockLayout)).toEqual([[["b"], ["a"]]]);
  });

  test("closing a panel leaves what every other cell shows alone", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "a" });
    useStore.getState().dropPanel("c", cell("b"), "center");
    useStore.getState().showPanel("a");
    useStore.getState().closePanel("a");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["b", "c"]]]);
    expect(cellOf(useStore.getState().dockLayout, "b")?.active).toBe("c");
    expect(useStore.getState().activePanel).toBe("c");
    // within its own cell the neighbour to its right shows, as before
    useStore.setState({ panels: ["x", "y", "z"], dockLayout: { columns: [] }, activePanel: "y" });
    useStore.getState().arrangeDock("tabs");
    useStore.getState().closePanel("y");
    expect(useStore.getState().activePanel).toBe("z");
    expect(cellOf(useStore.getState().dockLayout, "z")?.active).toBe("z");
  });

  test("a scan that drops the showing panel leaves what every other cell shows alone", () => {
    useStore.setState({ repos: [repo("a"), repo("b"), repo("c")], panels: ["a", "b", "c"], activePanel: "a" });
    useStore.getState().dropPanel("c", cell("b"), "center");
    useStore.getState().showPanel("a");
    useStore.getState().applyEvent({ type: "scan", result: scanOf("/a", [repo("b"), repo("c")]) });
    expect(cols(useStore.getState().dockLayout)).toEqual([[["b", "c"]]]);
    expect(cellOf(useStore.getState().dockLayout, "b")?.active).toBe("c");
    expect(useStore.getState().activePanel).toBe("c");
  });

  test("tabs and back keeps each panel's width, by panel, not by place", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "a" });
    useStore.getState().resizeColumn(column("a"), 600);
    useStore.getState().resizeColumn(column("b"), 500);
    useStore.getState().arrangeDock("tabs");
    useStore.getState().arrangeDock("columns");
    expect(useStore.getState().dockLayout.columns.map((c) => c.width)).toEqual([600, 500, 440]);
    // a column a panel led keeps its width when that panel leads one again
    useStore.getState().dropPanel("a", cell("c"), "above");
    useStore.getState().resizeColumn(column("c"), 700);
    useStore.getState().arrangeDock("tabs");
    useStore.getState().arrangeDock("columns");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["b"]], [["a"]], [["c"]]]);
    expect(useStore.getState().dockLayout.columns.map((c) => c.width)).toEqual([500, 700, 440]);
  });

  test("a move that changes nothing is no change at all", () => {
    useStore.setState({ panels: ["a", "b", "c", "d"], activePanel: "a" });
    useStore.getState().dropPanel("c", cell("b"), "center");
    const before = useStore.getState();
    let heard = 0;
    const off = useStore.subscribe(() => {
      heard++;
    });
    // c is the last tab of its cell already
    useStore.getState().movePanel("c", 3);
    off();
    expect(heard).toBe(0);
    expect(useStore.getState()).toBe(before);
  });

  test("a column resize that changes nothing is no change at all", () => {
    useStore.setState({ panels: ["a", "b"], activePanel: "a" });
    useStore.getState().resizeColumn(column("a"), 99999);
    const before = useStore.getState();
    let heard = 0;
    const off = useStore.subscribe(() => {
      heard++;
    });
    useStore.getState().resizeColumn(column("a"), 99999);
    useStore.getState().resizeColumn(column("a"), 4800);
    off();
    expect(heard).toBe(0);
    expect(useStore.getState()).toBe(before);
  });

  test("picking the arrangement already chosen keeps every split and tab", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "a" });
    useStore.getState().dropPanel("b", cell("a"), "below");
    useStore.getState().dropPanel("c", cell("a"), "center");
    expect(useStore.getState().settings.openIn).toBe("dock");
    const before = useStore.getState();
    let heard = 0;
    const off = useStore.subscribe(() => {
      heard++;
    });
    useStore.getState().arrangeDock("columns");
    off();
    expect(heard).toBe(0);
    expect(useStore.getState()).toBe(before);
    // a change of arrangement still regroups
    useStore.getState().arrangeDock("tabs");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "c", "b"]]]);
    const tabbed = useStore.getState();
    useStore.getState().arrangeDock("tabs");
    expect(useStore.getState()).toBe(tabbed);
  });

  test("the dock, a tab and a window are all side by side; only tabs is tabs", () => {
    for (const openIn of ["dock", "tab", "window"] as const) {
      useStore.getState().setSetting("openIn", openIn);
      expect(arrangementOf(useStore.getState())).toBe("columns");
    }
    useStore.getState().setSetting("openIn", "tabs");
    expect(arrangementOf(useStore.getState())).toBe("tabs");
    useStore.getState().setSetting("openIn", "dock");
  });

  test("tab or window to the dock is the same arrangement: openIn changes, the splits stay", () => {
    for (const from of ["tab", "window"] as const) {
      useStore.setState({ panels: ["a", "b", "c"], activePanel: "a" });
      useStore.getState().setSetting("openIn", "dock");
      useStore.getState().dropPanel("b", cell("a"), "below");
      useStore.getState().dropPanel("c", cell("a"), "center");
      useStore.getState().setSetting("openIn", from);
      const layout = useStore.getState().dockLayout;
      useStore.getState().arrangeDock("columns");
      expect(useStore.getState().settings.openIn).toBe("dock");
      expect(useStore.getState().dockLayout).toBe(layout);
      // tabs is another arrangement, so it still regroups
      useStore.getState().setSetting("openIn", from);
      useStore.getState().arrangeDock("tabs");
      expect(useStore.getState().settings.openIn).toBe("tabs");
      expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "c", "b"]]]);
    }
  });

  test("the gear marks the dock's shape, a grid once it is split by hand (FR-007)", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "a" });
    expect(dockShapeOf(useStore.getState(), false)).toBe("columns");
    useStore.getState().dropPanel("b", cell("a"), "below");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a"], ["b"]], [["c"]]]);
    expect(useStore.getState().settings.openIn).toBe("dock");
    expect(arrangementOf(useStore.getState())).toBe("columns");
    expect(dockShapeOf(useStore.getState(), false)).toBe("grid");
    // a phone shows the dock flat by openIn whatever the layout holds
    expect(dockShapeOf(useStore.getState(), true)).toBe("columns");
    // every panel dragged into one cell is tabs, though openIn says the dock
    useStore.getState().dropPanel("b", cell("a"), "center");
    useStore.getState().dropPanel("c", cell("a"), "center");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "b", "c"]]]);
    expect(dockShapeOf(useStore.getState(), false)).toBe("tabs");
    expect(dockShapeOf(useStore.getState(), true)).toBe("columns");
  });

  test("from the gear, side by side or tabs regroups a split grid; the Settings picker keeps it", () => {
    const split = () => {
      useStore.setState({ panels: ["a", "b", "c"], activePanel: "a" });
      useStore.getState().setSetting("openIn", "dock");
      useStore.getState().dropPanel("b", cell("a"), "below");
      useStore.getState().dropPanel("c", cell("a"), "center");
      expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "c"], ["b"]]]);
    };
    split();
    // the Settings picker's dock, openIn already the dock: the splits stay
    const layout = useStore.getState().dockLayout;
    useStore.getState().arrangeDock("columns");
    expect(useStore.getState().dockLayout).toBe(layout);
    // the gear's side by side: a column each, openIn unchanged
    useStore.getState().arrangeDock("columns", { byShape: true });
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a"]], [["c"]], [["b"]]]);
    expect(useStore.getState().settings.openIn).toBe("dock");
    mirrored();
    // picking it again, now lit, is no change
    const side = useStore.getState();
    useStore.getState().arrangeDock("columns", { byShape: true });
    expect(useStore.getState()).toBe(side);
    // the gear's tabs from a grid: one cell, openIn tabs
    split();
    useStore.getState().arrangeDock("tabs", { byShape: true });
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "c", "b"]]]);
    expect(useStore.getState().settings.openIn).toBe("tabs");
    // and the lit tabs again changes nothing
    const tabbed = useStore.getState();
    useStore.getState().arrangeDock("tabs", { byShape: true });
    expect(useStore.getState()).toBe(tabbed);
    // a grid made while openIn is tabs: the gear's tabs puts it back in one cell
    useStore.getState().dropPanel("b", cell("a"), "right");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "c"]], [["b"]]]);
    useStore.getState().arrangeDock("tabs");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "c"]], [["b"]]]);
    useStore.getState().arrangeDock("tabs", { byShape: true });
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "c", "b"]]]);
    mirrored();
  });

  test("a tab dropped on a strip joins that cell at an index; back at its own place nothing changes", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "a" });
    useStore.getState().arrangeDock("tabs");
    expect(cols(useStore.getState().dockLayout)).toEqual([[["a", "b", "c"]]]);
    const one = cell("a");
    useStore.getState().dropTab("c", one, 0);
    expect(cols(useStore.getState().dockLayout)).toEqual([[["c", "a", "b"]]]);
    expect(useStore.getState().panels).toEqual(["c", "a", "b"]);
    expect(useStore.getState().activePanel).toBe("c");
    expect(useStore.getState().settings.openIn).toBe("tabs");
    const before = useStore.getState();
    let heard = 0;
    const off = useStore.subscribe(() => {
      heard++;
    });
    useStore.getState().dropTab("c", one, 0);
    off();
    expect(heard).toBe(0);
    expect(useStore.getState()).toBe(before);
  });

  test("a checkout switch onto a sibling already open keeps the old lone column's width", () => {
    useStore.setState({ panels: ["a", "b", "c"], activePanel: "a" });
    useStore.getState().resizeColumn(column("a"), 800);
    useStore.getState().dropPanel("b", cell("c"), "center");
    useStore.getState().switchCheckout("a", "b");
    mirrored();
    expect(cols(useStore.getState().dockLayout)).toEqual([[["c", "b"]]]);
    expect(useStore.getState().panelWidths.a).toBe(800);
    useStore.getState().openPanel("a");
    expect(columnOf(useStore.getState().dockLayout, "a")?.width).toBe(800);
  });

  test("a row seam moved nowhere is no change at all", () => {
    useStore.setState({ panels: ["a", "b"], activePanel: "a" });
    useStore.getState().dropPanel("b", cell("a"), "below");
    const before = useStore.getState();
    let heard = 0;
    const off = useStore.subscribe(() => {
      heard++;
    });
    useStore.getState().resizeSeam(column("a"), 0, 0.5);
    off();
    expect(heard).toBe(0);
    expect(useStore.getState()).toBe(before);
  });

  test("the layout is saved in this screen's slot, and a dockless window saves none", () => {
    const l = globalThis as unknown as { localStorage?: unknown };
    const kept = new Map<string, string>();
    l.localStorage = {
      getItem: (k: string) => kept.get(k) ?? null,
      setItem: (k: string, v: string) => void kept.set(k, v),
      removeItem: (k: string) => void kept.delete(k),
    };
    const stored = (): { dockLayout?: unknown; panels?: unknown; screens?: Record<string, { dockLayout?: unknown }> } =>
      JSON.parse(kept.get("canopy.layout") ?? "{}");
    try {
      g.window = { screen: { width: 1440, height: 900 }, location: { href: "http://a.test/", search: "" } };
      useStore.setState({ panels: ["a", "b"], activePanel: "a" });
      const laid = useStore.getState().dockLayout;
      expect(cols(laid)).toEqual([[["a"]], [["b"]]]);
      expect(stored().screens?.laptop?.dockLayout).toEqual(laid);
      expect(stored().dockLayout).toEqual(laid);
      // a solo window holds a copy of the grove's dock and writes none of it
      kept.clear();
      g.window = { screen: { width: 1440, height: 900 }, location: { href: "http://a.test/?repo=a&view=solo", search: "?repo=a&view=solo" } };
      useStore.setState({ panels: ["a", "b", "c"] });
      useStore.getState().resizeColumn(column("a"), 600);
      const saved = stored();
      expect(saved.dockLayout).toBeUndefined();
      expect(saved.panels).toBeUndefined();
      expect(Object.values(saved.screens ?? {}).some((x) => x.dockLayout !== undefined)).toBe(false);
    } finally {
      delete l.localStorage;
    }
  });

  test("a screen class arranged before phase B builds its own layout from its own slot", () => {
    const l = globalThis as unknown as { localStorage?: unknown };
    const kept = new Map<string, string>();
    l.localStorage = {
      getItem: (k: string) => kept.get(k) ?? null,
      setItem: (k: string, v: string) => void kept.set(k, v),
      removeItem: (k: string) => void kept.delete(k),
    };
    const at = (width: number, height: number) => {
      g.window = { screen: { width, height }, location: { href: "http://a.test/", search: "" } };
    };
    // the desktop wrote the first layout after the upgrade, flat and into
    // its slot; the laptop's slot is still the one it had before B, tabs
    const desktop: DockLayout = {
      columns: [
        { id: "c1", width: 500, cells: [{ id: "c2", panels: ["a"], active: "a", share: 1 }] },
        { id: "c3", width: 600, cells: [{ id: "c4", panels: ["b"], active: "b", share: 1 }] },
      ],
    };
    kept.set(
      "canopy.layout",
      JSON.stringify({
        panels: ["a", "b"],
        activePanel: "b",
        dockLayout: desktop,
        screens: { laptop: { dockWidth: 700, sidebarWidth: 300 }, desktop: { dockLayout: desktop, panelWidths: { a: 500 } } },
      }),
    );
    kept.set("canopy.settings", JSON.stringify({ openIn: "dock", screens: { laptop: { openIn: "tabs" }, desktop: { openIn: "dock" } } }));
    try {
      at(1440, 900);
      const laptop = loadLayout().dockLayout;
      expect(cols(laptop)).toEqual([[["a", "b"]]]);
      expect(laptop.columns[0]?.width).toBe(700);
      at(2560, 1440);
      expect(loadLayout().dockLayout).toEqual(desktop);
      // a class never visited has no slot, and inherits the nearest
      at(1100, 800);
      expect(loadLayout().dockLayout).toEqual(desktop);
    } finally {
      delete l.localStorage;
    }
  });

  test("the layout is saved with the rest", () => {
    const s = useStore.getState();
    expect(layoutOf(s).dockLayout).toBe(s.dockLayout);
  });

  test("the cards' width is kept per kind of screen, and none chosen is none", () => {
    const l = globalThis as unknown as { localStorage?: unknown };
    const kept = new Map<string, string>();
    l.localStorage = {
      getItem: (k: string) => kept.get(k) ?? null,
      setItem: (k: string, v: string) => void kept.set(k, v),
      removeItem: (k: string) => void kept.delete(k),
    };
    const at = (width: number, height: number) => {
      g.window = { screen: { width, height }, location: { href: "http://a.test/", search: "" } };
    };
    try {
      // nothing stored: the cards take what the dock leaves
      at(1440, 900);
      expect(loadLayout().cardsWidth).toBeNull();
      kept.set("canopy.layout", JSON.stringify({ cardsWidth: 600, screens: { laptop: { cardsWidth: 9000 }, desktop: { cardsWidth: null }, wide: { cardsWidth: "wide" } } }));
      // held to the bounds, an automatic slot stays automatic, and a bad value is none
      expect(loadLayout().cardsWidth).toBe(4800);
      at(2560, 1440);
      expect(loadLayout().cardsWidth).toBeNull();
      at(3440, 1440);
      expect(loadLayout().cardsWidth).toBeNull();
      // a class never visited reads the last width set anywhere
      at(1100, 800);
      expect(loadLayout().cardsWidth).toBe(600);
      // a drag at the seam writes this screen's slot; a double-click writes null there
      at(2560, 1440);
      kept.clear();
      useStore.getState().setCardsWidth(700.4);
      const stored = (): { cardsWidth?: unknown; screens?: Record<string, { cardsWidth?: unknown }> } => JSON.parse(kept.get("canopy.layout") ?? "{}");
      expect(useStore.getState().cardsWidth).toBe(700);
      expect(stored().screens?.desktop?.cardsWidth).toBe(700);
      useStore.getState().setCardsWidth(100);
      expect(useStore.getState().cardsWidth).toBe(320);
      useStore.getState().setCardsWidth(null);
      expect(useStore.getState().cardsWidth).toBeNull();
      expect(stored().screens?.desktop).toHaveProperty("cardsWidth", null);
    } finally {
      delete l.localStorage;
      useStore.setState({ cardsWidth: null });
    }
  });

  test("a pane's size is kept per kind of screen, in its bounds, and a reset leaves no entry", () => {
    const l = globalThis as unknown as { localStorage?: unknown };
    const kept = new Map<string, string>();
    l.localStorage = {
      getItem: (k: string) => kept.get(k) ?? null,
      setItem: (k: string, v: string) => void kept.set(k, v),
      removeItem: (k: string) => void kept.delete(k),
    };
    const at = (width: number, height: number) => {
      g.window = { screen: { width, height }, location: { href: "http://a.test/", search: "" } };
    };
    try {
      // nothing stored: every pane keeps the stylesheet's size
      at(2560, 1440);
      expect(loadLayout().paneSizes).toEqual({});
      kept.set("canopy.layout", JSON.stringify({ screens: { desktop: { paneSizes: { lede: 99999, gone: 300, "prefs-rail": "wide" } }, laptop: { paneSizes: { lede: 300 } } } }));
      expect(loadLayout().paneSizes).toEqual({ lede: 960 });
      at(1440, 900);
      expect(loadLayout().paneSizes).toEqual({ lede: 300 });
      // a drag writes this screen's slot; a double-click takes the entry out
      at(2560, 1440);
      kept.clear();
      const stored = (): { screens?: Record<string, { paneSizes?: unknown }> } => JSON.parse(kept.get("canopy.layout") ?? "{}");
      useStore.getState().setPaneSize("lede", 412.4);
      useStore.getState().setPaneSize("sessions-side", 10);
      expect(useStore.getState().paneSizes).toEqual({ lede: 412, "sessions-side": 200 });
      expect(stored().screens?.desktop?.paneSizes).toEqual({ lede: 412, "sessions-side": 200 });
      const before = useStore.getState().paneSizes;
      useStore.getState().setPaneSize("lede", 412);
      expect(useStore.getState().paneSizes).toBe(before);
      useStore.getState().setPaneSize("lede", null);
      expect(useStore.getState().paneSizes).toEqual({ "sessions-side": 200 });
      expect(stored().screens?.desktop?.paneSizes).toEqual({ "sessions-side": 200 });
    } finally {
      delete l.localStorage;
      useStore.setState({ paneSizes: {} });
    }
  });

  test("a screen layout names the cards' width only once one is set, and applying one sets it", () => {
    useStore.setState({ cardsWidth: null });
    expect("cardsWidth" in screenLayoutOf(useStore.getState())).toBe(false);
    useStore.getState().applyScreenLayout({ cardsWidth: 100 });
    expect(useStore.getState().cardsWidth).toBe(320);
    useStore.getState().applyScreenLayout({ cardsWidth: 900 });
    expect(screenLayoutOf(useStore.getState()).cardsWidth).toBe(900);
    // a layout that leaves it out leaves it as it is
    useStore.getState().applyScreenLayout({ sidebarOpen: true });
    expect(useStore.getState().cardsWidth).toBe(900);
    useStore.setState({ cardsWidth: null, sidebarOpen: pristine.sidebarOpen });
  });

  test("a screen layout names the pane sizes only once a seam is set, and applying one lands them as a whole", () => {
    useStore.setState({ paneSizes: {} });
    expect("paneSizes" in screenLayoutOf(useStore.getState())).toBe(false);
    useStore.getState().setPaneSize("lede", 320);
    useStore.getState().setPaneSize("diff", 640);
    const taken = screenLayoutOf(useStore.getState());
    expect(taken.paneSizes).toEqual({ lede: 320, diff: 640 });
    // the profile's own copy: a later drag does not reach into it
    useStore.getState().setPaneSize("lede", 400);
    expect(taken.paneSizes).toEqual({ lede: 320, diff: 640 });
    // a layout that leaves them out leaves them as they are
    useStore.getState().applyScreenLayout({ sidebarOpen: true });
    expect(useStore.getState().paneSizes).toEqual({ lede: 400, diff: 640 });
    // one that names them replaces every one, held to each pane's bounds
    useStore.getState().applyScreenLayout({ paneSizes: { "board-rail": 99999, "prefs-rail": 200 } });
    expect(useStore.getState().paneSizes).toEqual({ "board-rail": 1200, "prefs-rail": 200 });
    // and an empty record hands every pane back to the stylesheet
    useStore.getState().applyScreenLayout({ paneSizes: {} });
    expect(useStore.getState().paneSizes).toEqual({});
    useStore.setState({ paneSizes: {}, sidebarOpen: pristine.sidebarOpen });
  });
});

describe("the ranger in waiting on you", () => {
  test("its card is never your turn, and one that gave up is a failed row", () => {
    const base = useStore.getState();
    const card = {
      id: "claude:r",
      handle: "ranger",
      session: "s-r",
      state: "waiting",
      // a permission: a card at its prompt is no row for anyone
      waiting: "permission: Bash",
      origin: "canopy-shell",
      cwd: "/config/ranger/home",
      repo: null,
      seenAt: 1,
      where: { os: "linux", container: true, pid: 1, term: null, canopy: { backend: "mini" } },
    } as unknown as AgentCard;
    const other = { ...card, id: "claude:o", handle: "app-1234", session: "s-o" } as AgentCard;
    const ranger = { on: true, state: "gave-up", session: "s-r", handle: "ranger", why: "it exited 5 times", lastExit: { at: 5, code: 1 }, wakes: [] } as unknown as RangerInfo;
    // every input turnItems reads is set here, so rows an earlier test left in the store stay out
    const s = { ...base, runs: {}, flowRuns: {}, repos: [], landing: {}, registry: { [card.id]: card, [other.id]: other }, asks: {}, rangers: { mini: ranger } };
    expect(turnItems(s).map((r) => r.id)).toEqual(["claude:o"]);
    expect(failedItems(s).map((r) => [r.kind, r.id])).toEqual([["ranger", "mini"]]);
  });
});

describe("flowFor", () => {
  test("a flow on a branch of its own is not the checkout's, so it never holds the card", () => {
    const flow = (id: string, over: Record<string, unknown> = {}) => ({ id, repoId: "app", status: "working", startedAt: 1, steps: [], current: 0, ...over });
    const branch = { name: "run/x", target: "main", base: "b", dir: "/d", state: "working", origin: "o" };
    const s = { ...useStore.getState(), flows: { t: flow("t", { branch, startedAt: 2 }) } } as unknown as Parameters<typeof flowFor>[0];
    expect(flowFor(s, "app")).toBeUndefined();
    expect(activeFlowFor(s, "app")).toBeUndefined();
    const both = { ...s, flows: { t: flow("t", { branch, startedAt: 2 }), c: flow("c", { status: "done" }) } } as unknown as typeof s;
    expect(flowFor(both, "app")?.id).toBe("c");
  });

  test("each checkout's own, going before newest, read again when the flows change", () => {
    const flow = (id: string, over: Record<string, unknown> = {}) => ({ id, repoId: "app", status: "working", startedAt: 1, steps: [], current: 0, ...over });
    type S = Parameters<typeof flowFor>[0];
    const s1 = { ...useStore.getState(), flows: { a: flow("a", { status: "done", startedAt: 1 }), b: flow("b", { repoId: "web", status: "done", startedAt: 3 }) } } as unknown as S;
    expect(flowFor(s1, "app")?.id).toBe("a");
    expect(flowFor(s1, "web")?.id).toBe("b");
    expect(flowFor(s1, "api")).toBeUndefined();
    // a newer one that is done, and an older one still going: the going one
    const s2 = { ...s1, flows: { ...s1.flows, c: flow("c", { status: "done", startedAt: 5 }), d: flow("d", { startedAt: 0 }) } } as unknown as S;
    expect(flowFor(s2, "app")?.id).toBe("d");
    expect(activeFlowFor(s2, "app")?.id).toBe("d");
    // once it is done, the newest
    const s3 = { ...s2, flows: { ...s2.flows, d: flow("d", { status: "done", startedAt: 0 }) } } as unknown as S;
    expect(flowFor(s3, "app")?.id).toBe("c");
    expect(activeFlowFor(s3, "app")).toBeUndefined();
    // the first state again, as another selector may still hold it
    expect(flowFor(s1, "app")?.id).toBe("a");
  });
});

describe("a sweep event", () => {
  const pristine = useStore.getState();
  const realFetch = globalThis.fetch;
  const reads: string[] = [];
  let served: SweepInfo;
  beforeEach(() => {
    globalThis.fetch = (async (url: string | URL | Request) => {
      reads.push(String(url));
      return new Response(JSON.stringify(served), { status: 200 });
    }) as unknown as typeof fetch;
  });
  afterEach(() => {
    useStore.setState(pristine, true);
    globalThis.fetch = realFetch;
    reads.length = 0;
  });
  /** home's sign-in as it last said */
  const auth = (mode: BackendAuth["mode"], you: BackendAuth["you"]): void => {
    const home = useStore.getState().home;
    const a: BackendAuth = { mode, you, youId: null, refused: { count: 0, recent: [] }, callers: [], pending: [], hasToken: you !== "none", needed: false };
    useStore.setState({ authByBackend: { [home]: a } });
  };
  const settle = () => new Promise((r) => setTimeout(r, 10));

  const info = (lastRun: SweepLogEntry | null): SweepInfo => ({
    items: [],
    settings: { on: false, cron: "0 4 * * *", spans: { shell: 1, chat: 1, run: 1, transcript: 1, pr: 1, outside: 1 }, auto: [], prs: false },
    lastRun,
    swept: { shells: [], chats: [] },
    ask: null,
  });
  const entry = (at: number): SweepLogEntry => ({ at, by: "eric", items: [], outcomes: [{ key: "shell:s1", result: "closed" }] });
  const sweepLines = () => useStore.getState().feed.filter((f) => f.kind === "sweep").length;

  test("the event reads the sweep; a newer close ends its agents' panels once; the same close again ends nothing", async () => {
    auth("enforce", "page");
    useStore.setState({ sweep: info({ ...entry(1), outcomes: [] }), panels: ["/agent/shell:s1", "/agent/run:other"], sweepEnded: [] });
    served = info(entry(2));
    useStore.getState().applyEvent({ type: "sweep" });
    await settle();
    expect(reads).toEqual(["/api/sweep"]);
    expect(useStore.getState().sweep).toEqual(served);
    expect(useStore.getState().panels).toEqual(["/agent/run:other"]);
    expect(useStore.getState().sweepEnded).toEqual(["shell:s1"]);
    expect(sweepLines()).toBe(1);
    // a restored shell keeps its id: its panel opened again must survive the
    // same close arriving again with a resume or a settings change
    useStore.setState({ panels: ["/agent/shell:s1", "/agent/run:other"], sweepEnded: [] });
    useStore.getState().applyEvent({ type: "sweep" });
    await settle();
    expect(useStore.getState().panels).toEqual(["/agent/shell:s1", "/agent/run:other"]);
    expect(useStore.getState().sweepEnded).toEqual([]);
    expect(sweepLines()).toBe(1);
  });

  test("a first read takes the sweep; an old close in it ends nothing", async () => {
    auth("enforce", "cli");
    useStore.setState({ sweep: null, panels: ["/agent/shell:s1"] });
    served = info(entry(2));
    useStore.getState().applyEvent({ type: "sweep" });
    await settle();
    expect(reads).toEqual(["/api/sweep"]);
    expect(useStore.getState().sweep).toEqual(served);
    expect(useStore.getState().panels).toEqual(["/agent/shell:s1"]);
    expect(sweepLines()).toBe(0);
  });

  test("an enforcing home that took the page for a caller without admin is not read", async () => {
    served = info(entry(2));
    for (const you of ["none", "shell"] as const) {
      auth("enforce", you);
      useStore.getState().applyEvent({ type: "sweep" });
    }
    await settle();
    expect(reads).toEqual([]);
    expect(useStore.getState().authByBackend[useStore.getState().home]?.needed).toBe(false);
  });

  test("a home that does not enforce is read with no token", async () => {
    served = info(entry(2));
    for (const mode of ["off", "log"] as const) {
      auth(mode, "none");
      useStore.getState().applyEvent({ type: "sweep" });
      await settle();
    }
    expect(reads).toEqual(["/api/sweep", "/api/sweep"]);
    expect(useStore.getState().sweep?.lastRun?.at).toBe(2);
  });

  test("an event that sends no read leaves a sheet's read in flight to land", async () => {
    // home's sign-in not read yet: the event reads nothing, and the sheet's
    // own read (loadSweep, which reads whatever) still lands
    served = info(entry(4));
    let open: () => void = () => {};
    globalThis.fetch = (async () => {
      await new Promise<void>((r) => (open = r));
      return new Response(JSON.stringify(served), { status: 200 });
    }) as unknown as typeof fetch;
    const loading = useStore.getState().loadSweep();
    useStore.getState().applyEvent({ type: "sweep" });
    await settle();
    open();
    await loading;
    expect(useStore.getState().sweep?.lastRun?.at).toBe(4);
  });

  test("only the newest event's read is taken", async () => {
    auth("enforce", "page");
    useStore.setState({ sweep: info(null) });
    const answers = [info(entry(5)), info(entry(9))];
    const gates: (() => void)[] = [];
    globalThis.fetch = (async () => {
      const body = answers.shift();
      await new Promise<void>((r) => gates.push(r));
      return new Response(JSON.stringify(body), { status: 200 });
    }) as unknown as typeof fetch;
    useStore.getState().applyEvent({ type: "sweep" });
    useStore.getState().applyEvent({ type: "sweep" });
    await settle();
    // the second read answers first, then the first, older one
    gates[1]?.();
    await settle();
    gates[0]?.();
    await settle();
    expect(useStore.getState().sweep?.lastRun?.at).toBe(9);
  });
});

describe("chats, agents and popups as dock panels (FR-047)", () => {
  const pristine = useStore.getState();
  const g = globalThis as unknown as { localStorage?: unknown };
  beforeEach(() => {
    const kept = new Map<string, string>();
    g.localStorage = { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) };
    useStore.setState({
      panels: [],
      activePanel: null,
      dockLayout: { columns: [] },
      sheet: null,
      stripPage: null,
      settings: { ...pristine.settings, itemTabs: [], openIn: "dock" },
    });
  });
  afterEach(() => {
    delete g.localStorage;
    useStore.setState({
      panels: pristine.panels,
      activePanel: pristine.activePanel,
      dockLayout: pristine.dockLayout,
      sheet: pristine.sheet,
      stripPage: pristine.stripPage,
      settings: pristine.settings,
    });
  });

  test("a chat's panel pops out to a window of its own and comes back to its slot", () => {
    const w = globalThis as unknown as { window?: unknown };
    const opened: { url: string; name: string }[] = [];
    let win: { focus: () => void } | null = { focus: () => {} };
    w.window = { location: { href: "http://a.test/", search: "" }, open: (url: string, name: string) => (opened.push({ url, name }), win) };
    const chat = runPanel("1a2b3c4d");
    try {
      useStore.setState({ repos: [repo("a")], loaded: true, popped: {}, recalled: [] });
      useStore.getState().openPanel("a");
      useStore.getState().openPanel(chat);
      useStore.getState().popOut(chat);
      let s = useStore.getState();
      expect(opened).toHaveLength(1);
      expect(opened[0]?.name).toBe("canopy:pop:run:1a2b3c4d");
      const u = new URL(opened[0]?.url ?? "");
      expect([u.searchParams.get("view"), u.searchParams.get("run"), u.searchParams.get("popped")]).toEqual(["run", "1a2b3c4d", "1"]);
      expect(s.panels).toEqual(["a"]);
      expect(s.popped).toEqual({ [chat]: 1 });
      // back at its slot, though no repo is its
      useStore.getState().returnPanel(chat);
      s = useStore.getState();
      expect(s.panels).toEqual(["a", chat]);
      expect(s.popped).toEqual({});
      // a blocked window leaves the panel where it was
      win = null;
      useStore.getState().popOut(chat);
      expect(opened).toHaveLength(2);
      expect(useStore.getState().panels).toEqual(["a", chat]);
      win = { focus: () => {} };
      // "waiting on you" and an agent's panel go to their own windows too
      // (FR-084), each named apart and saying it is popped
      useStore.getState().openPanel(WAITING_PANEL);
      useStore.getState().popOut(WAITING_PANEL);
      const agent = agentPanel("claude:abc");
      useStore.getState().openPanel(agent);
      useStore.getState().popOut(agent);
      expect(opened.slice(2).map((o) => o.name)).toEqual(["canopy:pop:popup:waiting", "canopy:pop:agent:claude:abc"]);
      expect(opened.slice(2).map((o) => new URL(o.url).search)).toEqual(["?view=popup&popup=waiting&popped=1", "?view=agent&card=claude%3Aabc&popped=1"]);
      s = useStore.getState();
      expect(s.panels).toEqual(["a", chat]);
      expect(Object.keys(s.popped).sort()).toEqual([agent, WAITING_PANEL].sort());
      // the command line's transcript is this page's, so its panel has no window
      useStore.getState().openPanel(CLI_PANEL);
      useStore.getState().popOut(CLI_PANEL);
      expect(opened).toHaveLength(4);
      expect(useStore.getState().panels).toContain(CLI_PANEL);
    } finally {
      delete w.window;
      useStore.setState({ repos: [], loaded: false, popped: {}, recalled: [] });
    }
  });

  test("a window of one thing has no dock, so a panel asked for there opens in a window of its own (FR-084)", () => {
    const w = globalThis as unknown as { window?: unknown };
    const opened: string[] = [];
    const at = (search: string) => {
      w.window = { location: { href: `http://a.test/${search}`, search }, open: (_url: string, name: string) => (opened.push(name), { focus: () => {} }) };
    };
    try {
      useStore.setState({ repos: [repo("a"), repo("b")], loaded: true, popped: {}, recalled: [] });
      // a popup's window: a repo's panel, a chat's and another popup's
      at("?view=popup&popup=waiting");
      useStore.getState().openPanel("a");
      useStore.getState().openPanel(runPanel("1a2b3c4d"));
      useStore.getState().openPanel(popupPanel("inbox"));
      expect(opened).toEqual(["canopy:a", "canopy:run:1a2b3c4d", "canopy:popup:inbox"]);
      expect(useStore.getState().panels).toEqual([]);
      // the command line's transcript has no window, and the window's own
      // panel is the one it shows already
      useStore.getState().openPanel(CLI_PANEL);
      useStore.getState().openPanel(WAITING_PANEL);
      expect(opened).toHaveLength(3);
      // a repo's solo window: another repo's panel, never its own
      at("?repo=a&view=solo");
      useStore.getState().openPanel("a");
      useStore.getState().openPanel("b");
      expect(opened.slice(3)).toEqual(["canopy:b"]);
    } finally {
      delete w.window;
      useStore.setState({ repos: [], loaded: false, popped: {}, recalled: [] });
    }
  });

  test("openPanel's into places a new panel as a tab or a column whatever the arrangement", () => {
    useStore.getState().openPanel("a");
    useStore.getState().openPanel("b", "tabs");
    expect(cellOf(useStore.getState().dockLayout, "a")?.panels).toEqual(["a", "b"]);
    expect(useStore.getState().activePanel).toBe("b");
    useStore.getState().openPanel("c", "columns");
    const l = useStore.getState().dockLayout;
    expect(l.columns.length).toBe(2);
    expect(cellOf(l, "c")?.panels).toEqual(["c"]);
  });

  test("dockItem opens the item's panel, out of every shell window's tab and off its sheet", () => {
    const s = useStore.getState();
    const inbox = { kind: "popup" as const, ref: "inbox", label: "inbox" };
    s.tabItem("strip", inbox);
    expect(useStore.getState().settings.itemTabs.map((t) => t.ref)).toEqual(["inbox"]);
    expect(useStore.getState().stripPage).toBe(itemTabId("strip", "popup", "inbox"));
    s.dockItem(inbox);
    expect(useStore.getState().panels).toEqual(["/popup/inbox"]);
    expect(useStore.getState().settings.itemTabs).toEqual([]);
    expect(useStore.getState().stripPage).toBeNull();
    // a run's sheet closes as its panel opens, here as a tab of the showing cell
    useStore.setState({ sheet: { kind: "run", runId: "r1" } });
    s.dockItem({ kind: "run", ref: "r1", label: "ask · demo", repoId: "demo" }, "tabs");
    expect(useStore.getState().sheet).toBeNull();
    expect(cellOf(useStore.getState().dockLayout, "/popup/inbox")?.panels).toEqual(["/popup/inbox", "/run/r1"]);
    // waiting on you keeps the panel it had
    s.dockItem({ kind: "popup", ref: "waiting", label: "waiting on you" });
    expect(useStore.getState().panels).toContain(WAITING_PANEL);
    // a popup by a name it has not opens nothing
    s.dockItem({ kind: "popup", ref: "weather", label: "weather" });
    expect(useStore.getState().panels.length).toBe(3);
  });

  test("tabItem takes the item out of the dock, so it sits in one place", () => {
    const s = useStore.getState();
    const agent = { kind: "agent" as const, ref: "claude:abc", label: "claude" };
    s.dockItem(agent);
    expect(useStore.getState().panels).toEqual(["/agent/claude:abc"]);
    s.tabItem("strip", agent);
    expect(useStore.getState().panels).toEqual([]);
    expect(useStore.getState().settings.itemTabs.map((t) => t.id)).toEqual([itemTabId("strip", "agent", "claude:abc")]);
  });
});

describe("the harness weekly inbox selector", () => {
  const pristine = useStore.getState();
  const originalStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  afterEach(() => {
    useStore.setState({ repos: pristine.repos, history: pristine.history, harnessSaid: pristine.harnessSaid, settings: pristine.settings, activeWs: pristine.activeWs, workspaces: pristine.workspaces, backendOrder: pristine.backendOrder });
    if (originalStorage) Object.defineProperty(globalThis, "localStorage", originalStorage);
    else Reflect.deleteProperty(globalThis, "localStorage");
  });

  test("memoizes the quiet line and records acknowledgement outside inbox and waiting counts", () => {
    const days = Array.from({ length: 16 }, (_, index) => `2026-10-${String(index + 12).padStart(2, "0")}`);
    const weekly = (amount: number) => days.map((day) => (day >= "2026-10-19" && day <= "2026-10-25" ? amount / 7 : 0));
    const archive = (project: string, amounts: number[]): RepoHistory => ({
      project,
      sessions: 0,
      costUsd: amounts.reduce((sum, amount) => sum + amount, 0),
      tokens: 0,
      commits: 0,
      first: null,
      last: null,
      days: amounts,
      daySessions: amounts.map(() => 0),
    });
    const history: HistoryOverview = {
      available: true,
      days,
      maxDay: 1,
      fetchedAt: 1,
      repos: { canopy: archive("canopy", weekly(17)), web: archive("web", weekly(33)) },
    };
    const values = new Map<string, string>();
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      value: {
        getItem: (key: string) => values.get(key) ?? null,
        setItem: (key: string, value: string) => values.set(key, value),
      },
    });
    useStore.setState({
      repos: [repo("canopy", { harness: true }), repo("web")],
      history,
      harnessSaid: null,
      settings: { ...pristine.settings, harnessShareMax: 25 },
      backendOrder: [pristine.home],
    });

    const before = useStore.getState();
    const notice = harnessNoticeOf(before);
    if (!notice) throw new Error("the harness notice fixture should cross the line");
    expect(notice).toEqual({ key: "2026-W43", text: "last week 34% of Claude spend went into tooling (canopy)" });
    expect(harnessNoticeOf(before)).toBe(notice);
    const inbox = inboxItems(before);
    const count = waitingCount(before);

    before.sayHarness(notice.key);

    const after = useStore.getState();
    expect(after.harnessSaid).toBe("2026-W43");
    expect(values.get("canopy.harnessSaid")).toBe("2026-W43");
    expect(harnessNoticeOf(after)).toBeNull();
    expect(inboxItems(after)).toBe(inbox);
    expect(waitingCount(after)).toBe(count);
  });
});

describe("the notices the app's shell showed", () => {
  const note = (key: string) => ({ key, title: key, body: "", repoId: null });

  test("keepNote keeps the last ones by key and drops the oldest first", () => {
    const kept = new Map<string, ReturnType<typeof note>>();
    for (const key of ["a", "b", "c"]) keepNote(kept, note(key), 2);
    expect([...kept.keys()]).toEqual(["b", "c"]);
    // a key shown again is the newest, so the other one goes first
    keepNote(kept, { ...note("b"), title: "again" }, 2);
    keepNote(kept, note("d"), 2);
    expect([...kept.keys()]).toEqual(["b", "d"]);
    expect(kept.get("b")?.title).toBe("again");
  });

  test("a notice that lands on a stale denied goes out once a fresh read says granted", async () => {
    const shown: string[] = [];
    await passNotes([note("a"), note("b")], (n) => shown.push(n.key), { kept: "denied", reread: () => Promise.resolve("granted"), browser: null });
    expect(shown).toEqual(["a", "b"]);
  });

  test("a notice stays in when the fresh read still says denied, or there is none", async () => {
    const shown: string[] = [];
    await passNotes([note("a")], (n) => shown.push(n.key), { kept: "denied", reread: () => Promise.resolve("denied"), browser: null });
    await passNotes([note("a")], (n) => shown.push(n.key), { kept: "default", reread: () => Promise.resolve(null), browser: "granted" });
    expect(shown).toEqual([]);
  });

  test("a kept granted shows at once, and a browser goes by its own permission", async () => {
    const shown: string[] = [];
    let reads = 0;
    const reread = () => (reads++, Promise.resolve("denied" as const));
    await passNotes([note("a")], (n) => shown.push(n.key), { kept: "granted", reread, browser: null });
    await passNotes([note("b")], (n) => shown.push(n.key), { kept: null, reread, browser: "granted" });
    await passNotes([note("c")], (n) => shown.push(n.key), { kept: null, reread, browser: "default" });
    await passNotes([note("d")], (n) => shown.push(n.key), { kept: null, reread, browser: null });
    expect(shown).toEqual(["a", "b"]);
    expect(reads).toBe(0);
  });

  test("keepNote holds 50 by default", () => {
    const kept = new Map<string, ReturnType<typeof note>>();
    for (let i = 0; i < 60; i++) keepNote(kept, note(`k${i}`));
    expect(kept.size).toBe(50);
    expect(kept.has("k9")).toBe(false);
    expect(kept.has("k10")).toBe(true);
    expect(kept.has("k59")).toBe(true);
  });
});
