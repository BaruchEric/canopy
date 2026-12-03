import { describe, expect, test } from "bun:test";
import type { ILink, IBufferCell, IBufferLine, Terminal } from "@xterm/xterm";
import { createTermReferenceProvider, parseTermReference } from "./termReferences";

type TestTerminal = Pick<Terminal, "buffer">;

interface FakeCell {
  chars: string;
  width: number;
}

function fakeLine(text: string, isWrapped = false): IBufferLine {
  const cells: FakeCell[] = [];
  for (const char of text) {
    const width = char === "界" ? 2 : 1;
    cells.push({ chars: char, width });
    if (width === 2) cells.push({ chars: "", width: 0 });
  }
  return {
    isWrapped,
    length: cells.length,
    getCell(index: number): IBufferCell | undefined {
      const cell = cells[index];
      return cell
        ? {
            getChars: () => cell.chars,
            getWidth: () => cell.width,
          } as unknown as IBufferCell
        : undefined;
    },
    translateToString: () => text,
  };
}

function terminal(rows: Array<{ text: string; wrapped?: boolean }>): TestTerminal {
  const lines = rows.map((row) => fakeLine(row.text, row.wrapped));
  return {
    buffer: {
      active: {
        getLine: (index: number) => lines[index],
        getNullCell: () => ({ getChars: () => "", getWidth: () => 0 }),
      },
    },
  } as unknown as TestTerminal;
}

function linksAt(term: TestTerminal, line: number, activated: ILink[] = []): ILink[] {
  let links: ILink[] | undefined;
  createTermReferenceProvider(term, (_event, reference, range) => {
    activated.push({ range, text: reference.text, activate: () => {} });
  }).provideLinks(line, (provided) => {
    links = provided;
  });
  return links ?? [];
}

describe("parseTermReference", () => {
  test("recognizes shell paths and one- or two-part locations", () => {
    expect(parseTermReference("/tmp/app.ts:12:4")).toMatchObject({
      kind: "file",
      path: "/tmp/app.ts",
      target: "/tmp/app.ts",
      line: 12,
      column: 4,
    });
    expect(parseTermReference("~/src/app.ts:7")).toMatchObject({ kind: "file", path: "~/src/app.ts", line: 7 });
    expect(parseTermReference("./src/app.ts")).toMatchObject({ kind: "file", path: "./src/app.ts" });
    expect(parseTermReference("../README.md")).toMatchObject({ kind: "file", path: "../README.md" });
    expect(parseTermReference("sample.txt:2")).toMatchObject({ kind: "file", path: "sample.txt", line: 2 });
  });

  test("allows common extensionless repository files without making prose links", () => {
    expect(parseTermReference("Makefile")).toMatchObject({ kind: "file", path: "Makefile" });
    expect(parseTermReference("README")).toMatchObject({ kind: "file", path: "README" });
    expect(parseTermReference("Dockerfile:18")).toMatchObject({ kind: "file", path: "Dockerfile", line: 18 });
    expect(parseTermReference("file:18")).toBeNull();
    expect(parseTermReference("just words")).toBeNull();
  });

  test("keeps web URLs with query strings out of the file provider", () => {
    expect(parseTermReference("https://example.com/src/app.ts?raw=1")).toBeNull();
    expect(parseTermReference("http://localhost:3000/path/to/app.ts#top")).toBeNull();
    expect(parseTermReference("file:///tmp/app.ts")).toMatchObject({ kind: "file", target: "file:///tmp/app.ts" });
  });

  test("recognizes plain external references without treating file:line as host:port", () => {
    expect(parseTermReference("www.example.com/docs?q=1")).toMatchObject({ kind: "url", target: "https://www.example.com/docs?q=1" });
    expect(parseTermReference("alice@example.com")).toMatchObject({ kind: "email", target: "mailto:alice@example.com" });
    expect(parseTermReference("mailto:alice@example.com?subject=Hi")).toMatchObject({ kind: "email" });
    expect(parseTermReference("tel:+1-555-123-4567")).toMatchObject({ kind: "tel" });
    expect(parseTermReference("localhost:3000/api?q=1")).toMatchObject({ kind: "url", target: "http://localhost:3000/api?q=1" });
    expect(parseTermReference("127.0.0.1:8080")).toMatchObject({ kind: "url", target: "http://127.0.0.1:8080" });
    expect(parseTermReference("example.com:3000/app")).toMatchObject({ kind: "url", target: "http://example.com:3000/app" });
    expect(parseTermReference("github.com/org/repo")).toMatchObject({ kind: "url", target: "https://github.com/org/repo" });
    expect(parseTermReference("sample.txt:2")).toMatchObject({ kind: "file" });
  });
});

describe("TermReferenceProvider", () => {
  test("maps a wide Unicode cell before a path and invokes the injected opener", () => {
    const term = terminal([{ text: "界 src/app.ts:12:3 https://example.com/app.ts?q=1 localhost:3000" }]);
    const activated: ILink[] = [];
    const links = linksAt(term, 1, activated);
    expect(links.map((link) => link.text)).toEqual(["src/app.ts:12:3", "localhost:3000"]);
    expect(links[0]?.range).toEqual({ start: { x: 4, y: 1 }, end: { x: 18, y: 1 } });
    const first = links[0];
    first?.activate({} as MouseEvent, first.text);
    expect(activated[0]?.text).toBe("src/app.ts:12:3");
  });

  test("maps one reference across a wrapped line and accepts quoted spaces", () => {
    const wrapped = terminal([
      { text: "result /tmp/long/fi" },
      { text: "le.ts:8:2", wrapped: true },
      { text: 'open "./folder/my file.ts:4"' },
    ]);
    const links = linksAt(wrapped, 2);
    expect(links).toHaveLength(1);
    expect(links[0]?.text).toBe("/tmp/long/file.ts:8:2");
    expect(links[0]?.range.start.y).toBe(1);
    expect(links[0]?.range.end.y).toBe(2);

    const quoted = linksAt(wrapped, 3);
    expect(quoted.map((link) => link.text)).toEqual(["./folder/my file.ts:4"]);
  });
});
