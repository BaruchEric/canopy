/** One page, two backends: canopy-server's `tests/multi.rs` starts two
 *  servers on scratch roots, each with a checkout of the same remote at
 *  `proj` and B with a repo of its own, and runs this file against them.
 *  It drives the ui's api layer with a registry that names both. Every call
 *  for a B id must reach B with the plain id, and everything B answers must
 *  come back under B's name. Shells are plain ptys (`CANOPY_TMUX=0`).
 *
 *  MULTI_A and MULTI_B are the two servers' bases (http://127.0.0.1:<port>).
 *  The words after the file name are the cases to run, in order; none runs
 *  them all. Each prints "ok <case>" or "FAIL <case>: <why>", and the exit
 *  is 1 when any failed.
 *
 *  Under enforce (`CANOPY_CALLERS=enforce`, no loopback sign-in) the page
 *  signs in as a browser does, and three more variables are set:
 *  - MULTI_STORAGE is a file that stands for the browser's localStorage.
 *    The page keeps each backend's token there under its origin
 *    (`ui/src/callerToken.ts`), so a case run after `signin` finds the
 *    tokens as a page loaded again would.
 *  - MULTI_ORIGIN is the page's origin, A's, which every call and socket
 *    carries as a browser's does. B lists it in `CANOPY_ORIGINS`.
 *  - MULTI_A_CODE and MULTI_B_CODE, for `signin` alone, are each server's
 *    first sign-in code, read off its log.
 *  The shell's socket and the event stream then carry the one-use tickets
 *  the page's token asks for, and `refusals` checks what the gate turns
 *  away.
 *
 *  Ported from src/server/multi.test.ts as it was at 841a667b.
 */
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { expect } from "bun:test";
import type { LogEntry, Repo, ScanResult, ServerEvent, TermInfo } from "../types";
import type { Me } from "../people";

/* The ui modules are written against the DOM and this program is not, and
   src/ does not typecheck under the DOM's lib. So they are loaded at run
   time, behind the few signatures this file uses; ui/src's own tests
   typecheck them for real. */
interface Ui {
  api: {
    tree: (b?: string) => Promise<ScanResult>;
    rescan: (b?: string) => Promise<ScanResult>;
    log: (id: string) => Promise<LogEntry[]>;
    stage: (id: string, file: string, unstage: boolean) => Promise<Repo>;
    terms: (b?: string) => Promise<TermInfo[]>;
    endTerm: (id: string) => Promise<{ ok: true }>;
    auth: (b?: string) => Promise<AuthSaid | null>;
    pair: (b: string, label: string) => Promise<{ id: string; code: string; secret: string }>;
    firstCode: (b: string, id: string, code: string) => Promise<{ ok: true }>;
    claim: (b: string, id: string, secret: string) => Promise<{ token: string } | { waiting: true }>;
    denyPair: (b: string, id: string) => Promise<{ ok: true }>;
    ticket: (b: string, what: "term" | "helper" | "events") => Promise<string>;
  };
  readFrame: (b: string, data: string) => ServerEvent | null;
  socketUrl: (b: string, path: string) => string;
  streamUrl: (url: string, ticket: string | null) => string;
  split: (reg: Reg, id: string) => [string, string];
  joinRepos: (repos: readonly Repo[], names: readonly string[], split: (id: string) => [string, string]) => { checkouts: Repo[] }[];
  registry: () => Reg;
  setRegistry: (home: string, names: string[]) => void;
  setBase: (name: string, base: string) => void;
  baseOf: (name: string) => string;
  originOf: (base: string) => string;
  readToken: (origin: string) => string | null;
  writeToken: (origin: string, token: string | null) => boolean;
}
interface Reg {
  home: string;
  names: readonly string[];
}
/** the part of `GET /api/auth`'s answer these cases read */
interface AuthSaid {
  mode: "off" | "log" | "enforce";
  you: string;
  person?: Me | null;
  rights?: string[];
}

async function loadUi(): Promise<Ui> {
  const at = (file: string): string => new URL(`../../../ui/src/${file}`, import.meta.url).href;
  const [api, backends, checkouts, registry, callerToken] = await Promise.all(
    ["api.ts", "backends.ts", "checkouts.ts", "registry.ts", "callerToken.ts"].map((f) => import(at(f)) as Promise<Record<string, unknown>>),
  );
  return { ...api, ...backends, ...checkouts, ...registry, ...callerToken } as unknown as Ui;
}

function base(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`${name} is not set`);
  return v;
}

