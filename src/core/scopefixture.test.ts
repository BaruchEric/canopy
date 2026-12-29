import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { SCOPE_FIXTURE, scopeFixture } from "../../scripts/scope-fixture";

test("the kept scope.json is what the wall in scope.ts answers now", () => {
  const kept = readFileSync(SCOPE_FIXTURE, "utf8");
  const now = scopeFixture();
  const nowLines = now.split("\n");
  expect(nowLines.length).toBeGreaterThan(1500);
  if (kept === now) return;
  // the file keeps a row to a line, so name a few of the lines that differ:
  // a plain compare would print all of it
  const keptLines = kept.split("\n");
  const had = new Set(keptLines);
  const has = new Set(nowLines);
  const differing = [...nowLines.filter((l) => !had.has(l)), ...keptLines.filter((l) => !has.has(l))];
  const such = differing.slice(0, 3).map((l) => (l.length > 140 ? `${l.slice(0, 140)}...` : l));
  throw new Error(`scope.json is stale, run bun run scope-fixture, then cargo test -p canopy-core --test scope_parity: ${differing.length} lines differ, such as\n${such.join("\n")}`);
});
