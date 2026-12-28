import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent, PointerEvent, ReactNode, RefObject } from "react";
import { createPortal } from "react-dom";
import { openSectionElsewhere } from "../routes";
import { closedIn, idText, useStore } from "../store";
import { boxWord, seamTag } from "../seamtag";
import {
  SECTION_WORD,
  flipMode,
  frontZoomOf,
  moveSection,
  toggleHidden,
  withFrontZoom,
  withZoom,
  zoomOf,
  railStep,
  zoomStep,
  zoomWord,
  ZOOM_MAX,
  ZOOM_MIN,
  termFontIn,
  withTermFont,
  copiedWord,
  escapeLeaves,
  LAYER_ABOVE,
  type CopyOut,
  type SectionKey,
  type ShellSpot,
  type SurfaceMode,
  type ZoomKind,
} from "../surface";
import { capture, copyText, readText, surfaceText } from "../share";
import { TERM_FONT, focusResize, type FocusSize } from "../term";
import { benchHolds, benchIs, benchSolo, paneOf } from "../front";
import { TERM_FONT_MAX, TERM_FONT_MIN } from "../touch";
import type { Repo } from "../../../src/core/types";
import { Gear, type GearEntry, type GearGroup } from "./Gear";

/* ---------- the window a lone section lives in ---------- */

/** true inside a window that shows one section: it is always open there,
 *  and its gear has no place in a panel to offer */
export const SectionWindow = createContext(false);

/** A panel's rail of section tabs, while its sections show one at a time:
 *  where each section's tab goes, the one showing, and the sections that
 *  turned up, since a section with nothing to say renders no tab. Null in a
 *  stacked panel and wherever a section sits outside a panel, so a section
 *  there keeps its fold. */
export interface PanelRailContext {
  el: HTMLElement | null;
  /** the tabs run down a wide panel's column, where a line has room for its
   *  section's `detail` */
  wide: boolean;
  active: string | null;
  pick: (key: SectionKey) => void;
  add: (key: SectionKey) => void;
  drop: (key: SectionKey) => void;
  /** the tabs in the order they show */
  keys: readonly SectionKey[];
  /** the tabs shown so far, which stay open behind the one showing */
  seen: readonly SectionKey[];
}
export const PanelRail = createContext<PanelRailContext | null>(null);

/** whether `key` is folded in `repoId`'s panel; never in a section window,
 *  which reads the grove's folds but must not write them, nor for a pane
 *  of the project's bench while it is in front. Behind tabs, folded means
 *  never shown: a tab once shown stays open behind the others. */
export function useSectionClosed(repoId: string, key: string): boolean {
  const lone = useContext(SectionWindow);
  const rail = useContext(PanelRail);
  const held = useStore((s) => benchHolds(s.front, repoId, key));
  const closed = useStore((s) => closedIn(s, repoId, key));
  if (lone || held) return false;
  return rail ? !rail.seen.some((k) => k === key) : closed;
}

/** Whether `key` has no need to read its state: folded, and not a line of a
 *  wide panel's column either, which says that state before the section is
 *  ever shown. Only for a read cheap enough to make with every wide panel. */
export function useSectionUnread(repoId: string, key: string): boolean {
  const closed = useSectionClosed(repoId, key);
  const rail = useContext(PanelRail);
  return closed && rail?.wide !== true;
}

/** true while the project's bench holds `key` open, so its fold does nothing */
export const useBenchHeld = (repoId: string, key: string): boolean => useStore((s) => benchHolds(s.front, repoId, key));

/* ---------- zoom ---------- */

/** The gear line for one kind of surface's zoom, and the css it applies.
 *  In front (`front`) a surface has a zoom of its own, which follows the
 *  in-place one until it is set; its reset goes back to following. */
