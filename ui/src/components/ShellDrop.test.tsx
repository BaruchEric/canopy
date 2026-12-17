import { afterEach, describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { withDefaultProfile } from "../../../src/core/route";
import { DEFAULT_AGENT, HARNESSES, type AgentSettings, type LaunchPick } from "../../../src/core/types";
import { NO_ROUTES } from "../agents";
import type { CtxItem } from "../ctxmenu";
import { backendNames, backendOf, homeName, qual, setRegistry } from "../registry";
import { useStore } from "../store";
import { ShellDrop, newShellItems, sessionItems } from "./ShellDrop";

const initial = useStore.getInitialState();
const before = { ...initial };
afterEach(() => void Object.assign(initial, before));

const offline: AgentSettings = { ...DEFAULT_AGENT, provider: "local", yolo: false, extra: "--strict-mcp-config" };
const routes = (profiles: Record<string, AgentSettings>) => ({ ...NO_ROUTES, profiles: withDefaultProfile(profiles) });
const labels = (items: CtxItem[]) => items.map((i) => i.label);
/** picks the row with this label, as a press on it does */
function press(items: CtxItem[], label: string): void {
  const row = items.find((i) => i.label === label);
  if (row?.kind !== "run") throw new Error(`no row ${label}`);
  row.run();
}

describe("the end of a shells row", () => {
  test("is the + and a caret, with no word of the menu beside them", () => {
    // a server render reads the store's initial state
    Object.assign(initial, { agents: { [backendOf("app")]: routes({ offline }) } });
    const html = renderToStaticMarkup(<ShellDrop tab={null} newAt="app" />);
    expect(html).toContain('aria-label="New shell"');
    expect(html).toContain('aria-label="Shell menu" aria-haspopup="menu" aria-expanded="false"');
    expect(html).not.toContain("offline");
  });

  test("a row with no + and no agent has no caret either", () => {
    expect(renderToStaticMarkup(<ShellDrop tab={null} />)).toBe("");
  });
});

describe("the new shells in the menu", () => {
  const picked: [LaunchPick | undefined, string | undefined][] = [];
  const start = (pick?: LaunchPick, label?: string) => void picked.push([pick, label]);
  afterEach(() => void (picked.length = 0));

  test("a plain one, one per harness, then the named profiles less the default", () => {
    const items = newShellItems(routes({ deep: { ...DEFAULT_AGENT, effort: "high" } }), HARNESSES, start);
    expect(labels(items).slice(0, 3)).toEqual(["plain shell", "claude shell", "codex shell"]);
    expect(labels(items).at(-1)).toBe("deep");
    expect(labels(items)).not.toContain("default");
    press(items, "plain shell");
    press(items, "codex shell");
    press(items, "deep");
    expect(picked).toEqual([
      [undefined, undefined],
      [{ harness: "codex" }, undefined],
      [{ profile: "deep" }, undefined],
    ]);
  });

  test("the offline profile goes by its harness and labels its shell (FR-090)", () => {
    const items = newShellItems(routes({ offline }), HARNESSES, start);
    const row = items.find((i) => i.label === "claude offline");
    // the flags are long enough to push the name out of the row
    expect(row?.fact).toBe("provider local · ask");
    expect(row?.title).toContain("--strict-mcp-config");
    press(items, "claude offline");
    expect(picked).toEqual([[{ profile: "offline" }, "offline"]]);
  });

  test("where agents open as chats the rows say so, and the plain shell stays a shell (FR-091)", () => {
    const items = newShellItems(routes({ offline }), HARNESSES, start, true);
    expect(labels(items).slice(0, 3)).toEqual(["plain shell", "claude chat", "codex chat"]);
    press(items, "codex chat");
    press(items, "claude offline");
    expect(picked).toEqual([
      [{ harness: "codex" }, undefined],
      [{ profile: "offline" }, "offline"],
    ]);
  });

  test("a harness the backend lacks is dimmed, and so is a profile on it", () => {
    const items = newShellItems(routes({ cheap: { ...DEFAULT_AGENT, harness: "codex" } }), ["claude"], start);
    const off = (label: string) => items.find((i) => i.label === label)?.off;
    expect([off("plain shell"), off("claude shell"), off("codex shell"), off("cheap")]).toEqual([undefined, undefined, "not installed", "not installed"]);
  });
});

describe("what the agent in the shell can do", () => {
  const did: string[] = [];
  const act = { handOff: () => void did.push("switch"), move: (id: string) => void did.push(id) };
  const was = { home: homeName(), names: [...backendNames()] };
  afterEach(() => {
    did.length = 0;
    setRegistry(was.home, was.names);
  });

  test("switch to the other harness, and a row for each backend it can move to", () => {
    setRegistry("mac", ["mac", "mini", "desoto"]);
    const to = [qual("mini", "app"), qual("desoto", "app")];
    const items = sessionItems("claude", ["claude", "codex"], to, act);
    expect(labels(items)).toEqual(["switch to codex", "move to mini", "move to desoto"]);
    expect(items[0]?.title).toStartWith("A new shell here with Codex");
    expect(sessionItems("claude", ["claude", "codex"], to, act, true)[0]?.title).toStartWith("A new chat here with Codex");
    for (const i of items) if (i.kind === "run") i.run();
    expect(did).toEqual(["switch", ...to]);
  });

  test("the switch is dimmed where the backend lacks the other harness", () => {
    expect(sessionItems("codex", ["codex"], [], act).map((i) => [i.label, i.off])).toEqual([["switch to claude", "not installed"]]);
  });
});
