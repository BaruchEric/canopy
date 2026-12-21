/* This page's caller tokens: one per backend, minted when the page signs in
   to it (a pair request someone approved) and sent as `X-Canopy-Token` on
   every call to that backend and no other. Kept in localStorage under
   `canopy.token.<backend origin>`, so two backends' tokens stay apart and a
   bundled dashboard on the same origin (the Library's) can read its own.
   Inside the canopy app they are kept under the same keys in the app
   shell's store instead (appshell.ts). Read and written through try/catch, since storage can be blocked; pure but
   for the storage calls, which take the storage as an argument; tested. */

import type { PendingPair } from "../../src/core/types";
import { kindOfLabel, KIND_RIGHTS, needs, type CallerKind, type PairKind, type Right } from "../../src/core/callers";
import type { Me } from "../../src/core/people";
import { keepsTokens, tokenStore } from "./appshell";

/** the header a token rides in */
export const TOKEN_HEADER = "X-Canopy-Token";

/** where a backend's token is kept, by its origin */
export const tokenKey = (origin: string): string => `canopy.token.${origin}`;

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;

/** the app shell's store inside the app, else localStorage */
const local = (): Store | null => {
  try {
    return tokenStore() ?? globalThis.localStorage ?? null;
  } catch {
    return null;
  }
};

/** A backend's origin from its base URL: the page's own for "" (home), and
 *  "" where there is no page (tests). The same string `location.origin`
 *  gives, so a page on that origin finds the same key. */
export function originOf(base: string): string {
  if (!base) return typeof location === "undefined" ? "" : location.origin;
  try {
    return new URL(base).origin;
  } catch {
    return base;
  }
}

/** the token this page holds for a backend, or null */
export function readToken(origin: string, store: Store | null = local()): string | null {
  try {
    const t = store?.getItem(tokenKey(origin))?.trim();
    return t ? t : null;
  } catch {
    return null;
  }
}

/** Keeps a backend's token (null forgets it); false when storage refused. */
export function writeToken(origin: string, token: string | null, store: Store | null = local()): boolean {
  try {
    if (!store) return false;
    if (token === null) store.removeItem(tokenKey(origin));
    else store.setItem(tokenKey(origin), token);
    return true;
  } catch {
    return false;
  }
}

type Kept = Pick<Storage, "length" | "key" | "removeItem">;

const pageStorage = (): Kept | null => {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
};

/** The token keys the page's own storage still holds while the app's shell
 *  keeps this page's sign-ins. A Mac app from before the shell reached
 *  https pages kept them there. The shell's store never takes them in: only
 *  a new sign-in fills it, and the page offers to remove these once it has
 *  one. Empty in a browser and in a phone's app, where that storage is the
 *  store itself. */
export function leftTokens(inShell: boolean = keepsTokens(), storage: Kept | null = pageStorage()): string[] {
  if (!inShell || !storage) return [];
  try {
    const out: string[] = [];
    for (let i = 0; i < storage.length; i++) {
      const key = storage.key(i);
      if (key?.startsWith(tokenKey(""))) out.push(key);
    }
    return out;
  } catch {
    return [];
  }
}

/** Removes them, at the person's word. */
export function dropLeftTokens(storage: Kept | null = pageStorage()): void {
  try {
    for (const key of leftTokens(true, storage)) storage?.removeItem(key);
  } catch {
    // storage that refuses keeps them, and the offer stays
  }
}

/** A sign-in still waiting for approval. Kept for the tab's session, so a
 *  reload (a phone that drops the tab while its owner approves the code on
 *  another screen) goes on polling the same request instead of asking a
 *  new one with a new code. */
export interface HeldPair {
  id: string;
  secret: string;
  code: string;
  /** when the page stops asking, unix ms */
  until: number;
}

/** where a backend's waiting sign-in is held, by its origin */
export const pairKey = (origin: string): string => `canopy.pair.${origin}`;

