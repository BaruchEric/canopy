import { describe, expect, test } from "bun:test";
import { parseTerminalUri, terminalLinkHandler, type TerminalUri } from "./terminalUri";

describe("terminal OSC 8 URI allow-list", () => {
  test("keeps web, mail and telephone destinations", () => {
    expect(parseTerminalUri("https://example.test/docs?q=one")).toEqual({ kind: "web", uri: "https://example.test/docs?q=one" });
    expect(parseTerminalUri("HTTP://example.test/")).toEqual({ kind: "web", uri: "HTTP://example.test/" });
    expect(parseTerminalUri("mailto:dev@example.test?subject=hello")).toEqual({ kind: "mailto", uri: "mailto:dev@example.test?subject=hello" });
    expect(parseTerminalUri("tel:+1-555-0100")).toEqual({ kind: "tel", uri: "tel:+1-555-0100" });
  });

  test("accepts local file URIs and shell paths, decoding the opener path", () => {
    expect(parseTerminalUri("file:///tmp/a%20b.txt")).toEqual({ kind: "file", uri: "file:///tmp/a%20b.txt", path: "/tmp/a b.txt" });
    expect(parseTerminalUri("file://localhost/Users/me/a.txt")).toEqual({ kind: "file", uri: "file://localhost/Users/me/a.txt", path: "/Users/me/a.txt" });
    expect(parseTerminalUri("/Users/me/a.txt")).toEqual({ kind: "file", uri: "/Users/me/a.txt", path: "/Users/me/a.txt" });
    expect(parseTerminalUri("../src/app.ts#L23:4")).toEqual({ kind: "file", uri: "../src/app.ts#L23:4", path: "../src/app.ts", line: 23, column: 4 });
    expect(parseTerminalUri("./src/app.ts#L23C4")).toEqual({ kind: "file", uri: "./src/app.ts#L23C4", path: "./src/app.ts", line: 23, column: 4 });
    expect(parseTerminalUri("file:///tmp/app.ts#L23")).toEqual({ kind: "file", uri: "file:///tmp/app.ts#L23", path: "/tmp/app.ts", line: 23 });
  });

  test("accepts a remote file only when the lazy shell host matches", () => {
    let asked = 0;
    const expected = () => {
      asked++;
      return "Mini.Example";
    };
    expect(parseTerminalUri("file://mini.example/Users/me/a.txt", expected)).toEqual({
      kind: "file",
      uri: "file://mini.example/Users/me/a.txt",
      path: "/Users/me/a.txt",
    });
    expect(asked).toBe(1);
    expect(parseTerminalUri("file://other.example/Users/me/a.txt", () => "mini.example")).toBeNull();
    expect(parseTerminalUri("file://mini.example/Users/me/a.txt")).toBeNull();
  });

  test("does not execute or reinterpret unsupported schemes and malformed paths", () => {
    for (const uri of [
      "javascript:alert(1)",
      "data:text/html,<script>alert(1)</script>",
      "ssh://mini/Users/me/a.txt",
      "ftp://example.test/a.txt",
      "https:example.test/no-authority",
      "file://mini.example:22/Users/me/a.txt",
      "file:///bad%ZZ",
      "file:///bad%00name",
      "relative/path.txt",
      "file:///tmp/app.ts#L0",
      "file:///tmp/app.ts#L23x4",
      "https://example.test/\nnext",
    ]) {
      expect(parseTerminalUri(uri), uri).toBeNull();
    }
  });
});

describe("terminalLinkHandler", () => {
  const event = (over: Partial<MouseEvent> = {}) => ({ button: 0, shiftKey: false, altKey: false, ...over }) as MouseEvent;

  test("confirms the destination and calls the opener with a discriminated target", () => {
    const opened: TerminalUri[] = [];
    const confirmed: TerminalUri[] = [];
    const handler = terminalLinkHandler({ open: (target) => opened.push(target), confirm: (target) => (confirmed.push(target), true) });
    handler.activate(event(), "mailto:dev@example.test", { start: { x: 1, y: 1 }, end: { x: 5, y: 1 } });
    expect(confirmed).toEqual([{ kind: "mailto", uri: "mailto:dev@example.test" }]);
    expect(opened).toEqual([{ kind: "mailto", uri: "mailto:dev@example.test" }]);
  });

  test("keeps the existing terminal gesture gate and refuses when confirmation declines", () => {
    const opened: TerminalUri[] = [];
    let checked = 0;
    const handler = terminalLinkHandler({
      open: (target) => opened.push(target),
      confirm: () => false,
      canActivate: () => {
        checked++;
        return true;
      },
    });
    handler.activate(event({ shiftKey: true }), "https://example.test", { start: { x: 1, y: 1 }, end: { x: 5, y: 1 } });
    expect(checked).toBe(0);
    handler.activate(event(), "https://example.test", { start: { x: 1, y: 1 }, end: { x: 5, y: 1 } });
    expect(checked).toBe(1);
    expect(opened).toEqual([]);
  });

  test("allows non-http protocols only through the explicit parser", () => {
    const opened: TerminalUri[] = [];
    const handler = terminalLinkHandler({ open: (target) => opened.push(target), confirm: () => true });
    handler.activate(event(), "javascript:alert(1)", { start: { x: 1, y: 1 }, end: { x: 5, y: 1 } });
    handler.activate(event(), "file://other.example/a", { start: { x: 1, y: 1 }, end: { x: 5, y: 1 } });
    expect(opened).toEqual([]);
  });
});
