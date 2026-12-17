/**
 * What a chat's message box takes beside words (FR-092): the `+` and its
 * menu (a file, a photo, a screenshot, the agent's commands and skills, a
 * file of the repo), the chips of what is going, and the files a sent
 * message shows. The pure half is ../attach.ts.
 */
import { useEffect, useRef, useState, type ClipboardEvent, type DragEvent, type ReactNode, type RefObject } from "react";
import { sizeWord } from "../../../src/core/sprout";
import type { Harness } from "../../../src/core/types";
import { api } from "../api";
import { agentReads, ATTACH_MAX, fitWithin, isPhoto, pastesWords, PHOTO_BYTES, renamed, type SentFile } from "../attach";
import { pictureName, saveBytes } from "../clipfiles";
import type { CtxItem } from "../ctxmenu";
import type { MentionKind } from "../mentions";
import { backendOf } from "../registry";
import { say } from "../said";
import { AGENT_NAME } from "../runs";
import { closeCtx, dropCtx, isDropped, useDropped, type CtxSpec } from "./ContextMenu";
import { Icon } from "./Icon";

const errText = (e: unknown): string => (e instanceof Error ? e.message : String(e));

const drawn = (canvas: HTMLCanvasElement, type: string): Promise<Blob> =>
  new Promise((done, fail) => canvas.toBlob((b) => (b ? done(b) : fail(new Error("the picture could not be drawn"))), type, 0.88));

/** A photo at the size a model sees it, so a phone sends half a megabyte and
 *  not eight, and in a type an agent reads. One the browser cannot open goes
 *  as it is. */
async function smaller(file: File): Promise<File> {
  if (!isPhoto(file.type)) return file;
  let bitmap: ImageBitmap | null = null;
  try {
    bitmap = await createImageBitmap(file);
    const fit = fitWithin(bitmap.width, bitmap.height);
    if (agentReads(file.type) && file.size <= PHOTO_BYTES && fit.width === bitmap.width && fit.height === bitmap.height) return file;
    const canvas = document.createElement("canvas");
    canvas.width = fit.width;
    canvas.height = fit.height;
    canvas.getContext("2d")?.drawImage(bitmap, 0, 0, fit.width, fit.height);
    // a screenshot stays a PNG, its small type sharp, until that is too big
    if (file.type === "image/png") {
      const png = await drawn(canvas, "image/png");
      if (png.size <= PHOTO_BYTES) return new File([png], file.name, { type: "image/png" });
    }
    return new File([await drawn(canvas, "image/jpeg")], renamed(file.name, "jpg"), { type: "image/jpeg" });
  } catch {
    return file;
  } finally {
    bitmap?.close();
  }
}

const canShoot = (): boolean => typeof navigator !== "undefined" && typeof navigator.mediaDevices?.getDisplayMedia === "function";

/** one frame of the window, tab or screen the browser's own picker gives */
async function screenshot(): Promise<File> {
  const stream = await navigator.mediaDevices.getDisplayMedia({ video: true, audio: false });
  try {
    const video = document.createElement("video");
    video.muted = true;
    video.srcObject = stream;
    await video.play();
    const canvas = document.createElement("canvas");
    canvas.width = video.videoWidth;
    canvas.height = video.videoHeight;
    canvas.getContext("2d")?.drawImage(video, 0, 0);
    return new File([await drawn(canvas, "image/png")], pictureName("image/png").replace(/^picture/, "screenshot"), { type: "image/png" });
  } finally {
    for (const t of stream.getTracks()) t.stop();
  }
}

/** a file on its way, and the key its chip keeps while others go */
interface Going {
  key: number;
  file: File;
  /** a picture's own bytes, for its chip */
  preview: string | null;
  /** what the message names it by, once the backend has it */
  text: string | null;
  error: string | null;
}

export interface Attachments {
  chips: ReactNode;
  /** takes files in; they start going at once, so a send need not wait */
  add: (files: readonly File[]) => void;
  /** why the message cannot go yet, or null */
  held: string | null;
  /** how many there are */
  count: number;
  /** what the message names the ones the backend has by */
  files: readonly string[];
  /** what the message names them by, and the box empty of them; `back` puts
   *  them in again after a send that failed */
  take: () => { files: readonly string[]; back: () => void };
  onPaste: (e: ClipboardEvent) => void;
  /** for the composer itself, the drop's target */
  drop: { onDragOver: (e: DragEvent) => void; onDragLeave: (e: DragEvent) => void; onDrop: (e: DragEvent) => void };
  over: boolean;
}

/** The files of one message box. `to` hands one to the backend, and is
 *  undefined where the box takes none. */
