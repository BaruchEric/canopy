import { useContext, useEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent, MouseEvent, PointerEvent } from "react";
import type { ITheme, Terminal } from "@xterm/xterm";
import type { FitAddon } from "@xterm/addon-fit";
import { loadXterm, xtermHere, type Xterm } from "../xterm";
import { api, reachable, socketUrl as backendSocket } from "../api";
import { parseTerminalUri, terminalLinkHandler, type TerminalUri } from "../terminalUri";
import { createTermReferenceProvider } from "../termReferences";
import { say } from "../said";
import { FileViewer } from "./Finder";
import { parseLocator } from "../../../src/core/host";
import { copyText } from "../share";
import { backendOf, baseOf, plainOf, qual } from "../registry";
import { dialPlan, holds, originOf, readToken } from "../callerToken";
import { groveUrl, nameShellHere, parseRoute, popShell } from "../routes";
import {
  PANEL_TERM,
  TERM,
  agentFor,
  agentsInChat,
  connOf,
  helperFor,
  dockless,
  idLabel,
  idText,
  multi,
  panelTermHeightFor,
  runsFor,
  useStore,
  type TermTab,
} from "../store";
import { setTitleBase } from "../title";
import { IdLabel, WaitingFor, useWaitingFor } from "./IdLabel";
import { LABEL_MAX, TERM_FONT, currentTermForSocket, joinsOnly, otherShells, termId, viewKey } from "../term";
import { benchIs, benchSolo } from "../front";
import { SPOT_WORD, flipMode, shellCopyOf, shellSpot, termFontIn, tidyLines, type CopyOut, type ShellSpot, type SurfaceMode } from "../surface";
import { SHELL_TARGETS, type ShellTarget } from "../settings";
import { Gear, type GearEntry } from "./Gear";
import {
  FocusBackdrop,
  FocusGrips,
  focusVars,
  useLeaveOnEscape,
  modeEntries,
  benchEntries,
  saveTermFont,
  shareEntries,
  ShellSpotHere,
  useSectionClosed,
  useShellZoom,
} from "./Surface";
import { clamp } from "../util";
import { pxWord, seamTag } from "../seamtag";
import { clientId, myPlatform } from "../client";
import { BAR_KEYS, NO_MODS, keyBytes, shortcutOf, withMods, type BarKey, type Mods } from "../keys";
import { quickLabel } from "../quickreplies";
import { osc52Text } from "../osc52";
import { GLIDE_MIN, TAP_SLOP, dragLines, gapOf, glide, pinchFont, speedOf } from "../touch";
import { KEY_ONLY, freeToFocus, showKeyboard } from "../softkeys";
import { takeSoftInput } from "../softinput";
import { Wordmark } from "./TopBar";
import { AgentButtons } from "./AgentButtons";
import { harnessesOf } from "../agents";
import { AGENT_NAME, chatToShow } from "../runs";
import { useLacks } from "../useLacks";
import { LIVE, canPaste, noteScreen, noteShellFocus } from "../liveTerms";
import { TERM_GONE, type Repo } from "../../../src/core/types";
import { ShellDrop } from "./ShellDrop";
import { NARROW, useMedia } from "../media";
import { splitKey } from "../sessions";
import { boxesOf, groupOf, hasPane, headOf, leaveGroup, neighbourOf, paneIds, rowOf, setAt, splitIn, type Box, type Edge, type PaneTree } from "../splitpanes";
import { OVER_PAGE, SECTION_WORD } from "../surface";
import { PaneHead, Seams, SectionPaneHead, TabMenu, boxStyle, moveTo, openedSince, takes, termIds, usePaneDrag, useSplits } from "./SessionPanes";
import { isItemTab, isPageTab, isPageTabId, itemTabsAt, pageTabLabel, sectionTabId, sectionTabLabel, sectionTabsAt, tabbableKeys, type PageTab } from "../sectiontabs";
import { PageTabView, SectionTabView } from "./SectionTab";

/** The design tokens the terminal paints with, resolved through a probe
 *  element so `light-dark()` collapses to the scheme in force. */
/** ms a shell's size has to hold before the pty is told it */
const RESIZE_SETTLE = 120;


/** what a shell holds, scrollback and screen, as text */
function shellText(id: string): string {
  const buf = LIVE.get(id)?.buffer.active;
  if (!buf) return "";
  const lines: string[] = [];
  for (let i = 0; i < buf.length; i++) lines.push(buf.getLine(i)?.translateToString(true) ?? "");
  return tidyLines(lines);
}

/** how long a copy waits on the server for tmux's text before it takes the
 *  buffer: a copy off a page that is not a secure one needs the click's
 *  own moment, which does not last */
const COPY_WAIT = 1500;

/** a shell's copy: tmux's clean text when the server answers in time */
async function shellCopy(id: string): Promise<CopyOut> {
  const got = await Promise.race([
    api.termText(id).catch(() => null),
    new Promise<null>((resolve) => setTimeout(() => resolve(null), COPY_WAIT)),
  ]);
  return shellCopyOf(got, () => shellText(id));
}

const TOKENS = [
  "--bark0",
  "--bark3",
  "--hair2",
  "--ink",
  "--ink-dim",
  "--ink-faint",
  "--moss",
  "--moss-pale",
  "--lichen",
  "--rust",
  "--sky",
  "--term-magenta",
  "--term-cyan",
] as const;

function resolveTokens(): Record<(typeof TOKENS)[number], string> {
  const probe = document.createElement("span");
  probe.style.position = "absolute";
  probe.style.visibility = "hidden";
  document.body.appendChild(probe);
  const out = {} as Record<(typeof TOKENS)[number], string>;
  for (const name of TOKENS) {
    probe.style.color = `var(${name})`;
    out[name] = getComputedStyle(probe).color;
  }
  probe.remove();
  return out;
}

function xtermTheme(): ITheme {
  const c = resolveTokens();
  return {
    background: c["--bark0"],
    foreground: c["--ink"],
    cursor: c["--moss"],
    cursorAccent: c["--bark0"],
    selectionBackground: c["--hair2"],
    black: c["--bark3"],
    red: c["--rust"],
    green: c["--moss"],
    yellow: c["--lichen"],
    blue: c["--sky"],
    magenta: c["--term-magenta"],
    cyan: c["--term-cyan"],
    white: c["--ink-dim"],
    brightBlack: c["--ink-faint"],
    brightRed: c["--rust"],
    brightGreen: c["--moss-pale"],
    brightYellow: c["--lichen"],
    brightBlue: c["--sky"],
    brightMagenta: c["--term-magenta"],
    brightCyan: c["--term-cyan"],
    brightWhite: c["--ink"],
  };
}

/** The socket for one shell, sized to the terminal that will show it. The
 *  server holds shells by the tab's id: the first socket joins the shell of
 *  that name or starts one; a socket after a dropped connection (`rejoin`)
 *  only joins, since a shell that is gone should say so rather than start
 *  over under the same name. The socket goes to the shell's own backend,
 *  with the ids that backend knows, and with a one-use ticket when this page
 *  signed in to it, since a socket cannot carry the token's header. */
function socketUrl(tab: TermTab, cols: number, rows: number, rejoin: boolean, ticket: string | null): string {
  const q = new URLSearchParams({
    id: plainOf(tab.repoId),
    term: plainOf(tab.id),
    place: tab.place,
    cols: String(cols),
    rows: String(rows),
    // which device is looking, for the shell's viewers
    client: clientId(),
  });
  if (joinsOnly(tab, rejoin)) q.set("attach", "1");
  else {
    // the name goes on the shell this socket starts; a shell already there keeps its own
    if (tab.label) q.set("label", tab.label);
    if (tab.start) {
      // a backend older than harnesses reports none and knows only start=claude
      const legacy = !connOf(useStore.getState(), backendOf(tab.id)).backend.harnesses;
      q.set("start", legacy ? "claude" : tab.start);
      if (tab.profile) q.set("profile", tab.profile);
      else if (tab.harness) q.set("harness", tab.harness);
      if (tab.prompt) q.set("prompt", tab.prompt);
    }
    // a kept worktree's shell lands in that tree (FR-051)
    if (tab.tree) q.set("tree", tab.tree);
  }
  if (ticket) q.set("ticket", ticket);
  return backendSocket(backendOf(tab.id), `/api/term?${q}`);
}

/** how often a shell whose machine has no URL yet looks again */
const UNREACHABLE_WAIT = 1000;
/** how often a shell waiting for a sign-in looks for the token */
const SIGNIN_WAIT = 2000;

/** how long to wait before the n-th try at rejoining a dropped shell */
const rejoinWait = (n: number): number => Math.min(30_000, 1000 * 2 ** Math.min(n, 5));

/** what the server says in its one text frame */
function exitOf(text: string): number | null | undefined {
  try {
    const v: unknown = JSON.parse(text);
    if (v && typeof v === "object" && "exit" in v) {
      const code = (v as { exit: unknown }).exit;
      return typeof code === "number" ? code : null;
    }
  } catch {
    // not ours
  }
  return undefined;
}

/** xterm once it is here; a string says why it could not load */
function useXterm(): Xterm | string | null {
  const [got, setGot] = useState<Xterm | string | null>(xtermHere);
  useEffect(() => {
    if (got !== null) return;
    let live = true;
    loadXterm().then(
      (x) => live && setGot(x),
      (err: unknown) => live && setGot(`the terminal could not load (${err instanceof Error ? err.message : String(err)}); reload the page`),
    );
    return () => {
      live = false;
    };
  }, [got]);
  return got;
}

/**
 * One shell: an xterm on a websocket to the pty at the repo. It lives for
 * the tab's life, hidden rather than unmounted when another tab is showing,
 * so switching tabs never ends a session.
 */
