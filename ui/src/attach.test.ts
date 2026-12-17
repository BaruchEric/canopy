import { describe, expect, test } from "bun:test";
import { agentReads, fitWithin, isPhoto, pastesWords, renamed, sentWords, splitSent, withSent } from "./attach";

const DIR = "/Users/me/.config/canopy/pastes";

describe("a message's files", () => {
  test("go after its words and come back out of them", () => {
    const sent = withSent("what is wrong here? ", [`@${DIR}/f951f3b1-1797544166684-IMG-2041.jpg`, `@${DIR}/f951f3b1-1797544166685-log.txt`]);
    expect(sent).toBe(`what is wrong here?\n\n@${DIR}/f951f3b1-1797544166684-IMG-2041.jpg\n@${DIR}/f951f3b1-1797544166685-log.txt`);
    expect(splitSent(sent)).toEqual({
      words: "what is wrong here?",
      files: [
        { run: "f951f3b1", file: "f951f3b1-1797544166684-IMG-2041.jpg", label: "IMG-2041.jpg", picture: true },
        { run: "f951f3b1", file: "f951f3b1-1797544166685-log.txt", label: "log.txt", picture: false },
      ],
    });
    expect(sentWords(sent)).toBe("what is wrong here?");
  });

  test("alone make a message of their own, printed by their names", () => {
    const sent = withSent("  ", [`@${DIR}/ab-1797544166684-a.png`]);
    expect(sent).toBe(`@${DIR}/ab-1797544166684-a.png`);
    expect(splitSent(sent).words).toBe("");
    expect(sentWords(sent)).toBe("a.png");
  });

  test("are read out of a quoted path, and a shell's paste or a repo's file is left in the words", () => {
    expect(splitSent('look @"/my config/pastes/ab-1797544166684-a.png"').files.map((f) => f.label)).toEqual(["a.png"]);
    for (const text of ["see @src/app.ts", `@${DIR}/design-42.png`, `${DIR}/ab-1797544166684-a.png`, "no files", "mail me@pastes/x"]) expect(splitSent(text)).toEqual({ words: text, files: [] });
  });

  test("none leaves the text as typed", () => {
    expect(withSent("  as typed\n", [])).toBe("  as typed\n");
  });
});

test("a paste is words when an app copied them with a picture of themselves", () => {
  expect(pastesWords(["text/plain", "text/html", "Files"])).toBe(true);
  expect(pastesWords(["text/html", "Files"])).toBe(false);
  expect(pastesWords(["text/plain", "Files"])).toBe(false);
});

describe("a photo before it goes", () => {
  test("fits the longest edge and keeps its shape", () => {
    expect(fitWithin(4032, 3024)).toEqual({ width: 2000, height: 1500 });
    expect(fitWithin(3024, 4032)).toEqual({ width: 1500, height: 2000 });
    expect(fitWithin(800, 600)).toEqual({ width: 800, height: 600 });
    expect(fitWithin(9000, 2)).toEqual({ width: 2000, height: 1 });
  });

  test("is redrawn only as a still picture, and as a JPEG when no agent reads its type", () => {
    expect(["image/png", "image/heic", "image/jpeg"].every(isPhoto)).toBe(true);
    expect(["image/gif", "image/svg+xml", "application/pdf", ""].some(isPhoto)).toBe(false);
    expect(agentReads("image/heic")).toBe(false);
    expect(renamed("IMG_2041.HEIC", "jpg")).toBe("IMG_2041.jpg");
    expect(renamed("photo", "jpg")).toBe("photo.jpg");
  });
});
