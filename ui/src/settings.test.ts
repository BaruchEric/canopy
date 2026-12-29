import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { DEFAULT_SETTINGS, HARNESS_SHARE, INBOX_TEXT, PALETTES, SCREEN_SETTINGS, harnessShareMaxOf, inboxTextOf, levelOf, loadSettings, saveSettings, shellPlace } from "./settings";

describe("shellPlace", () => {
  test("auto follows the panel", () => {
    expect(shellPlace("auto", { panelOpen: true, solo: false })).toBe("panel");
    expect(shellPlace("auto", { panelOpen: false, solo: false })).toBe("strip");
  });
  test("a named place is taken as it is", () => {
    expect(shellPlace("panel", { panelOpen: false, solo: false })).toBe("panel");
    expect(shellPlace("strip", { panelOpen: true, solo: false })).toBe("strip");
  });
  test("a solo window has no strip", () => {
    expect(shellPlace("strip", { panelOpen: false, solo: true })).toBe("panel");
    expect(shellPlace("auto", { panelOpen: false, solo: true })).toBe("panel");
  });
  test("a tab or a window is one whatever the window", () => {
    expect(shellPlace("tab", { panelOpen: true, solo: true })).toBe("tab");
    expect(shellPlace("window", { panelOpen: false, solo: false })).toBe("window");
  });
});

