/** What is open on a repo card, for the board's "open" grouping (FR-097):
 *  an agent, a shell, or neither. The "state" grouping (boardstate.ts) puts
 *  an agent idle at its prompt and a shell nobody types in under idle with
 *  every quiet repo; this one finds them. One answer a card, read off what
 *  the card already shows. Pure; tested in boardopen.test.ts. The store
 *  gathers the facts (`boardOpens`). */

import type { TermInfo } from "../../src/core/types";

/** what can be open, in the order the board lists its groups */
export const BOARD_OPENS = ["agent", "shell", "none"] as const;
export type BoardOpen = (typeof BOARD_OPENS)[number];

export interface OpenFacts {
  /** how many agents still run on the card, on any machine: the registry's
   *  and canopy's own runs and chats, as its section heading counts them,
   *  and each shell tmux says runs a Claude or Codex no registry card names */
  agents: number;
  /** the sessions on the card's checkouts, tasks' and the ranger's included */
  shells: readonly Pick<TermInfo, "task" | "ranger">[];
}

/**
 * What is open on the card.
 *
 * An agent is one that still runs, whatever it does: at work, waiting on
 * you, or idle at its prompt. A card with an agent and a shell is the
 * agent's, as the shell an agent runs in is that agent's mark on the live
 * row and no shell's. An agent in a shell counts with no registry card to
 * name it: with the broker away the live row draws that shell as a shell,
 * and the grouping still files its card under agent.
 *
 * A shell is a session a person opened with no agent in it. A task's
 * session and the ranger's are never shells (cardlive.ts), so a repo with
 * only a dev server up has nothing open.
 */
export function cardOpen(f: OpenFacts): BoardOpen {
  if (f.agents > 0) return "agent";
  if (f.shells.some((t) => t.task === undefined && !t.ranger)) return "shell";
  return "none";
}

/** what is open on a card by its lead checkout, for `groupRepos`; a card
 *  the map does not hold has nothing open */
export const openIn =
  (opens: Readonly<Record<string, BoardOpen>>) =>
  (r: { id: string }): BoardOpen =>
    opens[r.id] ?? "none";
