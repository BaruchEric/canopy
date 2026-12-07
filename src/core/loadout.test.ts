import { describe, expect, test } from "bun:test";
import { baseCovers, cardLoadout, defaultLoadout, loadoutOfEquip, routeBeatsDefault, mergeProviderSettings, parseLoadouts, planLoadoutStart, defaultsKey, repoKeysFor, skillOverridesFor, type LoadoutStartPlan } from "./loadout";
import { sortMentions } from "./mentions";
import { DEFAULT_AGENT, type AgentLayer, type Harness, type KitManifest, type Loadout, type LoadoutsInfo, type Mention } from "./types";

// what the kit parser made of three servers on a mac with claude and codex,
// canopy's own server added (core/kit.ts, gone with the TypeScript server)
const kit: KitManifest = JSON.parse('{"machines":[{"name":"mac","backend":"mac","ssh":null,"via":null,"dev":null}],"targets":[{"agent":"claude","skills":"~/.claude/skills","mode":"store","machines":null,"mcp":{"file":"~/.claude.json","format":"claude-json"}},{"agent":"codex","skills":"~/.codex/skills","mode":"link","machines":null,"mcp":{"file":"~/.codex/config.toml","format":"codex-toml"}}],"default":{"agents":["*"],"machines":["*"]},"only":{},"exclude":[],"mcp":[{"name":"executor","command":"x","args":[],"url":null,"env":{},"headers":{},"agents":null,"machines":null,"options":{}},{"name":"wiki-memory","command":"x","args":[],"url":null,"env":{},"headers":{},"agents":null,"machines":null,"options":{}},{"name":"codex-only","command":"x","args":[],"url":null,"env":{},"headers":{},"agents":["codex"],"machines":null,"options":{}},{"name":"canopy","command":"canopy","args":["mcp"],"url":null,"env":{},"headers":{},"agents":null,"machines":["mac"],"options":{}}],"tools":[],"plugins":[]}');