describe("loadSettings", () => {
  test("an agent opens in a shell until the browser says a chat, and a value from elsewhere is no answer", () => {
    const read = (agentIn: unknown) => {
      globalThis.localStorage = { getItem: () => JSON.stringify({ agentIn }), setItem: () => {} } as unknown as Storage;
      return loadSettings().agentIn;
    };
    expect(DEFAULT_SETTINGS.agentIn).toBe("shell");
    expect([read("chat"), read("shell"), read("window"), read(undefined)]).toEqual(["chat", "shell", "shell", "shell"]);
    // one answer for the browser, not one per screen
    expect(SCREEN_SETTINGS).not.toContain("agentIn");
  });
  test("quick replies are the defaults until the browser saves a list, and an emptied list stays empty (FR-094)", () => {
    const read = (quickReplies: unknown) => {
      globalThis.localStorage = { getItem: () => JSON.stringify({ quickReplies }), setItem: () => {} } as unknown as Storage;
      return loadSettings().quickReplies;
    };
    expect(DEFAULT_SETTINGS.quickReplies).toEqual(["continue", "do recommendations", "do it"]);
    expect(read(undefined)).toEqual(DEFAULT_SETTINGS.quickReplies);
    expect(read(["project status", " ship it ", "project status", 4])).toEqual(["project status", "ship it"]);
    expect(read([])).toEqual([]);
    // one list for the browser, not one per screen
    expect(SCREEN_SETTINGS).not.toContain("quickReplies");
  });
  test("the time a quick replies list was changed survives a reload, and a list from before times were kept counts as changed (FR-095)", () => {
    const read = (saved: Record<string, unknown>) => {
      globalThis.localStorage = { getItem: () => JSON.stringify(saved), setItem: () => {} } as unknown as Storage;
      return loadSettings().quickRepliesAt;
    };
    expect(DEFAULT_SETTINGS.quickRepliesAt).toBe(0);
    expect(read({})).toBe(0);
    expect(read({ quickReplies: ["continue", "do recommendations", "do it"] })).toBe(0);
    expect(read({ quickReplies: ["ship it"] })).toBe(1);
    expect(read({ quickReplies: ["ship it"], quickRepliesAt: 1766990000000 })).toBe(1766990000000);
    expect(read({ quickReplies: ["ship it"], quickRepliesAt: "soon" })).toBe(1);
  });
  test("the changes list's columns and sort survive a reload, repaired", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    store.set(
      "canopy.settings",
      JSON.stringify({
        fileCols: ["time", "file"],
        fileSort: { col: "file", dir: "sideways" },
        fileView: "folders",
      }),
    );
    const s = loadSettings();
    expect(s.fileCols).toEqual(["time", "file", "mark"]);
    expect(s.fileSort).toEqual({ col: "file", dir: "desc" });
    expect(s.fileView).toBe("folders");
    store.set("canopy.settings", "{}");
    expect(loadSettings().fileSort).toEqual({ col: "time", dir: "desc" });
    expect(loadSettings().fileView).toBe("list");
    // a blob saved before the setting existed hides archived repos
    expect(loadSettings().hideArchived).toBe(true);
    store.set("canopy.settings", JSON.stringify({ hideArchived: false }));
    expect(loadSettings().hideArchived).toBe(false);
    // the strip splits unless told to show one tab at a time (FR-031)
    expect(loadSettings().stripSplits).toBe(true);
    store.set("canopy.settings", JSON.stringify({ stripSplits: false }));
    expect(loadSettings().stripSplits).toBe(false);
    store.set("canopy.settings", JSON.stringify({ stripSplits: "no" }));
    expect(loadSettings().stripSplits).toBe(true);
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
  test("zoom, section order and hidden sections survive a reload, repaired", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    store.set(
      "canopy.settings",
      JSON.stringify({
        zoom: { panel: 1.25, feed: 40, nope: 2 },
        frontZoom: { panel: 1, feed: "x" },
        sectionOrder: ["claude", "changes"],
        sectionsHidden: ["peers", "bogus"],
      }),
    );
    const s = loadSettings();
    expect(s.zoom).toEqual({ panel: 1.25, feed: 2 });
    expect(s.frontZoom).toEqual({ panel: 1 });
    expect(s.sectionOrder).toEqual(["claude", "agents", "changes", "landing", "worktrees", "tasks", "health", "search", "files", "history", "peers", "spec", "preview", "map", "launch"]);
    expect(s.sectionsHidden).toEqual(["peers"]);
    store.set("canopy.settings", JSON.stringify({ zoom: "big", sectionOrder: 4 }));
    expect(loadSettings().zoom).toEqual({});
    expect(loadSettings().sectionOrder[0]).toBe("changes");
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
});

describe("the harness share's line", () => {
  test("defaults to 25, keeps 0, clamps and rounds, and repairs junk", () => {
    expect(HARNESS_SHARE).toEqual({ min: 5, max: 90, off: 0 });
    expect(DEFAULT_SETTINGS.harnessShareMax).toBe(25);
    expect(harnessShareMaxOf(undefined)).toBe(25);
    expect(harnessShareMaxOf(0)).toBe(0);
    expect(harnessShareMaxOf(3)).toBe(5);
    expect(harnessShareMaxOf(95)).toBe(90);
    expect(harnessShareMaxOf(40.6)).toBe(41);
    expect(harnessShareMaxOf("30")).toBe(25);
  });

  test("saved and repaired values survive a reload", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => void store.set(key, value),
    };
    try {
      store.set("canopy.settings", JSON.stringify({ harnessShareMax: 40 }));
      expect(loadSettings().harnessShareMax).toBe(40);
      store.set("canopy.settings", JSON.stringify({ harnessShareMax: 200 }));
      expect(loadSettings().harnessShareMax).toBe(90);
    } finally {
      delete (globalThis as { localStorage?: unknown }).localStorage;
    }
  });
});

