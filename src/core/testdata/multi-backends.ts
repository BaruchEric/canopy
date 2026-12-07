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
 *  Ported from src/server/multi.test.ts as it was at 841a667b.
 */
import { expect } from "bun:test";
import type { LogEntry, Repo, ScanResult, ServerEvent, TermInfo } from "../types";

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
  };
  readFrame: (b: string, data: string) => ServerEvent | null;
  socketUrl: (b: string, path: string) => string;
  split: (reg: Reg, id: string) => [string, string];
  joinRepos: (repos: readonly Repo[], names: readonly string[], split: (id: string) => [string, string]) => { checkouts: Repo[] }[];
  registry: () => Reg;
  setRegistry: (home: string, names: string[]) => void;
  setBase: (name: string, base: string) => void;
}
interface Reg {
  home: string;
  names: readonly string[];
}

async function loadUi(): Promise<Ui> {
  const at = (file: string): string => new URL(`../../../ui/src/${file}`, import.meta.url).href;
  const [api, backends, checkouts, registry] = await Promise.all(
    ["api.ts", "backends.ts", "checkouts.ts", "registry.ts"].map((f) => import(at(f)) as Promise<Record<string, unknown>>),
  );
  return { ...api, ...backends, ...checkouts, ...registry } as unknown as Ui;
}

function base(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`${name} is not set`);
  return v;
}

const baseA = base("MULTI_A");
const baseB = base("MULTI_B");
const SHELL = "fedcba9876543210fedcba9876543210";

const ui = await loadUi();
ui.setRegistry("a", ["a", "b"]);
ui.setBase("a", baseA);
ui.setBase("b", baseB);

const cases: Record<string, () => Promise<void>> = {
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
    const url = ui.socketUrl(
      "b",
      "/api/term?" + new URLSearchParams({ id: "proj", term: SHELL, place: "strip", cols: "80", rows: "24" }).toString(),
    );
    expect(url.startsWith(`${baseB.replace(/^http/, "ws")}/api/term?`)).toBe(true);
    const ws = new WebSocket(url);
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
    const res = await fetch(`${baseB}/api/events`, { signal: stop.signal });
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