const session = (): Store | null => {
  try {
    return globalThis.sessionStorage ?? null;
  } catch {
    return null;
  }
};

/** the sign-in this tab left waiting for a backend, or null when none is or
 *  its window has passed */
export function readPair(origin: string, now: number, store: Store | null = session()): HeldPair | null {
  try {
    const raw = store?.getItem(pairKey(origin));
    if (!raw) return null;
    const v: unknown = JSON.parse(raw);
    if (typeof v !== "object" || v === null) return null;
    const { id, secret, code, until } = v as Record<string, unknown>;
    if (typeof id !== "string" || typeof secret !== "string" || typeof code !== "string" || typeof until !== "number") return null;
    return until > now ? { id, secret, code, until } : null;
  } catch {
    return null;
  }
}

/** Holds a backend's waiting sign-in for the session; null lets it go. */
export function writePair(origin: string, pair: HeldPair | null, store: Store | null = session()): void {
  try {
    if (pair === null) store?.removeItem(pairKey(origin));
    else store?.setItem(pairKey(origin), JSON.stringify(pair));
  } catch {
    // a tab that cannot hold it asks again after a reload, as before
  }
}

/** The headers a call to a backend carries: what the caller passed, and the
 *  token when this page holds one for that origin. */
export function tokenHeaders(origin: string, init?: HeadersInit, store: Store | null = local()): Headers {
  const h = new Headers(init);
  const t = readToken(origin, store);
  if (t) h.set(TOKEN_HEADER, t);
  return h;
}

/** Whether a call to a backend carries this page's token. On the page's own
 *  origin (`base` is "") every call does. To another origin a write does, and
 *  so does every read the backend wants a token for, which is all but the
 *  few it files `open`; `/api/auth` is open and carries it anyway, since its
 *  answer says who the caller is. An open read goes bare: a GET with no
 *  custom header is a simple request, so it is never preflighted. The page
 *  reads the table the backend checks (`needs`), so there is no second list
 *  to keep in step. A page with no token for a backend sends none, and its
 *  reads stay simple requests (`tokenHeaders`). */
export function carriesToken(base: string, method: string, path: string): boolean {
  if (!base) return true;
  const m = method.toUpperCase();
  if (m !== "GET" && m !== "HEAD") return true;
  const bare = path.split("?")[0] ?? "";
  return bare === "/api/auth" || needs("GET", bare) !== "open";
}

/** A page's pair label. The request names its kind, but a server from before
 *  that still reads the kind from a "cli " or "helper " prefix, so a device
 *  named that way is marked as a page. */
export function pairLabel(device: string): string {
  const d = device.trim();
  if (!d) return "a browser";
  return /^(cli|helper) /.test(d) ? `page ${d}` : d;
}

const LABEL_SHOWN = 40;

/** How a pair request reads to the person who approves it: the heading with
 *  who asks, from where, and the kind it would get, then the rights that
 *  grants. `admin` is flagged, since one approval of it lets the asker
 *  approve and revoke. The label is cut for the card and whole in `title`. A
 *  request from a backend older than the kind has none, so the label rule
 *  the backend itself applies is used. */
export function pairAsk(p: PendingPair, backend: string): { head: string; title: string; rights: readonly Right[]; admin: boolean } {
  const kind: PairKind = (p as { kind?: PairKind }).kind ?? kindOfLabel(p.label);
  const rights = KIND_RIGHTS[kind];
  const label = p.label.length > LABEL_SHOWN ? `${p.label.slice(0, LABEL_SHOWN - 1)}\u2026` : p.label;
  return { head: `${label} asks to sign in${backend ? ` to ${backend}` : ""}, from ${p.addr}. It would get ${kind} rights:`, title: p.label, rights, admin: rights.includes("admin") };
}

/** Whether what was typed in the first-code box is the pair's own code, which
 *  is shown to match and is not the first code. */
export function isOwnCode(typed: string, own: string): boolean {
  const t = typed.trim().toUpperCase();
  return t !== "" && t === own.trim().toUpperCase();
}

