import { afterEach, describe, expect, test } from "bun:test";

type Shell = typeof import("./appshell");
type Call = { cmd: string; args?: Record<string, unknown> };

/** the calls the stand-in shell took, in order */
let calls: Call[] = [];

const HELLO = { version: 1, platform: "macos", commands: ["hello", "token_set", "token_remove"], tokens: { "canopy.token.http://a": "t1" }, vault: "ok", notes: "default" };

/** the page's window, where the shell dispatches its event */
function pageWindow(): EventTarget {
  const g = globalThis as { window?: EventTarget };
  return (g.window ??= new EventTarget());
}

/** what the shell does to tell the page something: its event on the page's window */
const tell = (detail: unknown) => pageWindow().dispatchEvent(new CustomEvent("canopy-shell", { detail }));

/** A stand-in for the shell's `__TAURI__` on a page with a window: `hello`
 *  answers what `answers.hello` holds when it answers, or rejects, and waits
 *  for `answers.gate` first when one is set; a command named in `refuse`
 *  rejects, one in `hold` never answers; a command named in `give` answers
 *  what it holds; the rest resolve with null. */
function fake(answers: { hello?: unknown; refuse?: string[]; hold?: string[]; gate?: Promise<void>; give?: Record<string, unknown> }) {
  pageWindow();
  (globalThis as { __TAURI__?: unknown }).__TAURI__ = {
    core: {
      invoke: (cmd: string, args?: Record<string, unknown>) => {
        calls.push(args === undefined ? { cmd } : { cmd, args });
        if (cmd === "hello") {
          const answer = () => (answers.hello === undefined ? Promise.reject(new Error("no hello")) : Promise.resolve(answers.hello));
          return answers.gate ? answers.gate.then(answer) : answer();
        }
        if (answers.refuse?.includes(cmd)) return Promise.reject(new Error(`${cmd} refused`));
        if (answers.hold?.includes(cmd)) return new Promise(() => {});
        return Promise.resolve(answers.give?.[cmd] ?? null);
      },
      addPluginListener: () => Promise.resolve(() => {}),
    },
  };
  return answers;
}

let n = 0;
/** a copy of the module of its own, with nothing asked yet */
const load = (): Promise<Shell> => import(`./appshell.ts?n=${++n}`);

/** the messages the stand-in reply handlers took, by handler name, in order */
let posts: { name: string; body: unknown }[] = [];

/** Puts the page on an https address with the Mac app's two reply handlers
 *  on it. `hello` answers what `answers.hello` holds, or rejects as the
 *  shell's refusal does; a command named in `refuse` rejects, and the rest
 *  answer what `give` holds for them, else null. A handler that `throws`
 *  throws from its post, as one that has gone does. */
function frame(answers: { hello?: unknown; refuse?: string[]; give?: Record<string, unknown>; throws?: boolean; address?: string }) {
  (globalThis as { location?: unknown }).location = new URL(answers.address ?? "https://a.example:8443/");
  const port = (name: string, answer: (body: unknown) => Promise<unknown>) => ({
    postMessage: (body: unknown) => {
      posts.push({ name, body });
      if (answers.throws) throw new Error("gone");
      return answer(body);
    },
  });
  (globalThis as { webkit?: unknown }).webkit = {
    messageHandlers: {
      canopyHello: port("canopyHello", () => (answers.hello === undefined ? Promise.reject(new Error("refused")) : Promise.resolve(answers.hello))),
      canopyCall: port("canopyCall", (body) => {
        const cmd = (body as { cmd: string }).cmd;
        return answers.refuse?.includes(cmd) ? Promise.reject(new Error("refused")) : Promise.resolve(answers.give?.[cmd] ?? null);
      }),
    },
  };
}

afterEach(() => {
  delete (globalThis as { webkit?: unknown }).webkit;
  delete (globalThis as { location?: unknown }).location;
  posts = [];
  delete (globalThis as { __TAURI__?: unknown }).__TAURI__;
  delete (globalThis as { document?: unknown }).document;
  delete (globalThis as { window?: unknown }).window;
  calls = [];
});

/** the id the page sent with its last write */
const fromOf = (call: Call | undefined): unknown => call?.args?.from;