test("no loadouts block is no loadouts and no errors", () => {
  expect(parseLoadouts({ version: 1 }, kit)).toEqual({ base: [], loadouts: [], errors: [], servers: [] });
});
test("an empty definition takes the defaults", () => {
  expect(parseLoadouts({ loadouts: { docs: {} } }, kit).loadouts).toEqual([
    { name: "docs", note: "", harness: "claude", model: "default", effort: "default", skills: [], mcp: [], canopyTools: false },
  ]);
});
test("the spec's homelab-ops parses whole", () => {
  const info = parseLoadouts({ loadoutBase: { skills: ["verify-build", "homelab:*"] }, loadouts: { "homelab-ops": { note: "the mini's stacks", model: "sonnet", effort: "medium", skills: ["homelab:tailchan"], mcp: ["executor", "wiki-memory"] } } }, kit);
  expect(info.base).toEqual(["verify-build", "homelab:*"]);
  expect(info.loadouts[0]).toMatchObject({ name: "homelab-ops", model: "sonnet", effort: "medium", skills: ["homelab:tailchan"], mcp: ["executor", "wiki-memory"] });
  expect(info.errors).toEqual([]);
});
test("a codex loadout with a plain model parses", () => {
  const info = parseLoadouts({ loadouts: { cx: { harness: "codex", model: "gpt-5", effort: "high" } } }, kit);
  expect(info.errors).toEqual([]);
  expect(info.loadouts[0]).toMatchObject({ harness: "codex", model: "gpt-5", effort: "high" });
});
test.each([
  [{ "Bad Name": {} }, "loadouts.Bad Name: a name of lowercase letters, digits and dashes"],
  [{ a: "x" }, "loadouts.a: not an object"],
  [{ a: { skill: [] } }, "loadouts.a.skill: not a loadout field"],
  [{ a: { harness: "gpt" } }, "loadouts.a.harness: claude, codex or antigravity"],
  [{ a: { model: "gpt-5" } }, "loadouts.a.model: claude does not take gpt-5"],
  [{ a: { effort: "turbo" } }, "loadouts.a.effort: claude does not take turbo"],
  [{ a: { skills: "x" } }, "loadouts.a.skills: a list of skill names"],
  [{ a: { skills: ["x:*"] } }, "loadouts.a.skills: a list of skill names"],
  [{ a: { harness: "codex", skills: ["x"] } }, "loadouts.a.skills: a codex loadout takes no skills"],
  [{ a: { harness: "codex", mcp: ["executor"] } }, "loadouts.a.mcp: a codex loadout takes no servers"],
  [{ a: { mcp: ["nope"] } }, "loadouts.a.mcp: no server named nope in the kit"],
  [{ a: { mcp: ["canopy"] } }, "loadouts.a.mcp: canopy's own server comes with canopyTools"],
  [{ a: { mcp: ["codex-only"] } }, "loadouts.a.mcp: codex-only is not for claude"],
  [{ a: { note: "x".repeat(201) } }, "loadouts.a.note: at most 200 characters"],
  [{ a: { canopyTools: "yes" } }, "loadouts.a.canopyTools: true or false"],
])("%j is refused with its reason, and only that loadout goes", (bad, why) => {
  const info = parseLoadouts({ loadouts: { ...bad, good: {} } }, kit);
  expect(info.errors).toEqual([why]);
  expect(info.loadouts.map((l) => l.name)).toEqual(["good"]);
});
test("a bad base is an error and no base", () => {
  expect(parseLoadouts({ loadoutBase: { skills: "x" }, loadouts: {} }, kit)).toEqual({ base: [], loadouts: [], errors: ["loadoutBase.skills: a list of skill names"], servers: [] });
});
test("a loadouts block that is not an object", () => {
  expect(parseLoadouts({ loadouts: [] }, kit).errors).toEqual(["loadouts: an object of loadout name to definition"]);
});
test("with no kit nothing can be checked", () => {
  expect(parseLoadouts({ loadouts: { a: {} } }, null)).toEqual({ base: [], loadouts: [], errors: ["loadouts: kit.json did not parse, so no loadout can be checked"], servers: [] });
});
test("baseCovers takes a name or a plugin's prefix", () => {
  expect(baseCovers(["verify-build", "homelab:*"], "verify-build")).toBe(true);
  expect(baseCovers(["homelab:*"], "homelab:tailchan")).toBe(true);
  expect(baseCovers(["homelab:*"], "homelab")).toBe(false);
  expect(baseCovers(["homelab:*"], "homelabx:a")).toBe(false);
});

const m = (name: string, from: string, kind: Mention["kind"] = "skill", harness: Harness = "claude"): Mention => ({ name, kind, harness, from, description: "" });
/** a plugin's skill or command, as the scan names it: from its name, keyed by name@marketplace */
const p = (name: string, key: string, kind: Mention["kind"] = "skill"): Mention => ({ name, kind, harness: "claude", from: `plugin:${key.slice(0, key.indexOf("@"))}`, description: "", plugin: key });
const skills = [m("ripe", "user"), m("grill-me", "user"), p("homelab:tailchan", "homelab@hl"), p("homelab:macmini", "homelab@hl"),
  p("superpowers:brainstorming", "superpowers@sp"), m("redeploy", "project"), m("verify-build", "user"), m("commit", "user", "command"),
  m("codex-thing", "user", "skill", "codex"), m("compact", "builtin", "builtin")];
const planInfo: LoadoutsInfo = {
  base: ["verify-build", "homelab:*"],
  errors: [],
  servers: [],
  loadouts: [
    { name: "docs", note: "", harness: "claude", model: "haiku", effort: "low", skills: [], mcp: [], canopyTools: false },
    { name: "homelab-ops", note: "", harness: "claude", model: "sonnet", effort: "medium", skills: ["homelab:tailchan"], mcp: ["executor", "wiki-memory"], canopyTools: false },
    { name: "needs-missing", note: "", harness: "claude", model: "default", effort: "default", skills: ["nope:gone"], mcp: [], canopyTools: false },
    { name: "codex-fast", note: "", harness: "codex", model: "gpt-5.5", effort: "low", skills: [], mcp: [], canopyTools: false },
  ],
};
const planBase = { name: "docs", info: planInfo, agent: DEFAULT_AGENT, skills, machine: "mini", entryOf: () => ({ entry: { type: "stdio", command: "bash", args: [] } }) };

