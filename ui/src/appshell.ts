/* The page's one door to the canopy app shell (FR-093). Inside the app the
   shell puts `__TAURI__` on the page, and this module is the only page file
   that reads it. It asks the shell `hello` once, before the page starts, and
   keeps what it answered: the shell's version, its platform, the commands it
   offers and this backend's tokens. In a desktop app the page's tokens live
   in the shell's store, not in localStorage. A phone's shell keeps none and
   says so (`vault: "page"`): there the page keeps its own, in the web
   view's storage, which is private to the app. The shell tells the page things by a
   `canopy-shell` event on its window, since Tauri's own events do not reach
   a window the page opened. In a browser there is no shell, and every
   answer here says so. On an https backend the Mac app's shell is reached
   through two reply handlers WebKit puts on the page, since the page cannot
   fetch Tauri's own protocol from there: their answers come back to this
   frame alone. The module imports nothing. */

const PLATFORMS = ["macos", "windows", "linux", "android", "ios"] as const;
export type AppPlatform = (typeof PLATFORMS)[number];

/** the oldest shell version this page works with in full */
export const APP_MIN = 1;

/** the shell's notification permission, as the browser's Notification words it */
export type NoteState = "granted" | "default" | "denied";

/** the part of `__TAURI__` this module uses */
interface Tauri {
  core: {
    invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
  };
}

/** One of WebKit's reply handlers: what it answers comes back to the frame
 *  that posted, as a promise. */
interface FramePort {
  postMessage: (body: unknown) => Promise<unknown>;
}

/** How this page reaches the shell. */
interface Door {
  /** the shell's answers are bound to this frame: an https page in the Mac app */
  framed: boolean;
  hello: () => Promise<unknown>;
  call: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
}

/** the event the shell dispatches on the page's window */
export const SHELL_EVENT = "canopy-shell";

/** what the shell answers to `hello`, as far as the page uses it */
interface Hello {
  version: number;
  platform: AppPlatform;
  commands: string[];
  tokens: Record<string, string>;
  /** whether the shell reached its token store, or `page` when the shell
   *  keeps no tokens and the page keeps its own, as on a phone */
  vault: "ok" | "unavailable" | "page";
  notes: NoteState;
}

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;

/** The shell, while it is on the page. A test that takes its stand-in away
 *  leaves no app behind. */
function tauri(): Tauri | null {
  const t = (globalThis as { __TAURI__?: Partial<Tauri> }).__TAURI__;
  return typeof t?.core?.invoke === "function" ? (t as Tauri) : null;
}

/** The shell's two reply handlers, on an https page whose window has them.
 *  An http page keeps Tauri's own protocol, and so does a page in an app
 *  from before the handlers. */
function framePorts(): { hello: FramePort; call: FramePort } | null {
  const g = globalThis as { location?: { protocol?: string }; webkit?: { messageHandlers?: Record<string, FramePort | undefined> } };
  if (g.location?.protocol !== "https:") return null;
  const hello = g.webkit?.messageHandlers?.canopyHello;
  const call = g.webkit?.messageHandlers?.canopyCall;
  return typeof hello?.postMessage === "function" && typeof call?.postMessage === "function" ? { hello, call } : null;
}

/** A post to a reply handler. One that throws, as when the handler has
 *  gone, is a refusal like any other. */
function post(port: FramePort, body: unknown): Promise<unknown> {
  try {
    return Promise.resolve(port.postMessage(body));
  } catch (err) {
    return Promise.reject(err instanceof Error ? err : new Error("refused"));
  }
}

/** The way to the shell from this page, or null in a browser. */
function door(): Door | null {
  const t = tauri();
  if (!t) return null;
  const ports = framePorts();
  if (ports) return { framed: true, hello: () => post(ports.hello, "hello"), call: (cmd, args) => post(ports.call, { cmd, args: args ?? {} }) };
  return { framed: false, hello: () => t.core.invoke("hello"), call: (cmd, args) => t.core.invoke(cmd, args) };
}

const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((s): s is string => typeof s === "string") : []);

const isPlatform = (v: unknown): v is AppPlatform => PLATFORMS.some((p) => p === v);

/** a permission the shell named; anything else reads as denied */
const noteOf = (v: unknown): NoteState => (v === "granted" || v === "default" ? v : "denied");

