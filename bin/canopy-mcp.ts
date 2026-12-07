#!/usr/bin/env bun
/** The shells container's canopy launcher supports only the MCP server.
 *  In compose the canopy service puts canopy-rs beside this bundle in
 *  /config/bin at each start, and `canopy mcp` goes to it; without one (the
 *  Bun rollback, or this file in a checkout) the TypeScript serves. */
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { mcpCommand } from "../src/cli/mcp";

const fail = (message: string): never => {
  console.error(message);
  process.exit(1);
};

const [word, ...rest] = process.argv.slice(2);
if (word !== "mcp") fail("canopy's CLI is not in the shells container; only canopy mcp runs here. Use the page or the API for the rest.");
const rs = join(dirname(Bun.main), "canopy-rs");
if (existsSync(rs)) {
  const child = Bun.spawn([rs, "mcp", ...rest], { stdio: ["inherit", "inherit", "inherit"] });
  for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"] as const) process.on(signal, () => child.kill(signal));
  const code = await child.exited;
  process.exit(child.signalCode === null ? code : 1);
}
await mcpCommand(rest, { fail }).catch((err: unknown) => fail(err instanceof Error ? err.message : String(err)));
