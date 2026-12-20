/* The page's one door to the canopy app shell (FR-093). Inside the app the
   shell puts `__TAURI__` on the page, and this module is the only page file
   that reads it. It asks the shell `hello` once, before the page starts, and
   keeps what it answered: the shell's version, its platform, the commands it
   offers and this backend's tokens. In the app the page's tokens live in the
   shell's store, not in localStorage. The shell tells the page things by a
   `canopy-shell` event on its window, since Tauri's own events do not reach
   a window the page opened. In a browser there is no shell, and every
   answer here says so. The module imports nothing. */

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

/** the event the shell dispatches on the page's window */
export const SHELL_EVENT = "canopy-shell";

/** what the shell answers to `hello`, as far as the page uses it */
interface Hello {
  version: number;
  platform: AppPlatform;
  commands: string[];
  tokens: Record<string, string>;
  notes: NoteState;
}

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;

/** The shell, while it is on the page. A test that takes its stand-in away
 *  leaves no app behind. */
function tauri(): Tauri | null {
  const t = (globalThis as { __TAURI__?: Partial<Tauri> }).__TAURI__;
  return typeof t?.core?.invoke === "function" ? (t as Tauri) : null;
}

const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((s): s is string => typeof s === "string") : []);

const isPlatform = (v: unknown): v is AppPlatform => PLATFORMS.some((p) => p === v);

/** a permission the shell named; anything else reads as denied */
const noteOf = (v: unknown): NoteState => (v === "granted" || v === "default" ? v : "denied");

/** a hello the page can use, or null for anything else */
function helloOf(v: unknown): Hello | null {
  if (typeof v !== "object" || v === null) return null;
  const { version, platform, commands, tokens: given, notes } = v as Record<string, unknown>;
  if (typeof version !== "number" || !isPlatform(platform) || typeof given !== "object" || given === null) return null;
  const tokens: Record<string, string> = {};
  for (const [k, t] of Object.entries(given)) if (typeof t === "string") tokens[k] = t;
  return { version, platform, commands: strings(commands), tokens, notes: noteOf(notes) };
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
/** the shell is on the page and gave no usable hello */
let refused = false;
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
const clicked: ((key: string) => void)[] = [];
/** the callbacks for a change of the shell's notification permission */
const notesWatch = new Set<() => void>();
/** the read of the permission on its way, so reads that land together share it */
let rereading: Promise<NoteState | null> | null = null;

async function ask(t: Tauri): Promise<Hello | null> {
  try {
    return helloOf(await t.core.invoke("hello"));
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
async function follow(t: Tauri, key: unknown): Promise<void> {
  missed.add(typeof key === "string" ? key : null);
  const n = ++asks;
  const h = await ask(t);
  if (n !== asks) return;
  if (h) seed(h);
  const keys = missed.has(null) ? [null] : [...missed];
  missed.clear();
  for (const key of keys) for (const cb of changed) cb(key);
}

async function start(): Promise<void> {
  const t = tauri();
  if (!t) return;
  const h = await ask(t);
  if (!h) {
    refused = true;
    return;
  }
  seed(h);
  watchNotes();
  if (typeof window !== "undefined") window.addEventListener(SHELL_EVENT, (e) => heard(t, (e as CustomEvent<unknown>).detail));
}

/** What the shell told this page: a token change from another page of this
 *  origin, or a click on a notification. A change this page made itself,
 *  told back by its own id, and anything else tell nothing. */
function heard(t: Tauri, detail: unknown): void {
  if (typeof detail !== "object" || detail === null || !("type" in detail)) return;
  const d = detail as Record<string, unknown>;
  if (d.type === "token-changed" && d.from !== me) void follow(t, d.key);
  else if (d.type === "note-clicked" && typeof d.key === "string") for (const cb of clicked) cb(d.key);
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

/** The shell is on the page and refused hello, or gave an answer that is
 *  not one. On macOS that is a page on an https backend, which cannot reach
 *  the shell's own protocol. The page then runs as it does in a browser. */
export const noBridge = (): boolean => refused && tauri() !== null;

/** in the app, and the shell is older than this page expects */
export const appTooOld = (): boolean => inApp() && (hello?.version ?? APP_MIN) < APP_MIN;

/** Sends a write to the shell. The page keeps it for the session whatever
 *  the shell says: a shell with no store refuses it, and the page stays
 *  signed in until it closes. */
function send(cmd: "token_set" | "token_remove", key: string, value: string | null): void {
  const t = tauri();
  if (!t) return;
  const n = ++writes;
  sending.set(key, { n, value });
  const done = () => {
    if (sending.get(key)?.n === n) sending.delete(key);
  };
  t.core.invoke(cmd, value === null ? { key, from: me } : { key, value, from: me }).then(done, done);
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

/** the page's token store in the app, null in a browser */
export const tokenStore = (): Store | null => (inApp() ? store : null);

/** Calls `cb` when another window of this backend kept or dropped a token,
 *  with its storage key, after the store holds the change. */
export function onTokenChanged(cb: (key: string | null) => void): void {
  changed.push(cb);
}

/** the count the shell last took, so the same count is sent once */
let counted: number | null = null;

/** Tells the shell how many things wait on the person, for the menu bar
 *  item and the dock badge. The count goes as a whole number of at least 0.
 *  A browser, or a shell without the command, gets nothing. */
export function setCount(n: number): void {
  const t = tauri();
  if (!t || !has("set_count")) return;
  const count = Number.isFinite(n) ? Math.min(Math.max(0, Math.floor(n)), 0xffff_ffff) : 0;
  if (count === counted) return;
  counted = count;
  t.core.invoke("set_count", { count }).catch(() => {});
}

/** Asks the shell to show and focus this window. A browser, or a shell
 *  without the command, gets nothing. */
export function showWindow(): void {
  const t = tauri();
  if (!t || !has("show_window")) return;
  t.core.invoke("show_window").catch(() => {});
}

/** the shell's notification permission in the app, null in a browser */
export const noteState = (): NoteState | null => (inApp() && hello ? hello.notes : null);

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
  const t = tauri();
  if (!t || !has("notify_state")) return Promise.resolve(noteState());
  rereading ??= t.core
    .invoke("notify_state")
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
  const t = tauri();
  if (!t || !hello || !has("notify_ask")) return noteState() ?? "denied";
  try {
    keepNotes(noteOf(await t.core.invoke("notify_ask")));
  } catch {
    // the permission stays as hello said
  }
  return hello.notes;
}

/** Hands a notice to the shell, which shows it as a system notification.
 *  True when the shell took it; false in a browser, in a shell without the
 *  command, or while the permission is not granted. */
export function showAppNote(n: { title: string; body: string; key: string }): boolean {
  const t = tauri();
  if (!t || !has("notify") || noteState() !== "granted") return false;
  const { title, body, key } = n;
  t.core.invoke("notify", { title, body, key }).catch(() => {});
  return true;
}

/** Calls `cb` with the key of a shell notification the person clicked,
 *  after the shell has shown this window. */
export function onNoteClick(cb: (key: string) => void): void {
  clicked.push(cb);
}
