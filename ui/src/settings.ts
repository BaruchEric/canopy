/** Per-browser preferences. These never touch the server: they describe how
 *  this window shows the grove, not the grove itself. */

import {
  FILE_COLS,
  FILE_VIEWS,
  SORT_DIRS,
  colOrder,
  type FileCol,
  type FileSort,
  type FileView,
} from "./files";
import { TERM_FONT } from "./term";
import { termFontSize } from "./touch";
import { PREVIEW_H, previewHeightOf } from "./preview";
import { BENCH_DOCK, BENCH_SPLIT, benchRailOf, shareOf } from "./front";
import { putScreen, slotsNow, withScreen, withoutOldScale, writesFlat } from "./screens";
import { popSizesOf, popZoomsOf, type PopSizes, type PopZooms } from "./pop";
import { splitsOf, type PaneTree } from "./splitpanes";
import { itemTabsOf, sectionTabsOf, type ItemTab, type SectionTab } from "./sectiontabs";
import { BOARD_GROUPINGS, BOARD_LAYOUTS, type BoardGrouping, type BoardLayout } from "./board";
import {
  SECTION_KEYS,
  ZOOM_STOPS,
  normalizeTermFonts,
  normalizeZooms,
  sectionOrder,
  sectionsHidden,
  type SectionKey,
  type TermFonts,
  type Zooms,
} from "./surface";
import { HARNESS_SHARE_MAX } from "../../src/core/harnessshare";
import { DEFAULT_QUICK_REPLIES, quickAtOf, quickRepliesOf } from "./quickreplies";

export const SORT_MODES = [
  "recent",
  "folder",
  "activity",
  "name",
  "user",
  "favorites",
  "state",
  "open",
] as const;
export type SortMode = (typeof SORT_MODES)[number];

/** Where a click opens a repo: a panel beside the others in the dock, a tab
 *  in one dock panel (`tabs`), a browser tab, or a small browser window. */
export const OPEN_TARGETS = ["dock", "tabs", "tab", "window"] as const;
export type OpenTarget = (typeof OPEN_TARGETS)[number];

/** How the terminal openers (kitty, Terminal, the agent in either) place a
 *  repo: a new OS window, or a tab in the front window. */
export const TERMINAL_MODES = ["window", "tab"] as const;
export type TerminalMode = (typeof TERMINAL_MODES)[number];

/** Where a shell opened from a card lands: the repo's panel, the strip along
 *  the bottom, a browser tab or window of its own, or auto, which is the panel
 *  when the repo has one open and the strip otherwise. */
export const SHELL_TARGETS = ["auto", "panel", "strip", "tab", "window"] as const;
export type ShellTarget = (typeof SHELL_TARGETS)[number];

/** What starting an agent opens (FR-091): a shell with the agent's own
 *  terminal screen in it, or a chat, canopy's page for a run, with no
 *  terminal. A plain shell is a shell either way. */
export const AGENT_VIEWS = ["shell", "chat"] as const;
export type AgentView = (typeof AGENT_VIEWS)[number];

/** The two places a shell can live inside a window; the server keeps it
 *  with the shell, so a shell nobody saved comes back where it was. */
export type { ShellPlace } from "../../src/core/types";
import type { BackendEntry, ShellPlace } from "../../src/core/types";

/** Resolves the setting for one click. A solo window has no strip, so
 *  everything that would go there goes to the panel instead. */
export function shellPlace(
  target: ShellTarget,
  opts: { panelOpen: boolean; solo: boolean },
): ShellPlace | "tab" | "window" {
  if (target === "tab" || target === "window") return target;
  if (opts.solo) return "panel";
  if (target === "auto") return opts.panelOpen ? "panel" : "strip";
  return target;
}

export const THEMES = ["system", "dark", "light"] as const;
export type Theme = (typeof THEMES)[number];

/** the color palettes, each a `[data-palette]` block in styles.css with a
 *  light and a dark side; the theme picks the side, this picks the set */