export function useZoom(kind: ZoomKind, front = false): { zoom: number; entry: GearEntry } {
  const inPlace = useStore((s) => zoomOf(s.settings.zoom, kind));
  const zoom = useStore((s) => (front ? frontZoomOf(s.settings.frontZoom, s.settings.zoom, kind) : inPlace));
  const setSetting = useStore((s) => s.setSetting);
  const set = (z: number) => {
    const { settings } = useStore.getState();
    if (front) setSetting("frontZoom", withFrontZoom(settings.frontZoom, settings.zoom, kind, z));
    else setSetting("zoom", withZoom(settings.zoom, kind, z));
  };
  const home = front ? inPlace : 1;
  return {
    zoom,
    entry: {
      type: "zoom",
      label: front ? "zoom in front" : "zoom",
      value: zoomWord(zoom),
      less: zoom > ZOOM_MIN ? () => set(zoomStep(zoom, -1)) : null,
      more: zoom < ZOOM_MAX ? () => set(zoomStep(zoom, 1)) : null,
      reset: zoom !== home ? () => set(home) : null,
      home: zoomWord(home),
    },
  };
}

/** css `zoom` for a surface, or nothing at 1 */
export const zoomStyle = (z: number): CSSProperties => (z === 1 ? {} : { zoom: z });

/** Where the shells under it show, for their text size; in place outside any set. */
export const ShellSpotHere = createContext<ShellSpot>("place");

/** Sets the shells' text size at `spot`. Away from in place, the in-place
 *  size clears the spot's own, so it follows in place again. */
export function saveTermFont(spot: ShellSpot, px: number): void {
  const { settings, setSetting } = useStore.getState();
  const size = Math.min(TERM_FONT_MAX, Math.max(TERM_FONT_MIN, px));
  if (spot === "place") setSetting("termFont", size);
  else setSetting("termFonts", withTermFont(settings.termFonts, settings.termFont, spot, size));
}

/** The shells' zoom at `spot`, which is the terminal's font size: css zoom
 *  on an xterm puts its mouse and selection off. It is the size a pinch
 *  sets. Away from in place, reset goes back to following that size. */
export function useShellZoom(spot: ShellSpot): GearEntry {
  const font = useStore((s) => termFontIn(s.settings.termFont, s.settings.termFonts, spot));
  const home = useStore((s) => (spot === "place" ? TERM_FONT.size : s.settings.termFont));
  const set = (px: number) => saveTermFont(spot, px);
  return {
    type: "zoom",
    label: "text",
    value: `${font}px`,
    less: font > TERM_FONT_MIN ? () => set(Math.ceil(font) - 1) : null,
    more: font < TERM_FONT_MAX ? () => set(Math.floor(font) + 1) : null,
    reset: font !== home ? () => set(home) : null,
    home: spot === "place" ? `${home}px` : `${home}px, the size in place`,
  };
}

/** The gear on a whole view or column with no layout of its own to pick
 *  (the repo tree, the board, the agents, the incubator, the library): its
 *  zoom, then `extra` (the tree's and the board's folds), then sharing it,
 *  in the order every gear keeps. */
export function WidgetGear({
  label,
  what,
  zoom,
  share,
  extra,
}: {
  label: string;
  what: string;
  zoom: GearEntry;
  share: GearEntry[];
  extra?: GearGroup;
}) {
  const groups: GearGroup[] = [{ label: what, entries: [zoom] }, ...(extra ? [extra] : []), { label: "share", entries: share }];
  return <Gear label={label} hint={extra ? `Zoom, ${extra.label} and sharing` : "Zoom and sharing"} groups={groups} />;
}

/** The fold entries of a view whose groups fold (the repo tree, the board):
 *  every group showing folded or opened at once. The tree and the board
 *  fold together, so either one's entries fold both. */
export function useGroupFolds(keys: readonly string[]): GearGroup {
  const collapsed = useStore((s) => s.collapsed);
  const foldGroups = useStore((s) => s.foldGroups);
  return {
    label: "groups",
    entries: [
      {
        type: "item",
        label: "fold every group",
        title: "Alt+click on a group's name does this too",
        run: () => foldGroups(keys, true),
        off: keys.every((k) => collapsed.includes(k)) ? "every group is folded" : undefined,
      },
      {
        type: "item",
        label: "unfold every group",
        title: "Alt+click on a group's name does this too",
        run: () => foldGroups(keys, false),
        off: keys.some((k) => collapsed.includes(k)) ? undefined : "every group is open",
      },
    ],
  };
}

/* ---------- how a surface sits ---------- */

/** The mode picks for a surface: in place, taking the whole of `what`, or
 *  in front of the dimmed page. */