const NO_PLUGINS = { plugins: {}, pluginsOff: [] };

test("listed on, base and the repo's left alone, every other user skill off and every plugin the loadout leaves out off whole", () => {
  expect(skillOverridesFor({ skills: ["homelab:tailchan"] }, ["verify-build", "homelab:*"], skills)).toEqual({
    overrides: { "grill-me": "off", "homelab:tailchan": "on", ripe: "off" },
    plugins: { "superpowers@sp": false },
    pluginsOff: ["superpowers"],
    off: 3,
  });
});
test("a repo skill named like a user skill is never named", () => {
  const twin = [m("redeploy", "user"), m("redeploy", "project")];
  expect(skillOverridesFor({ skills: [] }, [], twin)).toEqual({ overrides: {}, ...NO_PLUGINS, off: 0 });
});
test("a listed repo-only skill gets on and a repo skill is never turned off", () => {
  expect(skillOverridesFor({ skills: ["redeploy"] }, [], [m("redeploy", "project"), m("ripe", "user")])).toEqual({ overrides: { redeploy: "on", ripe: "off" }, ...NO_PLUGINS, off: 1 });
});
test("a listed user skill that a repo skill shadows still gets on", () => {
  expect(skillOverridesFor({ skills: ["redeploy"] }, [], [m("redeploy", "user"), m("redeploy", "project")])).toEqual({ overrides: { redeploy: "on" }, ...NO_PLUGINS, off: 0 });
});
test("a plugin skill never gets an off key: its plugin goes off, and off counts its skills", () => {
  const got = skillOverridesFor({ skills: [] }, [], skills);
  expect(got.overrides).toEqual({ "grill-me": "off", ripe: "off", "verify-build": "off" });
  expect(got.plugins).toEqual({ "homelab@hl": false, "superpowers@sp": false });
  expect(got.pluginsOff).toEqual(["homelab", "superpowers"]);
  expect(got.off).toBe(6);
});
test("one listed skill keeps its whole plugin on", () => {
  const got = skillOverridesFor({ skills: ["homelab:macmini"] }, [], skills);
  expect(got.overrides["homelab:macmini"]).toBe("on");
  expect(got.overrides["homelab:tailchan"]).toBeUndefined();
  expect(got.plugins).toEqual({ "superpowers@sp": false });
  expect(got.off).toBe(4);
});
test("a skill the base names keeps its plugin on", () => {
  expect(skillOverridesFor({ skills: [] }, ["homelab:tailchan"], skills).plugins).toEqual({ "superpowers@sp": false });
});
test("a base of plugin:* keeps that plugin on", () => {
  expect(skillOverridesFor({ skills: [] }, ["superpowers:*"], skills).plugins).toEqual({ "homelab@hl": false });
});
test("a plugin with no skills (commands or hooks only) is left alone", () => {
  const got = skillOverridesFor({ skills: [] }, [], [p("vercel:deploy", "vercel@official", "command"), m("ripe", "user")]);
  expect(got).toEqual({ overrides: { ripe: "off" }, ...NO_PLUGINS, off: 1 });
});
test("two plugins of one name from two marketplaces go off by their own keys", () => {
  const twins = [p("foo:x", "foo@a"), p("foo:y", "foo@b"), p("foo:z", "foo@b")];
  expect(skillOverridesFor({ skills: ["foo:x"] }, [], twins)).toEqual({ overrides: { "foo:x": "on" }, plugins: { "foo@b": false }, pluginsOff: ["foo"], off: 2 });
  expect(skillOverridesFor({ skills: [] }, [], twins)).toEqual({ overrides: {}, plugins: { "foo@a": false, "foo@b": false }, pluginsOff: ["foo"], off: 3 });
});
test("a skill that shares its name with a command is still turned off, and its plugin with it", () => {
  // the order the scan reads them: each folder's commands before its skills
  const read = sortMentions([m("visual-plan", "user", "command"), m("visual-plan", "user"), p("vercel:bootstrap", "vercel@official", "command"), p("vercel:bootstrap", "vercel@official")]);
  expect(skillOverridesFor({ skills: [] }, [], read)).toEqual({ overrides: { "visual-plan": "off" }, plugins: { "vercel@official": false }, pluginsOff: ["vercel"], off: 2 });
});
test("only a claude skill counts as one the machine has", () => {
  const info: LoadoutsInfo = { ...planInfo, loadouts: [
    { name: "cmd", note: "", harness: "claude", model: "default", effort: "default", skills: ["commit"], mcp: [], canopyTools: false },
    { name: "cdx", note: "", harness: "claude", model: "default", effort: "default", skills: ["codex-thing"], mcp: [], canopyTools: false },
  ] };
  expect(planLoadoutStart({ ...planBase, info, name: "cmd" })).toEqual({ refused: "loadout cmd names commit, which mini does not have" });
  expect(planLoadoutStart({ ...planBase, info, name: "cdx" })).toEqual({ refused: "loadout cdx names codex-thing, which mini does not have" });
});
test("the plan carries the plugins off, and equip names them", () => {
  const plan = planLoadoutStart({ ...planBase, name: "docs" }) as LoadoutStartPlan;
  expect(plan.plugins).toEqual({ "superpowers@sp": false });
  expect(plan.equip).toEqual({ loadout: "docs", model: "haiku", effort: "low", skills: [], mcp: [], off: 3, pluginsOff: ["superpowers"] });
});
test("an unknown loadout names the ones there are", () => {
  expect(planLoadoutStart({ ...planBase, name: "nope" })).toEqual({ refused: "no loadout named nope; kit.json has docs, homelab-ops, needs-missing, codex-fast" });
});
test("an unknown loadout in a kit with errors says so", () => {
  expect(planLoadoutStart({ ...planBase, name: "nope", info: { base: [], loadouts: [], errors: ["loadouts: kit.json did not parse, so no loadout can be checked"], servers: [] } }))
    .toEqual({ refused: "no loadout named nope; kit.json has none (loadouts: kit.json did not parse, so no loadout can be checked)" });
});
test("a skill the machine lacks refuses the start", () => {
  expect(planLoadoutStart({ ...planBase, name: "needs-missing" })).toEqual({ refused: "loadout needs-missing names nope:gone, which mini does not have" });
});
test("a server the kit cannot give refuses the start with the kit's why", () => {
  expect(planLoadoutStart({ ...planBase, name: "homelab-ops", entryOf: (s) => (s === "executor" ? { why: "the kit does not put executor on mini" } : { entry: { type: "stdio", command: "bash", args: [] } }) }))
    .toEqual({ refused: "loadout homelab-ops: the kit does not put executor on mini" });
});
test("a claude loadout replaces model and effort and keeps provider, yolo and extra", () => {
  const plan = planLoadoutStart({ ...planBase, name: "homelab-ops", agent: { ...DEFAULT_AGENT, provider: "zai", extra: "--verbose", yolo: true } });
  expect(plan).toMatchObject({ agent: { harness: "claude", model: "sonnet", effort: "medium", provider: "zai", extra: "--verbose", yolo: true }, canopyTools: false,
    equip: { loadout: "homelab-ops", model: "sonnet", effort: "medium", skills: ["homelab:tailchan"], mcp: ["executor", "wiki-memory"], off: 3, pluginsOff: ["superpowers"] } });
  expect(Object.keys((plan as LoadoutStartPlan).servers)).toEqual(["executor", "wiki-memory"]);
});
test("a harness change drops the route's provider and extra", () => {
  const plan = planLoadoutStart({ ...planBase, name: "codex-fast", agent: { ...DEFAULT_AGENT, provider: "zai", extra: "--verbose" } }) as LoadoutStartPlan;
  expect(plan.agent).toEqual({ ...DEFAULT_AGENT, harness: "codex", model: "gpt-5.5", effort: "low", extra: "" });
  expect(plan.overrides).toEqual({});
  expect(plan.plugins).toEqual({});
  expect(plan.servers).toEqual({});
  expect(plan.equip.pluginsOff).toBeUndefined();
});
test("the provider's settings keep everything and take the overrides over their own", () => {
  expect(mergeProviderSettings({ env: { A: "1" }, skillOverrides: { ripe: "on", x: "off" } }, { ripe: "off" }))
    .toEqual({ env: { A: "1" }, skillOverrides: { ripe: "off", x: "off" } });
  expect(mergeProviderSettings(null, { ripe: "off" })).toEqual({ skillOverrides: { ripe: "off" } });
});
test("the plugins off lay over the provider's enabledPlugins key by key", () => {
  expect(mergeProviderSettings({ enabledPlugins: { "a@m": true, "b@m": true } }, {}, { "b@m": false }))
    .toEqual({ skillOverrides: {}, enabledPlugins: { "a@m": true, "b@m": false } });
  expect(mergeProviderSettings(null, {}, { "b@m": false })).toEqual({ skillOverrides: {}, enabledPlugins: { "b@m": false } });
  // no plugins off: the provider's own switches stay as they are
  expect(mergeProviderSettings({ enabledPlugins: { "a@m": false } }, {}, {})).toEqual({ enabledPlugins: { "a@m": false }, skillOverrides: {} });
});

