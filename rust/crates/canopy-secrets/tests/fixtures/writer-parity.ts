// Scratch-only service parity fixture. The fake gate opens one deterministic
// session so this exercises the real Bun SecretsService and its file/sink
// transformations without involving a browser credential or a live service.
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { newIdentity } from "../../../../../src/core/secretcrypt";
import { emptyFile } from "../../../../../src/core/secretfile";
import { Audit } from "../../../../../src/secrets/audit";
import { SecretsService } from "../../../../../src/secrets/service";

const BREAKGLASS = "age1xtc4cftnu55fn3enurt9jexnrenmru3w0xl93uz5q20e34mefs6stg2vra";
const root = process.argv[2] ?? "";
if (!root) throw new Error("scratch root required");
await mkdir(root, { recursive: true });

const mini = await newIdentity();
let file = emptyFile({ mini: mini.recipient, breakglass: BREAKGLASS });
const store = {
  file,
  head: "scratch-head",
  unpushed: 0,
  recipient: mini.recipient,
  identity: () => mini.identity,
  commit: async (next: typeof file): Promise<void> => {
    file = { ...next, signature: null };
    store.file = file;
  },
};
const gate = {
  session: (token: string | null) => (token === "fixture" ? { label: "fixture" } : null),
  logout: (_token: string): void => {},
  begin: async (): Promise<unknown> => ({ ok: true, data: {} }),
  finish: async (): Promise<unknown> => ({ ok: true, data: {} }),
  remove: async (): Promise<unknown> => ({ ok: true, data: null }),
  relabel: async (): Promise<unknown> => ({ ok: true, data: null }),
  passkeys: (): unknown[] => [],
  firstPasskey: (): boolean => false,
};
const applied: Record<string, unknown> = {};
const audit = new Audit(join(root, "audit.jsonl"), () => 1_792_003_200_000);
const service = new SecretsService({
  store,
  gate,
  audit,
  machine: "mini",
  gateUrl: "https://canopy.beric.ca/?view=secrets",
  sinkRoots: [root],
  applied: {
    read: async () => structuredClone(applied),
    write: async (next) => Object.assign(applied, structuredClone(next)),
  },
  scan: async () => [],
  now: () => 1_792_003_200_000,
  log: () => {},
});

const act = (token: string | null, a: any): Promise<any> => service.handle({ t: "act", token, act: a });
const unauthenticated = [
  { a: "reveal", name: "api_key" },
  { a: "add", name: "api_key", value: "do-not-log-this-value", description: "", tags: [] },
  { a: "edit", name: "api_key", description: "", tags: [] },
  { a: "rotate", name: "api_key", value: "do-not-log-this-value" },
  { a: "delete", name: "api_key" },
  { a: "allow", name: "api_key", allow: [] },
  { a: "sink-set", id: "local", machine: "mini", path: join(root, "sink.env"), format: "dotenv", keys: { API_KEY: "api_key" } },
  { a: "sink-remove", id: "local" },
  { a: "sink-write", id: "local", key: "API_KEY" },
  { a: "take", id: "local", key: "API_KEY" },
  { a: "import-scan" },
  { a: "approve", proposal: "proposal", name: "api_key", description: "", tags: [], value: null, sink: null },
  { a: "reject", proposal: "proposal" },
  { a: "mcp-allow", server: "github", hash: "0".repeat(64), def: { command: "bunx", args: [], url: null, env: ["TOKEN"], headers: [] }, env: { TOKEN: "api_key" }, headers: {}, homes: { mini: root } },
  { a: "mcp-revoke", server: "github" },
  { a: "machine-key", machine: "mac", recipient: mini.recipient },
  { a: "passkey-remove", id: "fixture" },
  { a: "passkey-label", id: "fixture", label: "label" },
  { a: "stack-restart", project: "fixture" },
];
const unauth = [];
for (const action of unauthenticated) unauth.push(await act(null, action));
const auditRows = await audit.last(100);

const token = "fixture";
const add = await act(token, { a: "add", name: "api_key", value: "value-hidden-0x5eed", description: "scratch", tags: ["test"] });
const info = await service.handle({ t: "info", token });
const reveal = await act(token, { a: "reveal", name: "api_key" });
const sink = join(root, "sink.env");
const setSink = await act(token, { a: "sink-set", id: "local", machine: "mini", path: sink, format: "dotenv", keys: { API_KEY: "api_key" } });
const sinkAfterSet = await readFile(sink, "utf8");
await writeFile(sink, "API_KEY=hand\n");
const take = await act(token, { a: "take", id: "local", key: "API_KEY" });
const hand = await act(token, { a: "reveal", name: "api_key" });
const rotate = await act(token, { a: "rotate", name: "api_key", value: "second" });
const proposal = await service.handle({ t: "propose", items: [{ from: "mac", source: "/tmp/import.env", key: "TOKEN", sealed: "", merges: null }] });

console.log(JSON.stringify({
  unauthenticated: unauth.map((r) => ({ ok: r.ok, error: r.error, gate: r.gate })),
  auditRedacted: !JSON.stringify(auditRows).includes("do-not-log-this-value"),
  add: { ok: add.ok },
  info: { ok: info.ok, metadata: info.ok ? (info.data as any).secrets.find((x: any) => x.name === "api_key") : null, hidden: !JSON.stringify(info).includes("value-hidden-0x5eed") },
  reveal: reveal.ok ? (reveal.data as any).value : null,
  setSink: { ok: setSink.ok, text: sinkAfterSet },
  take: { ok: take.ok, value: hand.ok ? (hand.data as any).value : null },
  rotate: { ok: rotate.ok, text: await readFile(sink, "utf8") },
  proposal: { ok: proposal.ok },
}));