export const PALETTES = [
  "forest",
  "everforest",
  "gruvbox",
  "nord",
  "solarized",
  "catppuccin",
  "tokyo-night",
  "rose-pine",
  "dracula",
  "vivid",
  "neon",
  "contrast",
] as const;
export type Palette = (typeof PALETTES)[number];

export const DENSITIES = ["cozy", "compact"] as const;
export type Density = (typeof DENSITIES)[number];

/** How a panel lays out its sections: one in view at a time behind a rail of
 *  tabs, or all of them folding in a stack. */
export const PANEL_SECTIONS = ["tabs", "stack"] as const;
export type PanelSections = (typeof PANEL_SECTIONS)[number];

export const FORGE_VIEWS = ["missing", "all"] as const;
/** "missing" keeps only the forge repos with no clone on this machine, which
 *  is the half a folder scan cannot already show. */
export type ForgeView = (typeof FORGE_VIEWS)[number];

export interface Settings {
  /** how the tree and the grid are grouped */
  sort: SortMode;
  /** where a clicked repo opens; `tabs` also lays the dock out as one
   *  tabbed panel instead of a row */
  openIn: OpenTarget;
  /** a window or a tab for kitty and Terminal */
  terminal: TerminalMode;
  /** where a shell in canopy lands */
  shell: ShellTarget;
  /** what starting an agent opens */
  agentIn: AgentView;
  theme: Theme;
  palette: Palette;
  /** pulls the palette's text, lines and surfaces apart, whichever it is */
  moreContrast: boolean;
  density: Density;
  /** which of a forge's repos are worth a card */
  forge: ForgeView;
  /** leaves the repos archived in canopy off the board */
  hideArchived: boolean;
  /** the columns of a panel's changes list, left to right */
  fileCols: FileCol[];
  /** how that list is ordered */
  fileSort: FileSort;
  /** one flat list, or grouped under folder headings */
  fileView: FileView;
  /** the name of the `canopy helper` that is this browser's own machine,
   *  where the desktop openers run; null to adopt one by address, or none */
  helper: string | null;
  /** what this browser calls itself in the devices list; empty for the
   *  guess off the user agent */
  device: string;
  /** the shells' font size in px in place, what a pinch on a shell sets */
  termFont: number;
  /** the size filling a panel or window, in front, or in a window of its
   *  own, where it differs from in place; a spot with none uses that one */
  termFonts: TermFonts;
  /** the preview's height in place, in px */
  previewHeight: number;
  /** each popup's size off its corner grip, by name; one with none keeps
   *  the size the stylesheet gives it */
  popSizes: PopSizes;
  /** each popup's zoom off its gear, by name */
  popZooms: PopZooms;
  /** the bench's rail in px, null for the width the stylesheet picks */
  benchRail: number | null;
  /** the shells' and the log's share of the bench's height */
  benchDock: number;
  /** the log's share of the row beside the shells */
  benchSplit: number;
  /** each kind of surface's zoom, off its gear; a kind with none is at 1 */
  zoom: Zooms;
  /** each kind's zoom while brought to the front, where it differs from
   *  its zoom in place; a kind with none uses that one */
  frontZoom: Zooms;
  /** a panel's sections, top to bottom */
  sectionOrder: SectionKey[];
  /** the sections every panel leaves out */
  sectionsHidden: SectionKey[];
  /** a panel's sections as tabs or as a folding stack */
  panelSections: PanelSections;
  /** the backends the home backend named last time, so the page can say
   *  which ones it knows before the answer comes */
  backends: BackendEntry[];
  /** the backends this browser leaves out; never the home one */
  hiddenBackends: string[];
  /** how much the whole page shows (FR-079): intermediate is the quiet page
   *  (a top bar of chips with something to say, a timeline that folds a
   *  turn's commands, one start box, the guided Claude-first panel),
   *  advanced is everything */
  level: Level;
  /** the guided panel's tour has been seen or skipped */
  onboarded: boolean;
  /** the inbox's raw commands: their text size in px */
  inboxText: number;
  /** a long command wraps; off, it keeps its lines and scrolls sideways */
  inboxWrap: boolean;
  /** a raw command starts folded under its plain-language line */
  inboxFold: boolean;
  /** the dock takes the cards' room and scrolls sideways a panel at a time */
  dockCarousel: boolean;
  /** a docked panel can be closed: off, its ✕, its tab's × and a middle
   *  click on the tab are gone, so nothing closes one by accident */
  panelClose: boolean;
  /** the agents board's layout on this kind of screen; null until picked,
   *  when the screen's own recommendation applies (`recommendBoard`) */
  agentsLayout: BoardLayout | null;
  /** the board grouped by machine or repo, or not at all */
  agentsGrouping: BoardGrouping;
  /** the board's focus moves to an agent the moment it starts waiting */
  agentsFollow: boolean;
  /** the sessions view's split tabs (FR-026), by tab id */
  sessionSplits: PaneTree[];
  /** the repo panels' split shells, by tab id */
  panelSplits: PaneTree[];
  /** the strip along the bottom lays a split tab out in panes (FR-031),
   *  or shows one tab at a time and leaves the splits to the sessions view */
  stripSplits: boolean;
  /** a shell window's split tabs, by tab id */
  windowSplits: PaneTree[];
  /** the cards' sections sitting as tabs in a shell window (FR-030) */
  sectionTabs: SectionTab[];
  /** chats and popups sitting as tabs in a shell window (FR-030) */
  itemTabs: ItemTab[];
  /** system notifications while the tab is hidden, and the "(n)" count of
   *  what waits on you in the tab's title; off unless asked for */
  notify: boolean;
  /** web push from the home backend when no page is open (FR-042): this
   *  browser subscribed itself; off unless asked for */
  push: boolean;
  /** the costs view's harness line threshold, percent; 0 turns it off */
  harnessShareMax: number;
  /** the short messages offered as one-tap chips where a person answers an
   *  agent (FR-094, quickreplies.ts); empty turns the chips off */
  quickReplies: string[];
  /** when a person last changed that list, in ms: what decides between this
   *  browser's list and a backend's copy of it (FR-095). 0 for a list never
   *  changed, which takes whatever a backend keeps. */
  quickRepliesAt: number;
}

