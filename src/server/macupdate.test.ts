import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const SCRIPT = join(import.meta.dir, "../../scripts/mac-update");

/** what the update asks cargo for */
const CARGO = "cargo build --release --locked -p canopy-cli";

let dir = "";
let home = "";
let origin = "";
let checkout = "";

const GIT_ENV = {
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@localhost",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@localhost",
  GIT_CONFIG_NOSYSTEM: "1",
};

async function git(cwd: string, ...args: string[]): Promise<string> {
  const p = Bun.spawn(["git", "-c", "init.defaultBranch=main", ...args], { cwd, env: { ...GIT_ENV, HOME: home, PATH: process.env["PATH"] ?? "" }, stdout: "pipe", stderr: "pipe" });
  const [out, err, code] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text(), p.exited]);
  if (code !== 0) throw new Error(`git ${args.join(" ")}: ${err}`);
  return out.trim();
}

/** a commit on origin's main that writes each file */
async function commitOnOrigin(files: Record<string, string>): Promise<string> {
  for (const [name, text] of Object.entries(files)) {
    await mkdir(join(origin, name, ".."), { recursive: true });
    await writeFile(join(origin, name), text);
  }
  await git(origin, "add", "-A");
  await git(origin, "commit", "-qm", `change ${Object.keys(files).join(" ")}`);
  return git(origin, "rev-parse", "HEAD");
}

const run = async (request: string, extra: Record<string, string> = {}) => {
  const p = Bun.spawn(["sh", SCRIPT], {
    env: { ...GIT_ENV, HOME: home, PATH: process.env["PATH"] ?? "", CANOPY_MAC_ROOT: checkout, CANOPY_MAC_WAIT: "2", CANOPY_MAC_KEYWAIT: "1", SSH_ORIGINAL_COMMAND: request, ...extra },
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr, code] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text(), p.exited]);
  return { stdout, stderr, code };
};

/** what the fakes were asked to do, in order */
const calls = async () => ((await readFile(join(home, "calls"), "utf8").catch(() => "")).trim().split("\n").filter(Boolean));
const serve = (sha: string) => writeFile(join(home, "running"), sha);
/** a page in `dir`'s dist/web built from its HEAD, as the build leaves it */
const built = async (dir: string) => {
  await mkdir(join(dir, "dist", "web", "assets"), { recursive: true });
  await writeFile(join(dir, "dist", "web", "index.html"), "");
  await writeFile(join(dir, "dist", "web", "assets", "index-a1.js"), `var b={commit:\`${await git(dir, "rev-parse", "HEAD")}\`};\n`);
};

// The fakes sit in ~/.cargo/bin and ~/.bun/bin, the first places on the
// PATH the script sets, so a real cargo or bun never answers. cargo notes
// its build and says it compiled when ~/compiles is there. curl answers /api/about
// with the commit in ~/running; launchctl's restart makes the server run
// the checkout's HEAD; bun's build writes dist/web/index.html and a bundle
// that names the commit it was built from, as vite.config.ts stamps it.
const FAKES: Record<string, string> = {
  bun: `#!/bin/sh
echo "bun $*" >> "$HOME/calls"
if [ "$1 $2" = "run build" ]; then
  [ ! -f "$HOME/fail-build" ] || { echo "the build broke"; exit 1; }
  mkdir -p dist/web/assets && : > dist/web/index.html
  printf 'var b={commit:\x60%s\x60};\n' "$(git rev-parse HEAD)" > dist/web/assets/index-a1.js
fi
`,
  cargo: `#!/bin/sh
echo "cargo $*" >> "$HOME/calls"
[ ! -f "$HOME/fail-cargo" ] || { echo "error: the Rust broke" >&2; exit 101; }
[ ! -f "$HOME/compiles" ] || echo "   Compiling canopy-cli v0.2.0" >&2
`,
  curl: `#!/bin/sh
case "$*" in
*/api/secrets*)
  cat > "$HOME/secrets-header"
  [ -s "$HOME/lock" ] || exit 22
  printf '{"ok":true,"lock":"%s"}' "$(cat "$HOME/lock")"
  exit 0 ;;
esac
[ -s "$HOME/running" ] || exit 7
printf '{"version":"0.2.0","commit":"%s","dirty":false}' "$(cat "$HOME/running")"
`,
  launchctl: `#!/bin/sh
echo "launchctl $*" >> "$HOME/calls"
[ -f "$HOME/stays-down" ] || git -C "$CANOPY_MAC_ROOT" rev-parse HEAD > "$HOME/running"
`,
};