export function modeEntries(mode: SurfaceMode, setMode: (m: SurfaceMode) => void, what: string): GearEntry[] {
  return [
    { type: "item", label: "in place", on: mode === "normal", run: () => setMode("normal") },
    { type: "item", label: `fill the ${what}`, on: mode === "full", run: () => setMode(flipMode(mode, "full")) },
    { type: "item", label: "bring to the front", on: mode === "focus", run: () => setMode(flipMode(mode, "focus")) },
  ];
}

/** A gear's layout choices for a part of a project's bench: beside the
 *  rest, or filling the bench */
export function benchEntries(mode: SurfaceMode, setMode: (m: SurfaceMode) => void): GearEntry[] {
  return [
    { type: "item", label: "beside the rest", on: mode === "normal", run: () => setMode("normal") },
    { type: "item", label: "take the bench", on: mode === "focus", run: () => setMode(flipMode(mode, "focus")) },
  ];
}

/** What sits behind a surface brought to the front: the page, dimmed. A
 *  click on it puts the surface back. */
export function FocusBackdrop({ onLeave }: { onLeave: () => void }) {
  return <div className="term-focus-back" aria-hidden="true" onClick={onLeave} />;
}

/** Escape puts a surface back while it is over the panel, the window or in
 *  front, from anywhere but a terminal, where Escape belongs to the program
 *  in it. A menu, a sheet, a popover or the drawer that is up takes its
 *  Escape first, wherever the focus is. With `typing` (a panel holding
 *  Escape in full screen), a text field keeps it too. */
export function useLeaveOnEscape(mode: SurfaceMode, setMode: (m: SurfaceMode) => void, typing = false): void {
  const leave = useRef(setMode);
  leave.current = setMode;
  useEffect(() => {
    if (mode === "normal") return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      const above = document.querySelector(LAYER_ABOVE) !== null;
      if (!escapeLeaves(e.target instanceof Element ? e.target : null, typing, above)) return;
      e.preventDefault();
      leave.current("normal");
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [mode, typing]);
}

/** The focused box's size as css vars, or nothing for the default size. */
export const focusVars = (size: FocusSize | null): CSSProperties =>
  size ? ({ "--focus-w": `${size.w}px`, "--focus-h": `${size.h}px` } as CSSProperties) : {};

/** The edges and corners of a focused box, by compass point. */
const FOCUS_EDGES = ["n", "e", "s", "w", "ne", "se", "sw", "nw"] as const;
type FocusEdge = (typeof FOCUS_EDGES)[number];

/** Every edge and corner of a focused box, each dragged to size it. */
export function FocusGrips({ box }: { box: RefObject<HTMLElement | null> }) {
  return (
    <>
      {FOCUS_EDGES.map((edge) => (
        <FocusGrip key={edge} box={box} edge={edge} />
      ))}
    </>
  );
}

/** One edge or corner of a focused box: dragged to size the box, which
 *  stays centred, so pulling any side out grows it on both. Double-clicked
 *  for the default. The bottom right corner is the one keyboard stop, sized
 *  by the arrows. It writes the size live to `box` while dragging and
 *  commits on release. */
function FocusGrip({ box, edge }: { box: RefObject<HTMLElement | null>; edge: FocusEdge }) {
  // which way a drag grows the box: out past a right or bottom edge is +,
  // out past a left or top edge is -
  const sx = edge.includes("e") ? 1 : edge.includes("w") ? -1 : 0;
  const sy = edge.includes("s") ? 1 : edge.includes("n") ? -1 : 0;
  const setFocusSize = useStore((s) => s.setFocusSize);
  const [dragging, setDragging] = useState(false);
  const start = useRef<{ x: number; y: number; size: FocusSize } | null>(null);
  const view = (): FocusSize => ({ w: window.innerWidth, h: window.innerHeight });
  const current = (): FocusSize => {
    const r = box.current?.getBoundingClientRect();
    return { w: r?.width ?? 0, h: r?.height ?? 0 };
  };
  const sized = (e: PointerEvent<HTMLDivElement>) => {
    const from = start.current;
    return from ? focusResize(from.size, sx * (e.clientX - from.x), sy * (e.clientY - from.y), view()) : current();
  };
  const apply = (size: FocusSize) => {
    box.current?.style.setProperty("--focus-w", `${size.w}px`);
    box.current?.style.setProperty("--focus-h", `${size.h}px`);
  };
  const onDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    start.current = { x: e.clientX, y: e.clientY, size: current() };
    setDragging(true);
  };
  const onMove = (e: PointerEvent<HTMLDivElement>) => {
    if (!start.current) return;
    const size = sized(e);
    apply(size);
    seamTag(boxWord(size.w, size.h), e);
  };
  const onUp = (e: PointerEvent<HTMLDivElement>) => {
    if (!start.current) return;
    const size = sized(e);
    start.current = null;
    setDragging(false);
    seamTag(null);
    setFocusSize(size);
  };
  // a grip unmounted mid-drag (Escape closes the box) never sees pointerup
  useEffect(
    () => () => {
      if (start.current) seamTag(null);
    },
    [],
  );
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (edge !== "se") return;
    const step = e.shiftKey ? 32 : 8;
    const d = { ArrowRight: [step, 0], ArrowLeft: [-step, 0], ArrowDown: [0, step], ArrowUp: [0, -step] }[e.key];
    if (!d) return;
    e.preventDefault();
    setFocusSize(focusResize(current(), d[0] ?? 0, d[1] ?? 0, view()));
  };
  return (
    <div
      className={`focus-grip ${edge}${dragging ? " dragging" : ""}`}
      role="separator"
      aria-label="Size of the box in front"
      aria-hidden={edge === "se" ? undefined : true}
      tabIndex={edge === "se" ? 0 : -1}
      title="Drag to resize, double-click to reset"
      onPointerDown={onDown}
      onPointerMove={onMove}
      onPointerUp={onUp}
      onPointerCancel={onUp}
      onDoubleClick={() => {
        box.current?.style.removeProperty("--focus-w");
        box.current?.style.removeProperty("--focus-h");
        setFocusSize(null);
      }}
      onKeyDown={onKey}
    />
  );
}