/** a hello the page can use, or null for anything else */
function helloOf(v: unknown): Hello | null {
  if (typeof v !== "object" || v === null) return null;
  const { version, platform, commands, tokens: given, vault, notes } = v as Record<string, unknown>;
  if (typeof version !== "number" || !isPlatform(platform) || typeof given !== "object" || given === null) return null;
  const tokens: Record<string, string> = {};
  for (const [k, t] of Object.entries(given)) if (typeof t === "string") tokens[k] = t;
  return { version, platform, commands: strings(commands), tokens, vault: vault === "unavailable" || vault === "page" ? vault : "ok", notes: noteOf(notes) };
}

/** This page's own id, made once at load. Its writes carry it, and the shell
 *  copies it into the change it tells every window of this origin, this one
 *  among them, so the page knows a change of its own. getRandomValues works
 *  on a plain http page, where randomUUID does not. */
const me = ((): string => {
  try {
    const bytes = new Uint8Array(8);
    globalThis.crypto.getRandomValues(bytes);
    return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  } catch {
    return Math.random().toString(16).slice(2);
  }
})();

let hello: Hello | null = null;
/** the shell is on the page and gave no usable hello over Tauri's protocol */
let refused = false;
/** the shell's reply handlers are on the page and gave no usable hello */
let barred = false;
/** this backend's tokens, by their storage key */
let tokens = new Map<string, string>();
/** this window's writes the shell has not answered yet, so a fresh hello
 *  that predates one does not undo it */
const sending = new Map<string, { n: number; value: string | null }>();
let writes = 0;
/** the latest hello asked after a change, so an older answer is dropped */
let asks = 0;
/** the keys of the changes since the page was last told; null is any key */
const missed = new Set<string | null>();
const changed: ((key: string | null) => void)[] = [];
let ready: Promise<void> | null = null;
/** the callbacks for a click on a shell notification */
const clicked: ((key: string, path: string | null) => void)[] = [];
/** the callbacks for a change of the shell's notification permission */
const notesWatch = new Set<() => void>();
/** the read of the permission on its way, so reads that land together share it */
let rereading: Promise<NoteState | null> | null = null;
/** the page is asking for a permission the system may not have said yet */
let settling = false;
/** How long after a read the shell refused the next one goes out, and how
 *  many go out in all: about 5 minutes, since the shell itself waits 2
 *  seconds for the system. */
const SETTLE = { wait: 3000, tries: 60 };

/** A hello says "default" for a person who was never asked, and also while
 *  the system has not told the shell, which can take it minutes after a
 *  first boot. This reads the permission until the shell has an answer. A
 *  shell without the command keeps what hello said. */
async function settleNotes(d: Door): Promise<void> {
  if (settling || hello?.notes !== "default" || !has("notify_state")) return;
  settling = true;
  for (let n = 0; n < SETTLE.tries && hello.notes === "default"; n++) {
    if (n > 0) await new Promise((go) => setTimeout(go, SETTLE.wait));
    try {
      keepNotes(noteOf(await d.call("notify_state")));
      break;
    } catch {
      // no answer yet
    }
  }
  settling = false;
}

async function ask(d: Door): Promise<Hello | null> {
  try {
    return helloOf(await d.hello());
  } catch {
    return null;
  }
}

function seed(h: Hello): void {
  const before = hello?.notes;
  hello = h;
  if (before !== undefined && before !== h.notes) for (const cb of notesWatch) cb();
  tokens = new Map(Object.entries(h.tokens));
  for (const [key, w] of sending) {
    if (w.value === null) tokens.delete(key);
    else tokens.set(key, w.value);
  }
}

/** A window of this backend kept or dropped a token: ask hello again,
 *  take its tokens, then tell the page. Changes that land before the answer
 *  are told together by the latest ask, each key once, or once with null
 *  when one of them named no key. */
async function follow(d: Door, key: unknown): Promise<void> {
  missed.add(typeof key === "string" ? key : null);
  const n = ++asks;
  const h = await ask(d);
  if (n !== asks) return;
  if (h) {
    seed(h);
    void settleNotes(d);
  }
  const keys = missed.has(null) ? [null] : [...missed];
  missed.clear();
  for (const key of keys) for (const cb of changed) cb(key);
}

