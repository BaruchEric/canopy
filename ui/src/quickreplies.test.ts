/** Quick replies (FR-094): what a browser's list may hold, and what a chip says. */
import { describe, expect, test } from "bun:test";
import { DEFAULT_QUICK_REPLIES, QUICK_REPLIES, quickAtOf, quickKeptOf, quickLabel, quickRepliesFrom, quickRepliesOf, quickRepliesText, quickStamp, quickStep } from "./quickreplies";

describe("a saved list", () => {
  test("a browser that never saved one gets the defaults", () => {
    expect(quickRepliesOf(undefined)).toEqual([...DEFAULT_QUICK_REPLIES]);
    expect(quickRepliesOf("continue")).toEqual([...DEFAULT_QUICK_REPLIES]);
    expect(quickRepliesOf({ 0: "continue" })).toEqual([...DEFAULT_QUICK_REPLIES]);
  });

  test("an emptied list stays empty: that is the chips turned off", () => {
    expect(quickRepliesOf([])).toEqual([]);
  });

  test("each reply is one trimmed line, kept once, and what is not text is dropped", () => {
    expect(quickRepliesOf(["  continue ", "ship\n it", "continue", 7, null, "", "   "])).toEqual(["continue", "ship it"]);
  });

  test("a list is cut at the most a browser keeps, and a reply at its length", () => {
    const many = Array.from({ length: QUICK_REPLIES.max + 4 }, (_, i) => `reply ${i}`);
    expect(quickRepliesOf(many)).toEqual(many.slice(0, QUICK_REPLIES.max));
    const [long] = quickRepliesOf(["x".repeat(QUICK_REPLIES.length + 50)]);
    expect(long).toHaveLength(QUICK_REPLIES.length);
  });

  test("the defaults pass their own rules", () => {
    expect(quickRepliesOf([...DEFAULT_QUICK_REPLIES])).toEqual([...DEFAULT_QUICK_REPLIES]);
  });
});

describe("the settings box", () => {
  test("its text is one reply a line, and blank lines mean nothing", () => {
    expect(quickRepliesFrom("continue\n\n  do recommendations  \nproject status\n")).toEqual(["continue", "do recommendations", "project status"]);
    expect(quickRepliesFrom("")).toEqual([]);
  });

  test("a list reads back as the text that made it", () => {
    const list = ["continue", "do it"];
    expect(quickRepliesFrom(quickRepliesText(list))).toEqual(list);
  });
});

describe("a chip's words", () => {
  test("a short reply is said whole", () => {
    expect(quickLabel("do recommendations")).toBe("do recommendations");
  });

  test("a long one is cut with an ellipsis, inside the chip's width", () => {
    const label = quickLabel("run the whole ship pipeline and then redeploy every backend");
    expect([...label].length).toBeLessThanOrEqual(QUICK_REPLIES.label);
    expect(label.endsWith("…")).toBe(true);
    expect(label.startsWith("run the whole ship")).toBe(true);
  });
});

describe("one list on every device (FR-095)", () => {
  test("the cap counts an emoji as one character and never cuts one in half", () => {
    const [long] = quickRepliesOf([`${"a".repeat(199)}🌳🌳`]);
    expect([...(long ?? "")]).toHaveLength(200);
    expect(long?.endsWith("🌳")).toBe(true);
  });

  test("a browser's change time is what it saved, 1 for a list changed before times were kept, 0 for the defaults", () => {
    expect(quickAtOf(1766990000000, ["ship it"])).toBe(1766990000000);
    expect(quickAtOf(undefined, ["ship it"])).toBe(1);
    expect(quickAtOf(undefined, [])).toBe(1);
    expect(quickAtOf(undefined, [...DEFAULT_QUICK_REPLIES])).toBe(0);
    expect(quickAtOf(undefined, undefined)).toBe(0);
    // a time that is no time is no time
    expect(quickAtOf(-5, [...DEFAULT_QUICK_REPLIES])).toBe(0);
    expect(quickAtOf("1766990000000", ["ship it"])).toBe(1);
    expect(quickAtOf(1.5, ["ship it"])).toBe(1);
  });

  test("a backend's answer is read by the list's rules, and none kept is null", () => {
    expect(quickKeptOf({ replies: [" ship  it ", "ship it", 4], at: 12 })).toEqual({ replies: ["ship it"], at: 12 });
    expect(quickKeptOf({ replies: [], at: 12 })).toEqual({ replies: [], at: 12 });
    expect(quickKeptOf({ replies: null, at: 0 })).toBeNull();
    expect(quickKeptOf({ replies: ["ship it"], at: 0 })).toBeNull();
    expect(quickKeptOf({ replies: ["ship it"] })).toBeNull();
    expect(quickKeptOf(null)).toBeNull();
    expect(quickKeptOf(["ship it"])).toBeNull();
  });

  test("the newer list wins, and a browser still on the defaults gives nothing", () => {
    const at = (n: number, replies: string[] = ["ship it"]) => ({ replies, at: n });
    expect(quickStep(at(5), at(9))).toBe("take");
    expect(quickStep(at(9), at(5))).toBe("give");
    expect(quickStep(at(9), null)).toBe("give");
    expect(quickStep(at(9), at(9, ["other"]))).toBe("same");
    // never changed here: nothing to give, and whatever a backend keeps is newer
    expect(quickStep(at(0), null)).toBe("same");
    expect(quickStep(at(0), at(1))).toBe("take");
    // an emptied list is a change like any other
    expect(quickStep(at(9, []), at(5))).toBe("give");
  });

  test("a change made now is stamped after the change before it, whatever this clock says", () => {
    expect(quickStamp(100, 40)).toBe(100);
    expect(quickStamp(100, 100)).toBe(101);
    expect(quickStamp(100, 5000)).toBe(5001);
  });
});