export function TermView({
  tab,
  active,
  onExit,
  quiet = false,
}: {
  tab: TermTab;
  active: boolean;
  /** told when the shell ends, for a view whose tab is not in the store */
  onExit?: (code: number | null) => void;
  /** never takes the keyboard by itself (the agents board's, whose own
   *  keys must not land in an agent's prompt); a click still does */
  quiet?: boolean;
}) {
  const host = useRef<HTMLDivElement>(null);
  const [fileView, setFileView] = useState<{ repo: Repo; path: string; line?: number; column?: number } | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const quietRef = useRef(quiet);
  quietRef.current = quiet;
  const fitRef = useRef<FitAddon | null>(null);
  const theme = useStore((s) => s.settings.theme);
  const palette = useStore((s) => s.settings.palette);
  const moreContrast = useStore((s) => s.settings.moreContrast);
  const quickReplies = useStore((s) => s.settings.quickReplies);
  const endTerm = useStore((s) => s.endTerm);
  // the text size is where the shell shows: in place, filling, in front
  // or in a window of its own each keep theirs
  const spot = useContext(ShellSpotHere);
  const fontSize = useStore((s) => termFontIn(s.settings.termFont, s.settings.termFonts, spot));
  // read when the terminal is made and when a pinch ends, neither of which
  // should remake the terminal
  const fontRef = useRef(fontSize);
  fontRef.current = fontSize;
  const saveFont = useRef((px: number) => saveTermFont(spot, px));
  saveFont.current = (px: number) => saveTermFont(spot, px);
  const exitRef = useRef(onExit);
  exitRef.current = onExit;
  // what the tab says, for the clipboard: where a copy came from, and the
  // shell its "paste into the shell" names
  const nameRef = useRef(tab.label ?? tab.name);
  nameRef.current = tab.label ?? tab.name;
  const tabRef = useRef(tab);
  tabRef.current = tab;
  // the touch key bar's sticky Ctrl/Alt, read by the phone keyboard's input
  // inside the effect below, so a ref beside the state the bar renders
  const [mods, setModsState] = useState<Mods>(NO_MODS);
  const modsRef = useRef<Mods>(NO_MODS);
  const setMods = (m: Mods) => {
    modsRef.current = m;
    setModsState(m);
  };
  const setModsRef = useRef(setMods);
  setModsRef.current = setMods;
  const sendRef = useRef<(data: string) => void>(() => {});
  const touch = useCoarsePointer();
  const xterm = useXterm();

  useEffect(() => {
    const el = host.current;
    if (!el || xterm === null || typeof xterm === "string") return;
    const { Terminal, FitAddon, WebLinksAddon } = xterm;
    const term = new Terminal({
      cursorBlink: true,
      fontFamily: TERM_FONT.family,
      fontSize: fontRef.current,
      lineHeight: TERM_FONT.lineHeight,
      scrollback: 5000,
      macOptionIsMeta: true,
      // Option-drag selects even while a program has the mouse (Claude Code
      // does); Shift-drag is the same off a Mac, built in
      macOptionClickForcesSelection: true,
      theme: xtermTheme(),
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    const canActivate = (event: globalThis.MouseEvent) =>
      event.button === 0 && !event.shiftKey && !event.altKey && !term.hasSelection() &&
      (term.modes.mouseTrackingMode === "none" || event.metaKey || event.ctrlKey);
    let reportedCwd: string | undefined;
    const shellHost = () => parseLocator(tab.path).host?.split("@").pop() ?? connOf(useStore.getState(), backendOf(tab.id)).about?.hostname;
    const openFile = async (path: string, line?: number, column?: number) => {
      const state = useStore.getState();
      const helper = helperFor(state, backendOf(tab.id));
      try {
        const { preview } = await api.openShellFile(tab.repoId, tab.id, path, line, column, helper, reportedCwd);
        if (preview && !gone) {
          const repo = state.repos.find((r) => r.id === tab.repoId);
          if (!repo) throw new Error("This shell's repo is no longer listed");
          setFileView({ repo, path: preview, line, column });
        }
      } catch (err) {
        if (!gone) say(err instanceof Error ? err.message : String(err), true);
      }
    };
    const openUrl = (url: string) => window.open(url, "_blank", "noopener,noreferrer");
    const openTarget = (target: TerminalUri) => {
      if (target.kind === "file") void openFile(target.path, target.line, target.column);
      else if (target.kind === "web") openUrl(target.uri);
      else window.location.assign(target.uri);
    };
    term.options.linkHandler = terminalLinkHandler({ canActivate, expectedHostname: shellHost, open: openTarget });
    term.loadAddon(new WebLinksAddon((event, url) => {
      if (canActivate(event)) openUrl(url);
    }));
    term.open(el);
    fit.fit();
    // a phone keyboard's typing goes to the shell as it lands (softinput.ts)
    const coarse = matchMedia("(pointer: coarse)");
    const dropSoftInput = takeSoftInput(term, el, () => coarse.matches);
    // its keyboard comes from the ⌨ key alone, never a touch near the caret
    term.textarea?.setAttribute(KEY_ONLY, "");
    const onFocus = () => noteShellFocus(tab.id, nameRef.current);
    term.textarea?.addEventListener("focus", onFocus);
    termRef.current = term;
    fitRef.current = fit;
    LIVE.set(tab.id, term);
    noteScreen(el, { term, tab: () => tabRef.current });

    const enc = new TextEncoder();
    let ws: WebSocket | null = null;
    let ended = false;
    let gone = false;
    let tries = 0;
    let retry: ReturnType<typeof setTimeout> | null = null;
    let sizing: ReturnType<typeof setTimeout> | null = null;
    const note = (text: string) => term.write(`\r\n\x1b[2m${text}\x1b[0m`);
    const end = (code: number | null, text: string) => {
      if (ended) return;
      ended = true;
      endTerm(tab.id, code);
      exitRef.current?.(code);
      note(text);
    };
    const send = (data: string | Uint8Array<ArrayBuffer>) => {
      if (ws?.readyState === WebSocket.OPEN) ws.send(data);
    };
    // The shell lives on the server: a connection that drops without the
    // shell exiting (the server restarting, the laptop asleep, the tunnel
    // gone) is rejoined, first after a second and then with longer waits,
    // for as long as the view is up. A socket that has been open once only
    // rejoins, and the server answers a rejoin for a shell it no longer
    // holds with TERM_GONE, which ends the tab; one that never opened (the
    // server was away) may still start the shell.
    let opened = false;
    // said once per spell away, when the shell's machine is what went
    let saidAway = false;
    // said once per wait for this page to sign in to the shell's backend
    // the words last said while the shell waits to be let in
    let saidWait: string | null = null;
    // only for a machine known to be away, not one still being reached
    const sayAway = () => {
      const s = useStore.getState();
      const state = connOf(s, backendOf(tab.id)).status.state;
      if (!saidAway && multi(s) && (state === "offline" || state === "signin" || state === "permission")) {
        saidAway = true;
        note("[backend offline]");
      }
    };
    const connect = async () => {
      if (gone || ended) return;
      // a tab's shell and its repo must be the same backend's; a mismatch
      // (a stale tab, a bug elsewhere) must never open a socket that sends
      // one backend's plain id to another's shell, so this shows as gone
      // rather than guess which backend was meant
      if (backendOf(tab.repoId) !== backendOf(tab.id)) {
        end(null, "[this tab names another backend's repo; not opening its shell]");
        return;
      }
      // a machine the page has no URL for yet is waited on, not dialled
      // at the page's own origin; the waits are not tries, so the first
      // real dial and its notes go as they would have
      if (!reachable(backendOf(tab.id))) {
        sayAway();
        retry = setTimeout(() => void connect(), UNREACHABLE_WAIT);
        return;
      }
      const rejoin = opened;
      // A ticket works once, so every dial asks for its own. With none, a
      // backend that lets a bare shell through (log, off) is dialled bare;
      // one that enforces would only refuse it, so the tab says to sign in
      // and looks again, quietly, until this page holds a token for it.
      const b = backendOf(tab.id);
      let ticket: string | null = null;
      let refused = false;
      // A stored token mints a ticket as usual; with none, a backend that
      // already speaks for this page (the loopback-auth bypass answers its
      // /api/auth as a page caller) mints one too, so its shell opens with
      // no sign-in. On an enforcing backend with no such caller, you stays
      // "none" and the tab still says to sign in.
      const auth = useStore.getState().authByBackend[b];
      const you = auth?.you;
      // a role that reads only is refused every ticket (FR-074), so none is
      // asked for; the tab says why and looks again until the role changes
      const reads = auth?.mode === "enforce" && auth.person != null && !holds(auth, "shell");
      if (!reads && (readToken(originOf(baseOf(b))) || (you !== undefined && you !== "none"))) {
        try {
          ticket = await api.ticket(b, "term");
        } catch (err) {
          const status = (err as { status?: unknown }).status;
          refused = status === 401 || status === 403;
        }
      }
      if (gone || ended) return;
      const plan = dialPlan(useStore.getState().authByBackend[b]?.mode, ticket, refused);
      if (plan.kind === "wait") {
        const words = reads ? `[a viewer opens no shell on ${b}]` : `[sign in to ${b} to open this shell]`;
        if (saidWait !== words) {
          saidWait = words;
          note(words);
        }
        retry = setTimeout(() => void connect(), SIGNIN_WAIT);
        return;
      }
      saidWait = null;
      const socketTab = currentTermForSocket(useStore.getState().terms, tab);
      if (!rejoin) {
        const label = joinsOnly(socketTab, rejoin) ? null : socketTab.label ?? null;
        useStore.getState().termSocketLabelSent(socketTab.id, label);
      }
      const sock = new WebSocket(socketUrl(socketTab, term.cols, term.rows, rejoin, plan.kind === "ticket" ? plan.ticket : null));
      sock.binaryType = "arraybuffer";
      ws = sock;
      // A rejoined shell's output arrives again from the start of its
      // scrollback, so the old copy goes when the first of it lands (not
      // sooner: a rejoin the server refuses should leave the screen as it
      // was). In band, since xterm's reset() from outside stops it painting.
      let replaying = rejoin;
      sock.onopen = () => {
        opened = true;
        tries = 0;
        saidAway = false;
        // a socket opens late and again after every drop: never into the
        // middle of typing in some other box
        if (!quietRef.current && freeToFocus(el, document.activeElement)) term.focus();
      };
      sock.onmessage = (e: MessageEvent<ArrayBuffer | string>) => {
        if (typeof e.data === "string") {
          const code = exitOf(e.data);
          if (code !== undefined) end(code, `[the shell exited${code === null ? "" : ` with ${code}`}]`);
          return;
        }
        if (replaying) {
          replaying = false;
          term.write("\x1b[2J\x1b[3J\x1b[H");
        }
        term.write(new Uint8Array(e.data));
      };
      sock.onclose = (e) => {
        if (ws !== sock) return;
        ws = null;
        if (gone || ended) return;
        if (e.code === TERM_GONE) {
          end(null, "[the shell is gone]");
          return;
        }
        if (e.code === 1011) {
          end(null, e.reason ? `[${e.reason}]` : "[the shell could not start]");
          return;
        }
        sayAway();
        if (tries === 0) note(opened ? "[the connection dropped; rejoining]" : "[could not reach the canopy server; retrying]");
        retry = setTimeout(() => void connect(), rejoinWait(tries));
        tries += 1;
      };
    };
    void connect();

    // what the key bar sends goes the same way as a typed key
    sendRef.current = (data) => send(enc.encode(data));
    // The clipboard. A program copies through OSC 52 (Claude Code copies its
    // own mouse selection so), which xterm drops unless told where it goes.
    // ⌘C, or Ctrl+Shift+C off a Mac, copies xterm's own selection. A copy
    // the browser refused (the page without focus, or the gesture's moment
    // gone) waits for the next ⌘C with nothing selected. ⌘V needs nothing
    // here: the browser's paste event reaches xterm without any permission.
    let unsent: string | null = null;
    const toClipboard = (text: string) => {
      // canopy's clipboard keeps it as it is tried, so a refused copy can
      // still be taken from there (FR-054)
      copyText(text, { source: "shell", from: nameRef.current }).then(
        () => {
          unsent = null;
        },
        () => {
          unsent = text;
        },
      );
    };
    const apple = ["mac", "ios"].includes(myPlatform());
    term.attachCustomKeyEventHandler((e) => {
      const cut = shortcutOf(e, apple);
      if (!cut) return true;
      e.preventDefault();
      if (cut.kind === "send") term.input(cut.bytes);
      else {
        const text = term.hasSelection() ? term.getSelection() : unsent;
        if (text) toClipboard(text);
      }
      return false;
    });
    const subs = [
      term.registerLinkProvider(createTermReferenceProvider(term, (event, ref) => {
        if (!canActivate(event)) return;
        if (ref.kind === "file" && !/^file:/i.test(ref.target)) void openFile(ref.target, ref.line, ref.column);
        else {
          const target = parseTerminalUri(ref.target, shellHost);
          if (target) openTarget(target);
        }
      })),
      term.parser.registerOscHandler(7, (uri) => {
        try {
          const url = new URL(uri);
          if (url.protocol === "file:" && (!url.hostname || url.hostname === "localhost" || url.hostname.toLowerCase() === shellHost()?.toLowerCase())) {
            reportedCwd = decodeURIComponent(url.pathname);
          }
        } catch { /* a shell can print an incomplete directory report */ }
        return false;
      }),
      term.parser.registerOscHandler(52, (body) => {
        const text = osc52Text(body);
        if (text !== null) {
          // every window on this shell hears it; only the one in use copies
          if (document.hasFocus()) toClipboard(text);
          else unsent = text;
        }
        return true;
      }),
      term.onData((data) => {
        const m = modsRef.current;
        if (m.ctrl || m.alt) {
          setModsRef.current(NO_MODS);
          send(enc.encode(withMods(data, m)));
        } else send(enc.encode(data));
      }),
      // mouse reports and the like arrive as raw bytes in a string
      term.onBinary((data) => send(Uint8Array.from(data, (ch) => ch.charCodeAt(0) & 0xff))),
      // A drag sizes the xterm every frame; the pty hears only where it
      // settled, so a full-screen program is not made to repaint at every
      // size in between.
      term.onResize(({ cols, rows }) => {
        if (sizing) clearTimeout(sizing);
        sizing = setTimeout(() => {
          sizing = null;
          send(JSON.stringify({ resize: { cols, rows } }));
        }, RESIZE_SETTLE);
      }),
    ];
    // An image cannot go down a terminal, and the backend has no clipboard
    // for claude to read it from: a pasted or dropped image is uploaded,
    // and its saved path is pasted in instead, which Claude Code attaches.
    const images = (list: DataTransfer | null): File[] =>
      [...(list?.files ?? [])].filter((f) => f.type.startsWith("image/"));
    const upload = (files: File[]) => {
      void (async () => {
        const texts: string[] = [];
        for (const f of files) {
          try {
            texts.push((await api.pasteImage(tab.id, f)).text);
          } catch (err) {
            note(`[the image did not paste: ${err instanceof Error ? err.message : String(err)}]`);
          }
        }
        if (texts.length > 0) term.paste(texts.join(" "));
        term.focus();
      })();
    };
    const onPaste = (e: ClipboardEvent) => {
      const files = images(e.clipboardData);
      if (files.length === 0) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      upload(files);
    };
    const onDragOver = (e: DragEvent) => {
      if (e.dataTransfer?.types.includes("Files")) e.preventDefault();
    };
    const onDrop = (e: DragEvent) => {
      const files = images(e.dataTransfer);
      if (files.length === 0) return;
      e.preventDefault();
      upload(files);
    };
    // capture, so it runs before xterm's own paste handler on its textarea
    el.addEventListener("paste", onPaste, true);
    el.addEventListener("dragover", onDragOver);
    el.addEventListener("drop", onDrop);
    // A finger on the shell. xterm 6 has no touch handling of its own, so a
    // drag scrolls (the scrollback, or for a program that owns the screen
    // the arrows or wheel reports it would get from a mouse), a flick glides
    // on, and two fingers pinch the text size. A touch that stays within
    // TAP_SLOP is left alone and arrives at xterm as a click, which focuses
    // it; the phone's keyboard stays down for that (softkeys.ts) and comes
    // up from the key bar's ⌨. A touch that stops a glide is not a click.
    let drag: {
      start: number;
      y: number;
      carry: number;
      moved: boolean;
      stopped: boolean;
      samples: { y: number; t: number }[];
    } | null = null;
    let pinch: { gap: number; font: number } | null = null;
    let at = { x: 0, y: 0 };
    let gliding = 0;
    let fitting = 0;
    const stopGlide = () => {
      if (gliding) cancelAnimationFrame(gliding);
      gliding = 0;
    };
    const fitSoon = () => {
      if (!fitting)
        fitting = requestAnimationFrame(() => {
          fitting = 0;
          fit.fit();
        });
    };
    const screen = () => term.element?.querySelector<HTMLElement>(".xterm-screen") ?? null;
    const rowPx = () => {
      const s = screen();
      return s && term.rows > 0 ? s.clientHeight / term.rows : 0;
    };
    const scrollBy = (lines: number) => {
      if (lines === 0) return;
      const n = Math.min(Math.abs(lines), 30);
      if (term.modes.mouseTrackingMode !== "none") {
        // the program asked for the mouse: a wheel turn per line, at the finger
        const target = screen();
        for (let i = 0; i < n; i++)
          target?.dispatchEvent(
            new WheelEvent("wheel", {
              deltaY: Math.sign(lines),
              deltaMode: WheelEvent.DOM_DELTA_LINE,
              clientX: at.x,
              clientY: at.y,
              bubbles: true,
              cancelable: true,
            }),
          );
      } else if (term.buffer.active.type === "alternate") {
        // a full-screen program with no scrollback: arrows, as a wheel sends
        const arrow = keyBytes(lines > 0 ? "down" : "up", NO_MODS, term.modes.applicationCursorKeysMode);
        send(enc.encode(arrow.repeat(n)));
      } else term.scrollLines(lines);
    };
    const onTouchStart = (e: TouchEvent) => {
      const stopped = gliding !== 0;
      stopGlide();
      const [a, b] = [e.touches[0], e.touches[1]];
      if (a && b) {
        drag = null;
        pinch = { gap: gapOf(a, b), font: term.options.fontSize ?? fontRef.current };
      } else if (a && e.touches.length === 1) {
        pinch = null;
        at = { x: a.clientX, y: a.clientY };
        drag = { start: a.clientY, y: a.clientY, carry: 0, moved: false, stopped, samples: [{ y: a.clientY, t: e.timeStamp }] };
      }
    };
    const onTouchMove = (e: TouchEvent) => {
      const [a, b] = [e.touches[0], e.touches[1]];
      if (pinch && a && b) {
        e.preventDefault();
        const px = pinchFont(pinch.font, pinch.gap, gapOf(a, b));
        if (px !== term.options.fontSize) {
          term.options.fontSize = px;
          fitSoon();
        }
        return;
      }
      if (!drag || !a || e.touches.length !== 1) return;
      if (!drag.moved && Math.abs(a.clientY - drag.start) < TAP_SLOP) return;
      drag.moved = true;
      e.preventDefault();
      at = { x: a.clientX, y: a.clientY };
      const r = dragLines(drag.carry, a.clientY - drag.y, rowPx());
      drag.carry = r.carry;
      drag.y = a.clientY;
      drag.samples.push({ y: a.clientY, t: e.timeStamp });
      if (drag.samples.length > 8) drag.samples.shift();
      scrollBy(r.lines);
    };
    const onTouchEnd = (e: TouchEvent) => {
      if (pinch) {
        if (e.touches.length < 2) {
          pinch = null;
          saveFont.current(term.options.fontSize ?? fontRef.current);
        }
        return;
      }
      const d = drag;
      drag = null;
      if (!d?.moved) {
        if (d?.stopped && e.cancelable) e.preventDefault();
        return;
      }
      // a drag is not a click
      if (e.cancelable) e.preventDefault();
      let v = speedOf(d.samples);
      if (Math.abs(v) <= GLIDE_MIN) return;
      let carry = d.carry;
      let last = performance.now();
      const step = (now: number) => {
        const dt = now - last;
        last = now;
        v = glide(v, dt);
        if (v === 0) {
          gliding = 0;
          return;
        }
        const r = dragLines(carry, v * dt, rowPx());
        carry = r.carry;
        scrollBy(r.lines);
        gliding = requestAnimationFrame(step);
      };
      gliding = requestAnimationFrame(step);
    };
    el.addEventListener("touchstart", onTouchStart, { passive: true });
    el.addEventListener("touchmove", onTouchMove, { passive: false });
    el.addEventListener("touchend", onTouchEnd, { passive: false });
    el.addEventListener("touchcancel", onTouchEnd, { passive: false });
    // Any change of size refits: the strip dragged taller, the window
    // resized, the tab shown again after being hidden.
    const ro = new ResizeObserver(() => {
      if (el.offsetParent !== null) fitSoon();
    });
    ro.observe(el);
    return () => {
      gone = true;
      if (retry) clearTimeout(retry);
      if (sizing) clearTimeout(sizing);
      ro.disconnect();
      stopGlide();
      if (fitting) cancelAnimationFrame(fitting);
      el.removeEventListener("touchstart", onTouchStart);
      el.removeEventListener("touchmove", onTouchMove);
      el.removeEventListener("touchend", onTouchEnd);
      el.removeEventListener("touchcancel", onTouchEnd);
      el.removeEventListener("paste", onPaste, true);
      el.removeEventListener("dragover", onDragOver);
      el.removeEventListener("drop", onDrop);
      dropSoftInput();
      for (const s of subs) s.dispose();
      // closing the socket leaves the shell running for the next view of it
      if (ws) {
        ws.onclose = null;
        ws.close();
      }
      if (LIVE.get(tab.id) === term) LIVE.delete(tab.id);
      noteScreen(el, null);
      term.textarea?.removeEventListener("focus", onFocus);
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
  }, [tab.id, tab.repoId, tab.path, endTerm, xterm]);

  useEffect(() => {
    if (!active) return;
    fitRef.current?.fit();
    if (!quietRef.current) termRef.current?.focus();
  }, [active]);

  // A pinch in any shell sizes every shell in the same spot, and moving the
  // shell to another spot takes that one's size; one hidden now refits when
  // shown, since showing it changes its box.
  useEffect(() => {
    const term = termRef.current;
    if (!term || term.options.fontSize === fontSize) return;
    term.options.fontSize = fontSize;
    if (host.current?.offsetParent) fitRef.current?.fit();
  }, [fontSize]);

  // The theme, palette and contrast settings and the OS scheme all repaint
  // the terminal.
  useEffect(() => {
    const paint = () => {
      const term = termRef.current;
      if (term) term.options.theme = xtermTheme();
    };
    paint();
    const mq = matchMedia("(prefers-color-scheme: dark)");
    mq.addEventListener("change", paint);
    return () => mq.removeEventListener("change", paint);
  }, [theme, palette, moreContrast]);

  const tapKey = (key: BarKey) => {
    const term = termRef.current;
    sendRef.current(keyBytes(key, modsRef.current, term?.modes.applicationCursorKeysMode ?? false));
    if (modsRef.current.ctrl || modsRef.current.alt) setMods(NO_MODS);
  };

  return (
    <div className="term-view" hidden={!active}>
      {typeof xterm === "string" && <p className="empty" role="alert">{xterm}</p>}
      {active && fileView && (
        <FileViewer repo={fileView.repo} path={fileView.path} line={fileView.line} column={fileView.column}
          onOpen={(path) => setFileView({ repo: fileView.repo, path })}
          onClose={() => { setFileView(null); termRef.current?.focus(); }} />
      )}
      {/* data-term says whose screen this is to a right-click (FR-086) */}
      <div ref={host} className="term-screen" data-term={tab.id} />
      {touch && (
        <KeyBar
          mods={mods}
          onMods={setMods}
          onKey={tapKey}
          onKeyboard={() => showKeyboard(termRef.current?.textarea)}
          // a task's terminal and the ranger's have no one to answer
          replies={tab.task || tab.ranger ? [] : quickReplies}
          onSay={(reply) => {
            api.termSay(tab.id, reply).then(
              () => say(`typed into the shell: ${reply}`),
              // a choice on its screen, a shell that is gone: the server says which
              (err: unknown) => say(err instanceof Error ? err.message : String(err), true),
            );
          }}
          onPaste={
            canPaste()
              ? () => {
                  navigator.clipboard.readText().then(
                    (text) => {
                      if (text) termRef.current?.paste(text);
                    },
                    () => {
                      // refused, or nothing readable there
                    },
                  );
                }
              : undefined
          }
        />
      )}
    </div>
  );
}

/** whether the main pointer is a finger: a phone or a tablet, where the
 *  key bar shows */
function useCoarsePointer(): boolean {
  const query = "(pointer: coarse)";
  const [coarse, setCoarse] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const mq = matchMedia(query);
    const on = () => setCoarse(mq.matches);
    mq.addEventListener("change", on);
    return () => mq.removeEventListener("change", on);
  }, []);
  return coarse;
}

/** keys that repeat while held */
const REPEATS: readonly BarKey[] = ["up", "down", "left", "right", "pgup", "pgdn"];

/**
 * The keys a phone keyboard lacks, in a strip under the shell. Each acts on
 * pointer down with the default prevented, so the terminal keeps focus and
 * the phone's keyboard stays up; the arrows repeat while held. Ctrl and Alt
 * stay lit until the next key, from here or the keyboard.
 */
function KeyBar({
  mods,
  onMods,
  onKey,
  onKeyboard,
  onPaste,
  replies,
  onSay,
}: {
  mods: Mods;
  onMods: (m: Mods) => void;
  onKey: (key: BarKey) => void;
  onKeyboard: () => void;
  /** reads the clipboard into the shell; absent where the page cannot */
  onPaste?: () => void;
  /** this browser's quick replies (FR-094); none leaves the "say" key out */
  replies: readonly string[];
  /** types a reply into the shell and presses Enter */
  onSay: (reply: string) => void;
}) {
  // the replies' row, over the keys while "say" is lit; a pick closes it
  const [saying, setSaying] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const stop = () => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = null;
  };
  useEffect(() => stop, []);
  const press = (key: BarKey) => (e: PointerEvent) => {
    e.preventDefault();
    stop();
    onKey(key);
    if (!REPEATS.includes(key)) return;
    const again = () => {
      onKey(key);
      timer.current = setTimeout(again, 70);
    };
    timer.current = setTimeout(again, 400);
  };
  // a keyboard (Enter or Space on a focused button) arrives as a click with
  // no pointer behind it
  const byKeyboard = (fn: () => void) => (e: MouseEvent) => {
    if (e.detail === 0) fn();
  };
  const toggle = (which: keyof Mods) => (e: PointerEvent) => {
    e.preventDefault();
    onMods({ ...mods, [which]: !mods[which] });
  };
  const pick = (reply: string) => {
    setSaying(false);
    onSay(reply);
  };
  return (
    <div className="term-keys-box">
      {saying && replies.length > 0 && (
        // over the shell's last lines rather than in the column, so opening
        // it never resizes the terminal under a full-screen agent
        <div className="term-says" role="group" aria-label="Quick replies">
          {replies.map((reply) => (
            <button
              key={reply}
              type="button"
              className="quick-reply"
              tabIndex={-1}
              title={`Types "${reply}" into the shell and presses Enter`}
              onPointerDown={(e) => e.preventDefault()}
              onClick={() => pick(reply)}
            >
              {quickLabel(reply)}
            </button>
          ))}
        </div>
      )}
      <div className="term-keys" role="toolbar" aria-label="Terminal keys">
        <button
          type="button"
          className="term-key"
          tabIndex={-1}
          title="Show the keyboard"
          aria-label="Show the keyboard"
          onPointerDown={(e) => {
            e.preventDefault();
            onKeyboard();
          }}
          onClick={byKeyboard(onKeyboard)}
        >
          ⌨
        </button>
        {replies.length > 0 && (
          <button
            type="button"
            className={`term-key mod${saying ? " on" : ""}`}
            tabIndex={-1}
            aria-expanded={saying}
            title="Quick replies: one tap types a reply into the shell and presses Enter"
            aria-label="Quick replies"
            onPointerDown={(e) => {
              e.preventDefault();
              setSaying(!saying);
            }}
            onClick={byKeyboard(() => setSaying(!saying))}
          >
            say
          </button>
        )}
        {onPaste && (
          // on click rather than pointer down: a touch grants the page the
          // right to read the clipboard only once the finger lifts
          <button
            type="button"
            className="term-key"
            tabIndex={-1}
            title="Paste the clipboard"
            aria-label="Paste the clipboard"
            onPointerDown={(e) => e.preventDefault()}
            onClick={onPaste}
          >
            paste
          </button>
        )}
        {(["ctrl", "alt"] as const).map((m) => (
          <button
            key={m}
            type="button"
            className={`term-key mod${mods[m] ? " on" : ""}`}
            tabIndex={-1}
            aria-pressed={mods[m]}
            title={`${m === "ctrl" ? "Ctrl" : "Alt"} for the next key`}
            onPointerDown={toggle(m)}
            onClick={byKeyboard(() => onMods({ ...mods, [m]: !mods[m] }))}
          >
            {m}
          </button>
        ))}
        {BAR_KEYS.map((k) => (
          <button
            key={k.key}
            type="button"
            className="term-key"
            tabIndex={-1}
            title={k.title}
            aria-label={k.title}
            onPointerDown={press(k.key)}
            onPointerUp={stop}
            onPointerLeave={stop}
            onPointerCancel={stop}
            onContextMenu={(e) => e.preventDefault()}
            onClick={byKeyboard(() => onKey(k.key))}
          >
            {k.label}
          </button>
        ))}
      </div>
    </div>
  );
}

