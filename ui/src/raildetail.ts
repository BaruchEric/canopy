import { isBad } from "../../src/core/health";
import type { HealthCheck, LastCommit, RepoStatus, TaskInfo } from "../../src/core/types";
import type { HeadPart } from "./elsewhere";
import type { MapKind } from "./mapkind";
import type { RepoWord } from "./health";
import { STATUS_WORD } from "./tasks";
import { ago } from "./util";

/**
 * What each line of a wide panel's section column says after its name. The
 * column has the room a phone's row of tabs lacks, so a line there says what
 * its number counts, and says so when there is nothing. Null is a line whose
 * fact is not read yet. Tested in raildetail.test.ts.
 */

const count = (n: number, one: string): string => `${n} ${one}${n === 1 ? "" : "s"}`;

/** the changed files and the lines they add and remove, or a clean tree;
 *  what is not pushed is on the history line */
export function changesDetail(st: Pick<RepoStatus, "files" | "lines"> | null): HeadPart[] | null {
  if (!st) return null;
  if (st.files.length === 0) return [{ text: "clean", title: "Nothing changed since the last commit" }];
  const out: HeadPart[] = [{ text: count(st.files.length, "file"), title: count(st.files.length, "changed file") }];
  const title = "lines added and removed against HEAD, staged or not; new untracked files are not counted";
  if (st.lines && st.lines.added > 0) out.push({ text: `+${st.lines.added}`, cls: "n-add", title });
  if (st.lines && st.lines.deleted > 0) out.push({ text: `−${st.lines.deleted}`, cls: "n-del", title });
  return out;
}

/** the commits waiting to be pushed, then the last commit's age and subject */
export function historyDetail(st: { ahead: number; lastCommit: LastCommit | null } | null): string | null {
  if (!st) return null;
  if (!st.lastCommit) return "no commits";
  return [st.ahead > 0 ? `↑${st.ahead}` : "", ago(st.lastCommit.at), st.lastCommit.subject].filter(Boolean).join(" · ");
}

export const filesDetail = (n: number, truncated: boolean): string => (truncated ? `${n}+ files` : count(n, "file"));

export function tasksDetail(running: number, all: number): string {
  if (all === 0) return "none";
  return running > 0 ? `${running} of ${all} running` : count(all, "task");
}

/** the health head's words, with the check that is down named when it is the
 *  only one of several */
export function healthDetail(checks: readonly HealthCheck[], word: RepoWord | null): string {
  if (!word) return "no checks";
  const live = checks.filter((c) => c.state !== "off");
  const bad = live.filter(isBad);
  const only = bad.length === 1 && live.length > 1 ? bad[0] : undefined;
  return only ? `${only.label} down · 1 of ${live.length}` : word.text;
}

/** which of the maps the section shows, and its state once that is read */
export function mapDetail(kind: MapKind, head: string, read: boolean): string {
  if (head) return `${kind} · ${head}`;
  return read ? `${kind} · none yet` : kind;
}

/** the port on show, the ports the repo has up, or how its dev task stands */
export function previewDetail(port: number | null, up: number, dev: Pick<TaskInfo, "name" | "status"> | undefined, known: boolean): string | null {
  if (port !== null) return `:${port}`;
  if (up > 0) return `${count(up, "port")} up`;
  if (dev) return `${dev.name} ${STATUS_WORD[dev.status]}`;
  return known ? "no dev task" : null;
}

/** the launcher's jobs under way, else its builds; null builds are not read yet */
export function launchDetail(active: number, builds: number | null): string | null {
  if (active > 0) return `${active} going`;
  if (builds === null) return null;
  return builds === 0 ? "no builds" : count(builds, "build");
}