/** the inbox command block's text size, px */
export const INBOX_TEXT = { min: 9, max: 18, size: 12 } as const;

/** a saved command text size, whole px in range, else the default */
export const inboxTextOf = (v: unknown): number =>
  typeof v === "number" && Number.isFinite(v) ? Math.min(INBOX_TEXT.max, Math.max(INBOX_TEXT.min, Math.round(v))) : INBOX_TEXT.size;

/** the harness share's warning line, percent: 0 is off, else 5 to 90 */
export const HARNESS_SHARE = { min: 5, max: 90, off: 0 } as const;

/** a saved line: 0 kept, a whole percent clamped to the range, else the default */
export const harnessShareMaxOf = (v: unknown): number =>
  v === HARNESS_SHARE.off
    ? HARNESS_SHARE.off
    : typeof v === "number" && Number.isFinite(v)
      ? Math.min(HARNESS_SHARE.max, Math.max(HARNESS_SHARE.min, Math.round(v)))
      : HARNESS_SHARE_MAX;

export const DEFAULT_SETTINGS: Settings = {
  sort: "recent",
  openIn: "dock",
  terminal: "window",
  shell: "auto",
  agentIn: "shell",
  theme: "system",
  palette: "forest",
  moreContrast: false,
  density: "cozy",
  forge: "missing",
  hideArchived: true,
  fileCols: [...FILE_COLS],
  fileSort: { col: "time", dir: "desc" },
  fileView: "list",
  helper: null,
  device: "",
  termFont: TERM_FONT.size,
  termFonts: {},
  previewHeight: PREVIEW_H.initial,
  popSizes: {},
  popZooms: {},
  benchRail: null,
  benchDock: BENCH_DOCK.initial,
  benchSplit: BENCH_SPLIT.initial,
  zoom: {},
  frontZoom: {},
  sectionOrder: [...SECTION_KEYS],
  sectionsHidden: [],
  panelSections: "tabs",
  backends: [],
  hiddenBackends: [],
  level: "intermediate",
  onboarded: false,
  inboxText: INBOX_TEXT.size,
  inboxWrap: true,
  inboxFold: true,
  dockCarousel: false,
  panelClose: true,
  agentsLayout: null,
  agentsGrouping: "none",
  agentsFollow: false,
  sessionSplits: [],
  panelSplits: [],
  stripSplits: true,
  windowSplits: [],
  sectionTabs: [],
  itemTabs: [],
  notify: false,
  push: false,
  harnessShareMax: HARNESS_SHARE_MAX,
  quickReplies: [...DEFAULT_QUICK_REPLIES],
  quickRepliesAt: 0,
};

