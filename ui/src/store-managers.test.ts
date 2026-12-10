/** The store's standing managers (FR-089): the frame, the quiet read, a
 *  write's answer, and a goal started under one. The api is stubbed and
 *  put back after each test. */
import { afterEach, beforeEach, expect, test } from "bun:test";
import type { StandingManager } from "../../src/core/standing";
import type { Run } from "../../src/core/types";
import { api } from "./api";
import { registry, setRegistry } from "./registry";
import { managersAll, useStore } from "./store";

const pristine = useStore.getState();
const pristineRegistry = registry();
const realApi = { ...api };

beforeEach(() => {
  setRegistry("mac", ["mac", "mini"]);
  useStore.setState({ home: "mac", backendOrder: ["mac", "mini"], managers: {}, managersRead: {} });
});

afterEach(() => {
  Object.assign(api, realApi);
  setRegistry(pristineRegistry.home, [...pristineRegistry.names]);
  useStore.setState({ home: pristine.home, backendOrder: pristine.backendOrder, managers: pristine.managers, managersRead: pristine.managersRead, runs: pristine.runs, sheet: pristine.sheet });
});

const manager = (id: string, name: string, over: Partial<StandingManager> = {}): StandingManager => ({
  id,
  name,
  repos: [],
  createdAt: 1,
  updatedAt: 1,
  memory: { chars: 0, lines: 0, version: 0, updatedAt: null },
  proposed: [],
  goals: [],
  ...over,
});

const refusal = (status: number, body: Record<string, unknown> = {}): Error => Object.assign(new Error(`refused ${status}`), { status, body });

test("a managers frame replaces its backend's list, by name, and leaves the others", () => {
  useStore.setState({ managers: { mac: [manager("m-1", "home one")], mini: [manager("mini|m-old", "old")] } });
  useStore.getState().applyEvent({ type: "managers", managers: [manager("mini|m-b", "zeta"), manager("mini|m-a", "Alpha")] }, "mini");
  const s = useStore.getState();
  expect(s.managers["mini"]?.map((m) => m.name)).toEqual(["Alpha", "zeta"]);
  expect(s.managers["mac"]?.map((m) => m.id)).toEqual(["m-1"]);
  expect(s.managersRead["mini"]).toBe(true);
  expect(managersAll(s).map((m) => m.id)).toEqual(["m-1", "mini|m-a", "mini|m-b"]);
});

test("an older backend's 404 on the read leaves an empty list and no error", async () => {
  api.managers = async () => {
    throw refusal(404);
  };
  await useStore.getState().loadManagers("mini");
  const s = useStore.getState();
  expect(s.managers["mini"]).toEqual([]);
  expect(s.managersRead["mini"]).toBe(true);
});

test("a page its teams' folders hold lists none, and any other failure keeps what is held", async () => {
  useStore.setState({ managers: { mini: [manager("mini|m-a", "a")] } });
  api.managers = async () => {
    throw refusal(500);
  };
  await useStore.getState().loadManagers("mini");
  expect(useStore.getState().managers["mini"]?.length).toBe(1);
  api.managers = async () => {
    throw refusal(403, { error: "closed", scoped: true });
  };
  await useStore.getState().loadManagers("mini");
  const s = useStore.getState();
  expect("mini" in s.managers).toBe(false);
  expect(s.managersRead["mini"]).toBe(true);
});

test("a write's answer lands at once, and a read sent before it does not land over it", async () => {
  let answer: (list: StandingManager[]) => void = () => {};
  api.managers = () => new Promise((resolve) => (answer = resolve));
  api.managerAdd = async (_b, name, repos) => manager("mini|m-new", name, { repos: [...repos] });
  const read = useStore.getState().loadManagers("mini");
  const made = await useStore.getState().addManager("mini", "canopy", ["mini|dev-tools/canopy"]);
  expect(made.repos).toEqual(["mini|dev-tools/canopy"]);
  answer([]);
  await read;
  expect(useStore.getState().managers["mini"]?.map((m) => m.id)).toEqual(["mini|m-new"]);
  api.managerRemove = async () => ({ ok: true });
  await useStore.getState().removeManager("mini|m-new");
  expect(useStore.getState().managers["mini"]).toEqual([]);
});

test("a goal under a standing manager sends the manager's plain id", async () => {
  const sent: FormData[] = [];
  api.coordNew = async (form) => {
    sent.push(form);
    const run: Run = { id: "mini|k", repoId: "mini|.goal", action: "coordinate", verb: "Coordinate", progress: "working", expectsChange: false, chat: true, harness: "claude", note: "n", status: "idle", startedAt: 1, steps: [], prompt: null };
    return run;
  };
  const id = await useStore.getState().newGoal("mini", { goal: "fix the scan", repos: [], files: [], manager: "mini|m-k3f9a2bq" });
  expect(id).toBe("mini|k");
  expect(sent[0]?.get("manager")).toBe("m-k3f9a2bq");
  expect(sent[0]?.get("goal")).toBe("fix the scan");
});

test("the memory sheet opens by the manager's qualified id", () => {
  useStore.getState().showMemory("mini|m-a");
  expect(useStore.getState().sheet).toEqual({ kind: "manager-memory", id: "mini|m-a" });
});