/** A shell area's top edge: dragged to size it, arrowed by the keyboard,
 *  double-clicked to reset. It writes the height live to `cssVar` on `box`
 *  while dragging, then commits it on release. */
/** the least a panel's scrolling part keeps under a tall shell; styles.css
 *  gives `.panel-body` the same floor */
const PANEL_BODY_MIN = 120;

export function TermGrip({
  box,
  cssVar,
  label,
  height,
  setHeight,
  bounds,
  edge = "top",
  fit,
}: {
  box: React.RefObject<HTMLElement | null>;
  cssVar: string;
  label: string;
  height: number;
  setHeight: (px: number) => void;
  bounds: { min: number; max: number; initial: number };
  /** which edge the grip sits on: "top" grows upward, "bottom" downward */
  edge?: "top" | "bottom";
  /** the most the box can take right now, read as a drag starts; below
   *  `bounds.max` when the room around it is what limits it, so the drag
   *  never runs into height nobody can see */
  fit?: () => number;
}) {
  const [dragging, setDragging] = useState(false);
  const start = useRef<{ y: number; h: number; top: number } | null>(null);

  const ceiling = () => {
    const room = fit?.();
    return room !== undefined && Number.isFinite(room) ? clamp(room, bounds.min, bounds.max) : bounds.max;
  };
  const apply = (h: number) => box.current?.style.setProperty(cssVar, `${h}px`);
  // a top grip grows as the pointer rises, a bottom grip as it falls
  const sized = (e: PointerEvent<HTMLDivElement>) => {
    const dy = start.current ? e.clientY - start.current.y : 0;
    return clamp((start.current?.h ?? height) + (edge === "top" ? -dy : dy), bounds.min, start.current?.top ?? bounds.max);
  };
  const onDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const top = ceiling();
    start.current = { y: e.clientY, h: Math.min(height, top), top };
    setDragging(true);
  };
  const onMove = (e: PointerEvent<HTMLDivElement>) => {
    if (!start.current) return;
    const h = sized(e);
    apply(h);
    seamTag(pxWord(h), e);
  };
  const onUp = (e: PointerEvent<HTMLDivElement>) => {
    if (!start.current) return;
    const h = sized(e);
    start.current = null;
    setDragging(false);
    seamTag(null);
    setHeight(h);
  };
  // a grip unmounted mid-drag never sees pointerup, and its label would stay
  useEffect(
    () => () => {
      if (start.current) seamTag(null);
    },
    [],
  );
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = e.shiftKey ? 64 : 16;
    const top = ceiling();
    if (e.key === "ArrowUp") setHeight(clamp(Math.min(height, top) + step, bounds.min, top));
    else if (e.key === "ArrowDown") setHeight(clamp(Math.min(height, top) - step, bounds.min, top));
    else return;
    e.preventDefault();
  };
  return (
    <div
      className={`term-grip ${edge}${dragging ? " dragging" : ""}`}
      role="separator"
      aria-orientation="horizontal"
      aria-label={label}
      aria-valuenow={height}
      aria-valuemin={bounds.min}
      aria-valuemax={bounds.max}
      tabIndex={0}
      title="Drag to resize, double-click to reset"
      onPointerDown={onDown}
      onPointerMove={onMove}
      onPointerUp={onUp}
      onPointerCancel={onUp}
      onDoubleClick={() => setHeight(bounds.initial)}
      onKeyDown={onKey}
    />
  );
}