describe("the page's door to the app shell", () => {
  test("in a browser nothing is there", async () => {
    const { appReady, inApp, tokenStore, has, appTooOld, appInfo, noBridge } = await load();
    await appReady();
    expect(inApp()).toBe(false);
    expect(tokenStore()).toBeNull();
    expect(has("notify")).toBe(false);
    expect(appTooOld()).toBe(false);
    expect(appInfo()).toBeNull();
    expect(noBridge()).toBe(false);
  });

  test("hello seeds the store before the page reads a token", async () => {
    fake({ hello: HELLO });
    const { appReady, inApp, tokenStore, has, appInfo, noBridge } = await load();
    await appReady();
    await appReady();
    expect(inApp()).toBe(true);
    expect(noBridge()).toBe(false);
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t1");
    expect(tokenStore()!.getItem("canopy.token.http://b")).toBeNull();
    expect(calls.filter((c) => c.cmd === "hello").length).toBe(1);
    expect(has("token_set")).toBe(true);
    expect(has("notify")).toBe(false);
    expect(appInfo()).toEqual({ version: 1, platform: "macos" });
  });

  test("a write is kept at once and sent to the shell", async () => {
    fake({ hello: HELLO });
    const { appReady, tokenStore } = await load();
    await appReady();
    tokenStore()!.setItem("canopy.token.http://a", "t2");
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t2");
    expect(calls.at(-1)).toEqual({ cmd: "token_set", args: { key: "canopy.token.http://a", value: "t2", from: expect.any(String) } });
    const from = fromOf(calls.at(-1));
    expect(from).not.toBe("");
    tokenStore()!.removeItem("canopy.token.http://a");
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBeNull();
    expect(calls.at(-1)).toEqual({ cmd: "token_remove", args: { key: "canopy.token.http://a", from } });
  });

  test("a shell that refuses a write does not throw, and the session keeps the token", async () => {
    fake({ hello: { ...HELLO, vault: "unavailable", tokens: {} }, refuse: ["token_set"] });
    const { appReady, inApp, tokenStore } = await load();
    await appReady();
    expect(inApp()).toBe(true);
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBeNull();
    expect(() => tokenStore()!.setItem("canopy.token.http://a", "t2")).not.toThrow();
    // the refusal lands after this tick
    await Bun.sleep(0);
    expect(calls.at(-1)).toEqual({ cmd: "token_set", args: { key: "canopy.token.http://a", value: "t2", from: expect.any(String) } });
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t2");
  });

  test("a hello that fails means not in an app", async () => {
    fake({});
    const { appReady, inApp, tokenStore, appTooOld, has, noBridge, noteState } = await load();
    await appReady();
    expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
    expect(inApp()).toBe(false);
    expect(tokenStore()).toBeNull();
    expect(appTooOld()).toBe(false);
    expect(has("hello")).toBe(false);
    expect(noteState()).toBeNull();
    // the shell is there and gave no hello: the page says it has no bridge
    expect(noBridge()).toBe(true);
  });

  test("an answer that is not a hello means not in an app", async () => {
    fake({ hello: { version: "1", tokens: {} } });
    const { appReady, inApp, tokenStore, noBridge } = await load();
    await appReady();
    expect(inApp()).toBe(false);
    expect(tokenStore()).toBeNull();
    expect(noBridge()).toBe(true);
  });

  test("an older shell is told so", async () => {
    fake({ hello: { ...HELLO, version: 0 } });
    const { appReady, appTooOld, APP_MIN, tokenStore } = await load();
    await appReady();
    expect(APP_MIN).toBe(1);
    expect(appTooOld()).toBe(true);
    // the page still signs in through it
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t1");
  });

  test("the current shell is not too old", async () => {
    fake({ hello: HELLO });
    const { appReady, appTooOld } = await load();
    await appReady();
    expect(appTooOld()).toBe(false);
  });

  test("the page ignores a change it made itself, told back by its own id", async () => {
    const shell = fake({ hello: HELLO });
    const { appReady, tokenStore, onTokenChanged } = await load();
    await appReady();
    const got: (string | null)[] = [];
    onTokenChanged((key) => got.push(key));
    tokenStore()!.setItem("canopy.token.http://a", "t2");
    const mine = fromOf(calls.at(-1));
    shell.hello = { ...HELLO, tokens: { "canopy.token.http://a": "old" } };
    tell({ type: "token-changed", key: "canopy.token.http://a", from: mine });
    await Bun.sleep(10);
    expect(got).toEqual([]);
    expect(calls.filter((c) => c.cmd === "hello").length).toBe(1);
    // another page's id, or none, is another window's change
    tell({ type: "token-changed", key: "canopy.token.http://b", from: "someone-else" });
    tell({ type: "token-changed", key: "canopy.token.http://b", from: null });
    await Bun.sleep(10);
    expect(got).toEqual(["canopy.token.http://b"]);
    expect(calls.filter((c) => c.cmd === "hello").length).toBe(3);
  });

  test("two loads of the page have ids of their own", async () => {
    fake({ hello: HELLO });
    const one = await load();
    await one.appReady();
    one.tokenStore()!.setItem("canopy.token.http://a", "t2");
    const first = fromOf(calls.at(-1));
    const two = await load();
    await two.appReady();
    two.tokenStore()!.setItem("canopy.token.http://a", "t3");
    expect(typeof first).toBe("string");
    expect(fromOf(calls.at(-1))).not.toBe(first);
  });

  test("an event that is not the shell's tells nothing", async () => {
    fake({ hello: HELLO });
    const { appReady, onTokenChanged, onNoteClick } = await load();
    await appReady();
    const got: unknown[] = [];
    onTokenChanged((key) => got.push(key));
    onNoteClick((key) => got.push(key));
    for (const detail of [null, "token-changed", {}, { type: "other", key: "k" }]) tell(detail);
    pageWindow().dispatchEvent(new CustomEvent("token-changed", { detail: { key: "k" } }));
    await Bun.sleep(10);
    expect(got).toEqual([]);
    expect(calls.filter((c) => c.cmd === "hello").length).toBe(1);
  });

  test("another window's change reaches the callback and the store", async () => {
    const shell = fake({ hello: HELLO });
    const { appReady, tokenStore, onTokenChanged } = await load();
    await appReady();
    const got = new Promise<string | null>((resolve) => onTokenChanged(resolve));
    shell.hello = { ...HELLO, tokens: { "canopy.token.http://a": "t9", "canopy.token.http://b": "t8" } };
    tell({ type: "token-changed", key: "canopy.token.http://b", from: "other" });
    expect(await got).toBe("canopy.token.http://b");
    expect(calls.filter((c) => c.cmd === "hello").length).toBe(2);
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t9");
    expect(tokenStore()!.getItem("canopy.token.http://b")).toBe("t8");
  });

  test("two changes that land within one hello both reach the callback", async () => {
    const shell = fake({ hello: HELLO });
    const { appReady, tokenStore, onTokenChanged } = await load();
    await appReady();
    const got: (string | null)[] = [];
    onTokenChanged((key) => got.push(key));
    let release = () => {};
    shell.gate = new Promise<void>((resolve) => (release = resolve));
    tell({ type: "token-changed", key: "canopy.token.http://a", from: "other" });
    tell({ type: "token-changed", key: "canopy.token.http://b", from: "other" });
    shell.hello = { ...HELLO, tokens: { "canopy.token.http://a": "t9", "canopy.token.http://b": "t8" } };
    release();
    await Bun.sleep(10);
    expect(calls.filter((c) => c.cmd === "hello").length).toBe(3);
    expect(got.toSorted()).toEqual(["canopy.token.http://a", "canopy.token.http://b"]);
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t9");
    expect(tokenStore()!.getItem("canopy.token.http://b")).toBe("t8");
  });

  test("a change with no key among others tells the page to look at every token once", async () => {
    const shell = fake({ hello: HELLO });
    const { appReady, onTokenChanged } = await load();
    await appReady();
    const got: (string | null)[] = [];
    onTokenChanged((key) => got.push(key));
    let release = () => {};
    shell.gate = new Promise<void>((resolve) => (release = resolve));
    tell({ type: "token-changed", from: "other" });
    tell({ type: "token-changed", key: "canopy.token.http://a", from: "other" });
    release();
    await Bun.sleep(10);
    expect(got).toEqual([null]);
  });

  test("the waiting count goes to the shell once per change", async () => {
    fake({ hello: { ...HELLO, commands: [...HELLO.commands, "set_count"] } });
    const { appReady, setCount } = await load();
    await appReady();
    setCount(3);
    expect(calls.at(-1)).toEqual({ cmd: "set_count", args: { count: 3 } });
    setCount(3);
    expect(calls.filter((c) => c.cmd === "set_count").length).toBe(1);
    setCount(-2);
    expect(calls.at(-1)).toEqual({ cmd: "set_count", args: { count: 0 } });
    setCount(2.7);
    expect(calls.at(-1)).toEqual({ cmd: "set_count", args: { count: 2 } });
    setCount(Number.NaN);
    expect(calls.at(-1)).toEqual({ cmd: "set_count", args: { count: 0 } });
    expect(calls.filter((c) => c.cmd === "set_count").length).toBe(4);
  });

  test("a shell that refuses the count does not throw", async () => {
    fake({ hello: { ...HELLO, commands: [...HELLO.commands, "set_count"] }, refuse: ["set_count"] });
    const { appReady, setCount } = await load();
    await appReady();
    expect(() => setCount(1)).not.toThrow();
    await Bun.sleep(0);
    expect(calls.at(-1)).toEqual({ cmd: "set_count", args: { count: 1 } });
  });

  test("in a browser, or in a shell without the commands, the count and the window stay put", async () => {
    const browser = await load();
    await browser.appReady();
    browser.setCount(3);
    browser.showWindow();
    expect(calls).toEqual([]);
    fake({ hello: HELLO });
    const older = await load();
    await older.appReady();
    older.setCount(3);
    older.showWindow();
    expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
  });

  test("showWindow asks the shell to show this window", async () => {
    fake({ hello: { ...HELLO, commands: [...HELLO.commands, "show_window"] } });
    const { appReady, showWindow } = await load();
    await appReady();
    showWindow();
    expect(calls.at(-1)).toEqual({ cmd: "show_window" });
  });

  test("showBackends asks the shell for its backends screen, and only a shell that has one", async () => {
    fake({ hello: { ...HELLO, commands: [...HELLO.commands, "show_backends"] } });
    const { appReady, showBackends } = await load();
    await appReady();
    showBackends();
    expect(calls.at(-1)).toEqual({ cmd: "show_backends" });
    calls = [];
    fake({ hello: HELLO });
    const older = await load();
    await older.appReady();
    older.showBackends();
    expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
  });

  test("the shell signs in at a gate that says where an app starts, from an https page, and nowhere else", async () => {
    const login = "https://auth.example/_gate/login?next=https%3A%2F%2Fb.example%2Fapi%2Fauth&handoff=%2F_gate%2Fapp";
    const able = { ...HELLO, commands: [...HELLO.commands, "gate_sign_in"] };
    fake({ hello: able });
    frame({ hello: able });
    const shell = await load();
    await shell.appReady();
    expect(shell.takesGate(login)).toBe(true);
    for (const no of ["https://auth.example/_gate/login?next=x", "/_gate/login?handoff=/x", ""]) expect(shell.takesGate(no)).toBe(false);
    await shell.gateSignIn(login);
    expect(posts.at(-1)).toEqual({ name: "canopyCall", body: { cmd: "gate_sign_in", args: { login } } });

    frame({ hello: able, refuse: ["gate_sign_in"] });
    await expect(shell.gateSignIn(login)).rejects.toThrow("refused");

    frame({ hello: able, address: "http://127.0.0.1:7850/" });
    expect(shell.takesGate(login)).toBe(false);
    frame({ hello: HELLO });
    const older = await load();
    await older.appReady();
    expect(older.takesGate(login)).toBe(false);
    await expect(older.gateSignIn(login)).rejects.toThrow();
  });

  test("a phone's shell keeps no tokens, so the page's own storage is the store", async () => {
    fake({ hello: { version: 1, platform: "android", commands: ["hello", "show_backends"], tokens: {}, vault: "page", notes: "denied" } });
    const { appReady, inApp, keepsTokens, tokenStore, vaultDown, bridgeBarred, appInfo, noteState, has } = await load();
    await appReady();
    expect(inApp()).toBe(true);
    expect(appInfo()).toEqual({ version: 1, platform: "android" });
    expect(keepsTokens()).toBe(false);
    // null sends callerToken.ts to localStorage, as in a browser
    expect(tokenStore()).toBeNull();
    expect(vaultDown()).toBe(false);
    expect(bridgeBarred()).toBe(false);
    // a shell that names no notify has no permission to report
    expect(noteState()).toBeNull();
    expect(has("show_backends")).toBe(true);
    expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
  });

  test("a desktop shell keeps the page's tokens, and a browser has no shell to keep them", async () => {
    const browser = await load();
    await browser.appReady();
    expect(browser.keepsTokens()).toBe(false);
    fake({ hello: HELLO });
    const { appReady, keepsTokens, tokenStore } = await load();
    await appReady();
    expect(keepsTokens()).toBe(true);
    expect(tokenStore()).not.toBeNull();
  });

  test("a change that lands while this window's own write is on its way keeps that write", async () => {
    const shell = fake({ hello: HELLO, hold: ["token_set"] });
    const { appReady, tokenStore, onTokenChanged } = await load();
    await appReady();
    const got = new Promise<string | null>((resolve) => onTokenChanged(resolve));
    // the shell answers hello from before this window's write reached it
    tokenStore()!.setItem("canopy.token.http://c", "t3");
    shell.hello = { ...HELLO, tokens: { "canopy.token.http://b": "t8" } };
    tell({ type: "token-changed", key: "canopy.token.http://b", from: "other" });
    await got;
    expect(tokenStore()!.getItem("canopy.token.http://c")).toBe("t3");
    expect(tokenStore()!.getItem("canopy.token.http://b")).toBe("t8");
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBeNull();
  });

  describe("system notifications", () => {
    const NOTES = { ...HELLO, commands: [...HELLO.commands, "notify", "notify_ask"], notes: "granted" };
    const NOTE = { title: "canopy asks", body: "web: which branch?", key: "ask:web:1" };

    test("showAppNote sends exactly the title, body and key, and says the shell took it", async () => {
      fake({ hello: NOTES });
      const { appReady, showAppNote, noteState } = await load();
      await appReady();
      expect(noteState()).toBe("granted");
      expect(showAppNote({ ...NOTE, repoId: "r1" } as typeof NOTE)).toBe(true);
      expect(calls.at(-1)).toEqual({ cmd: "notify", args: NOTE });
    });

    test("a notice carries its item's path, and a click hands the path back when it is one", async () => {
      fake({ hello: NOTES });
      const { appReady, showAppNote, onNoteClick } = await load();
      await appReady();
      expect(showAppNote({ ...NOTE, path: "/?repo=r1" })).toBe(true);
      expect(calls.at(-1)).toEqual({ cmd: "notify", args: { ...NOTE, path: "/?repo=r1" } });
      const got: unknown[] = [];
      onNoteClick((key, path) => got.push([key, path]));
      tell({ type: "note-clicked", key: "k", path: "/?repo=r1" });
      for (const path of [undefined, 3, "//evil.example/", "https://evil.example/", "javascript:0"]) tell({ type: "note-clicked", key: "k", path });
      expect(got).toEqual([["k", "/?repo=r1"], ...Array.from({ length: 5 }, () => ["k", null])]);
    });

    test("in a browser there is no permission to read and the shell takes nothing", async () => {
      const { appReady, showAppNote, noteState } = await load();
      await appReady();
      expect(noteState()).toBeNull();
      expect(showAppNote(NOTE)).toBe(false);
      expect(calls).toEqual([]);
    });

    test("showAppNote leaves the notice alone when permission is not granted", async () => {
      for (const notes of ["default", "denied", "maybe"]) {
        fake({ hello: { ...NOTES, notes } });
        const { appReady, showAppNote, noteState } = await load();
        await appReady();
        expect(noteState()).toBe(notes === "default" ? "default" : "denied");
        expect(showAppNote(NOTE)).toBe(false);
        expect(calls.some((c) => c.cmd === "notify")).toBe(false);
        calls = [];
      }
    });

    test("a shell without notify takes nothing", async () => {
      fake({ hello: { ...HELLO, notes: "granted" } });
      const { appReady, showAppNote } = await load();
      await appReady();
      expect(showAppNote(NOTE)).toBe(false);
      expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
    });

    test("askNotes asks the shell and keeps what it answered", async () => {
      fake({ hello: { ...NOTES, notes: "default" }, give: { notify_ask: "granted" } });
      const { appReady, askNotes, noteState, showAppNote } = await load();
      await appReady();
      expect(noteState()).toBe("default");
      expect(await askNotes()).toBe("granted");
      expect(calls.at(-1)).toEqual({ cmd: "notify_ask" });
      expect(noteState()).toBe("granted");
      expect(showAppNote(NOTE)).toBe(true);
    });

    test("askNotes keeps the state it had when the shell refuses", async () => {
      fake({ hello: { ...NOTES, notes: "default" }, refuse: ["notify_ask"] });
      const { appReady, askNotes, noteState } = await load();
      await appReady();
      expect(await askNotes()).toBe("default");
      expect(noteState()).toBe("default");
    });

    test("a later answer of granted lets showAppNote through", async () => {
      fake({ hello: { ...NOTES, commands: [...NOTES.commands, "notify_state"], notes: "denied" }, give: { notify_state: "granted" } });
      const { appReady, showAppNote, refreshNotes, noteState, onNotesChanged } = await load();
      await appReady();
      let told = 0;
      onNotesChanged(() => told++);
      expect(showAppNote(NOTE)).toBe(false);
      expect(await refreshNotes()).toBe("granted");
      expect(calls.at(-1)).toEqual({ cmd: "notify_state" });
      expect(noteState()).toBe("granted");
      expect(told).toBe(1);
      expect(showAppNote(NOTE)).toBe(true);
      expect(calls.at(-1)).toEqual({ cmd: "notify", args: NOTE });
    });

    test("reads that land together ask the shell once", async () => {
      fake({ hello: { ...NOTES, commands: [...NOTES.commands, "notify_state"], notes: "denied" }, give: { notify_state: "granted" } });
      const { appReady, refreshNotes } = await load();
      await appReady();
      expect(await Promise.all([refreshNotes(), refreshNotes()])).toEqual(["granted", "granted"]);
      expect(calls.filter((c) => c.cmd === "notify_state").length).toBe(1);
    });

    test("a shell without notify_state, or one that refuses it, keeps the state it had", async () => {
      fake({ hello: { ...NOTES, notes: "denied" } });
      const older = await load();
      await older.appReady();
      expect(await older.refreshNotes()).toBe("denied");
      expect(calls.some((c) => c.cmd === "notify_state")).toBe(false);
      fake({ hello: { ...NOTES, commands: [...NOTES.commands, "notify_state"], notes: "default" }, refuse: ["notify_state"] });
      const refusing = await load();
      await refusing.appReady();
      expect(await refusing.refreshNotes()).toBe("default");
      expect(refusing.noteState()).toBe("default");
    });

    test("a shell with no answer yet is asked until it has one, by one loop", async () => {
      const answers: Parameters<typeof fake>[0] = { hello: { ...NOTES, commands: [...NOTES.commands, "notify_state"], notes: "default" }, refuse: ["notify_state"], give: { notify_state: "granted" } };
      fake(answers);
      const { appReady, noteState, onNotesChanged } = await load();
      const wait = globalThis.setTimeout;
      const due: (() => void)[] = [];
      globalThis.setTimeout = ((go: () => void) => due.push(go)) as unknown as typeof setTimeout;
      try {
        const reads = () => calls.filter((c) => c.cmd === "notify_state").length;
        const settle = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };
        await appReady();
        let told = 0;
        onNotesChanged(() => told++);
        await settle();
        expect([reads(), due.length, noteState()]).toEqual([1, 1, "default"]);
        due.shift()!();
        await settle();
        expect([reads(), due.length, noteState()]).toEqual([2, 1, "default"]);
        // a second hello, after another window's write, starts no second loop
        tell({ type: "token-changed", key: "k", from: "other" });
        await settle();
        expect([calls.filter((c) => c.cmd === "hello").length, reads(), due.length]).toEqual([2, 2, 1]);
        answers.refuse = [];
        due.shift()!();
        await settle();
        expect([reads(), due.length, noteState(), told]).toEqual([3, 0, "granted", 1]);
      } finally {
        globalThis.setTimeout = wait;
      }
    });

    test("in a browser there is nothing to read again", async () => {
      const { appReady, refreshNotes } = await load();
      await appReady();
      expect(await refreshNotes()).toBeNull();
      expect(calls).toEqual([]);
    });

    test("the page reads the permission again when its window shows or gains focus", async () => {
      const doc = Object.assign(new EventTarget(), { hidden: true });
      const win = new EventTarget();
      Object.assign(globalThis, { document: doc, window: win });
      fake({ hello: { ...NOTES, commands: [...NOTES.commands, "notify_state"], notes: "denied" }, give: { notify_state: "granted" } });
      const { appReady, noteState } = await load();
      await appReady();
      const reads = () => calls.filter((c) => c.cmd === "notify_state").length;
      // hidden: nothing to draw, so nothing is read
      doc.dispatchEvent(new Event("visibilitychange"));
      expect(reads()).toBe(0);
      doc.hidden = false;
      doc.dispatchEvent(new Event("visibilitychange"));
      await Bun.sleep(0);
      expect(reads()).toBe(1);
      expect(noteState()).toBe("granted");
      win.dispatchEvent(new Event("focus"));
      await Bun.sleep(0);
      expect(reads()).toBe(2);
    });

    test("a click on a notification with a key reaches the callback with that key", async () => {
      fake({ hello: NOTES });
      const { appReady, onNoteClick } = await load();
      await appReady();
      const got: string[] = [];
      onNoteClick((key) => got.push(key));
      tell({ type: "note-clicked", key: "ask:web:1" });
      expect(got).toEqual(["ask:web:1"]);
    });

    test("a click callback set before hello answers hears the click", async () => {
      fake({ hello: NOTES });
      const { appReady, onNoteClick } = await load();
      const got: string[] = [];
      onNoteClick((key) => got.push(key));
      await appReady();
      tell({ type: "note-clicked", key: "ask:web:1" });
      expect(got).toEqual(["ask:web:1"]);
    });

    test("a click with no key calls nothing", async () => {
      fake({ hello: NOTES });
      const { appReady, onNoteClick } = await load();
      await appReady();
      const got: string[] = [];
      onNoteClick((key) => got.push(key));
      tell({ type: "note-clicked" });
      tell({ type: "note-clicked", key: 3 });
      tell(null);
      tell("ask:web:1");
      expect(got).toEqual([]);
    });

    test("in a browser a click listener asks nothing and hears nothing", async () => {
      pageWindow();
      const { appReady, onNoteClick } = await load();
      await appReady();
      const got: string[] = [];
      onNoteClick((key) => got.push(key));
      tell({ type: "note-clicked", key: "ask:web:1" });
      expect(calls).toEqual([]);
      expect(got).toEqual([]);
    });
  });

  describe("an https page in the Mac app", () => {
    const KEY = "canopy.token.https://a.example:8443";
    const SECURE = { ...HELLO, commands: ["hello", "token_set", "token_remove", "set_count", "notify", "notify_ask", "notify_state", "show_window"], tokens: { [KEY]: "t1" }, notes: "granted" };

    test("asks hello through the reply handler and never through Tauri", async () => {
      fake({ hello: { ...HELLO, tokens: { [KEY]: "from-tauri" } } });
      frame({ hello: SECURE });
      const { appReady, inApp, tokenStore, noBridge, bridgeBarred, vaultDown } = await load();
      await appReady();
      expect(posts).toEqual([{ name: "canopyHello", body: "hello" }]);
      expect(calls).toEqual([]);
      expect(inApp()).toBe(true);
      expect(noBridge()).toBe(false);
      expect(bridgeBarred()).toBe(false);
      expect(vaultDown()).toBe(false);
      expect(tokenStore()!.getItem(KEY)).toBe("t1");
    });

    test("sends every command through the reply handler", async () => {
      fake({ hello: HELLO });
      frame({ hello: SECURE, give: { notify_state: "denied", notify_ask: "granted" } });
      const { appReady, tokenStore, setCount, showWindow, showAppNote, refreshNotes, askNotes } = await load();
      await appReady();
      tokenStore()!.setItem(KEY, "t2");
      tokenStore()!.removeItem(KEY);
      setCount(3);
      showWindow();
      expect(showAppNote({ title: "Done", body: "web", key: "done:1" })).toBe(true);
      expect(await refreshNotes()).toBe("denied");
      expect(await askNotes()).toBe("granted");
      const sent = posts.slice(1);
      expect(sent.every((p) => p.name === "canopyCall")).toBe(true);
      expect(sent.map((p) => p.body)).toEqual([
        { cmd: "token_set", args: { key: KEY, value: "t2", from: expect.any(String) } },
        { cmd: "token_remove", args: { key: KEY, from: expect.any(String) } },
        { cmd: "set_count", args: { count: 3 } },
        { cmd: "show_window", args: {} },
        { cmd: "notify", args: { title: "Done", body: "web", key: "done:1" } },
        { cmd: "notify_state", args: {} },
        { cmd: "notify_ask", args: {} },
      ]);
      expect(calls).toEqual([]);
    });

    test("asks hello again through the reply handler when another window changed a token", async () => {
      fake({ hello: HELLO });
      const answers = { hello: SECURE as unknown };
      frame(answers);
      const { appReady, tokenStore, onTokenChanged } = await load();
      await appReady();
      const told: (string | null)[] = [];
      onTokenChanged((key) => told.push(key));
      answers.hello = { ...SECURE, tokens: { [KEY]: "t9" } };
      tell({ type: "token-changed", key: KEY, from: "another-page" });
      await Bun.sleep(0);
      expect(posts.filter((p) => p.name === "canopyHello").length).toBe(2);
      expect(tokenStore()!.getItem(KEY)).toBe("t9");
      expect(told).toEqual([KEY]);
      expect(calls).toEqual([]);
    });

    test("a refused hello bars the bridge and never falls back to the page's own storage", async () => {
      fake({ hello: { ...HELLO, tokens: { [KEY]: "from-tauri" } } });
      frame({});
      const { appReady, inApp, tokenStore, noBridge, bridgeBarred, has } = await load();
      await appReady();
      expect(inApp()).toBe(false);
      expect(bridgeBarred()).toBe(true);
      expect(noBridge()).toBe(false);
      expect(has("set_count")).toBe(false);
      // the page gets a store of its own, with nothing in it and nothing behind it
      const store = tokenStore();
      expect(store).not.toBeNull();
      expect(store!.getItem(KEY)).toBeNull();
      store!.setItem(KEY, "t-session");
      expect(store!.getItem(KEY)).toBe("t-session");
      expect(posts).toEqual([{ name: "canopyHello", body: "hello" }]);
      expect(calls).toEqual([]);
    });

    test("a reply handler that throws is a refusal too", async () => {
      fake({ hello: HELLO });
      frame({ hello: SECURE, throws: true });
      const { appReady, bridgeBarred, tokenStore } = await load();
      await appReady();
      expect(bridgeBarred()).toBe(true);
      expect(tokenStore()!.getItem(KEY)).toBeNull();
      expect(calls).toEqual([]);
    });

    test("an answer that is not a hello bars the bridge", async () => {
      fake({ hello: HELLO });
      frame({ hello: { version: "1", tokens: { [KEY]: "t1" } } });
      const { appReady, bridgeBarred, inApp } = await load();
      await appReady();
      expect(inApp()).toBe(false);
      expect(bridgeBarred()).toBe(true);
    });

    test("a store the shell could not reach is said, and the page stays in the app", async () => {
      fake({ hello: HELLO });
      frame({ hello: { ...SECURE, tokens: {}, vault: "unavailable" }, refuse: ["token_set"] });
      const { appReady, inApp, vaultDown, bridgeBarred, tokenStore } = await load();
      await appReady();
      expect(inApp()).toBe(true);
      expect(vaultDown()).toBe(true);
      expect(bridgeBarred()).toBe(false);
      tokenStore()!.setItem(KEY, "t-session");
      await Bun.sleep(0);
      expect(tokenStore()!.getItem(KEY)).toBe("t-session");
    });

    test("an http page keeps Tauri's protocol with the handlers on its window", async () => {
      fake({ hello: { ...HELLO, commands: [...HELLO.commands, "set_count", "show_window"] } });
      frame({ hello: SECURE, address: "http://127.0.0.1:7850/" });
      const { appReady, inApp, tokenStore, setCount, showWindow } = await load();
      await appReady();
      expect(inApp()).toBe(true);
      expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t1");
      tokenStore()!.setItem("canopy.token.http://a", "t2");
      setCount(1);
      showWindow();
      expect(posts).toEqual([]);
      expect(calls.map((c) => c.cmd)).toEqual(["hello", "token_set", "set_count", "show_window"]);
      // a command with no arguments goes to Tauri with none, as before
      expect(calls.at(-1)).toEqual({ cmd: "show_window" });
    });

    test("an https page in an app without the handlers runs as a browser page, as before", async () => {
      fake({});
      (globalThis as { location?: unknown }).location = new URL("https://a.example:8443/");
      const { appReady, inApp, tokenStore, noBridge, bridgeBarred } = await load();
      await appReady();
      expect(inApp()).toBe(false);
      expect(noBridge()).toBe(true);
      expect(bridgeBarred()).toBe(false);
      expect(tokenStore()).toBeNull();
      expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
    });

    test("in a browser on https the handlers alone are no app", async () => {
      frame({ hello: SECURE });
      const { appReady, inApp, tokenStore, bridgeBarred } = await load();
      await appReady();
      expect(inApp()).toBe(false);
      expect(bridgeBarred()).toBe(false);
      expect(tokenStore()).toBeNull();
      expect(posts).toEqual([]);
    });

    test("one of the two handlers alone is not the door", async () => {
      fake({ hello: HELLO });
      frame({ hello: SECURE });
      delete (globalThis as { webkit?: { messageHandlers: Record<string, unknown> } }).webkit!.messageHandlers.canopyCall;
      const { appReady, inApp } = await load();
      await appReady();
      expect(inApp()).toBe(true);
      expect(posts).toEqual([]);
      expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
    });
  });
});

