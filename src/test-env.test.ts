import { expect, test } from "bun:test";
// the names a canopy shell sets for what runs in it
const INHERITED_ENV = ["CANOPY_TERM", "CANOPY_API", "CANOPY_REPO", "CANOPY_BACKEND", "CANOPY_RUN", "CANOPY_TOKEN", "TAILCHAN_AS"];

// Run from a canopy shell, the suite starts with the backend's env and the
// shell's own names (test-env.ts). None of them may reach a test server.
test("the preload clears the backend's and the shell's settings", () => {
  for (const k of ["CANOPY_CALLERS", "CANOPY_LOOPBACK_AUTH", "CANOPY_ORIGINS", "CANOPY_PREVIEW_PUBLIC", "CANOPY_PUBLIC_ORIGIN", ...INHERITED_ENV]) {
    expect(process.env[k], k).toBeUndefined();
  }
});
