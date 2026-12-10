import { describe, expect, test } from "bun:test";
import { cardsWords, charCount, firstLine, liveGoal, managerOfRun, memoryLines, memoryWhy, nameWhy, sameLine, STANDING_LIMITS, type ManagerGoal, type StandingManager } from "./standing";

const goal = (run: string, over: Partial<ManagerGoal> = {}): ManagerGoal => ({ run, goal: run, startedAt: 1_000, ...over });
const manager = (id: string, goals: ManagerGoal[]): StandingManager => ({
  id,
  name: id,
  repos: ["dev-tools/canopy"],
  createdAt: 1,
  updatedAt: 1,
  memory: { chars: 0, lines: 0, version: 0, updatedAt: null },
  proposed: [],
  goals,
});

describe("STANDING_LIMITS", () => {
  test("holds the spec's table", () => {
    expect(STANDING_LIMITS).toEqual({ managers: 30, name: 60, repos: 20, memory: 16000, proposal: 400, proposed: 10, versions: 30, goals: 50, goalLine: 160 });
  });
});

describe("charCount", () => {
  test("counts code points, so an emoji is one character as Rust counts it", () => {
    expect(charCount("abc")).toBe(3);
    expect(charCount("🌲🌲")).toBe(2);
    expect(charCount("")).toBe(0);
  });
});

describe("memoryLines", () => {
  test("counts the lines that are not blank", () => {
    expect(memoryLines("- one\n\n- two\n   \n- three\n")).toBe(3);
    expect(memoryLines("one\r\ntwo\r\n")).toBe(2);
  });

  test("an empty or blank memory has no lines", () => {
    expect(memoryLines("")).toBe(0);
    expect(memoryLines("\n  \n\t\n")).toBe(0);
  });
});

describe("firstLine", () => {
  test("the first line that is not blank, trimmed", () => {
    expect(firstLine("\n   \n  fix the scan under test  \nand the rest", 160)).toBe("fix the scan under test");
    expect(firstLine("one\r\ntwo", 160)).toBe("one");
  });

  test("cut to max characters with no ellipsis", () => {
    expect(firstLine("x".repeat(200), STANDING_LIMITS.goalLine)).toBe("x".repeat(160));
    expect(firstLine("abcdef", 3)).toBe("abc");
  });

  test("a cut never splits an emoji", () => {
    expect(firstLine("🌲🌲🌲", 2)).toBe("🌲🌲");
  });

  test("nothing when every line is blank", () => {
    expect(firstLine("", 120)).toBe("");
    expect(firstLine(" \n\t\n", 120)).toBe("");
  });
});

describe("sameLine", () => {
  test("ignores the leading dash, the space around and the case", () => {
    expect(sameLine("- Eric wants PRs under 400 lines", "eric wants prs under 400 lines")).toBe(true);
    expect(sameLine("  - Eric wants PRs  ", "Eric wants PRs")).toBe(true);
    expect(sameLine("-   Eric wants PRs", "Eric wants PRs")).toBe(true);
  });

  test("different words are different lines", () => {
    expect(sameLine("Eric wants PRs under 400 lines", "Eric wants PRs under 300 lines")).toBe(false);
    // only a dash and a space is a list marker
    expect(sameLine("-Eric wants PRs", "Eric wants PRs")).toBe(false);
  });
});

describe("liveGoal", () => {
  test("the goal with no end", () => {
    const live = goal("r-live");
    expect(liveGoal({ goals: [live, goal("r-old", { endedAt: 2_000 })] })).toBe(live);
  });

  test("undefined when every goal has ended, or there are none", () => {
    expect(liveGoal({ goals: [goal("r-old", { endedAt: 2_000 })] })).toBeUndefined();
    expect(liveGoal({ goals: [] })).toBeUndefined();
  });
});

describe("managerOfRun", () => {
  const canopy = manager("m-aaaaaaaa", [goal("r-one", { endedAt: 2 }), goal("r-two", { endedAt: 3 })]);
  const tailchan = manager("m-bbbbbbbb", [goal("r-three")]);

  test("the manager whose goals hold the run, live or ended", () => {
    expect(managerOfRun([canopy, tailchan], "r-two")).toBe(canopy);
    expect(managerOfRun([canopy, tailchan], "r-three")).toBe(tailchan);
  });

  test("undefined for a run no manager holds", () => {
    expect(managerOfRun([canopy, tailchan], "r-other")).toBeUndefined();
    expect(managerOfRun([], "r-one")).toBeUndefined();
  });
});

describe("cardsWords", () => {
  test("done first, then failed, then the other states by name", () => {
    expect(cardsWords({ failed: 1, done: 4 })).toBe("4 done, 1 failed");
    expect(cardsWords({ waiting: 2, failed: 1, dropped: 3, done: 4 })).toBe("4 done, 1 failed, 3 dropped, 2 waiting");
    expect(cardsWords({ running: 1 })).toBe("1 running");
  });

  test("a state counted 0 is left out", () => {
    expect(cardsWords({ done: 2, failed: 0 })).toBe("2 done");
  });

  test("no cards for none, an empty record, or only zeros", () => {
    expect(cardsWords(undefined)).toBe("no cards");
    expect(cardsWords({})).toBe("no cards");
    expect(cardsWords({ done: 0 })).toBe("no cards");
  });
});

describe("nameWhy", () => {
  test("a name that is fine", () => {
    expect(nameWhy("canopy", ["tailchan"])).toBeNull();
    expect(nameWhy("  canopy  ", [])).toBeNull();
    expect(nameWhy("x".repeat(60), [])).toBeNull();
  });

  test("an empty name, after a trim", () => {
    expect(nameWhy("", [])).toBe("write a name first");
    expect(nameWhy("   ", [])).toBe("write a name first");
  });

  test("a name with a tab, a line break or another control character inside", () => {
    expect(nameWhy("can\topy", [])).toBe("a name is one line");
    expect(nameWhy("can\nopy", [])).toBe("a name is one line");
    expect(nameWhy("can\u0007opy", [])).toBe("a name is one line");
    // the trim takes what sits at either end first, as the server's does
    expect(nameWhy("\tcanopy\n", [])).toBeNull();
  });

  test("a name over 60 characters", () => {
    expect(nameWhy("x".repeat(61), [])).toBe("a name is 60 characters at most");
    // the trim comes first
    expect(nameWhy(`  ${"x".repeat(60)}  `, [])).toBeNull();
  });

  test("another manager's name, without regard to case or the space around", () => {
    expect(nameWhy("Canopy", ["canopy"])).toBe("another standing manager has that name");
    expect(nameWhy("canopy", ["  CANOPY "])).toBe("another standing manager has that name");
  });

  test("a rename that changes only the case passes when the manager itself is left out of others", () => {
    expect(nameWhy("Canopy", ["tailchan"])).toBeNull();
  });
});

describe("memoryWhy", () => {
  test("a memory at the limit or under it is fine, an empty one too", () => {
    expect(memoryWhy("")).toBeNull();
    expect(memoryWhy("- Eric wants PRs under 400 lines")).toBeNull();
    expect(memoryWhy("x".repeat(16000))).toBeNull();
  });

  test("over the limit, saying by how many characters", () => {
    expect(memoryWhy("x".repeat(16025))).toBe("the memory holds 16000 characters at most, and this is 25 characters over");
    expect(memoryWhy("x".repeat(16001))).toBe("the memory holds 16000 characters at most, and this is 1 character over");
  });

  test("counts an emoji as one character", () => {
    expect(memoryWhy("🌲".repeat(16000))).toBeNull();
  });
});
