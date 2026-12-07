import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { chmod, copyFile, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

const SCRIPTS = join(import.meta.dir, "../../scripts");
const hasJq = Bun.which("jq") !== null;
/** every character a careless eval would trip on */
const AWKWARD = `it's "a" $HOME \`id\` ; k=v #x`;

// A scratch checkout holds copies of mac-server.sh and canopy-runtime, so
// the scripts find this root and never the real binary or the real cargo.
let dir = "";
let root = "";
let home = "";
let ENTRY = "";
let RS = "";

/** a server that says what it was started as: its name and arguments, then
 *  each CANOPY_ variable it was handed */
const FAKE = `#!/bin/sh
printf 'ARGS %s %s\\n' "$(basename "$0")" "$*"
env | grep '^CANOPY_' | grep -v '^CANOPY_RUNTIME=' | sort
[ -z "\${LD_PRELOAD:-}" ] || echo "LD_PRELOAD set"
`;

/** a cargo that notes where and how it was run, and fails on request */
const CARGO = `#!/bin/sh
echo "cargo $* in $(basename "$PWD")" >> "$HOME/cargo-calls"
[ ! -f "$HOME/fail-cargo" ] || { echo "error: the Rust broke" >&2; exit 101; }
`;

async function run(keys: unknown, args: string[] = ["ui", "/somewhere", "--port", "7850"], extra: Record<string, string> = {}) {
  const file = join(dir, "keys.json");
  if (keys === undefined) await rm(file, { force: true });
  else await writeFile(file, typeof keys === "string" ? keys : JSON.stringify(keys));
  const p = Bun.spawn(["sh", join(root, "scripts", "mac-server.sh"), ...args], {
    env: { HOME: home, PATH: `${dir}:${process.env["PATH"] ?? ""}`, CANOPY_KEYS_FILE: file, CANOPY_PUBLIC_ORIGIN: "https://set.by.launchd", ...extra },
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr, code] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text(), p.exited]);
  return { lines: stdout.trim().split("\n"), stderr, code };
}

const cargoCalls = async () => (await readFile(join(home, "cargo-calls"), "utf8").catch(() => "")).trim().split("\n").filter(Boolean);

async function fake(path: string, body: string) {
  await writeFile(path, body);
  await chmod(path, 0o755);
}

