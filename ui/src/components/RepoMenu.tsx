import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { copyText } from "../share";
import { isSeedId } from "../../../src/core/sprout";
import type { KeyboardEvent as ReactKeyboardEvent, SyntheticEvent } from "react";
import { createPortal } from "react-dom";
import { linkLabel } from "../util";
import { ACTIONS, checkWhen } from "../../../src/core/actions";
import { describeAgent } from "../../../src/core/agent";
import { HARNESS } from "../../../src/core/harness";
import { harnessesOf, profileNames, startHarnesses } from "../agents";
import { AGENT_NAME, RUN_DOT, menuRun } from "../runs";
import { describeLaunch } from "../../../src/core/launch";
import { flowWord } from "../flows";
import { useShallow } from "zustand/react/shallow";
import { activeFlowFor, agentFor, agentsInChat, capsFor, cardOf, connOf, coordinatorFor, isFavorite, isHarness, isOnline, launchFor, multi, ownBranchBeside, routesOf, runsFor, useStore } from "../store";
import { coordCheckout } from "../coord";
import { oneMenu } from "../menus";
import { backendOf } from "../registry";
import { triggerKeeps } from "../surface";
import {
  AGENT_OPENERS,
  HARNESSES,
  OPENER_IDS,
  type LaunchPick,
  type OpenerId,
  type Repo,
  type RunAction,
} from "../../../src/core/types";

/** The "open in" row. The openers that start an agent live under "with an agent". */
const OPENERS = OPENER_IDS.filter((app) => !AGENT_OPENERS.includes(app));

/** The jobs; the built-in commit/push/commit-push/deploy have workflow twins
 *  now, so only the free-form ask and plan, then build remain here. Chat has
 *  its own entry since it opens no pre-flight. */
const JOBS = ["ask", "propose"] as const;

const MENU_W = 296;

/**
 * The card's ⋯ menu. Two groups: work handed to an agent (jobs open a
 * pre-flight dialog; a new claude or codex shell, or a chat where agents open
 * as chats, starts at once, beating the repo's route for that one start), and
 * openers, which launch at once. Rendered through a
 * portal so a card's hover transform cannot trap it, and closed by anything
 * that would leave it floating in the wrong place: outside clicks, Escape,
 * scrolling, a resize.
 */
