import { expect, test } from "bun:test";
import { homedir } from "node:os";
import { shellFile } from "./shellfile";
import type { TermInfo } from "../core/types";

const term: TermInfo = { id: "abc", repoId: "demo", path: "/repos/demo", place: "panel", attached: true, viewers: [], startedAt: 0 };

test("repo files use the shell's directory and worktree files keep their own checkout", async () => {
  expect(await shellFile(term, null, term.path, "../main.ts", "/repos/demo/src/nested")).toEqual({
    path: "/repos/demo/src", file: "main.ts", preview: "src/main.ts",
  });
  const tree = { ...term, path: "/trees/demo-branch" };
  expect(await shellFile(tree, null, term.path, "./main.ts")).toEqual({ path: tree.path, file: "main.ts", preview: null });
});

test("home and SSH paths go to the editor on the shell's machine", async () => {
  expect(await shellFile(term, null, term.path, "~/notes.md")).toEqual({ path: homedir(), file: "notes.md", preview: null });
  const remote = { ...term, path: "ssh://dev/repos/demo" };
  expect(await shellFile(remote, null, remote.path, "/var/tmp/report.txt")).toEqual({
    path: "ssh://dev/var/tmp", file: "report.txt", preview: null,
  });
});
