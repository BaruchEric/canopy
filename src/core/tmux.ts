/**
 * canopy's tmux server: the thing that lets a shell outlive the canopy
 * process. Every shell is a session named for its id on a socket under the
 * config dir, started with `lib/tmux.conf` (no status bar, no prefix), and
 * every browser socket on it is a tmux client of its own on a pty, so tmux
 * hands each one the screen and the terminal modes as it would any
 * terminal, and asks it what it is while it is there to answer. When
 * canopy stops, the clients go and the sessions stay; when it starts, it
 * lists them, and the next socket attaches. The session carries the repo,
 * place and path in user options, so the list is enough to rebuild what
 * the browser reads. What scrolled off before a client came is read back
 * out of tmux's history and sent ahead of the attach (`primeText`).
 *
 * The argv builders, the list parser and `primeText` are pure and tested;
 * the rest is Bun-only.
 */
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { exec } from "./exec";
import { parseLocator, shellQuote } from "./host";
import { choiceOnScreen } from "./steer";
import { configDir } from "./store";
import { isTermId, shellArgs, spawnOnPty, termPlace, type TermHooks, type TermSession, type TermSize } from "./term";
import type { ShellPlace } from "./types";

/** what a session knows about the shell it holds */
export interface TmuxMeta {
  id: string;
  repoId: string;
  /** the repo's locator, where the shell landed */
  path: string;
  place: ShellPlace;
  /** the tailchan handle the shell runs under (`TAILCHAN_AS`), when it has one */
  handle?: string;
  /** the name a tab gave the shell by hand (`@canopy_label`) */
  label?: string;
  /** more of the session's environment: the `CANOPY_*` a shell's agent
   *  reads to say where it runs */
  env?: Record<string, string>;
}

const PREFIX = "canopy-";

/** the session for a shell: its id is tmux-name-safe (hex, no dots or colons) */
export const sessionName = (id: string): string => `${PREFIX}${id}`;

/** the shell a session name is for, or null for one canopy did not make */
export function sessionId(name: string): string | null {
  if (!name.startsWith(PREFIX)) return null;
  const id = name.slice(PREFIX.length);
  return isTermId(id) ? id : null;
}

/** the front of every tmux argv: the binary, `-u` to force UTF-8 (a
 *  launchd job runs in the C locale, where tmux turns the tab in
 *  `LIST_FORMAT` into `_` and `parseSessions` reads nothing), canopy's
 *  socket and its config */
export const tmuxArgv = (bin: string, socket: string, conf: string): string[] => [bin, "-u", "-S", socket, "-f", conf];

/**
 * Leaves a session's mouse to the browser terminal. tmux 3.8 turns `mouse`
 * on where every tmux before it left it off, and a tmux that has the mouse
 * takes the drag, the wheel and the right button for its own selection,
 * copy mode and menu: xterm then selects nothing, so the shell's copy
 * (its key, and the row in the screen's menu, FR-086) has nothing to take.
 * Set on each session, since `lib/tmux.conf` is read once when the tmux
 * server starts and a server outlives many canopy versions.
 */
export const mouseOffArgs = (name: string): string[] => [";", "set-option", "-t", name, "mouse", "off"];

/**
 * A detached session for a shell, sized for the terminal that will show it,
 * running what the pty would have run directly (`shellArgs`), then the
 * repo, place and path set on it in the same call. A local folder is the
 * session's start directory; a remote shell is an ssh line and starts here.
 * A handle goes into the session's environment as `TAILCHAN_AS` and onto
 * it as an option, so a later list reads it back; `env` goes in beside it.
 */
export function newSessionArgs(base: string[], meta: TmuxMeta, size: TermSize, command: string[]): string[] {
  const name = sessionName(meta.id);
  const { host, path } = parseLocator(meta.path);
  return [
    ...base,
    "new-session",
    "-d",
    "-s",
    name,
    ...(host === null ? ["-c", path] : []),
    ...(meta.handle ? ["-e", `TAILCHAN_AS=${meta.handle}`] : []),
    ...Object.entries(meta.env ?? {}).flatMap(([k, v]) => ["-e", `${k}=${v}`]),
    "-x",
    String(size.cols),
    "-y",
    String(size.rows),
    command.map(shellQuote).join(" "),
    ";",
    "set-option",
    "-t",
    name,
    "@canopy_repo",
    meta.repoId,
    ";",
    "set-option",
    "-t",
    name,
    "@canopy_place",
    meta.place,
    ";",
    "set-option",
    "-t",
    name,
    "@canopy_path",
    meta.path,
    ...mouseOffArgs(name),
    ...(meta.handle ? [";", "set-option", "-t", name, "@canopy_handle", meta.handle] : []),
    ...(meta.label ? [";", "set-option", "-t", name, "@canopy_label", meta.label] : []),
  ];
}