export function RepoMenu({
  repo,
  onError,
}: {
  repo: Repo;
  /** where an opener failure is reported; the console when omitted */
  onError?: (message: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);

  // Measure once mounted, then flip above the trigger if the bottom edge
  // would leave the viewport.
  useLayoutEffect(() => {
    if (!open || !trigger.current || !menu.current) return;
    const r = trigger.current.getBoundingClientRect();
    const h = menu.current.offsetHeight;
    const left = Math.max(8, Math.min(r.right - MENU_W, window.innerWidth - MENU_W - 8));
    const below = r.bottom + 6;
    const top = below + h > window.innerHeight - 8 ? Math.max(8, r.top - 6 - h) : below;
    setPos({ top, left });
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const close = () => setOpen(false);
    const release = oneMenu(close);
    const onDown = (e: PointerEvent) => {
      const t = e.target;
      if (!(t instanceof Node)) return;
      if (!menu.current?.contains(t) && !trigger.current?.contains(t)) close();
    };
    // Both in capture, as the gear's are: the menu and every card's ⋯ stop
    // their own keys and pointerdown, which a listener in the bubble phase
    // then never heard. The Escape goes no further, so a panel in full
    // screen keeps it for the next one.
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      close();
      trigger.current?.focus();
    };
    document.addEventListener("pointerdown", onDown, true);
    window.addEventListener("keydown", onKey, true);
    document.addEventListener("scroll", close, true);
    window.addEventListener("resize", close);
    return () => {
      release();
      document.removeEventListener("pointerdown", onDown, true);
      window.removeEventListener("keydown", onKey, true);
      document.removeEventListener("scroll", close, true);
      window.removeEventListener("resize", close);
    };
  }, [open]);

  useEffect(() => {
    if (open && pos) {
      menu.current?.querySelector<HTMLElement>("[role=menuitem]:not([aria-disabled=true])")?.focus();
    }
  }, [open, pos]);

  const items = () =>
    Array.from(
      menu.current?.querySelectorAll<HTMLElement>("[role=menuitem]:not([aria-disabled=true])") ?? [],
    );
  const onMenuKey = (e: ReactKeyboardEvent) => {
    const list = items();
    const i = list.findIndex((el) => el === document.activeElement);
    let next: number | null = null;
    if (e.key === "ArrowDown") next = (i + 1) % list.length;
    else if (e.key === "ArrowUp") next = (i - 1 + list.length) % list.length;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = list.length - 1;
    if (next !== null) {
      e.preventDefault();
      list[next]?.focus();
    }
  };

  // Events inside the portal bubble through React to the card, which would
  // open a panel for every menu click.
  const swallow = (e: SyntheticEvent) => e.stopPropagation();

  return (
    <>
      <button
        ref={trigger}
        type="button"
        className={open ? "more on" : "more"}
        aria-label={`Actions for ${repo.name}`}
        aria-haspopup="menu"
        aria-expanded={open}
        title="Actions"
        onClick={(e) => {
          e.stopPropagation();
          setPos(null);
          setOpen(!open);
        }}
        onPointerDown={swallow}
        onKeyDown={(e) => {
          if (triggerKeeps(e.key, open)) swallow(e);
        }}
        onAuxClick={swallow}
      >
        <svg width="14" height="14" viewBox="0 0 14 14" fill="currentColor" aria-hidden="true">
          <circle cx="2.5" cy="7" r="1.4" />
          <circle cx="7" cy="7" r="1.4" />
          <circle cx="11.5" cy="7" r="1.4" />
        </svg>
      </button>
      {open &&
        createPortal(
          <div
            ref={menu}
            className="menu"
            role="menu"
            aria-label={`Actions for ${repo.name}`}
            style={{
              top: pos?.top ?? -9999,
              left: pos?.left ?? -9999,
              width: MENU_W,
              visibility: pos ? "visible" : "hidden",
            }}
            onClick={swallow}
            onPointerDown={swallow}
            onAuxClick={swallow}
            onKeyDown={(e) => {
              swallow(e);
              onMenuKey(e);
            }}
          >
            <RepoMenuItems repo={repo} onDone={() => setOpen(false)} onError={onError} />
          </div>,
          document.body,
        )}
    </>
  );
}

/**
 * What the card's ⋯ menu holds, without the menu around it: the ⋯ draws
 * it in its dropdown and a right-click on the card, its tree row or its
 * panel draws it in the context menu (FR-056), so the two never differ.
 * `onDone` closes whichever holds it. Workflows are read fresh each time
 * it mounts, so a workflow file edited since shows up without a rescan.
 */