const KEY = "canopy.settings";
const SCALED_KEY = "canopy.uiScaled";

export const LEVELS = ["intermediate", "advanced"] as const;
export type Level = (typeof LEVELS)[number];

/** A browser's level and tour flag off what it saved. Saved settings with
 *  no level are from before levels existed: that browser keeps the panel it
 *  had, advanced, and is not shown the tour. */
export function levelOf(saved: Partial<Record<string, unknown>>): { level: Level; onboarded: boolean } {
  const known = typeof saved["level"] === "string";
  return {
    level: pick(LEVELS, saved["level"], "advanced"),
    onboarded: known && typeof saved["onboarded"] === "boolean" ? saved["onboarded"] : true,
  };
}

function pick<T extends string>(
  allowed: readonly T[],
  value: unknown,
  fallback: T,
): T {
  return typeof value === "string" && (allowed as readonly string[]).includes(value)
    ? (value as T)
    : fallback;
}

function fileSort(value: unknown): FileSort {
  const v = (typeof value === "object" && value !== null ? value : {}) as {
    col?: unknown;
    dir?: unknown;
  };
  return {
    col: pick(FILE_COLS, v.col, DEFAULT_SETTINGS.fileSort.col),
    dir: pick(SORT_DIRS, v.dir, DEFAULT_SETTINGS.fileSort.dir),
  };
}

/* The cached registry is held to the same rules as the server's config.
   Keep these in step with normalizeBackends in src/core/backends.ts, which
   the UI cannot import. */

/** a backend's name: a peer name, as the server's config requires */
const isBackendName = (v: unknown): v is string =>
  typeof v === "string" && /^[a-z][a-z0-9-]{0,31}$/.test(v) && v !== "origin";

/** whether `v` is exactly an origin with one of the protocols given */
function isOrigin(v: unknown, protocols: readonly string[]): v is string {
  if (typeof v !== "string") return false;
  try {
    const u = new URL(v);
    return protocols.includes(u.protocol) && u.origin === v;
  } catch {
    return false;
  }
}

/** The cached registry, held to the server's own rules for its config: a
 *  peer name, `public` https, `tailnet` http or https, at least one of
 *  them, names unique with the first kept. */
function backendEntries(v: unknown): BackendEntry[] {
  if (!Array.isArray(v)) return [];
  const out: BackendEntry[] = [];
  for (const raw of v) {
    if (!raw || typeof raw !== "object") continue;
    const r = raw as Record<string, unknown>;
    const name = r["name"];
    if (!isBackendName(name) || out.some((b) => b.name === name)) continue;
    const entry: BackendEntry = { name };
    if (r["public"] !== undefined) {
      if (!isOrigin(r["public"], ["https:"])) continue;
      entry.public = r["public"];
    }
    if (r["tailnet"] !== undefined) {
      if (!isOrigin(r["tailnet"], ["http:", "https:"])) continue;
      entry.tailnet = r["tailnet"];
    }
    if (!entry.public && !entry.tailnet) continue;
    out.push(entry);
  }
  return out;
}

/** backend names, each once */
const backendNamesOf = (v: unknown): string[] =>
  Array.isArray(v) ? v.filter(isBackendName).filter((n, i, all) => all.indexOf(n) === i) : [];