/* ---------- sharing ---------- */

/**
 * The share lines for a surface: copy what it says, capture it, and paste
 * into it where it takes text. `el` is read at the click, so it is the box
 * as it shows then. `copy` stands in for the box's own text (a shell's
 * buffer, which the screen shows only part of).
 */
export function shareEntries({
  el,
  label,
  copy,
  paste,
  noCapture,
}: {
  el: () => HTMLElement | null;
  label: string;
  copy?: () => CopyOut | Promise<CopyOut>;
  paste?: ((text: string) => void) | null;
  /** why a capture cannot show this surface, when it cannot */
  noCapture?: string;
}): GearEntry[] {
  const out: GearEntry[] = [
    {
      type: "item",
      label: "copy text",
      stay: true,
      run: async () => {
        const box = el();
        const out = copy ? await copy() : box ? surfaceText(box) : "";
        const text = typeof out === "string" ? out : out.text;
        if (!text) return "nothing to copy";
        await copyText(text, { from: label });
        return copiedWord(out);
      },
    },
    {
      type: "item",
      label: "capture",
      title: "A picture of this, on the clipboard or saved as a png",
      off: noCapture,
      stay: true,
      run: async () => {
        const box = el();
        if (!box) return "nothing to capture";
        return (await capture(box, label)) === "clipboard" ? "picture copied" : "picture saved to downloads";
      },
    },
  ];
  if (paste) {
    out.push({
      type: "item",
      label: "paste",
      off: window.isSecureContext ? undefined : "Reading the clipboard needs https; press ⌘V in the box instead",
      stay: true,
      run: async () => {
        const text = await readText();
        if (!text) return "the clipboard has no text";
        paste(text);
        return "pasted";
      },
    });
  }
  return out;
}

/* ---------- a panel's section ---------- */

/** The layout lines every section's gear has: where it sits, its place in
 *  the panel, and a window of its own. */
