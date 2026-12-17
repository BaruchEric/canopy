/** Several runs on one repo in the page's store (FR-073): which run a card
 *  shows, where a chat's message goes, and what a run going there no longer
 *  stops. The backend is a fetch that answers the three routes used. */
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import type { Flow, Repo, Run } from "../../src/core/types";
import { saidNow } from "./said";
import { itemTabId } from "./sectiontabs";
import { checkoutInUse, checkoutRunsFor, memberFlowNotes, ownBranchBeside, runFor, runsFor, useStore } from "./store";

const pristine = useStore.getState();
const realFetch = globalThis.fetch;

const repo = (id: string): Repo => ({ id, name: id, path: `/dev/${id}`, group: "", source: "launch", status: null });
const run = (id: string, over: Partial<Run> = {}): Run => ({
  id,
  repoId: "app",
  action: "ask",
  verb: "ask",
  progress: "asking",
  expectsChange: false,
  chat: false,
  harness: "claude",
  note: "",
  status: "working",
  startedAt: 1,
  steps: [],
  prompt: null,
  ...over,
});
const chat = (id: string, status: Run["status"], startedAt: number, over: Partial<Run> = {}): Run =>
  run(id, { action: "chat", verb: "chat", chat: true, status, startedAt, ...over });
const byId = (...runs: Run[]): Record<string, Run> => Object.fromEntries(runs.map((r) => [r.id, r]));

interface Call {
  path: string;
  body: Record<string, unknown>;
}
let calls: Call[] = [];
let started = 0;

beforeEach(() => {
  calls = [];
  started = 0;
  useStore.setState({ ...pristine, repos: [repo("app"), repo("_incubator/seed")], runs: {}, flowRuns: {}, flows: {}, sheet: null }, true);
  globalThis.fetch = (async (url: string | URL | Request, init?: RequestInit) => {
    const u = new URL(String(url), "http://x");
    const body = (init?.body ? JSON.parse(String(init.body)) : {}) as Record<string, unknown>;
    calls.push({ path: u.pathname, body });
    if (u.pathname === "/api/repos/run") {
      started += 1;
      const note = typeof body["note"] === "string" ? body["note"] : "";
      return Response.json(chat(`new${started}`, note ? "working" : "idle", 100 + started, { repoId: u.searchParams.get("id") ?? "", note }), { status: 201 });
    }
    const id = typeof body["id"] === "string" ? body["id"] : "";
    const live = useStore.getState().runs[id];
    if (u.pathname === "/api/runs/say" && live) return Response.json({ ...live, status: "working" });
    if (u.pathname === "/api/runs/name" && live) return Response.json({ ...live, name: body["name"], nameBy: "hand" });
    return Response.json({ error: "no such run" }, { status: 404 });
  }) as unknown as typeof fetch;
});

afterEach(() => {
  globalThis.fetch = realFetch;
  useStore.setState(pristine, true);
});

describe("the runs going on a repo", () => {
  test("runsFor lists them oldest first, without a coordinator, a flow's step, an ended run or another repo's", () => {
    useStore.setState({
      runs: byId(
        chat("c2", "idle", 5),
        run("job", { startedAt: 3 }),
        chat("c1", "idle", 1),
        run("done", { status: "done", startedAt: 9 }),
        run("coord", { action: "coordinate", verb: "coordinate", chat: true, startedAt: 2 }),
        run("step", { startedAt: 4 }),
        run("other", { repoId: "elsewhere" }),
      ),
      flowRuns: { step: "f1" },
    });
    expect(runsFor(useStore.getState(), "app").map((r) => r.id)).toEqual(["c1", "job", "c2"]);
    expect(runsFor(useStore.getState(), "nowhere")).toEqual([]);
  });

  test("the card shows the run that needs a person most, and a live run over a newer finished one", () => {
    useStore.setState({ runs: byId(chat("c", "idle", 9), run("job", { startedAt: 3 }), run("done", { status: "done", startedAt: 20 })) });
    expect(runFor(useStore.getState(), "app")?.id).toBe("job");
    useStore.setState({ runs: byId(chat("c", "idle", 9), run("job", { startedAt: 3 }), run("ask", { status: "waiting", startedAt: 2 })) });
    expect(runFor(useStore.getState(), "app")?.id).toBe("ask");
    useStore.setState({ runs: byId(run("old", { status: "done", startedAt: 1 }), run("new", { status: "failed", startedAt: 2 })) });
    expect(runFor(useStore.getState(), "app")?.id).toBe("new");
  });
});

