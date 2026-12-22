import { afterEach, beforeEach, expect, test } from "bun:test";
import { pushState, syncPush } from "./pushclient";
import { useStore } from "./store";

/** a browser that holds a subscription, over a backend that answers `mine` */
const names = ["window", "navigator", "Notification", "fetch"] as const;
const real = names.map((n) => [n, Object.getOwnPropertyDescriptor(globalThis, n)] as const);
let mine: unknown = null;
let posted: unknown[] = [];

beforeEach(() => {
  mine = null;
  posted = [];
  const sub = { toJSON: () => ({ endpoint: "https://push.example.net/1", keys: { p256dh: "B", auth: "A" } }) };
  const put = (name: (typeof names)[number], value: unknown) => Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  put("window", { PushManager: class {}, isSecureContext: true, location: { search: "" } });
  put("navigator", { userAgent: "test", serviceWorker: { getRegistration: async () => ({ pushManager: { getSubscription: async () => sub } }) } });
  put("Notification", { permission: "granted" });
  put("fetch", async (url: string, init?: RequestInit) => {
    if (init?.method === "POST") {
      posted.push(JSON.parse(String(init.body)));
      return Response.json({ ok: true, entry: { client: "c", device: "", backend: "mac", createdAt: 1, usedAt: 1, failures: 0, stale: false } });
    }
    expect(url).toContain("/api/push/key");
    return Response.json({ key: "BPub", subject: "mailto:a@b", mine });
  });
  useStore.setState((s) => ({ settings: { ...s.settings, push: true } }));
});

afterEach(() => {
  for (const [name, was] of real) {
    if (was) Object.defineProperty(globalThis, name, was);
    else Reflect.deleteProperty(globalThis, name);
  }
  useStore.setState((s) => ({ settings: { ...s.settings, push: false } }));
});

test("a sign-in with no entry of its own posts the subscription this browser holds", async () => {
  await syncPush();
  expect(posted).toHaveLength(1);
  expect(posted[0]).toMatchObject({ subscription: { endpoint: "https://push.example.net/1", keys: { p256dh: "B", auth: "A" } }, replace: true });
  expect(pushState().mine?.backend).toBe("mac");
});

test("one that has its entry posts nothing, a stale entry included", async () => {
  mine = { client: "c", device: "", backend: "mac", createdAt: 1, usedAt: 1, failures: 3, stale: true };
  await syncPush();
  expect(posted).toEqual([]);
});

test("nothing happens with the switch off", async () => {
  useStore.setState((s) => ({ settings: { ...s.settings, push: false } }));
  await syncPush();
  expect(posted).toEqual([]);
});
