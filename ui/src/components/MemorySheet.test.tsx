/**
 * A standing manager's memory sheet (FR-089) as static markup shows it: the
 * first render before the read lands, the box with its count, versions and
 * proposed lines, a text over the limit, and unsaved words holding what
 * would make a version.
 */
import { afterEach, describe, expect, test } from "bun:test";
import type { ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ManagerMemory, StandingManager } from "../../../src/core/standing";
import { registry, setRegistry } from "../registry";
import { useStore } from "../store";
import { MemorySheet, SAVE_FIRST } from "./MemorySheet";

const pristine = useStore.getState();
const pristineRegistry = registry();

function renderCurrent(node: ReactNode): string {
  const initial = useStore.getInitialState();
  const before = { ...initial };
  Object.assign(initial, useStore.getState());
  try {
    return renderToStaticMarkup(node);
  } finally {
    Object.assign(initial, before);
  }
}

afterEach(() => {
  setRegistry(pristineRegistry.home, [...pristineRegistry.names]);
  useStore.setState({ home: pristine.home, backendOrder: pristine.backendOrder, managers: pristine.managers });
});

const ID = "mini|m-k3f9a2bq";

function seed(proposed: StandingManager["proposed"] = []): void {
  setRegistry("mac", ["mac", "mini"]);
  const m: StandingManager = {
    id: ID,
    name: "canopy",
    repos: ["mini|dev-tools/canopy"],
    createdAt: 1,
    updatedAt: 1,
    memory: { chars: 32, lines: 1, version: 3, updatedAt: 1 },
    proposed,
    goals: [],
  };
  useStore.setState({ home: "mac", backendOrder: ["mac", "mini"], managers: { mini: [m] } });
}

const at = new Date(2026, 11, 8, 14, 5).getTime();

const memory = (over: Partial<ManagerMemory> = {}): ManagerMemory => ({
  id: ID,
  text: "- Eric wants PRs under 400 lines\n",
  version: 3,
  versions: [
    { n: 3, at, by: "manager", chars: 32, first: "- Eric wants PRs under 400 lines" },
    { n: 2, at, by: "eric", chars: 0, first: "", from: 1 },
    { n: 1, at, by: "eric", chars: 10, first: "first text" },
  ],
  path: "/home/eric/.config/canopy/managers/m-k3f9a2bq/memory.md",
  ...over,
});

/** every small button in the markup, in order, a star on the strong one and a dash on a disabled one */
const buttons = (html: string): string[] =>
  [...html.matchAll(/<button[^>]*class="mini( strong)?[^"]*"([^>]*)>([^<]*)<\/button>/g)].map((m) => `${m[1] ? "*" : ""}${/ disabled=""/.test(m[2] ?? "") ? "-" : ""}${(m[3] ?? "").trim()}`);

describe("the memory sheet", () => {
  test("before the read lands: the manager's name and where it is, and a line that it is reading", () => {
    seed();
    const html = renderCurrent(<MemorySheet id={ID} />);
    expect(html).toContain("standing manager · memory · on mini");
    expect(html).toContain('<h2 class="sheet-title">canopy</h2>');
    expect(html).toContain("Reading the memory…");
    expect(html).not.toContain("<textarea");
  });

  test("the text in its box, its count, undo, the versions newest first, the proposed lines and the path", () => {
    seed([{ id: "p4", text: "tailchan leads", at, run: "mini|k" }]);
    const html = renderCurrent(<MemorySheet id={ID} seed={{ memory: memory() }} />);
    expect(html).toContain('class="plan-note mgr-st-text"');
    expect(html).toContain("- Eric wants PRs under 400 lines\n</textarea>");
    expect(html).toContain("33 of 16000 characters · version 3");
    // nothing to save yet; restore is off on the version that stands
    expect(buttons(html)).toEqual(["✕", "undo", "*-save", "*keep", "drop", "look", "-restore", "look", "restore", "look", "restore", "close"]);
    expect(html).toContain("tailchan leads");
    expect(html).toContain("eric, from version 1");
    expect(html).toContain("2026-12-08 14:05");
    expect(html).toContain("(empty)");
    expect([...html.matchAll(/<span class="mgr-st-n">(\d+)<\/span>/g)].map((m) => m[1])).toEqual(["3", "2", "1"]);
    expect(html).toContain('<span class="mgr-st-path" title="The file on the backend; you may edit it by hand too">/home/eric/.config/canopy/managers/m-k3f9a2bq/memory.md</span>');
  });

  test("one version or none: undo has nothing to go back to", () => {
    seed();
    const html = renderCurrent(<MemorySheet id={ID} seed={{ memory: memory({ text: "", version: 0, versions: [] }) }} />);
    expect(buttons(html)[1]).toBe("-undo");
    expect(html).toContain("0 of 16000 characters</p>");
  });

  test("a text over the limit says by how much and holds save; unsaved words hold keep, drop, undo and restore", () => {
    seed([{ id: "p4", text: "tailchan leads", at, run: "mini|k" }]);
    const long = "x".repeat(16_002);
    const html = renderCurrent(<MemorySheet id={ID} seed={{ memory: memory(), text: long }} />);
    expect(html).toContain('class="mgr-st-count over"');
    expect(html).toContain("16002 of 16000 characters · version 3 · not saved");
    expect(html).toContain("the memory holds 16000 characters at most, and this is 2 characters over");
    expect(html).toContain(SAVE_FIRST);
    expect(buttons(html)).toEqual(["✕", "-undo", "discard changes", "*-save", "*-keep", "-drop", "look", "-restore", "look", "-restore", "look", "-restore", "close"]);
    // words under the limit save
    const short = renderCurrent(<MemorySheet id={ID} seed={{ memory: memory(), text: "- one line" }} />);
    expect(buttons(short)).toContain("*save");
  });
});