describe("the inbox's view", () => {
  test("zoom, command text size, wrap and fold survive a reload, repaired", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    store.set("canopy.settings", "{}");
    expect(loadSettings()).toMatchObject({ inboxText: INBOX_TEXT.size, inboxWrap: true, inboxFold: true });
    store.set("canopy.settings", JSON.stringify({ zoom: { inbox: 1.25 }, inboxText: 40, inboxWrap: false, inboxFold: "no" }));
    expect(loadSettings()).toMatchObject({ zoom: { inbox: 1.25 }, inboxText: INBOX_TEXT.max, inboxWrap: false, inboxFold: true });
    saveSettings({ ...loadSettings(), inboxText: 10.6, inboxFold: false });
    expect(loadSettings()).toMatchObject({ inboxText: 11, inboxFold: false });
    expect(inboxTextOf("big")).toBe(INBOX_TEXT.size);
    expect(inboxTextOf(2)).toBe(INBOX_TEXT.min);
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
});

describe("the dock's carousel", () => {
  test("starts off, survives a reload, and a bad value falls back to off", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    store.set("canopy.settings", "{}");
    expect(loadSettings().dockCarousel).toBe(false);
    saveSettings({ ...loadSettings(), dockCarousel: true });
    expect(loadSettings().dockCarousel).toBe(true);
    store.set("canopy.settings", JSON.stringify({ dockCarousel: "yes" }));
    expect(loadSettings().dockCarousel).toBe(false);
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
});

describe("panel sections", () => {
  test("start as tabs, survive a reload, are kept per screen, and a bad value falls back to tabs", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    expect(SCREEN_SETTINGS).toContain("panelSections");
    store.set("canopy.settings", "{}");
    expect(loadSettings().panelSections).toBe("tabs");
    saveSettings({ ...loadSettings(), panelSections: "stack" });
    expect(loadSettings().panelSections).toBe("stack");
    store.set("canopy.settings", JSON.stringify({ panelSections: "piles" }));
    expect(loadSettings().panelSections).toBe("tabs");
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
});

describe("the type scale's one pass over saved zooms", () => {
  const storage = (seed?: string) => {
    const store = new Map<string, string>();
    if (seed) store.set("canopy.settings", seed);
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    return store;
  };
  const ultra = (store: Map<string, string>) =>
    (JSON.parse(store.get("canopy.settings") ?? "{}") as { screens: { ultra: { zoom: unknown } } }).screens.ultra.zoom;

  test("rescales what was saved before it, and only the first time", () => {
    const store = storage(JSON.stringify({ screens: { ultra: { zoom: { board: 1.5 } } } }));
    loadSettings();
    expect(ultra(store)).toEqual({ board: 1.25 });
    loadSettings();
    expect(ultra(store)).toEqual({ board: 1.25 });
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
  test("a new browser has nothing to rescale, then or after its first save", () => {
    const store = storage();
    loadSettings();
    store.set("canopy.settings", JSON.stringify({ screens: { ultra: { zoom: { board: 1.5 } } } }));
    loadSettings();
    expect(ultra(store)).toEqual({ board: 1.5 });
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
  test("a save by a tab on an older build, which knows no mark, cannot bring it back", () => {
    const store = storage(JSON.stringify({ screens: { ultra: { zoom: { board: 1.5 } } } }));
    loadSettings();
    store.set("canopy.settings", JSON.stringify({ screens: { ultra: { zoom: { board: 1.25 } } } }));
    loadSettings();
    expect(ultra(store)).toEqual({ board: 1.25 });
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
});

describe("panel close buttons", () => {
  test("start on, survive a reload, are kept per screen, and a bad value falls back to on", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    expect(SCREEN_SETTINGS).toContain("panelClose");
    store.set("canopy.settings", "{}");
    expect(loadSettings().panelClose).toBe(true);
    saveSettings({ ...loadSettings(), panelClose: false });
    expect(loadSettings().panelClose).toBe(false);
    store.set("canopy.settings", JSON.stringify({ panelClose: "no" }));
    expect(loadSettings().panelClose).toBe(true);
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
});

const CSS = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** the declarations of the stylesheet's block for `selector`, in order */
function block(selector: string): Map<string, string> {
  const at = CSS.indexOf(`${selector} {`);
  expect({ selector, found: at >= 0 }).toEqual({ selector, found: true });
  const body = CSS.slice(at, CSS.indexOf("}", at));
  return new Map([...body.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map(([, k, v]) => [k!, v!]));
}

/** each `[data-palette]` block in the stylesheet, its colors in order */
function paletteBlocks(): Map<string, Map<string, string>> {
  const blocks = new Map<string, Map<string, string>>();
  for (const [, name, body] of CSS.matchAll(/\[data-palette="([\w-]+)"\]\s*\{([^}]*)\}/g)) {
    blocks.set(name!, new Map([...body!.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map(([, k, v]) => [k!, v!])));
  }
  return blocks;
}

/** one side of a `light-dark(#rrggbb, #rrggbb)`, 0 the light one */
const sideOf = (value: string, i: number) => value.match(/#[0-9a-f]{6}/g)![i]!;

/** `color-mix(in srgb, a, b pct)` of two #rrggbb colors, rounded the way a screen shows it */
function mix(a: string, b: string, pct: number): string {
  const [x, y] = [a, b].map((hex) => parseInt(hex.slice(1), 16));
  return `#${[16, 8, 0].map((sh) => Math.round(((x! >> sh) & 255) * (1 - pct / 100) + ((y! >> sh) & 255) * (pct / 100)).toString(16).padStart(2, "0")).join("")}`;
}

/** WCAG's contrast ratio between two #rrggbb colors */
function contrast(a: string, b: string): number {
  const lum = (hex: string) => {
    const n = parseInt(hex.slice(1), 16);
    const [r, g, bl] = [n >> 16, (n >> 8) & 255, n & 255].map((c) => (c / 255 <= 0.03928 ? c / 255 / 12.92 : ((c / 255 + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r! + 0.7152 * g! + 0.0722 * bl!;
  };
  const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x);
  return (hi! + 0.05) / (lo! + 0.05);
}

/** whether every floor clears against the worst of the surfaces text sits
 *  on, `color(k, i)` giving token `k` on side `i` (0 light, 1 dark) */
function floorsClear(name: string, floors: Record<string, number>, color: (k: string, i: number) => string) {
  const surfaces = ["--bark0", "--bark1", "--bark2", "--float"];
  for (const [i, scheme] of ["light", "dark"].entries()) {
    for (const [k, floor] of Object.entries(floors)) {
      const worst = Math.min(...surfaces.map((bg) => contrast(color(k, i), color(bg, i))));
      expect({ name, scheme, k, clears: worst >= floor }).toEqual({ name, scheme, k, clears: true });
    }
  }
}

describe("palettes", () => {
  test("a saved palette survives a reload, an unknown one falls back to forest", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    store.set("canopy.settings", "{}");
    expect(loadSettings().palette).toBe("forest");
    saveSettings({ ...loadSettings(), palette: "nord" });
    expect(loadSettings().palette).toBe("nord");
    store.set("canopy.settings", JSON.stringify({ palette: "plaid" }));
    expect(loadSettings().palette).toBe("forest");
    expect(loadSettings().moreContrast).toBe(false);
    saveSettings({ ...loadSettings(), moreContrast: true });
    expect(loadSettings().moreContrast).toBe(true);
    store.set("canopy.settings", JSON.stringify({ moreContrast: "yes" }));
    expect(loadSettings().moreContrast).toBe(false);
    expect(loadSettings().notify).toBe(false);
    saveSettings({ ...loadSettings(), notify: true });
    expect(loadSettings().notify).toBe(true);
    store.set("canopy.settings", JSON.stringify({ notify: 1 }));
    expect(loadSettings().notify).toBe(false);
    expect(loadSettings().push).toBe(false);
    saveSettings({ ...loadSettings(), push: true });
    expect(loadSettings().push).toBe(true);
    store.set("canopy.settings", JSON.stringify({ push: "on" }));
    expect(loadSettings().push).toBe(false);
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
  test("every palette in the stylesheet sets forest's colors, each a light and a dark one", () => {
    const blocks = paletteBlocks();
    expect([...blocks.keys()]).toEqual([...PALETTES]);
    const forest = [...blocks.get("forest")!.keys()];
    expect(forest).toContain("--pal-bark0");
    for (const [name, tokens] of blocks) {
      expect({ name, tokens: [...tokens.keys()] }).toEqual({ name, tokens: forest });
      for (const [k, v] of tokens) expect({ name, k, v }).toMatchObject({ v: expect.stringMatching(/^light-dark\(#[0-9a-f]{6}, #[0-9a-f]{6}\)$/) });
    }
  });
  test("every palette's text clears its floor on each surface it sits on, light and dark", () => {
    const floors: Record<string, number> = {
      "--ink": 9,
      "--ink-dim": 6,
      "--ink-faint": 4.5,
      "--moss": 4.5,
      "--lichen": 4.5,
      "--rust": 4.5,
      "--sky": 4.5,
      "--term-magenta": 4.5,
      "--term-cyan": 4.5,
    };
    for (const [name, tokens] of paletteBlocks()) {
      floorsClear(name, floors, (k, i) => sideOf(tokens.get(k.replace("--", "--pal-"))!, i));
    }
  });
  test("every token the rules use is a palette color, as it is or with more contrast", () => {
    const colors = [...paletteBlocks().get("forest")!.keys()];
    const tokens = colors.map((k) => k.replace("--pal-", "--"));
    const plain = block(":root,\n[data-palette]");
    expect([...plain.keys()]).toEqual(tokens);
    for (const [i, k] of tokens.entries()) expect(plain.get(k)).toBe(`var(${colors[i]})`);
    const more = block(':root[data-contrast="more"],\n[data-contrast="more"] [data-palette]');
    for (const [i, k] of tokens.entries()) {
      expect({ k, v: more.get(k) }).toMatchObject({ v: expect.stringMatching(new RegExp(`^color-mix\\(in srgb, var\\(${colors[i]}\\), var\\(--to-(paper|ink)\\) \\d+%\\)$`)) });
    }
  });
  test("more contrast raises every palette's floors, light and dark", () => {
    const more = block(':root[data-contrast="more"],\n[data-contrast="more"] [data-palette]');
    const floors: Record<string, number> = {
      "--ink": 14,
      "--ink-dim": 10,
      "--ink-faint": 7,
      "--moss": 7,
      "--lichen": 7,
      "--rust": 7,
      "--sky": 7,
      "--term-magenta": 7,
      "--term-cyan": 7,
      "--hair2": 3,
      "--float-edge": 3,
    };
    for (const [name, colors] of paletteBlocks()) {
      floorsClear(name, floors, (k, i) => {
        const [, color, pole, pct] = more.get(k)!.match(/var\((--[\w-]+)\), var\((--[\w-]+)\) (\d+)%/)!;
        return mix(sideOf(colors.get(color!)!, i), sideOf(more.get(pole!)!, i), Number(pct));
      });
    }
  });
});

describe("the bench's seams", () => {
  test("survive a reload, repaired", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    store.set("canopy.settings", JSON.stringify({ benchRail: 520, benchDock: 0.6, benchSplit: 9 }));
    const s = loadSettings();
    expect(s.benchRail).toBe(520);
    expect(s.benchDock).toBe(0.6);
    expect(s.benchSplit).toBe(0.85);
    store.set("canopy.settings", JSON.stringify({ benchRail: "wide" }));
    const d = loadSettings();
    expect(d.benchRail).toBeNull();
    expect(d.benchDock).toBe(0.4);
    expect(d.benchSplit).toBe(0.45);
  });
});

describe("sizes per screen", () => {
  test("each kind of screen keeps its own, and a new one starts from the last", () => {
    const store = new Map<string, string>();
    const g = globalThis as { localStorage?: unknown; window?: unknown };
    g.localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    const on = (width: number, height: number) => (g.window = { screen: { width, height } });
    try {
      on(1728, 1117);
      saveSettings({ ...DEFAULT_SETTINGS, previewHeight: 500, theme: "dark" });
      on(7680, 2160);
      // never sized here: the last size set anywhere
      expect(loadSettings().previewHeight).toBe(500);
      saveSettings({ ...loadSettings(), previewHeight: 1400 });
      on(1728, 1117);
      expect(loadSettings().previewHeight).toBe(500);
      expect(loadSettings().theme).toBe("dark");
      on(7680, 2160);
      expect(loadSettings().previewHeight).toBe(1400);
      // a gear's choices go the same way, a setting of the whole page does not
      saveSettings({ ...loadSettings(), zoom: { changes: 1.5 }, openIn: "tabs", sectionsHidden: ["peers"], theme: "light" });
      on(390, 844);
      saveSettings({ ...loadSettings(), zoom: { changes: 0.8 }, openIn: "dock" });
      on(7680, 2160);
      expect(loadSettings()).toMatchObject({ zoom: { changes: 1.5 }, openIn: "tabs", sectionsHidden: ["peers"], theme: "light" });
      on(844, 390);
      expect(loadSettings()).toMatchObject({ zoom: { changes: 0.8 }, openIn: "dock", theme: "light" });
    } finally {
      delete g.window;
    }
  });

  test("a pop-out window keeps its own, and leaves the main window's alone", () => {
    const store = new Map<string, string>();
    const g = globalThis as { localStorage?: unknown; window?: unknown };
    g.localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    const at = (search: string) => (g.window = { screen: { width: 1728, height: 1117 }, location: { search } });
    try {
      at("");
      saveSettings({ ...DEFAULT_SETTINGS, zoom: { changes: 1.25 } });
      at("?repo=a&view=section&section=changes");
      // never zoomed in a section window: the main window's zoom
      expect(loadSettings().zoom).toEqual({ changes: 1.25 });
      saveSettings({ ...loadSettings(), zoom: { changes: 2 } });
      at("");
      expect(loadSettings().zoom).toEqual({ changes: 1.25 });
      at("?repo=a&view=section&section=changes");
      expect(loadSettings().zoom).toEqual({ changes: 2 });
    } finally {
      delete g.window;
    }
  });
});

describe("the backends a page remembers", () => {
  test("the cached registry and the hidden names survive a reload, repaired", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    store.set(
      "canopy.settings",
      JSON.stringify({
        backends: [
          { name: "mac", tailnet: "http://mac.test:7850" },
          { name: "mini", public: "https://canopy.example.com" },
          { name: "gpd", tailnet: "not a url" },
          { name: "old", public: "http://not-https.test" },
          { name: "Bad Name", tailnet: "http://x.test" },
          { name: "mac", tailnet: "http://again.test" },
          { name: "bare" },
          "junk",
        ],
        hiddenBackends: ["mini", 3, "mini"],
      }),
    );
    const s = loadSettings();
    expect(s.backends).toEqual([
      { name: "mac", tailnet: "http://mac.test:7850" },
      { name: "mini", public: "https://canopy.example.com" },
    ]);
    expect(s.hiddenBackends).toEqual(["mini"]);
    store.set("canopy.settings", "{}");
    expect(loadSettings().backends).toEqual([]);
    expect(loadSettings().hiddenBackends).toEqual([]);
    delete (globalThis as { localStorage?: unknown }).localStorage;
  });
});

describe("levelOf", () => {
  test("a browser with saved settings from before levels stays on advanced, tour done", () => {
    expect(levelOf({ sort: "recent" })).toEqual({ level: "advanced", onboarded: true });
  });
  test("a saved level and tour flag are kept", () => {
    expect(levelOf({ level: "intermediate", onboarded: false })).toEqual({ level: "intermediate", onboarded: false });
  });
  test("a bad level falls back to advanced, a bad flag to done", () => {
    expect(levelOf({ level: "expert", onboarded: "yes" })).toEqual({ level: "advanced", onboarded: true });
  });
});

describe("a fresh browser", () => {
  test("starts on intermediate with the tour to come", () => {
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: () => null,
      setItem: () => {},
    };
    const s = loadSettings();
    expect(s.level).toBe("intermediate");
    expect(s.onboarded).toBe(false);
  });
});

describe("a fresh browser's second load", () => {
  test("keeps intermediate and the tour to come after the page wrote its layout", () => {
    const store = new Map<string, string>();
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    expect(loadSettings().level).toBe("intermediate");
    store.set("canopy.layout", "{}");
    const again = loadSettings();
    expect(again.level).toBe("intermediate");
    expect(again.onboarded).toBe(false);
  });
});

describe("a browser from before levels that never saved a setting", () => {
  test("keeps the advanced panel when it has a saved layout", () => {
    const store = new Map<string, string>([["canopy.layout", "{}"]]);
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: () => {},
    };
    const s = loadSettings();
    expect(s.level).toBe("advanced");
    expect(s.onboarded).toBe(true);
  });
});