/** names a session's shell by hand, or takes the name off when `label` is empty */
export const labelArgs = (base: string[], id: string, label: string): string[] =>
  label ? [...base, "set-option", "-t", sessionName(id), "@canopy_label", label] : [...base, "set-option", "-u", "-t", sessionName(id), "@canopy_label"];

/** moves a session's shell to the strip or a repo's panel (FR-031) */
export const placeArgs = (base: string[], id: string, place: ShellPlace): string[] => [...base, "set-option", "-t", sessionName(id), "@canopy_place", place];

/**
 * Advertise OSC 8 support on this client only.  tmux keeps hyperlinks in its
 * grid and will otherwise strip the OSC sequence on the way out, even when
 * the terminal attached to the pty understands it.  `-T` is a client flag,
 * so an older tmux server or an already-running server does not need a
 * config-file reload (and ordinary tmux clients are unaffected).
 */
export const attachArgs = (base: string[], id: string, advertiseHyperlinks = true): string[] => [
  ...base,
  ...(advertiseHyperlinks ? ["-T", "hyperlinks"] : []),
  "attach-session",
  "-t",
  sessionName(id),
];

export const killArgs = (base: string[], id: string): string[] => [...base, "kill-session", "-t", sessionName(id)];

export const hasArgs = (base: string[], id: string): string[] => [...base, "has-session", "-t", sessionName(id)];

/** how many lines of history a new client is handed */
export const HISTORY_LINES = 2000;

export const historySizeArgs = (base: string[], id: string): string[] => [
  ...base,
  "display-message",
  "-p",
  "-t",
  sessionName(id),
  "#{history_size}",
];

/** the last `lines` of history before the screen, colors kept, wrapped
 *  lines joined so the client wraps them at its own width */
export const captureArgs = (base: string[], id: string, lines = HISTORY_LINES): string[] => [
  ...base,
  "capture-pane",
  "-p",
  "-e",
  "-J",
  "-t",
  sessionName(id),
  "-S",
  `-${lines}`,
  "-E",
  "-1",
];

/** The same capture, plus the screen the pane shows now: what is on screen
 *  is redrawn for a client that attaches, so `captureArgs` leaves it out,
 *  but nothing redraws it after the machine goes down. This is the shape
 *  kept on disk. */
export const snapshotArgs = (base: string[], id: string, lines = HISTORY_LINES): string[] => [
  ...base,
  "capture-pane",
  "-p",
  "-e",
  "-J",
  "-t",
  sessionName(id),
  "-S",
  `-${lines}`,
  "-E",
  "-",
];

/** what tmux can say about the pane: the command it is running and its
 *  title, which is what `agentIn` reads to tell an agent shell apart, and
 *  the pane's own pid, whose processes it reads when those two do not tell */
export const PANE_FORMAT = "#{pane_current_command}\t#{pane_title}\t#{alternate_on}\t#{pane_pid}";

export const paneArgs = (base: string[], id: string): string[] => [...base, "display-message", "-p", "-t", sessionName(id), PANE_FORMAT];

/** A line typed into a shell, ended with C-j rather than Enter. Both are
 *  accept-line in bash, zsh and fish, but ble.sh (loaded in the shells
 *  container since 2026-11-11) turns an Enter into a newline whenever five
 *  or more characters wait behind it, and the page's terminal answers
 *  tmux's queries just as a new shell's line goes in. That left codex's
 *  line sitting in `-- MULTILINE --` mode, never run. ble.sh runs on C-j
 *  whatever waits (`LINE_END`, also the pty path's). */
export const sendLineArgs = (base: string[], id: string, line: string): string[] => [...base, "send-keys", "-t", sessionName(id), line, "C-j"];

/** what ends a line canopy types into a shell on a plain pty: C-j, for the
 *  same reason as `sendLineArgs` */
export const LINE_END = "\n";

/** keys to the pane: tmux key names (Escape, Enter), or with `literal` text typed as is */
export const keysArgs = (base: string[], id: string, keys: string[], literal = false): string[] => [
  ...base,
  "send-keys",
  "-t",
  sessionName(id),
  ...(literal ? ["-l"] : []),
  ...keys,
];

/* ---------- tasks: a session that runs one command and keeps its pane when it ends ---------- */

export interface TaskMeta {
  id: string;
  repoId: string;
  path: string;
  task: string;
  /** the worktree it runs in; `path` stays the repo's main checkout */
  tree?: string;
}