/** The least height of shells showing a chat's tab (FR-091), in the strip or
 *  a panel: its head, its row of runs and its message box take about 225px,
 *  and a shell's few lines would leave no conversation to read. */
const CHAT_ROOM = 420;

/** whether one of the tabs showing is a run's */
const showsRun = (pages: readonly PageTab[], showing: readonly (string | null)[]): boolean =>
  pages.some((t) => isItemTab(t) && t.kind === "run" && showing.includes(t.id));

/** what a panel shell may grow to: its height now plus whatever the
 *  panel's scrolling part has above its floor (`PANEL_BODY_MIN`, styles.css),
 *  which is where the room comes from */
function shellRoom(shells: HTMLElement | null): number {
  const term = shells?.querySelector(":scope > .panel-shells-body > .term-body");
  const body = shells?.parentElement?.querySelector(":scope > .panel-body");
  if (!(term instanceof HTMLElement) || !(body instanceof HTMLElement)) return Infinity;
  return term.offsetHeight + Math.max(0, body.offsetHeight - PANEL_BODY_MIN);
}

/** Two shells at one repo get numbered so their tabs can be told apart; a
 *  tab named by hand says its own name and takes no number. */
function tabLabels(terms: TermTab[]): string[] {
  const seen = new Map<string, number>();
  return terms.map((t) => {
    if (t.label) return t.label;
    const n = (seen.get(t.repoId) ?? 0) + 1;
    seen.set(t.repoId, n);
    return n === 1 ? t.name : `${t.name} ${n}`;
  });
}

/** The row of tabs over a set of shells, with what comes before and after
 *  them (a caption, a "new" button) passed in, and `end` at the far right. */
export function TermTabs({
  terms,
  active,
  onShow,
  caption,
  lead,
  newAt,
  extra,
  end,
  onMenu,
  renaming,
  onRenamed,
  panes,
  focus,
  onGrab,
  pages,
  pageLabel = pageTabLabel,
}: {
  terms: TermTab[];
  active: string | null;
  onShow: (id: string) => void;
  caption: string;
  /** before the tabs, after the caption */
  lead?: React.ReactNode;
  /** the repo a `+` after the tabs opens shells at; none, and there is no + */
  newAt?: string;
  extra?: React.ReactNode;
  end?: React.ReactNode;
  /** a tab's own menu, asked for by a right-click or a double-click on it */
  onMenu?: (id: string, at: DOMRect, rename: boolean) => void;
  /** the tab whose name is being typed in place, and what to do with it */
  renaming?: string | null;
  onRenamed?: (id: string, label: string | null) => void;
  /** how many panes a split tab stands for, by its id (the sessions view) */
  panes?: Readonly<Record<string, number>>;
  /** the shell the agent buttons act on, when it is not the active tab
   *  itself: the focused pane of a split one */
  focus?: TermTab | null;
  /** a press on a tab, which may turn into a drag onto a pane */
  onGrab?: (id: string, e: PointerEvent<HTMLElement>) => void;
  /** the cards' sections, chats and popups sitting as tabs here (FR-030),
   *  after the shells */
  pages?: readonly PageTab[];
  pageLabel?: (t: PageTab) => string;
}) {
  const closeTerm = useStore((s) => s.closeTerm);
  const untab = useStore((s) => s.untab);
  const labels = tabLabels(terms);
  const showing = focus === undefined ? terms.find((t) => t.id === active) : focus;
  // a task's log, the ranger and a shell that ended hold no agent to ask
  const agentAt = showing && showing.task === undefined && !showing.ranger && showing.exit === undefined ? showing : null;
  return (
    <div className="term-tabs" role="tablist" aria-label="Open shells">
      {caption && <span className="term-caption">{caption}</span>}
      {lead}
      {terms.map((t, i) => {
        const label = labels[i] ?? t.name;
        const on = t.id === active;
        if (renaming === t.id && onRenamed)
          return (
            <div key={t.id} role="tab" aria-selected={on} className={`term-tab${on ? " on" : ""}`}>
              <span className={`dot ${t.exit === undefined ? "moss" : "faint"}`} aria-hidden="true" />
              <RenameBox label={label} onDone={(v) => onRenamed(t.id, v)} />
            </div>
          );
        return (
          <div
            key={t.id}
            role="tab"
            tabIndex={on ? 0 : -1}
            aria-selected={on}
            className={`term-tab${on ? " on" : ""}${t.exit !== undefined ? " exited" : ""}`}
            title={t.exit === undefined ? t.path : `${t.path} · exited`}
            onClick={() => onShow(t.id)}
            onPointerDown={onGrab && ((e) => onGrab(t.id, e))}
            onContextMenu={
              onMenu &&
              ((e) => {
                e.preventDefault();
                onMenu(t.id, e.currentTarget.getBoundingClientRect(), false);
              })
            }
            onDoubleClick={onMenu && ((e) => onMenu(t.id, e.currentTarget.getBoundingClientRect(), true))}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                onShow(t.id);
              } else if (onMenu && (e.key === "F2" || e.key === "ContextMenu")) {
                e.preventDefault();
                onMenu(t.id, e.currentTarget.getBoundingClientRect(), e.key === "F2");
              }
            }}
          >
            <span className={`dot ${t.exit === undefined ? "moss" : "faint"}`} aria-hidden="true" />
            <span className="term-tab-name">{label}</span>
            {(panes?.[t.id] ?? 0) > 1 && (
              <span className="term-tab-panes" title={`split into ${panes?.[t.id]} panes`}>
                {panes?.[t.id]}
              </span>
            )}
            <button
              type="button"
              className="term-x"
              aria-label={`Close the shell at ${label}`}
              title="close"
              onClick={(e) => {
                e.stopPropagation();
                closeTerm(t.id);
              }}
            >
              ×
            </button>
          </div>
        );
      })}
      {pages?.map((t) => {
        const label = pageLabel(t);
        const item = isItemTab(t);
        const on = t.id === active;
        return (
          <div
            key={t.id}
            role="tab"
            tabIndex={on ? 0 : -1}
            aria-selected={on}
            className={`term-tab sec-tab${on ? " on" : ""}`}
            title={item ? label : `${label}: a section of the card, as a tab`}
            onClick={() => onShow(t.id)}
            onPointerDown={onGrab && ((e) => onGrab(t.id, e))}
            onContextMenu={
              onMenu &&
              ((e) => {
                e.preventDefault();
                onMenu(t.id, e.currentTarget.getBoundingClientRect(), false);
              })
            }
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                onShow(t.id);
              } else if (onMenu && e.key === "ContextMenu") {
                e.preventDefault();
                onMenu(t.id, e.currentTarget.getBoundingClientRect(), false);
              }
            }}
          >
            <span className="sec-tab-mark" aria-hidden="true">
              {item ? "◇" : "§"}
            </span>
            <span className="term-tab-name">{label}</span>
            {(panes?.[t.id] ?? 0) > 1 && (
              <span className="term-tab-panes" title={`split into ${panes?.[t.id]} panes`}>
                {panes?.[t.id]}
              </span>
            )}
            <button
              type="button"
              className="term-x"
              aria-label={item ? `Close the tab ${label}` : `Put ${label} back in its card`}
              title={item ? "close the tab" : "back to the card"}
              onClick={(e) => {
                e.stopPropagation();
                untab(t.id);
              }}
            >
              ×
            </button>
          </div>
        );
      })}
      {agentAt && <AgentButtons tab={agentAt} />}
      <ShellDrop tab={agentAt} newAt={newAt} />
      {extra}
      {end}
    </div>
  );
}

