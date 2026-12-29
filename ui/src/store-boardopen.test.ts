/** What the board's "open" grouping reads off the page's store (FR-097):
 *  which agents and which sessions count on a card. `cardOpen`
 *  (boardopen.ts) has the rule itself. */
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import type { AgentCard, Repo, Run, TermInfo } from "../../src/core/types";
import { boardOpens, useStore } from "./store";

const pristine = useStore.getState();

const repo = (id: string): Repo => ({ id, name: id, path: `/dev/${id}`, group: "", source: "launch", status: null });
const run = (id: string, repoId: string, status: Run["status"], over: Partial<Run> = {}): Run => ({
  id,
  repoId,
  action: "ask",
  verb: "ask",
  progress: "asking",
  expectsChange: false,
  chat: false,
  harness: "claude",
  note: "",
  status,
  startedAt: 1,
  steps: [],
  prompt: null,
  ...over,
});
const shell = (id: string, repoId: string, over: Partial<TermInfo> = {}): TermInfo => ({ id, repoId, path: `/dev/${repoId}`, place: "panel", attached: false, viewers: [], startedAt: 1, ...over });
/** a registry card for an agent in the repo's folder, as a hook writes it */
const agent = (id: string, repoId: string, state: AgentCard["state"]): AgentCard => ({
  id,
  handle: id,
  node: "mac",
  harness: "claude",
  session: id,
  origin: "elsewhere",
  cwd: `/dev/${repoId}`,
  repo: null,
  branch: null,
  model: null,
  mode: null,
  state,
  waiting: null,
  caps: [],
  offers: [],
  notifyIdle: false,
  where: { os: "darwin", container: false, pid: 1, term: null, canopy: null },
  transcript: null,
  startedAt: 1,
  seenAt: 1,
  endedAt: state === "ended" ? 2 : null,
});
const byId = <T extends { id: string }>(...all: T[]): Record<string, T> => Object.fromEntries(all.map((x) => [x.id, x]));

beforeEach(() => {
  useStore.setState({ ...pristine, repos: ["a", "b", "c", "d"].map(repo), runs: {}, flowRuns: {}, registry: {}, shells: [], shellAgents: {}, sheet: null }, true);
});

afterEach(() => {
  useStore.setState(pristine, true);
});

describe("boardOpens", () => {
  test("reads each card in view: an agent, a shell, both, and nothing", () => {
    useStore.setState({
      registry: byId(agent("claude:1", "a", "idle"), agent("claude:3", "c", "working")),
      shells: [shell("t1", "b"), shell("t2", "c")],
    });
    expect(boardOpens(useStore.getState())).toEqual({ a: "agent", b: "shell", c: "agent", d: "none" });
  });

  test("an agent that ended or was lost is not open", () => {
    useStore.setState({ registry: byId(agent("claude:1", "a", "ended"), agent("claude:2", "b", "lost")) });
    expect(boardOpens(useStore.getState())).toMatchObject({ a: "none", b: "none" });
  });

  test("a canopy run or chat no registry card names counts while it goes, a chat between turns included", () => {
    useStore.setState({ runs: byId(run("r1", "a", "working"), run("r2", "b", "idle", { chat: true }), run("r3", "c", "done")) });
    expect(boardOpens(useStore.getState())).toMatchObject({ a: "agent", b: "agent", c: "none" });
  });

  test("a shell tmux says runs an agent is an agent open with no registry card to name it, and one that runs nothing stays a shell", () => {
    useStore.setState({ shells: [shell("t1", "a"), shell("t2", "b"), shell("t3", "c")], shellAgents: { t1: "claude", t2: null } });
    expect(boardOpens(useStore.getState())).toMatchObject({ a: "agent", b: "shell", c: "shell" });
  });

  test("a task's session is no agent whatever was once said of its id", () => {
    useStore.setState({ shells: [shell("t1", "a", { task: "dev" })], shellAgents: { t1: "claude" } });
    expect(boardOpens(useStore.getState()).a).toBe("none");
  });

  test("a task's session and the ranger's are not shells", () => {
    useStore.setState({ shells: [shell("t1", "a", { task: "dev" }), shell("t2", "b", { ranger: true })] });
    expect(boardOpens(useStore.getState())).toMatchObject({ a: "none", b: "none" });
  });

  test("a card the filters leave out is not read", () => {
    useStore.setState({ shells: [shell("t1", "a")], filter: "b" });
    expect(boardOpens(useStore.getState())).toEqual({ b: "none" });
  });
});