describe("push in the Android app", () => {
  const phone = { ...HELLO, platform: "android", vault: "page", tokens: {}, commands: ["hello", "notify", "push_on", "push_off"] };

  test("a shell that names the commands gives the phone's token and the page's id", async () => {
    fake({ hello: phone, give: { push_on: { token: "tok", page: "p1" } } });
    const shell = await load();
    await shell.appReady();
    expect(shell.offersPush()).toBe(true);
    expect(await shell.shellPushOn()).toEqual({ token: "tok", page: "p1" });
    await shell.shellPushOff();
    expect(calls.map((c) => c.cmd)).toContain("push_off");
  });

  test("a refusal keeps the shell's words, and half an answer is no token", async () => {
    fake({ hello: phone, refuse: ["push_on"] });
    const refused = await load();
    await refused.appReady();
    await expect(refused.shellPushOn()).rejects.toThrow("push_on refused");
    fake({ hello: phone, give: { push_on: { token: "tok" } } });
    const half = await load();
    await half.appReady();
    await expect(half.shellPushOn()).rejects.toThrow("no push token");
  });

  test("a build without Firebase offers none and is asked for none", async () => {
    fake({ hello: { ...phone, commands: ["hello", "notify"] } });
    const shell = await load();
    await shell.appReady();
    expect(shell.offersPush()).toBe(false);
    await expect(shell.shellPushOn()).rejects.toThrow("no push");
    await shell.shellPushOff();
    expect(calls.filter((c) => c.cmd.startsWith("push_"))).toEqual([]);
  });
});

