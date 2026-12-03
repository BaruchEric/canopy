/**
 * The helper daemon: `canopy helper` on a client machine. It dials the
 * backend's `/api/helper` websocket with its name, platform and openers in
 * the query, then runs each intent the backend sends through the same
 * openers the server uses on a Mac (`openIn`, `openFile`, `openGroup`) and
 * answers under the intent's id. The socket is kept up for as long as the
 * process runs: a drop is retried at doubling waits up to 30s, and a backend
 * that goes without closing (its host reboots) is found by the ping every
 * `HELPER_PING`, since nothing else would ever fire. Bun-only; the protocol
 * it speaks is `helper.ts`, pure and tested.
 */
import { hostname } from "node:os";
import { HELPER_DEAD, HELPER_PING, helperOpeners, parseHelperIntent, type HelperIntent, type HelperReply } from "./helper";
import { openFile, openGroup, openIn } from "./openers";
import { emulatorsParam } from "./emulators";
import { openInEmulator } from "./emulatord";
import { DEFAULT_AGENT, HARNESSES, type Emulator, type Harness, type OpenerId } from "./types";

export interface HelperOptions {
  /** the backend's http(s) origin, e.g. `http://macmini-2018:7850` */
  backend: string;
  /** what this machine registers as; the hostname by default */
  name?: string;
  /** the openers to offer; what is installed here by default */
  openers?: OpenerId[];
  /** where a line of progress goes */
  log?: (line: string) => void;
  /** runs one intent; the real openers by default, a fake in tests. A
   *  string is a note for the caller to hear with the success. */
  run?: (intent: HelperIntent) => Promise<string | void>;
  /** the simulators and emulators to offer, read again at every dial so a
   *  device added since shows up on the next one; none when absent */
  emulators?: () => Promise<Emulator[]>;
  /** how often to ping the backend; `HELPER_PING` by default, short in tests */
  ping?: number;
  /** how long unanswered before the backend counts as gone; `HELPER_DEAD` */
  dead?: number;
  /** the helper token, read before every dial; with none the helper dials
   *  without a ticket, which a backend not enforcing callers lets through */
  token?: () => string | null | Promise<string | null>;
  /** how long a ticket fetch may take before the dial counts as failed;
   *  `TICKET_TIMEOUT` by default, short in tests */
  ticketTimeout?: number;
}

/** A ticket fetch slower than this is a failed dial, retried after the wait. */
export const TICKET_TIMEOUT = 8_000;

/** the backend origin as the websocket url the helper dials; `harnesses`
 *  tells the backend this helper reads an intent's harness (every one this
 *  version knows), so it may be sent a codex start */
export function helperUrl(
  backend: string,
  name: string,
  platform: string,
  openers: OpenerId[],
  harnesses: readonly Harness[] = HARNESSES,
  emulators?: readonly Emulator[],
): string {
  const u = new URL("/api/helper", backend);
  u.protocol = u.protocol === "https:" ? "wss:" : "ws:";
  u.searchParams.set("name", name);
  u.searchParams.set("platform", platform);
  u.searchParams.set("openers", openers.join(","));
  u.searchParams.set("harnesses", harnesses.join(","));
  if (emulators) u.searchParams.set("emulators", emulatorsParam(emulators));
  return u.toString();
}

/** a name the backend takes: the hostname's first label, in its character set */
export function helperName(host = hostname()): string {
  const first = host.split(".")[0] ?? host;
  const safe = first.replace(/[^\w.-]/g, "-").slice(0, 64);
  return safe || "helper";
}

/** the openers this machine has, by what is on PATH (and, on a Mac, in
 *  /Applications for the apps whose CLI is not there) */
export function localOpeners(platform = process.platform): OpenerId[] {
  const has = (name: string): boolean => {
    if (Bun.which(name)) return true;
    if (platform !== "darwin") return false;
    const apps: Record<string, string> = { kitty: "/Applications/kitty.app", herdr: "/Applications/herdr.app" };
    const app = apps[name];
    return app !== undefined && Bun.file(`${app}/Contents/Info.plist`).size > 0;
  };
  return helperOpeners(platform, has);
}

/** run one intent through the openers here; a device still booting comes
 *  back as a note, its outcome going to `log` */
export async function runIntent(intent: HelperIntent, log: (line: string) => void = () => {}): Promise<string | void> {
  if ("emulator" in intent) {
    const { kind, device, url, turned } = intent.emulator;
    return openInEmulator(kind, device, url, { log, ...(turned === undefined ? {} : { turned }) });
  }
  if ("open" in intent) {
    const { app, path, agent, tab } = intent.open;
    await openIn(app, path, agent, { tab });
    return;
  }
  if ("file" in intent) {
    const { path, file, line, column } = intent.file;
    await openFile(path, file, line, column);
    return;
  }
  const { app, name, repos, agents, primary } = intent.group;
  await openGroup(app, name, repos, (p) => agents[p] ?? DEFAULT_AGENT, primary);
}

/** Keep one helper connected until `stop()` is called. Resolves the handle
 *  at once; the first connection (or its failure) is logged, not awaited,
 *  so the CLI can sit on this for the life of the process. */