async function start(): Promise<void> {
  const d = door();
  if (!d) return;
  const h = await ask(d);
  if (!h) {
    // Reply handlers that give no hello must not send the page's sign-ins
    // to its own storage: see `bridgeBarred`.
    if (d.framed) barred = true;
    else refused = true;
    return;
  }
  seed(h);
  watchNotes();
  void settleNotes(d);
  if (typeof window !== "undefined") window.addEventListener(SHELL_EVENT, (e) => heard(d, (e as CustomEvent<unknown>).detail));
}

/** What the shell told this page: a token change from another page of this
 *  origin, or a click on a notification. A change this page made itself,
 *  told back by its own id, and anything else tell nothing. */
function heard(door: Door, detail: unknown): void {
  if (typeof detail !== "object" || detail === null || !("type" in detail)) return;
  const d = detail as Record<string, unknown>;
  if (d.type === "token-changed" && d.from !== me) void follow(door, d.key);
  else if (d.type === "note-clicked" && typeof d.key === "string") {
    const path = typeof d.path === "string" && d.path.startsWith("/") && !d.path.startsWith("//") ? d.path : null;
    for (const cb of clicked) cb(d.key, path);
  }
}

/** Resolves at once in a browser, and after the shell's hello in the app.
 *  It has no timeout: the first hello can wait on a keychain prompt, and a
 *  page that gave up would keep its tokens in localStorage. Never rejects. */
export function appReady(): Promise<void> {
  return (ready ??= start());
}

/** true only after hello answered */
export const inApp = (): boolean => hello !== null && tauri() !== null;

/** the shell named this command in hello */
export const has = (command: string): boolean => inApp() && (hello?.commands.includes(command) ?? false);

export function appInfo(): { version: number; platform: AppPlatform } | null {
  return inApp() && hello ? { version: hello.version, platform: hello.platform } : null;
}

/** The shell is on the page and refused hello over Tauri's protocol, or
 *  gave an answer that is not one. That is a page on an https backend in a
 *  Mac app from before the reply handlers, which cannot reach the shell's
 *  own protocol. The page then runs as it does in a browser. */
export const noBridge = (): boolean => refused && tauri() !== null;

/** The shell's reply handlers are on the page and gave no usable hello.
 *  The page then keeps its sign-ins for this window's life only, never in
 *  its own storage, and offers to try again. */
export const bridgeBarred = (): boolean => barred && tauri() !== null;

/** In the app, and the shell keeps this page's sign-ins. False on a phone,
 *  where the shell says the page keeps its own. */
export const keepsTokens = (): boolean => inApp() && hello?.vault !== "page";

/** in the app, and the shell could not reach its token store: sign-ins
 *  last until the window closes */
export const vaultDown = (): boolean => inApp() && hello?.vault === "unavailable";

/** in the app, and the shell is older than this page expects */
export const appTooOld = (): boolean => inApp() && (hello?.version ?? APP_MIN) < APP_MIN;

/** Sends a write to the shell. The page keeps it for the session whatever
 *  the shell says: a shell with no store refuses it, and the page stays
 *  signed in until it closes. */
function send(cmd: "token_set" | "token_remove", key: string, value: string | null): void {
  const d = door();
  // with no hello the shell takes no write: the page keeps it for the session
  if (!d || !hello) return;
  const n = ++writes;
  sending.set(key, { n, value });
  const done = () => {
    if (sending.get(key)?.n === n) sending.delete(key);
  };
  d.call(cmd, value === null ? { key, from: me } : { key, value, from: me }).then(done, done);
}

const store: Store = {
  getItem: (key) => tokens.get(key) ?? null,
  setItem: (key, value) => {
    tokens.set(key, value);
    send("token_set", key, value);
  },
  removeItem: (key) => {
    tokens.delete(key);
    send("token_remove", key, null);
  },
};

/** The page's token store in an app whose shell keeps tokens, null in a
 *  browser and on a phone, where the page's own storage is the store. A
 *  page whose reply handlers gave no hello gets it too, with nothing behind
 *  it, so its sign-ins never land in the page's own storage. */
export const tokenStore = (): Store | null => (keepsTokens() || bridgeBarred() ? store : null);

/** Calls `cb` when another window of this backend kept or dropped a token,
 *  with its storage key, after the store holds the change. */