/**
 * A task's session: a placeholder `sleep` until `respawnArgs` swaps the real
 * command in, so the log's pipe can be attached first and catch the
 * command's first line. Tagged like a shell plus `@canopy_task`, which is
 * what keeps it out of every shell list, and set to keep its pane when the
 * command exits, so the exit code can be read.
 */
export function taskSessionArgs(base: string[], meta: TaskMeta, size: TermSize): string[] {
  const name = sessionName(meta.id);
  const { host, path } = parseLocator(meta.path);
  const opt = (key: string, value: string) => [";", "set-option", "-t", name, key, value];
  return [
    ...base,
    "new-session",
    "-d",
    "-s",
    name,
    ...(host === null ? ["-c", path] : []),
    "-x",
    String(size.cols),
    "-y",
    String(size.rows),
    ["sleep", "2147483647"].map(shellQuote).join(" "),
    ...opt("@canopy_repo", meta.repoId),
    ...opt("@canopy_place", "strip"),
    ...opt("@canopy_path", meta.path),
    ...opt("@canopy_task", meta.task),
    ...(meta.tree ? opt("@canopy_worktree", meta.tree) : []),
    ...mouseOffArgs(name),
    ";",
    "set-option",
    "-w",
    "-t",
    name,
    "remain-on-exit",
    "on",
  ];
}

/** everything the pane writes, appended to the log; given again it replaces the pipe */
export const pipeArgs = (base: string[], id: string, log: string): string[] => [...base, "pipe-pane", "-t", sessionName(id), `cat >> ${shellQuote(log)}`];

/** the pane's process swapped for `command`, killing whatever ran there;
 *  `env` goes into the new process's environment */
export const respawnArgs = (base: string[], id: string, command: string[], dir: string | null, env: Record<string, string> = {}): string[] => [
  ...base,
  "respawn-pane",
  "-k",
  "-t",
  sessionName(id),
  ...(dir === null ? [] : ["-c", dir]),
  ...Object.entries(env).flatMap(([k, v]) => ["-e", `${k}=${v}`]),
  command.map(shellQuote).join(" "),
];

/** ^C to the pane, the polite first half of a stop */
export const interruptArgs = (base: string[], id: string): string[] => [...base, "send-keys", "-t", sessionName(id), "C-c"];

/** one line per session on the server, its pane's fields off its active pane
 *  (a task's session has only the one): session, task, repo, path, dead,
 *  exit status, created, worktree */
export const TASK_PANE_FORMAT = "#{session_name}\t#{@canopy_task}\t#{@canopy_repo}\t#{@canopy_path}\t#{pane_dead}\t#{pane_dead_status}\t#{session_created}\t#{@canopy_worktree}";

/** `list-sessions` rather than `list-panes -a`: the shells container's server
 *  outlives its last session, and `list-panes` there fails ("no current
 *  target") where this answers an empty list */
export const taskPanesArgs = (base: string[]): string[] => [...base, "list-sessions", "-F", TASK_PANE_FORMAT];

export interface TaskPane {
  termId: string;
  task: string;
  repoId: string;
  path: string;
  dead: boolean;
  /** the exit status once dead; null while alive or when tmux did not say */
  code: number | null;
  /** ms */
  createdAt: number;
  /** the worktree it runs in, when not the repo's main checkout */
  tree?: string;
}

/** reads `taskPanesArgs`, keeping the panes of task sessions canopy made */
export function parseTaskPanes(out: string): TaskPane[] {
  const panes: TaskPane[] = [];
  for (const line of out.split("\n")) {
    if (!line) continue;
    const [name = "", task = "", repoId = "", path = "", dead = "", status = "", created = "", tree = ""] = line.split("\t");
    const termId = sessionId(name);
    if (!termId || !task || !repoId || !path) continue;
    const code = Number(status);
    const secs = Number(created);
    panes.push({
      termId,
      task,
      repoId,
      path,
      dead: dead === "1",
      code: dead === "1" && status !== "" && Number.isFinite(code) ? code : null,
      createdAt: Number.isFinite(secs) && secs > 0 ? secs * 1000 : Date.now(),
      ...(tree ? { tree } : {}),
    });
  }
  return panes;
}

/* ---------- the ranger: canopy's always-on agent, one session of its own ---------- */

/**
 * The ranger's session: a placeholder `sleep` until `respawnArgs` swaps its
 * claude in, kept when claude exits so the hub reads the exit. It has no
 * `@canopy_repo`, so neither the shell list nor the task list reads it, and
 * `@canopy_ranger` is what the ranger's own list keys on.
 */