export function runHelper(opts: HelperOptions): { stop: () => void; readonly connected: boolean } {
  const name = opts.name ?? helperName();
  const openers = opts.openers ?? localOpeners();
  const log = opts.log ?? (() => {});
  const run = opts.run ?? ((intent: HelperIntent) => runIntent(intent, log));
  const listEmulators = opts.emulators;
  const every = opts.ping ?? HELPER_PING;
  const dead = opts.dead ?? HELPER_DEAD;
  let ws: WebSocket | null = null;
  let stopped = false;
  let wait = 1_000;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let heart: ReturnType<typeof setInterval> | null = null;
  let connected = false;

  const reply = (sock: WebSocket, r: HelperReply) => {
    if (ws === sock && sock.readyState === WebSocket.OPEN) sock.send(JSON.stringify(r));
  };

  const stopHeart = () => {
    if (heart) clearInterval(heart);
    heart = null;
  };

  /** This socket is done, however it ended: the retry is armed here and
   *  nowhere else, and the socket's own close cannot arm a second one. */
  const retire = (sock: WebSocket, why: string) => {
    if (ws !== sock) return;
    const was = connected;
    connected = false;
    ws = null;
    stopHeart();
    sock.onclose = null;
    sock.onmessage = null;
    sock.onerror = null;
    sock.terminate();
    retry(was, why);
  };

  const retry = (was: boolean, why: string) => {
    if (stopped) return;
    log(was ? `lost the backend${why}, retrying in ${wait / 1000}s` : `cannot reach ${opts.backend}${why}, retrying in ${wait / 1000}s`);
    timer = setTimeout(() => void dial(), wait);
    wait = Math.min(wait * 2, 30_000);
  };

  /** A one-use ticket for this dial, or null when there is no token. A
   *  refusal, a dead backend or one that does not answer in time throws: the
   *  caller retries at the next wait. */
  const ticketFor = async (): Promise<string | null> => {
    const token = await opts.token?.();
    if (!token) return null;
    const res = await fetch(new URL("/api/auth/ticket", opts.backend), {
      method: "POST",
      redirect: "manual",
      headers: { "content-type": "application/json", "x-canopy-token": token },
      body: JSON.stringify({ for: "helper" }),
      signal: AbortSignal.timeout(opts.ticketTimeout ?? TICKET_TIMEOUT),
    });
    const body: unknown = await res.json().catch(() => null);
    const got = typeof body === "object" && body !== null ? (body as { ticket?: unknown; error?: unknown }) : {};
    if (!res.ok || typeof got.ticket !== "string") {
      throw new Error(`${res.status}${typeof got.error === "string" ? ` ${got.error}` : ""}`);
    }
    return got.ticket;
  };

  const dial = async (): Promise<void> => {
    if (stopped) return;
    let ticket: string | null;
    try {
      ticket = await ticketFor();
    } catch (e) {
      retry(false, `: no ticket (${e instanceof Error ? e.message : String(e)})`);
      return;
    }
    if (stopped) return;
    const emulators = listEmulators ? await listEmulators().catch(() => []) : undefined;
    if (stopped) return;
    const url = helperUrl(opts.backend, name, process.platform, openers, HARNESSES, emulators);
    const sock = new WebSocket(ticket === null ? url : `${url}&ticket=${encodeURIComponent(ticket)}`);
    ws = sock;
    // Anything from the other end, a pong included, is proof its host is
    // still up; without one inside the deadline the socket is half-open and
    // no close event is ever coming, so this is what ends it.
    let seen = Date.now();
    const alive = () => {
      seen = Date.now();
    };
    sock.addEventListener("pong", alive);
    sock.addEventListener("ping", alive);
    sock.onopen = () => {
      connected = true;
      wait = 1_000;
      seen = Date.now();
      stopHeart();
      heart = setInterval(() => {
        if (ws !== sock) return;
        if (Date.now() - seen > dead) {
          retire(sock, ": it stopped answering");
          return;
        }
        if (sock.readyState === WebSocket.OPEN) sock.ping();
      }, every);
      const devices = emulators?.length ? `; ${emulators.length} simulators and emulators` : "";
      log(`registered with ${opts.backend} as ${name} (${openers.join(", ") || "no openers"}${devices})`);
    };
    sock.onmessage = (ev) => {
      alive();
      if (typeof ev.data !== "string") return;
      const intent = parseHelperIntent(ev.data);
      if (intent === null) {
        log(`ignored a frame the helper does not read: ${ev.data.slice(0, 120)}`);
        return;
      }
      const what = "open" in intent ? `${intent.open.app} at ${intent.open.path}`
        : "file" in intent ? `${intent.file.file}:${intent.file.line} in ${intent.file.path}`
        : "group" in intent ? `${intent.group.app} for ${intent.group.repos.length} repos`
        : `${intent.emulator.url} in ${intent.emulator.kind} ${intent.emulator.device}`;
      run(intent).then(
        (note) => {
          log(note ? `${what}: ${note}` : `opened ${what}`);
          reply(sock, note ? { id: intent.id, ok: true, note } : { id: intent.id, ok: true });
        },
        (e: unknown) => {
          const error = e instanceof Error ? e.message : String(e);
          log(`could not open ${what}: ${error}`);
          reply(sock, { id: intent.id, error });
        },
      );
    };
    sock.onclose = (ev) => {
      retire(sock, ev.reason ? `: ${ev.reason}` : "");
    };
    sock.onerror = () => {
      // onclose follows with the retry; nothing to add here
    };
  };

  void dial();
  return {
    stop() {
      stopped = true;
      if (timer) clearTimeout(timer);
      stopHeart();
      connected = false;
      ws?.close();
      ws = null;
    },
    get connected() {
      return connected;
    },
  };
}
