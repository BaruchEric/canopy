import type { IBufferRange, ILink, ILinkProvider, Terminal } from "@xterm/xterm";

/** A thing printed by a shell that can be opened from the terminal. */
export interface TermReference {
  /** The kind of thing this reference names. */
  kind: "file" | "url" | "email" | "tel";
  /** The exact, punctuation-trimmed text shown in the terminal. */
  text: string;
  /** The value an opener should use (a path or a URI). */
  target: string;
  /** The path without a location suffix, for file references. */
  path?: string;
  /** A one-based source line, when the printed path has one. */
  line?: number;
  /** A one-based source column, when the printed path has one. */
  column?: number;
}

/** The callback that owns selection, modifiers, context menus and opening. */
export type TermReferenceActivation = (event: MouseEvent, reference: TermReference, range: IBufferRange) => void;

/** The browser-safe part of xterm needed by this provider and its tests. */
type TermReferenceTerminal = Pick<Terminal, "buffer">;

const TOKEN_EDGE_OPEN = /^[([{"'`<]+/u;
const TOKEN_EDGE_CLOSE = /[.,;!?)}\]>]+$/u;
const SCHEME = /^[A-Za-z][A-Za-z0-9+.-]*:\/\//u;
const URL_HOST = "[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?";
const DOMAIN = `(?:${URL_HOST}\\.)+[A-Za-z]{2,63}`;
const IPV4 = "(?:25[0-9]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-9]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}";
const HOST_PORT = /^([A-Za-z0-9.-]+):([0-9]{1,5})(?:[/?#][^\s]*)?$/u;
const WWW = new RegExp(`^www\\.(?:${DOMAIN})(?:[/?#][^\\s]*)?$`, "iu");
const MAIL = new RegExp(`^[^@\\s]+@${DOMAIN}$`, "iu");
const MAILTO = new RegExp(`^mailto:[^@\\s]+@${DOMAIN}(?:\\?[^\\s]*)?$`, "iu");
const TEL = /^tel:\+?[0-9][0-9().-]{2,30}$/iu;
const FILE_PATH = /^\/?[\p{L}\p{N}\p{M}._~+@%! -]+(?:\/[\p{L}\p{N}\p{M}._~+@%! -]+)*$/u;
const LOCATION = /:(\d+)(?::(\d+))?$/u;
const EXTENSIONLESS_FILE = /^(?:Makefile|Dockerfile|Containerfile|Gemfile|Rakefile|Procfile|Taskfile|Justfile|Vagrantfile|LICENSE|README|CHANGELOG|AUTHORS|CONTRIBUTING|CODEOWNERS)$/u;
const COMMON_WEB_TLD = /^(?:ai|app|biz|ca|cloud|co|com|de|dev|edu|fr|gov|info|io|jp|local|me|mil|net|online|org|site|tech|test|tv|uk|us|xyz)$/iu;
const FILE_URI = /^file:\/\/(?:[^/\s]+)?\/[^\s?#]+(?:[?#][^\s]*)?$/iu;
const MAX_LOGICAL_ROWS = 128;
const MAX_LOGICAL_CHARS = 16_384;

function trimToken(token: string): { text: string; start: number; end: number } {
  let start = 0;
  let end = token.length;
  while (start < end && TOKEN_EDGE_OPEN.test(token[start] ?? "")) start++;
  while (end > start && TOKEN_EDGE_CLOSE.test(token[end - 1] ?? "")) end--;
  return { text: token.slice(start, end), start, end };
}

function validPort(value: string): boolean {
  const port = Number(value);
  return Number.isInteger(port) && port >= 0 && port <= 65535;
}

function validHost(host: string): boolean {
  if (host.toLowerCase() === "localhost") return true;
  if (new RegExp(`^${IPV4}$`, "u").test(host)) return true;
  if (!new RegExp(`^${DOMAIN}$`, "iu").test(host)) return false;
  const tld = host.split(".").pop() ?? "";
  return COMMON_WEB_TLD.test(tld);
}

function parseFile(text: string, quoted: boolean): TermReference | null {
  const location = LOCATION.exec(text);
  const path = location ? text.slice(0, location.index) : text;
  if (!path || path.includes("?") || path.includes("#") || path.includes(":")) return null;

  if (!FILE_PATH.test(path) || path.startsWith("-") || (!quoted && path.includes(" "))) return null;
  if (!path.includes("/") && !/\.[^./]+$/u.test(path) && !EXTENSIONLESS_FILE.test(path)) return null;

  const line = location?.[1] ? Number(location[1]) : undefined;
  const column = location?.[2] ? Number(location[2]) : undefined;
  if (line !== undefined && (!Number.isSafeInteger(line) || line < 1)) return null;
  if (column !== undefined && (!Number.isSafeInteger(column) || column < 1)) return null;
  return {
    kind: "file",
    text,
    target: path,
    path,
    ...(line === undefined ? {} : { line }),
    ...(column === undefined ? {} : { column }),
  };
}

/**
 * Parse one whitespace-delimited terminal token.
 *
 * HTTP(S) and other scheme URLs deliberately return null: the web-links addon
 * owns those links. The caller can therefore register this provider after it
 * without making a file-looking suffix of a URL clickable as a file.
 */
function parseReference(token: string, quoted: boolean): TermReference | null {
  const trimmed = trimToken(token).text;
  if (!trimmed) return null;

  // A file URI is useful to a desktop helper, but is not handled by the
  // installed web-links addon (which intentionally accepts HTTP(S) only).
  if (FILE_URI.test(trimmed)) {
    return { kind: "file", text: trimmed, target: trimmed, path: trimmed };
  }

  // Do not compete with WebLinksAddon, and do not turn an arbitrary protocol
  // into a navigable link. mailto/tel are handled explicitly below.
  if (SCHEME.test(trimmed) || /^(?:https?|ftp):/iu.test(trimmed)) return null;

  if (MAILTO.test(trimmed)) {
    return { kind: "email", text: trimmed, target: trimmed };
  }
  if (trimmed.toLowerCase().startsWith("tel:") && TEL.test(trimmed)) {
    return { kind: "tel", text: trimmed, target: trimmed };
  }
  if (WWW.test(trimmed)) {
    return { kind: "url", text: trimmed, target: `https://${trimmed}` };
  }
  const hostPort = HOST_PORT.exec(trimmed);
  if (hostPort && validHost(hostPort[1] ?? "") && validPort(hostPort[2] ?? "")) {
    return { kind: "url", text: trimmed, target: `http://${trimmed}` };
  }
  if (MAIL.test(trimmed)) {
    return { kind: "email", text: trimmed, target: `mailto:${trimmed}` };
  }

  // Parse a location suffix before rejecting generic schemes: `sample.txt:2`
  // is a file reference, while `file:line` is not a host:port URL.
  const domain = /^([\w.-]+)(?:[/?#][^\s]*)?$/.exec(trimmed)?.[1];
  if (domain?.includes(".") && validHost(domain) && COMMON_WEB_TLD.test(domain.split(".").at(-1) ?? "")) {
    return { kind: "url", text: trimmed, target: `https://${trimmed}` };
  }
  return parseFile(trimmed, quoted);
}

export function parseTermReference(token: string): TermReference | null {
  return parseReference(token, false);
}

interface CellPiece {
  y: number;
  x: number;
  width: number;
}

interface LogicalLine {
  text: string;
  cells: CellPiece[];
}

function logicalLine(terminal: TermReferenceTerminal, start: number, end: number): LogicalLine | null {
  const buffer = terminal.buffer.active;
  const cells: CellPiece[] = [];
  let text = "";
  for (let y = start; y <= end; y++) {
    const line = buffer.getLine(y);
    if (!line) continue;
    const scratch = buffer.getNullCell();
    for (let x = 0; x < line.length; x++) {
      const cell = line.getCell(x, scratch);
      if (!cell || cell.getWidth() === 0) continue;
      const value = cell.getChars() || " ";
      const piece = { y, x, width: cell.getWidth() };
      text += value;
      if (text.length > MAX_LOGICAL_CHARS) return null;
      // Regex indices count UTF-16 units. A combining sequence or emoji
      // can contribute several of those units from one terminal cell.
      for (let i = 0; i < value.length; i++) cells.push(piece);
    }
  }
  return { text, cells };
}

function rangeFor(logical: LogicalLine, start: number, end: number): IBufferRange | null {
  const first = logical.cells[start];
  const last = logical.cells[end - 1];
  if (!first || !last) return null;
  return {
    start: { x: first.x + 1, y: first.y + 1 },
    end: { x: last.x + last.width, y: last.y + 1 },
  };
}

interface TokenSpan {
  text: string;
  start: number;
  quoted: boolean;
}

function tokenSpans(text: string): TokenSpan[] {
  const spans: TokenSpan[] = [];
  let index = 0;
  while (index < text.length) {
    while (index < text.length && /\s/u.test(text[index] ?? "")) index++;
    if (index >= text.length) break;
    const quote = text[index] === "'" || text[index] === '"' ? text[index] : undefined;
    const start = quote ? index + 1 : index;
    if (quote) {
      index = start;
      while (index < text.length && text[index] !== quote) index++;
      spans.push({ text: text.slice(start, index), start, quoted: true });
      if (index < text.length) index++;
      continue;
    }
    const plainStart = index;
    while (index < text.length && !/\s/u.test(text[index] ?? "")) index++;
    spans.push({ text: text.slice(plainStart, index), start: plainStart, quoted: false });
  }
  return spans;
}

function wrappedBounds(terminal: TermReferenceTerminal, lineIndex: number): [number, number] | null {
  const buffer = terminal.buffer.active;
  const current = buffer.getLine(lineIndex);
  if (!current) return null;
  let start = lineIndex;
  let end = lineIndex;
  let rows = 1;
  while (start > 0 && rows < MAX_LOGICAL_ROWS && buffer.getLine(start)?.isWrapped) {
    start--;
    rows++;
  }
  rows = 1;
  while (rows < MAX_LOGICAL_ROWS && buffer.getLine(end + 1)?.isWrapped) {
    end++;
    rows++;
  }
  if (buffer.getLine(start)?.isWrapped || buffer.getLine(end + 1)?.isWrapped) return null;
  return [start, end];
}

/**
 * An xterm link provider for shell paths and scheme-less external references.
 * The opener is injected so this class never decides whether a click is a
 * primary activation, a selection gesture or a context-menu action.
 */
class TermReferenceProvider implements ILinkProvider {
  constructor(
    private readonly terminal: TermReferenceTerminal,
    private readonly activateReference: TermReferenceActivation,
  ) {}

  public provideLinks(bufferLineNumber: number, callback: (links: ILink[] | undefined) => void): void {
    const bounds = wrappedBounds(this.terminal, bufferLineNumber - 1);
    if (!bounds) {
      callback([]);
      return;
    }
    const [start, end] = bounds;
    const logical = logicalLine(this.terminal, start, end);
    if (!logical) return callback([]);
    const links: ILink[] = [];
    for (const span of tokenSpans(logical.text)) {
      const token = trimToken(span.text);
      if (!token.text) continue;
      const reference = parseReference(token.text, span.quoted);
      if (!reference) continue;
      const range = rangeFor(logical, span.start + token.start, span.start + token.end);
      if (!range) continue;
      links.push({
        range,
        text: reference.text,
        activate: (event) => this.activateReference(event, reference, range),
      });
    }
    callback(links);
  }
}

export function createTermReferenceProvider(
  terminal: TermReferenceTerminal,
  activate: TermReferenceActivation,
): ILinkProvider {
  return new TermReferenceProvider(terminal, activate);
}
