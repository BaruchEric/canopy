import { describe, expect, test } from "bun:test";
import {
  EDGE,
  PRESS_MS,
  ctxLink,
  ctxOnThing,
  ctxPress,
  ctxSkip,
  ctxPresent,
  ctxSubjects,
  factLabel,
  fuzzy,
  headingInto,
  inTriangle,
  isFact,
  itemMark,
  itemOf,
  placeAt,
  placeSub,
  placeUnder,
  searchItems,
  selectedByPress,
  stepActive,
  type CtxGroup,
  type CtxNode,
} from "./ctxmenu";

const view = { w: 1000, h: 800 };
const node = (tag: string, cls: string[] = [], attrs: Record<string, string> = {}): CtxNode => ({ tag, cls, attrs });

describe("placeAt", () => {
  test("puts the corner on the point where it fits, growing from that corner", () => {
    expect(placeAt({ x: 100, y: 120 }, { w: 240, h: 300 }, view)).toEqual({ left: 100, top: 120, ox: 0, oy: 0 });
  });
  test("flips left of the point near the right edge and grows from its right", () => {
    const p = placeAt({ x: 900, y: 100 }, { w: 240, h: 300 }, view);
    expect(p.left).toBe(660);
    expect(p.ox).toBe(240);
  });
  test("flips above the point near the bottom", () => {
    const p = placeAt({ x: 100, y: 700 }, { w: 240, h: 300 }, view);
    expect(p.top).toBe(400);
    expect(p.oy).toBe(300);
  });
  test("holds a menu taller than the room 8px inside the window", () => {
    const p = placeAt({ x: 100, y: 400 }, { w: 240, h: 790 }, view);
    expect(p.top).toBe(EDGE);
    const wide = placeAt({ x: 5, y: 10 }, { w: 240, h: 100 }, view);
    expect(wide.left).toBe(EDGE);
  });
});

describe("placeUnder", () => {
  test("drops under the element, or above it with no room below", () => {
    const r = { left: 50, top: 100, right: 250, bottom: 130 };
    expect(placeUnder(r, { w: 200, h: 300 }, view)).toMatchObject({ left: 50, top: 132 });
    const low = { left: 50, top: 600, right: 250, bottom: 630 };
    expect(placeUnder(low, { w: 200, h: 300 }, view).top).toBe(298);
  });
});

describe("placeSub", () => {
  const row = { left: 100, top: 200, right: 340, bottom: 226 };
  const parent = { left: 100, top: 150, right: 340, bottom: 500 };
  test("sits off the parent's right edge, level with its row", () => {
    expect(placeSub(row, parent, { w: 200, h: 150 }, view)).toEqual({ left: 338, top: 196, side: "right" });
  });
  test("goes to the left where the right has no room", () => {
    const far = { left: 700, top: 150, right: 940, bottom: 500 };
    const p = placeSub({ ...row, left: 700, right: 940 }, far, { w: 200, h: 150 }, view);
    expect(p.side).toBe("left");
    expect(p.left).toBe(502);
  });
  test("moves up to stay inside the window", () => {
    const low = { left: 100, top: 760, right: 340, bottom: 786 };
    expect(placeSub(low, parent, { w: 200, h: 150 }, view).top).toBe(800 - 150 - EDGE);
  });
});

describe("the path into a submenu", () => {
  test("inTriangle counts the inside and the edges, not the outside", () => {
    const a = { x: 0, y: 0 };
    const b = { x: 10, y: 0 };
    const c = { x: 0, y: 10 };
    expect(inTriangle({ x: 2, y: 2 }, a, b, c)).toBe(true);
    expect(inTriangle({ x: 5, y: 0 }, a, b, c)).toBe(true);
    expect(inTriangle({ x: 8, y: 8 }, a, b, c)).toBe(false);
  });
  const sub = { left: 340, top: 180, right: 540, bottom: 400 };
  test("a diagonal toward an open submenu on the right is on its way", () => {
    expect(headingInto({ x: 200, y: 210 }, { x: 260, y: 240 }, sub, "right")).toBe(true);
  });
  test("moving away, or straight down past it, is not", () => {
    expect(headingInto({ x: 200, y: 210 }, { x: 180, y: 220 }, sub, "right")).toBe(false);
    expect(headingInto({ x: 200, y: 210 }, { x: 201, y: 420 }, sub, "right")).toBe(false);
  });
  test("a submenu on the left is reached leftward", () => {
    const left = { left: 0, top: 180, right: 200, bottom: 400 };
    expect(headingInto({ x: 300, y: 210 }, { x: 260, y: 230 }, left, "left")).toBe(true);
    expect(headingInto({ x: 300, y: 210 }, { x: 320, y: 230 }, left, "left")).toBe(false);
  });
});