describe("a chat on a repo that has runs going", () => {
  test("a plain chat shows the newest chat going, and starts one where none is", async () => {
    useStore.setState({ runs: byId(run("job"), chat("c1", "idle", 2), chat("c2", "working", 5)) });
    expect(await useStore.getState().openChat("app")).toBe("c2");
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "c2" });
    expect(calls).toEqual([]);

    useStore.setState({ runs: byId(run("job")), sheet: null });
    expect(await useStore.getState().openChat("app")).toBe("new1");
    expect(calls.map((c) => c.path)).toEqual(["/api/repos/run"]);
    expect(calls[0]?.body).toMatchObject({ action: "chat", note: "" });
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "new1" });
    expect(Object.keys(useStore.getState().runs).sort()).toEqual(["job", "new1"]);
  });

  test("a new chat starts beside the chats going", async () => {
    useStore.setState({ runs: byId(chat("c1", "idle", 2)) });
    expect(await useStore.getState().openChat("app", "", true)).toBe("new1");
    expect(calls.map((c) => c.path)).toEqual(["/api/repos/run"]);
    expect(runsFor(useStore.getState(), "app").map((r) => r.id)).toEqual(["c1", "new1"]);
  });

  test("a message goes into the newest chat between turns, else into a new chat, whatever else is at work", async () => {
    useStore.setState({ runs: byId(run("job"), chat("c1", "idle", 2), chat("c2", "idle", 5), chat("busy", "working", 9)) });
    expect(await useStore.getState().openChat("app", "merge the branch")).toBe("c2");
    expect(calls).toEqual([{ path: "/api/runs/say", body: { id: "c2", text: "merge the branch" } }]);
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "c2" });

    calls = [];
    useStore.setState({ runs: byId(run("job"), chat("busy", "working", 9)) });
    expect(await useStore.getState().openChat("app", "merge the branch")).toBe("new1");
    expect(calls.map((c) => [c.path, c.body["note"]])).toEqual([["/api/repos/run", "merge the branch"]]);
  });

  test("text for the repo's agent goes the same way, and never refuses for a run at work", async () => {
    useStore.setState({ runs: byId(run("job"), chat("c1", "idle", 2)), terms: [] });
    expect(await useStore.getState().sendToAgent("app", "look at this")).toBe("said");
    expect(calls).toEqual([{ path: "/api/runs/say", body: { id: "c1", text: "look at this" } }]);

    calls = [];
    useStore.setState({ runs: byId(run("job")), terms: [] });
    expect(await useStore.getState().sendToAgent("app", "look at this")).toBe("started");
    expect(calls.map((c) => c.path)).toEqual(["/api/repos/run"]);
  });
});