export function useAttachments(to: ((file: File) => Promise<{ text: string }>) | undefined): Attachments {
  const [items, setItems] = useState<Going[]>([]);
  const [over, setOver] = useState(false);
  const nextKey = useRef(0);
  // what the previews hold is given back when the box goes
  const held = useRef<Going[]>([]);
  held.current = items;
  useEffect(
    () => () => {
      for (const i of held.current) if (i.preview) URL.revokeObjectURL(i.preview);
    },
    [],
  );

  const send = async (key: number, file: File) => {
    if (!to) return;
    const set = (part: Partial<Going>) => setItems((all) => all.map((i) => (i.key === key ? { ...i, ...part } : i)));
    set({ text: null, error: null });
    try {
      const ready = await smaller(file);
      if (ready.size > ATTACH_MAX) throw new Error(`over ${sizeWord(ATTACH_MAX)}`);
      set({ text: (await to(ready)).text });
    } catch (err) {
      set({ error: errText(err) });
    }
  };

  const add = (files: readonly File[]) => {
    if (!to || files.length === 0) return;
    const fresh = files.map((file): Going => ({ key: nextKey.current++, file, preview: file.type.startsWith("image/") ? URL.createObjectURL(file) : null, text: null, error: null }));
    setItems((all) => [...all, ...fresh]);
    for (const i of fresh) void send(i.key, i.file);
  };
  const remove = (item: Going) => {
    if (item.preview) URL.revokeObjectURL(item.preview);
    setItems((all) => all.filter((i) => i.key !== item.key));
  };

  const files = items.flatMap((i) => (i.text ? [i.text] : []));
  const failed = items.some((i) => i.error !== null);
  const waiting = items.some((i) => i.text === null && i.error === null);
  const carries = (e: DragEvent): boolean => to !== undefined && Array.from(e.dataTransfer.types).includes("Files");

  const chips =
    items.length > 0 ? (
      <ul className="attach-chips" aria-label="Files going with this message">
        {items.map((i) => (
          <li key={i.key} className={`attach-chip${i.error ? " failed" : i.text === null ? " going" : ""}`} title={i.error ? `${i.file.name} did not go: ${i.error}` : `${i.file.name}, ${sizeWord(i.file.size)}`}>
            {i.preview ? <img className="attach-thumb" src={i.preview} alt="" /> : <Icon name="file" />}
            <span className="attach-name">{i.file.name}</span>
            {i.text === null && !i.error && <span className="attach-state">sending…</span>}
            {i.error && (
              <>
                <span className="attach-state" role="alert">
                  {i.error}
                </span>
                <button type="button" className="mini" onClick={() => void send(i.key, i.file)}>
                  try again
                </button>
              </>
            )}
            <button type="button" className="attach-x" aria-label={`Take ${i.file.name} off`} onClick={() => remove(i)}>
              ×
            </button>
          </li>
        ))}
      </ul>
    ) : null;

  return {
    chips,
    add,
    held: failed ? "A file did not go: try it again or take it off" : waiting ? "A file is still on its way" : null,
    count: items.length,
    files,
    take: () => {
      const gone = items;
      setItems([]);
      return { files, back: () => setItems((now) => [...gone, ...now]) };
    },
    onPaste: (e) => {
      const got = Array.from(e.clipboardData.files);
      if (!to || got.length === 0 || pastesWords(Array.from(e.clipboardData.types))) return;
      e.preventDefault();
      add(got);
    },
    drop: {
      onDragOver: (e) => {
        if (!carries(e)) return;
        e.preventDefault();
        setOver(true);
      },
      onDragLeave: (e) => {
        if (!(e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget))) setOver(false);
      },
      onDrop: (e) => {
        setOver(false);
        if (!to || e.dataTransfer.files.length === 0) return;
        e.preventDefault();
        add(Array.from(e.dataTransfer.files));
      },
    },
    over,
  };
}

/** The `+` left of a message box. Its menu is the page's one floating menu,
 *  a sheet on a phone. */