export function rangerSessionArgs(base: string[], id: string, root: string, size: TermSize): string[] {
  const name = sessionName(id);
  const opt = (key: string, value: string) => [";", "set-option", "-t", name, key, value];
  return [
    ...base,
    "new-session",
    "-d",
    "-s",
    name,
    "-c",
    root,
    "-x",
    String(size.cols),
    "-y",
    String(size.rows),
    ["sleep", "2147483647"].map(shellQuote).join(" "),
    ...opt("@canopy_ranger", "1"),
    ...opt("@canopy_path", root),
    ...mouseOffArgs(name),
    ";",
    "set-option",
    "-w",
    "-t",
    name,
    "remain-on-exit",
    "on",
  ];
}

/** one line per session: name, ranger mark, dead, exit status, created, and
 *  the window's last output (unix seconds), which says how long it has been quiet */
export const RANGER_FORMAT = "#{session_name}\t#{@canopy_ranger}\t#{pane_dead}\t#{pane_dead_status}\t#{session_created}\t#{window_activity}";

export const rangerPanesArgs = (base: string[]): string[] => [...base, "list-sessions", "-F", RANGER_FORMAT];

export interface RangerPane {
  termId: string;
  dead: boolean;
  /** the exit status once dead; null while alive or when tmux did not say */
  code: number | null;
  /** ms */
  createdAt: number;
  /** ms; when the pane last wrote anything */
  activityAt: number | null;
}

/** reads `rangerPanesArgs`, keeping the ranger's sessions only */
export function parseRangerPanes(out: string): RangerPane[] {
  const panes: RangerPane[] = [];
  for (const line of out.split("\n")) {
    if (!line) continue;
    const [name = "", mark = "", dead = "", status = "", created = "", activity = ""] = line.split("\t");
    const termId = sessionId(name);
    if (!termId || mark !== "1") continue;
    const code = Number(status);
    const secs = Number(created);
    const act = Number(activity);
    panes.push({
      termId,
      dead: dead === "1",
      code: dead === "1" && status !== "" && Number.isFinite(code) ? code : null,
      createdAt: Number.isFinite(secs) && secs > 0 ? secs * 1000 : Date.now(),
      activityAt: Number.isFinite(act) && act > 0 ? act * 1000 : null,
    });
  }
  return panes;
}

/** What a task's pane runs: a cd to its folder, then `sh -lc` there, or an
 *  ssh line that does the same on the other host, so the pane's exit status
 *  is the command's own either way. The cd is in the command rather than
 *  left to `respawn-pane -c`, since tmux quietly starts in the home folder
 *  when that one is missing; this way a missing folder fails the task.
 *  With `setup`, `setupFirst` runs ahead of the command. */
export function taskCommand(locator: string, cmd: string, cwd?: string, setup?: TaskSetup): { command: string[]; dir: string | null } {
  const { host, path } = parseLocator(locator);
  const dir = cwd ? join(path, cwd) : path;
  const script = setup ? `${setupFirst(path, setup)}\n${cmd}` : cmd;
  // BROWSER=none: a task is started from any device, often a phone, and a
  // dev server's own open flag (vite --open) would put a window on the
  // backend's desktop; canopy's preview is where the app shows
  const run = `BROWSER=none exec sh -lc ${shellQuote(script)}`;
  if (host === null) return { command: ["sh", "-c", `cd -- ${shellQuote(dir)} && ${run}`], dir };
  return { command: ["ssh", "-t", "--", host, `cd ${shellQuote(dir)} && ${run}`], dir: null };
}

/** A setup line a task runs first in a checkout with no node_modules, and
 *  the files, any one of which must be at the root for it to run. */
export interface TaskSetup {
  line: string;
  ifAny?: readonly string[];
}

/** The setup a repo with a bun lockfile and no setup line of its own gets. */
export const BUN_SETUP: TaskSetup = { line: "bun install --frozen-lockfile", ifAny: ["bun.lock", "bun.lockb"] };

/** What a task's shell runs ahead of its command, so a checkout that has a
 *  package.json and no node_modules (a fresh clone) installs before its
 *  first build: the setup line, at the checkout's root, announced so the log
 *  says why the start is slow. A setup that fails ends the task with its
 *  exit code. The check runs where the task runs, so it holds on another
 *  host too. Each part sits on a line of its own, so a trailing comment in
 *  the line cuts nothing off. */
export function setupFirst(root: string, setup: TaskSetup): string {
  const q = shellQuote(root);
  const any = setup.ifAny?.length ? ` && { ${setup.ifAny.map((f) => `[ -f ${q}/${shellQuote(f)} ]`).join(" || ")}; }` : "";
  return [
    `if [ -f ${q}/package.json ] && [ ! -d ${q}/node_modules ]${any}; then`,
    `printf '%s\\n' ${shellQuote(`canopy: no node_modules, so the setup line runs first: ${setup.line}`)}`,
    "(",
    `cd -- ${q} || exit`,
    setup.line,
    ") || exit $?",
    "fi",
  ].join("\n");
}

