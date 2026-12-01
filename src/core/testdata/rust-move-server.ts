/** Runs move.test.ts against the Rust HTTP server using the same scratch
 *  checkouts, transcript and tmux shell as its normal Bun fixture. */
import { constants } from "node:fs";
import { copyFile, mkdir, rename, symlink, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

export const useRustMoveServer = process.env["CANOPY_RUST_MOVE_IT"] === "1";

/** The in-process Bun fixture reads CANOPY_PEERS_JSON at each request.
 *  A separate Rust process reads the same choices from its config file.
 *  Its named peers resolve to the test's local Git transport. */
export async function setMovePeers(scratch: string, raw: string | undefined): Promise<void> {
  if (raw === undefined) delete process.env["CANOPY_PEERS_JSON"];
  else process.env["CANOPY_PEERS_JSON"] = raw;
  if (!useRustMoveServer || raw === undefined) return;
  const peers = JSON.parse(raw) as { peers: { name: string; alias: string | null }[] };
  for (const peer of peers.peers) peer.alias = peer.name;
  const dir = join(scratch, "config");
  await mkdir(dir, { recursive: true });
  const temp = join(dir, "move-peers.tmp");
  await writeFile(temp, JSON.stringify(peers));
  await rename(temp, join(dir, "config.json"));
}

export async function rustMoveServer(scratch: string, root: string): Promise<{ port: number; stop: () => Promise<void> }> {
  const bin = join(scratch, "bin");
  const home = join(scratch, "home");
  await mkdir(home);
  const tmux = Bun.which("tmux");
  if (tmux) await symlink(tmux, join(bin, "tmux"));
  await writeFile(join(home, ".gitconfig"),
    `[url "file://${scratch}/"]\n\tinsteadOf = src:${scratch}/\n\tinsteadOf = mini:${scratch}/\n`);
  const probe = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => new Response() });
  const port = probe.port!;
  await probe.stop(true);
  const project = resolve(import.meta.dir, "../../..");
  // Cargo may relink the build while the suite runs. Give this server its own executable.
  const executable = join(scratch, "canopy-server");
  await copyFile(join(project, "rust/target/debug/canopy-server"), executable, constants.COPYFILE_FICLONE);
  const process = Bun.spawn([executable,
    root, "--port", String(port), "--web", join(project, "dist/web")], {
    env: {
      HOME: home, PATH: `${bin}:/usr/bin:/bin`, SHELL: join(bin, "shell"),
      CANOPY_CONFIG_DIR: join(scratch, "config"), CODEX_HOME: join(scratch, "codex"),
      CLAUDE_CONFIG_DIR: join(scratch, "claude"), GIT_CONFIG_NOSYSTEM: "1", GIT_ALLOW_PROTOCOL: "file",
      CANOPY_NO_DESKTOP: "1", CANOPY_LOOPBACK_AUTH: "1", CANOPY_AGENT_SCAN: "0", CANOPY_PREVIEW_PORTS: "0",
      CANOPY_TAILCHAN_URL: "off",
    },
    stdout: "ignore", stderr: Bun.file(join(scratch, "server.log")),
  });
  let stopping = false;
  void process.exited.then(code => {
    if (!stopping) console.error(`Rust move fixture exited ${code} (${process.signalCode ?? "no signal"})`);
  });
  const stop = async (): Promise<void> => {
    stopping = true;
    process.kill();
    await process.exited;
  };
  try {
    const deadline = Date.now() + 60_000;
    while (Date.now() < deadline && process.exitCode === null) {
      const ready = await fetch(`http://127.0.0.1:${port}/api/tree`).then(r => r.ok, () => false);
      if (ready) {
        const about = await fetch(`http://127.0.0.1:${port}/api/about`).then(r => r.json()) as { bun: string };
        if (!about.bun.startsWith("rust ")) throw new Error(`Expected a Rust HTTP server, got ${about.bun}`);
        console.info(`Shell move reference suite using ${about.bun}`);
        return { port, stop };
      }
      await Bun.sleep(50);
    }
    throw new Error(`Rust move fixture failed to start: ${await Bun.file(join(scratch, "server.log")).text()}`);
  } catch (error) {
    await stop();
    throw error;
  }
}
