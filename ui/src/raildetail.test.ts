import { describe, expect, test } from "bun:test";
import type { HealthCheck, RepoFile } from "../../src/core/types";
import { repoWord } from "./health";
import { changesDetail, filesDetail, healthDetail, historyDetail, launchDetail, mapDetail, previewDetail, tasksDetail } from "./raildetail";

const file = (path: string): RepoFile => ({ path, index: ".", worktree: "M", untracked: false }) as RepoFile;
const texts = (st: Parameters<typeof changesDetail>[0]) => changesDetail(st)?.map((p) => p.text) ?? null;

describe("the section column's lines", () => {
  test("changes: nothing before the status, clean, then files and lines", () => {
    expect(texts(null)).toBeNull();
    expect(texts({ files: [] })).toEqual(["clean"]);
    expect(texts({ files: [file("a")] })).toEqual(["1 file"]);
    expect(texts({ files: [file("a"), file("b")], lines: { added: 40, deleted: 2 } })).toEqual(["2 files", "+40", "−2"]);
    expect(texts({ files: [file("a")], lines: { added: 0, deleted: 3 } })).toEqual(["1 file", "−3"]);
  });

  test("history: what is not pushed, then the last commit", () => {
    const lastCommit = { hash: "abc", subject: "Fix the seam", at: Date.now() / 1000 - 3 * 86400 - 60 };
    expect(historyDetail(null)).toBeNull();
    expect(historyDetail({ ahead: 0, lastCommit: null })).toBe("no commits");
    expect(historyDetail({ ahead: 0, lastCommit })).toBe("3d ago · Fix the seam");
    expect(historyDetail({ ahead: 2, lastCommit })).toBe("↑2 · 3d ago · Fix the seam");
  });

  test("files and tasks say what their numbers count", () => {
    expect(filesDetail(1, false)).toBe("1 file");
    expect(filesDetail(3001, false)).toBe("3001 files");
    expect(filesDetail(5000, true)).toBe("5000+ files");
    expect(tasksDetail(0, 0)).toBe("none");
    expect(tasksDetail(0, 11)).toBe("11 tasks");
    expect(tasksDetail(2, 11)).toBe("2 of 11 running");
  });

  test("health names the one check that is down among several", () => {
    const check = (label: string, state: HealthCheck["state"]) => ({ label, state, since: 0 }) as HealthCheck;
    const say = (checks: HealthCheck[]) => healthDetail(checks, repoWord(checks, 60_000));
    expect(say([])).toBe("no checks");
    expect(say([check("server", "ok"), check("dev", "down"), check("page", "ok")])).toBe("dev down · 1 of 3");
    expect(say([check("server", "down"), check("dev", "down"), check("page", "ok")])).toBe("2 of 3 down");
    expect(say([check("server", "ok"), check("dev", "ok"), check("old", "off")])).toBe("2 up");
    expect(say([check("server", "down")])).toBe("down 1m");
  });

  test("map: the kind it shows, and its state once read", () => {
    expect(mapDetail("understand", "", false)).toBe("understand");
    expect(mapDetail("floorplan", "", true)).toBe("floorplan · none yet");
    expect(mapDetail("floorplan", "12 changed", true)).toBe("floorplan · 12 changed");
  });

  test("preview: the port, the ports up, then the dev task", () => {
    expect(previewDetail(7870, 2, undefined, true)).toBe(":7870");
    expect(previewDetail(null, 2, undefined, true)).toBe("2 ports up");
    expect(previewDetail(null, 0, { name: "dev", status: "running" }, true)).toBe("dev running");
    expect(previewDetail(null, 0, undefined, true)).toBe("no dev task");
    expect(previewDetail(null, 0, undefined, false)).toBeNull();
  });

  test("launch: jobs first, then builds once read", () => {
    expect(launchDetail(1, 3)).toBe("1 going");
    expect(launchDetail(0, null)).toBeNull();
    expect(launchDetail(0, 0)).toBe("no builds");
    expect(launchDetail(0, 1)).toBe("1 build");
  });
});