describe.skipIf(!hasJq)("scripts/mac-server.sh", () => {
  beforeAll(async () => {
    dir = await realpath(await mkdtemp(join(tmpdir(), "canopy-macserver-")));
    root = join(dir, "checkout");
    home = join(dir, "home");
    for (const sub of ["scripts", "bin", "rust/target/release"]) await mkdir(join(root, sub), { recursive: true });
    await mkdir(join(home, ".cargo", "bin"), { recursive: true });
    for (const name of ["mac-server.sh", "canopy-runtime"]) {
      await copyFile(join(SCRIPTS, name), join(root, "scripts", name));
      await chmod(join(root, "scripts", name), 0o755);
    }
    ENTRY = join(root, "bin", "canopy.ts");
    RS = join(root, "rust", "target", "release", "canopy-rs");
    await writeFile(ENTRY, "");
    await fake(join(dir, "bun"), FAKE);
    await fake(RS, FAKE);
    await fake(join(home, ".cargo", "bin", "cargo"), CARGO);
  });
  afterAll(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  test("the keys file's CANOPY_ names reach the server, beside what launchd set", async () => {
    const r = await run({ providers: { canopy: { env: { CANOPY_VOICE_KEY: "sk_voice", CANOPY_LIVE_KEY: "sk-live" } } } });
    expect(r.code).toBe(0);
    expect(r.lines).toEqual([
      "ARGS canopy-rs ui /somewhere --port 7850",
      `CANOPY_KEYS_FILE=${join(dir, "keys.json")}`,
      "CANOPY_LIVE_KEY=sk-live",
      "CANOPY_PUBLIC_ORIGIN=https://set.by.launchd",
      "CANOPY_VOICE_KEY=sk_voice",
    ]);
  });

  test("the log names what was loaded and never a value", async () => {
    const r = await run({ providers: { canopy: { env: { CANOPY_VOICE_KEY: "sk_voice", CANOPY_LIVE_KEY: "sk-live" } } } });
    expect(r.stderr).toContain("CANOPY_VOICE_KEY");
    expect(r.stderr).toContain("CANOPY_LIVE_KEY");
    expect(r.stderr).not.toContain("sk_voice");
    expect(r.stderr).not.toContain("sk-live");
  });

  test("a value arrives as written, whatever is in it", async () => {
    const r = await run({ providers: { canopy: { env: { CANOPY_VOICE_KEY: AWKWARD } } } });
    expect(r.code).toBe(0);
    expect(r.lines).toContain(`CANOPY_VOICE_KEY=${AWKWARD}`);
  });

  test("only CANOPY_ names with text for a value are exported", async () => {
    const r = await run({
      providers: {
        canopy: {
          env: { LD_PRELOAD: "/tmp/x.dylib", "CANOPY_X; echo pwned": "1", CANOPY_NUMBER: 7, CANOPY_NULL: null, CANOPY_OK: "yes" },
        },
      },
    });
    expect(r.code).toBe(0);
    expect(r.lines.filter((l) => !l.startsWith("ARGS ") && !l.startsWith("CANOPY_KEYS_FILE=") && !l.startsWith("CANOPY_PUBLIC_ORIGIN="))).toEqual(["CANOPY_OK=yes"]);
    expect(r.lines.join("\n")).not.toContain("pwned");
  });

  test("no file, no canopy entry or a broken file starts the server without keys", async () => {
    for (const keys of [undefined, { providers: { github: { token: "t" } } }, "{ not json"]) {
      const r = await run(keys, ["ui"]);
      expect(r.code).toBe(0);
      expect(r.lines[0]).toBe("ARGS canopy-rs ui");
      expect(r.lines.some((l) => l.startsWith("CANOPY_VOICE_KEY="))).toBe(false);
    }
  });
  test("the Rust server is brought up to the checkout before it starts", async () => {
    await rm(join(home, "cargo-calls"), { force: true });
    const r = await run(undefined, ["ui"]);
    expect(r.code).toBe(0);
    expect(await cargoCalls()).toEqual(["cargo build --release --locked --quiet -p canopy-cli in rust"]);
    expect(r.lines[0]).toBe("ARGS canopy-rs ui");
  });

  test("a Rust build that fails starts the binary already there, and says so", async () => {
    await writeFile(join(home, "fail-cargo"), "");
    try {
      const r = await run(undefined, ["ui"]);
      expect(r.code).toBe(0);
      expect(r.stderr).toContain("the Rust build failed");
      expect(r.lines[0]).toBe("ARGS canopy-rs ui");
    } finally {
      await rm(join(home, "fail-cargo"), { force: true });
    }
  });

  test("CANOPY_RUNTIME=bun starts the TypeScript and builds no Rust", async () => {
    await rm(join(home, "cargo-calls"), { force: true });
    const r = await run({ providers: { canopy: { env: { CANOPY_VOICE_KEY: "sk_voice" } } } }, ["ui", "/somewhere"], { CANOPY_RUNTIME: "bun" });
    expect(r.code).toBe(0);
    expect(r.lines[0]).toBe(`ARGS bun ${ENTRY} ui /somewhere`);
    expect(r.lines).toContain("CANOPY_VOICE_KEY=sk_voice");
    expect(await cargoCalls()).toEqual([]);
  });

  test("with no binary built the TypeScript runs, and a runtime it does not know runs nothing", async () => {
    await rm(RS);
    try {
      const r = await run(undefined, ["ui"]);
      expect(r.code).toBe(0);
      expect(r.lines[0]).toBe(`ARGS bun ${ENTRY} ui`);
      expect(r.stderr).toContain("is not built; running the TypeScript");
    } finally {
      await fake(RS, FAKE);
    }
    const odd = await run(undefined, ["ui"], { CANOPY_RUNTIME: "deno" });
    expect(odd.code).toBe(2);
    expect(odd.lines).toEqual([""]);
  });

  test("canopy-runtime through a link on the PATH runs its own checkout's binary", async () => {
    const bin = join(dir, "local-bin");
    await mkdir(bin, { recursive: true });
    await symlink(join(root, "scripts", "canopy-runtime"), join(bin, "canopy"));
    const p = Bun.spawn([join(bin, "canopy"), "status"], { env: { PATH: `${dir}:${process.env["PATH"] ?? ""}` }, stdout: "pipe" });
    const [out, code] = await Promise.all([new Response(p.stdout).text(), p.exited]);
    expect(code).toBe(0);
    expect(out.split("\n")[0]).toBe("ARGS canopy-rs status");
  });

  test("what the server starts finds ~/.local/bin's canopy before the bun link copy", async () => {
    for (const sub of [".local/bin", ".bun/bin"]) {
      await mkdir(join(home, sub), { recursive: true });
      await fake(join(home, sub, "canopy"), "#!/bin/sh\n");
    }
    await fake(RS, `#!/bin/sh\necho "CANOPY $(command -v canopy)"\n`);
    try {
      // the plist's order: ~/.bun/bin before ~/.local/bin
      const r = await run(undefined, ["ui"], { PATH: `${home}/.bun/bin:${home}/.local/bin:${dir}:${process.env["PATH"] ?? ""}` });
      expect(r.code).toBe(0);
      expect(r.lines).toEqual([`CANOPY ${home}/.local/bin/canopy`]);
    } finally {
      await fake(RS, FAKE);
      for (const sub of [".local/bin", ".bun/bin"]) await rm(join(home, sub, "canopy"), { force: true });
    }
  });
});
