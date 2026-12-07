#!/usr/bin/env bun
/** The TypeScript CLI was removed on 2026-12-06. A peer's ssh key on the Mac
 *  and on the mini forces `bun <checkout>/bin/canopy.ts peers gate --root dev`
 *  (README, "Peers"), so this file stays and hands every word to canopy-rs:
 *  the release build in this checkout, which scripts/mac-server.sh keeps
 *  built on the Mac and scripts/redeploy.sh copies out of the image on a
 *  compose host. A new key should name scripts/canopy-runtime instead. */
import { existsSync } from "node:fs";
import { join } from "node:path";

const checkout = join(import.meta.dir, "..");
const rs = join(checkout, "rust", "target", "release", "canopy-rs");
if (!existsSync(rs)) {
  console.error(`canopy: no ${rs}; build it with: cd rust && cargo build --release -p canopy-cli`);
  process.exit(127);
}
// a compose host's copy was built for the image's /app, so name this checkout
const env = { ...process.env, CANOPY_DIR: process.env.CANOPY_DIR || checkout };
const child = Bun.spawn([rs, ...process.argv.slice(2)], { stdio: ["inherit", "inherit", "inherit"], env });
for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"] as const) process.on(signal, () => child.kill(signal));
const code = await child.exited;
process.exit(child.signalCode === null ? code : 1);
