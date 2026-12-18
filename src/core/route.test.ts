import { describe, expect, test } from "bun:test";
import {
  effectiveAgents,
  isEmptyRepoAgent,
  isProfileName,
  launchPick,
  normalizePick,
  normalizeProfiles,
  normalizeRepoAgent,
  normalizeRoles,
  normalizeRoutes,
  pickRefusal,
  repoAgentRefusal,
  resolveAgent,
  resolveClaude,
  ROLE_HARNESSES,
  withDefaultProfile,
} from "./route";
import { AGENT_ROLES, DEFAULT_AGENT, type AgentRole, type AgentRoutes, type AgentSettings, type Harness } from "./types";

/** Runs `fn` with a role narrowed to claude, the way a harness added later
 *  would be missing from some role's list, and puts the table back. */
function narrowed(role: AgentRole, fn: () => void): void {
  const was: readonly Harness[] = ROLE_HARNESSES[role];
  ROLE_HARNESSES[role] = ["claude"];
  try {
    fn();
  } finally {
    ROLE_HARNESSES[role] = was;
  }
}

const claude = (over: Partial<AgentSettings> = {}): AgentSettings => ({ ...DEFAULT_AGENT, ...over });
const codex = (over: Partial<AgentSettings> = {}): AgentSettings => ({ ...DEFAULT_AGENT, harness: "codex", ...over });

const P = "/srv/dev/app";

const deep = claude({ model: "opus", effort: "max" });
const review = codex({ model: "gpt-5.5", effort: "high", yolo: false });
const quick = claude({ model: "haiku" });

/** a routing with every layer present for P's shell */
const full = (): AgentRoutes => ({
  profiles: withDefaultProfile({ deep, review, quick }),
  roles: { shell: { profile: "quick" }, chat: { profile: "deep" } },
  repos: { [P]: { all: { profile: "deep" }, roles: { shell: { profile: "review" } } } },
});

