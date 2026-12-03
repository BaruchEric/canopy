import type { ILinkHandler } from "@xterm/xterm";

export type TerminalUri =
  | { kind: "web"; uri: string }
  | { kind: "mailto"; uri: string }
  | { kind: "tel"; uri: string }
  | { kind: "file"; uri: string; path: string; line?: number; column?: number };

export interface TerminalLinkOptions {
  /** Called only after the URI passed the allow-list and confirmation. */
  open: (target: TerminalUri) => void;
  /**
   * The shell's host, resolved only when a file URI names a non-local host.
   * A remote file URI is refused when this is absent or does not match.
   */
  expectedHostname?: () => string | null | undefined;
  /** Defaults to a browser confirmation which includes the destination. */
  confirm?: (target: TerminalUri) => boolean;
  /** A terminal view can add its selection and mouse-tracking checks here. */
  canActivate?: (event: MouseEvent) => boolean;
}

function hasControl(value: string): boolean {
  for (const character of value) {
    const code = character.codePointAt(0) ?? 0;
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

function hostWord(value: string): string {
  return value.trim().toLowerCase().replace(/\.+$/, "");
}

function positionOf(fragment: string): { line: number; column?: number } | null | undefined {
  if (fragment === "") return undefined;
  const match = /^#L([1-9]\d*)(?:(?::|C)([1-9]\d*))?$/.exec(fragment);
  if (!match) return null;
  const line = Number(match[1]);
  const column = match[2] === undefined ? undefined : Number(match[2]);
  return Number.isSafeInteger(line) && (column === undefined || Number.isSafeInteger(column))
    ? { line, ...(column === undefined ? {} : { column }) }
    : null;
}

function pathTarget(uri: string): TerminalUri {
  const marker = uri.indexOf("#L");
  if (marker < 0) return { kind: "file", uri, path: uri };
  const position = positionOf(uri.slice(marker));
  // A literal '#' in a shell path is still a path when it is not the
  // conventional line marker; only the recognized suffix is split off.
  if (!position) return { kind: "file", uri, path: uri };
  return { kind: "file", uri, path: uri.slice(0, marker), ...position };
}

/**
 * Parses a URI emitted by OSC 8, or an absolute path used by a few terminal
 * tools.  The original URI is kept for confirmation/openers; file openers
 * also get its decoded pathname.
 */
export function parseTerminalUri(uri: string, expectedHostname?: () => string | null | undefined): TerminalUri | null {
  if (!uri || hasControl(uri) || uri.trim() !== uri) return null;

  // Some tools emit a path rather than a file:// URI. The opener knows the
  // shell cwd, so keep only the explicit relative forms it can resolve; a
  // bare word remains rejected rather than being resolved against the page.
  if ((uri.startsWith("/") && !uri.startsWith("//")) || uri === "." || uri === ".." || uri.startsWith("./") || uri.startsWith("../")) {
    return pathTarget(uri);
  }

  try {
    const url = new URL(uri);
    switch (url.protocol) {
      case "http:":
      case "https:":
        return /^https?:\/\//i.test(uri) && url.hostname ? { kind: "web", uri } : null;
      case "mailto:":
        return url.pathname ? { kind: "mailto", uri } : null;
      case "tel:":
        return url.pathname ? { kind: "tel", uri } : null;
      case "file:": {
        const host = hostWord(url.hostname);
        if (host && host !== "localhost" && host !== hostWord(expectedHostname?.() ?? "")) return null;
        const path = decodeURIComponent(url.pathname);
        const position = positionOf(url.hash);
        if (hasControl(path) || position === null) return null;
        return { kind: "file", uri, path, ...position };
      }
      default:
        return null;
    }
  } catch {
    return null;
  }
}

function defaultConfirm(target: TerminalUri): boolean {
  // Tests and non-browser consumers have no confirmation UI; the caller's
  // allow-list still applies, and the browser path gets an explicit prompt.
  if (typeof globalThis.confirm !== "function") return false;
  return globalThis.confirm(`Open ${target.uri}?`);
}

/** A safe xterm OSC 8 link handler, suitable for Terminal's `linkHandler`. */
export function terminalLinkHandler(options: TerminalLinkOptions): ILinkHandler {
  return {
    allowNonHttpProtocols: true,
    activate: (event, text) => {
      if (event.button !== 0 || event.shiftKey || event.altKey) return;
      if (options.canActivate && !options.canActivate(event)) return;
      const target = parseTerminalUri(text, options.expectedHostname);
      if (!target) return;
      if (!(options.confirm ?? defaultConfirm)(target)) return;
      options.open(target);
    },
  };
}