/** A tab's name typed in place: Enter or leaving keeps it, Escape keeps the
 *  old one. A blank name puts the repo's back. */
function RenameBox({ label, onDone }: { label: string; onDone: (label: string | null) => void }) {
  const [v, setV] = useState(label);
  const done = useRef(false);
  const finish = (keep: boolean) => {
    if (done.current) return;
    done.current = true;
    // the name left as it was is no rename: a blur before any typing never
    // turns the repo's numbered name into a label
    onDone(keep && v !== label ? v : null);
  };
  return (
    <input
      className="term-rename"
      value={v}
      autoFocus
      maxLength={LABEL_MAX}
      spellCheck={false}
      aria-label="The tab's name"
      size={Math.max(6, v.length + 1)}
      onFocus={(e) => e.currentTarget.select()}
      onChange={(e) => setV(e.target.value)}
      onBlur={() => finish(true)}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") finish(true);
        else if (e.key === "Escape") finish(false);
      }}
    />
  );
}

/** the textarea of the shell showing in `box`, once the layout has settled */
const refocus = (box: Element | null) =>
  requestAnimationFrame(() => box?.querySelector<HTMLElement>(".term-view:not([hidden]) textarea")?.focus());

/** The tab row's switches at its right end: bring to front, and maximize.
 *  Either again gives the place back; either way focus returns to the shell
 *  showing so typing carries on where it was. */
function ModeButtons({
  mode,
  setMode,
  what,
  bench = false,
}: {
  mode: SurfaceMode;
  setMode: (m: SurfaceMode) => void;
  what: string;
  /** inside a project's bench: one switch, the shells taking the whole
   *  bench or giving it back, and no maximize */
  bench?: boolean;
}) {
  const flip = (m: SurfaceMode) => (e: MouseEvent<HTMLButtonElement>) => {
    setMode(flipMode(mode, m));
    refocus(e.currentTarget.closest("section"));
  };
  const focus = mode === "focus";
  const full = mode === "full";
  return (
    <>
      <button
        type="button"
        className={`term-new term-focus${focus ? " on" : ""}`}
        title={
          bench
            ? focus ? "Give the bench back" : "The shells take the bench"
            : what === "panel"
              ? focus ? "Put the project back" : "Bring the project to the front"
              : focus ? "Put the shell back" : "Bring the shell to the front"
        }
        aria-label={
          bench
            ? focus ? "Give the bench back" : "The shells take the bench"
            : what === "panel" ? (focus ? "Put the project back" : "Bring the project to the front") : focus ? "Leave focus mode" : "Focus the shell"
        }
        aria-pressed={focus}
        onClick={flip("focus")}
      >
        ⧉
      </button>
      {!bench && <button
        type="button"
        className={`term-new term-full${full ? " on" : ""}`}
        title={full ? `Give the ${what} back` : `Shells take the whole ${what}`}
        aria-label={full ? "Restore shell size" : "Maximize shell"}
        aria-pressed={full}
        onClick={flip("full")}
      >
        {full ? "⤡" : "⤢"}
      </button>}
    </>
  );
}

/** How the strip's shells sit: in place or filling the window is the
 *  strip's own, while in front is the store's, since one thing at a time
 *  has the front and a project's bench can take it. */
function useStripMode(): [SurfaceMode, (m: SurfaceMode) => void] {
  const front = useStore((s) => s.front?.kind === "strip");
  const setFront = useStore((s) => s.setFront);
  const [placed, setPlaced] = useState<"normal" | "full">("normal");
  const setMode = (m: SurfaceMode) => {
    if (m === "focus") {
      setFront({ kind: "strip" });
      return;
    }
    if (front) setFront(null);
    setPlaced(m);
  };
  return [front ? "focus" : placed, setMode];
}

/** How a panel's shells sit: filling the panel is theirs, while in front is
 *  the project's bench, which they are one pane of. `mode` is what their
 *  buttons show (in the bench, focus while they fill it), `placed` how the
 *  box itself lays out, which inside the bench is in place, and `bench`
 *  whether the bench is up. */
function usePanelShellMode(repoId: string): {
  mode: SurfaceMode;
  placed: SurfaceMode;
  setMode: (m: SurfaceMode) => void;
  bench: boolean;
} {
  const bench = useStore((s) => benchIs(s.front, repoId));
  const soloed = useStore((s) => benchSolo(s.front, repoId) === "shell");
  const bringProject = useStore((s) => s.bringProject);
  const soloBench = useStore((s) => s.soloBench);
  const [placed, setPlaced] = useState<"normal" | "full">("normal");
  const setMode = (m: SurfaceMode) => {
    if (bench) soloBench(repoId, m === "normal" ? null : "shell");
    else if (m === "focus") bringProject(repoId);
    else setPlaced(m);
  };
  return { mode: bench ? (soloed ? "focus" : "normal") : placed, placed: bench ? "normal" : placed, setMode, bench };
}

/** The running shells outside a set brought to the front, other repos' and
 *  other devices' included: a click brings that one to the front instead,
 *  in its own strip or panel, where its tab lives. */
function FrontOthers({ set }: { set: string }) {
  const terms = useStore((s) => s.terms);
  const shells = useStore((s) => s.shells);
  const repos = useStore((s) => s.repos);
  const bringTerm = useStore((s) => s.bringTerm);
  // the machine already rides in `word`'s " · b" suffix below, so the
  // id fallback here is the plain id alone, never idText's own "on b"
  const others = otherShells(set, terms, shells, repos, (id) => idLabel(id).backend ?? "", (id) => idLabel(id).plain);
  if (others.length === 0) return null;
  return (
    <nav className="term-others" aria-label="Other running shells">
      <span className="term-caption">also running</span>
      {others.map((o) => (
        <button
          key={o.id}
          type="button"
          className={`term-other${o.tabbed ? "" : " away"}`}
          title={
            o.tabbed
              ? `Bring the shell at ${o.label} to the front`
              : `Join the shell at ${o.label}${o.viewers.length ? `, open on ${o.viewers.join(", ")}` : ""}`
          }
          onClick={() => {
            bringTerm(o.id);
            // the set it lives in mounts or rises on the next frames
            requestAnimationFrame(() => refocus(document.querySelector(".termdock.focus, .panel-shells.focus")));
          }}
        >
          <span className={`dot ${o.tabbed ? "moss" : "faint"}`} aria-hidden="true" />
          {o.label}
        </button>
      ))}
    </nav>
  );
}

/** the gear's words for where a set's shells show */
const spotWord = (spot: ShellSpot, what: string): string =>
  spot === "full" ? `filling the ${what}` : SPOT_WORD[spot];

const SHELL_WORD: Record<ShellTarget, string> = {
  auto: "the panel when open, else the strip",
  panel: "the panel",
  strip: "the strip",
  tab: "a new tab",
  window: "a new window",
};

/** A set of shells' gear: the text size every shell shares where this set
 *  shows now (in place, filling, in front, or a window of its own), how the set
 *  sits, where new shells land, the showing shell in a window of its own,
 *  and its text copied, captured or pasted into. */
function ShellGear({
  label,
  what,
  mode,
  setMode,
  showing,
  box,
  bench = false,
  tabs,
}: {
  label: string;
  what: string;
  mode: SurfaceMode;
  setMode: (m: SurfaceMode) => void;
  showing: TermTab | null;
  box: React.RefObject<HTMLElement | null>;
  /** a pane of a project's bench, whose layout is beside the rest or
   *  filling the bench */
  bench?: boolean;
  /** how the tabs lay out, where that is a choice (the strip's) */
  tabs?: GearEntry[];
}) {
  const spot = useContext(ShellSpotHere);
  const zoom = useShellZoom(spot);
  const place = useStore((s) => s.settings.shell);
  const chats = useStore((s) => s.settings.agentIn === "chat");
  const setSetting = useStore((s) => s.setSetting);
  const landing: GearEntry[] = SHELL_TARGETS.map((t) => ({
    type: "item",
    label: SHELL_WORD[t],
    on: place === t,
    run: () => setSetting("shell", t),
  }));
  const pop: GearEntry[] = showing && !showing.task && !showing.ranger
    ? [
        { type: "item", label: "this shell in a new tab", run: () => popShell(showing.repoId, showing.id, "tab") },
        { type: "item", label: "this shell in a new window", run: () => popShell(showing.repoId, showing.id, "window") },
      ]
    : [];
  return (
    <Gear
      label={label}
      groups={[
        { label: `shells · ${spotWord(spot, what)}`, entries: [zoom] },
        { label: "layout", entries: [...(bench ? benchEntries(mode, setMode) : modeEntries(mode, setMode, what)), ...pop] },
        ...(tabs ? [{ label: "split tabs", entries: tabs }] : []),
        { label: chats ? "new shells and chats open in" : "new shells open in", entries: landing },
        {
          label: "share",
          entries: showing
            ? shareEntries({
                el: () => box.current?.querySelector<HTMLElement>(".term-view:not([hidden])") ?? null,
                label: `shell ${showing.name}`,
                copy: () => shellCopy(showing.id),
                paste: (text) => LIVE.get(showing.id)?.paste(text),
              })
            : [],
        },
      ]}
    />
  );
}

/**
 * The shells along the bottom of the window: one tab per shell, the repo's
 * name on it, opened from a card's menu. Nothing renders while there are
 * none, so the grove keeps its whole height.
 */