export function onTokenChanged(cb: (key: string | null) => void): void {
  changed.push(cb);
}

/** the count the shell last took, so the same count is sent once */
let counted: number | null = null;

/** Tells the shell how many things wait on the person, for the menu bar
 *  item and the badge on the dock or on an iPhone's app icon. The count goes as a whole number of at least 0.
 *  A browser, or a shell without the command, gets nothing. */
export function setCount(n: number): void {
  const d = door();
  if (!d || !has("set_count")) return;
  const count = Number.isFinite(n) ? Math.min(Math.max(0, Math.floor(n)), 0xffff_ffff) : 0;
  if (count === counted) return;
  counted = count;
  d.call("set_count", { count }).catch(() => {});
}

/** Asks the shell to show and focus this window. A browser, or a shell
 *  without the command, gets nothing. */
export function showWindow(): void {
  const d = door();
  if (!d || !has("show_window")) return;
  d.call("show_window").catch(() => {});
}

/** Asks the shell for the app's own backends screen, where the person adds,
 *  opens and removes backends. On a phone that screen takes this page's
 *  place. A browser, or a shell without the command, gets nothing. */
export function showBackends(): void {
  const d = door();
  if (!d || !has("show_backends")) return;
  d.call("show_backends").catch(() => {});
}

/** The shell can sign this window in at the gate that answered with this
 *  login address: the shell has the command, the page is on https, and the
 *  gate says where an app starts. */
export function takesGate(login: string): boolean {
  if (!has("gate_sign_in") || (globalThis as { location?: { protocol?: string } }).location?.protocol !== "https:") return false;
  return URL.canParse(login) && new URL(login).searchParams.has("handoff");
}

/** Has the shell open that gate's sign-in in the system browser. This window
 *  then comes back to the page it is on, signed in. Rejects when the shell
 *  does not take the gate, as when it is no neighbour of this backend. */
export async function gateSignIn(login: string): Promise<void> {
  const d = door();
  if (!d || !takesGate(login)) throw new Error("this canopy app cannot sign in there");
  await d.call("gate_sign_in", { login });
}

/** The shell's notification permission in an app whose shell notifies. Null
 *  in a browser, and in an app whose shell names no `notify`, as a phone's
 *  did before it had notifications of its own. */
export const noteState = (): NoteState | null => (has("notify") && hello ? hello.notes : null);

/** Keeps a permission the shell answered, and tells the page when it changed. */
function keepNotes(notes: NoteState): void {
  if (!hello || hello.notes === notes) return;
  hello.notes = notes;
  for (const cb of notesWatch) cb();
}

/** Reads the shell's notification permission again and keeps it, since the
 *  person can change it in the system's settings at any time. Answers the
 *  permission kept after the read; null in a browser. A shell without the
 *  command, or one that refuses it, leaves the permission as it was. Never
 *  raises the system's prompt. */
export function refreshNotes(): Promise<NoteState | null> {
  const d = door();
  if (!d || !has("notify_state")) return Promise.resolve(noteState());
  rereading ??= d
    .call("notify_state")
    .then((v) => keepNotes(noteOf(v)), () => {})
    .then(() => {
      rereading = null;
      return noteState();
    });
  return rereading;
}

/** Calls `cb` when the shell's notification permission changes. Answers
 *  the call that stops it. */
export function onNotesChanged(cb: () => void): () => void {
  notesWatch.add(cb);
  return () => notesWatch.delete(cb);
}

/** In the app, reads the permission again whenever the window shows or
 *  gains focus, as after a visit to the system's settings. */
function watchNotes(): void {
  if (!has("notify_state")) return;
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) void refreshNotes();
    });
  }
  if (typeof window !== "undefined") window.addEventListener("focus", () => void refreshNotes());
}

/** Asks the shell to let canopy notify. Only this raises the system's
 *  prompt. It answers the permission after the ask; a refusal leaves it as
 *  it was. */
export async function askNotes(): Promise<NoteState> {
  const d = door();
  if (!d || !hello || !has("notify_ask")) return noteState() ?? "denied";
  try {
    keepNotes(noteOf(await d.call("notify_ask")));
  } catch {
    // the permission stays as hello said
  }
  return hello.notes;
}