const feature: Loadout = { name: "feature", note: "build a feature", harness: "claude", model: "opus", effort: "high", skills: ["grill-me"], mcp: ["executor"], canopyTools: true };
const cardInfo: LoadoutsInfo = { base: [], errors: [], servers: [], loadouts: [
  feature,
  { name: "cx", note: "", harness: "codex", model: "gpt-5.5", effort: "low", skills: [], mcp: [], canopyTools: false },
] };
test("a card's loadout keeps the name, harness and effort, takes Eric's model and skills, and never holds canopy's tools", () => {
  expect(cardLoadout({ loadout: "feature", model: "sonnet", skills: ["unslop"] }, cardInfo)).toEqual(
    { name: "feature", note: "build a feature", harness: "claude", model: "sonnet", effort: "high", skills: ["unslop"], mcp: ["executor"], canopyTools: false },
  );
});
test("a card's loadout with no overrides is the loadout, without canopy's tools", () => {
  expect(cardLoadout({ loadout: "feature" }, cardInfo)).toEqual({ ...feature, canopyTools: false });
  expect(cardLoadout({ loadout: "feature", effort: "low", mcp: [] }, cardInfo)).toMatchObject({ effort: "low", mcp: [], skills: ["grill-me"] });
});
test("a card's loadout that kit.json no longer has is refused", () => {
  expect(cardLoadout({ loadout: "nope" }, cardInfo)).toEqual({ refused: "no loadout nope in kit.json" });
});
test("a card's codex loadout takes no skills or servers", () => {
  expect(cardLoadout({ loadout: "cx", skills: ["unslop"] }, cardInfo)).toEqual({ refused: "a codex loadout takes no skills or servers" });
  expect(cardLoadout({ loadout: "cx", mcp: ["executor"] }, cardInfo)).toEqual({ refused: "a codex loadout takes no skills or servers" });
  expect(cardLoadout({ loadout: "cx", model: "gpt-5" }, cardInfo)).toMatchObject({ harness: "codex", model: "gpt-5" });
});
test("canopy's own server is never among a card's servers", () => {
  expect(cardLoadout({ loadout: "feature", mcp: ["executor", "canopy"] }, cardInfo)).toEqual({ refused: "a card's worker never holds canopy's own server" });
});
test("a card's model or effort the loadout's harness does not take is refused", () => {
  // kit.json may change a loadout's harness after Eric set the card's model
  expect(cardLoadout({ loadout: "cx", model: "sonnet" }, cardInfo)).toEqual({ refused: "codex does not take sonnet" });
  expect(cardLoadout({ loadout: "feature", model: "gpt-5" }, cardInfo)).toEqual({ refused: "claude does not take gpt-5" });
});

