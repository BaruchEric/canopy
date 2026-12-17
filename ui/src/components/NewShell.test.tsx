import { afterEach, describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { withDefaultProfile } from "../../../src/core/route";
import { DEFAULT_AGENT, type AgentSettings } from "../../../src/core/types";
import { backendOf } from "../registry";
import { useStore } from "../store";
import { NewShellButton } from "./NewShell";

const initial = useStore.getInitialState();
const before = { ...initial };
afterEach(() => void Object.assign(initial, before));

/** the shells row's buttons on a backend with these profiles */
function row(profiles: Record<string, AgentSettings>): string {
  // a server render reads the store's initial state
  Object.assign(initial, { agents: { [backendOf("app")]: { profiles: withDefaultProfile(profiles), roles: {}, repos: {} } } });
  return renderToStaticMarkup(<NewShellButton repoId="app" />);
}

describe("the offline agent's button (FR-090)", () => {
  test("shows beside the + for a profile named offline, and names its harness", () => {
    const html = row({ offline: { ...DEFAULT_AGENT, provider: "local", yolo: false } });
    expect(html).toContain(">claude offline</button>");
    expect(html).toContain("local");
  });

  test("a backend with no such profile has the + alone", () => {
    const html = row({ deep: { ...DEFAULT_AGENT, effort: "high" } });
    expect(html).toContain('aria-label="New shell"');
    expect(html).not.toContain("offline");
  });
});
