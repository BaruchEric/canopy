/**
 * Quick replies (FR-094): the short messages a person sends an agent again
 * and again ("continue", "do recommendations"), shown as chips that send on
 * one tap: over a chat's message box, over the box that types into an
 * agent's shell, and on a phone's key bar under a shell. A browser keeps the
 * list, and each backend keeps a copy for the person so their other devices
 * get it (FR-095): the newest change wins, by the time it was made.
 * This file is the list's rules, pure and tested (quickreplies.test.ts);
 * components/QuickReplies.tsx draws the chips.
 */

export const QUICK_REPLIES = {
  /** the most replies a browser keeps: a row a phone can scroll in a swipe */
  max: 8,
  /** the most characters in one: a reply, not a brief */
  length: 200,
  /** the most a chip shows of one; its hover has the rest */
  label: 28,
} as const;

/** What a browser that never changed the list offers. */
export const DEFAULT_QUICK_REPLIES: readonly string[] = ["continue", "do recommendations", "do it"];

/** one reply held to the rules: a single line, trimmed and capped; empty
 *  when nothing is left. The cap counts characters as the backend does, so
 *  an emoji is one and is never cut in half. */
const tidy = (reply: string): string => [...reply.replace(/\s+/g, " ").trim()].slice(0, QUICK_REPLIES.length).join("").trim();

/** replies in order, each once, no empty ones, at most `max` */
function listOf(replies: readonly string[]): string[] {
  const out: string[] = [];
  for (const raw of replies) {
    const reply = tidy(raw);
    if (reply && !out.includes(reply)) out.push(reply);
    if (out.length === QUICK_REPLIES.max) break;
  }
  return out;
}

/** A saved list held to the rules. Anything that is not a list is a browser
 *  that never saved one, which gets the defaults; a saved empty list stays
 *  empty, since that is how a person turns the chips off. */
export function quickRepliesOf(saved: unknown): string[] {
  if (!Array.isArray(saved)) return [...DEFAULT_QUICK_REPLIES];
  return listOf(saved.filter((v): v is string => typeof v === "string"));
}

/** The list a person typed into the settings box, one reply a line. */
export const quickRepliesFrom = (text: string): string[] => listOf(text.split("\n"));

/** The settings box's text for a list. */
export const quickRepliesText = (replies: readonly string[]): string => replies.join("\n");

/** What a chip says: the reply, cut with an ellipsis when it is long. */
export function quickLabel(reply: string): string {
  const chars = [...reply];
  return chars.length <= QUICK_REPLIES.label ? reply : `${chars.slice(0, QUICK_REPLIES.label - 1).join("").trimEnd()}…`;
}

/* ---------- one list on every device (FR-095) ---------- */

/** A list and when a person last changed it, in ms since 1970. A browser
 *  that never changed its list has `at` 0, and a list changed before FR-095
 *  kept times has `at` 1: older than every dated change, and still a change. */
export interface QuickKept {
  replies: string[];
  at: number;
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** When this browser's list was last changed, from what it saved. */
export function quickAtOf(savedAt: unknown, savedList: unknown): number {
  if (typeof savedAt === "number" && Number.isSafeInteger(savedAt) && savedAt > 0) return savedAt;
  if (!Array.isArray(savedList)) return 0;
  return quickRepliesText(quickRepliesOf(savedList)) === quickRepliesText(DEFAULT_QUICK_REPLIES) ? 0 : 1;
}

/** A backend's answer about a person's list, held to the rules; null when
 *  it keeps none for them, or says something this page cannot read. */
export function quickKeptOf(answer: unknown): QuickKept | null {
  if (!isRecord(answer)) return null;
  const { replies, at } = answer;
  if (!Array.isArray(replies) || typeof at !== "number" || !Number.isSafeInteger(at) || at <= 0) return null;
  return { replies: quickRepliesOf(replies), at };
}

/** What brings this browser's list and a backend's copy into step: take the
 *  backend's when it is newer, give this one when it is newer and was ever
 *  changed, and leave both when they are of one time. A browser still on
 *  the defaults never gives them. */
export function quickStep(mine: QuickKept, theirs: QuickKept | null): "take" | "give" | "same" {
  if (theirs && theirs.at > mine.at) return "take";
  if (mine.at > 0 && (!theirs || mine.at > theirs.at)) return "give";
  return "same";
}

/** The time for a change made now: after the change before it even when
 *  this device's clock runs behind the one that made that change. */
export const quickStamp = (now: number, before: number): number => Math.max(now, before + 1);