describe("resolving a role", () => {
  test("each layer wins when the ones above it are absent", () => {
    const r = full();
    expect(resolveAgent(r, P, "shell", { profile: "quick" })).toEqual({ settings: quick, from: "explicit", profile: "quick" });
    expect(resolveAgent(r, P, "shell")).toEqual({ settings: review, from: "repo-role", profile: "review" });
    delete r.repos[P]!.roles;
    expect(resolveAgent(r, P, "shell")).toEqual({ settings: deep, from: "repo", profile: "deep" });
    delete r.repos[P];
    expect(resolveAgent(r, P, "shell")).toEqual({ settings: quick, from: "role", profile: "quick" });
    delete r.roles.shell;
    expect(resolveAgent(r, P, "shell")).toEqual({ settings: DEFAULT_AGENT, from: "default", profile: "default" });
    expect(resolveAgent({ profiles: {}, roles: {}, repos: {} }, P, "shell")).toEqual({ settings: DEFAULT_AGENT, from: "builtin" });
  });

  test("the repo beats the role, and settings of its own need no profile", () => {
    const r: AgentRoutes = {
      profiles: withDefaultProfile({}),
      roles: { job: { profile: "default" } },
      repos: { [P]: { all: claude({ extra: "--verbose" }) } },
    };
    expect(resolveAgent(r, P, "job")).toEqual({ settings: claude({ extra: "--verbose" }), from: "repo" });
    expect(resolveAgent(r, "/elsewhere", "job")).toEqual({ settings: DEFAULT_AGENT, from: "role", profile: "default" });
  });

  test("a pick naming a missing profile falls through, and says so", () => {
    const r = full();
    r.repos[P] = { roles: { shell: { profile: "gone" } } };
    const got = resolveAgent(r, P, "shell");
    expect(got.settings).toEqual(quick);
    expect(got.from).toBe("role");
    expect(got.skipped).toEqual([{ from: "repo-role", profile: "gone", why: "no profile named gone" }]);
    expect(resolveAgent(r, P, "shell", { profile: "nope" }).skipped?.[0]).toMatchObject({ from: "explicit", profile: "nope" });
  });

  test("the commit message takes a model and effort only from a pick made for it; any other layer lends its harness alone", () => {
    const r: AgentRoutes = { profiles: withDefaultProfile({ deep, review, quick }), roles: {}, repos: { [P]: { all: { profile: "deep" } } } };
    // the repo's whole pick is opus at max effort, chosen for real work
    expect(resolveAgent(r, P, "suggest")).toEqual({ settings: claude(), from: "repo", profile: "deep" });
    expect(resolveAgent(r, P, "shell").settings).toEqual(deep);
    r.repos[P] = { all: review };
    expect(resolveAgent(r, P, "suggest").settings).toEqual(codex());
    // the default profile is not made for it either
    const d: AgentRoutes = { profiles: { default: deep }, roles: {}, repos: {} };
    expect(resolveAgent(d, P, "suggest")).toEqual({ settings: claude(), from: "default", profile: "default" });
    // a pick for suggest itself, on the repo or the role, or at launch, is taken whole
    r.repos[P] = { all: review, roles: { suggest: { profile: "quick" } } };
    expect(resolveAgent(r, P, "suggest")).toEqual({ settings: quick, from: "repo-role", profile: "quick" });
    expect(resolveAgent({ ...r, repos: {}, roles: { suggest: deep } }, P, "suggest")).toEqual({ settings: deep, from: "role" });
    expect(resolveAgent(r, P, "suggest", { profile: "deep" }).settings).toEqual(deep);
  });

  test("a name an object has by inheritance is no profile: it falls through rather than crash", () => {
    const r = full();
    // a pick that got past normalizing (typed by hand into a routing)
    r.repos[P] = { roles: { shell: { profile: "constructor" } } };
    const got = resolveAgent(r, P, "shell", { profile: "tostring" });
    expect(got.settings).toEqual(quick);
    expect(got.skipped).toEqual([
      { from: "explicit", profile: "tostring", why: "no profile named tostring" },
      { from: "repo-role", profile: "constructor", why: "no profile named constructor" },
    ]);
    for (const role of AGENT_ROLES) expect(resolveAgent(r, P, role).settings.harness).toBeDefined();
    // a routing without a default of its own never reads one off the prototype
    expect(resolveAgent({ profiles: {}, roles: { shell: { profile: "constructor" } }, repos: {} }, P, "shell").from).toBe("builtin");
    // and the names themselves are refused wherever one is read
    for (const name of ["constructor", "__proto__"]) {
      expect(isProfileName(name)).toBe(false);
      expect(normalizePick({ profile: name })).toBeNull();
      expect(launchPick(name, null)).toBeUndefined();
    }
    expect(normalizeProfiles(JSON.parse('{"constructor": {"model": "opus"}, "__proto__": {"model": "opus"}, "ok": {}}'))).toEqual({ ok: DEFAULT_AGENT });
  });

  test("every role but the coordinator's may be codex", () => {
    for (const role of AGENT_ROLES) expect(ROLE_HARNESSES[role]).toEqual(role === "coordinate" ? ["claude"] : role === "suggest" ? ["claude", "codex"] : ["claude", "codex", "antigravity"]);
    const r = full();
    r.repos[P] = { all: { profile: "review" } };
    expect(resolveAgent(r, P, "shell")).toMatchObject({ settings: review, from: "repo" });
    expect(resolveAgent(r, P, "chat")).toMatchObject({ settings: review, from: "repo", profile: "review" });
    const flow = resolveAgent({ profiles: { default: codex() }, roles: {}, repos: {} }, P, "flow");
    expect(flow).toMatchObject({ settings: codex(), from: "default" });
  });

  test("a role that cannot run a harness passes a pick of it over", () => {
    narrowed("chat", () => {
      const r = full();
      r.repos[P] = { all: { profile: "review" } };
      const chat = resolveAgent(r, P, "chat");
      expect(chat).toMatchObject({ settings: deep, from: "role", profile: "deep" });
      expect(chat.skipped?.[0]).toMatchObject({ from: "repo", profile: "review" });
      expect(chat.skipped?.[0]?.why).toContain("codex does not run chats yet");
      // a codex default profile leaves it on the builtin
      const alone = resolveAgent({ profiles: { default: codex() }, roles: {}, repos: {} }, P, "chat");
      expect(alone.settings).toEqual(DEFAULT_AGENT);
      expect(alone.from).toBe("builtin");
    });
  });

  test("every role at once, for the effective table", () => {
    const t = effectiveAgents(full(), P);
    expect(t.shell.from).toBe("repo-role");
    expect(t.chat).toMatchObject({ from: "repo", profile: "deep" });
    expect(t.job).toMatchObject({ from: "repo", profile: "deep" });
    expect(t.suggest).toMatchObject({ from: "repo", profile: "deep" });
  });
});