function useSectionLayout(repo: Repo, k: SectionKey, mode: SurfaceMode, setMode: (m: SurfaceMode) => void, bench: boolean): GearEntry[] {
  const lone = useContext(SectionWindow);
  const order = useStore((s) => s.settings.sectionOrder);
  const hidden = useStore((s) => s.settings.sectionsHidden);
  const setSetting = useStore((s) => s.setSetting);
  const tabSection = useStore((s) => s.tabSection);
  if (lone) return [];
  const i = order.indexOf(k);
  return [
    ...(bench ? benchEntries(mode, setMode) : modeEntries(mode, setMode, "panel")),
    ...(i > 0
      ? [{ type: "item" as const, label: "move up", stay: true, run: () => setSetting("sectionOrder", moveSection(order, k, -1)) }]
      : []),
    ...(i >= 0 && i < order.length - 1
      ? [{ type: "item" as const, label: "move down", stay: true, run: () => setSetting("sectionOrder", moveSection(order, k, 1)) }]
      : []),
    {
      type: "item",
      label: "hide in every panel",
      title: "The panel's own gear brings it back",
      run: () => setSetting("sectionsHidden", toggleHidden(hidden, k)),
    },
    { type: "item", label: "open in a new tab", run: () => openSectionElsewhere(repo.id, k, "tab") },
    { type: "item", label: "open in a new window", run: () => openSectionElsewhere(repo.id, k, "window") },
    // FR-030: out of the card, into a shell window's tab row
    {
      type: "item",
      label: "a tab in this card's shells",
      title: "Moves it out of the card into a tab beside the shells; the tab's close puts it back",
      run: () => tabSection(repo.id, k, "panel"),
    },
    {
      type: "item",
      label: "a tab in the shells strip",
      title: "Moves it out of the card into a tab in the strip and the sessions view",
      run: () => tabSection(repo.id, k, "strip"),
    },
  ];
}

/**
 * One section of a repo's panel: the fold header with its gear, then the
 * body while open. The gear zooms every section of this kind, sits this one
 * in place, over the whole panel or in front of the page, moves or hides it
 * in every panel, pops it out, and shares it.
 */