describe("starting beside the runs going", () => {
  test("a job's plan opens with runs going, and a seed shows the one run it takes", () => {
    useStore.setState({ runs: byId(run("job"), chat("c1", "idle", 2), run("seeded", { repoId: "_incubator/seed" })) });
    useStore.getState().plan("app", "ask");
    expect(useStore.getState().sheet).toEqual({ kind: "plan", repoId: "app", action: "ask" });
    useStore.getState().plan("_incubator/seed", "ask");
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "seeded" });
  });

  test("a checkout is in use while a run, a chat between turns or a workflow is going in it (FR-080)", () => {
    const branch = { name: "run/x", target: "main", base: "b", dir: "/w", origin: "o", state: "working" as const };
    const going = (over: Partial<Flow> = {}): Flow => ({ id: "f1", repoId: "app", workflow: "ship", verb: "ship", note: "", status: "working", steps: [], current: 0, startedAt: 1, ...over });
    const s = () => useStore.getState();
    expect(checkoutInUse(s(), "app")).toBe(false);
    // a run on a branch has a worktree of its own, and an ended run is gone
    useStore.setState({ runs: byId(run("onbranch", { branch }), run("done", { status: "done" })) });
    expect(checkoutInUse(s(), "app")).toBe(false);
    useStore.setState({ runs: byId(chat("c1", "idle", 2)) });
    expect(checkoutInUse(s(), "app")).toBe(true);
    expect(checkoutInUse(s(), "lib")).toBe(false);
    // a workspace run works in its other members' checkouts too
    useStore.setState({ runs: byId(run("across", { repoId: "lib", workspace: "pair", alsoIn: ["app"] }), run("onbranch", { branch })) });
    expect(checkoutRunsFor(s(), "app").map((r) => r.id)).toEqual(["across"]);
    expect(runsFor(s(), "app").map((r) => r.id)).toEqual(["onbranch"]);
    expect(checkoutInUse(s(), "app")).toBe(true);
    // a workflow in the checkout, not one on a branch or one that ended
    useStore.setState({ runs: {}, flows: { f1: going() } });
    expect(checkoutInUse(s(), "app")).toBe(true);
    useStore.setState({ flows: { f1: going({ status: "done" }) } });
    expect(checkoutInUse(s(), "app")).toBe(false);
    useStore.setState({ flows: { f1: going({ branch }) } });
    expect(checkoutInUse(s(), "app")).toBe(false);
  });

  test("a run that starts beside what is going gets a branch of its own while a slot is free (FR-080)", () => {
    const on = (origin: string) => ({ name: `run/${origin}`, target: "main", base: "b", dir: `/w/${origin}`, origin, state: "working" as const });
    const app = repo("app");
    const s = () => useStore.getState();
    expect(ownBranchBeside(s(), app)).toBe(false);
    useStore.setState({ runs: byId(chat("c1", "idle", 2)) });
    expect(ownBranchBeside(s(), app)).toBe(true);
    // a checkout on another host or the forge takes no branch run, and a seed keeps its one run
    expect(ownBranchBeside(s(), { ...app, host: "mini" })).toBe(false);
    expect(ownBranchBeside(s(), { ...app, forge: { kind: "forgejo", slug: "o/app", clone: "ssh://git.example/o/app.git", branch: "main", updated: 0, private: true, empty: false } })).toBe(false);
    useStore.setState({ runs: byId(run("seeded", { repoId: "_incubator/seed" })) });
    expect(ownBranchBeside(s(), repo("_incubator/seed"))).toBe(false);
    // every branch slot taken: the run shares the checkout, as before
    useStore.setState({ runs: byId(chat("c1", "idle", 2), run("b1", { branch: on("o1") }), run("b2", { branch: on("o2") }), run("b3", { branch: on("o3") })) });
    expect(ownBranchBeside(s(), app)).toBe(false);
    useStore.setState({ runs: byId(chat("c1", "idle", 2), run("b1", { branch: on("o1") }), run("b2", { branch: on("o2") })) });
    expect(ownBranchBeside(s(), app)).toBe(true);
  });

  test("a workspace run's pre-flight lists the workflows going in the other members", () => {
    const going: Flow = { id: "f1", repoId: "lib", workflow: "tidy", verb: "tidy", note: "", status: "gated", steps: [], current: 0, startedAt: 1 };
    useStore.setState({
      repos: [repo("app"), repo("lib"), repo("docs")],
      workspaces: [{ name: "pair", repos: ["/dev/app", "/dev/lib"] }],
      flows: { f1: going, f2: { ...going, id: "f2", repoId: "app", verb: "ship" }, f3: { ...going, id: "f3", repoId: "docs" } },
    });
    const s = useStore.getState();
    // the primary's own workflow has its own line on the sheet, and docs is no member
    expect(memberFlowNotes(s, "pair", "app")).toEqual(["The tidy workflow is going in lib. This run starts beside it, and the workflow's checks see what the run changes."]);
    expect(memberFlowNotes(s, undefined, "app")).toEqual([]);
    expect(memberFlowNotes(s, "gone", "app")).toEqual([]);
  });

  test("a workflow's plan opens beside the runs going, one at work among them; a seed shows its run", () => {
    const branch = { name: "run/x", target: "main", base: "b", dir: "/w", origin: "o", state: "working" as const };
    useStore.setState({ runs: byId(chat("c1", "idle", 2), run("onbranch", { branch })) });
    useStore.getState().planFlow("app", "ship");
    expect(useStore.getState().sheet).toEqual({ kind: "flow-plan", repoId: "app", workflow: "ship" });
    useStore.setState({ sheet: null, runs: byId(chat("c1", "idle", 2), run("job"), run("seeded", { repoId: "_incubator/seed" })) });
    useStore.getState().planFlow("app", "ship");
    expect(useStore.getState().sheet).toEqual({ kind: "flow-plan", repoId: "app", workflow: "ship" });
    useStore.getState().planFlow("_incubator/seed", "ship");
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "seeded" });
  });
});