export function AttachButton({
  add,
  harness,
  offers,
  start,
  box,
}: {
  /** takes the files; undefined where the run takes none */
  add: ((files: readonly File[]) => void) | undefined;
  harness: Harness;
  /** what the box's own menu has anything for */
  offers: { commands: boolean; files: boolean };
  /** opens the box's own menu at a sigil */
  start: (kind: MentionKind) => void;
  box: RefObject<HTMLTextAreaElement | null>;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const camera = useRef<HTMLInputElement>(null);
  const open = useDropped(button);
  useEffect(() => {
    const el = button.current;
    return () => {
      if (el && isDropped(el)) closeCtx();
    };
  }, []);

  if (!add && !offers.commands && !offers.files) return null;
  const touch = typeof matchMedia === "function" && matchMedia("(any-pointer: coarse)").matches;
  const build = (): CtxSpec => {
    const files: CtxItem[] = add
      ? [
          { kind: "run", id: "attach:file", label: "photos and files…", glyph: "▤", run: () => picker.current?.click() },
          ...(touch ? [{ kind: "run", id: "attach:photo", label: "take a photo", glyph: "◉", run: () => camera.current?.click() } satisfies CtxItem] : []),
          ...(!touch && canShoot()
            ? [
                {
                  kind: "run",
                  id: "attach:screen",
                  label: "take a screenshot",
                  glyph: "▣",
                  title: "The browser asks which window, tab or screen",
                  run: () =>
                    screenshot().then(
                      (f) => {
                        add([f]);
                        box.current?.focus();
                      },
                      (err: unknown) => {
                        // the person closed the browser's picker
                        if (!(err instanceof DOMException && err.name === "NotAllowedError")) say(`No screenshot: ${errText(err)}`, true);
                      },
                    ),
                } satisfies CtxItem,
              ]
            : []),
        ]
      : [];
    const words: CtxItem[] = [
      ...(offers.commands && harness !== "codex" ? [{ kind: "run", id: "attach:commands", label: "commands", glyph: "/", title: `What ${AGENT_NAME[harness]} runs at a /`, run: () => start("command") } satisfies CtxItem] : []),
      ...(offers.commands ? [{ kind: "run", id: "attach:skills", label: "skills", glyph: harness === "codex" ? "$" : "/", run: () => start("skill") } satisfies CtxItem] : []),
      ...(offers.files ? [{ kind: "run", id: "attach:repo", label: "a file in this repo", glyph: "@", run: () => start("file") } satisfies CtxItem] : []),
    ];
    return {
      label: "Add to the message",
      blocks: [
        { key: "files", items: files },
        { key: "words", items: words },
      ].flatMap((b) => (b.items.length > 0 ? [{ kind: "items" as const, ...b }] : [])),
    };
  };
  const took = (input: HTMLInputElement) => {
    add?.(Array.from(input.files ?? []));
    // the same file can be picked again
    input.value = "";
    box.current?.focus();
  };

  return (
    <>
      <button
        ref={button}
        type="button"
        className="attach-btn"
        title={add ? "Add a file, a photo, a command or a skill; files paste and drop here too" : "Add a command, a skill or a file of the repo"}
        aria-label="Add to the message"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={(e) => {
          if (open) closeCtx();
          else dropCtx(e.currentTarget, build, e.detail === 0);
        }}
      >
        +
      </button>
      {add && (
        <>
          <input ref={picker} type="file" multiple hidden aria-label="Files for the message" onChange={(e) => took(e.currentTarget)} />
          <input ref={camera} type="file" accept="image/*" capture="environment" hidden aria-label="A photo for the message" onChange={(e) => took(e.currentTarget)} />
        </>
      )}
    </>
  );
}

/** The files a sent message carried: a picture as itself, anything else by
 *  name. A press opens the picture in a tab, or saves the file. */
export function SentFiles({ runId, files }: { runId: string; files: readonly SentFile[] }) {
  return (
    <span className="sent-files">
      {files.map((f) => (
        <SentOne key={f.file} backend={backendOf(runId)} f={f} />
      ))}
    </span>
  );
}

function SentOne({ backend, f }: { backend: string; f: SentFile }) {
  const [url, setUrl] = useState<string | null>(null);
  const { run, file, picture } = f;
  useEffect(() => {
    if (!picture) return;
    let made: string | null = null;
    let live = true;
    api.runFile(backend, run, file).then(
      (blob) => {
        if (live) setUrl((made = URL.createObjectURL(blob)));
      },
      // gone after its week, or the backend is away: the name stands for it
      () => undefined,
    );
    return () => {
      live = false;
      if (made) URL.revokeObjectURL(made);
    };
  }, [backend, run, file, picture]);

  if (url)
    return (
      <a className="sent-file pic" href={url} target="_blank" rel="noopener" title={`Open ${f.label}`}>
        <img src={url} alt={f.label} />
      </a>
    );
  return (
    <button
      type="button"
      className="sent-file"
      title={`Save ${f.label}`}
      onClick={() =>
        void api.runFile(backend, run, file).then(
          (blob) => saveBytes(blob, f.label),
          (err: unknown) => say(`${f.label}: ${errText(err)}`, true),
        )
      }
    >
      <Icon name="file" />
      {f.label}
    </button>
  );
}
