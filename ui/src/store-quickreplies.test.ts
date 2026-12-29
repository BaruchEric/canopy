/** The store's quick replies across devices (FR-095): a browser takes a
 *  newer list from a backend, gives its own where it is newer, and carries
 *  a list from one backend to the others. The api is stubbed with two
 *  backends that keep the newest list, as the real route does, and put back
 *  after each test. */
import { afterEach, beforeEach, expect, test } from "bun:test";
import { api } from "./api";
import { DEFAULT_QUICK_REPLIES, type QuickKept } from "./quickreplies";
import { registry, setRegistry } from "./registry";
import { DEFAULT_SETTINGS } from "./settings";
import { QUICK_SEND_WAIT, useStore } from "./store";

const pristine = useStore.getState();
const pristineRegistry = registry();
const realApi = { ...api };

/** what each stand-in backend keeps, and the calls it got */
let kept: Record<string, QuickKept | null> = {};
let gets: string[] = [];
let puts: string[] = [];
/** backends that answer 404, as one from before FR-095 does */
let old: string[] = [];

const refusal = (status: number): Error => Object.assign(new Error(`refused ${status}`), { status, body: {} });
const settled = () => new Promise((done) => setTimeout(done, 20));
const mine = (): QuickKept => ({ replies: useStore.getState().settings.quickReplies, at: useStore.getState().settings.quickRepliesAt });
const here = (replies: string[], at: number) => useStore.setState({ settings: { ...DEFAULT_SETTINGS, quickReplies: replies, quickRepliesAt: at } });

beforeEach(() => {
  kept = { mac: null, mini: null };
  gets = [];
  puts = [];
  old = [];
  setRegistry("mac", ["mac", "mini"]);
  useStore.setState({ home: "mac", backendOrder: ["mac", "mini"], settings: { ...DEFAULT_SETTINGS } });
  api.quickReplies = async (b) => {
    gets.push(b);
    if (old.includes(b)) throw refusal(404);
    return kept[b] ?? null;
  };
  api.quickRepliesSave = async (b, sent) => {
    puts.push(b);
    if (old.includes(b)) throw refusal(404);
    const has = kept[b] ?? null;
    if (!has || sent.at > has.at) kept[b] = sent;
    return kept[b] ?? null;
  };
});

afterEach(() => {
  Object.assign(api, realApi);
  setRegistry(pristineRegistry.home, [...pristineRegistry.names]);
  useStore.setState({ home: pristine.home, backendOrder: pristine.backendOrder, settings: pristine.settings });
});

test("a browser still on the defaults takes the list a backend keeps, and gives it to the other backend", async () => {
  kept["mini"] = { replies: ["ship it"], at: 500 };
  await useStore.getState().syncQuickReplies("mini");
  await settled();
  expect(mine()).toEqual({ replies: ["ship it"], at: 500 });
  expect(kept["mac"]).toEqual({ replies: ["ship it"], at: 500 });
  expect(puts).toEqual(["mac"]);
});

test("with nothing kept anywhere and nothing changed here, a sync writes nothing", async () => {
  await useStore.getState().syncQuickReplies("mac");
  await useStore.getState().syncQuickReplies("mini");
  await settled();
  expect(mine()).toEqual({ replies: [...DEFAULT_QUICK_REPLIES], at: 0 });
  expect(puts).toEqual([]);
  expect(kept).toEqual({ mac: null, mini: null });
});

test("a list changed here goes to a backend that keeps none or an older one, and no further", async () => {
  here(["project status"], 900);
  kept["mini"] = { replies: ["ship it"], at: 500 };
  await useStore.getState().syncQuickReplies("mac");
  await useStore.getState().syncQuickReplies("mini");
  await settled();
  expect(kept).toEqual({ mac: { replies: ["project status"], at: 900 }, mini: { replies: ["project status"], at: 900 } });
  expect(mine()).toEqual({ replies: ["project status"], at: 900 });
  expect(puts).toEqual(["mac", "mini"]);
});

test("a list of one time on both sides is left alone, whatever each holds", async () => {
  here(["project status"], 900);
  kept["mac"] = { replies: ["ship it"], at: 900 };
  await useStore.getState().syncQuickReplies("mac");
  await settled();
  expect(mine().replies).toEqual(["project status"]);
  expect(puts).toEqual([]);
});

test("a newer list that reaches the backend first comes back on the give, and is taken", async () => {
  here(["project status"], 900);
  api.quickReplies = async () => null;
  api.quickRepliesSave = async (b) => {
    puts.push(b);
    return { replies: ["from the phone"], at: 950 };
  };
  await useStore.getState().syncQuickReplies("mac");
  expect(mine()).toEqual({ replies: ["from the phone"], at: 950 });
});

test("a backend from before quick replies leaves the list as it is", async () => {
  old = ["mac"];
  here(["project status"], 900);
  await useStore.getState().syncQuickReplies("mac");
  await settled();
  expect(mine()).toEqual({ replies: ["project status"], at: 900 });
  expect(kept["mac"]).toBeNull();
});

test("a change in Settings is stamped, kept here at once, and sent to every backend once the typing rests", async () => {
  const before = Date.now();
  useStore.getState().setQuickReplies(["pro"]);
  useStore.getState().setQuickReplies(["project status"]);
  const now = mine();
  expect(now.replies).toEqual(["project status"]);
  expect(now.at).toBeGreaterThanOrEqual(before);
  expect(puts).toEqual([]);
  await new Promise((done) => setTimeout(done, QUICK_SEND_WAIT + 80));
  expect(kept).toEqual({ mac: now, mini: now });
  // one send a backend for the two keys
  expect(puts.toSorted()).toEqual(["mac", "mini"]);
});

test("a change made on a device whose clock runs behind still counts as the newer one", async () => {
  here(["ship it"], Date.now() + 60_000);
  const had = mine().at;
  useStore.getState().setQuickReplies([]);
  expect(mine()).toEqual({ replies: [], at: had + 1 });
  await new Promise((done) => setTimeout(done, QUICK_SEND_WAIT + 80));
  expect(kept["mini"]).toEqual({ replies: [], at: had + 1 });
});

test("a frame about a newer change has an open page take the list, with no reload (FR-096)", async () => {
  here(["ship it"], 500);
  kept["mini"] = { replies: ["from the phone"], at: 900 };
  useStore.getState().applyEvent({ type: "quick-replies", person: "owner", at: 900 }, "mini");
  await settled();
  expect(mine()).toEqual({ replies: ["from the phone"], at: 900 });
  // and the other backend is given what was taken
  expect(kept["mac"]).toEqual({ replies: ["from the phone"], at: 900 });
  expect(gets[0]).toBe("mini");
});

test("a frame about this page's own change, or an older one, asks the backend nothing", async () => {
  here(["ship it"], 900);
  useStore.getState().applyEvent({ type: "quick-replies", person: "owner", at: 900 }, "mini");
  useStore.getState().applyEvent({ type: "quick-replies", person: "owner", at: 400 }, "mac");
  await settled();
  expect(gets).toEqual([]);
  expect(puts).toEqual([]);
  expect(mine()).toEqual({ replies: ["ship it"], at: 900 });
});