/** the settings kept per kind of screen and window (screens.ts): every
 *  size, and everything any gear saves */
export const SCREEN_SETTINGS = [
  "termFont",
  "termFonts",
  "previewHeight",
  "popSizes",
  "popZooms",
  "benchRail",
  "benchDock",
  "benchSplit",
  "zoom",
  "frontZoom",
  "openIn",
  "level",
  "shell",
  "fileView",
  "fileCols",
  "fileSort",
  "sectionOrder",
  "sectionsHidden",
  "panelSections",
  "inboxText",
  "inboxWrap",
  "inboxFold",
  "dockCarousel",
  "panelClose",
  "agentsLayout",
  "sessionSplits",
  "panelSplits",
  "stripSplits",
  "windowSplits",
  "sectionTabs",
  "itemTabs",
] as const satisfies readonly (keyof Settings)[];

/** what is stored under the key, an empty object for anything else */
function storedSettings(): Record<string, unknown> {
  const raw = localStorage.getItem(KEY);
  const v: unknown = raw ? JSON.parse(raw) : {};
  return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
}

/** Takes the type scale out of the zooms saved before it, once per browser,
 *  a browser with nothing saved included. The mark has a key of its own so a
 *  tab still running an older build cannot drop it on a save. */
function rescaleOnce(): void {
  if (localStorage.getItem(SCALED_KEY)) return;
  localStorage.setItem(SCALED_KEY, "1");
  if (localStorage.getItem(KEY)) localStorage.setItem(KEY, JSON.stringify(withoutOldScale(storedSettings(), ZOOM_STOPS)));
}