/** Hands a notice to the shell, which shows it as a system notification.
 *  `path` is where its item is on this backend, which a click opens when
 *  this page is gone by then. A shell from before paths ignores it.
 *  True when the shell took it; false in a browser, in a shell without the
 *  command, or while the permission is not granted. */
export function showAppNote(n: { title: string; body: string; key: string; path?: string }): boolean {
  const d = door();
  if (!d || !has("notify") || noteState() !== "granted") return false;
  const { title, body, key, path } = n;
  d.call("notify", path === undefined ? { title, body, key } : { title, body, key, path }).catch(() => {});
  return true;
}

/** the bytes of one part of a saved file: a multiple of 3, so each part's
 *  base64 stands alone, and small enough for one message to the shell */
export const SAVE_PART = 1_500_000;

/** the shell writes files itself: the Android app, whose web view does
 *  nothing with a link that has a download */
export const savesFiles = (): boolean => has("save_part");

/** Base64 of the bytes, built in runs short enough for one call's arguments. */
function base64(bytes: Uint8Array): string {
  let text = "";
  for (let at = 0; at < bytes.length; at += 0x8000) text += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  return btoa(text);
}

/** Hands a file to the shell, which writes it into the phone's Downloads and
 *  says so on the screen, and says it too when it could not. Rejects then. */
export async function appSave(blob: Blob, name: string): Promise<void> {
  const d = door();
  if (!d || !savesFiles()) throw new Error("this canopy app does not save files");
  let id: string | null = null;
  for (let at = 0; ; at += SAVE_PART) {
    const last = at + SAVE_PART >= blob.size;
    const part = base64(new Uint8Array(await blob.slice(at, at + SAVE_PART).arrayBuffer()));
    const got = await d.call("save_part", { id, name, part, last });
    if (last) return;
    if (typeof got !== "string") throw new Error("the app named no file");
    id = got;
  }
}

/** A color as the browser computes one, `rgb(…)` or `color(srgb …)`, as the
 *  number 0xRRGGBB. Null for any other form. */
export function colorNumber(css: string): number | null {
  const rgb = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)/.exec(css);
  const srgb = /^color\(srgb\s+([\d.e+-]+)\s+([\d.e+-]+)\s+([\d.e+-]+)/.exec(css);
  const parts = (rgb ?? srgb)?.slice(1).map((n) => Math.round(Math.min(255, Math.max(0, Number(n) * (rgb ? 1 : 255)))));
  if (!parts || parts.some(Number.isNaN)) return null;
  return parts.reduce((sum, n) => sum * 256 + n, 0);
}

/** Has the system's bars take the page's color, with icons that show on it.
 *  Only the Android app's shell does it. */
export function setBars(dark: boolean, css: string): void {
  const d = door();
  const color = colorNumber(css);
  if (!d || !has("set_bars") || color === null) return;
  d.call("set_bars", { dark, color }).catch(() => {});
}

/** What a backend needs to push to this phone: its token, and the id the
 *  phone knows this backend by. */
export interface PushTarget {
  token: string;
  page: string;
}

/** the shell can turn push on: the Android app, built with Firebase */
export const offersPush = (): boolean => has("push_on");

/** Turns push on in the shell for this backend. Throws in the shell's own
 *  words when Google gives the phone no token. */
export async function shellPushOn(): Promise<PushTarget> {
  const d = door();
  if (!d || !offersPush()) throw new Error("this canopy app has no push");
  let got: unknown;
  try {
    got = await d.call("push_on");
  } catch (err) {
    // Tauri rejects with the command's own text, which is no Error.
    throw err instanceof Error ? err : new Error(String(err));
  }
  const { token, page } = (got ?? {}) as Record<string, unknown>;
  if (typeof token !== "string" || typeof page !== "string") throw new Error("the app gave no push token");
  return { token, page };
}

/** Turns push off in the shell for this backend. The phone drops its pushes
 *  from then on, whatever the backend still sends. */
export async function shellPushOff(): Promise<void> {
  const d = door();
  if (d && has("push_off")) await d.call("push_off");
}

/** Calls `cb` with the key of a shell notification the person clicked and
 *  the path of its item, after the shell has shown this window. */
export function onNoteClick(cb: (key: string, path: string | null) => void): void {
  clicked.push(cb);
}
