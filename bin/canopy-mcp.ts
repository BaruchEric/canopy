#!/usr/bin/env bun
/** The shells container's canopy launcher runs only the MCP server, and this
 *  file hands it to canopy-rs (`canopy-rs mcp`). In compose the canopy
 *  service bundles this file into /config/bin and puts canopy-rs beside it at
 *  each start; in a checkout, canopy-rs is the release build under rust/.
 *  The shells image runs `bun /config/bin/canopy-mcp.js`, so this stays a
 *  bun file: changing the launcher would rebuild the shells image and drop
 *  every shell (docs/deploy.md). */
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";

const fail = (message: string): never => {
  console.error(message);
  process.exit(1);
};

const [word, ...rest] = process.argv.slice(2);
if (word !== "mcp") fail("canopy's CLI is not in the shells container; only canopy mcp runs here. Use the page or the API for the rest.");
const here = dirname(Bun.main);
const rs = [join(here, "canopy-rs"), join(here, "..", "rust", "target", "release", "canopy-rs")].find((p) => existsSync(p));
if (rs === undefined) fail(`canopy mcp: no canopy-rs beside ${here} or in rust/target/release; the canopy service puts one in /config/bin when it starts`);
const child = Bun.spawn([rs as string, "mcp", ...rest], { stdio: ["inherit", "inherit", "inherit"] });
for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"] as const) process.on(signal, () => child.kill(signal));
const code = await child.exited;
process.exit(child.signalCode === null ? code : 1);