export function loadSettings(): Settings {
  try {
    rescaleOnce();
    const raw = localStorage.getItem(KEY);
    if (!raw) {
      // A browser that kept a layout but never changed a setting is one from
      // before levels, not a new one: it keeps the panel it had.
      if (localStorage.getItem("canopy.layout")) return { ...DEFAULT_SETTINGS, ...levelOf({}) };
      // A new one notes its level and its tour now. The page writes a
      // layout as it loads, so the next load would take this browser for
      // one from before levels and drop it on advanced (seen 2026-11-23).
      localStorage.setItem(KEY, JSON.stringify({ level: DEFAULT_SETTINGS.level, onboarded: DEFAULT_SETTINGS.onboarded }));
      return DEFAULT_SETTINGS;
    }
    const saved: Partial<Record<keyof Settings, unknown>> = withScreen(storedSettings(), slotsNow(), SCREEN_SETTINGS);
    // Every field is validated against its list: a value written by an older
    // build or edited by hand must not put the UI in a state it cannot render.
    return {
      sort: pick(SORT_MODES, saved.sort, DEFAULT_SETTINGS.sort),
      openIn: pick(OPEN_TARGETS, saved.openIn, DEFAULT_SETTINGS.openIn),
      terminal: pick(TERMINAL_MODES, saved.terminal, DEFAULT_SETTINGS.terminal),
      shell: pick(SHELL_TARGETS, saved.shell, DEFAULT_SETTINGS.shell),
      agentIn: pick(AGENT_VIEWS, saved.agentIn, DEFAULT_SETTINGS.agentIn),
      theme: pick(THEMES, saved.theme, DEFAULT_SETTINGS.theme),
      palette: pick(PALETTES, saved.palette, DEFAULT_SETTINGS.palette),
      moreContrast: typeof saved.moreContrast === "boolean" ? saved.moreContrast : DEFAULT_SETTINGS.moreContrast,
      density: pick(DENSITIES, saved.density, DEFAULT_SETTINGS.density),
      forge: pick(FORGE_VIEWS, saved.forge, DEFAULT_SETTINGS.forge),
      hideArchived: typeof saved.hideArchived === "boolean" ? saved.hideArchived : DEFAULT_SETTINGS.hideArchived,
      fileCols: colOrder(saved.fileCols),
      fileSort: fileSort(saved.fileSort),
      fileView: pick(FILE_VIEWS, saved.fileView, DEFAULT_SETTINGS.fileView),
      helper: typeof saved.helper === "string" && /^[\w.-]{1,64}$/.test(saved.helper) ? saved.helper : null,
      device: typeof saved.device === "string" ? saved.device.slice(0, 40) : "",
      termFont: termFontSize(saved.termFont, DEFAULT_SETTINGS.termFont),
      termFonts: normalizeTermFonts(saved.termFonts),
      previewHeight: previewHeightOf(saved.previewHeight),
      popSizes: popSizesOf(saved.popSizes),
      popZooms: popZoomsOf(saved.popZooms),
      benchRail: benchRailOf(saved.benchRail),
      benchDock: shareOf(saved.benchDock, BENCH_DOCK),
      benchSplit: shareOf(saved.benchSplit, BENCH_SPLIT),
      zoom: normalizeZooms(saved.zoom),
      frontZoom: normalizeZooms(saved.frontZoom, true),
      sectionOrder: sectionOrder(saved.sectionOrder),
      sectionsHidden: sectionsHidden(saved.sectionsHidden),
      panelSections: pick(PANEL_SECTIONS, saved.panelSections, DEFAULT_SETTINGS.panelSections),
      backends: backendEntries(saved.backends),
      hiddenBackends: backendNamesOf(saved.hiddenBackends),
      inboxText: inboxTextOf(saved.inboxText),
      inboxWrap: typeof saved.inboxWrap === "boolean" ? saved.inboxWrap : DEFAULT_SETTINGS.inboxWrap,
      inboxFold: typeof saved.inboxFold === "boolean" ? saved.inboxFold : DEFAULT_SETTINGS.inboxFold,
      dockCarousel: typeof saved.dockCarousel === "boolean" ? saved.dockCarousel : DEFAULT_SETTINGS.dockCarousel,
      panelClose: typeof saved.panelClose === "boolean" ? saved.panelClose : DEFAULT_SETTINGS.panelClose,
      agentsLayout: BOARD_LAYOUTS.find((l) => l === saved.agentsLayout) ?? null,
      agentsGrouping: pick(BOARD_GROUPINGS, saved.agentsGrouping, DEFAULT_SETTINGS.agentsGrouping),
      agentsFollow: typeof saved.agentsFollow === "boolean" ? saved.agentsFollow : DEFAULT_SETTINGS.agentsFollow,
      sessionSplits: splitsOf(saved.sessionSplits),
      panelSplits: splitsOf(saved.panelSplits),
      stripSplits: typeof saved.stripSplits === "boolean" ? saved.stripSplits : DEFAULT_SETTINGS.stripSplits,
      windowSplits: splitsOf(saved.windowSplits),
      sectionTabs: sectionTabsOf(saved.sectionTabs),
      itemTabs: itemTabsOf(saved.itemTabs),
      notify: typeof saved.notify === "boolean" ? saved.notify : DEFAULT_SETTINGS.notify,
      push: typeof saved.push === "boolean" ? saved.push : DEFAULT_SETTINGS.push,
      harnessShareMax: harnessShareMaxOf(saved.harnessShareMax),
      quickReplies: quickRepliesOf(saved.quickReplies),
      quickRepliesAt: quickAtOf(saved.quickRepliesAt, saved.quickReplies),
      ...levelOf(saved),
    };
  } catch {
    return DEFAULT_SETTINGS;
  }
}

export function saveSettings(s: Settings): void {
  try {
    // the other slots' sizes stay; this window's are written into its own,
    // and a pop-out leaves the flat ones as the main window set them
    const stored = storedSettings();
    const flat = writesFlat();
    const base: Record<string, unknown> = stored.screens === undefined ? {} : { screens: stored.screens };
    if (!flat) for (const k of SCREEN_SETTINGS) if (k in stored) base[k] = stored[k];
    localStorage.setItem(KEY, JSON.stringify(putScreen(base, { ...s }, slotsNow()[0] ?? null, SCREEN_SETTINGS, flat)));
  } catch {
    // storage can be disabled outright; the choice just won't survive a reload
  }
}
