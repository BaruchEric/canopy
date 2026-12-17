/**
 * Files sent with a message to a run (FR-092), the pure half. The backend
 * files an upload under its `pastes/` as `<run>-<ms>-<name>`, and the message
 * names it as `@path`, as a person would at the terminal: so a transcript, a
 * replay and a kept record all hold it, and this reads it back out of the
 * text. The button and the chips are components/Attach.tsx.
 */

/** the largest file a backend takes (`ATTACH_MAX` in canopy-core's attach.rs) */
export const ATTACH_MAX = 25 * 1024 * 1024;

/** The longest edge a picture is sent at, px: what the models see a picture
 *  at is smaller, and a phone's photo is four times as wide. */
export const PHOTO_EDGE = 2000;

/** a picture this small and within the edge goes as it is */
export const PHOTO_BYTES = 3 * 1024 * 1024;

/** a file a message carries, as its text names it */
export interface SentFile {
  /** the run it was sent to, by the backend's own id */
  run: string;
  /** what the backend calls it */
  file: string;
  /** its own name, for the chip */
  label: string;
  picture: boolean;
}

const MENTION = /(^|\s)@(?:"([^"\n]+)"|(\S+))/g;
const SAVED = /\/pastes\/(([0-9a-z]+)-\d{10,}-([A-Za-z0-9._-]+))$/;
const PICTURE = /\.(png|jpe?g|gif|webp)$/i;

/** A message as its words and the files sent with it. An `@path` of the
 *  repo's own, typed by hand, stays in the words. */
export function splitSent(text: string): { words: string; files: SentFile[] } {
  if (!text.includes("/pastes/")) return { words: text, files: [] };
  const files: SentFile[] = [];
  const words = text.replace(MENTION, (whole, lead: string, quoted?: string, plain?: string) => {
    const m = SAVED.exec(quoted ?? plain ?? "");
    if (!m) return whole;
    const [, file = "", run = "", label = ""] = m;
    files.push({ run, file, label, picture: PICTURE.test(label) });
    return lead;
  });
  return files.length === 0 ? { words: text, files } : { words: words.trim(), files };
}

/** A message for one line of print: its words, or with none what was sent. */
export function sentWords(text: string): string {
  const { words, files } = splitSent(text);
  return words || files.map((f) => f.label).join(", ");
}

/** the message that goes out: the words, then each file on a line of its own */
export const withSent = (text: string, files: readonly string[]): string =>
  files.length === 0 ? text : [text.trim(), files.join("\n")].filter(Boolean).join("\n\n");

/** a picture's size within `edge`, its shape kept; never larger than it was */
export function fitWithin(width: number, height: number, edge = PHOTO_EDGE): { width: number; height: number } {
  const scale = Math.min(1, edge / Math.max(width, height, 1));
  return { width: Math.max(1, Math.round(width * scale)), height: Math.max(1, Math.round(height * scale)) };
}

/** Whether a paste is words, whatever files came with them: a table or a
 *  page copied from an app brings a picture of itself along. A file copied
 *  in Finder brings its name as plain text alone. */
export const pastesWords = (types: readonly string[]): boolean => types.includes("text/plain") && types.includes("text/html");

/** The picture types drawn smaller before they go. A GIF may move and an SVG
 *  is text, so both go as they are. */
export const isPhoto = (type: string): boolean => /^image\/(png|jpe?g|webp|heic|heif|avif|bmp|tiff)$/i.test(type);

/** the types an agent reads a picture in; any other is redrawn as a JPEG */
export const agentReads = (type: string): boolean => /^image\/(png|jpeg|gif|webp)$/.test(type);

/** `name` with another extension: a redrawn picture's */
export const renamed = (name: string, ext: string): string => `${name.replace(/\.[A-Za-z0-9]{1,5}$/, "") || "photo"}.${ext}`;