/** What a client is sent before tmux draws for it: the captured history as
 *  terminal lines, then enough newlines to push them off a screen of
 *  `rows`, since tmux's first draw clears the screen and what is on it then
 *  is lost, while what scrolled off is in the terminal's scrollback. Empty
 *  when there is no history. */
export function primeText(captured: string, rows: number): string {
  const lines = captured.replace(/\r?\n$/, "");
  if (lines === "") return "";
  return lines.split("\n").join("\r\n") + "\x1b[0m" + "\r\n".repeat(Math.max(1, rows));
}

/** one line per session: name, repo, place, created (unix seconds), path, handle, task, label */
export const LIST_FORMAT = "#{session_name}\t#{@canopy_repo}\t#{@canopy_place}\t#{session_created}\t#{@canopy_path}\t#{@canopy_handle}\t#{@canopy_task}\t#{@canopy_label}";

export const listArgs = (base: string[]): string[] => [...base, "list-sessions", "-F", LIST_FORMAT];

/** a session as the list prints it */
export interface TmuxSession extends TmuxMeta {
  /** ms since the epoch */
  createdAt: number;
  /** the task a task's session runs; absent for a shell */
  task?: string;
}

/** Reads `list-sessions -F LIST_FORMAT`. Sessions canopy did not make, or
 *  that lost their repo, are left out. */
export function parseSessions(out: string): TmuxSession[] {
  const sessions: TmuxSession[] = [];
  for (const line of out.split("\n")) {
    if (!line) continue;
    const [name = "", repoId = "", place, created = "", path = "", handle = "", task = "", label = ""] = line.split("\t");
    const id = sessionId(name);
    if (!id || !repoId || !path) continue;
    const secs = Number(created);
    sessions.push({
      id,
      repoId,
      path,
      place: termPlace(place),
      createdAt: Number.isFinite(secs) && secs > 0 ? secs * 1000 : Date.now(),
      ...(handle ? { handle } : {}),
      ...(task ? { task } : {}),
      ...(label ? { label } : {}),
    });
  }
  return sessions;
}

/** where a duplicate `new-session` is what tmux said, so the shell is there already */
export const isDuplicate = (stderr: string): boolean => /duplicate session/.test(stderr);

/** where a list failing is only the server not running yet */
export const noServer = (stderr: string): boolean => /no server running|No such file/.test(stderr);

/* ---------- Bun-only: the server on this machine ---------- */

/** the config bundled with canopy */
export const TMUX_CONF = join(import.meta.dir, "../../lib/tmux.conf");

/** Native OSC 8 passthrough is available from tmux 3.4. */
export function supportsHyperlinks(version: string): boolean {
  const match = /^tmux\s+(\d+)\.(\d+)/.exec(version.trim());
  if (!match) return false;
  const major = Number(match[1]);
  const minor = Number(match[2]);
  return Number.isInteger(major) && Number.isInteger(minor) && (major > 3 || (major === 3 && minor >= 4));
}

const hyperlinkClients = new Map<string, boolean>();

/**
 * A canopy install may still be talking to a pre-3.4 tmux.  Keep those
 * clients attachable (they simply cannot preserve native OSC 8) rather than
 * making every shell fail on an unknown `-T` flag.  The result is cached per
 * tmux argv, so a browser reconnect does not spawn a version probe each time.
 */
function advertiseHyperlinks(base: string[]): boolean {
  const key = base.join("\0");
  const known = hyperlinkClients.get(key);
  if (known !== undefined) return known;
  let yes = false;
  try {
    const result = Bun.spawnSync([...base, "-V"], { stdout: "pipe", stderr: "pipe" });
    yes = result.exitCode === 0 && supportsHyperlinks(result.stdout.toString());
  } catch {
    // An attach failure below gives the same old-tmux behaviour; do not make
    // the version probe itself prevent a shell from opening.
  }
  hyperlinkClients.set(key, yes);
  return yes;
}

/** where tmux sits when PATH does not say (a launchd job gets a bare one) */
const TMUX_PLACES = ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"];

/** the tmux binary, or null when there is none to find */
export function findTmux(): string | null {
  const bin = Bun.which("tmux");
  if (bin) return bin;
  for (const place of TMUX_PLACES) if (existsSync(place)) return place;
  return null;
}

/** The argv front for canopy's tmux server, or null when tmux is not on
 *  this machine or `CANOPY_TMUX=0` asked for plain ptys. */