test("a loadout rebuilt from a run's equip keeps its name, model, effort, skills and servers, takes the harness given, and holds no tools", () => {
  const equip = { loadout: "feature", model: "sonnet", effort: "high" as const, skills: ["unslop"], mcp: ["executor"], off: 3, pluginsOff: ["kitplug"] };
  const got = loadoutOfEquip(equip, "claude");
  expect(got).toEqual({ name: "feature", note: "", harness: "claude", model: "sonnet", effort: "high", skills: ["unslop"], mcp: ["executor"], canopyTools: false });
  expect(loadoutOfEquip(equip, "codex").harness).toBe("codex");
  // a copy: the run's own record is not shared with the restart
  got.skills.push("more");
  expect(equip.skills).toEqual(["unslop"]);
});

/* ---------- providers and defaults (FR-069) ---------- */

const withProviders = {
  providers: {
    local: { machines: ["mac"] },
    gw: { settings: { env: { ANTHROPIC_BASE_URL: "http://x" } } },
    or: { harness: "codex" },
  },
};

test("a loadout names a provider of its harness", () => {
  const info = parseLoadouts({ ...withProviders, loadouts: { off: { provider: "local" }, cx: { harness: "codex", provider: "or" } } }, kit);
  expect(info.errors).toEqual([]);
  expect(info.loadouts.find((l) => l.name === "off")?.provider).toBe("local");
  expect(info.loadouts.find((l) => l.name === "cx")?.provider).toBe("or");
});
test.each([
  [{ a: { provider: "nope" } }, "loadouts.a.provider: no provider nope in kit.json's providers"],
  [{ a: { provider: "or" } }, "loadouts.a.provider: or is a codex provider; the loadout runs claude"],
  [{ a: { harness: "codex", provider: "gw" } }, "loadouts.a.provider: gw is a claude provider; the loadout runs codex"],
  [{ none: {} }, "loadouts.none: none is kept to mean no loadout"],
])("%j is refused with its reason", (bad, why) => {
  const info = parseLoadouts({ ...withProviders, loadouts: { ...bad, good: {} } }, kit);
  expect(info.errors).toEqual([why]);
  expect(info.loadouts.map((l) => l.name)).toEqual(["good"]);
});
test("a provider's own problem is one of the loadouts' errors", () => {
  expect(parseLoadouts({ providers: { p: { machines: ["desk"] } } }, kit).errors).toEqual(["providers.p.machines: names desk, which machines does not declare"]);
});