describe("a harness picked at launch", () => {
  test("the route's own settings when they are that harness's", () => {
    expect(resolveAgent(full(), P, "shell", { harness: "codex" })).toMatchObject({ settings: review, from: "explicit", profile: "review" });
  });

  test("a lower layer of that harness beats a profile hunt, so a repo's own settings win", () => {
    const own = codex({ model: "gpt-6-sol" });
    const r: AgentRoutes = { profiles: withDefaultProfile({ review }), roles: {}, repos: { [P]: { all: own } } };
    expect(resolveAgent(r, P, "shell", { harness: "codex" })).toEqual({ settings: own, from: "explicit" });
  });

  test("else the first profile of it, default first, then by name", () => {
    const r: AgentRoutes = { profiles: withDefaultProfile({ zeta: codex({ model: "z" }), alpha: codex({ model: "a" }) }), roles: {}, repos: {} };
    expect(resolveAgent(r, P, "shell", { harness: "codex" })).toMatchObject({ profile: "alpha" });
    r.profiles["default"] = codex({ model: "d" });
    expect(resolveAgent(r, P, "shell", { harness: "codex" })).toMatchObject({ profile: "default" });
  });

  test("the profile hunt passes over offline and any profile with a provider", () => {
    // the Mac's profiles on 2026-12-18: a default on another harness, so
    // "Claude shell" hunts the profiles, and `offline` sorts first
    const ranger = claude();
    const r: AgentRoutes = {
      profiles: { default: { ...DEFAULT_AGENT, harness: "antigravity" }, offline: claude({ provider: "local", yolo: false }), ranger },
      roles: {},
      repos: {},
    };
    expect(resolveAgent(r, P, "shell", { harness: "claude" })).toEqual({ settings: ranger, from: "explicit", profile: "ranger" });
    // a provider under any other name answers from another model too
    r.profiles["alpha"] = claude({ provider: "team_1" });
    expect(resolveAgent(r, P, "shell", { harness: "claude" })).toMatchObject({ profile: "ranger" });
    // and `offline` is passed over by its name alone
    r.profiles["offline"] = codex({ extra: "--oss" });
    expect(resolveAgent(r, P, "shell", { harness: "codex" })).toEqual({ settings: codex(), from: "explicit" });
    // a route that names it is still taken: the user sent the role there
    r.roles.shell = { profile: "offline" };
    expect(resolveAgent(r, P, "shell", { harness: "codex" })).toMatchObject({ profile: "offline" });
    // and so is the profile picked by name
    expect(resolveAgent(r, P, "shell", { profile: "offline" })).toMatchObject({ from: "explicit", profile: "offline" });
  });

  test("else the harness's own defaults", () => {
    expect(resolveAgent(normalizeRoutes({}), P, "shell", { harness: "codex" })).toEqual({ settings: codex(), from: "explicit" });
    expect(resolveAgent(normalizeRoutes({}), P, "shell", { harness: "claude" })).toEqual({ settings: DEFAULT_AGENT, from: "explicit", profile: "default" });
  });

  test("a chat, a job or a step picked as codex runs on codex", () => {
    for (const role of ["chat", "job", "flow", "suggest"] as const) {
      expect(resolveAgent(normalizeRoutes({}), P, role, { harness: "codex" })).toEqual({ settings: codex(), from: "explicit" });
    }
    expect(resolveAgent(full(), P, "flow", { profile: "review" })).toEqual({ settings: review, from: "explicit", profile: "review" });
  });

  test("a harness the role cannot run is ignored with a note", () => {
    narrowed("chat", () => {
      const got = resolveAgent(normalizeRoutes({}), P, "chat", { harness: "codex" });
      expect(got.settings.harness).toBe("claude");
      expect(got.skipped?.[0]?.from).toBe("explicit");
    });
  });

  test("off a query string: a profile wins over a harness, junk is nothing", () => {
    expect(launchPick("deep", "codex")).toEqual({ profile: "deep" });
    expect(launchPick(null, "codex")).toEqual({ harness: "codex" });
    expect(launchPick("../x", "gemini")).toBeUndefined();
    expect(launchPick(null, null)).toBeUndefined();
  });
});

