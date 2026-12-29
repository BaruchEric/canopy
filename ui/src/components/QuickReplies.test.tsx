/** Quick replies on the page (FR-094): where a console's box offers the
 *  chips, where it does not, and the row a steer box draws. */
import { afterEach, describe, expect, test } from "bun:test";
import type { ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { Repo, Run } from "../../../src/core/types";
import { DEFAULT_SETTINGS } from "../settings";
import { useStore } from "../store";
import { QuickReplies, QuickRepliesRow } from "./QuickReplies";
import { Console } from "./RunSheet";
import { SteerBox, type SteerTarget } from "./SteerBox";

const pristine = useStore.getState();
afterEach(() => useStore.setState(pristine, true));

const repo: Repo = { id: "app", name: "app", path: "/dev/app", group: "", source: "launch", status: null };
const chat = (over: Partial<Run> = {}): Run => ({
  id: "c1",
  repoId: "app",
  action: "chat",
  verb: "chat",
  progress: "",
  expectsChange: false,
  chat: true,
  harness: "claude",
  name: "tidy the README",
  note: "tidy the README",
  status: "idle",
  session: "sess-1",
  startedAt: 1,
  steps: [
    { id: "u1", at: 1, kind: "user", text: "tidy the README" },
    { id: "t1", at: 2, kind: "text", text: "Done. Recommendations: none." },
  ],
  prompt: null,
  ...over,
});

/** A static render reads the store's first state, so the current one stands
 *  in for it while `what` is drawn. */
function drawn(what: ReactElement): string {
  const initial = useStore.getInitialState();
  const before = { ...initial };
  Object.assign(initial, useStore.getState());
  try {
    return renderToStaticMarkup(what);
  } finally {
    Object.assign(initial, before);
  }
}
const sheet = (of: Run): string => drawn(<Console run={of} repo={repo} />);
const chips = (html: string): string[] => [...html.matchAll(/class="quick-reply"[^>]*>([^<]*)</g)].map((m) => m[1] ?? "");
const withReplies = (quickReplies: string[]) => useStore.setState({ settings: { ...DEFAULT_SETTINGS, quickReplies } });

describe("a chat's box", () => {
  test("offers the browser's quick replies while the chat waits for the next message", () => {
    useStore.setState({ repos: [repo], runs: { c1: chat() } });
    const html = sheet(chat());
    expect(chips(html)).toEqual(["continue", "do recommendations", "do it"]);
    expect(html).toContain('class="quick-replies always"');
    expect(html).toContain('aria-label="Quick replies"');
  });

  test("offers the list the browser keeps, and none once it is emptied", () => {
    useStore.setState({ repos: [repo], runs: { c1: chat() } });
    withReplies(["project status"]);
    expect(chips(sheet(chat()))).toEqual(["project status"]);
    withReplies([]);
    expect(sheet(chat())).not.toContain("quick-replies");
  });

  test("offers none while the agent is at work, since a reply is no steer", () => {
    const working = chat({ status: "working" });
    useStore.setState({ repos: [repo], runs: { c1: working } });
    expect(sheet(working)).not.toContain("quick-replies");
  });

  test("offers none before the first message, which starts the agent", () => {
    const fresh = chat({ steps: [] });
    useStore.setState({ repos: [repo], runs: { c1: fresh } });
    expect(sheet(fresh)).not.toContain("quick-replies");
  });
});

describe("the row itself", () => {
  test("cuts a long reply on its chip and keeps it whole in the hover", () => {
    const long = "run the whole ship pipeline and then redeploy every backend";
    withReplies([long]);
    const html = drawn(<QuickReplies onPick={() => undefined} disabled={false} show="focused" what="Types into its shell and sends" />);
    expect(html).toContain('class="quick-replies focused"');
    expect(chips(html)[0]?.endsWith("…")).toBe(true);
    expect(html).toContain(`Types into its shell and sends &quot;${long}&quot;`);
  });
});

describe("a steer box", () => {
  const target = (over: Partial<SteerTarget> = {}): SteerTarget => ({
    placeholder: "type to Claude in its shell…",
    label: "Words to type into Claude's shell",
    sendTitle: "↩ types it into its shell",
    sent: "typed into its shell",
    send: async () => undefined,
    ...over,
  });

  test("an agent's box offers the replies while it has the focus, and a task's terminal offers none", () => {
    expect(chips(drawn(<SteerBox target={target({ quick: "Types into its shell and sends" })} />))).toEqual(["continue", "do recommendations", "do it"]);
    expect(drawn(<SteerBox target={target({ quick: "Types into its shell and sends" })} />)).toContain('class="quick-replies focused"');
    expect(drawn(<SteerBox target={target()} />)).not.toContain("quick-replies");
  });

  test("an agent that waits on a choice takes no reply", () => {
    expect(drawn(<SteerBox target={target({ quick: "Types into its shell and sends", closed: "Claude waits on you: answer above" })} />)).not.toContain("quick-replies");
  });
});

describe("the list's row in Settings", () => {
  test("shows the list one reply a line, with the way back to the defaults off while it is the defaults", () => {
    const html = drawn(<QuickRepliesRow />);
    expect(html).toContain("continue\ndo recommendations\ndo it</textarea>");
    expect(html).toMatch(/<button type="button" class="mini" disabled="">back to the defaults<\/button>/);
    withReplies(["project status"]);
    expect(drawn(<QuickRepliesRow />)).toMatch(/<button type="button" class="mini">back to the defaults<\/button>/);
  });
});