const defaultsKit = { loadouts: { feature: {}, quick: {}, cx: { harness: "codex" } } };

test("defaults parse against the loadouts and machines", () => {
  const info = parseLoadouts({ ...defaultsKit, defaults: { loadout: "quick", machines: { mac: "feature" }, repos: { "web-apps/clms": "feature", "dev-tools/*": "none" } } }, kit);
  expect(info.errors).toEqual([]);
  expect(info.defaults).toEqual({ loadout: "quick", machines: { mac: "feature" }, repos: { "web-apps/clms": "feature", "dev-tools/*": "none" } });
});
test("no defaults block leaves defaults out", () => {
  expect(parseLoadouts(defaultsKit, kit).defaults).toBeUndefined();
});
test.each([
  [{ loadout: "gone" }, "defaults.loadout: no loadout gone that parsed"],
  [{ loadout: 3 }, "defaults.loadout: a loadout's name or none"],
  [{ machines: { desk: "quick" } }, "defaults.machines.desk: not a machine kit.json declares"],
  [{ repos: { "/abs/path": "quick" } }, "defaults.repos./abs/path: a repo's path under the dev folder, like dev-tools/canopy, or a glob like dev-tools/*"],
  [{ repos: { "a/../b": "quick" } }, "defaults.repos.a/../b: a repo's path under the dev folder, like dev-tools/canopy, or a glob like dev-tools/*"],
  [{ repos: "x" }, "defaults.repos: an object of repo path to loadout"],
  [{ roles: {} }, "defaults.roles: not a defaults field"],
])("default %j is refused and the rest kept", (bad, why) => {
  const info = parseLoadouts({ ...defaultsKit, defaults: { repos: { "dev-tools/canopy": "feature" }, ...bad } }, kit);
  expect(info.errors).toEqual([why]);
  expect(info.defaults).toBeDefined();
  if (!("repos" in bad)) expect(info.defaults?.repos).toEqual({ "dev-tools/canopy": "feature" });
});
test("a defaults block alone still parses", () => {
  expect(parseLoadouts({ defaults: {} }, kit)).toMatchObject({ errors: [], defaults: { loadout: null, machines: {}, repos: {} } });
});

