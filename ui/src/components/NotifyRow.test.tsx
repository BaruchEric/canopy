import { describe, expect, test } from "bun:test";
import { awayWords } from "./NotifyRow";

describe("awayWords", () => {
  test("a phone's switch says how long notices keep coming, and only iOS has a count on its icon", () => {
    expect(awayWords("ios").label).toContain("count what waits on its icon");
    expect(awayWords("ios").stops).toContain("about 30 seconds after you leave it");
    expect(awayWords("android").label).toBe("notify me when I leave canopy");
    expect(awayWords("android").stops).toContain("about a minute after you leave it");
  });

  test("a browser and a desktop app keep running, so their switch speaks of the tab and no limit", () => {
    for (const platform of [null, "macos"] as const) {
      expect(awayWords(platform)).toEqual({
        label: "notify me while this tab is hidden, and count what waits in its title",
        stops: null,
      });
    }
  });
});