describe("saving a file in the Android app", () => {
  const phone = { ...HELLO, platform: "android", vault: "page", tokens: {}, commands: ["hello", "save_part", "set_bars"] };
  const saved = () => calls.filter((c) => c.cmd === "save_part").map((c) => c.args as { id: string | null; name: string; part: string; last: boolean });

  test("a file goes over in parts that name it, and the parts make the file again", async () => {
    fake({ hello: phone, give: { save_part: "f1" } });
    const shell = await load();
    await shell.appReady();
    expect(shell.savesFiles()).toBe(true);
    const bytes = new Uint8Array(shell.SAVE_PART * 2 + 7).map((_, n) => (n * 31) % 251);
    await shell.appSave(new Blob([bytes]), "log.txt");
    expect(saved().map(({ id, name, last }) => ({ id, name, last }))).toEqual([
      { id: null, name: "log.txt", last: false },
      { id: "f1", name: "log.txt", last: false },
      { id: "f1", name: "log.txt", last: true },
    ]);
    const back = Buffer.concat(saved().map((p) => Buffer.from(p.part, "base64")));
    expect(back.equals(Buffer.from(bytes))).toBe(true);
  });

  test("an empty file is one part, and a file of exactly one part sends no empty one after it", async () => {
    fake({ hello: phone, give: { save_part: "f1" } });
    const shell = await load();
    await shell.appReady();
    await shell.appSave(new Blob([]), "empty");
    expect(saved()).toEqual([{ id: null, name: "empty", part: "", last: true }]);
    calls = [];
    await shell.appSave(new Blob([new Uint8Array(shell.SAVE_PART)]), "one");
    expect(saved().map((p) => p.last)).toEqual([true]);
  });

  test("a refused part ends the save, and a shell without the command is asked for none", async () => {
    fake({ hello: phone, refuse: ["save_part"] });
    const refused = await load();
    await refused.appReady();
    await expect(refused.appSave(new Blob(["x"]), "x")).rejects.toThrow("save_part refused");
    calls = [];
    fake({ hello: { ...phone, commands: ["hello"] } });
    const old = await load();
    await old.appReady();
    expect(old.savesFiles()).toBe(false);
    await expect(old.appSave(new Blob(["x"]), "x")).rejects.toThrow("does not save");
    old.setBars(true, "rgb(1, 2, 3)");
    expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
  });

  test("the bars get the page's color as a number, in either form a browser computes", async () => {
    fake({ hello: phone });
    const shell = await load();
    await shell.appReady();
    shell.setBars(true, "rgb(18, 26, 20)");
    shell.setBars(false, "color(srgb 1 0.5 0)");
    shell.setBars(false, "transparent");
    expect(calls.filter((c) => c.cmd === "set_bars").map((c) => c.args)).toEqual([
      { dark: true, color: 0x121a14 },
      { dark: false, color: 0xff8000 },
    ]);
  });
});
