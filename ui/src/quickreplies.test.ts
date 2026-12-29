/** Quick replies (FR-094): what a browser's list may hold, and what a chip says. */
import { describe, expect, test } from "bun:test";
import { DEFAULT_QUICK_REPLIES, QUICK_REPLIES, quickLabel, quickRepliesFrom, quickRepliesOf, quickRepliesText } from "./quickreplies";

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