describe("a run's name", () => {
  test("renameRun sends the name and keeps the run the backend answers with", async () => {
    useStore.setState({ runs: byId(chat("c1", "idle", 2, { name: "look around", nameBy: "words" })) });
    await useStore.getState().renameRun("c1", "peer sync");
    expect(calls).toEqual([{ path: "/api/runs/name", body: { id: "c1", name: "peer sync" } }]);
    expect(useStore.getState().runs["c1"]).toMatchObject({ name: "peer sync", nameBy: "hand" });
  });

  test("a kept run is not renamed", async () => {
    useStore.setState({ runs: byId(chat("k", "done", 2, { kept: true })) });
    await useStore.getState().renameRun("k", "peer sync");
    expect(calls).toEqual([]);
  });

  test("a start keeps the copy the stream brought first, with the name it carries", async () => {
    globalThis.fetch = (async () => {
      // the stream's broadcast lands before the start's own answer
      useStore.setState((s) => ({ runs: { ...s.runs, n: chat("n", "working", 50, { name: "slow build", nameBy: "model" }) } }));
      return Response.json(chat("n", "working", 50, { name: "look at why the build", nameBy: "words" }), { status: 201 });
    }) as unknown as typeof fetch;
    expect(await useStore.getState().startRun("app", "chat", "look at why the build is slow")).toBe("n");
    expect(useStore.getState().runs["n"]?.name).toBe("slow build");
  });
});

