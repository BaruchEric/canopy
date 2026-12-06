//! Stand-ins for `claude plugin` and `codex plugin`, for tests only
//! (`src/core/pluginfake.ts`).

use crate::plugins::PluginAgent;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn script(agent: PluginAgent) -> String {
    let agent_json = serde_json::to_string(agent.as_str()).unwrap();
    format!(
        r##"#!/usr/bin/env bun
const fs = require("node:fs");
const crypto = require("node:crypto");
const agent = {agent_json};
const args = process.argv.slice(2);
if (process.env.FAKE_PLUGIN_LOG) fs.appendFileSync(process.env.FAKE_PLUGIN_LOG, JSON.stringify([agent, ...args]) + "\n");
const home = process.env.HOME;
const stateFile = home + "/.fake-" + agent + "-plugins.json";
const st = fs.existsSync(stateFile) ? JSON.parse(fs.readFileSync(stateFile, "utf8")) : {{}};
st.installed ??= {{}}; st.markets ??= {{}}; st.catalog ??= [];
const save = () => fs.writeFileSync(stateFile, JSON.stringify(st));
const settingsFile = home + "/.claude/settings.json";
const settings = () => (fs.existsSync(settingsFile) ? JSON.parse(fs.readFileSync(settingsFile, "utf8")) : {{}});
const writeSettings = (s) => fs.writeFileSync(settingsFile, JSON.stringify(s, null, 2));
const out = (o) => console.log(JSON.stringify(o));
const fail = (msg, code = 1, extra = {{}}) => {{ out({{ outcome: "failed", message: msg, ...extra }}); console.error("✘ " + msg); process.exit(code); }};
const cfgFile = (process.env.CODEX_HOME || home + "/.codex") + "/config.toml";
const cfg = () => (fs.existsSync(cfgFile) ? fs.readFileSync(cfgFile, "utf8") : "");
const hdr = (id) => '[plugins."' + id + '"]';
const tableOn = (id) => {{
  const lines = cfg().split("\n");
  const at = lines.findIndex((l) => l.trim() === hdr(id));
  if (at < 0) return undefined;
  for (const l of lines.slice(at + 1)) {{
    if (l.trim().startsWith("[")) return undefined;
    const m = /^\s*enabled\s*=\s*(true|false)/.exec(l);
    if (m) return m[1] === "true";
  }}
  return undefined;
}};
const addTable = (id) => {{
  if (agent !== "codex" || tableOn(id) !== undefined) return;
  fs.mkdirSync(require("node:path").dirname(cfgFile), {{ recursive: true }});
  fs.writeFileSync(cfgFile, cfg() + "\n" + hdr(id) + "\nenabled = true\n");
}};
const dropTable = (id) => {{
  if (agent !== "codex") return;
  const lines = cfg().split("\n");
  const at = lines.findIndex((l) => l.trim() === hdr(id));
  if (at < 0) return;
  let end = at + 1;
  while (end < lines.length && !lines[end].trim().startsWith("[")) end++;
  fs.writeFileSync(cfgFile, [...lines.slice(0, at), ...lines.slice(end)].join("\n"));
}};
const codexOn = (id, p) => (p.remote || id.startsWith("stuck") ? p.enabled : (tableOn(id) ?? p.enabled));
const installedFile = home + "/.claude/plugins/installed_plugins.json";
const recordInstall = (id, version) => {{
  if (agent !== "claude") return;
  fs.mkdirSync(home + "/.claude/plugins", {{ recursive: true }});
  const j = fs.existsSync(installedFile) ? JSON.parse(fs.readFileSync(installedFile, "utf8")) : {{ version: 2, plugins: {{}} }};
  const [name, mk] = id.split("@");
  j.plugins[id] = [{{ scope: "user", installPath: home + "/.claude/plugins/cache/" + mk + "/" + name + "/" + version, version }}];
  fs.writeFileSync(installedFile, JSON.stringify(j, null, 2) + "\n");
}};
if (args[0] !== "plugin") {{ console.error("usage"); process.exit(2); }}
const sub = args[1];
const rest = args.slice(2).filter((a) => !a.startsWith("--") && a !== "user");
if (sub === "list") {{
  const installed = Object.entries(st.installed).map(([id, p]) => agent === "claude"
    ? {{ id, version: p.version ?? "1.0.0", scope: "user", enabled: p.enabled, installPath: home + "/x", mcpServers: p.servers, errors: p.errors ?? null, notes: null }}
    : {{ pluginId: id, name: id.split("@")[0], marketplaceName: id.split("@")[1], version: p.version ?? "1.0.0", installed: true, enabled: codexOn(id, p),
        source: p.remote ? {{ source: "remote", id: "plugin_" + id }} : {{ source: "local", path: "/p/" + id }} }});
  if (args.includes("--available")) {{
    const available = st.catalog.map((c) => agent === "claude"
      ? {{ pluginId: c.id, name: c.id.split("@")[0], description: c.description ?? "", marketplaceName: c.id.split("@")[1], installCount: c.installs }}
      : {{ pluginId: c.id, name: c.id.split("@")[0], marketplaceName: c.id.split("@")[1], installed: !!st.installed[c.id], enabled: !!st.installed[c.id] }});
    out({{ installed, available }});
  }} else out(agent === "claude" ? installed : {{ installed, available: [] }});
  process.exit(0);
}}
if (sub === "marketplace") {{
  const op = args[2];
  const arg = args.slice(3).filter((a) => !a.startsWith("--") && a !== "user")[0];
  if (op === "list") {{
    out(agent === "claude"
      ? Object.entries(st.markets).map(([name, source]) => ({{ name, source: "github", repo: source }}))
      : {{ marketplaces: Object.entries(st.markets).map(([name, source]) => ({{ name, root: "/r/" + name, marketplaceSource: {{ sourceType: "git", source }} }})) }});
    process.exit(0);
  }}
  if (op === "add") {{
    const name = arg.split("/").pop();
    st.markets[name] = arg; save();
    if (agent === "claude") {{
      const s = settings(); s.extraKnownMarketplaces ??= {{}};
      const had = s.extraKnownMarketplaces[name];
      if (!had || had.source.repo !== arg) {{ s.extraKnownMarketplaces[name] = {{ source: {{ source: "github", repo: arg }} }}; writeSettings(s); }}
    }}
    out({{ command: "marketplace-add", outcome: "ok", marketplace: name, message: "added " + name }});
    process.exit(0);
  }}
  if (op === "remove") {{
    if (!st.markets[arg]) fail("Marketplace " + arg + " not found");
    delete st.markets[arg]; save();
    if (agent === "claude") {{ const s = settings(); if (s.extraKnownMarketplaces) {{ delete s.extraKnownMarketplaces[arg]; writeSettings(s); }} }}
    out({{ outcome: "ok", message: "removed " + arg }});
    process.exit(0);
  }}
  if (op === "update" || op === "upgrade") {{ out({{ outcome: "ok", message: "updated " + (arg ?? "all") }}); process.exit(0); }}
  console.error("usage"); process.exit(2);
}}
const id = rest[0];
if (sub === "details") {{ console.log("\u001b[1m" + id + "\u001b[0m 1.0.0\n  Skills (1)  one\n  MCP servers (0)"); process.exit(0); }}
const p = st.installed[id];
const goal = (msg) => {{ out({{ command: sub, outcome: "failed", plugin: id, message: msg, failureCode: "already_in_goal_state", alreadyInGoalState: true }}); process.exit(1); }};
if (sub === "install" || sub === "add") {{
  if (p) {{ out({{ command: "install", outcome: "ok", plugin: id, message: "Plugin " + id + " is already installed" }}); process.exit(0); }}
  const c = st.catalog.find((x) => x.id === id);
  if (!c) fail("Plugin " + id + " not found in marketplace");
  if (id.startsWith("needs-cmd")) {{
    const sha = crypto.createHash("sha256").update("run-me").digest("hex");
    const at = args.indexOf("--accept-command");
    if (at < 0 || args[at + 1] !== sha) fail("The marketplace declares a command to run", 1, {{ shownCommand: {{ command: "run-me", sha256: sha }} }});
  }}
  st.installed[id] = {{ enabled: true, version: "1.0.0" }}; save();
  recordInstall(id, "1.0.0");
  addTable(id);
  if (agent === "claude") {{ const s = settings(); s.enabledPlugins ??= {{}}; if (s.enabledPlugins[id] !== true) {{ s.enabledPlugins[id] = true; writeSettings(s); }} }}
  out({{ command: "install", outcome: "ok", plugin: id, message: "Successfully installed plugin: " + id }});
  process.exit(0);
}}
if (!p) fail("Plugin " + id + " is not installed");
if (sub === "uninstall" || sub === "remove") {{
  delete st.installed[id]; save();
  dropTable(id);
  if (agent === "claude") {{ const s = settings(); if (s.enabledPlugins) {{ delete s.enabledPlugins[id]; writeSettings(s); }} }}
  out({{ command: "uninstall", outcome: "ok", plugin: id, message: "Successfully uninstalled plugin: " + id }});
  process.exit(0);
}}
if (sub === "enable" || sub === "disable") {{
  const want = sub === "enable";
  if (p.enabled === want) goal("Plugin " + id + " is already " + sub + "d");
  p.enabled = want; save();
  const s = settings(); s.enabledPlugins ??= {{}}; s.enabledPlugins[id] = want; writeSettings(s);
  out({{ command: sub, outcome: "ok", plugin: id, message: "Successfully " + sub + "d plugin: " + id }});
  process.exit(0);
}}
if (sub === "update") {{ p.version = "1.1.0"; save(); recordInstall(id, "1.1.0"); out({{ command: "update", outcome: "ok", plugin: id, message: "updated " + id }}); process.exit(0); }}
console.error("usage"); process.exit(2);
"##
    )
}

/// Write the fake plugin CLI for one agent into `dir` (0755) and return its path.
pub fn fake_plugin_cli(dir: &Path, agent: PluginAgent) -> std::io::Result<PathBuf> {
    let path = dir.join(format!("fake-{}", agent.as_str()));
    std::fs::write(&path, script(agent))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// Seed a fake plugin CLI's state under `home`.
pub fn seed_fake_plugins(home: &Path, agent: PluginAgent, state: &Value) -> std::io::Result<()> {
    std::fs::write(
        home.join(format!(".fake-{}-plugins.json", agent.as_str())),
        state.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn writes_executable_fake_cli_and_state() {
        let dir = tempdir().unwrap();
        let path = fake_plugin_cli(dir.path(), PluginAgent::Claude).unwrap();
        assert!(path.exists());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        seed_fake_plugins(dir.path(), PluginAgent::Claude, &json!({ "installed": {} })).unwrap();
        assert!(dir.path().join(".fake-claude-plugins.json").exists());
    }
}