/** The storage a browser gives the page, kept in a file between the cases,
 *  which each run as a page load of their own. */
interface Store {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
  removeItem: (key: string) => void;
}

function fileStore(path: string): Store {
  const kept = new Map<string, string>();
  if (existsSync(path)) {
    const v: unknown = JSON.parse(readFileSync(path, "utf8"));
    if (typeof v === "object" && v !== null) {
      for (const [k, x] of Object.entries(v)) if (typeof x === "string") kept.set(k, x);
    }
  }
  const save = (): void => writeFileSync(path, JSON.stringify(Object.fromEntries(kept)), { mode: 0o600 });
  return {
    getItem: (key) => kept.get(key) ?? null,
    setItem: (key, value) => {
      kept.set(key, String(value));
      save();
    },
    removeItem: (key) => {
      kept.delete(key);
      save();
    },
  };
}

const baseA = base("MULTI_A");
const baseB = base("MULTI_B");
const SHELL = "fedcba9876543210fedcba9876543210";

// the browser's side of a page under enforce: its storage, and the Origin
// every call and socket carries. Neither is set for the log-mode run.
const storage = process.env.MULTI_STORAGE;
if (storage) Object.defineProperty(globalThis, "localStorage", { value: fileStore(storage), configurable: true });
const pageOrigin = process.env.MULTI_ORIGIN;
if (pageOrigin) {
  const bare = globalThis.fetch;
  // a call that names its own Origin (a refusal's) keeps it
  const stamped = (input: string | URL | Request, init?: RequestInit): Promise<Response> => {
    const headers = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined));
    if (!headers.has("origin")) headers.set("Origin", pageOrigin);
    return bare(input, { ...init, headers });
  };
  globalThis.fetch = Object.assign(stamped, { preconnect: bare.preconnect });
}

/** A socket as the page's browser opens it: with the page's Origin. */
const socket = (url: string): WebSocket => (pageOrigin ? new WebSocket(url, { headers: { Origin: pageOrigin } }) : new WebSocket(url));

const ui = await loadUi();
ui.setRegistry("a", ["a", "b"]);
ui.setBase("a", baseA);
ui.setBase("b", baseB);

/** the token the page holds for a backend, as its calls read it */
const held = (b: string): string | null => ui.readToken(ui.originOf(ui.baseOf(b)));

/** The one-use ticket a shell's socket or the event stream dials with when
 *  the page holds a token for the backend, as TermDock and `subscribe` ask
 *  for one; null when it holds none and the dial goes bare. */
const ticketFor = async (b: string, what: "term" | "events"): Promise<string | null> => (held(b) ? await ui.api.ticket(b, what) : null);

/** A shell's socket address on b, with a ticket when there is one, as
 *  TermDock's `socketUrl` builds it. */
function termUrl(ticket: string | null): string {
  const q = new URLSearchParams({ id: "proj", term: SHELL, place: "strip", cols: "80", rows: "24" });
  if (ticket) q.set("ticket", ticket);
  return ui.socketUrl("b", `/api/term?${q.toString()}`);
}

/** Whether a socket opens; one that does is closed at once. */
function opens(url: string): Promise<boolean> {
  return new Promise((resolve) => {
    const ws = socket(url);
    ws.onopen = () => {
      ws.close();
      resolve(true);
    };
    ws.onerror = () => resolve(false);
    ws.onclose = () => resolve(false);
  });
}

/** The status a page call failed with, or "ok". */
async function statusOf(call: Promise<unknown>): Promise<number | "ok"> {
  try {
    await call;
    return "ok";
  } catch (e) {
    const status = (e as { status?: unknown }).status;
    if (typeof status !== "number") throw e;
    return status;
  }
}

/** A call the gate turns away: its status, and the right it says is needed. */
async function refused(base: string, method: string, path: string, headers: Record<string, string>): Promise<[number, unknown]> {
  const r = await fetch(base + path, { method, headers });
  const body = (await r.json()) as { need?: unknown };
  return [r.status, body.need];
}

/** The status of an event stream dialled at `url`, closed once it answers. */
async function streamStatus(url: string): Promise<number> {
  const stop = new AbortController();
  const r = await fetch(url, { signal: stop.signal });
  stop.abort();
  return r.status;
}

