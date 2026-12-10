/** A standing manager per project (FR-089;
 *  docs/superpowers/specs/2026-12-09-standing-manager-design.md): the records
 *  the server sends, the limits, and the pure rules the page uses on them. A
 *  standing manager is a named record on one backend, not a process: a set
 *  of that backend's repos, a memory Eric keeps, the lines a goal proposed
 *  for it, and the goals run under it. Browser-safe: the UI imports the
 *  types and the words; the server half is canopy-core's `standing.rs`,
 *  whose `LIMITS` holds the same numbers as `STANDING_LIMITS`.
 *
 *  Characters are counted and cut by code point, as Rust's `chars()` counts
 *  them, so a text the page passes is one the server takes and a cut never
 *  splits an emoji. */

/** A memory line a goal proposed, waiting for Eric to keep or drop it. */
export interface MemoryProposal {
  /** `p` and a number the manager counts up */
  id: string;
  text: string;
  at: number;
  /** the goal's run that proposed it */
  run: string;
}

/** One goal run under a standing manager. A goal with no `endedAt` is live. */
export interface ManagerGoal {
  run: string;
  /** the goal's first line, cut to `STANDING_LIMITS.goalLine` */
  goal: string;
  startedAt: number;
  endedAt?: number;
  /** the run's cards counted by state when it ended */
  cards?: Record<string, number>;
}

/** `GET /api/managers` and the `managers` event: one record of the list. */
export interface StandingManager {
  /** `m-` and eight base32 characters */
  id: string;
  name: string;
  /** repo ids on this backend */
  repos: string[];
  createdAt: number;
  updatedAt: number;
  /** `version` is 0 and `updatedAt` null while the memory has never been
   *  written; `lines` counts the lines that are not blank */
  memory: { chars: number; lines: number; version: number; updatedAt: number | null };
  /** oldest first */
  proposed: MemoryProposal[];
  /** newest first */
  goals: ManagerGoal[];
}

/** One kept text of a memory, without the text. */
export interface MemoryVersion {
  /** counts up from 1 and is never reused */
  n: number;
  at: number;
  /** the caller's name or kind, `manager` for a kept proposal, `file` for a hand edit */
  by: string;
  chars: number;
  /** the text's first line that is not blank, cut to 120 characters */
  first: string;
  /** on an undo or a restore, the version whose text was brought back */
  from?: number;
}

/** `GET /api/managers/memory`: the text and its versions, newest first. */
export interface ManagerMemory {
  id: string;
  text: string;
  version: number;
  versions: MemoryVersion[];
  /** the memory file on the backend, which Eric may also edit by hand */
  path: string;
}

/** The status digest, for a person (`GET /api/managers/status`) and for a
 *  goal's token (`GET /api/coordinator/status`). */
export interface ManagerStatus {
  text: string;
  at: number;
  /** the standing manager whose repos it covers, when there is one */
  manager?: { id: string; name: string };
}

/** The limits table of the spec. A name is 1 to `name` characters and a
 *  manager names 1 to `repos` repos; the rest are maximums. */
export const STANDING_LIMITS = {
  /** standing managers on one backend */
  managers: 30,
  /** characters in a name, trimmed */
  name: 60,
  /** repos one manager names */
  repos: 20,
  /** characters in the memory */
  memory: 16000,
  /** characters in one proposed line */
  proposal: 400,
  /** proposed lines waiting at once */
  proposed: 10,
  /** memory versions kept, the oldest dropped */
  versions: 30,
  /** goals kept, the oldest dropped */
  goals: 50,
  /** characters of a goal's first line */
  goalLine: 160,
} as const;

/** how many characters a text holds, by code point */
export const charCount = (text: string): number => [...text].length;

const linesOf = (text: string): string[] => text.split(/\r?\n/);

/** how many lines of a text are not blank */
export const memoryLines = (text: string): number => linesOf(text).filter((l) => l.trim() !== "").length;

/** a text's first line that is not blank, trimmed and cut to `max` characters; "" when every line is blank */
export function firstLine(text: string, max: number): string {
  const line = linesOf(text).find((l) => l.trim() !== "");
  return line === undefined ? "" : [...line.trim()].slice(0, Math.max(0, max)).join("");
}

const lineKey = (s: string): string => {
  const t = s.trim();
  return (t.startsWith("- ") ? t.slice(2) : t).trim().toLowerCase();
};

/** Whether two memory lines say the same thing: compared trimmed, without a
 *  leading `- `, and without regard to case, as the server compares a
 *  proposed line with the memory and the lines already waiting. */
export const sameLine = (a: string, b: string): boolean => lineKey(a) === lineKey(b);

/** the manager's goal that is going, or undefined; there is one at most */
export const liveGoal = (manager: Pick<StandingManager, "goals">): ManagerGoal | undefined => manager.goals.find((g) => g.endedAt === undefined);

/** The standing manager whose goals hold a run, or undefined. The run id is
 *  the server's, without the page's backend prefix. */
export const managerOfRun = <M extends Pick<StandingManager, "goals">>(managers: readonly M[], runId: string): M | undefined =>
  managers.find((m) => m.goals.some((g) => g.run === runId));

/** "4 done, 1 failed": a goal's cards by state, done first, then failed,
 *  then the other states by name. A state counted 0 is left out, and "no
 *  cards" stands for none. */
export function cardsWords(cards: Record<string, number> | undefined): string {
  const counted = Object.entries(cards ?? {}).filter(([, n]) => Number.isFinite(n) && n > 0);
  const rank = (state: string): number => (state === "done" ? 0 : state === "failed" ? 1 : 2);
  counted.sort(([a], [b]) => rank(a) - rank(b) || (a < b ? -1 : a > b ? 1 : 0));
  return counted.length === 0 ? "no cards" : counted.map(([state, n]) => `${n} ${state}`).join(", ");
}

/** Why a name is refused, or null, in the server's words and order
 *  (canopy-core's `check_name`). `others` are the other managers' names
 *  on the backend: leave out the one being renamed, so a rename that only
 *  changes its case passes. */
export function nameWhy(name: string, others: readonly string[]): string | null {
  const n = name.trim();
  if (n === "") return "write a name first";
  // a tab or a line break inside is a control character, as Rust's is_control counts them
  if (/\p{Cc}/u.test(n)) return "a name is one line";
  if (charCount(n) > STANDING_LIMITS.name) return `a name is ${STANDING_LIMITS.name} characters at most`;
  const key = n.toLowerCase();
  if (others.some((o) => o.trim().toLowerCase() === key)) return "another standing manager has that name";
  return null;
}

/** Why a memory text is refused, or null. An empty memory is a memory. */
export function memoryWhy(text: string): string | null {
  const over = charCount(text) - STANDING_LIMITS.memory;
  if (over <= 0) return null;
  return `the memory holds ${STANDING_LIMITS.memory} characters at most, and this is ${over} ${over === 1 ? "character" : "characters"} over`;
}