describe("defaultLoadout", () => {
  const info = parseLoadouts({ ...defaultsKit, defaults: { loadout: "quick", machines: { mac: "feature" }, repos: { "dev-tools/canopy": "cx", "dev-tools/*": "feature", "dev-*/*": "none", "web-apps/*": "quick" } } }, kit);
  test("the exact repo beats a glob, a longer glob a shorter one, then the machine, then the default", () => {
    expect(defaultLoadout(info, { machine: "mac", rel: "dev-tools/canopy", route: null })).toEqual({ name: "cx", from: "repo", key: "dev-tools/canopy" });
    expect(defaultLoadout(info, { machine: "mac", rel: "dev-tools/other", route: null })).toEqual({ name: "feature", from: "repo", key: "dev-tools/*" });
    expect(defaultLoadout(info, { machine: "mac", rel: "games/x", route: null })).toEqual({ name: "feature", from: "machine", key: "mac" });
    expect(defaultLoadout(info, { machine: null, rel: "games/x", route: null })).toEqual({ name: "quick", from: "default" });
    expect(defaultLoadout(info, { machine: null, rel: null, route: null })).toEqual({ name: "quick", from: "default" });
  });
  test("none stops the walk with no loadout", () => {
    expect(defaultLoadout(info, { machine: "mac", rel: "dev-stuff/x", route: null })).toEqual({ name: null, from: "repo", key: "dev-*/*" });
  });
  test("a loadout the start cannot run is passed over and named", () => {
    const fits = (l: Loadout) => (l.harness === "codex" ? "runs codex; plan, then build needs Claude Code" : null);
    expect(defaultLoadout(info, { machine: "mac", rel: "dev-tools/canopy", route: null }, fits)).toEqual({
      name: "feature", from: "repo", key: "dev-tools/*", skipped: ["repo dev-tools/canopy: cx runs codex; plan, then build needs Claude Code"],
    });
  });
  test("a loadout gone since the parse is passed over", () => {
    const gone = { defaults: { loadout: "quick", machines: {}, repos: { a: "feature" } }, loadouts: info.loadouts.filter((l) => l.name !== "feature") };
    expect(defaultLoadout(gone, { machine: null, rel: "a", route: null })).toEqual({ name: "quick", from: "default", skipped: ["repo a: no loadout feature in kit.json"] });
  });
  test("a narrower route passes a default over and names it; at the same level the loadout wins (FR-083)", () => {
    const at = (route: AgentLayer | null, rel = "games/x") => defaultLoadout(info, { machine: "mac", rel, route });
    // the repo's own route beats the machine's default and kit.json's
    expect(at("repo")).toEqual({
      name: null, from: null,
      skipped: ["machine mac: feature gives way to the repo's route", "default: quick gives way to the repo's route"],
    });
    // so do a route for the task, the workflow, the role and a pick for the start
    for (const r of ["explicit", "repo-workflow", "workflow", "repo-task", "task", "repo-role", "role"] as const) expect(at(r).name).toBeNull();
    // the backend's default profile stands level with the machine's default, which wins
    expect(at("default")).toEqual({ name: "feature", from: "machine", key: "mac" });
    // and beats kit.json's, which reaches every machine
    expect(defaultLoadout(info, { machine: null, rel: "games/x", route: "default" })).toEqual({ name: null, from: null, skipped: ["default: quick gives way to the default profile"] });
    expect(defaultLoadout(info, { machine: null, rel: "games/x", route: "builtin" })).toEqual({ name: "quick", from: "default" });
    // a repo's default stands level with the repo's route and beats the role's
    expect(at("repo", "web-apps/x")).toEqual({ name: "quick", from: "repo", key: "web-apps/*" });
    expect(at("role", "web-apps/x")).toEqual({ name: "quick", from: "repo", key: "web-apps/*" });
    expect(at("task", "web-apps/x")).toMatchObject({ name: null, skipped: ["repo web-apps/*: quick gives way to the route for this task", "machine mac: feature gives way to the route for this task", "default: quick gives way to the route for this task"] });
  });
  test("routeBeatsDefault follows the route order", () => {
    expect(routeBeatsDefault(null, "default")).toBeNull();
    expect(routeBeatsDefault("builtin", "default")).toBeNull();
    expect(routeBeatsDefault("repo", "repo")).toBeNull();
    expect(routeBeatsDefault("repo-role", "repo")).toBe("gives way to the repo's route for this role");
    expect(routeBeatsDefault("explicit", "repo")).toBe("gives way to the agent picked for this start");
  });
  test("no defaults is no loadout", () => {
    expect(defaultLoadout({ loadouts: info.loadouts }, { machine: "mac", rel: "a", route: null })).toEqual({ name: null, from: null });
  });
});