export function tmuxBase(): string[] | null {
  if (process.env["CANOPY_TMUX"] === "0") return null;
  const bin = findTmux();
  return bin ? tmuxArgv(bin, join(configDir(), "tmux.sock"), TMUX_CONF) : null;
}

/** one line per session: its name and the time of its last window activity,
 *  which tmux counts in seconds since the epoch */
export const ACTIVITY_FORMAT = "#{session_name}\t#{window_activity}";

/** session name to last activity in ms; a line with no numeric time is skipped */
export function parseActivity(out: string): Map<string, number> {
  const seen = new Map<string, number>();
  for (const line of out.split("\n")) {
    const [name, secs] = line.split("\t");
    if (!name || !secs || !/^\d+$/.test(secs)) continue;
    seen.set(name, Number(secs) * 1000);
  }
  return seen;
}

/** each session's last activity; empty when the server is not running, and
 *  a throw when tmux fails for any other reason, so a caller can tell "no
 *  shells" from "tmux did not answer" */
export async function listActivity(base: string[]): Promise<Map<string, number>> {
  const r = await exec([...base, "list-sessions", "-F", ACTIVITY_FORMAT], { timeoutMs: 10_000 });
  if (r.code !== 0) {
    if (noServer(r.stderr)) return new Map();
    throw new Error(r.stderr.trim() || "tmux could not list session activity");
  }
  return parseActivity(r.stdout);
}

/** the sessions canopy's server holds; none when it is not running */
export async function listSessions(base: string[]): Promise<TmuxSession[]> {
  const r = await exec(listArgs(base), { timeoutMs: 10_000 });
  if (r.code !== 0) {
    if (noServer(r.stderr)) return [];
    throw new Error(r.stderr.trim() || "tmux could not list its sessions");
  }
  return parseSessions(r.stdout);
}

/** Whether canopy's tmux server is answering at all. A session that is gone
 *  while the server is up is a shell that exited; the server itself being
 *  gone (its container restarted, the machine went down) is not, and the two
 *  must never be confused, since one means there is nothing left to restore
 *  and the other is exactly when what a shell left is wanted. Anything but a
 *  clean answer counts as down, which keeps records rather than dropping
 *  them on a hiccup. */
export async function serverUp(base: string[]): Promise<boolean> {
  return (await exec(listArgs(base), { timeoutMs: 10_000 })).code === 0;
}

/** ends canopy's tmux server and every shell on it (tests) */
export async function killServer(base: string[]): Promise<void> {
  await exec([...base, "kill-server"], { timeoutMs: 10_000 });
}

/** The session for a shell, made when there is none by that name. The
 *  command is the login shell for the repo unless a caller has something to
 *  run ahead of it (a restore replays what the lost shell printed). */
export async function newSession(base: string[], meta: TmuxMeta, size: TermSize, command = shellArgs(meta.path)): Promise<void> {
  const r = await exec(newSessionArgs(base, meta, size, command), { timeoutMs: 15_000 });
  if (r.code !== 0 && !isDuplicate(r.stderr)) throw new Error(r.stderr.trim() || "tmux could not start the shell");
}

export async function hasSession(base: string[], id: string): Promise<boolean> {
  return (await exec(hasArgs(base, id), { timeoutMs: 10_000 })).code === 0;
}

/** ends a shell's session; the clients on it exit on their own */
export async function killSession(base: string[], id: string): Promise<void> {
  await exec(killArgs(base, id), { timeoutMs: 10_000 });
}

/** names a session's shell by hand (empty takes the name off); false when
 *  tmux refused, as for a session that is gone */
export async function setLabel(base: string[], id: string, label: string): Promise<boolean> {
  return (await exec(labelArgs(base, id, label), { timeoutMs: 10_000 })).code === 0;
}

/** Moves a session to `place`; false when tmux refused, as for a session
 *  that is gone */
export async function setPlace(base: string[], id: string, place: ShellPlace): Promise<boolean> {
  return (await exec(placeArgs(base, id, place), { timeoutMs: 10_000 })).code === 0;
}

/** How much the session has scrolled off its screen; 0 for one that has not
 *  yet, which is how a restored shell is told from one that has done work of
 *  its own since. */
export async function historySize(base: string[], id: string): Promise<number> {
  const size = await exec(historySizeArgs(base, id), { timeoutMs: 10_000 });
  if (size.code !== 0) return 0;
  const n = Number(size.stdout.trim());
  return Number.isFinite(n) && n > 0 ? n : 0;
}

/** What a new client is sent before tmux draws for it (see `primeText`).
 *  A restored shell needs nothing special here: what it was restored from
 *  was printed into the pane, so it is the session's own history like the
 *  rest. */
