import { HealthView } from "./components/HealthPage";
import { AgentsView, ClockView, CostsView, KitView, Library, ManagerView, PeopleView, PluginsView, SecretsView, SessionsView, TriggersView, WorkView, warmChunks } from "./components/LazyViews";
import { JoinedNote } from "./components/PeopleChip";
import { appTooOld, noBridge } from "./appshell";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import { Wordmark } from "./components/TopBar";
import { Dock } from "./components/Dock";
import { CardsSeam } from "./components/CardsSeam";
import { FeedDock } from "./components/Feed";
import { feedOnSide, feedPlaceShown } from "./feed";
import { RepoGrid } from "./components/RepoGrid";
import { Resizer } from "./components/Resizer";
import { RunSheet } from "./components/RunSheet";
import { triggersBadge } from "./triggers";
import { clockBadge } from "./clock";
import { workBadge, workRows } from "./work";
import { qual } from "./registry";
import { SelectBar } from "./components/SelectBar";
import { Sidebar } from "./components/Sidebar";
import { AgentSolo } from "./components/AgentSolo";
import { ContextMenus } from "./components/ContextMenus";
import { PopupSolo } from "./components/PopupSolo";
import { RunSolo } from "./components/RunSolo";
import { SectionSolo, Solo } from "./components/Solo";
import { ShellSolo, TermDock } from "./components/TermDock";
import { Crowns, SignInChip, TopBar } from "./components/TopBar";
import { NARROW, PHONE, useMedia } from "./media";
import { PANES_CHANNEL, listenPanes, parsePaneMsg, type PaneMsg } from "./panes";
import { OVER_PAGE } from "./surface";
import { CHORD_MS, chordView, copyKeyOf, pressOf, shortcutFor } from "./shortcuts";
import { stepPromptRail } from "./components/PromptRail";
import { TYPES_INTO, ringTakes, type RingPress } from "./kbfocus";
import { KbWatch, kbCopy, kbEnter, kbHide, kbMove, kbPeek, kbZone } from "./components/KbFocus";
import { Said } from "./components/Said";
import { noteCopied, onCopied, pageCopyText } from "./clipsink";
import { panelOfWindow } from "./itempanel";
import { dropAskHere, isOwnWindow, openManager, openPage, parseRoute, viewOf } from "./routes";
import { SORT_MODES, type Theme } from "./settings";
import { SIDEBAR, attentionCount, dockless, landingAll, managersAll, prsAll, statusOf, useStore, type CanopyState } from "./store";
import { idleLines } from "./standing";
import { heldEverywhere, viewShown } from "./scopeGate";
import { useShallow } from "zustand/react/shallow";
import { agentsBadge, gitBadge, healthBadge, managerBadge, type Badge, type BadgeTone } from "./badges";
import { liveCoordinators, managerRows, viewAddress, type Goal } from "./manager";
import { PickMenu, type PickGroup } from "./components/PickMenu";
import { WAITING_PANEL } from "./waiting";
import { bindNavigate } from "./clirun";
import { CommandPop } from "./components/CommandLine";
import { DictationFloat } from "./components/Dictate";

const route = parseRoute(window.location.search);

/** the line for a page inside the app that the shell's bridge cannot reach,
 *  as on macOS a page on an https backend */
const NO_BRIDGE =
  "This canopy app cannot reach its bridge from this address yet, so this page runs as it does in a browser. Sign-ins stay in the page's own storage, not the Keychain, and the app shows no menu bar count, dock badge or notifications of its own.";

interface ViewDef {
  key: string;
  label: string;
  /** what the view is for, the line under its name in the menu */
  what: string;
}

const GIT_VIEW: ViewDef = { key: "git", label: "git", what: "Every repo, live" };

/** The views in the menus they sit under: the repos and what serves them,
 *  the agents and what starts them, and the machines underneath. */