describe("scripts/mac-update", () => {
  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "canopy-macupdate-"));
    home = join(dir, "home");
    origin = join(dir, "origin");
    checkout = join(dir, "checkout");
    await mkdir(join(home, ".bun", "bin"), { recursive: true });
    await mkdir(join(home, ".cargo", "bin"), { recursive: true });
    for (const [name, body] of Object.entries(FAKES)) {
      const at = join(home, name === "cargo" ? ".cargo" : ".bun", "bin", name);
      await writeFile(at, body);
      await chmod(at, 0o755);
    }
    await mkdir(origin);
    await git(origin, "init", "-q");
    await commitOnOrigin({ "package.json": "{}\n", "bun.lock": "lock 1\n", "src/server.ts": "one\n", "ui/page.tsx": "one\n", "rust/Cargo.toml": "[workspace]\n", ".gitignore": "dist/\n" });
    await git(dir, "clone", "-q", origin, checkout);
  });
  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  test("a request other than status or update runs nothing", async () => {
    for (const request of ["rm -rf /", "update; reboot", "status now", "update abc1234 more", ""]) {
      const r = await run(request);
      expect(r.code).toBe(2);
      expect(r.stderr).toMatch(/refused|commit hash/);
    }
    expect(await calls()).toEqual([]);
  });

  test("status names the checkout and what the server runs", async () => {
    const head = await git(checkout, "rev-parse", "HEAD");
    await serve(head);
    const r = await run("status");
    expect(r.code).toBe(0);
    expect(r.stdout).toContain(`checkout  ${head.slice(0, 7)}`);
    expect(r.stdout).toContain(`running   ${head.slice(0, 7)}`);
    await rm(join(home, "running"));
    expect((await run("status")).stdout).toContain("nothing answers on :7850");
  });

  test("a page-only change is pulled and built, and the server keeps running", async () => {
    const old = await git(checkout, "rev-parse", "HEAD");
    await serve(old);
    const next = await commitOnOrigin({ "ui/page.tsx": "two\n", "docs/notes.md": "two\n" });
    const r = await run(`update ${next}`);
    expect(r.code).toBe(0);
    expect(await git(checkout, "rev-parse", "HEAD")).toBe(next);
    expect(r.stdout).toContain(`pulled    ${old.slice(0, 7)}..${next.slice(0, 7)}`);
    expect(r.stdout).toContain("no restart");
    expect(await calls()).toEqual(["bun run build", CARGO]);
  });

  test("a server change restarts the launchd agent and waits for the new commit", async () => {
    await serve(await git(checkout, "rev-parse", "HEAD"));
    const next = await commitOnOrigin({ "src/server.ts": "two\n" });
    const r = await run("update");
    expect(r.code).toBe(0);
    expect(await calls()).toEqual(["bun run build", CARGO, expect.stringMatching(/^launchctl kickstart -k gui\/\d+\/ca\.beric\.canopy-server$/)]);
    expect(r.stdout).toContain(`restarted on ${next.slice(0, 7)} (its code changed since`);
    expect(r.stdout).toContain("secrets   unread after the restart");
  });

  test("after a restart it says what the server tells of the secrets key, sending the CLI's token", async () => {
    const config = join(home, ".config", "canopy");
    await mkdir(config, { recursive: true });
    await writeFile(join(config, "token-127.0.0.1-7850"), "tok-1\n");
    for (const [lock, line] of [
      ["open", "secrets   open (its passphrase is kept in the login Keychain)"],
      ["locked", "secrets   locked until canopy secrets unlock on the Mac"],
      ["none", "secrets   no key on this Mac"],
    ] as const) {
      await writeFile(join(home, "lock"), lock);
      await serve(await git(checkout, "rev-parse", "HEAD"));
      await commitOnOrigin({ "src/server.ts": `${lock}\n` });
      const r = await run("update");
      expect(r.code).toBe(0);
      expect(r.stdout).toContain(line);
      expect(await readFile(join(home, "secrets-header"), "utf8")).toBe("X-Canopy-Token: tok-1\n");
    }
  });

  test("a server behind an earlier page-only pull restarts only when its code is behind too", async () => {
    const first = await git(checkout, "rev-parse", "HEAD");
    await serve(first);
    await commitOnOrigin({ "src/server.ts": "two\n" });
    await git(checkout, "pull", "-q", "--ff-only");
    await built(checkout);
    // the checkout moved past the server by hand and was built; nothing new on origin
    const r = await run("update");
    expect(r.code).toBe(0);
    expect(r.stdout).toContain("already at");
    expect(await calls()).toEqual([CARGO, expect.stringMatching(/^launchctl kickstart/)]);
  });

  test("a checkout something else moved past its build is built, though the update pulls nothing", async () => {
    // peer sync fast-forwards the Mac's clone without building: on
    // 2026-11-23 the Mac's checkout sat at a page-only commit while its
    // server kept serving the page from the commit before
    await built(checkout);
    await serve(await git(checkout, "rev-parse", "HEAD"));
    await commitOnOrigin({ "ui/page.tsx": "two\n" });
    await git(checkout, "pull", "-q", "--ff-only");
    const r = await run("update");
    expect(r.code).toBe(0);
    expect(r.stdout).toContain("already at");
    expect(r.stdout).toContain("built     the page");
    expect(r.stdout).toContain("no restart");
    // what moved since the last build is not known, so it installs first
    expect(await calls()).toEqual(["bun install --frozen-lockfile", "bun run build", CARGO]);
    // and once built, a second update has nothing to do: cargo is asked,
    // finds nothing to compile, and says nothing
    expect((await run("update")).stdout).not.toContain("built");
    expect(await calls()).toEqual(["bun install --frozen-lockfile", "bun run build", CARGO, CARGO]);
  });

  test("a test file alone is no reason to restart", async () => {
    await serve(await git(checkout, "rev-parse", "HEAD"));
    await commitOnOrigin({ "src/server.test.ts": "one\n" });
    const r = await run("update");
    expect(r.code).toBe(0);
    expect(r.stdout).toContain("no restart");
  });

  test("a new lockfile installs before the build", async () => {
    await serve(await git(checkout, "rev-parse", "HEAD"));
    await commitOnOrigin({ "bun.lock": "lock 2\n" });
    const r = await run("update");
    expect(r.code).toBe(0);
    expect((await calls()).slice(0, 2)).toEqual(["bun install --frozen-lockfile", "bun run build"]);
  });

  test("a server that does not answer is started", async () => {
    const r = await run("update");
    expect(r.code).toBe(0);
    expect(r.stdout).toContain("nothing answered on :7850");
    expect(await calls()).toContainEqual(expect.stringMatching(/^launchctl kickstart/));
  });

  test("a server that does not come back is an error, not a success", async () => {
    await writeFile(join(home, "stays-down"), "");
    const r = await run("update");
    expect(r.code).toBe(2);
    expect(r.stderr).toContain("did not answer");
  });

  test("an expected commit other than origin's main is refused before anything moves", async () => {
    const head = await git(checkout, "rev-parse", "HEAD");
    await commitOnOrigin({ "src/server.ts": "two\n" });
    const r = await run(`update ${head}`);
    expect(r.code).toBe(2);
    expect(r.stderr).toContain("push first");
    expect(await git(checkout, "rev-parse", "HEAD")).toBe(head);
    expect(await calls()).toEqual([]);
  });

  test("a checkout with uncommitted changes, on another branch, or ahead of origin is left alone", async () => {
    await commitOnOrigin({ "src/server.ts": "two\n" });
    await writeFile(join(checkout, "src/server.ts"), "mine\n");
    expect((await run("update")).stderr).toContain("uncommitted changes");
    await git(checkout, "checkout", "-q", "--", "src/server.ts");

    await git(checkout, "checkout", "-qb", "side");
    expect((await run("update")).stderr).toContain("on side, not main");
    await git(checkout, "checkout", "-q", "main");

    await writeFile(join(checkout, "ui/page.tsx"), "local\n");
    await git(checkout, "commit", "-qam", "local only");
    const r = await run("update");
    expect(r.code).toBe(2);
    expect(r.stderr).toContain("commits origin's main lacks");
    expect(await calls()).toEqual([]);
  });

  test("a failed build stops before any restart", async () => {
    await serve(await git(checkout, "rev-parse", "HEAD"));
    await writeFile(join(home, "fail-build"), "");
    await commitOnOrigin({ "src/server.ts": "two\n" });
    const r = await run("update");
    expect(r.code).toBe(2);
    expect(r.stderr).toContain("the build broke");
    expect(r.stderr).toContain("the server still runs what it ran");
    expect(await calls()).toEqual(["bun run build"]);
  });

  test("the lock leaves with the run, and a second run waits on no stale lock", async () => {
    await serve(await git(checkout, "rev-parse", "HEAD"));
    expect((await run("update")).code).toBe(0);
    expect(existsSync(join(home, ".cache", "canopy-mac-update.lock"))).toBe(false);
    await mkdir(join(home, ".cache", "canopy-mac-update.lock"), { recursive: true });
    const r = await run("update");
    expect(r.code).toBe(2);
    expect(r.stderr).toContain("another update is running");
  });
  test("a Rust change builds the binary and restarts; a Rust test alone does not restart", async () => {
    await serve(await git(checkout, "rev-parse", "HEAD"));
    await writeFile(join(home, "compiles"), "");
    await commitOnOrigin({ "rust/crates/canopy-cli/src/main.rs": "two\n" });
    const r = await run("update");
    expect(r.code).toBe(0);
    expect(r.stdout).toContain("built     the Rust server");
    expect(await calls()).toEqual(["bun run build", CARGO, expect.stringMatching(/^launchctl kickstart/)]);
    await commitOnOrigin({ "rust/crates/canopy-cli/tests/verbs.rs": "two\n" });
    expect((await run("update")).stdout).toContain("no restart");
  });

  test("a failed Rust build stops before any restart", async () => {
    await serve(await git(checkout, "rev-parse", "HEAD"));
    await writeFile(join(home, "fail-cargo"), "");
    await commitOnOrigin({ "src/server.ts": "two\n" });
    const r = await run("update");
    expect(r.code).toBe(2);
    expect(r.stderr).toContain("the Rust broke");
    expect(r.stderr).toContain("the Rust build failed; the server still runs what it ran");
    expect(await calls()).toEqual(["bun run build", CARGO]);
  });

  test("CANOPY_RUNTIME=bun builds no Rust", async () => {
    await serve(await git(checkout, "rev-parse", "HEAD"));
    await commitOnOrigin({ "ui/page.tsx": "two\n" });
    const r = await run("update", { CANOPY_RUNTIME: "bun" });
    expect(r.code).toBe(0);
    expect(await calls()).toEqual(["bun run build"]);
  });
});
