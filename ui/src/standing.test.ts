import { afterEach, describe, expect, test } from "bun:test";
import type { StandingManager } from "../../src/core/standing";
import type { Repo } from "../../src/core/types";
import { registry, setRegistry } from "./registry";
import { agoWords, charsWords, goalsWords, idleLines, localDate, localStamp, memoryWords, repoRows, repoWords, reposWhy, sameRepos, versionBy } from "./standing";

const pristine = registry();
afterEach(() => setRegistry(pristine.home, [...pristine.names]));

const repo = (id: string, name: string): Repo => ({ id, name, path: `/r/${name}`, group: "", source: "", status: null });

const manager = (over: Partial<StandingManager> = {}): StandingManager => ({
  id: "m-a",
  name: "canopy",
  repos: [],
  createdAt: 1,
  updatedAt: 1,
  memory: { chars: 0, lines: 0, version: 0, updatedAt: null },
  proposed: [],
  goals: [],
  ...over,
});

describe("a row's words", () => {
  test("how long ago, in whole minutes, hours and days", () => {
    expect(agoWords(30_000)).toBe("just now");
    expect(agoWords(-5)).toBe("just now");
    expect(agoWords(60_000)).toBe("1 minute ago");
    expect(agoWords(5 * 60_000 + 10)).toBe("5 minutes ago");
    expect(agoWords(3 * 3_600_000)).toBe("3 hours ago");
    expect(agoWords(2 * 86_400_000 + 5)).toBe("2 days ago");
  });

  test("its goals by the newest's start, or none yet", () => {
    expect(goalsWords([], 0)).toBe("no goals yet");
    const goals = [
      { run: "b", goal: "second", startedAt: 1_000 },
      { run: "a", goal: "first", startedAt: 0, endedAt: 500 },
    ];
    expect(goalsWords(goals, 1_000 + 2 * 86_400_000)).toBe("2 goals, last 2 days ago");
    expect(goalsWords(goals.slice(0, 1), 1_000)).toBe("1 goal, last just now");
  });

  test("what it remembers, and its repos by the names the page knows", () => {
    expect(memoryWords(0)).toBe("nothing remembered");
    expect(memoryWords(1)).toBe("1 line remembered");
    expect(memoryWords(12)).toBe("12 lines remembered");
    setRegistry("mac", ["mac", "mini"]);
    expect(repoWords(["mini|dev-tools/canopy", "mini|dev-tools/gone"], [repo("mini|dev-tools/canopy", "canopy")])).toBe("canopy, dev-tools/gone");
  });

  test("a version's maker, its size and local times", () => {
    expect(versionBy({ by: "eric" })).toBe("eric");
    expect(versionBy({ by: "page", from: 5 })).toBe("page, from version 5");
    expect(charsWords(1)).toBe("1 character");
    expect(charsWords(4200)).toBe("4200 characters");
    const t = new Date(2026, 11, 8, 9, 5).getTime();
    expect(localDate(t)).toBe("2026-12-08");
    expect(localStamp(t)).toBe("2026-12-08 09:05");
  });
});

describe("the form's repos", () => {
  test("the backend's repos, then any the manager names that the scan lost, filtered by name or id", () => {
    setRegistry("mac", ["mac", "mini"]);
    const choices = [repo("mini|dev-tools/canopy", "canopy"), repo("mini|dev-tools/tailchan", "tailchan")];
    expect(repoRows(choices, ["mini|dev-tools/canopy", "mini|old/gone"], "")).toEqual([
      { id: "mini|dev-tools/canopy", name: "canopy" },
      { id: "mini|dev-tools/tailchan", name: "tailchan" },
      { id: "mini|old/gone", name: "old/gone" },
    ]);
    expect(repoRows(choices, [], "TAIL").map((r) => r.id)).toEqual(["mini|dev-tools/tailchan"]);
    expect(repoRows(choices, [], "dev-tools/c").map((r) => r.id)).toEqual(["mini|dev-tools/canopy"]);
    expect(repoRows(choices, [], "  ").length).toBe(2);
  });

  test("one repo at least and twenty at most, and the same repos in any order", () => {
    expect(reposWhy(0)).toBe("tick a repo or more");
    expect(reposWhy(1)).toBeNull();
    expect(reposWhy(20)).toBeNull();
    expect(reposWhy(21)).toBe("a standing manager names 20 repos at most");
    expect(sameRepos(["a", "b"], ["b", "a"])).toBe(true);
    expect(sameRepos(["a"], ["a", "b"])).toBe(false);
    expect(sameRepos(["a", "c"], ["a", "b"])).toBe(false);
  });
});

test("the lines that wait where no goal of their manager is going, for the badge", () => {
  const line = { id: "p1", text: "x", at: 1, run: "r" };
  const going = manager({ id: "m-b", proposed: [line], goals: [{ run: "r", goal: "g", startedAt: 1 }] });
  const ended = manager({ id: "m-c", proposed: [line, { ...line, id: "p2" }], goals: [{ run: "r", goal: "g", startedAt: 1, endedAt: 2 }] });
  expect(idleLines([manager(), going, ended])).toEqual([{ waiting: 2 }]);
});