describe("what is stored", () => {
  test("an entry from before roles reads as the repo's whole pick", () => {
    expect(normalizeRepoAgent({ model: "opus", effort: "high", yolo: true, extra: "" })).toEqual({
      all: claude({ model: "opus", effort: "high" }),
    });
    expect(normalizeRepoAgent({})).toEqual({});
    expect(normalizeRepoAgent(null)).toEqual({});
  });

  test("the new shape keeps valid picks and drops the rest", () => {
    expect(
      normalizeRepoAgent({
        all: { profile: "deep" },
        roles: { shell: { harness: "codex", model: "gpt-5.5" }, chat: { profile: "Bad Name" }, nope: { profile: "x" } },
      }),
    ).toEqual({ all: { profile: "deep" }, roles: { shell: codex({ model: "gpt-5.5" }) } });
    expect(normalizeRoles({ job: 3, flow: { profile: "x" } })).toEqual({ flow: { profile: "x" } });
    expect(normalizePick({ profile: "ok" })).toEqual({ profile: "ok" });
    expect(normalizePick({ profile: "-no" })).toBeNull();
    expect(normalizePick("deep")).toBeNull();
    expect(normalizeRepoAgent({ collisionSay: false })).toEqual({ collisionSay: false });
    expect(normalizeRepoAgent({ collisionSay: true })).toEqual({});
    expect(normalizeRepoAgent({ all: { profile: "fast" }, collisionSay: false })).toEqual({ all: { profile: "fast" }, collisionSay: false });
    expect(isEmptyRepoAgent({ collisionSay: false })).toBe(false);
  });

  test("collisionSay peels off without erasing a legacy repo pick", () => {
    const pick = codex({ model: "gpt-5.5" });
    expect(normalizeRepoAgent({ harness: "codex", model: "gpt-5.5", collisionSay: false })).toEqual({ all: pick, collisionSay: false });
    expect(normalizeRepoAgent({ harness: "codex", model: "gpt-5.5", collisionSay: true })).toEqual({ all: pick });
    expect(normalizeRepoAgent({ all: { harness: "codex", model: "gpt-5.5" }, collisionSay: false })).toEqual({ all: pick, collisionSay: false });
    expect(normalizeRepoAgent({ all: { harness: "codex", model: "gpt-5.5" }, collisionSay: true })).toEqual({ all: pick });
  });

  test("profiles: bad names out, and default only when it differs from the builtin", () => {
    expect(normalizeProfiles({ default: DEFAULT_AGENT, "Deep!": deep, deep, review: { harness: "codex", model: "opus" } })).toEqual({
      deep,
      review: codex(),
    });
    expect(normalizeProfiles({ default: quick })).toEqual({ default: quick });
    expect(isProfileName("a-b_1")).toBe(true);
    expect(isProfileName("A")).toBe(false);
  });

  test("an older backend's plain map reads as whole-repo picks, with a default profile", () => {
    expect(normalizeRoutes({ [P]: { model: "opus", effort: "default", yolo: false, extra: "" } })).toEqual({
      profiles: { default: DEFAULT_AGENT },
      roles: {},
      repos: { [P]: { all: claude({ model: "opus", yolo: false }) } },
    });
    const now = normalizeRoutes({ profiles: { deep }, roles: { chat: { profile: "deep" } }, repos: {} });
    expect(Object.keys(now.profiles)).toEqual(["default", "deep"]);
    expect(now.roles).toEqual({ chat: { profile: "deep" } });
  });

  test("codex settings of their own are taken for every role but the coordinator's", () => {
    for (const role of AGENT_ROLES) expect(pickRefusal(role, codex()) === null).toBe(role !== "coordinate");
    expect(repoAgentRefusal({ all: codex(), roles: { shell: codex(), chat: codex(), job: codex(), flow: codex(), suggest: codex() } })).toBeNull();
  });

  test("settings of their own are refused for a role that cannot run them; a profile pick is let through", () => {
    narrowed("flow", () => {
      expect(pickRefusal("flow", codex())).toContain("codex does not run workflow steps yet");
      expect(pickRefusal("shell", codex())).toBeNull();
      expect(pickRefusal("flow", { profile: "review" })).toBeNull();
      expect(repoAgentRefusal({ roles: { flow: codex() } })).toContain("workflow steps");
    });
  });
});