const VIEW_GROUPS: { label: string; views: ViewDef[] }[] = [
  {
    label: "repos",
    views: [
      GIT_VIEW,
      { key: "library", label: "library", what: "Tags, notes, links and dev servers" },
      { key: "ports", label: "ports", what: "What is listening, and the dev servers" },
    ],
  },
  {
    label: "agents",
    views: [
      { key: "sessions", label: "sessions", what: "Every shell and agent on every machine, in one screen" },
      { key: "agents", label: "agents", what: "Which harness starts for what, per repo and role" },
      { key: "manager", label: "manager", what: "Goals and new projects from one box: a goal's cards across repos from the top, and the incubator's projects, clarified and researched before anything is built" },
      { key: "triggers", label: "triggers", what: "Sentry issues and labeled Linear issues that start work on a branch with nobody typing, and what became of each" },
      { key: "clock", label: "clock", what: "Everything that runs by the clock, on one axis: the rangers' wakes, schedule rules, issue polls, the sweep and reminders" },
      { key: "work", label: "work", what: "Every piece of branch work: where it stands, what served it, and the lines the hubs and agents left for the next hand" },
      { key: "kit", label: "kit", what: "The skills every agent has on every machine" },
      { key: "plugins", label: "plugins", what: "Every agent plugin on every machine and the MCP servers it brings: add, update, turn on or off, remove, and the marketplaces" },
    ],
  },
  {
    label: "system",
    views: [
      { key: "health", label: "health", what: "What is broken on each backend, and what canopy is fixing" },
      { key: "costs", label: "costs", what: "What Claude, Codex, voice and dictation cost, by service, repo and run" },
      { key: "secrets", label: "secrets", what: "Names, sinks and imports; values only behind a passkey on the mini's page" },
      { key: "people", label: "people", what: "Who is on each backend, what each may do, the teams, the invites that sign people in, and who did what" },
    ],
  },
];

const VIEWS: ViewDef[] = VIEW_GROUPS.flatMap((g) => g.views);

/** the views that are not the git cockpit: their own bar, no board keys */
const OTHER_VIEWS = ["library", "ports", "sessions", "agents", "manager", "health", "costs", "triggers", "clock", "work", "kit", "plugins", "secrets", "people"];

let goalsIn: readonly unknown[] = [];
let goalsOut: Goal[] = [];

/** The live coordinators' goals as the top view reads them, worked out
 *  once per change of what they read. Needs never read the loadouts. */
function liveGoals(s: CanopyState): Goal[] {
  // a goal's standing manager's proposed lines wait on Eric there too (FR-089)
  const inputs = { runs: s.runs, flows: s.flows, landing: landingAll(s), prs: prsAll(s), loadouts: [], managers: managersAll(s) };
  const key = [inputs.runs, inputs.flows, inputs.landing, inputs.prs, inputs.managers];
  if (key.some((k, i) => k !== goalsIn[i])) {
    goalsIn = key;
    goalsOut = liveCoordinators(s.runs).map((c) => managerRows(c, inputs).goal);
  }
  return goalsOut;
}

/** A view tab's live count, or null where its view has nothing waiting. */
function badgeOf(s: CanopyState, key: string): Badge | null {
  switch (key) {
    case "git":
      return gitBadge(attentionCount(s));
    case "agents":
      return s.registryReady ? agentsBadge(Object.values(s.registry), statusOf(s)) : null;
    case "health":
      return healthBadge(s.health);
    case "triggers":
      return triggersBadge(s.triggers);
    case "clock":
      return clockBadge(s.triggers);
    case "work":
      return workBadge(workRows(s.work, s.backendOrder, { landing: s.landing, triggers: s.triggers, qual }));
    case "manager":
      return managerBadge(liveGoals(s), Object.values(s.sprouts), idleLines(managersAll(s)));
    default:
      return null;
  }
}

function ViewBadge({ k }: { k: string }) {
  const b = useStore(useShallow((s) => badgeOf(s, k)));
  if (!b) return null;
  return (
    <span className={`view-badge t-${b.tone}`} title={b.title}>
      {b.text}
    </span>
  );
}

/** The most pressing tone among the views other than `view` that carry a
 *  count: rust before lichen before sky. A string, so the selector settles. */
function elsewhereTone(s: CanopyState, view: string): BadgeTone | null {
  return worstTone(s, VIEWS, view);
}

/** The most pressing tone among `views` other than `view`. */
function worstTone(s: CanopyState, views: ViewDef[], view: string): BadgeTone | null {
  let worst: BadgeTone | null = null;
  for (const { key } of views) {
    if (key === view) continue;
    const t = badgeOf(s, key)?.tone;
    if (t && (worst === null || TONE_RANK[t] > TONE_RANK[worst])) worst = t;
  }
  return worst;
}