export async function history(base: string[], id: string, rows: number, lines = HISTORY_LINES): Promise<string> {
  if (!(await historySize(base, id))) return "";
  const r = await exec(captureArgs(base, id, lines), { timeoutMs: 10_000 });
  return r.code === 0 ? primeText(r.stdout, rows) : "";
}

/** what tmux says about a pane: its command, its title, whether a
 *  full-screen program has it on the alternate screen, and the pid of the
 *  process it started (the shell), when tmux said */
export interface PaneInfo {
  command: string;
  title: string;
  fullscreen: boolean;
  pid?: number;
}

/** reads one `PANE_FORMAT` line */
export function parsePane(line: string): PaneInfo {
  const [command = "", title = "", alt = "", pid = ""] = line.replace(/\n$/, "").split("\t");
  const n = Number(pid);
  return { command, title, fullscreen: alt === "1", ...(pid && Number.isInteger(n) && n > 0 ? { pid: n } : {}) };
}

/** the pane's command and title, null when tmux will not say (the session
 *  or its server is gone) */
export async function paneInfo(base: string[], id: string): Promise<PaneInfo | null> {
  const r = await exec(paneArgs(base, id), { timeoutMs: 10_000 });
  return r.code === 0 ? parsePane(r.stdout) : null;
}

/** the pane as plain text, for a copy: the history and screen, or the
 *  screen alone while a full-screen program is up, since what sits above
 *  its screen then is the shell's from before it started */
export const textArgs = (base: string[], id: string, fullscreen: boolean, lines = HISTORY_LINES): string[] => [
  ...base,
  "capture-pane",
  "-p",
  "-J",
  "-t",
  sessionName(id),
  ...(fullscreen ? [] : ["-S", `-${lines}`, "-E", "-"]),
];

/** the screen the pane shows now and nothing above it, colours kept and
 *  lines left as the pane wraps them: what a peek at a shell draws */
export const screenArgs = (base: string[], id: string): string[] => [...base, "capture-pane", "-p", "-e", "-t", sessionName(id)];

/** the pane's screen for a peek, null when tmux will not say */
export async function paneScreen(base: string[], id: string): Promise<string | null> {
  const r = await exec(screenArgs(base, id), { timeoutMs: 10_000 });
  return r.code === 0 ? r.stdout : null;
}

/** the pane's text for a copy, null when tmux will not say */
export async function paneText(base: string[], id: string): Promise<{ text: string; fullscreen: boolean } | null> {
  const pane = await paneInfo(base, id);
  if (!pane) return null;
  const r = await exec(textArgs(base, id, pane.fullscreen), { timeoutMs: 10_000 });
  return r.code === 0 ? { text: r.stdout, fullscreen: pane.fullscreen } : null;
}

/** the session's history and screen as they stand, for the record on disk;
 *  null when tmux will not say, which is not the same as an empty screen */
export async function snapshot(base: string[], id: string, lines = HISTORY_LINES): Promise<string | null> {
  const r = await exec(snapshotArgs(base, id, lines), { timeoutMs: 10_000 });
  return r.code === 0 ? r.stdout : null;
}

/** types a line into a shell, as though the user had */
export async function sendLine(base: string[], id: string, line: string): Promise<void> {
  await exec(sendLineArgs(base, id, line), { timeoutMs: 10_000 });
}

/** A pty client on a session: what one browser socket sees and types
 *  into. `detach` ends the client and leaves the session; `close` ends
 *  the session, and the client follows. */
export function attachTmuxTerm(base: string[], id: string, size: TermSize, hooks: TermHooks): TermSession {
  return spawnOnPty(
    {
      argv: attachArgs(base, id, advertiseHyperlinks(base)),
      end: () => killSession(base, id),
    },
    size,
    hooks,
  );
}

export async function sendKeys(base: string[], id: string, keys: string[], literal = false): Promise<void> {
  await exec(keysArgs(base, id, keys, literal), { timeoutMs: 10_000 });
}

/* ---------- a person's words into a pane (core/steer.ts) ---------- */

/** the buffer one steer passes through: its own, so two steers never share
 *  one, not even from two servers on one tmux (a redeploy's overlap) */
export const sayBuffer = (id: string, tag: string): string => `canopy-say-${id}-${tag}`;

/** the words into a named buffer, read from stdin (`-`). As argv, tmux took
 *  a trailing `;` for its command separator, dropped the backslash of a
 *  `\;`, and refused a command over 16 KB. */
export const loadBufferArgs = (base: string[], name: string): string[] => [...base, "load-buffer", "-b", name, "-"];