describe("the coordinate role", () => {
  const none = (): AgentRoutes => normalizeRoutes({});

  test("runs at effort low when nothing sets an effort", () => {
    expect(resolveAgent(none(), P, "coordinate")).toEqual({ settings: claude({ effort: "low" }), from: "default", profile: "default" });
    expect(resolveAgent({ profiles: {}, roles: {}, repos: {} }, P, "coordinate")).toEqual({ settings: claude({ effort: "low" }), from: "builtin" });
    // a pick that names a model but leaves the effort alone still runs low
    const r: AgentRoutes = { ...none(), roles: { coordinate: claude({ model: "sonnet" }) } };
    expect(resolveAgent(r, P, "coordinate").settings).toEqual(claude({ model: "sonnet", effort: "low" }));
  });

  test("honours an effort a role pick, a repo or a profile sets", () => {
    expect(resolveAgent({ ...none(), roles: { coordinate: claude({ effort: "high" }) } }, P, "coordinate")).toEqual({ settings: claude({ effort: "high" }), from: "role" });
    expect(resolveAgent(full(), P, "coordinate")).toEqual({ settings: deep, from: "repo", profile: "deep" });
    const medium: AgentRoutes = { ...none(), profiles: withDefaultProfile({ default: claude({ effort: "medium" }) }) };
    expect(resolveAgent(medium, P, "coordinate").settings.effort).toBe("medium");
  });

  test("runs on Claude Code alone: a codex pick falls through with a note", () => {
    const r: AgentRoutes = { ...none(), roles: { coordinate: codex() } };
    const got = resolveAgent(r, P, "coordinate");
    expect(got.settings).toEqual(claude({ effort: "low" }));
    expect(got.skipped?.[0]).toMatchObject({ from: "role" });
    expect(pickRefusal("coordinate", codex())).toContain("coordinators");
  });

  // the UI selects these settings straight from the store, and a fresh
  // object on every read loops React's render (error #185)
  test("hands back the same settings object for the same routing", () => {
    const r = none();
    expect(resolveAgent(r, P, "coordinate").settings).toBe(resolveAgent(r, P, "coordinate").settings);
    const builtin: AgentRoutes = { profiles: {}, roles: {}, repos: {} };
    expect(resolveAgent(builtin, P, "coordinate").settings).toBe(resolveAgent(builtin, P, "coordinate").settings);
    expect(resolveAgent(full(), P, "suggest").settings).toBe(resolveAgent(full(), P, "suggest").settings);
  });
});