export function TermDock() {
  const terms = useStore((s) => s.terms);
  const activeTerm = useStore((s) => s.activeTerm);
  const termHeight = useStore((s) => s.termHeight);
  const setTermHeight = useStore((s) => s.setTermHeight);
  const showTerm = useStore((s) => s.showTerm);
  const openTerm = useStore((s) => s.openTerm);
  const closeTerm = useStore((s) => s.closeTerm);
  const renameTerm = useStore((s) => s.renameTerm);
  const untab = useStore((s) => s.untab);
  const focusSize = useStore((s) => s.focusSize);
  const setSetting = useStore((s) => s.setSetting);
  const dock = useRef<HTMLElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const [mode, setMode] = useStripMode();
  const spot = shellSpot(mode, false);
  const narrow = useMedia(NARROW);
  const strip = terms.filter((t) => t.place === "strip");
  // the cards' pages, chats and popups sitting as tabs here (FR-030)
  const allSectionTabs = useStore((s) => s.settings.sectionTabs);
  const stripPage = useStore((s) => s.stripPage);
  const showStripPage = useStore((s) => s.showStripPage);
  const repos = useStore((s) => s.repos);
  const allItemTabs = useStore((s) => s.settings.itemTabs);
  const pages: PageTab[] = [...sectionTabsAt(allSectionTabs, "strip"), ...itemTabsAt(allItemTabs, "strip")];
  // with no shell showing (none left, a reload, or the one showing moved to
  // its card from another device), the last section shows, else the last shell
  const current =
    stripPage && pages.some((t) => t.id === stripPage)
      ? stripPage
      : strip.some((t) => t.id === activeTerm)
        ? activeTerm
        : (pages[pages.length - 1]?.id ?? strip[strip.length - 1]?.id ?? activeTerm);
  // The strip splits as the sessions view does, from the same groups, so a
  // tab dragged in from a card lands on the edge it was dropped on (FR-031).
  // Set to one tab at a time, it shows no groups and a tab dropped in lands
  // as a tab of its own; the sessions view still splits them.
  const splitsOn = useStore((s) => s.settings.stripSplits);
  const { groups: saved, write: writeSplits } = useSplits("strip");
  const groups = splitsOn ? saved : NO_GROUPS;
  const { row, panes } = rowOf<TermTab | PageTab>([...strip, ...pages], groups);
  const termRow = row.filter((t): t is TermTab => !isPageTab(t));
  const pageRow = row.filter(isPageTab);
  const head = headOf(row, groups, current);
  const group = current ? groupOf(groups, current) : undefined;
  const [draft, setDraft] = useState<PaneTree | null>(null);
  const [menu, setMenu] = useState<{ id: string; at: DOMRect } | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  // a phone shows the focused pane alone
  const tree = narrow || !group ? null : draft && hasPane(draft, current ?? "") ? draft : group;
  const boxes = tree ? boxesOf(tree) : null;
  const targets: Record<string, Box> = boxes ?? (current ? { [current]: { x: 0, y: 0, w: 1, h: 1 } } : {});
  // on a phone an open panel is above the strip and needs the room itself
  const under = useStore((s) => narrow && s.panels.length > 0);
  const talks = !under && showsRun(pages, tree ? paneIds(tree) : [current]);
  const tall = talks ? Math.max(termHeight, CHAT_ROOM) : termHeight;
  const show = (id: string) => (isPageTabId(id) ? showStripPage(id) : showTerm(id));
  // a split tab in the row stays on the pane focused in it
  const showRowTab = (id: string) => {
    const g = groupOf(groups, id);
    show(g && current && hasPane(g, current) ? current : id);
  };
  const besideNew = (id: string, before: ReadonlySet<string>, edge: Edge) => {
    const made = openedSince(before);
    if (made && made !== id) writeSplits((g) => splitIn(g, id, made, edge));
  };
  // a new strip shell at the same repo, beside `id`; a popup has none
  const splitFrom = (id: string, edge: Edge) => {
    const tab = strip.find((t) => t.id === id) ?? pages.find((t) => t.id === id);
    if (!tab?.repoId) return;
    const before = termIds();
    openTerm(tab.repoId, "strip");
    besideNew(id, before, edge);
  };
  const closePane = (id: string) => {
    const g = groupOf(groups, id);
    const next = g && id === current ? neighbourOf(g, id) : null;
    if (next) show(next);
    writeSplits((gs) => leaveGroup(gs, id));
    if (isPageTabId(id)) untab(id);
    else closeTerm(id);
  };
  const { drag, grab, preview } = usePaneDrag(
    body,
    targets,
    (id, target, edge) => {
      writeSplits((g) => splitIn(g, target, id, edge));
      show(id);
    },
    { accepts: (id) => takes(id, STRIP), drop: (id, target, edge) => void (splitsOn ? moveTo(id, STRIP, target, edge) : moveTo(id, STRIP)) },
    !splitsOn,
  );
  // The split keys, read on the way down before xterm sees them (Ctrl+Shift+D
  // would reach the shell as Ctrl+D and end it), and only while the focus
  // is in the strip. One tab at a time, they still take the key and do nothing.
  const keys = useRef({ current, splitFrom, splitsOn });
  keys.current = { current, splitFrom, splitsOn };
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      const edge = splitKey(e);
      if (!edge || document.querySelector(OVER_PAGE)) return;
      const at = document.activeElement;
      const { current: id, splitFrom: split, splitsOn: on } = keys.current;
      if (!id || !(at instanceof Node) || !dock.current?.contains(at)) return;
      e.preventDefault();
      e.stopPropagation();
      if (on) split(id, edge);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  useLeaveOnEscape(mode, setMode);

  if (strip.length === 0 && pages.length === 0) return null;
  const leave = () => {
    setMode("normal");
    refocus(dock.current);
  };
  const menuTab = menu ? (strip.find((t) => t.id === menu.id) ?? pages.find((t) => t.id === menu.id)) : undefined;
  const card = menuTab?.repoId ? { place: "panel" as const, repoId: menuTab.repoId } : null;
  return (
    <ShellSpotHere.Provider value={spot}>
      {mode === "focus" && <FocusBackdrop onLeave={leave} />}
      <section
        ref={dock}
        className={`termdock${mode === "normal" ? "" : ` ${mode}`}${drag ? " ss-dragging" : ""}`}
        aria-label="Shells"
        style={{ "--term-h": `${tall}px`, ...focusVars(focusSize) } as CSSProperties}
      >
        {mode === "normal" && (
          <TermGrip
            box={dock}
            cssVar="--term-h"
            label="Terminal strip height"
            height={tall}
            setHeight={setTermHeight}
            bounds={talks ? { ...TERM, min: CHAT_ROOM } : TERM}
          />
        )}
        <TermTabs
          terms={termRow}
          pages={pageRow}
          pageLabel={(t) => pageTabLabel(t, isItemTab(t) ? undefined : (repos.find((r) => r.id === t.repoId)?.name ?? idText(t.repoId)))}
          active={head}
          onShow={showRowTab}
          panes={panes}
          focus={strip.find((t) => t.id === current) ?? null}
          onGrab={narrow ? undefined : grab}
          onMenu={(id, at, rename) => (rename ? setRenaming(id) : setMenu({ id, at }))}
          renaming={renaming}
          onRenamed={(id, label) => {
            setRenaming(null);
            if (label !== null) renameTerm(id, label);
          }}
          caption="shells"
          end={
            <>
              <ModeButtons mode={mode} setMode={setMode} what="window" />
              <ShellGear
                label="the shells strip"
                what="window"
                mode={mode}
                setMode={setMode}
                showing={strip.find((t) => t.id === activeTerm) ?? null}
                box={dock}
                tabs={[
                  {
                    type: "item",
                    label: "split, as the sessions view",
                    title: "A split tab shows its panes here, and a tab dragged in lands on the edge it is dropped on",
                    on: splitsOn,
                    run: () => setSetting("stripSplits", true),
                  },
                  {
                    type: "item",
                    label: "one at a time",
                    title: "One tab shows at a time and a tab dragged in lands as a tab of its own; the sessions view still splits them",
                    on: !splitsOn,
                    run: () => setSetting("stripSplits", false),
                  },
                ]}
              />
            </>
          }
        />
        {mode === "focus" && <FrontOthers set="strip" />}
        <div className="term-body" ref={body}>
          {/* each shell stays a keyed child here, split or not, since a
              moved xterm would remount and rejoin its shell */}
          {strip.map((t) => {
            const part = boxes?.[t.id];
            const inView = boxes ? part !== undefined : t.id === current;
            const on = t.id === current;
            return (
              <div
                key={viewKey(t)}
                className={`ss-pane${on ? " on" : ""}${part ? " split" : ""}`}
                hidden={!inView}
                style={part ? boxStyle(part) : undefined}
                onPointerDownCapture={() => {
                  if (inView && !on) showTerm(t.id);
                }}
              >
                {part && (
                  <PaneHead
                    tab={t}
                    label={t.label ?? t.name}
                    focused={on}
                    grouped
                    onGrab={(e) => grab(t.id, e)}
                    onSplit={() => splitFrom(t.id, "right")}
                    onClose={() => closePane(t.id)}
                    onMenu={(at) => setMenu({ id: t.id, at })}
                    onHandedOff={(before) => besideNew(t.id, before, "right")}
                  />
                )}
                <div className="ss-pane-body">
                  <TermView tab={t} active={inView} quiet={!on} />
                </div>
              </div>
            );
          })}
          {pages.map((t) => {
            const part = boxes?.[t.id];
            const inView = boxes ? part !== undefined : t.id === current;
            const on = t.id === current;
            return (
              <div
                key={t.id}
                className={`ss-pane sec-pane${on ? " on" : ""}${part ? " split" : ""}`}
                hidden={!inView}
                style={part ? boxStyle(part) : undefined}
                onPointerDownCapture={() => {
                  if (inView && !on) showStripPage(t.id);
                }}
              >
                {part && (
                  <SectionPaneHead
                    label={pageTabLabel(t, isItemTab(t) ? undefined : (repos.find((r) => r.id === t.repoId)?.name ?? idText(t.repoId)))}
                    item={isItemTab(t)}
                    grouped
                    canSplit={t.repoId !== undefined}
                    onGrab={(e) => grab(t.id, e)}
                    onSplit={() => splitFrom(t.id, "right")}
                    onClose={() => closePane(t.id)}
                    onMenu={(at) => setMenu({ id: t.id, at })}
                  />
                )}
                <div className="ss-pane-body sec-pane-body">
                  <PageTabView tab={t} />
                </div>
              </div>
            );
          })}
          {tree && group && (
            <Seams
              tree={tree}
              body={() => body.current}
              onDraft={setDraft}
              onCommit={(path, at) => {
                const id = paneIds(group)[0];
                if (id) writeSplits((gs) => gs.map((g) => (hasPane(g, id) ? setAt(g, path, at) : g)));
              }}
            />
          )}
          {preview}
        </div>
        {mode === "focus" && <FocusGrips box={dock} />}
        {menu && (
          <TabMenu
            id={menu.id}
            at={menu.at}
            tabs={strip}
            inRow={row.some((t) => t.id === menu.id)}
            grouped={groupOf(groups, menu.id) !== undefined}
            onClose={() => setMenu(null)}
            onRename={setRenaming}
            onSplit={(id, edge) => {
              show(id);
              splitFrom(id, edge);
            }}
            onLeave={(id) => writeSplits((gs) => leaveGroup(gs, id))}
            pages={pages}
            onUntab={closePane}
            moveOut={card && takes(menu.id, card) ? { label: "to its card's shells", run: (id) => void moveTo(id, card) } : undefined}
          />
        )}
      </section>
    </ShellSpotHere.Provider>
  );
}

/**
 * The shells living in one repo's panel: the panel's footer, tabs when there
 * are two or more, the newest showing, sized by a grip along its top edge
 * since the panel's bottom is where it sits. Nothing renders while the repo
 * has none there, but in a guided panel whose agent opens as a chat (FR-091),
 * which has no shell to start in: the foot offers the chat.
 */