/** a buffer a failed paste left behind */
const deleteBufferArgs = (base: string[], name: string): string[] => [...base, "delete-buffer", "-b", name];

/** the buffer into the pane as one paste, then gone (`-d`). `-p` brackets it
 *  when the program asked for bracketed paste, as Claude Code and Codex do,
 *  so a line break stays in their box instead of sending it early */
export const pasteArgs = (base: string[], id: string, name: string): string[] => [...base, "paste-buffer", "-p", "-d", "-b", name, "-t", sessionName(id)];

/** the pause between a paste and the Enter that sends it, so the program
 *  has read the paste whole before the key comes */
export const SAY_GAP_MS = 150;

/** how much of the words' start is looked for in the input box: a narrow
 *  pane wraps the rest onto the next line */
const TYPED_START = 12;

/**
 * The screen as `choiceOnScreen` should read it once the words are typed:
 * the line that shows them in the input box reads as an empty box. With
 * text in it the box no longer anchors that check, so a sent prompt above
 * it that starts "1. ", or words of the person's own that do, would read
 * as a choice. A dialog drawn below the box, or in its place, still
 * counts. Claude Code and Codex show a long paste as `[Pasted text #1 +3
 * lines]` or `[Pasted Content 9000 chars]`. `screen` has no escapes.
 */
export function typedAsEmpty(screen: string, words: string): string {
  const start = (words.split("\n").find((l) => l.trim()) ?? "").replace(/\s+/g, " ").trim().slice(0, TYPED_START);
  const lines = screen.split("\n");
  const at = lines.findLastIndex((l) => {
    const rest = /^[\s│┃|]*[❯›>]\s+(\S.*)$/.exec(l)?.[1]?.replace(/\s+/g, " ");
    return rest !== undefined && ((start !== "" && rest.startsWith(start)) || rest.startsWith("[Pasted "));
  });
  if (at < 0) return screen;
  lines[at] = "❯";
  return lines.join("\n");
}

/** what a steer into a pane came to: sent; failed, because tmux would not
 *  take it (the shell is gone); or held back by a choice on the screen */
export type SayResult = "sent" | "failed" | "choice";

/** per shell, the last steer in line: one runs at a time, so two never
 *  mix their pastes and Enters */
const sayLines = new Map<string, Promise<unknown>>();

/** whether the pane's screen shows a choice, read as `typedAsEmpty` says
 *  once `words` are typed in; a screen tmux will not give shows none */
async function choiceNow(base: string[], id: string, words: string | null): Promise<boolean> {
  const r = await exec(textArgs(base, id, true), { timeoutMs: 10_000 });
  if (r.code !== 0) return false;
  return choiceOnScreen(words === null ? r.stdout : typedAsEmpty(r.stdout, words));
}

async function sayOnce(base: string[], id: string, text: string): Promise<SayResult> {
  // a steer that waited behind another looks at the screen as it is now
  if (await choiceNow(base, id, null)) return "choice";
  const name = sayBuffer(id, randomUUID());
  if ((await exec(loadBufferArgs(base, name), { input: text, timeoutMs: 10_000 })).code !== 0) return "failed";
  if ((await exec(pasteArgs(base, id, name), { timeoutMs: 10_000 })).code !== 0) {
    await exec(deleteBufferArgs(base, name), { timeoutMs: 10_000 });
    return "failed";
  }
  await Bun.sleep(SAY_GAP_MS);
  // a dialog that came up while the paste went in would take the Enter as
  // its answer; the words stay typed in the box, unsent
  if (await choiceNow(base, id, text)) return "choice";
  return (await exec(keysArgs(base, id, ["Enter"]), { timeoutMs: 10_000 })).code === 0 ? "sent" : "failed";
}

/** Types a person's words into a pane and sends them: one paste, then
 *  Enter, as a person at the terminal would. An agent at work queues them
 *  and takes them at its next step (probe, Claude Code 2.1.323, 2026-11-12).
 *  Steers into one shell run one at a time, and each looks for a choice on
 *  the screen before its paste and again before its Enter. */
export function sayTo(base: string[], id: string, text: string): Promise<SayResult> {
  const key = `${base.join("\0")}\0${id}`;
  const run = (sayLines.get(key) ?? Promise.resolve()).then(() => sayOnce(base, id, text));
  const tail = run.catch(() => {});
  sayLines.set(key, tail);
  void tail.then(() => {
    if (sayLines.get(key) === tail) sayLines.delete(key);
  });
  return run;
}

/** `sayTo`, true only when the words were sent */
export async function sayInto(base: string[], id: string, text: string): Promise<boolean> {
  return (await sayTo(base, id, text)) === "sent";
}