const cases: Record<string, () => Promise<void>> = {
  // under enforce, each backend's first code signs the page in as its owner,
  // the way the sign-in screen does, and the token is kept under that
  // backend's origin alone
  signin: async () => {
    const codes = [
      ["a", base("MULTI_A_CODE")],
      ["b", base("MULTI_B_CODE")],
    ] as const;
    for (const [b, code] of codes) {
      const before = await ui.api.auth(b);
      expect(before?.mode).toBe("enforce");
      // A's token, kept by now when b is B, is not sent here
      expect(before?.you).toBe("none");
      expect(held(b)).toBeNull();

      const pair = await ui.api.pair(b, `multi harness on ${b}`);
      await ui.api.firstCode(b, pair.id, code);
      const got = await ui.api.claim(b, pair.id, pair.secret);
      if (!("token" in got)) throw new Error(`${b} kept the pair waiting after its first code`);
      expect(ui.writeToken(ui.originOf(ui.baseOf(b)), got.token)).toBe(true);

      const after = await ui.api.auth(b);
      expect(after?.you).toBe("page");
      expect(after?.person?.id).toBe("owner");
      expect(after?.rights).toEqual(expect.arrayContaining(["read", "operate", "shell", "admin"]));

      // the first code signs in one owner: with one in, it is spent
      const again = await ui.api.pair(b, `second harness on ${b}`);
      expect(await statusOf(ui.api.firstCode(b, again.id, code))).toBe(403);
      await ui.api.denyPair(b, again.id);
    }
    expect(held("a")).not.toBe(held("b"));
  },

  // each tree comes back under its backend's name, and one remote is one card
  trees: async () => {
    const a = await ui.api.tree("a");
    const b = await ui.api.tree("b");
    expect(a.repos.map((r) => r.id)).toEqual(["proj"]);
    expect(b.repos.map((r) => r.id).sort()).toEqual(["b|only-b", "b|proj"]);
    // the worktrees folder is a source of its own on every backend
    expect(b.sources.map((s) => s.id)).toEqual(["b|launch", "b|trees"]);

    const cards = ui.joinRepos([...a.repos, ...b.repos], ["a", "b"], (id) => ui.split(ui.registry(), id));
    const proj = cards.find((c) => c.checkouts.some((r) => r.id === "proj"));
    expect(proj?.checkouts.map((r) => r.id)).toEqual(["proj", "b|proj"]);
    const only = cards.find((c) => c.checkouts.some((r) => r.id === "b|only-b"));
    expect(only?.checkouts.map((r) => r.id)).toEqual(["b|only-b"]);
    expect(cards).toHaveLength(2);
  },

  // a foreign checkout's log and stage reach that checkout
  "log-and-stage": async () => {
    expect((await ui.api.log("b|proj")).map((e) => e.subject)).toEqual(["made on b"]);
    expect((await ui.api.log("proj")).map((e) => e.subject)).toEqual(["made on a"]);

    const staged = await ui.api.stage("b|proj", "new.txt", false);
    expect(staged.id).toBe("b|proj");
    expect(staged.status?.files).toEqual([expect.objectContaining({ path: "new.txt", index: "A", untracked: false })]);
  },

  // a shell opened on b is b's alone and ends through its qualified id
  shell: async () => {
    expect(await ui.api.terms("b")).toEqual([]);
    const url = termUrl(await ticketFor("b", "term"));
    expect(url.startsWith(`${baseB.replace(/^http/, "ws")}/api/term?`)).toBe(true);
    const ws = socket(url);
    ws.binaryType = "arraybuffer";
    const closed = new Promise<void>((resolve) => {
      ws.onclose = () => resolve();
    });
    await new Promise<void>((resolve, reject) => {
      ws.onmessage = (e: MessageEvent<ArrayBuffer | string>) => {
        if (typeof e.data !== "string") resolve();
      };
      ws.onerror = () => reject(new Error("the socket failed"));
    });

    expect((await ui.api.terms("b")).map((t) => [t.id, t.repoId])).toEqual([[`b|${SHELL}`, "b|proj"]]);
    expect(await ui.api.terms("a")).toEqual([]);

    await ui.api.endTerm(`b|${SHELL}`);
    await closed;
    expect(await ui.api.terms("b")).toEqual([]);
  },

  // b's event stream names b's repos under b
  events: async () => {
    const stop = new AbortController();
    const res = await fetch(ui.streamUrl(`${baseB}/api/events`, await ticketFor("b", "events")), { signal: stop.signal });
    if (!res.ok) throw new Error(`the stream answered ${res.status}`);
    const body = res.body;
    if (!body) throw new Error("the stream has no body");
    const reader = body.getReader();
    const dec = new TextDecoder();
    // the stream is registered once the response is here; a rescan now is heard
    await ui.api.rescan("b");
    let buf = "";
    let scan: ServerEvent | null = null;
    const deadline = Date.now() + 15_000;
    try {
      while (!scan && Date.now() < deadline) {
        const { value, done } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true });
        const lines = buf.split("\n");
        buf = lines.pop() ?? "";
        for (const line of lines) {
          if (!line.startsWith("data:")) continue;
          const ev = ui.readFrame("b", line.slice(5).trim());
          if (ev?.type === "scan") scan = ev;
        }
      }
    } finally {
      stop.abort();
    }
    if (scan?.type !== "scan") throw new Error("no scan frame arrived");
    expect(scan.result.repos.map((r) => r.id)).toContain("b|proj");
  },

  // under enforce: what each backend's gate turns away
  refusals: async () => {
    const tokenA = held("a");
    const tokenB = held("b");
    if (!tokenA || !tokenB) throw new Error("the page holds no token; run signin first");
    const backends = [
      ["a", baseA, tokenA, tokenB],
      ["b", baseB, tokenB, tokenA],
    ] as const;
    for (const [b, at, own, other] of backends) {
      // no token: nobody, so a read and a write are a 401 naming the right
      expect(await refused(at, "GET", "/api/tree", {})).toEqual([401, "read"]);
      expect(await refused(at, "POST", "/api/rescan", {})).toEqual([401, "operate"]);
      // the other backend's token is nobody here too: each keeps its own book
      expect(await refused(at, "GET", "/api/tree", { "X-Canopy-Token": other })).toEqual([401, "read"]);
      expect(await refused(at, "POST", "/api/rescan", { "X-Canopy-Token": other })).toEqual([401, "operate"]);
      // its own token from a page on an origin it does not list: the origin
      // check refuses it, marked cross-site by a browser or not
      const marks: Record<string, string>[] = [{ "Sec-Fetch-Site": "cross-site" }, {}];
      for (const site of marks) {
        const foreign = await fetch(`${at}/api/tree`, { headers: { "X-Canopy-Token": own, Origin: "http://evil.example", ...site } });
        expect(foreign.status).toBe(403);
        expect(await foreign.json()).toEqual({ error: "Foreign origin" });
      }
      // the event stream: none with no ticket, one with a ticket, and none
      // with that ticket again, since a ticket is spent on its first try
      expect(await streamStatus(`${at}/api/events`)).toBe(401);
      const ticket = await ui.api.ticket(b, "events");
      expect(await streamStatus(ui.streamUrl(`${at}/api/events`, ticket))).toBe(200);
      expect(await streamStatus(ui.streamUrl(`${at}/api/events`, ticket))).toBe(401);
    }

    // B lets the page's origin drive it and no other: a preflight from the
    // page is answered for it, one from elsewhere is refused
    const preflight = (origin: string) =>
      fetch(`${baseB}/api/rescan`, {
        method: "OPTIONS",
        headers: { Origin: origin, "Access-Control-Request-Method": "POST", "Access-Control-Request-Headers": "content-type, x-canopy-token" },
      });
    const listed = await preflight(baseA);
    expect(listed.status).toBe(204);
    expect(listed.headers.get("access-control-allow-origin")).toBe(baseA);
    const unlisted = await preflight("http://evil.example");
    expect(unlisted.status).toBe(403);
    expect(unlisted.headers.get("access-control-allow-origin")).toBeNull();
    const answered = await fetch(`${baseB}/api/tree`, { headers: { "X-Canopy-Token": tokenB } });
    expect(answered.status).toBe(200);
    expect(answered.headers.get("access-control-allow-origin")).toBe(baseA);

    // a shell's socket on b opens on none of these: no ticket, A's ticket,
    // and b's own ticket for the event stream; and b starts no shell
    expect(await opens(termUrl(null))).toBe(false);
    expect(await opens(termUrl(await ui.api.ticket("a", "term")))).toBe(false);
    expect(await opens(termUrl(await ui.api.ticket("b", "events")))).toBe(false);
    expect(await ui.api.terms("b")).toEqual([]);
  },
};

const asked = process.argv.slice(2);
let failed = false;
for (const name of asked.length > 0 ? asked : Object.keys(cases)) {
  const run = cases[name];
  if (!run) {
    process.stdout.write(`FAIL ${name}: no such case\n`);
    failed = true;
    continue;
  }
  try {
    await run();
    process.stdout.write(`ok ${name}\n`);
  } catch (e) {
    process.stdout.write(`FAIL ${name}: ${e instanceof Error ? e.message : String(e)}\n`);
    failed = true;
  }
}
process.exit(failed ? 1 : 0);