export function Section({
  sectionRef,
  repo,
  k,
  className,
  label,
  head,
  bar,
  tab,
  detail,
  title,
  after,
  layout = [],
  paste,
  copy,
  noCapture,
  tools,
  below,
  children,
}: {
  sectionRef?: RefObject<HTMLElement | null>;
  repo: Repo;
  k: SectionKey;
  className: string;
  /** what a screen reader calls the section */
  label: string;
  /** what the fold header says after the section's name */
  head: ReactNode;
  /** the head on the section's own line under a tab, where the tab already
   *  says part of it */
  bar?: ReactNode;
  /** what its tab in a panel's rail says after its name, where the head is
   *  too long to sit there; null says nothing. Left out, the tab says the
   *  head, and the section's own line does not say it again. */
  tab?: ReactNode;
  /** what its line in a wide panel's column says instead: the same fact with
   *  what it counts, and a word when there is nothing (`raildetail.ts`) */
  detail?: ReactNode;
  title?: string;
  /** shown under the header whether folded or not */
  after?: ReactNode;
  /** layout lines of the section's own, ahead of the common ones */
  layout?: GearEntry[];
  paste?: ((text: string) => void) | null;
  /** the section's text for a copy, when its own words read badly as text */
  copy?: () => string;
  noCapture?: string;
  /** buttons in the header ahead of the gear, or a function of how the
   *  section sits (focus while its project's bench is up) and the setter */
  tools?: ReactNode | ((mode: SurfaceMode, setMode: (m: SurfaceMode) => void) => ReactNode);
  /** shown under the zoomed body, outside its zoom: an xterm there keeps
   *  its mouse and selection */
  below?: ReactNode;
  children: ReactNode;
}) {
  const lone = useContext(SectionWindow);
  // behind a panel's rail its header is a tab there and its tools a bar over
  // the body, while it shows
  const rail = useContext(PanelRail);
  const tabbed = rail !== null && !lone;
  const railAdd = rail?.add;
  const railDrop = rail?.drop;
  useLayoutEffect(() => {
    if (!railAdd || !railDrop) return;
    railAdd(k);
    return () => railDrop(k);
  }, [railAdd, railDrop, k]);
  const place = useStore((s) => s.settings.sectionOrder.indexOf(k));
  const closed = useSectionClosed(repo.id, k);
  const toggleSection = useStore((s) => s.toggleSection);
  const ownBox = useRef<HTMLElement>(null);
  const box = sectionRef ?? ownBox;
  const [ownMode, setOwnMode] = useState<SurfaceMode>("normal");
  // In a panel, in front is the project's bench, which this section is one
  // part of: it lays out in place there, and its "in front" is its part
  // taking the whole bench. A section in a window of its own still comes
  // forward alone.
  const bench = useStore((s) => benchIs(s.front, repo.id)) && !lone;
  const soloed = useStore((s) => benchSolo(s.front, repo.id) === paneOf(k)) && bench;
  const held = useBenchHeld(repo.id, k) && !lone;
  const bringProject = useStore((s) => s.bringProject);
  const soloBench = useStore((s) => s.soloBench);
  const setMode = (m: SurfaceMode) => {
    if (bench) soloBench(repo.id, m === "normal" ? null : paneOf(k));
    else if (!lone && m === "focus") bringProject(repo.id);
    else setOwnMode(m);
  };
  // folded, a section is neither over the panel nor in front
  const mode: SurfaceMode = closed || bench ? "normal" : ownMode;
  const shown: SurfaceMode = bench ? (soloed ? "focus" : "normal") : mode;
  const { zoom, entry: zoomEntry } = useZoom(k);
  const common = useSectionLayout(repo, k, shown, setMode, bench);
  useLeaveOnEscape(mode, setMode);
  // unfolded for the user (the preview, when the dev task starts): it comes
  // into view, unless the bench already places it
  const reveal = useStore((s) => (s.reveal?.repoId === repo.id && s.reveal.key === k ? s.reveal.at : 0));
  useEffect(() => {
    // a remount long after the start is not a new reveal
    if (!reveal || Date.now() - reveal > 2000 || closed || bench) return;
    const frame = requestAnimationFrame(() => box.current?.scrollIntoView({ block: "nearest" }));
    return () => cancelAnimationFrame(frame);
    // only a new reveal scrolls; folding or the bench changing does not
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal]);
  const word = SECTION_WORD[k];
  const groups: GearGroup[] = [
    { label: `${word} · every panel`, entries: [zoomEntry] },
    { label: "layout", entries: [...layout, ...common] },
    {
      label: "share",
      entries: shareEntries({ el: () => box.current, label: `${word} ${idText(repo.id)}`, copy, paste, noCapture }),
    },
  ];
  const toolbar = !closed && (typeof tools === "function" ? tools(shown, setMode) : tools);
  const gear = <Gear label={`${word} at ${repo.name}`} groups={groups} />;
  // what the tab says after the word: the head, unless told otherwise
  const note = tabbed && rail.wide && detail !== undefined ? detail : tab === undefined ? head : tab;
  const showing = !tabbed || rail.active === k;
  return (
    <>
      {tabbed &&
        rail.el &&
        createPortal(
          <button
            type="button"
            role="tab"
            className={`section-tab${showing ? " on" : ""}`}
            data-key={k}
            aria-selected={showing}
            tabIndex={showing ? 0 : -1}
            style={{ order: place }}
            title={title}
            onClick={() => rail.pick(k)}
            onKeyDown={(e) => {
              const to = railStep(rail.keys, k, e.key);
              if (!to) return;
              e.preventDefault();
              rail.pick(to);
              rail.el?.querySelector<HTMLElement>(`[data-key="${to}"]`)?.focus();
            }}
          >
            <span className="section-tab-word">{word}</span>
            {note !== null && note !== "" && note !== 0 && note !== "0" && note !== "…" && (
              // a column drawn narrow cuts a long note, so its words are its title too
              <span className="section-tab-note" title={typeof note === "string" && note === detail ? note : undefined}>
                {note}
              </span>
            )}
          </button>,
          rail.el,
        )}
      <section
        ref={box}
        className={`${className} surface${mode === "full" ? " section-full" : ""}`}
        aria-label={label}
        data-section={k}
        hidden={!showing}
      >
        {tabbed ? (
          !closed && (
            <div className="section-bar">
              <span className="section-bar-head">{bar !== undefined ? bar : tab !== undefined && head}</span>
              <span className="section-bar-tools">{toolbar}</span>
              {gear}
            </div>
          )
        ) : (
          <div className="section-head">
            <button
              type="button"
              className={`panel-label fold${closed ? "" : " open"}`}
              aria-expanded={!closed}
              disabled={lone || held}
              onClick={() => toggleSection(repo.id, k)}
              title={title}
            >
              {word} <span>{head}</span>
            </button>
            {toolbar}
            {gear}
          </div>
        )}
        <div className="section-main" style={zoomStyle(zoom)}>
          {after}
          {!closed && children}
        </div>
        {!closed && below}
      </section>
    </>
  );
}