test("Antigravity profiles route normal work and fall through for unsupported roles", () => {
  const google = { ...DEFAULT_AGENT, harness: "antigravity", model: "gemini-pro" } satisfies AgentSettings;
  const routes: AgentRoutes = { profiles: { google }, roles: {}, repos: { [P]: { all: { profile: "google" } } } };
  for (const role of ["shell", "chat", "job", "flow"] as const) {
    expect(resolveAgent(routes, P, role).settings).toEqual(google);
  }
  for (const role of ["suggest", "coordinate"] as const) {
    const pick = resolveAgent(routes, P, role);
    expect(pick.settings.harness).toBe("claude");
    expect(pick.skipped?.[0]?.profile).toBe("google");
  }
});

describe("work only Claude Code can do", () => {
  const google = { ...DEFAULT_AGENT, harness: "antigravity", model: "gemini-pro" } satisfies AgentSettings;
  const propose = { kind: "task", name: "propose" } as const;
  const ask = { kind: "task", name: "ask" } as const;

  test("plan, then build passes a default of another harness over for Claude's builtin", () => {
    const routes: AgentRoutes = { profiles: { default: google, review }, roles: {}, repos: {} };
    const r = resolveAgent(routes, P, "job", undefined, propose);
    expect(r.settings).toBe(DEFAULT_AGENT);
    expect(r.from).toBe("builtin");
    expect(r.skipped).toEqual([{ from: "default", why: "runs antigravity; plan, then build needs Claude Code", profile: "default" }]);
    // any other task keeps the route as it is
    expect(resolveAgent(routes, P, "job", undefined, ask)).toEqual({ settings: google, from: "default", profile: "default" });
    expect(resolveAgent(routes, P, "job").settings).toEqual(google);
  });

  test("the first layer of Claude settings answers, keeping where it came from", () => {
    const routes: AgentRoutes = { profiles: { default: google, deep, review }, roles: { job: { profile: "deep" } }, repos: { [P]: { all: { profile: "review" } } } };
    const r = resolveAgent(routes, P, "job", undefined, propose);
    expect(r.settings).toEqual(deep);
    expect(r.from).toBe("role");
    expect(r.skipped?.map((s) => s.from)).toEqual(["repo"]);
    // a route that names Claude already is the answer as it is
    const plain: AgentRoutes = { profiles: withDefaultProfile({ deep }), roles: {}, repos: { [P]: { all: { profile: "deep" } } } };
    expect(resolveAgent(plain, P, "job", undefined, propose)).toEqual({ settings: deep, from: "repo", profile: "deep" });
  });

  test("a pick made at launch is kept, so the start can refuse it in words", () => {
    const routes: AgentRoutes = { profiles: { default: google, review }, roles: {}, repos: {} };
    expect(resolveAgent(routes, P, "job", { profile: "review" }, propose)).toEqual({ settings: review, from: "explicit", profile: "review" });
  });

  test("resolveClaude does the same for any start that says why", () => {
    const routes: AgentRoutes = { profiles: { default: review }, roles: {}, repos: {} };
    const r = resolveClaude(routes, P, "job", "workspace runs need Claude Code", ask);
    expect(r.settings).toBe(DEFAULT_AGENT);
    expect(r.skipped?.[0]?.why).toBe("runs codex; workspace runs need Claude Code");
    expect(resolveClaude(full(), P, "chat", "x")).toEqual({ settings: deep, from: "repo", profile: "deep" });
  });
});
