import { useEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { isSeedId } from "../../../src/core/sprout";
import { describeAgent } from "../../../src/core/agent";
import { HARNESS } from "../../../src/core/harness";
import { HARNESSES, type AgentRoutes, type Harness, type LaunchPick } from "../../../src/core/types";
import { harnessesOf, OFFLINE_PROFILE, profileNames, startHarnesses } from "../agents";
import type { CtxItem } from "../ctxmenu";
import { otherHarness } from "../handoff";
import { backendOf } from "../registry";
import { agentsInChat, cardOf, connOf, routesOf, useStore } from "../store";
import type { TermTab } from "../term";
import { useLacks } from "../useLacks";
import { useShellAgent } from "./AgentButtons";
import { closeCtx, dropCtx, isDropped, useDropped, type CtxSpec } from "./ContextMenu";
import { handOff, handoffTitle } from "./Handoff";
import { MoveSheet, moveTargets, type Moving } from "./MoveSheet";
import { Caret } from "./PickMenu";

/** how long a press is held before it is a long press, not a click */
const LONG_PRESS = 500;

/** What the agent in the shell showing can do besides type: hand its work
 *  to the other harness, or go on at another backend with a checkout. */
export function sessionItems(
  from: Harness,
  has: readonly Harness[],
  targets: readonly string[],
  act: { handOff: () => unknown; move: (toRepoId: string) => unknown },
  chats = false,
): CtxItem[] {
  const to = otherHarness(from);
  return [
    {
      kind: "run",
      id: "here:switch",
      label: `switch to ${HARNESS[to].label}`,
      glyph: HARNESS[to].glyph,
      title: handoffTitle(from, chats),
      ...(has.includes(to) ? {} : { off: "not installed" }),
      run: act.handOff,
    },
    ...targets.map(
      (id): CtxItem => ({
        kind: "run",
        id: `here:move:${id}`,
        label: `move to ${backendOf(id)}`,
        glyph: "→",
        title: "Carry this conversation and the uncommitted work to the same repo on another machine",
        run: () => act.move(id),
      }),
    ),
  ];
}

/** The shells a repo can start: a plain one, one with a harness in it, or
 *  one on a named profile, each pick beating the repo's route for that one
 *  start. The profile named `offline` goes by its harness too, "claude
 *  offline", and labels the shell it starts (FR-090). With `chats` the
 *  agents open as chats and say so (FR-091); the plain shell stays one. */
export function newShellItems(routes: AgentRoutes, has: readonly Harness[], start: (pick?: LaunchPick, label?: string) => unknown, chats = false): CtxItem[] {
  const off = (h: Harness) => (has.includes(h) ? {} : { off: "not installed" });
  return [
    { kind: "run", id: "new:plain", label: "plain shell", glyph: "▸", run: () => start() },
    ...HARNESSES.map((h): CtxItem => ({ kind: "run", id: `new:${h}`, label: `${HARNESS[h].label} ${chats ? "chat" : "shell"}`, glyph: HARNESS[h].glyph, ...off(h), run: () => start({ harness: h }) })),
    ...profileNames(routes)
      .filter((name) => name !== "default")
      .map((name): CtxItem => {
        const p = routes.profiles[name]!;
        const offline = name === OFFLINE_PROFILE;
        return {
          kind: "run",
          id: `new:profile:${name}`,
          label: offline ? `${HARNESS[p.harness].label} offline` : name,
          glyph: HARNESS[p.harness].glyph,
          // its flags only in the title: a fact that long pushes the name out
          ...(has.includes(p.harness) ? { fact: describeAgent({ ...p, extra: "" }, false) } : off(p.harness)),
          title: `${offline ? "For when the internet or the cloud is out: " : ""}${describeAgent(p, false)}`,
          run: () => (offline ? start({ profile: name }, OFFLINE_PROFILE) : start({ profile: name })),
        };
      }),
  ];
}

/**
 * The end of a shells row: `+` for a plain shell at `newAt` (a repo's own
 * shells have one, the strip and the sessions view do not), and a caret that
 * drops what used to be a row of words: what the agent in the shell showing
 * can do, then the shells with an agent in them. No caret with neither.
 */
export function ShellDrop({ tab, newAt }: { tab: TermTab | null; newAt?: string }) {
  if (tab) return <SessionDrop tab={tab} newAt={newAt} />;
  return newAt ? <NewAtDrop repoId={newAt} session={[]} /> : null;
}

function SessionDrop({ tab, newAt }: { tab: TermTab; newAt?: string }) {
  const repo = useStore((s) => s.repos.find((r) => r.id === tab.repoId));
  const card = useStore((s) => cardOf(s, tab.repoId));
  const backend = backendOf(tab.id);
  const has = useStore((s) => harnessesOf(connOf(s, backend).backend));
  const chats = useStore((s) => repo !== undefined && agentsInChat(s, repo));
  const agent = useShellAgent(tab);
  // a viewer asks no agent (FR-074), and a seed's run through the incubator alone
  const reads = useLacks(tab.repoId, "operate");
  const ours = repo && !repo.forge && !repo.host && !reads && !isSeedId(tab.repoId);
  // kept here, not in the menu: the sheet outlives the menu, and the agent
  // its stop quits
  const [moving, setMoving] = useState<Moving | null>(null);
  const { harness, transcript, session } = agent;
  const items =
    ours && harness
      ? sessionItems(harness, has, moveTargets(card, tab.repoId), {
          handOff: () => handOff(tab.repoId, harness, transcript, tab.id),
          move: (toRepoId) => setMoving({ tab, toRepoId, harness, session }),
        }, chats)
      : [];
  return (
    <>
      {newAt ? (
        <NewAtDrop repoId={newAt} session={items} />
      ) : (
        items.length > 0 && (
          <span className="shell-drop">
            <DropButton spec={specOf(items, [])} />
          </span>
        )
      )}
      {moving && createPortal(<MoveSheet {...moving} close={() => setMoving(null)} />, document.body)}
    </>
  );
}

const specOf = (session: CtxItem[], fresh: CtxItem[], chats = false): CtxSpec => ({
  label: "Shell menu",
  blocks: [
    ...(session.length > 0 ? [{ kind: "items" as const, key: "here", label: "this session", items: session }] : []),
    ...(fresh.length > 0 ? [{ kind: "items" as const, key: "new", label: chats ? "new here" : "new shell", items: fresh }] : []),
  ],
});

function NewAtDrop({ repoId, session }: { repoId: string; session: CtxItem[] }) {
  const openTerm = useStore((s) => s.openTerm);
  const openAgent = useStore((s) => s.openAgent);
  const chats = useStore((s) => s.repos.some((r) => r.id === repoId && agentsInChat(s, r)));
  // a viewer opens no shell (FR-074)
  const noShell = useLacks(repoId, "shell");
  const backend = backendOf(repoId);
  // a repo on another host starts its agent there, whatever this backend has
  const host = useStore((s) => s.repos.find((r) => r.id === repoId)?.host ?? null);
  const has = useStore((s) => startHarnesses(connOf(s, backend).backend, host));
  const routes = useStore((s) => routesOf(s, backend));
  const caret = useRef<HTMLButtonElement>(null);
  const press = useRef<ReturnType<typeof setTimeout> | null>(null);
  // a long press opens the menu, and the click that ends it must not also
  // open a plain shell
  const held = useRef(false);
  // a seed's agents run through the incubator alone: its + is a plain shell
  const seed = isSeedId(repoId);
  // a chat that will not start says why: the menu shows what the promise
  // rejects with
  const start = (pick?: LaunchPick, label?: string) => (pick ? openAgent(repoId, { place: "panel", pick, ...(label ? { label } : {}) }) : openTerm(repoId, "panel"));
  const spec = specOf(session, seed || noShell ? [] : newShellItems(routes, has, start, chats), chats);
  // a right click or a long press on the + opens the caret's menu
  const show = () => {
    if (caret.current && !isDropped(caret.current)) caret.current.click();
  };
  const cancel = () => {
    if (press.current) clearTimeout(press.current);
    press.current = null;
  };
  if (noShell && spec.blocks.length === 0) return null;
  return (
    <span className="shell-drop">
      {!noShell && (
        <button
          type="button"
          className="term-new"
          title={seed ? "Another shell at this seed, here" : "Another shell at this repo, here"}
          aria-label="New shell"
          onClick={() => {
            if (held.current) {
              held.current = false;
              return;
            }
            start();
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            cancel();
            show();
          }}
          onPointerDown={(e) => {
            if (e.button !== 0 || seed) return;
            held.current = false;
            cancel();
            press.current = setTimeout(() => {
              held.current = true;
              show();
            }, LONG_PRESS);
          }}
          onPointerUp={cancel}
          onPointerLeave={cancel}
        >
          +
        </button>
      )}
      {spec.blocks.length > 0 && <DropButton spec={spec} button={caret} />}
    </span>
  );
}

/** The caret: its menu is the page's one floating menu (`dropCtx`), so it
 *  filters, takes the arrows and comes up as a sheet on a phone. */
function DropButton({ spec, button }: { spec: CtxSpec; button?: RefObject<HTMLButtonElement | null> }) {
  const own = useRef<HTMLButtonElement>(null);
  const ref = button ?? own;
  const open = useDropped(ref);
  // the menu draws again on each store change, from this render's rows
  const latest = useRef(spec);
  latest.current = spec;
  // its shell can close, or its agent quit, under an open menu
  useEffect(() => {
    const el = ref.current;
    return () => {
      if (el && isDropped(el)) closeCtx();
    };
  }, [ref]);
  return (
    <button
      ref={ref}
      type="button"
      className="term-new drop"
      title="More: a new agent here, and what this shell's agent can do"
      aria-label="Shell menu"
      aria-haspopup="menu"
      aria-expanded={open}
      onClick={(e) => {
        if (open) closeCtx();
        else dropCtx(e.currentTarget, () => latest.current, e.detail === 0);
      }}
    >
      <Caret />
    </button>
  );
}