export function RepoMenuItems({
  repo,
  onDone,
  onError,
}: {
  repo: Repo;
  onDone: () => void;
  /** where an opener failure is reported; the console when omitted */
  onError?: (message: string) => void;
}) {
  const plan = useStore((s) => s.plan);
  const openRepo = useStore((s) => s.openRepo);
  const openApp = useStore((s) => s.openApp);
  const showRun = useStore((s) => s.showRun);
  const openChat = useStore((s) => s.openChat);
  const editAgent = useStore((s) => s.editAgent);
  const editLaunch = useStore((s) => s.editLaunch);
  const showLaunch = useStore((s) => s.showLaunch);
  const openTerm = useStore((s) => s.openTerm);
  const openAgent = useStore((s) => s.openAgent);
  const chats = useStore((s) => agentsInChat(s, repo));
  const agent = useStore((s) => agentFor(s, repo, agentsInChat(s, repo) ? "chat" : "shell"));
  // a chat and a job start on whatever the repo's routes say for them
  const chatAgent = useStore((s) => agentFor(s, repo, "chat"));
  // each job by its task's route, as the server starts it: plan, then
  // build's passes another harness over for Claude Code (core/route)
  const askAgent = useStore((s) => agentFor(s, repo, "job", { kind: "task", name: "ask" }));
  const proposeAgent = useStore((s) => agentFor(s, repo, "job", { kind: "task", name: "propose" }));
  // a coordinator (FR-010) only where a backend has its isolated runner; it
  // holds no repo, so a card led by a checkout without one (the Mac's)
  // starts it at another checkout of the card that has one (the mini's)
  const cardCheckouts = useStore((s) => (multi(s) ? cardOf(s, repo.id)?.checkouts : undefined));
  const checkouts = cardCheckouts ?? [repo];
  const coordAt = useStore((s) =>
    coordCheckout(repo, checkouts, (id) => connOf(s, backendOf(id)).about?.coordinator === true && (id === repo.id || isOnline(s, backendOf(id)))),
  );
  const coordAgent = useStore((s) => agentFor(s, coordAt ?? repo, "coordinate"));
  const coordinator = useStore((s) => checkouts.map((c) => coordinatorFor(s, c.id)).find((r) => r !== undefined));
  const coordAway = coordAt !== undefined && coordAt.id !== repo.id ? backendOf(coordAt.id) : null;
  const has = useStore((s) => harnessesOf(connOf(s, backendOf(repo.id)).backend));
  // a shell's agent: on another host for a repo there
  const shellHas = useStore((s) => startHarnesses(connOf(s, backendOf(repo.id)).backend, repo.host));
  const routes = useStore((s) => routesOf(s, backendOf(repo.id)));
  const extraProfiles = profileNames(routes).filter((n) => n !== "default");
  const launch = useStore((s) => launchFor(s, repo));
  // The launcher runs on the backend host; a headless backend (a container)
  // cannot, so it is hidden there. The desktop openers are what this browser
  // can open: the backend's own desktop when it is a Mac this browser runs
  // on, else a helper on this machine, else none. Without a `code` opener
  // VS Code is kept as a client-side Remote-SSH link the browser opens itself.
  // all of it the repo's own backend's: another machine's checkout opens
  // through that machine's openers and helpers, never this page's
  const backend = useStore((s) => connOf(s, backendOf(repo.id)).backend);
  const client = useStore(useShallow((s) => capsFor(s, backendOf(repo.id))));
  const can = (app: OpenerId) => client.openers.includes(app);
  const apps = OPENERS.filter(can);
  // every run going here, oldest first: a repo takes several at once (FR-073)
  const live = useStore(useShallow((s) => runsFor(s, repo.id)));
  const workflows = useStore((s) => s.workflows[repo.id]);
  const loadWorkflows = useStore((s) => s.loadWorkflows);
  const planFlow = useStore((s) => s.planFlow);
  const activeFlow = useStore((s) => activeFlowFor(s, repo.id));
  const showFlow = useStore((s) => s.showFlow);
  const archiveRepo = useStore((s) => s.archiveRepo);
  const favoriteRepo = useStore((s) => s.favoriteRepo);
  const harnessRepo = useStore((s) => s.harnessRepo);
  const favorite = useStore((s) => isFavorite(s, repo.id));
  const harness = useStore((s) => isHarness(s, repo.id));
  const hideArchived = useStore((s) => s.settings.hideArchived);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!repo.host && !repo.forge) void loadWorkflows(repo.id);
  }, [repo.id, repo.host, repo.forge, loadWorkflows]);

  const openIn = async (app: OpenerId) => {
    onDone();
    try {
      await openApp(repo.id, app);
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      if (onError) onError(msg);
      else console.error(msg);
    }
  };

  // a seed's agents run through the incubator alone: no shell here starts one
  const seed = isSeedId(repo.id);
  // and a seed takes one run at a time, where any other repo takes several
  const seedBusy = seed && live.length > 0;
  // FR-080: a chat that would start beside what is going in the checkout
  const ownBranch = useStore((s) => ownBranchBeside(s, repo));

  // a shell with the agent in it, or a chat where agents open as chats (FR-091)
  const newAgent = async (pick: LaunchPick) => {
    onDone();
    try {
      await openAgent(repo.id, { pick });
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      if (onError) onError(msg);
      else console.error(msg);
    }
  };

  const choose = (action: RunAction) => {
    onDone();
    plan(repo.id, action);
  };

  const chat = async (fresh: boolean) => {
    onDone();
    // FR-080: with the checkout in use the pre-flight opens with its branch
    // box ticked, so the chat gets a worktree of its own or is told to share
    if (ownBranch) return plan(repo.id, "chat");
    try {
      await openChat(repo.id, "", fresh);
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      if (onError) onError(msg);
      else console.error(msg);
    }
  };

  const forge = repo.forge;

  const archive = async () => {
    onDone();
    try {
      await archiveRepo(repo.id, repo.archived !== "canopy");
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      if (onError) onError(msg);
      else console.error(msg);
    }
  };

  const star = async () => {
    onDone();
    try {
      await favoriteRepo(repo.id, !favorite);
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      if (onError) onError(msg);
      else console.error(msg);
    }
  };

  const markHarness = async () => {
    onDone();
    try {
      await harnessRepo(repo.id, !harness);
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      if (onError) onError(msg);
      else console.error(msg);
    }
  };

  const copyClone = async () => {
    if (!forge || forge.empty) return;
    try {
      await copyText(forge.clone, { from: "clone line" });
      setCopied(true);
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      if (onError) onError(msg);
      else console.error(msg);
    }
  };
  return (
    <>
      {forge ? (
        <>
          <div className="menu-label">on the forge</div>
          <a
            role="menuitem"
            className="menu-item"
            href={repo.path}
            target="_blank"
            rel="noreferrer noopener"
            title={linkLabel(repo.path)}
            onClick={() => onDone()}
          >
            <span className="menu-text">{forge.slug}</span>
            <span className="menu-fact">browser ↗</span>
          </a>
          <button
            type="button"
            role="menuitem"
            className="menu-item"
            aria-disabled={forge.empty}
            title={forge.empty ? "nothing pushed to it yet" : forge.clone}
            onClick={() => void copyClone()}
          >
            <span className="menu-text">copy the clone url</span>
            <span className="menu-fact">{copied ? "copied" : "ssh"}</span>
          </button>
          {forge.clonedAs !== undefined && (
            <button
              type="button"
              role="menuitem"
              className="menu-item"
              title="Open the clone already on this machine"
              onClick={() => {
                onDone();
                openRepo(forge.clonedAs ?? "");
              }}
            >
              <span className="menu-text">the clone here</span>
              <span className="menu-fact">{forge.clonedAs}</span>
            </button>
          )}
        </>
      ) : (
        <>
        <div className="menu-label">with an agent</div>
        {live.map((r) => {
          // one row a run, by the name it goes by: what tells two chats apart
          const row = menuRun(r);
          return (
            <button
              key={r.id}
              type="button"
              role="menuitem"
              className="menu-item live"
              data-run={r.id}
              title={`Show this run${r.note ? `\n${r.note}` : ""}`}
              onClick={() => {
                onDone();
                showRun(r.id);
              }}
            >
              <span className={RUN_DOT[r.status] ?? "dot sky"} />
              <span className="menu-text">{row.text}</span>
              <span className="menu-fact">{row.fact}</span>
            </button>
          );
        })}
        {activeFlow && (
          <button
            type="button"
            role="menuitem"
            className="menu-item live"
            onClick={() => {
              onDone();
              showFlow(activeFlow.id);
            }}
          >
            <span className="dot sky" />
            <span className="menu-text">{flowWord(activeFlow, true)}</span>
            <span className="menu-fact">show</span>
          </button>
        )}
        {!repo.host && (() => {
          // a chat starts beside the runs and the workflow going, each
          // listed above; a seed takes one run at a time, and a chat needs
          // its harness on the repo's backend
          const missing = !has.includes(chatAgent.harness);
          const another = live.some((r) => r.chat);
          const off = missing || seedBusy;
          return (
            <button
              type="button"
              role="menuitem"
              className="menu-item"
              aria-disabled={off}
              tabIndex={off ? -1 : 0}
              title={
                seedBusy
                  ? "a seed takes one run at a time"
                  : missing
                    ? `${HARNESS[chatAgent.harness].label} is not installed on ${backendOf(repo.id)}`
                    : ownBranch
                      ? `Start ${another ? "another" : "a"} chat with ${AGENT_NAME[chatAgent.harness]}. The checkout is in use, so it starts in a worktree of its own unless you untick that`
                    : another
                      ? `Start another chat with ${AGENT_NAME[chatAgent.harness]} beside the ones going here`
                      : `Talk with ${AGENT_NAME[chatAgent.harness]} about this repo, here in canopy (the repo's chat route)`
              }
              onClick={() => {
                if (!off) void chat(another);
              }}
            >
              <span className="menu-text">
                <span className={`harness-glyph h-${chatAgent.harness}`} aria-hidden="true">
                  {HARNESS[chatAgent.harness].glyph}
                </span>{" "}
                {another ? `new ${ACTIONS.chat.label}` : ACTIONS.chat.label}
              </span>
              <span className="menu-fact">
                {seedBusy ? "one run at a time" : missing ? "not installed" : ownBranch ? "own branch" : "in canopy"}
              </span>
            </button>
          );
        })()}
        {(coordAt || coordinator) && (() => {
          // a coordinator holds no repo, so nothing else going here stops one
          const off = !coordinator && coordAgent.harness !== "claude";
          const at = coordinator?.repoId ?? coordAt?.id ?? repo.id;
          return (
            <button
              type="button"
              role="menuitem"
              className={coordinator ? "menu-item live" : "menu-item"}
              aria-disabled={off}
              tabIndex={off ? -1 : 0}
              title={
                coordinator
                  ? "Show the coordinator going at this repo"
                  : off
                    ? "the coordinator needs Claude Code"
                    : `A chat that splits your goal into branch runs across repos, proposed as cards you edit before anything starts${
                        coordAway ? `. It runs on ${coordAway}, since ${backendOf(repo.id)} has no coordinator` : ""
                      }`
              }
              onClick={() => {
                if (off) return;
                onDone();
                plan(at, "coordinate");
              }}
            >
              {coordinator && <span className="dot sky" />}
              <span className="menu-text">
                {coordinator ? (
                  coordinator.status === "waiting" ? "coordinator needs you" : "coordinator going"
                ) : (
                  <>
                    <span className={`harness-glyph h-${coordAgent.harness}`} aria-hidden="true">
                      {HARNESS[coordAgent.harness].glyph}
                    </span>{" "}
                    {ACTIONS.coordinate.label}
                  </>
                )}
              </span>
              <span className="menu-fact">
                {coordinator ? "show" : off ? "needs Claude Code" : coordAway ? `in a sandbox on ${coordAway}` : "in a sandbox"}
              </span>
            </button>
          );
        })()}
        {JOBS.map((action) => {
          const jobAgent = action === "propose" ? proposeAgent : askAgent;
          // a job starts beside the runs and the workflow going here (FR-073)
          const check = seedBusy
            ? { ok: false as const, why: "wait for the current run" }
            : !has.includes(jobAgent.harness)
              ? { ok: false as const, why: `${HARNESS[jobAgent.harness].label} not installed` }
              : checkWhen(repo, "any");
          return (
            <button
              key={action}
              type="button"
              role="menuitem"
              className="menu-item"
              aria-disabled={!check.ok}
              title={check.ok ? (action === "propose" ? "A job on Claude Code, which plan, then build needs" : `A job on ${AGENT_NAME[jobAgent.harness]} (the repo's job route)`) : check.why}
              tabIndex={check.ok ? 0 : -1}
              onClick={() => {
                if (check.ok) choose(action);
              }}
            >
              <span className="menu-text">
                <span className={`harness-glyph h-${jobAgent.harness}`} aria-hidden="true">
                  {HARNESS[jobAgent.harness].glyph}
                </span>{" "}
                {ACTIONS[action].label}
              </span>
              <span className="menu-fact">{check.ok ? "" : check.why}</span>
            </button>
          );
        })}
        {!repo.host && (workflows ?? []).map((e) => {
          if (!e.ok) {
            return (
              <button key={`wf-${e.name}`} type="button" role="menuitem" className="menu-item" aria-disabled title={e.error} tabIndex={-1}>
                <span className="menu-text">{e.name}</span>
                <span className="menu-fact">will not parse</span>
              </button>
            );
          }
          const w = e.workflow;
          // a workflow starts beside the runs going here, one workflow at
          // a time in a checkout; a seed's waits for its run
          const check = activeFlow
            ? { ok: false as const, why: "one workflow at a time" }
            : seedBusy
              ? { ok: false as const, why: "wait for the current run" }
              : checkWhen(repo, w.when);
          return (
            <button
              key={`wf-${w.name}`}
              type="button"
              role="menuitem"
              className="menu-item"
              aria-disabled={!check.ok}
              title={check.ok ? w.blurb : check.why}
              tabIndex={check.ok ? 0 : -1}
              onClick={() => {
                if (!check.ok) return;
                onDone();
                planFlow(repo.id, w.name);
              }}
            >
              <span className="menu-text">{w.label}</span>
              <span className="menu-fact">
                {check.ok ? (w.steps.length === 1 ? "" : `${w.steps.length} steps`) : check.why}
              </span>
            </button>
          );
        })}
        {!seed && HARNESSES.map((h) => {
          const here = shellHas.includes(h);
          const routed = agent.harness === h;
          return (
            <button
              key={`shell-${h}`}
              type="button"
              role="menuitem"
              className="menu-item"
              aria-disabled={!here}
              tabIndex={here ? 0 : -1}
              title={
                here
                  ? `${chats ? `A chat at this repo with ${HARNESS[h].label}` : `A shell at this repo with ${HARNESS[h].label} started in it`}${routed ? ", the way its route says" : ", in place of its route for this one start"}`
                  : `${HARNESS[h].label} is not installed on ${backendOf(repo.id)}`
              }
              onClick={() => {
                if (here) void newAgent({ harness: h });
              }}
            >
              <span className="menu-text">
                <span className={`harness-glyph h-${h}`} aria-hidden="true">
                  {HARNESS[h].glyph}
                </span>{" "}
                new {HARNESS[h].label} {chats ? "chat" : "shell"}
              </span>
              <span className="menu-fact">{here ? (routed ? describeAgent(agent, false) : "") : "not installed"}</span>
            </button>
          );
        })}
        {!seed && extraProfiles.length > 0 && (
          <div className="menu-row" aria-label={chats ? "A chat with a profile" : "A shell with a profile"}>
            {extraProfiles.map((name) => {
              const p = routes.profiles[name]!;
              const here = shellHas.includes(p.harness);
              return (
                <button
                  key={`profile-${name}`}
                  type="button"
                  role="menuitem"
                  className="mini"
                  disabled={!here}
                  title={here ? `A ${chats ? "chat" : "shell"} with profile ${name}: ${HARNESS[p.harness].label} · ${describeAgent(p, false)}` : `${HARNESS[p.harness].label} is not installed here`}
                  onClick={() => void newAgent({ profile: name })}
                >
                  {HARNESS[p.harness].glyph} {name}
                </button>
              );
            })}
          </div>
        )}
        {!seed && can("agent") && (
          <button
            type="button"
            role="menuitem"
            className="menu-item"
            title="Start the repo's agent in a terminal at this repo"
            onClick={() => void openIn("agent")}
          >
            <span className="menu-text">agent</span>
            <span className="menu-fact">interactive, in a terminal</span>
          </button>
        )}
        {!seed && can("herdr") && (
          <button
            type="button"
            role="menuitem"
            className="menu-item"
            title="Open this repo as a herdr workspace with its agent running in it"
            onClick={() => void openIn("herdr")}
          >
            <span className="menu-text">herdr</span>
            <span className="menu-fact">a workspace in herdr</span>
          </button>
        )}
        <button
          type="button"
          role="menuitem"
          className="menu-item"
          title="Which agent this repo starts, whole or per role, and how"
          onClick={() => {
            onDone();
            editAgent(repo.id);
          }}
        >
          <span className="menu-text">agent routing…</span>
          <span className="menu-fact">
            {HARNESS[agent.harness].glyph} {describeAgent(agent, false)}
          </span>
        </button>
        {backend.openers && (
          <>
            <div className="menu-label">launch</div>
            <button
              type="button"
              role="menuitem"
              className="menu-item"
              title="Released builds installed here, pull requests built here, and this checkout, each launched with a click"
              onClick={() => {
                onDone();
                showLaunch(repo.id);
              }}
            >
              <span className="menu-text">builds & releases</span>
              <span className="menu-fact">in the panel</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-item"
              title="Build and run lines, and which release asset is for this machine"
              onClick={() => {
                onDone();
                editLaunch(repo.id);
              }}
            >
              <span className="menu-text">launch settings…</span>
              <span className="menu-fact">{describeLaunch(launch)}</span>
            </button>
          </>
        )}
        <div className="menu-label">open in</div>
        <button
          type="button"
          role="menuitem"
          className="menu-item"
          title="A shell at this repo, where the shell setting puts it"
          onClick={() => {
            onDone();
            openTerm(repo.id);
          }}
        >
          <span className="menu-text">shell</span>
          <span className="menu-fact">in canopy</span>
        </button>
        {repo.link && (
          <a
            role="menuitem"
            className="menu-item"
            href={repo.link}
            target="_blank"
            rel="noreferrer noopener"
            title={linkLabel(repo.link)}
            onClick={() => onDone()}
          >
            <span className="menu-text">git remote</span>
            <span className="menu-fact">browser ↗</span>
          </a>
        )}
        {apps.length > 0 && (
          <div className="menu-row">
            {apps.map((app) => (
              <button
                key={app}
                type="button"
                role="menuitem"
                className="mini"
                onClick={() => void openIn(app)}
              >
                {app}
              </button>
            ))}
          </div>
        )}
        {!can("code") && !repo.host && backend.sshHost && (
          <a
            role="menuitem"
            className="menu-item"
            href={`vscode-remote://ssh-remote+${backend.sshHost}${repo.path}`}
            title="Open this repo in VS Code over Remote-SSH on your own machine"
            onClick={() => onDone()}
          >
            <span className="menu-text">VS Code</span>
            <span className="menu-fact">remote ↗</span>
          </a>
        )}
        </>
      )}
      <div className="menu-label">in canopy</div>
      <button
        type="button"
        role="menuitem"
        className="menu-item"
        title={
          favorite
            ? "Take the star off; the favorites filter and grouping leave it out again"
            : "Star this repo; the filters menu can show favorites only, and the ★ grouping puts them first"
        }
        onClick={() => void star()}
      >
        <span className="menu-text">{favorite ? "unstar" : "star"}</span>
        <span className="menu-fact">{favorite ? "★ favorite" : "☆"}</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="menu-item"
        title={
          harness
            ? "Stop counting this repo as tooling"
            : "Count this repo as tooling, work on canopy itself rather than on your projects: the costs view then says what share of the spend and the sessions went into it"
        }
        onClick={() => void markHarness()}
      >
        <span className="menu-text">{harness ? "not tooling" : "counts as tooling"}</span>
        {harness && <span className="menu-fact">tooling</span>}
      </button>
      <button
        type="button"
        role="menuitem"
        className="menu-item"
        title={
          repo.archived === "canopy"
            ? "Put this repo back on the board"
            : repo.archived === "github"
              ? "GitHub has this repo archived, which already hides it; this marks it in canopy as well"
              : "Keep scanning this repo but leave it off the board; the filters menu can show archived repos again"
        }
        onClick={() => void archive()}
      >
        <span className="menu-text">{repo.archived === "canopy" ? "unarchive" : "archive"}</span>
        <span className="menu-fact">
          {repo.archived === "canopy"
            ? "archived"
            : repo.archived === "github"
              ? "archived on GitHub"
              : hideArchived
                ? "hides it"
                : "marks it"}
        </span>
      </button>
    </>
  );
}
