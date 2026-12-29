import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { NEEDS_FIXTURE, needsFixture } from "../../scripts/needs-fixture";

/** The rows of a fixture's text by path; text that is not a fixture has none. */
const rowsOf = (text: string): Map<string, string> => {
  const rows = new Map<string, string>();
  const parsed: unknown = JSON.parse(text);
  if (typeof parsed !== "object" || parsed === null || !("table" in parsed) || !Array.isArray(parsed.table)) return rows;
  for (const row of parsed.table) {
    if (Array.isArray(row) && typeof row[0] === "string" && typeof row[1] === "string") rows.set(row[0], row[1]);
  }
  return rows;
};

test("the kept needs.json is what the rules in callers.ts give now", () => {
  const kept = readFileSync(NEEDS_FIXTURE, "utf8");
  const now = needsFixture();
  // the rows first, by path: a plain compare would print all 6,000 of them
  const keptRows = rowsOf(kept);
  const nowRows = rowsOf(now);
  const differing = [...new Set([...keptRows.keys(), ...nowRows.keys()])].filter((p) => keptRows.get(p) !== nowRows.get(p));
  expect(nowRows.size).toBeGreaterThan(6000);
  if (differing.length > 0) {
    throw new Error(`needs.json is stale, run bun run needs-fixture: ${differing.length} paths differ, such as ${differing.slice(0, 5).join(" ")}`);
  }
  // a boolean, so a difference elsewhere does not print the whole line either
  expect(kept === now, "needs.json differs outside its rows, run bun run needs-fixture").toBe(true);
});