describe("an agent opened the way Settings says (FR-091)", () => {
  const inChat = () => useStore.setState((s) => ({ settings: { ...s.settings, agentIn: "chat" as const } }));

  test("as a shell it is openTerm's, with the pick, the words and the name", async () => {
    await useStore.getState().openAgent("app", { place: "strip", prompt: "fix it", pick: { harness: "codex" }, label: "spare" });
    expect(calls).toEqual([]);
    expect(useStore.getState().terms.map((t) => [t.place, t.start, t.prompt, t.harness, t.label])).toEqual([["strip", "agent", "fix it", "codex", "spare"]]);
  });

  const tabs = () => useStore.getState().settings.itemTabs.map((t) => [t.place, t.kind, t.ref, t.repoId]);
  const shellsOpenIn = (shell: "auto" | "panel" | "strip" | "tab" | "window") => useStore.setState((s) => ({ settings: { ...s.settings, shell } }));

  test("as a chat it starts one on the pick, with the words and the name, as a tab in the panel it was asked for in", async () => {
    inChat();
    await useStore.getState().openAgent("app", { place: "panel", prompt: "fix it", pick: { profile: "offline" }, label: "offline" });
    // the panel it opens asks for its tasks as well
    const starts = calls.filter((c) => c.path === "/api/repos/run");
    expect(starts).toHaveLength(1);
    expect(starts[0]).toMatchObject({ path: "/api/repos/run", body: { action: "chat", note: "fix it", profile: "offline", name: "offline" } });
    const s = useStore.getState();
    expect(s.terms).toEqual([]);
    expect(s.sheet).toBeNull();
    expect(s.panels).toEqual(["app"]);
    expect(tabs()).toEqual([["panel", "run", "new1", "app"]]);
    expect(s.panelPage).toMatchObject({ id: itemTabId("panel", "run", "new1"), repoId: "app" });
  });

  test("a start from the strip lands as a tab there", async () => {
    inChat();
    await useStore.getState().openAgent("app", { place: "strip", pick: { harness: "codex" } });
    const s = useStore.getState();
    expect(s.sheet).toBeNull();
    expect(tabs()).toEqual([["strip", "run", "new1", "app"]]);
    expect(s.stripPage).toBe(itemTabId("strip", "run", "new1"));
  });

  test("with no place asked for it follows the shells' setting: auto is the panel when it is open, else the strip", async () => {
    inChat();
    await useStore.getState().openAgent("app");
    expect(tabs()).toEqual([["strip", "run", "new1", "app"]]);
    useStore.getState().openPanel("app");
    await useStore.getState().openAgent("app", { prompt: "and this" });
    expect(tabs()).toEqual([["strip", "run", "new1", "app"], ["panel", "run", "new2", "app"]]);
    shellsOpenIn("strip");
    await useStore.getState().openAgent("app", { prompt: "and that" });
    expect(tabs().at(-1)).toEqual(["strip", "run", "new3", "app"]);
  });

  test("a new chat from the menu or the pre-flight lands the same way; where agents open in shells it shows over the page", async () => {
    shellsOpenIn("strip");
    await useStore.getState().openChat("app", "", true);
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "new1" });
    expect(tabs()).toEqual([]);
    inChat();
    await useStore.getState().openChat("app", "", true);
    useStore.getState().plan("app", "chat");
    await useStore.getState().startRun("app", "chat", "go");
    expect(useStore.getState().sheet).toBeNull();
    expect(tabs()).toEqual([["strip", "run", "new2", "app"], ["strip", "run", "new3", "app"]]);
    // a run that is no chat still shows over the page
    await useStore.getState().startRun("app", "ask", "why");
    expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "new4" });
  });

  describe("in a browser", () => {
    const g = globalThis as unknown as { window?: unknown; document?: unknown; getComputedStyle?: unknown };
    const real = { document: g.document, getComputedStyle: g.getComputedStyle };
    interface Popup {
      url: string;
      name: string;
      features: string | undefined;
      closed: boolean;
    }
    let popups: Popup[] = [];
    /** a page at `search` whose window.open gives windows, or none */
    const browser = (search = "", blocks = false) => {
      popups = [];
      g.getComputedStyle = () => ({ colorScheme: "dark" });
      g.document = { documentElement: {} };
      g.window = {
        location: { href: `http://a.test/${search}`, search },
        open: (url: string, name: string, features?: string) => {
          if (blocks) return null;
          const p: Popup = { url, name, features, closed: false };
          popups.push(p);
          return {
            focus: () => {},
            close: () => (p.closed = true),
            get closed() {
              return p.closed;
            },
            set name(v: string) {
              p.name = v;
            },
            location: { replace: (to: string) => (p.url = to) },
            document: { title: "", documentElement: { style: {} }, body: { style: {}, textContent: "" } },
          };
        },
      };
    };
    afterEach(() => {
      delete g.window;
      g.document = real.document;
      g.getComputedStyle = real.getComputedStyle;
    });

    test("set to a tab or a window, it opens one in the press and sends it to the chat", async () => {
      for (const [target, run] of [["tab", "new1"], ["window", "new2"]] as const) {
        browser();
        inChat();
        shellsOpenIn(target);
        const started = useStore.getState().openAgent("app", { prompt: "go" });
        // before the backend has answered, so the browser allows it
        expect(popups.map((p) => p.url)).toEqual([""]);
        expect(popups[0]?.features === undefined).toBe(target === "tab");
        await started;
        expect(popups).toHaveLength(1);
        expect(new URL(popups[0]?.url ?? "").search).toBe(`?view=run&run=${run}`);
        // the name a second ask for the chat's window finds it by
        expect(popups[0]?.name).toBe(`canopy:run:${run}`);
        expect(useStore.getState().sheet).toBeNull();
        expect(tabs()).toEqual([]);
      }
    });

    test("a place that was asked for beats the setting, as a shell's does", async () => {
      browser();
      inChat();
      shellsOpenIn("window");
      await useStore.getState().openAgent("app", { place: "strip" });
      expect(popups).toEqual([]);
      expect(tabs()).toEqual([["strip", "run", "new1", "app"]]);
    });

    test("a window the browser blocked, or one closed while it waited, leaves the chat over the page", async () => {
      browser("", true);
      inChat();
      shellsOpenIn("window");
      await useStore.getState().openAgent("app");
      expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "new1" });
      expect(saidNow()?.text).toContain("blocked the chat's window");
      browser();
      const started = useStore.getState().openAgent("app", { prompt: "go" });
      const popup = popups[0];
      if (popup) popup.closed = true;
      await started;
      expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "new2" });
    });

    test("a chat the backend refuses takes its window with it", async () => {
      browser();
      inChat();
      shellsOpenIn("window");
      globalThis.fetch = (async () => Response.json({ error: "codex is not installed here" }, { status: 409 })) as unknown as typeof fetch;
      await expect(useStore.getState().openAgent("app")).rejects.toThrow("codex is not installed here");
      expect(popups.map((p) => p.closed)).toEqual([true]);
    });

    test("a window of one thing has no strip: a repo's own takes the tab, a shell's opens a window, another's shows it over itself", async () => {
      inChat();
      browser("?repo=app&view=solo");
      await useStore.getState().openAgent("app");
      expect(tabs()).toEqual([["panel", "run", "new1", "app"]]);
      browser("?repo=app&view=shell");
      await useStore.getState().openAgent("app", { place: "panel", prompt: "go" });
      expect(popups).toHaveLength(1);
      browser("?view=popup&popup=inbox");
      await useStore.getState().openAgent("app", { prompt: "go" });
      expect(popups).toEqual([]);
      expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "new3" });
      expect(tabs()).toHaveLength(1);
    });

    test("showing a chat that has a tab brings the tab forward, opening its panel", async () => {
      browser();
      inChat();
      await useStore.getState().openAgent("app", { place: "strip" });
      await useStore.getState().openAgent("app", { place: "panel", prompt: "go" });
      useStore.setState({ stripPage: null, panels: [], sheet: { kind: "search" } });
      useStore.getState().showRun("new1");
      expect(useStore.getState().stripPage).toBe(itemTabId("strip", "run", "new1"));
      expect(useStore.getState().sheet).toBeNull();
      const asked = useStore.getState().panelPage?.n ?? 0;
      useStore.getState().showRun("new2");
      expect(useStore.getState().panels).toEqual(["app"]);
      expect(useStore.getState().panelPage).toEqual({ id: itemTabId("panel", "run", "new2"), repoId: "app", n: asked + 1 });
      // a view with no dock shows it over the page
      browser("?view=agents");
      useStore.getState().showRun("new2");
      expect(useStore.getState().sheet).toEqual({ kind: "run", runId: "new2" });
    });
  });

  test("words handed to the agent by a panel's button start a chat in that panel, whatever the setting", async () => {
    inChat();
    shellsOpenIn("strip");
    expect(await useStore.getState().sendToAgent("app", "save my work", "panel")).toBe("started");
    expect(tabs()).toEqual([["panel", "run", "new1", "app"]]);
  });

  test("a chat dismissed takes its tab along", async () => {
    inChat();
    await useStore.getState().openAgent("app", { place: "strip" });
    globalThis.fetch = (async () => Response.json({ ok: true })) as unknown as typeof fetch;
    await useStore.getState().dismissRun("new1");
    expect(tabs()).toEqual([]);
    expect(useStore.getState().stripPage).toBeNull();
  });

  test("with the checkout in use and nothing to say, the pre-flight opens with the pick", async () => {
    inChat();
    useStore.setState({ runs: byId(run("busy")) });
    await useStore.getState().openAgent("app", { pick: { harness: "codex" } });
    expect(calls).toEqual([]);
    expect(useStore.getState().sheet).toEqual({ kind: "plan", repoId: "app", action: "chat", chat: { pick: { harness: "codex" } } });
  });

  test("a repo a chat cannot run in still gets a shell", async () => {
    inChat();
    useStore.setState((s) => ({ repos: [...s.repos, { ...repo("far"), host: "box" }] }));
    await useStore.getState().openAgent("far", { place: "strip" });
    await useStore.getState().openAgent("_incubator/seed", { place: "strip" });
    expect(calls).toEqual([]);
    expect(useStore.getState().terms.map((t) => [t.repoId, t.start])).toEqual([
      ["far", "agent"],
      ["_incubator/seed", "agent"],
    ]);
  });

  test("a kept worktree's agent works in the tree's own card", async () => {
    inChat();
    const tree = { slug: "try-it", dir: "/trees/try-it", branch: "try/it" };
    useStore.setState((s) => ({
      repos: [...s.repos, { ...repo("trees/try-it"), path: tree.dir }],
      trees: { [s.home]: { root: "/trees", ports: "", repos: [{ repoId: "app", trees: [tree] }] } } as unknown as typeof s.trees,
    }));
    await useStore.getState().openAgent("app", { label: tree.branch, tree: tree.slug });
    expect(useStore.getState().runs["new1"]?.repoId).toBe("trees/try-it");
    // among the shells of the card it was started from, as its shell is
    expect(tabs()).toEqual([["strip", "run", "new1", "app"]]);
    expect(calls[0]?.body["name"]).toBeUndefined();
  });

  test("a chat the backend refuses rejects with its words", async () => {
    inChat();
    globalThis.fetch = (async () => Response.json({ error: "codex is not installed here" }, { status: 409 })) as unknown as typeof fetch;
    await expect(useStore.getState().openAgent("app", { pick: { harness: "codex" } })).rejects.toThrow("codex is not installed here");
  });
});
