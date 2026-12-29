import { describe, expect, test } from "bun:test";
import type { Repo, RepoStatus } from "../../src/core/types";
import { openIn, type BoardOpen } from "./boardopen";
import { stateIn, type BoardState } from "./boardstate";
import { changedAt, foldGroups, groupRepos, newestEdit } from "./grouping";
import { SORT_MODES } from "./settings";

const NOW = 1_800_000_000;
const DAY = 86_400;

function repo(
  id: string,
  group: string,
  status: Partial<RepoStatus> | null,
  error?: string,
): Repo {
  const name = id.split("/").pop() ?? id;
  const st: RepoStatus | null = status && {
    branch: "main",
    upstream: "origin/main",
    ahead: 0,
    behind: 0,
    files: [],
    lastCommit: null,
    user: null,
    ...status,
  };
  return error
    ? { id, name, path: `/x/${id}`, group, source: "launch", status: null, error }
    : { id, name, path: `/x/${id}`, group, source: "launch", status: st };
}

const file = { path: "a", index: ".", worktree: "M", untracked: false, conflicted: false };
const at = (daysAgo: number) => ({ hash: "h", subject: "s", at: NOW - daysAgo * DAY });

const grove = [
  repo("web/zeta", "web", { lastCommit: at(0.5) }),
  repo("web/alpha", "web", { files: [file, file], lastCommit: at(40) }),
  repo("tools/beta", "tools", { ahead: 2, lastCommit: at(3) }),
  repo("tools/gamma", "tools", { behind: 5, lastCommit: at(200) }),
  repo("tools/delta", "tools", { files: [file], lastCommit: at(10) }),
  repo("tools/omega", "tools", null, "not a repo"),
  repo("web/fresh", "web", { lastCommit: null }),
];

const ids = (groups: ReturnType<typeof groupRepos>) =>
  groups.map((g) => [g.label, g.repos.map((r) => r.name)] as const);