test("repoKeysFor orders the matches", () => {
  expect(repoKeysFor({ "a/*": "x", "a/b": "x", "*": "x", "a/b*": "x", "c/*": "x" }, "a/b")).toEqual(["a/b", "a/b*", "a/*", "*"]);
});
test("defaultsKey is the path under the source's root, and none for a tree's card", () => {
  expect(defaultsKey({ id: "dev-tools/canopy", source: "launch" })).toBe("dev-tools/canopy");
  expect(defaultsKey({ id: "extra:web-apps/x", source: "extra" })).toBe("web-apps/x");
  expect(defaultsKey({ id: "trees:canopy-1/b", source: "trees" })).toBeNull();
  expect(defaultsKey({ id: ".", source: "launch" })).toBeNull();
});

test("a loadout's provider beats the route's, refuses where it is not, and rides in equip", () => {
  const lo: Loadout = { name: "off", note: "", harness: "claude", model: "default", effort: "default", skills: [], mcp: [], canopyTools: false, provider: "local" };
  const info: LoadoutsInfo = { ...planInfo, loadouts: [lo] };
  const plan = planLoadoutStart({ ...planBase, info, name: "off", agent: { ...DEFAULT_AGENT, provider: "zai" } }) as LoadoutStartPlan;
  expect(plan.agent.provider).toBe("local");
  expect(plan.equip.provider).toBe("local");
  expect(planLoadoutStart({ ...planBase, info, name: "off", providerRefusal: () => "provider local is not on mini" })).toEqual({ refused: "loadout off: provider local is not on mini" });
  expect(loadoutOfEquip(plan.equip, "claude").provider).toBe("local");
});

test("a card may change the provider to one of the loadout's harness", () => {
  const info = { ...parseLoadouts({ ...withProviders, loadouts: { feature: {} } }, kit), providers: [
    { id: "gw", note: "", harness: "claude" as const, machines: null, central: true, envNames: [], keys: [], state: "ok" as const },
    { id: "or", note: "", harness: "codex" as const, machines: null, central: false, envNames: [], keys: [], state: "declared" as const },
  ] };
  expect(cardLoadout({ loadout: "feature", provider: "gw" }, info)).toMatchObject({ name: "feature", provider: "gw" });
  expect(cardLoadout({ loadout: "feature", provider: "or" }, info)).toEqual({ refused: "or is a codex provider; feature runs claude" });
  expect(cardLoadout({ loadout: "feature", provider: "x" }, info)).toEqual({ refused: "no provider x in kit.json" });
  expect(cardLoadout({ loadout: "feature" }, info)).not.toHaveProperty("provider");
  // default is the login, over the loadout's provider and the route's
  expect(cardLoadout({ loadout: "feature", provider: "default" }, info)).toMatchObject({ provider: "default" });
});

test("Antigravity loadouts select models but reject Claude skills and kit servers", () => {
  const parsed = parseLoadouts({ loadouts: { google: { harness: "antigravity", model: "gemini-pro", effort: "high" } } }, kit);
  expect(parsed.errors).toEqual([]);
  expect(parsed.loadouts[0]).toMatchObject({ harness: "antigravity", model: "gemini-pro", effort: "high" });
  expect(parseLoadouts({ loadouts: { google: { harness: "antigravity", skills: ["review"], mcp: ["executor"] } } }, kit).errors).toEqual([
    "loadouts.google.skills: an Antigravity loadout takes no skills",
    "loadouts.google.mcp: an Antigravity loadout takes no servers",
  ]);
});
