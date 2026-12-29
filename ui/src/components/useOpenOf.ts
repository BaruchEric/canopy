import { useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import { openIn, type BoardOpen } from "../boardopen";
import { boardOpens, useStore } from "../store";
import { useShellProbe } from "./AgentFocus";

const NONE: Record<string, BoardOpen> = {};

/** What is open on each card in view, for the "open" grouping (FR-097):
 *  the grid and the tree both read it, so a heading means the same in
 *  both. Undefined while another grouping is on, which costs the store
 *  nothing; the same function until a card's answer moves. While it is on
 *  the page asks its shells what runs in them, as a view of every agent
 *  does, so a Claude or Codex no registry card names still counts as an
 *  agent. No clock in it, unlike `useStateOf`: an agent or a shell that
 *  goes changes the store. */
export function useOpenOf(on: boolean): ((r: { id: string }) => BoardOpen) | undefined {
  useShellProbe(on);
  const opens = useStore(useShallow((s) => (on ? boardOpens(s) : NONE)));
  return useMemo(() => (on ? openIn(opens) : undefined), [on, opens]);
}
