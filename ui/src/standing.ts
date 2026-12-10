/** The page's words for standing managers (FR-089): a row's facts, the
 *  repos to pick from, a memory version's line, and the lines that wait on
 *  Eric where no goal is going. Pure: the records and rules themselves are
 *  src/core/standing.ts. */

import { liveGoal, STANDING_LIMITS, type ManagerGoal, type MemoryVersion, type StandingManager } from "../../src/core/standing";
import type { Repo } from "../../src/core/types";
import { plainOf } from "./registry";

const plural = (n: number, w: string): string => `${n} ${w}${n === 1 ? "" : "s"}`;

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** "just now", "5 minutes ago", "3 hours ago", "2 days ago" */
export function agoWords(ms: number): string {
  const t = Math.max(0, ms);
  if (t < MINUTE) return "just now";
  if (t < HOUR) return `${plural(Math.floor(t / MINUTE), "minute")} ago`;
  if (t < DAY) return `${plural(Math.floor(t / HOUR), "hour")} ago`;
  return `${plural(Math.floor(t / DAY), "day")} ago`;
}

/** "3 goals, last 2 days ago" by the newest goal's start, or "no goals yet" */
export function goalsWords(goals: readonly ManagerGoal[], now: number): string {
  const last = goals[0];
  if (!last) return "no goals yet";
  return `${plural(goals.length, "goal")}, last ${agoWords(now - last.startedAt)}`;
}

/** "12 lines remembered", or "nothing remembered" */
export const memoryWords = (lines: number): string => (lines > 0 ? `${plural(lines, "line")} remembered` : "nothing remembered");

/** A manager's repos as the page names them: each repo's name when the
 *  store knows it, else its id as the backend knows it. */
export function repoWords(ids: readonly string[], repos: readonly Repo[]): string {
  return ids.map((id) => repos.find((r) => r.id === id)?.name ?? plainOf(id)).join(", ");
}

const pad2 = (n: number): string => String(n).padStart(2, "0");

/** "2026-12-08", local */
export function localDate(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
}

/** "2026-12-08 14:05", local */
export function localStamp(ms: number): string {
  const d = new Date(ms);
  return `${localDate(ms)} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

/** who made a version: "eric", or "eric, from version 5" on an undo or a restore */
export const versionBy = (v: Pick<MemoryVersion, "by" | "from">): string => (v.from === undefined ? v.by : `${v.by}, from version ${v.from}`);

/** "1 character", "4200 characters" */
export const charsWords = (n: number): string => plural(n, "character");

/** One repo in the form's checklist: its qualified id and the name shown. */
export interface RepoRow {
  id: string;
  name: string;
}

/** The checklist under the form: the backend's repos a manager can name
 *  (`choices`, goalRepoChoices' list), then any it already names that are
 *  not among them (a repo gone from the scan), so an edit never drops one
 *  unseen. A filter keeps the rows whose name or id holds it, without
 *  regard to case. */
export function repoRows(choices: readonly Repo[], kept: readonly string[], filter: string): RepoRow[] {
  const rows: RepoRow[] = choices.map((r) => ({ id: r.id, name: r.name }));
  for (const id of kept) if (!rows.some((r) => r.id === id)) rows.push({ id, name: plainOf(id) });
  const q = filter.trim().toLowerCase();
  return q === "" ? rows : rows.filter((r) => r.name.toLowerCase().includes(q) || plainOf(r.id).toLowerCase().includes(q));
}

/** the checklist takes a filter box past this many repos */
export const FILTER_PAST = 12;

/** Why the form cannot save its repos, or null: none ticked, or past the limit. */
export function reposWhy(picked: number): string | null {
  if (picked === 0) return "tick a repo or more";
  if (picked > STANDING_LIMITS.repos) return `a standing manager names ${STANDING_LIMITS.repos} repos at most`;
  return null;
}

/** whether two lists of repo ids hold the same repos, in any order */
export const sameRepos = (a: readonly string[], b: readonly string[]): boolean => a.length === b.length && a.every((id) => b.includes(id));

/** The managers whose proposed lines wait on Eric with no goal of theirs
 *  going, each as its count: a live goal's lines are needs in that goal
 *  already (managerRows), so these are the rest, for the nav badge. */
export function idleLines(managers: readonly StandingManager[]): { waiting: number }[] {
  return managers.filter((m) => m.proposed.length > 0 && !liveGoal(m)).map((m) => ({ waiting: m.proposed.length }));
}