export function PanelShells({ repo, guided = false }: { repo: Repo; guided?: boolean }) {
  const terms = useStore((s) => s.terms);
  const openTerm = useStore((s) => s.openTerm);
  // the bench holds the shells open without touching the fold
  const closed = useSectionClosed(repo.id, "shell");
  const toggleSection = useStore((s) => s.toggleSection);
  const panelTermHeight = useStore((s) => panelTermHeightFor(s, repo.id));
  const setPanelTermHeight = useStore((s) => s.setPanelTermHeight);
  const box = useRef<HTMLElement>(null);
  const { mode: chosenMode, placed: chosenPlace, setMode, bench } = usePanelShellMode(repo.id);
  const frontPick = useStore((s) => (s.front?.kind === "project" && s.front.repoId === repo.id ? s.front.pick : null));
  const mine = terms.filter((t) => t.place === "panel" && t.repoId === repo.id);
  // the card's sections and its runs sitting as tabs here (FR-030), after
  // the shells
  const allSectionTabs = useStore((s) => s.settings.sectionTabs);
  const allItemTabs = useStore((s) => s.settings.itemTabs);
  const pages = useMemo<PageTab[]>(
    () => [...sectionTabsAt(allSectionTabs, "panel", repo.id), ...itemTabsAt(allItemTabs, "panel", repo.id)],
    [allSectionTabs, allItemTabs, repo.id],
  );
  const tabSection = useStore((s) => s.tabSection);
  const untab = useStore((s) => s.untab);
  const order = useStore((s) => s.settings.sectionOrder);
  const hiddenSections = useStore((s) => s.settings.sectionsHidden);
  const closeTerm = useStore((s) => s.closeTerm);
  const renameTerm = useStore((s) => s.renameTerm);
  const narrow = useMedia(NARROW);
  const [chosen, setChosen] = useState<string | null>(null);
  // the newest shell shows until another tab is picked, and so does a
  // section just made a tab
  const latest = mine[mine.length - 1]?.id ?? pages[pages.length - 1]?.id ?? null;
  const [seenLatest, setSeenLatest] = useState(latest);
  if (latest !== seenLatest) {
    setSeenLatest(latest);
    setChosen(latest);
  }
  const newestPage = pages[pages.length - 1]?.id ?? null;
  const [seenPage, setSeenPage] = useState(newestPage);
  if (newestPage !== seenPage) {
    setSeenPage(newestPage);
    if (newestPage) setChosen(newestPage);
  }
  // a chat's tab put here or asked for shows (FR-091), each time it is
  const asked = useStore((s) => (s.panelPage?.repoId === repo.id ? s.panelPage : null));
  const [seenAsked, setSeenAsked] = useState<typeof asked>(null);
  if (asked !== seenAsked) {
    setSeenAsked(asked);
    if (asked && pages.some((t) => t.id === asked.id)) setChosen(asked.id);
  }
  // a shell brought here from another set's list shows, once
  const [seenPick, setSeenPick] = useState(frontPick);
  if (frontPick !== seenPick) {
    setSeenPick(frontPick);
    if (mine.some((t) => t.id === frontPick)) setChosen(frontPick);
  }
  const active = mine.some((t) => t.id === chosen) || pages.some((t) => t.id === chosen) ? chosen : latest;
  // Split shells (FR-026), as the sessions view has them: the row shows a
  // group as one tab, and the panes of the one showing share the body. A
  // section tab is a pane like a shell.
  const { groups, write: writeSplits } = useSplits("panel");
  const { row, panes } = rowOf<TermTab | PageTab>([...mine, ...pages], groups);
  const termRow = row.filter((t): t is TermTab => !isPageTab(t));
  const pageRow = row.filter(isPageTab);
  const head = headOf(row, groups, active);
  const [draft, setDraft] = useState<PaneTree | null>(null);
  const [menu, setMenu] = useState<{ id: string; at: DOMRect } | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  const lastIn = useRef(new Map<string, string>());
  const body = useRef<HTMLDivElement>(null);
  const group = active ? groupOf(groups, active) : undefined;
  if (group && active) for (const id of paneIds(group)) lastIn.current.set(id, active);
  // a phone shows the focused pane alone
  const tree = narrow || !group ? null : draft && hasPane(draft, active ?? "") ? draft : group;
  const boxes = tree ? boxesOf(tree) : null;
  const targets: Record<string, Box> = boxes ?? (active ? { [active]: { x: 0, y: 0, w: 1, h: 1 } } : {});
  const talks = showsRun(pages, tree ? paneIds(tree) : [active]);
  const tall = talks ? Math.max(panelTermHeight, CHAT_ROOM) : panelTermHeight;
  // a tab in the row: a split one goes back to the pane last focused in it
  const showRowTab = (id: string) => {
    const g = groupOf(groups, id);
    if (!g || (active && hasPane(g, active))) return setChosen(g && active ? active : id);
    const last = lastIn.current.get(id);
    setChosen(last && hasPane(g, last) ? last : id);
  };
  const besideNew = (id: string, before: ReadonlySet<string>, edge: Edge) => {
    const made = openedSince(before);
    if (made && made !== id) writeSplits((g) => splitIn(g, id, made, edge));
  };
  // a new shell at the repo, beside `id`; openTerm adds it at the end, so
  // it is the newest and shows focused
  const splitFrom = (id: string, edge: Edge) => {
    const before = termIds();
    openTerm(repo.id, "panel");
    besideNew(id, before, edge);
  };
  const closePane = (id: string) => {
    const g = groupOf(groups, id);
    const next = g && id === active ? neighbourOf(g, id) : null;
    if (next) setChosen(next);
    writeSplits((gs) => leaveGroup(gs, id));
    if (isPageTabId(id)) untab(id);
    else closeTerm(id);
  };
  // a tab from the strip or another card lands here when it is this repo's
  const here = { place: "panel" as const, repoId: repo.id };
  const { drag, grab, preview } = usePaneDrag(
    body,
    targets,
    (id, target, edge) => {
      writeSplits((g) => splitIn(g, target, id, edge));
      setChosen(id);
    },
    {
      accepts: (id) => takes(id, here),
      drop: (id, target, edge) => {
        void moveTo(id, here, target, edge).then((now) => {
          if (now) setChosen(now);
        });
      },
    },
  );
  // The split keys, read on the way down before xterm sees them, and only
  // while the focus is in these shells: every open panel has a listener.
  const keys = useRef({ active, splitFrom });
  keys.current = { active, splitFrom };
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      const edge = splitKey(e);
      if (!edge || document.querySelector(OVER_PAGE)) return;
      const at = document.activeElement;
      const { active: id, splitFrom: split } = keys.current;
      if (!id || !(at instanceof Node) || !box.current?.contains(at)) return;
      e.preventDefault();
      e.stopPropagation();
      split(id, edge);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  // folded, the shells are neither maximized nor in front; in the bench
  // their box lays out in place, as one of its panes
  const mode: SurfaceMode = closed ? "normal" : chosenPlace;
  // a pane of the bench is about the size of the shells in place, so it
  // takes their text size, not the one for a box filling the window
  const spot = shellSpot(mode, dockless());
  useLeaveOnEscape(mode, setMode);

  if (mine.length === 0 && pages.length === 0)
    return bench ? (
      <section className="panel-shells bench-empty" aria-label={`Shells at ${repo.name}`}>
        <p className="panel-clean">
          No shell here yet.{" "}
          <button type="button" className="mini" onClick={() => openTerm(repo.id, "panel")}>
            open a shell
          </button>
        </p>
      </section>
    ) : guided ? (
      <PanelChat repo={repo} />
    ) : null;
  return (
    <ShellSpotHere.Provider value={spot}>
      <section
        ref={box}
        className={`panel-shells${mode === "normal" ? "" : ` ${mode}`}${drag ? " ss-dragging" : ""}`}
        aria-label={`Shells at ${repo.name}`}
        style={{ "--panel-term-h": `${tall}px` } as CSSProperties}
      >
        {mode === "normal" && !closed && !bench && (
          <TermGrip
            box={box}
            cssVar="--panel-term-h"
            label={`Shell height at ${repo.name}`}
            height={tall}
            setHeight={(px) => setPanelTermHeight(repo.id, px)}
            bounds={talks ? { ...PANEL_TERM, min: CHAT_ROOM } : PANEL_TERM}
            fit={() => shellRoom(box.current)}
          />
        )}
        <button
          type="button"
          className={`panel-label fold${closed ? "" : " open"}`}
          aria-expanded={!closed}
          disabled={bench}
          onClick={() => toggleSection(repo.id, "shell")}
        >
          shell <span>{mine.length}</span>
        </button>
        {/* Kept mounted while folded (display:none via `hidden`) so the shells
          keep running: unmounting a TermView hangs up its pty. */}
        <div className="panel-shells-body" hidden={closed}>
          <TermTabs
            terms={termRow}
            pages={pageRow}
            active={head}
            onShow={showRowTab}
            panes={panes}
            focus={mine.find((t) => t.id === active) ?? null}
            onGrab={narrow ? undefined : grab}
            onMenu={(id, at, rename) => (rename ? setRenaming(id) : setMenu({ id, at }))}
            renaming={renaming}
            onRenamed={(id, label) => {
              setRenaming(null);
              if (label !== null) renameTerm(id, label);
            }}
            caption=""
            newAt={repo.id}
            end={
              <>
                <ModeButtons mode={closed ? "normal" : chosenMode} setMode={setMode} what="panel" bench={bench} />
                <ShellGear
                  label={`shells at ${repo.name}`}
                  what="panel"
                  mode={closed ? "normal" : chosenMode}
                  setMode={setMode}
                  showing={mine.find((t) => t.id === active) ?? null}
                  box={box}
                  bench={bench}
                />
              </>
            }
          />
          <div className="term-body" ref={body}>
            {/* each shell stays a keyed child here, split or not, since a
                moved xterm would remount and rejoin its shell */}
            {mine.map((t) => {
              const part = boxes?.[t.id];
              const inView = boxes ? part !== undefined : t.id === active;
              const on = t.id === active;
              return (
                <div
                  key={viewKey(t)}
                  className={`ss-pane${on ? " on" : ""}${part ? " split" : ""}`}
                  hidden={!inView}
                  style={part ? boxStyle(part) : undefined}
                  onPointerDownCapture={() => {
                    if (inView && !on) setChosen(t.id);
                  }}
                >
                  {inView && (
                    <PaneHead
                      tab={t}
                      label={t.label ?? t.name}
                      focused={on}
                      grouped={part !== undefined}
                      onGrab={(e) => grab(t.id, e)}
                      onSplit={() => splitFrom(t.id, "right")}
                      onClose={() => closePane(t.id)}
                      onMenu={(at) => setMenu({ id: t.id, at })}
                      onHandedOff={(before) => besideNew(t.id, before, "right")}
                    />
                  )}
                  <div className="ss-pane-body">
                    <TermView tab={t} active={inView && !closed} quiet={!on} />
                  </div>
                </div>
              );
            })}
            {pages.map((t) => {
              const part = boxes?.[t.id];
              const inView = boxes ? part !== undefined : t.id === active;
              const on = t.id === active;
              return (
                <div
                  key={t.id}
                  className={`ss-pane sec-pane${on ? " on" : ""}${part ? " split" : ""}`}
                  hidden={!inView}
                  style={part ? boxStyle(part) : undefined}
                  onPointerDownCapture={() => {
                    if (inView && !on) setChosen(t.id);
                  }}
                >
                  {inView && (
                    <SectionPaneHead
                      label={pageTabLabel(t)}
                      item={isItemTab(t)}
                      grouped={part !== undefined}
                      canSplit
                      onGrab={(e) => grab(t.id, e)}
                      onSplit={() => splitFrom(t.id, "right")}
                      onClose={() => closePane(t.id)}
                      onMenu={(at) => setMenu({ id: t.id, at })}
                    />
                  )}
                  <div className="ss-pane-body sec-pane-body">
                    <PageTabView tab={t} />
                  </div>
                </div>
              );
            })}
            {tree && group && (
              <Seams
                tree={tree}
                body={() => body.current}
                onDraft={setDraft}
                onCommit={(path, at) => {
                  const id = paneIds(group)[0];
                  if (id) writeSplits((gs) => gs.map((g) => (hasPane(g, id) ? setAt(g, path, at) : g)));
                }}
              />
            )}
            {preview}
          </div>
        </div>
        {mode === "focus" && <FocusGrips box={box} />}
        {menu && (
          <TabMenu
            id={menu.id}
            at={menu.at}
            tabs={mine}
            inRow={row.some((t) => t.id === menu.id)}
            grouped={groupOf(groups, menu.id) !== undefined}
            onClose={() => setMenu(null)}
            onRename={setRenaming}
            onSplit={(id, edge) => {
              setChosen(id);
              splitFrom(id, edge);
            }}
            onLeave={(id) => writeSplits((gs) => leaveGroup(gs, id))}
            pages={pages}
            onUntab={closePane}
            sectionsFor={() => tabbableKeys(allSectionTabs, repo, order, hiddenSections)}
            onAddSection={(id, k, edge) => {
              tabSection(id, k, "panel");
              // the tab is in the store now, so the groups read fresh keep
              // it; the newest page shows, so the group does
              if (edge) writeSplits((gs) => splitIn(gs, menu.id, sectionTabId("panel", k, id), edge));
            }}
            moveOut={takes(menu.id, STRIP) ? { label: "to the shells strip", run: (id) => void moveTo(id, STRIP) } : undefined}
          />
        )}
      </section>
    </ShellSpotHere.Provider>
  );
}