describe("groupRepos", () => {
  test("folder keeps the topic layout, names sorted inside", () => {
    expect(ids(groupRepos(grove, "folder", NOW))).toEqual([
      ["tools", ["beta", "delta", "gamma", "omega"]],
      ["web", ["alpha", "fresh", "zeta"]],
    ]);
  });

  test("folder labels the scan root itself as .", () => {
    const g = groupRepos([repo(".", "", { lastCommit: at(1) })], "folder", NOW);
    expect(g.map((x) => x.label)).toEqual(["."]);
  });

  test("activity groups by what needs a hand, newest change first inside each", () => {
    expect(ids(groupRepos(grove, "activity", NOW))).toEqual([
      ["needs attention", ["delta", "alpha"]],
      ["unpushed", ["beta"]],
      ["behind upstream", ["gamma"]],
      ["quiet", ["zeta", "fresh"]],
      ["unreadable", ["omega"]],
    ]);
  });

  test("recent buckets by commit age when nothing is edited, newest first, untouched last", () => {
    expect(ids(groupRepos(grove, "recent", NOW))).toEqual([
      ["today", ["zeta"]],
      ["this week", ["beta"]],
      ["this month", ["delta"]],
      ["this season", ["alpha"]],
      ["dormant", ["gamma"]],
      ["untouched", ["fresh", "omega"]],
    ]);
  });

  test("recent buckets and orders by the time it is handed", () => {
    const old = repo("web/old", "web", { lastCommit: at(200) });
    const fresh = repo("web/fresh", "web", { lastCommit: at(2) });
    // a card whose other checkout changed today
    const card = (r: Repo) => (r === old ? NOW - 60 : changedAt(r));
    expect(ids(groupRepos([fresh, old], "recent", NOW))).toEqual([
      ["this week", ["fresh"]],
      ["dormant", ["old"]],
    ]);
    expect(ids(groupRepos([fresh, old], "recent", NOW, card))).toEqual([
      ["today", ["old"]],
      ["this week", ["fresh"]],
    ]);
    expect(ids(groupRepos([fresh, old], "activity", NOW, card))).toEqual([["quiet", ["old", "fresh"]]]);
  });

  test("recent goes by the last commit or edit, whichever is newer", () => {
    const hour = 3600;
    const edited = (daysAgo: number, at: number) => ({ ...file, mtime: NOW - daysAgo * DAY + at });
    const grove = [
      // committed a month ago, edited an hour ago: today, ahead of a commit from this morning
      repo("web/alpha", "web", { files: [edited(0, -hour)], lastCommit: at(40) }),
      repo("web/zeta", "web", { lastCommit: at(0.5) }),
      // a stale edit does not pull a fresh commit back
      repo("tools/beta", "tools", { files: [edited(20, 0)], lastCommit: at(3) }),
      // an edit with no mtime (a remote stat that failed) counts for nothing
      repo("tools/delta", "tools", { files: [file], lastCommit: at(10) }),
      // no commit but an edit is still a change
      repo("web/fresh", "web", { files: [edited(2, 0)], lastCommit: null }),
      repo("tools/omega", "tools", null, "not a repo"),
    ];
    expect(ids(groupRepos(grove, "recent", NOW))).toEqual([
      ["today", ["alpha", "zeta"]],
      ["this week", ["fresh", "beta"]],
      ["this month", ["delta"]],
      ["untouched", ["omega"]],
    ]);
  });

  test("changedAt is the newer of commit and edit, newestEdit the file that set it", () => {
    const r = repo("web/x", "web", {
      files: [{ ...file, path: "old", mtime: NOW - 5 * DAY }, { ...file, path: "new", mtime: NOW - DAY }],
      lastCommit: at(3),
    });
    expect(newestEdit(r)).toEqual({ path: "new", at: NOW - DAY });
    expect(changedAt(r)).toBe(NOW - DAY);
    expect(changedAt(repo("web/y", "web", { files: [file], lastCommit: at(3) }))).toBe(NOW - 3 * DAY);
    expect(newestEdit(repo("web/z", "web", { lastCommit: at(3) }))).toBeNull();
  });

  test("a remote-only commit counts as a change too, and moves the recent bucket", () => {
    const tip = (daysAgo: number) => ({ ref: "origin/claude/tailcat", hash: "0e1d6fd", subject: "tailcat", at: NOW - daysAgo * DAY });
    // committed here 12 hours ago, a branch pushed elsewhere five minutes ago
    const pushed = repo("web/homelab", "web", { lastCommit: at(0.5), tip: tip(300 / 86_400) });
    expect(changedAt(pushed)).toBe(NOW - 300);
    // an old unmerged branch does not pull a fresh commit back
    const stale = repo("web/pages", "web", { lastCommit: at(1), tip: tip(40) });
    expect(changedAt(stale)).toBe(NOW - DAY);
    expect(ids(groupRepos([stale, pushed, repo("web/quiet", "web", { lastCommit: at(20) })], "recent", NOW))).toEqual([
      ["today", ["homelab"]],
      ["this week", ["pages"]],
      ["this month", ["quiet"]],
    ]);
  });

  test("name is one flat list", () => {
    expect(ids(groupRepos(grove, "name", NOW))).toEqual([
      ["a to z", ["alpha", "beta", "delta", "fresh", "gamma", "omega", "zeta"]],
    ]);
  });

  test("user buckets by identity, nobody and unreadable last", () => {
    const eric = { name: "Eric", email: "eric@example.com" };
    const work = { name: "Eric", email: "eric@work.example" };
    const bot = { name: "", email: "bot@example.com" };
    const who = [
      repo("a/one", "a", { user: eric }),
      repo("a/two", "a", { user: { ...eric, email: "ERIC@example.com" } }),
      repo("a/three", "a", { user: work }),
      repo("a/four", "a", { user: bot }),
      repo("a/five", "a", { user: null }),
      repo("a/six", "a", null, "not a repo"),
    ];
    const groups = groupRepos(who, "user", NOW);
    expect(ids(groups)).toEqual([
      ["bot@example.com", ["four"]],
      ["Eric <eric@example.com>", ["one", "two"]],
      ["Eric <eric@work.example>", ["three"]],
      ["no identity", ["five"]],
      ["unreadable", ["six"]],
    ]);
    expect(groups[1]?.hint).toBe("eric@example.com");
  });

  test("user keeps a plain name when nobody shares it", () => {
    const g = groupRepos(
      [repo("a/one", "a", { user: { name: "Eric", email: "eric@example.com" } })],
      "user",
      NOW,
    );
    expect(g.map((x) => x.label)).toEqual(["Eric"]);
  });

  test("favorites puts the starred first, newest change first in each group", () => {
    const starred = new Set(["tools/delta", "web/zeta"]);
    const marked = grove.map((r) => (starred.has(r.id) ? { ...r, favorite: true as const } : r));
    expect(ids(groupRepos(marked, "favorites", NOW))).toEqual([
      ["favorites", ["zeta", "delta"]],
      ["everything else", ["beta", "alpha", "gamma", "fresh", "omega"]],
    ]);
  });

  test("favorites asks the fav hook when one is given, as a card with several checkouts does", () => {
    const g = groupRepos(grove, "favorites", NOW, undefined, (r) => r.id === "tools/beta");
    expect(g.map((x) => [x.key, x.repos.length])).toEqual([
      ["starred", 1],
      ["rest", grove.length - 1],
    ]);
  });

  test("state groups by what goes on at each card, the most pressing first, newest change first inside each", () => {
    const states: Record<string, BoardState> = { "web/alpha": "needs", "tools/gamma": "working", "tools/beta": "working", "tools/delta": "unread", "web/fresh": "needs" };
    const g = groupRepos(grove, "state", NOW, undefined, undefined, stateIn(states));
    expect(ids(g)).toEqual([
      ["needs you", ["alpha", "fresh"]],
      ["working", ["beta", "gamma"]],
      ["unread", ["delta"]],
      ["idle", ["zeta", "omega"]],
    ]);
    expect(g.map((x) => x.key)).toEqual(["needs", "working", "unread", "idle"]);
    // every heading says what puts a card under it
    expect(g.every((x) => Boolean(x.hint))).toBe(true);
  });

  test("state shows no group that holds nothing", () => {
    const g = groupRepos(grove, "state", NOW, undefined, undefined, stateIn({ "tools/beta": "unread" }));
    expect(g.map((x) => [x.label, x.repos.length])).toEqual([
      ["unread", 1],
      ["idle", grove.length - 1],
    ]);
  });

  test("state sorts by the at hook when one is given, as a card with several checkouts does", () => {
    const newest: Record<string, number> = { "tools/gamma": NOW, "web/alpha": NOW - 5 };
    const g = groupRepos(grove, "state", NOW, (r) => newest[r.id] ?? 0, undefined, stateIn({ "tools/gamma": "needs", "web/alpha": "needs", "web/zeta": "needs" }));
    expect(g[0]?.repos.map((r) => r.name)).toEqual(["gamma", "alpha", "zeta"]);
  });

  test("state with nothing to read the cards by calls every card idle", () => {
    expect(ids(groupRepos(grove, "state", NOW)).map(([label]) => label)).toEqual(["idle"]);
  });

  test("open groups by what is open on each card, an agent before a shell, newest change first inside each", () => {
    const opens: Record<string, BoardOpen> = { "web/alpha": "agent", "tools/gamma": "shell", "tools/beta": "shell", "web/fresh": "agent" };
    const g = groupRepos(grove, "open", NOW, undefined, undefined, undefined, openIn(opens));
    expect(ids(g)).toEqual([
      ["agent open", ["alpha", "fresh"]],
      ["shell open", ["beta", "gamma"]],
      ["nothing open", ["zeta", "delta", "omega"]],
    ]);
    expect(g.map((x) => x.key)).toEqual(["agent", "shell", "none"]);
    // every heading says what puts a card under it
    expect(g.every((x) => Boolean(x.hint))).toBe(true);
  });

  test("open shows no group that holds nothing", () => {
    const g = groupRepos(grove, "open", NOW, undefined, undefined, undefined, openIn({ "tools/beta": "shell" }));
    expect(g.map((x) => [x.label, x.repos.length])).toEqual([
      ["shell open", 1],
      ["nothing open", grove.length - 1],
    ]);
  });

  test("open with nothing to read the cards by says nothing is open anywhere", () => {
    expect(ids(groupRepos(grove, "open", NOW)).map(([label]) => label)).toEqual(["nothing open"]);
  });

  test("empty input yields no groups in every mode", () => {
    for (const mode of SORT_MODES) {
      expect(groupRepos([], mode, NOW)).toEqual([]);
    }
  });
});

describe("foldGroups", () => {
  test("folds every key once, keeping the ones already folded", () => {
    expect(foldGroups(["recent:old"], ["recent:today", "recent:old", "recent:today"], true)).toEqual(["recent:old", "recent:today"]);
  });
  test("opens only the keys it is given, so another mode's folds stay", () => {
    expect(foldGroups(["folder:a", "recent:old", "recent:today"], ["recent:old", "recent:today"], false)).toEqual(["folder:a"]);
  });
  test("the same array when nothing changes", () => {
    const folded = ["recent:old"];
    expect(foldGroups(folded, ["recent:old"], true)).toBe(folded);
    expect(foldGroups(folded, ["recent:today"], false)).toBe(folded);
  });
});