describe("fuzzy", () => {
  test("matches characters in order, case and accents aside", () => {
    expect(fuzzy("Bring the project to the front", "bpf")).not.toBeNull();
    expect(fuzzy("Café shell", "cafe")).not.toBeNull();
    expect(fuzzy("copy", "cpx")).toBeNull();
  });
  test("ranks a substring over scattered letters, and a word start over a middle", () => {
    const score = (text: string, q: string) => fuzzy(text, q) ?? -Infinity;
    expect(score("new shell", "shell")).toBeGreaterThan(score("show hell", "shell"));
    expect(score("copy path", "path")).toBeGreaterThan(score("copy xpath", "path"));
  });
  test("an empty query matches everything", () => {
    expect(fuzzy("anything", "  ")).toBe(0);
  });
});

describe("searchItems", () => {
  const run = () => undefined;
  const groups: CtxGroup[] = [
    {
      items: [
        { kind: "run", id: "shell", label: "new shell", run },
        {
          kind: "sub",
          id: "copy",
          label: "copy",
          sub: [
            { kind: "run", id: "copy:path", label: "path", fact: { code: "/u/dev/canopy" }, run },
            { kind: "run", id: "copy:branch", label: "branch", fact: { code: "main" }, run },
            { kind: "run", id: "copy:pr", label: "PR link", off: "none", run },
          ],
        },
      ],
    },
  ];
  test("finds a submenu's rows with the submenu's label in front", () => {
    const hits = searchItems(groups, "copy branch");
    expect(hits[0]?.item.id).toBe("copy:branch");
    expect(hits[0]?.path).toEqual(["copy"]);
  });
  test("never returns a submenu row itself", () => {
    expect(searchItems(groups, "copy").map((h) => h.item.id)).not.toContain("copy");
  });
  test("matches a row's fact", () => {
    expect(searchItems(groups, "main").map((h) => h.item.id)).toEqual(["copy:branch"]);
  });
  test("sorts a dimmed row after the live ones", () => {
    const ids = searchItems(groups, "p").map((h) => h.item.id);
    expect(ids.indexOf("copy:pr")).toBe(ids.length - 1);
  });
});

describe("stepActive", () => {
  test("steps and wraps, skipping dimmed rows", () => {
    const off = (i: number) => i === 1;
    expect(stepActive(4, 0, 1, off)).toBe(2);
    expect(stepActive(4, 3, 1, off)).toBe(0);
    expect(stepActive(4, 2, -1, off)).toBe(0);
  });
  test("starts at the first or the last with nothing active", () => {
    expect(stepActive(3, -1, 1)).toBe(0);
    expect(stepActive(3, -1, -1)).toBe(2);
  });
  test("has nothing to land on when every row is dimmed or there are none", () => {
    expect(stepActive(0, -1, 1)).toBe(-1);
    expect(stepActive(2, 0, 1, () => true)).toBe(-1);
  });
});