/** A guided panel's foot where agents open as chats (FR-091): the chat
 *  going on the repo, or a new one. */
function PanelChat({ repo }: { repo: Repo }) {
  const chats = useStore((s) => agentsInChat(s, repo));
  const agent = useStore((s) => agentFor(s, repo, "chat").harness);
  const here = useStore((s) => harnessesOf(connOf(s, backendOf(repo.id)).backend).includes(agent));
  const going = useStore((s) => chatToShow(runsFor(s, repo.id))?.id);
  const showRun = useStore((s) => s.showRun);
  const openAgent = useStore((s) => s.openAgent);
  const [busy, setBusy] = useState(false);
  // a viewer asks no agent (FR-074)
  const reads = useLacks(repo.id, "operate");
  if (!chats || reads) return null;
  const name = AGENT_NAME[agent];
  const start = () => {
    setBusy(true);
    openAgent(repo.id)
      .catch((err: unknown) => void say(String(err instanceof Error ? err.message : err), true))
      .finally(() => setBusy(false));
  };
  return (
    <section className="panel-shells panel-chat" aria-label={`The agent at ${repo.name}`}>
      {going ? (
        <button type="button" className="guided-btn" onClick={() => showRun(going)}>
          Back to the chat
        </button>
      ) : (
        <button type="button" className="guided-btn primary" disabled={busy || !here} title={here ? `A chat at this repo with ${name}` : `${name} is not installed on ${backendOf(repo.id)}`} onClick={start}>
          {busy ? "Starting…" : `Chat with ${name}`}
        </button>
      )}
    </section>
  );
}

/** no split groups, for the strip showing one tab at a time */
const NO_GROUPS: PaneTree[] = [];

/** the strip, as a place a card's tab moves to */
const STRIP = { place: "strip" as const };

/** The tab a shell window shows for its repo: the shell the url names, else
 *  a new one on the repo's own backend. None for a forge repo. */
function shellTab(repo: Repo | undefined): TermTab | null {
  if (!repo || repo.forge) return null;
  const route = parseRoute(window.location.search);
  return {
    id: route.term ?? qual(backendOf(repo.id), termId()),
    repoId: repo.id,
    name: repo.name,
    path: repo.path,
    place: "strip",
    ...(route.task ? { task: route.task } : {}),
  };
}

/** One shell, edge to edge: what a "new tab" or "new window" shell shows. */
export function ShellSolo({ id }: { id: string }) {
  const root = useStore((s) => s.root);
  const repo = useStore((s) => s.repos.find((r) => r.id === id));
  const name = repo?.name;
  const waiting = useWaitingFor(id, repo !== undefined);
  // The shell's name goes into the url, so a reload of this window comes
  // back to the same shell rather than opening another. Another machine's
  // repo may arrive after the page has loaded, so the tab is made when the
  // repo is first there, and never again.
  const [tab, setTab] = useState<TermTab | null>(() => shellTab(repo));
  useEffect(() => {
    if (!tab && repo) setTab(shellTab(repo));
  }, [tab, repo]);
  const [exited, setExited] = useState(false);
  const zoom = useShellZoom("window");
  const body = useRef<HTMLDivElement>(null);
  // The repo's sections sitting as tabs beside the shell (FR-030), split
  // with it as the card's shells are. The shell is the window's own, not
  // one of the store's, so the split groups are told its id.
  const allSectionTabs = useStore((s) => s.settings.sectionTabs);
  const order = useStore((s) => s.settings.sectionOrder);
  const hiddenSections = useStore((s) => s.settings.sectionsHidden);
  const tabSection = useStore((s) => s.tabSection);
  const untab = useStore((s) => s.untab);
  const sections = useMemo(() => sectionTabsAt(allSectionTabs, "window", id), [allSectionTabs, id]);
  const shellIds = useMemo(() => (tab ? [tab.id] : []), [tab]);
  const { groups, write: writeSplits } = useSplits("window", shellIds);
  const narrow = useMedia(NARROW);
  const [chosen, setChosen] = useState<string | null>(null);
  const newest = sections[sections.length - 1]?.id ?? null;
  const [seenNewest, setSeenNewest] = useState(newest);
  if (newest !== seenNewest) {
    setSeenNewest(newest);
    if (newest) setChosen(newest);
  }
  const ids = [...shellIds, ...sections.map((t) => t.id)];
  const active = chosen && ids.includes(chosen) ? chosen : (ids[0] ?? null);
  const { row, panes } = rowOf(
    ids.map((x) => ({ id: x })),
    groups,
  );
  const sectionRow = sections.filter((t) => row.some((r) => r.id === t.id));
  const head = headOf(row, groups, active);
  const group = active ? groupOf(groups, active) : undefined;
  const [draft, setDraft] = useState<PaneTree | null>(null);
  const [menu, setMenu] = useState<{ id: string; at: DOMRect } | null>(null);
  const tree = narrow || !group ? null : draft && hasPane(draft, active ?? "") ? draft : group;
  const boxes = tree ? boxesOf(tree) : null;
  const targets: Record<string, Box> = boxes ?? (active ? { [active]: { x: 0, y: 0, w: 1, h: 1 } } : {});
  const { drag, grab, preview } = usePaneDrag(body, targets, (moved, target, edge) => {
    writeSplits((g) => splitIn(g, target, moved, edge));
    setChosen(moved);
  });
  // a tab in the row: a split one stays on the pane focused in it
  const showRowTab = (x: string) => {
    const g = groupOf(groups, x);
    setChosen(g && active && hasPane(g, active) ? active : x);
  };
  // the window has one shell, so a section's split puts it beside
  const shellBeside = (x: string, edge: Edge) => {
    if (tab) writeSplits((g) => splitIn(g, x, tab.id, edge));
  };
  const closeSection = (x: string) => {
    writeSplits((gs) => leaveGroup(gs, x));
    untab(x);
    if (active === x) setChosen(tab?.id ?? null);
  };
  const addable = repo ? tabbableKeys(allSectionTabs, repo, order, hiddenSections) : [];
  const shellBox = tab ? boxes?.[tab.id] : undefined;

  useEffect(() => {
    if (tab) nameShellHere(tab.id);
  }, [tab]);

  useEffect(() => {
    setTitleBase(name ? `${name} · shell · canopy` : "canopy");
    return () => {
      setTitleBase("canopy");
    };
  }, [name]);

  return (
    <div className="shell-solo">
      <header className="topbar">
        <Wordmark />
        <span className="root-path" title={root}>
          {root}
        </span>
        <span className="solo-id">
          <IdLabel id={id} />
        </span>
        {exited && <span className="shell-exited">exited</span>}
        <span className="spacer" />
        {tab && (
          <Gear
            label={`the shell at ${name ?? idText(id)}`}
            groups={[
              { label: `shells · ${SPOT_WORD.window}`, entries: [zoom] },
              ...(addable.length > 0
                ? [
                    {
                      label: "a section as a tab",
                      entries: addable.map((k): GearEntry => {
                        // the tab is in the store once added, so the groups
                        // read fresh keep it beside the shell
                        const split = (edge: Edge) => {
                          tabSection(id, k, "window");
                          writeSplits((g) => splitIn(g, tab.id, sectionTabId("window", k, id), edge));
                        };
                        return {
                          type: "item",
                          label: SECTION_WORD[k],
                          title: `Moves ${SECTION_WORD[k]} out of the card into a tab beside this shell`,
                          run: () => tabSection(id, k, "window"),
                          also: [
                            { label: "→", aria: `${SECTION_WORD[k]} split right`, title: `Split right: ${SECTION_WORD[k]} beside this shell, on its right`, run: () => split("right") },
                            { label: "↓", aria: `${SECTION_WORD[k]} split down`, title: `Split down: ${SECTION_WORD[k]} beside this shell, below`, run: () => split("bottom") },
                          ],
                        };
                      }),
                    },
                  ]
                : []),
              {
                label: "share",
                entries: shareEntries({
                  el: () => body.current,
                  label: `shell ${name ?? idText(id)}`,
                  copy: () => shellCopy(tab.id),
                  paste: (text) => LIVE.get(tab.id)?.paste(text),
                }),
              },
            ]}
          />
        )}
        <a className="mini" href={groveUrl()} target="_blank">
          whole grove ↗
        </a>
      </header>
      {tab && sections.length > 0 && (
        <TermTabs
          terms={[]}
          pages={sectionRow}
          active={head}
          onShow={showRowTab}
          panes={panes}
          focus={null}
          onGrab={narrow ? undefined : grab}
          onMenu={(x, at) => setMenu({ id: x, at })}
          caption=""
          lead={
            row.some((r) => r.id === tab.id) && (
              <div
                role="tab"
                tabIndex={head === tab.id ? 0 : -1}
                aria-selected={head === tab.id}
                className={`term-tab${head === tab.id ? " on" : ""}${exited ? " exited" : ""}`}
                title={tab.path}
                onClick={() => showRowTab(tab.id)}
                onPointerDown={narrow ? undefined : (e) => grab(tab.id, e)}
              >
                <span className={`dot ${exited ? "faint" : "moss"}`} aria-hidden="true" />
                <span className="term-tab-name">{name ?? idText(id)}</span>
                {(panes[tab.id] ?? 0) > 1 && (
                  <span className="term-tab-panes" title={`split into ${panes[tab.id]} panes`}>
                    {panes[tab.id]}
                  </span>
                )}
              </div>
            )
          }
        />
      )}
      {tab ? (
        <div className={`term-body${drag ? " ss-dragging" : ""}`} ref={body}>
          <ShellSpotHere.Provider value="window">
            {/* one shape with or without section tabs, so the first tab
                never remounts the shell */}
            <div
              className={`ss-pane${tab.id === active ? " on" : ""}${shellBox ? " split" : ""}`}
              hidden={boxes ? shellBox === undefined : tab.id !== active}
              style={shellBox ? boxStyle(shellBox) : undefined}
              onPointerDownCapture={() => setChosen(tab.id)}
            >
              <div className="ss-pane-body">
                <TermView tab={tab} active onExit={() => setExited(true)} />
              </div>
            </div>
            {sections.map((t) => {
              const part = boxes?.[t.id];
              const inView = boxes ? part !== undefined : t.id === active;
              return (
                <div
                  key={t.id}
                  className={`ss-pane sec-pane${t.id === active ? " on" : ""}${part ? " split" : ""}`}
                  hidden={!inView}
                  style={part ? boxStyle(part) : undefined}
                  onPointerDownCapture={() => setChosen(t.id)}
                >
                  {inView && (
                    <SectionPaneHead
                      label={sectionTabLabel(t)}
                      grouped={part !== undefined}
                      canSplit={!(group && hasPane(group, tab.id))}
                      onGrab={(e) => grab(t.id, e)}
                      onSplit={() => shellBeside(t.id, "right")}
                      onClose={() => closeSection(t.id)}
                      onMenu={(at) => setMenu({ id: t.id, at })}
                    />
                  )}
                  <div className="ss-pane-body sec-pane-body">
                    <SectionTabView tab={t} />
                  </div>
                </div>
              );
            })}
            {tree && group && (
              <Seams
                tree={tree}
                body={() => body.current}
                onDraft={setDraft}
                onCommit={(path, at) => {
                  const first = paneIds(group)[0];
                  if (first) writeSplits((gs) => gs.map((g) => (hasPane(g, first) ? setAt(g, path, at) : g)));
                }}
              />
            )}
            {preview}
          </ShellSpotHere.Provider>
        </div>
      ) : waiting ? (
        <WaitingFor name={waiting} />
      ) : repo && !repo.forge ? null : (
        <p className="empty">
          No repo called {idText(id)} under {root}, or none with a folder to open a shell in.{" "}
          <a href={groveUrl()}>Open the whole grove</a> instead.
        </p>
      )}
      {menu && (
        <TabMenu
          id={menu.id}
          at={menu.at}
          tabs={[]}
          inRow={false}
          grouped={groupOf(groups, menu.id) !== undefined}
          onClose={() => setMenu(null)}
          onRename={() => {}}
          onSplit={shellBeside}
          onLeave={(x) => writeSplits((gs) => leaveGroup(gs, x))}
          pages={sections}
          onUntab={closeSection}
        />
      )}
    </div>
  );
}