/** What `GET /api/auth` answers: the mode, the refusals so far, the callers
 *  the backend knows, the pair requests waiting, and who this page is. */
export interface AuthInfo {
  mode: "off" | "log" | "enforce";
  refused: { count: number; recent: { kind: CallerKind; route: string; origin: string; ua: string; at: number }[] };
  callers: { id: string; kind: CallerKind; label: string; term?: string; run?: string; user?: string; created: number; used: number }[];
  pending: PendingPair[];
  you: CallerKind;
  youId: string | null;
  /** who this page's token is held for (FR-074); null when the backend
   *  takes it for nobody, absent from a backend older than people */
  person?: Me | null;
  /** what the token holds: its kind's rights capped by the person's role */
  rights?: Right[];
  /** the folders this page is held to (FR-074, plan 2): null or absent for
   *  the whole backend */
  scope?: string[] | null;
}

/** One backend's sign-in as the page keeps it: what it last said, whether
 *  this page holds a token for it, and whether a call was refused for want
 *  of one since. */
export interface BackendAuth extends AuthInfo {
  hasToken: boolean;
  needed: boolean;
}

/** A sign-in on its way: waiting on approval with the code to match, or one
 *  that ended without a token. */
export type SignIn = { state: "waiting"; id: string; code: string } | { state: "failed"; why: string };

/** How a shell's socket and the event stream dial: with the ticket each got,
 *  bare where the backend lets a ticketless one through (log, off, or no
 *  caller check at all), or not until this page signs in. A refused ticket on
 *  a backend whose mode is not read yet counts as enforce, since only a check
 *  refuses. */
export type DialPlan = { kind: "ticket"; ticket: string } | { kind: "bare" } | { kind: "wait" };

/** Whether a read of an `admin` route will land on a backend as it last
 *  said: anything goes while it does not enforce, else the kind it took
 *  this page for must hold admin. Unread, nothing is assumed. */
export const readsAdmin = (auth: Pick<AuthInfo, "mode" | "you" | "rights"> | undefined): boolean =>
  auth !== undefined && (auth.mode !== "enforce" || holds(auth, "admin"));

/** Whether this page's token holds a right on a backend as it last said:
 *  what the backend listed, which a person's role caps (FR-074), else the
 *  kind's own on a backend older than people. */
export const holds = (auth: Pick<AuthInfo, "you" | "rights">, right: Right): boolean => (auth.rights ?? KIND_RIGHTS[auth.you]).includes(right);

/** Whether this page lacks a right on a backend that checks it (FR-074): a
 *  person whose role caps it, under enforce. A page nobody signed in lacks
 *  nothing here, since the sign-in screen is what it meets. */
export const lacks = (auth: Pick<AuthInfo, "mode" | "you" | "rights" | "person"> | undefined, right: Right): boolean =>
  auth !== undefined && auth.mode === "enforce" && auth.person != null && !holds(auth, right);

/** Whether a people write will land: those are checked in every mode, so a
 *  page nobody signed in manages no one even where the backend only logs. */
export const managesPeople = (auth: Pick<AuthInfo, "you" | "rights" | "person"> | undefined): boolean =>
  auth !== undefined && auth.person != null && holds(auth, "admin");

export function dialPlan(mode: AuthInfo["mode"] | undefined, ticket: string | null, refused: boolean): DialPlan {
  if (ticket) return { kind: "ticket", ticket };
  if (mode === "enforce") return { kind: "wait" };
  if (refused && mode === undefined) return { kind: "wait" };
  return { kind: "bare" };
}

/** whether a reply is `/api/auth`'s, not an older backend's 404 or a stub's */
export const isAuthInfo = (v: unknown): v is AuthInfo =>
  typeof v === "object" && v !== null && typeof (v as { mode?: unknown }).mode === "string" && Array.isArray((v as { pending?: unknown }).pending);