describe("ctxSkip", () => {
  const card = [node("span", ["card-name"]), node("article", ["card"], { "data-kb": "repo:a|x" })];
  test("answers a card", () => {
    expect(ctxSkip(card, false)).toBeNull();
  });
  test("Shift always leaves the browser's menu", () => {
    expect(ctxSkip(card, true)).toBe("shift");
  });
  test("leaves text boxes, a shell's key bar, pictures, the Secrets view and marked things alone", () => {
    expect(ctxSkip([node("input"), ...card], false)).toBe("typing");
    expect(ctxSkip([node("div", [], { contenteditable: "true" })], false)).toBe("typing");
    expect(ctxSkip([node("div", [], { contenteditable: "false" })], false)).toBeNull();
    // a shell's view off its screen: the touch bar's keys are held down
    expect(ctxSkip([node("button", ["term-key"]), node("div", ["term-keys"]), node("div", ["term-view"])], false)).toBe("shell");
    expect(ctxSkip([node("canvas"), node("div", ["xterm"]), node("div", ["term-view"])], false)).toBe("media");
    expect(ctxSkip([node("img"), ...card], false)).toBe("media");
    expect(ctxSkip([node("td"), node("section", ["secrets-view"])], false)).toBe("secrets");
    expect(ctxSkip([node("div", [], { "data-native-menu": "" })], false)).toBe("native");
  });
  test("a pointer on a shell's screen gets the screen's menu, a key there stays the shell's (FR-086)", () => {
    const screen = [node("div", ["xterm"]), node("div", ["term-screen"], { "data-term": "t1" }), node("div", ["term-view"])];
    expect(ctxSkip([node("div", ["xterm-rows"]), ...screen], false)).toBeNull();
    // xterm's canvas and its hidden textarea are the terminal's, not a picture or a box
    expect(ctxSkip([node("canvas"), ...screen], false)).toBeNull();
    expect(ctxSkip([node("textarea", ["xterm-helper-textarea"]), ...screen], false)).toBeNull();
    // Shift still gives the browser's menu, and the menu key in a shell is the shell's
    expect(ctxSkip([node("div", ["xterm-rows"]), ...screen], true)).toBe("shift");
    expect(ctxSkip([node("textarea", ["xterm-helper-textarea"]), ...screen], false, true)).toBe("shell");
    // a box around a screen is still a box, and a key elsewhere still opens the menu
    expect(ctxSkip([...screen, node("div", [], { contenteditable: "true" })], false)).toBe("typing");
    expect(ctxSkip(card, false, true)).toBeNull();
    expect(ctxSubjects([node("div", ["xterm-rows"]), ...screen, node("div", [], { "data-section": "shell" }), node("section", ["panel"], { "data-repo": "r" })])).toEqual([
      { kind: "screen", id: "t1" },
      { kind: "section", key: "shell", repo: "r" },
      { kind: "panel", id: "r", head: false },
    ]);
  });
  test("swallows a right-click inside an open menu", () => {
    expect(ctxSkip([node("button", ["menu-item"]), node("div", ["menu"], { role: "menu" })], false)).toBe("menu");
  });
});