const TONE_RANK: Record<BadgeTone, number> = { sky: 0, lichen: 1, rust: 2 };

/** The views as one word, the one showing, with its count; the menu lists
 *  every view under its group, each with its count and what it is for. A
 *  dot after the word says another view has something to show. */
function ViewMenu({ view, navigate, shown }: { view: string; navigate: (next: string) => void; shown: typeof VIEW_GROUPS }) {
  const current = VIEWS.find((v) => v.key === view) ?? GIT_VIEW;
  const elsewhere = useStore((s) => elsewhereTone(s, view));
  const groups: PickGroup[] = shown.map((g) => ({
    label: g.label,
    options: g.views.map((v) => ({
      value: v.key,
      label: (
        <>
          {v.label}
          <ViewBadge k={v.key} />
        </>
      ),
      what: v.what,
    })),
  }));
  return (
    <PickMenu
      className="view-pick"
      label="Canopy views"
      value={current.key}
      groups={groups}
      onPick={navigate}
      title={`${current.label}: ${current.what}. Every view is in this menu`}
      trigger={
        <>
          {current.label}
          <ViewBadge k={current.key} />
          {elsewhere && <span className={`dot view-elsewhere t-${elsewhere}`} aria-label="another view has something to show" />}
        </>
      }
    />
  );
}

/** The views' three groups as words on the bar, each opening a menu of its
 *  own views with their counts and what each is for. The group holding the
 *  view showing is underlined in moss and names that view with its count;
 *  another group carries a dot in the tone of its most pressing count. */
function ViewGroups({ view, navigate, shown }: { view: string; navigate: (next: string) => void; shown: typeof VIEW_GROUPS }) {
  return (
    <nav className="view-groups" aria-label="Canopy views">
      {shown.map((g) => (
        <ViewGroup key={g.label} group={g} view={view} navigate={navigate} />
      ))}
    </nav>
  );
}

function ViewGroup({
  group,
  view,
  navigate,
}: {
  group: (typeof VIEW_GROUPS)[number];
  view: string;
  navigate: (next: string) => void;
}) {
  const current = group.views.find((v) => v.key === view);
  const tone = useStore((s) => worstTone(s, group.views, view));
  return (
    <PickMenu
      className={current ? "view-group on" : "view-group"}
      label={`Canopy views: ${group.label}`}
      value={current?.key ?? null}
      groups={[
        {
          options: group.views.map((v) => ({
            value: v.key,
            label: (
              <>
                {v.label}
                <ViewBadge k={v.key} />
              </>
            ),
            what: v.what,
          })),
        },
      ]}
      onPick={navigate}
      title={current ? `${current.label}: ${current.what}` : `${group.label}: ${group.views.map((v) => v.label).join(", ")}`}
      trigger={
        <>
          {group.label}
          {current && (
            <>
              <span className="view-group-sep" aria-hidden="true">/</span>
              {current.label}
              <ViewBadge k={current.key} />
            </>
          )}
          {tone && <span className={`dot view-elsewhere t-${tone}`} aria-label={`a ${group.label} view has something to show`} />}
        </>
      }
    />
  );
}

/** The three groups on anything wider than a phone; a phone has no room for
 *  them, so it keeps the one-word menu of every view. */
function ViewSwitch(props: { view: string; navigate: (next: string) => void; held: boolean }) {
  const phone = useMedia(PHONE);
  const { held, ...rest } = props;
  // a page held to its teams' folders everywhere lists only what it can load (FR-074)
  const shown = held ? VIEW_GROUPS.map((g) => ({ ...g, views: g.views.filter((v) => viewShown(v.key, true)) })).filter((g) => g.views.length > 0) : VIEW_GROUPS;
  return phone ? <ViewMenu {...rest} shown={shown} /> : <ViewGroups {...rest} shown={shown} />;
}

/** The phone's status bar in the palette's own bark: each theme-color meta
 *  in index.html takes `--bark1` as its media's scheme paints it, or as the
 *  scheme the setting forces does. A probe with its own color-scheme is
 *  what makes `light-dark()` resolve to the side asked for. */
