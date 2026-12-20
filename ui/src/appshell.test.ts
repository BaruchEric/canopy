import { afterEach, describe, expect, test } from "bun:test";

type Shell = typeof import("./appshell");
type Call = { cmd: string; args?: Record<string, unknown> };
type Handler = (event: { payload: unknown }) => void;

/** the calls the stand-in shell took, in order */
let calls: Call[] = [];
/** each event.listen: its event, handler and options */
let listens: { event: string; handler: Handler; options?: unknown }[] = [];

const HELLO = { version: 1, platform: "macos", commands: ["hello", "token_set", "token_remove"], tokens: { "canopy.token.http://a": "t1" }, vault: "ok", notes: "default", window: "main" };

/** A stand-in for the shell's `__TAURI__`: `hello` answers what `answers.hello`
 *  holds when it answers, or rejects, and waits for `answers.gate` first when
 *  one is set; a command named in `refuse` rejects, one in `hold` never
 *  answers; a command named in `give` answers what it holds; the rest
 *  resolve with null. */
function fake(answers: { hello?: unknown; refuse?: string[]; hold?: string[]; gate?: Promise<void>; give?: Record<string, unknown> }) {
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
    event: {
      listen: (event: string, handler: Handler, options?: unknown) => {
        listens.push({ event, handler, options });
        return Promise.resolve(() => {});
      },
    },
  };
  return answers;
}

let n = 0;
/** a copy of the module of its own, with nothing asked yet */
const load = (): Promise<Shell> => import(`./appshell.ts?n=${++n}`);

afterEach(() => {
  delete (globalThis as { __TAURI__?: unknown }).__TAURI__;
  delete (globalThis as { document?: unknown }).document;
  delete (globalThis as { window?: unknown }).window;
  calls = [];
  listens = [];
});

describe("the page's door to the app shell", () => {
  test("in a browser nothing is there", async () => {
    const { appReady, inApp, tokenStore, has, appTooOld, appInfo } = await load();
    await appReady();
    expect(inApp()).toBe(false);
    expect(tokenStore()).toBeNull();
    expect(has("notify")).toBe(false);
    expect(appTooOld()).toBe(false);
    expect(appInfo()).toBeNull();
  });

  test("hello seeds the store before the page reads a token", async () => {
    fake({ hello: HELLO });
    const { appReady, inApp, tokenStore, has, appInfo } = await load();
    await appReady();
    await appReady();
    expect(inApp()).toBe(true);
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
    expect(calls.at(-1)).toEqual({ cmd: "token_set", args: { key: "canopy.token.http://a", value: "t2" } });
    tokenStore()!.removeItem("canopy.token.http://a");
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBeNull();
    expect(calls.at(-1)).toEqual({ cmd: "token_remove", args: { key: "canopy.token.http://a" } });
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
    expect(calls.at(-1)).toEqual({ cmd: "token_set", args: { key: "canopy.token.http://a", value: "t2" } });
    expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t2");
  });

  test("a hello that fails means not in an app", async () => {
    fake({});
    const { appReady, inApp, tokenStore, appTooOld, has } = await load();
    await appReady();
    expect(calls.map((c) => c.cmd)).toEqual(["hello"]);
    expect(inApp()).toBe(false);
    expect(tokenStore()).toBeNull();
    expect(appTooOld()).toBe(false);
    expect(has("hello")).toBe(false);
  });

  test("an answer that is not a hello means not in an app", async () => {
    fake({ hello: { version: "1", tokens: {} } });
    const { appReady, inApp, tokenStore } = await load();
    await appReady();
    expect(inApp()).toBe(false);
    expect(tokenStore()).toBeNull();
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

  test("the page listens for changes sent to its own window only", async () => {
    fake({ hello: { ...HELLO, window: "pop-3" } });
    const { appReady } = await load();
    await appReady();
    expect(listens.map((l) => ({ event: l.event, options: l.options }))).toEqual([
      { event: "token-changed", options: { target: "pop-3" } },
      { event: "note-clicked", options: { target: "pop-3" } },
    ]);
  });

  test("another window's change reaches the callback and the store", async () => {
    const shell = fake({ hello: HELLO });
    const { appReady, tokenStore, onTokenChanged } = await load();
    await appReady();
    const got = new Promise<string | null>((resolve) => onTokenChanged(resolve));
    shell.hello = { ...HELLO, tokens: { "canopy.token.http://a": "t9", "canopy.token.http://b": "t8" } };
    listens[0]!.handler({ payload: { key: "canopy.token.http://b" } });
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
    listens[0]!.handler({ payload: { key: "canopy.token.http://a" } });
    listens[0]!.handler({ payload: { key: "canopy.token.http://b" } });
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
    listens[0]!.handler({ payload: {} });
    listens[0]!.handler({ payload: { key: "canopy.token.http://a" } });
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

  test("a change that lands while this window's own write is on its way keeps that write", async () => {
    const shell = fake({ hello: HELLO, hold: ["token_set"] });
    const { appReady, tokenStore, onTokenChanged } = await load();
    await appReady();
    const got = new Promise<string | null>((resolve) => onTokenChanged(resolve));
    // the shell answers hello from before this window's write reached it
    tokenStore()!.setItem("canopy.token.http://c", "t3");
    shell.hello = { ...HELLO, tokens: { "canopy.token.http://b": "t8" } };
    listens[0]!.handler({ payload: { key: "canopy.token.http://b" } });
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

    /** the page's listener for the shell's note-clicked event */
    const noteClicks = () => listens.find((l) => l.event === "note-clicked")!;

    test("a click on a notification with a key reaches the callback with that key", async () => {
      fake({ hello: NOTES });
      const { appReady, onNoteClick } = await load();
      await appReady();
      const got: string[] = [];
      onNoteClick((key) => got.push(key));
      expect(noteClicks().options).toEqual({ target: "main" });
      noteClicks().handler({ payload: { key: "ask:web:1" } });
      expect(got).toEqual(["ask:web:1"]);
    });

    test("a click callback set before hello answers hears the click", async () => {
      fake({ hello: NOTES });
      const { appReady, onNoteClick } = await load();
      const got: string[] = [];
      onNoteClick((key) => got.push(key));
      await appReady();
      noteClicks().handler({ payload: { key: "ask:web:1" } });
      expect(got).toEqual(["ask:web:1"]);
    });

    test("a click with no key calls nothing", async () => {
      fake({ hello: NOTES });
      const { appReady, onNoteClick } = await load();
      await appReady();
      const got: string[] = [];
      onNoteClick((key) => got.push(key));
      noteClicks().handler({ payload: {} });
      noteClicks().handler({ payload: { key: 3 } });
      noteClicks().handler({ payload: null });
      noteClicks().handler({ payload: "ask:web:1" });
      expect(got).toEqual([]);
    });

    test("in a browser a click listener asks nothing", async () => {
      const { appReady, onNoteClick } = await load();
      await appReady();
      onNoteClick(() => {});
      expect(calls).toEqual([]);
      expect(listens).toEqual([]);
    });
  });
});