describe("ctxSubjects", () => {
  test("a card or a tree row is its repo", () => {
    expect(ctxSubjects([node("span"), node("button", ["tree-item"], { "data-kb": "repo:mac|/u/dev/x" })])).toEqual([{ kind: "repo", id: "mac|/u/dev/x" }]);
  });
  test("a section inside a repo panel names both, innermost first", () => {
    const chain = [
      node("div", ["section-main"]),
      node("section", ["surface"], { "data-section": "changes" }),
      node("div", ["panel-body"]),
      node("section", ["panel", "s-dirty"], { "data-repo": "mac|/r" }),
    ];
    expect(ctxSubjects(chain)).toEqual([
      { kind: "section", key: "changes", repo: "mac|/r" },
      { kind: "panel", id: "mac|/r", head: false },
    ]);
  });
  test("the panel's head is told apart from its body", () => {
    const chain = [node("span", ["panel-name"]), node("header", ["panel-head"]), node("div", ["panel-body"]), node("section", ["panel"], { "data-repo": "r" })];
    expect(ctxSubjects(chain)).toEqual([{ kind: "panel", id: "r", head: true }]);
  });
  test("a dock tab, an inbox row, a trigger row and a board card", () => {
    expect(ctxSubjects([node("div", ["dock-tab"], { "data-id": "r" })])).toEqual([{ kind: "tab", id: "r" }]);
    expect(ctxSubjects([node("li", ["inbox-item"], { "data-kb": "inbox:run:a|1" })])).toEqual([{ kind: "inbox", key: "run:a|1" }]);
    expect(ctxSubjects([node("li", [], { "data-kb": "trigger:mac:e1" })])).toEqual([{ kind: "trigger", id: "mac:e1" }]);
    expect(ctxSubjects([node("article", ["bt"], { "data-card": "c1" })])).toEqual([{ kind: "agent", id: "c1" }]);
  });
  test("a row that stands for an agent, a chat, a shell or a repo is that thing, then what it sits in (FR-085)", () => {
    // an agent's row in a repo panel's agents section
    const agent = [node("button", ["agents-name"]), node("li", ["agents-row"], { "data-card": "claude:a" }), node("div", [], { "data-section": "agents" }), node("section", ["panel"], { "data-repo": "r" })];
    expect(ctxSubjects(agent)).toEqual([
      { kind: "agent", id: "claude:a" },
      { kind: "section", key: "agents", repo: "r" },
      { kind: "panel", id: "r", head: false },
    ]);
    // a chat's chip on a card: the chat, then the card's repo
    expect(ctxSubjects([node("button", ["run-chip"], { "data-run": "b|run1" }), node("article", ["card"], { "data-kb": "repo:b|r" })])).toEqual([
      { kind: "chat", id: "b|run1" },
      { kind: "repo", id: "b|r" },
    ]);
    // a shell's row in the shells list, which is a popup's
    expect(ctxSubjects([node("li", ["shell-row"], { "data-shell": "t1" }), node("div", ["settings-pop"], { "data-item": "popup:shells" })])).toEqual([
      { kind: "shell", id: "t1" },
      { kind: "item", item: "popup", ref: "shells" },
    ]);
    // a repo's row in "waiting on you" is the repo, as its card is
    expect(ctxSubjects([node("li", [], { "data-repo-row": "r" }), node("section", ["panel"], { "data-panel": "/waiting" })])).toEqual([
      { kind: "repo", id: "r" },
      { kind: "dock", id: "/waiting", head: false },
    ]);
  });
  test("a row whose chat or shell has gone leaves the click to what it sits in", () => {
    const has = { chat: (id: string) => id === "live", shell: (id: string) => id === "t1" };
    const card = { kind: "repo" as const, id: "r" };
    expect(ctxPresent([{ kind: "chat", id: "gone" }, card], has)).toEqual([card]);
    expect(ctxPresent([{ kind: "chat", id: "live" }, card], has)).toEqual([{ kind: "chat", id: "live" }, card]);
    expect(ctxPresent([{ kind: "shell", id: "t9" }, { kind: "item", item: "popup", ref: "shells" }], has)).toEqual([{ kind: "item", item: "popup", ref: "shells" }]);
    expect(ctxPresent([{ kind: "shell", id: "t1" }], has)).toEqual([{ kind: "shell", id: "t1" }]);
    // an agent's row is the registry's to answer for, as before
    expect(ctxPresent([{ kind: "agent", id: "c1" }], has)).toEqual([{ kind: "agent", id: "c1" }]);
  });
  test("an inbox row in the dock's waiting panel is the row, then the panel it is in, which is no repo's", () => {
    const chain = [node("li", ["inbox-item"], { "data-kb": "inbox:ask:9" }), node("section", ["panel", "waiting-panel"], { "data-panel": "/waiting" })];
    expect(ctxSubjects(chain)).toEqual([
      { kind: "inbox", key: "ask:9" },
      { kind: "dock", id: "/waiting", head: false },
    ]);
  });
  test("a panel that is no repo's, its head told apart from its body (FR-084)", () => {
    const panel = node("section", ["panel", "run-panel"], { "data-panel": "/run/r1" });
    expect(ctxSubjects([node("div", ["panel-body"]), panel])).toEqual([{ kind: "dock", id: "/run/r1", head: false }]);
    expect(ctxSubjects([node("span"), node("header", ["panel-head"]), panel])).toEqual([{ kind: "dock", id: "/run/r1", head: true }]);
    // the attribute alone, off a panel, names nothing
    expect(ctxSubjects([node("div", [], { "data-panel": "/run/r1" })])).toEqual([]);
  });
  test("a popup, a sheet's chat or a tab beside shells is the item it shows", () => {
    expect(ctxSubjects([node("li"), node("div", ["settings-pop"], { "data-item": "popup:inbox" })])).toEqual([{ kind: "item", item: "popup", ref: "inbox" }]);
    expect(ctxSubjects([node("div", ["sheet", "run-tab"], { "data-item": "run:mini|r1" })])).toEqual([{ kind: "item", item: "run", ref: "mini|r1" }]);
    // an agent's card id has a colon of its own
    expect(ctxSubjects([node("div", ["agent-tab"], { "data-item": "agent:claude:abc" })])).toEqual([{ kind: "item", item: "agent", ref: "claude:abc" }]);
  });
  test("an item inside a dock panel is the panel's, which speaks for it", () => {
    const chain = [node("div", ["popup-tab"], { "data-item": "popup:tasks" }), node("div", ["panel-body"]), node("section", ["panel", "popup-panel"], { "data-panel": "/popup/tasks" })];
    expect(ctxSubjects(chain)).toEqual([{ kind: "dock", id: "/popup/tasks", head: false }]);
  });
  test("nothing known is nothing", () => {
    expect(ctxSubjects([node("div"), node("main", ["main"])])).toEqual([]);
  });
});