function paintThemeColor(theme: Theme) {
  const probe = document.createElement("span");
  probe.style.position = "absolute";
  probe.style.visibility = "hidden";
  probe.style.color = "var(--bark1)";
  document.body.appendChild(probe);
  for (const meta of document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]')) {
    probe.style.colorScheme = theme !== "system" ? theme : meta.media.includes("dark") ? "dark" : "light";
    meta.content = getComputedStyle(probe).color;
  }
  probe.remove();
}

export function App() {
  const [view, setView] = useState(() => viewOf(new URLSearchParams(location.search).get("view") || "git"));
  const [project, setProject] = useState(() => new URLSearchParams(location.search).get("project"));
  const navigate = useCallback((to: string) => {
    const next = viewOf(to);
    // a window of one thing shows no view: the whole page opens on it, in
    // a tab of its own, and this window stays what it is (FR-084)
    if (isOwnWindow(route)) {
      openPage(next);
      return;
    }
    // the top view's goal and new box belong to the top view
    history.pushState(null, "", viewAddress(location.href, next));
    setView(next);
    setProject(null);
    // the top view reads its goal from the address and follows popstate, so
    // a switch to it while it shows does not leave it on the old goal
    dispatchEvent(new PopStateEvent("popstate"));
  }, []);
  useEffect(() => bindNavigate(navigate), [navigate]);
  // the incubator's old address (the link `canopy new` prints) names the
  // manager's view now: the address says so, a project it names kept
  useEffect(() => {
    const u = new URL(location.href);
    if (u.searchParams.get("view") !== "incubator") return;
    u.searchParams.set("view", "manager");
    history.replaceState(null, "", u.toString());
  }, []);
  const showRepo = useCallback((id: string) => {
    navigate("git");
    useStore.getState().openPanel(id);
    void useStore.getState().rescan();
  }, [navigate]);
  useEffect(() => {
    const pop = () => {
      const query = new URLSearchParams(location.search);
      setView(viewOf(query.get("view") || "git"));
      setProject(query.get("project"));
    };
    window.addEventListener("popstate", pop);
    return () => window.removeEventListener("popstate", pop);
  }, []);
  const init = useStore((s) => s.init);
  const loaded = useStore((s) => s.loaded);
  const loadError = useStore((s) => s.loadError);
  const signInFirst = useStore((s) => s.signInFirst);
  const home = useStore((s) => s.home);
  // every backend holds this page to its teams' folders: the views that
  // read what the wall closes are not offered, and an address naming one
  // shows the board (FR-074)
  const held = useStore((s) => heldEverywhere(s.backendOrder, s.authByBackend));
  /** who the home backend takes this page for, once it has said */
  const homeYou = useStore((s) => s.authByBackend[s.home]?.you);
  const setDirtyOnly = useStore((s) => s.setDirtyOnly);
  const setSetting = useStore((s) => s.setSetting);
  const theme = useStore((s) => s.settings.theme);
  const palette = useStore((s) => s.settings.palette);
  const moreContrast = useStore((s) => s.settings.moreContrast);
  const density = useStore((s) => s.settings.density);
  const sidebarWidth = useStore((s) => s.sidebarWidth);
  const setSidebarWidth = useStore((s) => s.setSidebarWidth);
  const sidebarOpen = useStore((s) => s.sidebarOpen);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const drawerOpen = useStore((s) => s.drawerOpen);
  const setDrawer = useStore((s) => s.setDrawer);
  const narrow = useMedia(NARROW);
  // the feed beside the view takes a column of the row the view is in
  const feedAt = useStore((s) => feedPlaceShown(s.feedPlace, narrow));
  const feedBeside = useStore((s) => s.feedOpen) && feedOnSide(feedAt);
  const feedWidth = useStore((s) => s.feedWidth);
  // the carousel gives the dock the cards' room; a phone's dock covers them
  // already and stays as it was
  const phone = useMedia(PHONE);
  const carousel = useStore((s) => s.settings.dockCarousel && s.panels.length > 0) && !phone;
  // the cards' own seam, while the cards and the dock are side by side
  const cardsSeam = useStore((s) => !s.settings.dockCarousel && s.panels.length > 0) && !phone;
  const openPanel = useStore((s) => s.openPanel);
  const [attempt, setAttempt] = useState(0);
  const pinned = useRef(false);

  useEffect(() => {
    let unsubscribe: (() => void) | undefined;
    let cancelled = false;
    void init().then((un) => {
      if (cancelled) un();
      else unsubscribe = un;
    });
    return () => {
      cancelled = true;
      unsubscribe?.();
    };
  }, [init, attempt]);

  // Signed in from the sign-in screen: the load the backend refused goes
  // again, now with a token it knows.
  useEffect(() => {
    if (signInFirst && homeYou !== undefined && homeYou !== "none") setAttempt((n) => n + 1);
  }, [signInFirst, homeYou]);

  // Theme, palette, contrast and density live on <html> so the solo view
  // and the popover get them too. "system" removes the attribute and lets
  // color-scheme decide. Before paint, so a saved palette never flashes
  // forest first.
  useLayoutEffect(() => {
    const el = document.documentElement;
    if (theme === "system") delete el.dataset["theme"];
    else el.dataset["theme"] = theme;
    el.dataset["palette"] = palette;
    if (moreContrast) el.dataset["contrast"] = "more";
    else delete el.dataset["contrast"];
    el.dataset["density"] = density;
    paintThemeColor(theme);
  }, [theme, palette, moreContrast, density]);

  // `?view=agents&ask=<id>`, the link an away DM carries: the inbox opens on
  // that ask once the page is up, and the link leaves the URL so a reload
  // does not open it again.
  useEffect(() => {
    if (!loaded || !route.ask) return;
    useStore.getState().openInbox(`ask:${route.ask}`);
    dropAskHere();
  }, [loaded]);

  // the views and xterm that load on demand, fetched once the grove is up
  useEffect(() => (loaded ? warmChunks() : undefined), [loaded]);

  // Pop out and back, the main window's side (listenPanes)
  useEffect(() => {
    if (dockless() || typeof BroadcastChannel === "undefined") return;
    const s = () => useStore.getState();
    const ch = new BroadcastChannel(PANES_CHANNEL);
    const line = {
      listen: (hear: (data: unknown) => void) => (ch.onmessage = (e: MessageEvent) => hear(e.data)),
      postMessage: (m: PaneMsg) => ch.postMessage(m),
      close: () => ch.close(),
    };
    return listenPanes(line, {
      popped: () => s().popped,
      heardHello: (id) => s().heardHello(id),
      returnPanel: (id) => s().returnPanel(id),
      forgetPopped: (id) => s().forgetPopped(id),
    });
  }, []);

  // Pop out and back, the pop-out's side: only a solo window opened with
  // popped=1 joins, so a plain solo tab never takes a panel from the dock.
  // It says hello from its first render, before the grove has loaded, so a
  // reload's hello lands inside the dock's wait on its bye. A chat's, an
  // agent's and a popup's window each speak under their panel's id (FR-047,
  // FR-084).
  useEffect(() => {
    const id = panelOfWindow(route);
    if (!route.popped || !id || typeof BroadcastChannel === "undefined") return;
    const ch = new BroadcastChannel(PANES_CHANNEL);
    const hello: PaneMsg = { type: "hello", id };
    ch.onmessage = (e: MessageEvent) => {
      if (parsePaneMsg(e.data)?.type === "who") ch.postMessage(hello);
    };
    ch.postMessage(hello);
    const bye = () => ch.postMessage({ type: "bye", id } satisfies PaneMsg);
    // a page brought back from the back-forward cache is showing again
    const shown = (e: PageTransitionEvent) => {
      if (e.persisted) ch.postMessage(hello);
    };
    window.addEventListener("pagehide", bye);
    window.addEventListener("pageshow", shown);
    return () => {
      window.removeEventListener("pagehide", bye);
      window.removeEventListener("pageshow", shown);
      ch.close();
    };
  }, []);

  // Anyone pointing or typing anywhere on the page is here: the broker
  // hears it (at most once a minute), so an agent's ask waits for them in
  // canopy rather than half an hour for someone who is gone.
  useEffect(() => {
    const here = () => useStore.getState().pagePresence();
    window.addEventListener("pointerdown", here, true);
    window.addEventListener("keydown", here, true);
    return () => {
      window.removeEventListener("pointerdown", here, true);
      window.removeEventListener("keydown", here, true);
    };
  }, []);

  // Every copy canopy makes or hears goes on canopy's clipboard (FR-054):
  // copyText and the shells say theirs through clipsink, and a copy of the
  // page's own text is read here. On the document in the bubble phase, so
  // copyText's own command copy, which its window capture listener stops,
  // is not heard a second time.
  useEffect(() => {
    const stop = onCopied((c) => void useStore.getState().keepClip(c));
    const onCopy = (e: ClipboardEvent) => {
      const sel = document.getSelection();
      const node = sel?.anchorNode ?? null;
      const anchor = node instanceof Element ? node : (node?.parentElement ?? null);
      const target = e.target instanceof Element ? e.target : null;
      const text = pageCopyText(target, anchor, sel?.toString() ?? "");
      if (!text) return;
      // where on the page: the panel, sheet or popup it was in, else the view
      const place = (anchor ?? target)?.closest(".panel[aria-label], .sheet[aria-label], [role='dialog'][aria-label]")?.getAttribute("aria-label");
      noteCopied({ text, source: "page", from: place || new URLSearchParams(location.search).get("view") || "git" });
    };
    document.addEventListener("copy", onCopy);
    return () => {
      stop();
      document.removeEventListener("copy", onCopy);
    };
  }, []);

  // A `?repo=` link pins that repo once the tree is in. Only once: a rescan
  // that drops the repo should not bring the panel back.
  useEffect(() => {
    if (!loaded || route.solo || route.shell || route.section || !route.repo || pinned.current) return;
    pinned.current = true;
    if (useStore.getState().repos.some((r) => r.id === route.repo)) {
      openPanel(route.repo);
    }
  }, [loaded, openPanel]);

  // the chord waiting for its letter, and when it was pressed: g for a view
  // (FR-022), y for a copy (FR-025)
  const chord = useRef<{ key: "go" | "yank"; at: number } | null>(null);
  useEffect(() => {
    // Every key reads the one table the ? sheet lists (shortcuts.ts), so
    // the sheet cannot drift from what the keys do.
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      const box = t.tagName === "INPUT" || t.tagName === "TEXTAREA";
      const press = pressOf(e);
      // g or y then a letter: the letter is the chord's, whatever it does alone
      if (chord.current) {
        const { key, at } = chord.current;
        chord.current = null;
        if (Date.now() - at < CHORD_MS && !box && press) {
          e.preventDefault();
          if (key === "go") {
            const next = chordView(press);
            if (next) navigate(next);
          } else {
            const part = copyKeyOf(press);
            if (part) kbCopy(part, route.run);
          }
          return;
        }
      }
      const sc = press === null ? null : shortcutFor(press, view);
      if (!sc || (box && !sc.anywhere)) return;
      // a window holding one panel, one shell, one chat or one popup has no prompt
      const whole = !route.run && !route.popup && !(route.repo && (route.solo || route.shell || route.section));
      const st = useStore.getState();
      const over = !!document.querySelector(OVER_PAGE);
      switch (sc.action) {
        case "find":
          e.preventDefault();
          st.openSearch();
          return;
        case "command":
          // ⌘K toggles it from a box or a shell too, like the find chord; `:` opens it, as an editor's does
          if (!whole) return;
          if (sc.anywhere) {
            e.preventDefault();
            st.setCliOpen(!st.cliOpen);
          } else if (!over) {
            e.preventDefault();
            st.setCliOpen(true);
          }
          return;
        case "help":
          if (st.sheet || over) return;
          e.preventDefault();
          st.openKeys(view);
          return;
        case "go":
          if (st.sheet || over) return;
          e.preventDefault();
          chord.current = { key: "go", at: Date.now() };
          return;
        case "yank":
          // y waits for its letter with the run sheet up, or with nothing
          // over the page at all; never from what types (a shell's y is its own)
          if ((st.sheet ? st.sheet.kind !== "run" : over) || !(t instanceof Element) || t.closest(TYPES_INTO)) return;
          e.preventDefault();
          chord.current = { key: "yank", at: Date.now() };
          return;
        case "message-prev":
        case "message-next":
          // the prompt rail (FR-078), from a run's own message box too
          // while that box is empty. A draft's, a shell's and a select's
          // Alt+arrows stay theirs, as any other field's do, and a press
          // no rail takes is left to the browser.
          if (t.closest(".xterm, .term-screen, select")) return;
          if (stepPromptRail(sc.action === "message-next" ? 1 : -1, t)) e.preventDefault();
          return;
        case "new":
          // the new box, focused, over the goals and projects going; ⌘N is
          // the browser's new window, which a page cannot take
          if (whole && !st.sheet && !over) {
            e.preventDefault();
            openManager(null, { new: true });
          }
          return;
        case "escape": {
          // the drawer is the top layer while it is out
          if (view === "git" && st.drawerOpen && !over) {
            // taken, so a surface under the drawer stays: this listener may run
            // before the surface's, which then finds the drawer already gone
            e.preventDefault();
            st.setDrawer(false);
            return;
          }
          // A sheet, a menu or a popover owns Escape while it is up, and a
          // surface over the page or its panel takes it first
          const free = !st.sheet && !over && !document.querySelector(".surface-focus, .surface-full, .section-full");
          if (view === "git" && st.selecting && free) st.setSelecting(false);
          // then the keyboard ring hides, its place kept (FR-023), unless
          // a listener before this one took the Escape
          else if (free && !e.defaultPrevented) kbHide();
          return;
        }
        case "next":
        case "prev":
          // the ring's keys leave a text box, a shell and an arrow widget
          // theirs; a window of one thing has no list to walk
          if (!whole || st.sheet || over || !ringTakes(press as RingPress, t)) return;
          if (kbMove(sc.action === "next" ? 1 : -1, view, t)) e.preventDefault();
          return;
        case "peek":
        case "enter":
          // only while the ring shows, and never from a focused button
          if (!whole || !st.kbRing || st.sheet || over || !ringTakes(press as RingPress, t)) return;
          if (sc.action === "peek" ? kbPeek() : kbEnter(showRepo)) e.preventDefault();
          return;
        case "select-all":
          // a select box owns ⌘A
          if (st.selecting && !st.sheet && !over && t.tagName !== "SELECT") {
            e.preventDefault();
            st.pickAll();
          }
          return;
        case "filter":
          e.preventDefault();
          document.getElementById("filter-input")?.focus();
          return;
        case "filters":
          document.getElementById("filters-btn")?.click();
          return;
        case "tree":
          if (narrow) st.setDrawer(!st.drawerOpen);
          else toggleSidebar();
          return;
        case "feed":
          st.toggleFeed();
          return;
        case "waiting":
          // opens "waiting on you", or brings it forward; never closes it.
          // j and k walk its rows next.
          st.openPanel(WAITING_PANEL);
          kbZone("dock");
          return;
        case "clips":
          // opens the clipboard's popover; never closes it
          if (!st.clipsOpen && !st.sheet && !over) st.openClips();
          return;
        case "dirty":
          setDirtyOnly(!st.dirtyOnly);
          return;
        case "favorites":
          st.setFavoritesOnly(!st.favoritesOnly);
          return;
        case "select":
          st.setSelecting(!st.selecting);
          return;
        case "sort": {
          const cur = st.settings.sort;
          const next = SORT_MODES[(SORT_MODES.indexOf(cur) + 1) % SORT_MODES.length];
          if (next) setSetting("sort", next);
          return;
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [setDirtyOnly, setSetting, toggleSidebar, view, narrow, navigate, showRepo]);

  // a window grown past the narrow width has the tree beside the cards again
  useEffect(() => {
    if (!narrow && useStore.getState().drawerOpen) setDrawer(false);
  }, [narrow, setDrawer]);

  if (!loaded) {
    if (signInFirst) {
      return (
        <div className="loading grove signin-first">
          <Crowns size={40} />
          <p>This canopy asks who is calling before it shows anything. Sign in to load the grove. With an invite, open its link, or press sign in and paste its code.</p>
          <JoinedNote />
          <SignInChip backend={home} />
          <button type="button" className="mini" title="Load again, for a sign-in that finished in another tab" onClick={() => setAttempt((n) => n + 1)}>
            try again
          </button>
        </div>
      );
    }
    if (loadError) {
      return (
        <div className="loading grove" role="alert">
          <Crowns size={40} />
          <p>Could not reach the canopy server: {loadError}</p>
          <button
            type="button"
            className="mini"
            onClick={() => setAttempt((n) => n + 1)}
          >
            try again
          </button>
        </div>
      );
    }
    return (
      <div className="loading grove" role="status">
        <Crowns size={40} live />
        scanning the grove…
      </div>
    );
  }
  // a window of one thing keeps the mic that follows focus
  const solo = route.agent ? (
    <AgentSolo card={route.agent.card} follow={route.agent.follow} popped={route.popped} />
  ) : route.popup ? (
    <PopupSolo name={route.popup} popped={route.popped} />
  ) : route.run ? (
    <RunSolo id={route.run} popped={route.popped} />
  ) : route.solo && route.repo ? (
    <Solo id={route.repo} />
  ) : route.shell && route.repo ? (
    <ShellSolo id={route.repo} />
  ) : route.section && route.repo ? (
    <SectionSolo id={route.repo} section={route.section} />
  ) : null;
  if (solo)
    return (
      <>
        {solo}
        <DictationFloat />
        <ContextMenus />
        <Said />
      </>
    );
  const shown = viewShown(view, held) ? view : "git";
  const nav = <ViewSwitch view={shown} navigate={navigate} held={held} />;
  const other = OTHER_VIEWS.includes(shown);
  return (
    <div className="app">
      {appTooOld() && <p className="app-note">This canopy app is older than this page expects. Update the app.</p>}
      {noBridge() && <p className="app-note">{NO_BRIDGE}</p>}
      {other ? (
        <header className="app-nav">
          <Wordmark />
          {nav}
        </header>
      ) : (
        <TopBar nav={nav} />
      )}
      <JoinedNote />
      <div
        className={`app-mid feed-${feedAt}${feedBeside ? " feed-beside" : ""}`}
        style={{ "--feed-w": `${feedWidth}px` } as CSSProperties}
      >
      <div className="app-view">
      {other ? <>
      {shown === "sessions" ? (
        <SessionsView onView={navigate} />
      ) : shown === "agents" ? (
        <AgentsView onGit={() => navigate("git")} />
      ) : shown === "manager" ? (
        <ManagerView />
      ) : shown === "health" ? (
        <HealthView />
      ) : shown === "costs" ? (
        <CostsView />
      ) : shown === "triggers" ? (
        <TriggersView />
      ) : shown === "clock" ? (
        <ClockView />
      ) : shown === "work" ? (
        <WorkView />
      ) : shown === "kit" ? (
        <KitView />
      ) : shown === "plugins" ? (
        <PluginsView />
      ) : shown === "secrets" ? (
        <SecretsView />
      ) : shown === "people" ? (
        <PeopleView />
      ) : (
        <Library ports={shown === "ports"} project={project} onRepo={showRepo} onPorts={() => navigate("ports")} />
      )}
      </> : <>
      <div
        className={`body${sidebarOpen ? "" : " no-side"}${carousel ? " carousel" : ""}${cardsSeam ? " cards-seam" : ""}`}
        style={{ "--sidebar-w": `${sidebarWidth}px` } as CSSProperties}
      >
        {narrow && drawerOpen && (
          <>
            <div className="drawer-back" aria-hidden="true" onClick={() => setDrawer(false)} />
            <Sidebar drawer />
          </>
        )}
        {!narrow && sidebarOpen && (
          <>
            <Sidebar />
            <Resizer
              className="sidebar-resizer"
              label="Repository tree width"
              value={sidebarWidth}
              min={SIDEBAR.min}
              max={SIDEBAR.max}
              initial={SIDEBAR.initial}
              dir={1}
              cssVar="--sidebar-w"
              target={(h) => h.parentElement}
              onCommit={setSidebarWidth}
            />
          </>
        )}
        <RepoGrid />
        {cardsSeam && <CardsSeam />}
        <Dock />
      </div>
      <SelectBar />
      </>}
      </div>
      <FeedDock place={feedAt} />
      </div>
      {view !== "sessions" && <TermDock />}
      <RunSheet />
      <CommandPop />
      <DictationFloat />
      <KbWatch view={view} />
      <ContextMenus />
      <Said />
    </div>
  );
}
