/**
 * Writes rust/crates/canopy-auth/tests/fixtures/needs.json: for every path the
 * rules in src/core/callers.ts name, in several spellings, the right each HTTP
 * method needs, with the path decoding cases, the lanes and the rights of each
 * kind of caller. The Rust table is checked against it row by row, so the two
 * tables cannot drift apart unseen.
 *
 * Run it after any change to the rules in src/core/callers.ts, together with
 * the same change in rust/crates/canopy-auth/src/rights.rs:
 *
 *   bun run needs-fixture            write the file
 *   bun run needs-fixture --check    write nothing, exit 1 when it is stale
 *
 * `cargo test -p canopy-auth` then proves the Rust table agrees.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { KIND_RIGHTS, LANES, needs, normalPath, type Right } from "../src/core/callers";

const ROOT = join(import.meta.dir, "..");
const CALLERS = join(ROOT, "src/core/callers.ts");
export const NEEDS_FIXTURE = join(ROOT, "rust/crates/canopy-auth/tests/fixtures/needs.json");

const CODE: Record<Right | "open", string> = { open: "o", read: "r", plan: "p", operate: "O", shell: "s", admin: "a", helper: "h" };
const METHODS = ["GET", "HEAD", "POST", "DELETE", "PATCH", "PUT", "OPTIONS"];

// spellings the literals in callers.ts do not give: the roots, doubled and
// encoded slashes, bad percent escapes, and names that only start like a route
const ODD = [
  "/", "", "/api", "/api/", "/api//", "//api/tree", "/api//tree", "/API/tree", "/api/tree/", "/api/runs?kept=1",
  "/library", "/library/", "/library//", "/library/index.html", "/library/ports", "/library/ping", "/library/manifest",
  "/library/api/dev/state", "/library/api/ports/state", "/library/api/files", "/api/library", "/api/library/", "/api/library/sync",
  "/api/library/sync/status", "/api/library/sync/", "/api/libraryx", "/libraryx", "/library/open", "/library/open;x", "/library//open",
  "/library/open%3Bx", "/library/open/", "/library/ports;x", "/library//ports", "/library/ports/", "/library/api%2Fdev%2Fstate",
  "/library/%70ing", "/library/ping%zz", "/library/ping%", "/library/ping%2", "/library/ping?x=1", "/library/caf%C3%A9",
  "/library/%E2%82", "/library/%ED%A0%80", "/api/term", "/api/term/", "/api/helper", "/api/helper/", "/api/events", "/api/auth",
  "/api/auth/", "/api/authx", "/api/runs/r-1a2b3c", "/api/runs/", "/api/runs", "/api/hooks/", "/api/hooks", "/api/sweep/",
  "/api/sweeping", "/api/clips/", "/api/café", "/api/\u{1F332}", "/assets/index-abc123.js", "/index.html", "/x/",
];

// routes the rules leave to the default right, so no quoted word in
// callers.ts names them. Their rows pin that default: a read stays a read
// and a write under them stays the admin's.
const MORE = ["managers/status"];

// the edges of normalPath's decoding
const NORMAL_CASES = [
  "/a", "/a;b", "/a?b", "/a;b?c", "/a?b;c", "//a//b///c", "/%61", "/%2F", "/%2f", "/%25", "/%zz", "/%", "/%a", "/%A",
  "/caf%C3%A9", "/café", "/%E2%82", "/%E2%82%AC", "/%ED%A0%80", "/%F4%90%80%80", "/%C0%AF", "/%80", "/%C3", "/%C3x",
  "/%C3é", "/%F0%9F%8C%B2", "/%00", "/a%3Bb", "/a%3Fb", ";x", "?x", "", "/", "///", "/a/%2F/b", "/%2F%2F", "/+%20",
];

function rows(): [string, string][] {
  // every quoted word in the rules is tried as a route, so a new rule gets its
  // rows without a list to keep here
  const literals = new Set<string>();
  for (const m of readFileSync(CALLERS, "utf8").matchAll(/"([^"\\\s]*)"/g)) literals.add((m[1] ?? "").replace(/\/\*$/, ""));
  for (const l of MORE) literals.add(l);
  const paths = new Set<string>();
  for (const l of literals) {
    for (const base of [`/api/${l}`, `/api/repos/${l}`, `/${l}`, `/library/${l}`]) {
      for (const v of [base, `${base}/`, `${base}/x`, `${base}x`, `${base}//`, `${base};x`, `${base}%2F`]) paths.add(v);
    }
  }
  for (const p of ODD) paths.add(p);
  return [...paths].sort().map((p) => [p, METHODS.map((m) => CODE[needs(m, p)]).join("")]);
}

function build(): { text: string; count: number } {
  const table = rows();
  const normal = NORMAL_CASES.map((p) => [p, normalPath(p)]);
  const lanes = Object.fromEntries(Object.entries(LANES).map(([kind, lane]) => [kind, [...lane]]));
  const text = `${JSON.stringify({ methods: METHODS, codes: CODE, table, normal, lanes, kindRights: KIND_RIGHTS })}\n`;
  return { text, count: table.length };
}

/** The exact text needs.json must hold for the rules as they are now. */
export function needsFixture(): string {
  return build().text;
}

if (import.meta.main) {
  const { text, count } = build();
  if (process.argv.includes("--check")) {
    if (readFileSync(NEEDS_FIXTURE, "utf8") === text) {
      console.log("needs.json is current");
    } else {
      console.log("needs.json is stale: run `bun run needs-fixture`");
      process.exit(1);
    }
  } else {
    writeFileSync(NEEDS_FIXTURE, text);
    console.log(`wrote needs.json, ${count} rows`);
  }
}