describe("itemOf", () => {
  test("reads a mark back, and only one an item has", () => {
    expect(itemOf(itemMark({ kind: "run", ref: "r1" }))).toEqual({ item: "run", ref: "r1" });
    expect(itemOf(itemMark({ kind: "agent", ref: "codex:a:b" }))).toEqual({ item: "agent", ref: "codex:a:b" });
    for (const v of [undefined, "", "run", "run:", ":r1", "section:changes", "repo:x"]) expect(itemOf(v)).toBeNull();
  });
});

describe("links and facts", () => {
  test("a web link is offered; a page-internal or script link is not", () => {
    expect(ctxLink([node("span"), node("a", [], { href: "https://github.com/x/y" })])).toBe("https://github.com/x/y");
    expect(ctxLink([node("a", [], { href: "#top" })])).toBeNull();
    expect(ctxLink([node("a", [], { href: "javascript:void 0" })])).toBeNull();
  });
  test("code, a branch and anything marked data-copy are facts", () => {
    expect(isFact(node("code"))).toBe(true);
    expect(isFact(node("span", ["branch"]))).toBe(true);
    expect(isFact(node("span", [], { "data-copy": "abc" }))).toBe(true);
    expect(isFact(node("span", ["card-name"]))).toBe(false);
  });
  test("a fact's label is one line, cut with an ellipsis", () => {
    expect(factLabel("  a\n  b  ")).toBe("a b");
    expect(factLabel("x".repeat(40), 10)).toBe(`${"x".repeat(9)}…`);
  });
});

