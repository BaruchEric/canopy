/**
 * Writes the config shapes canopy-core's store tests check `saveConfig`
 * against: each shape's config.json as written by hand (or none), and the
 * bytes the TypeScript's own `saveConfig(await loadConfig())` leaves, on a
 * scratch config dir. From the repo root:
 *   bun rust/crates/canopy-core/scripts/gen-config-fixtures.ts src rust/crates/canopy-core/src/store/config-shapes.json
 */
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const src = process.argv[2];
const out = process.argv[3];
if (!src || !out) throw new Error("usage: bun gen-config-fixtures.ts <src root> <out file>");
const dir = mkdtempSync(join(tmpdir(), "canopy-config-shapes-"));
process.env["CANOPY_CONFIG_DIR"] = dir;
const { loadConfig, saveConfig } = await import(join(process.cwd(), src, "core/store.ts"));

/** every normalizer, with good and bad values and keys out of order */
const kitchen = {
  zzz: { keep: [1.0, 2.5, 1e21] },
  "10": "ten",
  port: 7851,
  maxDepth: "deep",
  ignore: ["node_modules", 3, null],
  workspaces: [{ name: "w", repos: ["/a", 2, "/b"], primary: "/z", color: "sky" }, { name: 3 }, null],
  recentRoots: "x",
  historyBin: "",
  agents: {
    "/old": { model: "sonnet", effort: "low", yolo: false, extra: "" },
    "/new": { roles: { chat: { profile: "review" }, nope: { profile: "x" } }, all: { harness: "codex", model: "gpt-5.5" }, tasks: { dev: { profile: "x" } }, collisionSay: false },
    "/empty": {},
    "/say": { collisionSay: false },
  },
  profiles: {
    default: { harness: "claude", model: "default", effort: "default", yolo: true, extra: "" },
    review: { harness: "codex", model: "gpt-5.5", effort: "high", yolo: false, extra: " --x " },
    Bad: {},
    "123": { canopyTools: true },
  },
  agentRoles: { shell: { profile: "review" }, bogus: {} },
  agentTasks: { lint: { profile: "review" }, BAD: {} },
  launchers: { "/r": { asset: "a\r\nb", build: " make " }, "/d": {} },
  tasks: { "/r": [{ name: "dev", cmd: " bun run dev ", env: { PORT: "${PORT}" } }, { name: "Bad" }, { name: "only" }], "/s": "x" },
  health: { "/r": [{ name: "web", kind: "http", url: "http://127.0.0.1:3000", every: 2.4 }, { name: "web", kind: "port", port: 80 }], "/q": [{}] },
  warm: { "/one": 1, "/two": 2, "/zero": 0, "/frac": 1.5, "": 1 },
  capacity: { lowHold: 0.5, normalHold: 2, weeklyLowHold: 0, observedFiveHourUsd: 40 },
  archived: ["/a", "", "/a", 7],
  favorites: null,
  harness: ["/h"],
  fetch: "no",
  keepShells: true,
  tailchanNotify: 1,
  extendOwners: ["acme", "", "-bad", "a/b", 7, "Side-Org", "acme"],
  ranger: { on: true, profile: "review", handle: "Ranger", fresh: { daily: null, maxMb: 2.5 }, home: "root" },
  sweep: { on: true, cron: "61 * * * *", spans: { shell: 1000, chat: -1 }, auto: ["pr", "shell", "x"], prs: true },
  awake: "sometimes",
  push: { subject: " https://push.example " },
  agentWorkflows: { ship: { harness: "claude", model: "opus" } },
  later: null,
};

const shapes: Record<string, string | null> = {
  missing: null,
  empty: "{}",
  sources: JSON.stringify({
    sources: [
      { id: "work", label: "work", kind: "local", path: "/w", extra: 1 },
      { id: "launch", label: "L", kind: "local", path: "/l" },
      { id: "mini", label: "mini:dev", kind: "ssh", host: "mini", path: "/home/e/dev" },
      { id: "f", label: "F", kind: "forgejo", url: "https://git.example", tokenFile: null },
      { id: "g", label: "G", kind: "forgejo", url: "https://git.example", tokenFile: "~/t" },
      [1],
      "x",
      { id: "", label: "e", kind: "local", path: "/e" },
    ],
  }),
  tenants: JSON.stringify({
    backends: [
      { name: "mac", tailnet: "http://mac.example:7850" },
      { name: "acme", tailnet: "http://127.0.0.1:7880" },
      { name: "bad", public: "http://x" },
      { name: "mac", public: "https://dup.example" },
      { name: "np", public: "https://p.example/" },
      { name: "pub", public: "https://p.example", tailnet: "http://t:1", x: 2 },
    ],
  }),
  peers: JSON.stringify({
    self: "mac",
    peers: [
      { name: "mini", alias: "mini-peer", root: "dev" },
      { name: "gpd", alias: "eric@gpd", root: "/d", role: "mirror", repos: ["a/*", "", 3] },
      { name: "origin", alias: "o", root: "/o" },
    ],
    peerSync: "loud",
    seed: "x",
    librarySync: "dry",
  }),
  // a key written twice keeps its first place and its last value, as
  // JSON.parse does; a "__proto__" key is a plain one at the top and in
  // warm (Object.fromEntries), and lost where a normalizer assigns it
  kitchen: JSON.stringify(kitchen, null, 1)
    .replace('"later": null', '"later": null, "port": 7852.0, "__proto__": {"x": 1}')
    .replace('"/empty": {}', '"/empty": {}, "__proto__": {"model": "opus"}')
    .replace('"/d": {}', '"/d": {}, "__proto__": {"build": "x"}')
    .replace('"/s": "x"', '"/s": "x", "__proto__": [{"name": "p", "cmd": "x"}]')
    .replace('"/q": [', '"__proto__": [{"name": "p", "kind": "command", "run": "x"}], "/q": [')
    .replace('"": 1', '"": 1, "__proto__": 2'),
  array: '[1, {"a": 2}]',
  string: '"ab"',
  number: "5",
  corrupt: "{not json",
};

const fixtures: Record<string, { input: string | null; output: string }> = {};
for (const [name, input] of Object.entries(shapes)) {
  const path = join(dir, "config.json");
  rmSync(path, { force: true });
  if (input !== null) writeFileSync(path, input);
  await saveConfig(await loadConfig());
  fixtures[name] = { input, output: readFileSync(path, "utf8") };
}
writeFileSync(out, JSON.stringify(fixtures, null, 2) + "\n");
rmSync(dir, { recursive: true, force: true });