describe("a press's own selection", () => {
  test("a touch, a right-click and a Ctrl-click start a press, and a left click or a pen's press none", () => {
    expect(ctxPress("touch", 0, 100, false)).toEqual({ kind: "touch", at: 100, selected: false });
    expect(ctxPress("mouse", 2, 100, true)).toEqual({ kind: "right", at: 100, selected: true });
    expect(ctxPress("mouse", 0, 100, false, true)).toEqual({ kind: "right", at: 100, selected: false });
    expect(ctxPress("mouse", 0, 100, false)).toBeNull();
    expect(ctxPress("mouse", 1, 100, false, true)).toBeNull();
    expect(ctxPress("pen", 2, 100, false)).toBeNull();
  });

  test("on a chip, a row or a card, the word a right-click or a Ctrl-click selected is the press's own", () => {
    expect(selectedByPress(ctxPress("mouse", 2, 1000, false), 1050, true)).toBe(true);
    expect(selectedByPress(ctxPress("mouse", 0, 1000, false, true), 1050, true)).toBe(true);
  });

  test("in plain text, the word a right-click or a Ctrl-click selected stays", () => {
    expect(selectedByPress(ctxPress("mouse", 2, 1000, false), 1050, false)).toBe(false);
    expect(selectedByPress(ctxPress("mouse", 0, 1000, false, true), 1050, false)).toBe(false);
  });

  test("a long press's own word goes wherever it lands, as before", () => {
    expect(selectedByPress(ctxPress("touch", 0, 1000, false), 1000 + PRESS_MS - 1, false)).toBe(true);
    expect(selectedByPress(ctxPress("touch", 0, 1000, false), 1050, true)).toBe(true);
  });

  test("a selection made before the press is meant, and kept", () => {
    expect(selectedByPress(ctxPress("mouse", 2, 1000, true), 1050, true)).toBe(false);
    expect(selectedByPress(ctxPress("touch", 0, 1000, true), 1050, true)).toBe(false);
  });

  test("no press, or one too long before the menu, leaves the selection as it is", () => {
    expect(selectedByPress(null, 1050, true)).toBe(false);
    expect(selectedByPress(ctxPress("mouse", 2, 1000, false), 1000 + PRESS_MS, true)).toBe(false);
  });

  test("a chip, a row, a card or a panel's head is a thing, and plain text in a panel is not", () => {
    const node = (attrs: Record<string, string>, cls: string[] = [], tag = "div"): CtxNode => ({ tag, cls, attrs });
    const panel = node({ "data-repo": "r1" }, ["panel"]);
    // a chat's chip, an agent's row, a repo's row
    expect(ctxOnThing([node({}, [], "span"), node({ "data-run": "run1" }), panel])).toBe(true);
    expect(ctxOnThing([node({ "data-card": "c1" })])).toBe(true);
    expect(ctxOnThing([node({ "data-repo-row": "r1" })])).toBe(true);
    expect(ctxOnThing([node({ "data-kb": "inbox:k1" })])).toBe(true);
    // a panel's head
    expect(ctxOnThing([node({}, [], "h2"), node({}, ["panel-head"]), panel])).toBe(true);
    // words in a panel's body, a section and a file viewer
    expect(ctxOnThing([node({}, [], "p"), node({ "data-section": "notes" }), panel])).toBe(false);
    expect(ctxOnThing([node({}, [], "p"), node({ "data-viewer-path": "a.md" })])).toBe(false);
    expect(ctxOnThing([node({}, [], "p")])).toBe(false);
  });

  describe("a diff or a commit's message inside a row is plain text", () => {
    const node = (attrs: Record<string, string>, cls: string[] = [], tag = "div"): CtxNode => ({ tag, cls, attrs });
    const panel = node({ "data-repo": "r1" }, ["panel"]);
    const fileRow = node({ "data-git-repo": "r1", "data-git-path": "src/a.ts" }, ["file"], "li");
    const revRow = node({ "data-git-commit": "abc1234" }, ["rev", "open"], "li");
    const chains = {
      // a word in a changed file's open diff
      diff: [node({}, ["dl", "add"], "span"), node({}, ["diff"], "pre"), node({}, ["well", "diff-well"]), fileRow, node({}, [], "ul"), node({ "data-section": "changes" }, [], "section"), panel],
      // a word in a commit's message
      body: [node({}, ["rev-body"], "pre"), node({}), revRow, node({}, [], "ol"), node({ "data-section": "log" }, [], "section"), panel],
      // a word in one file's diff inside a commit
      revDiff: [node({}, ["dl"], "span"), node({}, ["diff"], "pre"), node({ "data-git-path": "src/a.ts" }, ["rev-file"], "li"), node({}, [], "ul"), revRow, node({}, [], "ol"), panel],
      // the changed file's own row label, with no pre between
      label: [node({}, ["path"], "span"), fileRow, node({}, [], "ul"), node({ "data-section": "changes" }, [], "section"), panel],
    };

    test("a word in a diff, a commit's message or a commit's file diff is not on a thing, and a row's own label is", () => {
      expect(ctxOnThing(chains.diff)).toBe(false);
      expect(ctxOnThing(chains.body)).toBe(false);
      expect(ctxOnThing(chains.revDiff)).toBe(false);
      expect(ctxOnThing(chains.label)).toBe(true);
    });

    test("a right-click's word stays in a diff or a commit's message, and goes on a row's own label", () => {
      const right = () => ctxPress("mouse", 2, 1000, false);
      expect(selectedByPress(right(), 1050, ctxOnThing(chains.diff))).toBe(false);
      expect(selectedByPress(right(), 1050, ctxOnThing(chains.body))).toBe(false);
      expect(selectedByPress(right(), 1050, ctxOnThing(chains.revDiff))).toBe(false);
      expect(selectedByPress(right(), 1050, ctxOnThing(chains.label))).toBe(true);
    });
  });
});
