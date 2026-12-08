//! Full Kit & Plugins server hub (`src/server/kit.ts`): multi-machine scans,
//! skills/MCP/tools cells and applies, tool installs, and agent plugin
//! operations, catalog search, details and dotclaude settings commits.

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use canopy_core::{
    exec::{ExecOptions, on_host},
    fserr::bun_message,
    kit::{
        CellView, KitAction, KitApplyResult, KitCell, KitCellKind, KitCellState, KitManifest,
        KitMcpCtx, KitMcpEntry, KitMcpFormat, KitMcpSeen, KitSeen, OWNED_NOT_IGNORED, SecretsInfo,
        cells_of, has_secrets, mask_entry, mcp_def_of, mcp_hash, mcp_targets, mcp_wanted,
        needs_sudo, parse_kit, plan_kit, plan_mcp, plugin_agents_on, secrets_of, want_link,
        with_canopy_server,
    },
    kitapply::{ApplyMcpInput, apply_kit},
    kitmcp::HostRun,
    kitscan::{see_kit, see_mcp, see_tools},
    pathx::js_trim,
    plugins::{
        OpPlan, PluginAgent, PluginCommitPreview, PluginCommitResult, PluginMachineSeen, PluginOp,
        PluginOpSpec, PluginOutcome, catalog_of, change_lines, commit_message, json_of, op_plan,
        outcome_of, parse_codex_list, plugin_id_regex, refusal, search_catalog, settings_change,
    },
    pluginscan::{
        CATALOG_TIMEOUT, OP_TIMEOUT, codex_switch, commit_settings_git, parse_commit_run,
        parse_settings_read, plain, read_settings_git, run_cli, see_plugins,
    },
    types::now_ms,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::{app::AppState, routes::param};

const INSTALL_TIMEOUT: u64 = 10 * 60_000;
const CATALOG_TTL_MS: i64 = 10 * 60_000;

const INSTALL_SCRIPT: &str = r#"ls=$SHELL; [ -n "$ls" ] || ls=sh
exec "$ls" -lc "$1" </dev/null 2>&1"#;

#[derive(Debug, Clone)]
pub struct KitError {
    pub status: StatusCode,
    pub message: String,
}

impl KitError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

#[derive(Clone)]
struct Mine {
    name: String,
    host: Option<String>,
    dev: String,
}

#[derive(Clone)]
struct MachineView {
    seen: KitSeen,
    dev: String,
    mcp: Option<KitMcpSeen>,
    ssh: bool,
    mcp_error: Option<String>,
    plugins: Option<PluginMachineSeen>,
}

struct CatalogCache {
    at: i64,
    entries: Vec<canopy_core::plugins::PluginCatalogEntry>,
}

struct KitState {
    kit: Option<KitManifest>,
    kit_gen: u64,
    last: Value,
    cells: Vec<KitCell>,
    machines: Vec<(String, KitSeen, Vec<KitAction>, String)>,
    views: HashMap<String, MachineView>,
    hashes: BTreeMap<String, String>,
    entries: HashMap<String, BTreeMap<String, KitMcpEntry>>,
    mcp_seen: HashMap<String, KitMcpSeen>,
    scan_of: HashMap<String, u64>,
    catalogs: HashMap<String, CatalogCache>,
}

impl Default for KitState {
    fn default() -> Self {
        Self {
            kit: None,
            kit_gen: 0,
            last: json!({
                "ok": false,
                "error": "not scanned yet",
                "machines": [],
                "cells": [],
            }),
            cells: Vec::new(),
            machines: Vec::new(),
            views: HashMap::new(),
            hashes: BTreeMap::new(),
            entries: HashMap::new(),
            mcp_seen: HashMap::new(),
            scan_of: HashMap::new(),
            catalogs: HashMap::new(),
        }
    }
}

/// The store's metadata as this backend sees it, as the secrets hub's info.
pub type SecretsRead =
    Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, Value> + Send + Sync>;

/// What the hub runs with beside kit.json (`KitHubDeps` in the TS). Each
/// default is this process's own: its environment, `on_host`, its host
/// home and the store this backend reads. A test builds its hub with its
/// own through `KitHub::with_deps`.
#[derive(Clone, Default)]
pub struct KitDeps {
    /// laid over each command's environment
    pub env: Vec<(String, String)>,
    /// runs each command in place of `on_host`
    pub run: Option<Arc<HostRun>>,
    /// the home `~` stands for in what the kit writes on this backend's own
    /// machine; None reads CANOPY_HOST_HOME, else HOME
    pub host_home: Option<String>,
    /// where `${env:NAME}` resolves; None is this process's environment
    pub proc_env: Option<BTreeMap<String, String>>,
    /// the store's metadata; None reads the store this backend reads
    pub secrets: Option<SecretsRead>,
}

pub struct KitHub {
    self_name: String,
    dev_root: String,
    deps: KitDeps,
    state: Mutex<KitState>,
    scans: AtomicU64,
    publishes: AtomicU64,
    machine_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn tail_lines(text: &str, n: usize) -> String {
    let trimmed = text.trim_end();
    let lines: Vec<&str> = trimmed.split('\n').collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

fn proc_env_map() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

fn host_home() -> String {
    std::env::var("CANOPY_HOST_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOME").ok())
        .unwrap_or_default()
}

fn convert_plugin_agent(a: canopy_core::kit::PluginAgent) -> PluginAgent {
    match a {
        canopy_core::kit::PluginAgent::Claude => PluginAgent::Claude,
        canopy_core::kit::PluginAgent::Codex => PluginAgent::Codex,
    }
}

impl KitHub {
    pub fn new(self_name: String, dev_root: String) -> Self {
        Self::with_deps(self_name, dev_root, KitDeps::default())
    }

    pub fn with_deps(self_name: String, dev_root: String, deps: KitDeps) -> Self {
        Self {
            self_name,
            dev_root,
            deps,
            state: Mutex::new(KitState::default()),
            scans: AtomicU64::new(0),
            publishes: AtomicU64::new(0),
            machine_locks: Mutex::new(HashMap::new()),
        }
    }

    fn machine_lock(&self, machine: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.machine_locks.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            map.entry(machine.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    pub fn info(&self) -> Value {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last
            .clone()
    }

    /// `providerAct()`'s publish: `{ ...last, loadouts }` kept and sent as a
    /// kit frame, whether or not this backend is one of kit.json's machines.
    pub fn publish_loadouts(
        &self,
        loadouts: &Value,
        events: &tokio::sync::broadcast::Sender<String>,
    ) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = st.last.as_object_mut() {
            last.insert("loadouts".into(), loadouts.clone());
        }
        let frame = json!({ "type": "kit", "kit": st.last });
        let _ = events.send(canopy_core::jsjson::stringify_compact(&frame));
    }

    #[allow(dead_code)]
    pub fn ssh_machines(&self) -> Vec<(String, String)> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(kit) = &st.kit else {
            return Vec::new();
        };
        self.mine(kit)
            .into_iter()
            .filter_map(|m| Some((m.name, m.host?)))
            .collect()
    }

    fn mine(&self, kit: &KitManifest) -> Vec<Mine> {
        let mut out = Vec::new();
        for m in &kit.machines {
            if m.backend.as_deref() == Some(self.self_name.as_str()) {
                out.push(Mine {
                    name: m.name.clone(),
                    host: None,
                    dev: self.dev_root.clone(),
                });
            } else if let (Some(ssh), Some(via), Some(dev)) = (&m.ssh, &m.via, &m.dev)
                && via == &self.self_name
            {
                out.push(Mine {
                    name: m.name.clone(),
                    host: Some(ssh.clone()),
                    dev: dev.clone(),
                });
            }
        }
        out
    }

    fn read_manifest(path: &str) -> Result<(KitManifest, Value), KitError> {
        let raw_text = std::fs::read_to_string(path).map_err(|e| {
            KitError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("kit.json: {}", bun_message(&e, "open", path)),
            )
        })?;
        let raw: Value = serde_json::from_str(&raw_text).map_err(|e| {
            KitError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("kit.json: {e}"))
        })?;
        let kit = parse_kit(&raw).map_err(|errs| {
            KitError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("kit.json: {}", errs.join("; ")),
            )
        })?;
        Ok((with_canopy_server(&kit), raw))
    }

    fn deps(&self) -> &KitDeps {
        &self.deps
    }

    fn host_home_of(d: &KitDeps) -> String {
        d.host_home.clone().unwrap_or_else(host_home)
    }

    /// The HOME a command here runs under: the deps' own, else this process's.
    fn env_home(d: &KitDeps) -> String {
        d.env
            .iter()
            .rev()
            .find(|(k, _)| k == "HOME")
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| std::env::var("HOME").unwrap_or_default())
    }

    fn claude_home(d: &KitDeps, m: &Mine) -> Option<String> {
        if m.host.is_some() {
            return None;
        }
        let host = Self::host_home_of(d);
        let mine = Self::env_home(d);
        (!host.is_empty() && host != mine).then_some(host)
    }

    fn cli_env(d: &KitDeps, m: &Mine, agent: PluginAgent) -> Vec<(String, String)> {
        let mut env = d.env.clone();
        if agent == PluginAgent::Claude
            && let Some(h) = Self::claude_home(d, m)
        {
            env.push(("HOME".into(), h));
        }
        env
    }

    pub async fn scan(&self, s: &Arc<AppState>) -> Value {
        let path = s.runs.kit.lock().unwrap_or_else(|e| e.into_inner()).clone();
        crate::loadouts::rescan(s).await;
        let loadouts =
            s.runs.loadouts.view(None).unwrap_or_else(
                || json!({ "base": [], "loadouts": [], "errors": [], "servers": [] }),
            );

        let parsed = tokio::task::spawn_blocking(move || Self::read_manifest(&path)).await;
        let (kit, _raw) = match parsed {
            Ok(Ok(pair)) => pair,
            Ok(Err(err)) => {
                let mut l = loadouts;
                if l.get("errors")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty)
                {
                    l["errors"] = json!([err.message]);
                }
                let info = json!({
                    "ok": false,
                    "error": err.message,
                    "machines": [],
                    "cells": [],
                    "loadouts": l,
                });
                {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.kit = None;
                    st.kit_gen += 1;
                    st.views.clear();
                    st.entries.clear();
                    st.mcp_seen.clear();
                    st.cells.clear();
                    st.machines.clear();
                    st.last = info.clone();
                }
                let frame = json!({ "type": "kit", "kit": info });
                let _ = s
                    .events
                    .send(canopy_core::jsjson::stringify_compact(&frame));
                return info;
            }
            Err(e) => {
                return json!({ "ok": false, "error": e.to_string(), "machines": [], "cells": [] });
            }
        };

        let mut hashes = BTreeMap::new();
        for server in &kit.mcp {
            hashes.insert(server.name.clone(), mcp_hash(&mcp_def_of(server)));
        }
        let mine = self.mine(&kit);
        let kit_gen = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.kit_gen += 1;
            st.hashes = hashes;
            st.kit = Some(kit.clone());
            st.views
                .retain(|name, _| mine.iter().any(|m| m.name == *name));
            st.kit_gen
        };

        if mine.is_empty() {
            let info = json!({
                "ok": true,
                "error": null,
                "machines": [],
                "cells": [],
                "loadouts": loadouts,
            });
            self.state.lock().unwrap_or_else(|e| e.into_inner()).last = info.clone();
            let frame = json!({ "type": "kit", "kit": info });
            let _ = s
                .events
                .send(canopy_core::jsjson::stringify_compact(&frame));
            return info;
        }

        let mut handles = Vec::new();
        for m in mine {
            let s = Arc::clone(s);
            let kit = kit.clone();
            handles.push(tokio::spawn(async move {
                s.kit.scan_one(&s, &kit, kit_gen, &m).await;
            }));
        }
        for h in handles {
            let _ = h.await;
        }
        self.info()
    }

    async fn see_plugins_of(
        d: &KitDeps,
        kit: &KitManifest,
        m: &Mine,
        seen: &KitSeen,
    ) -> Option<PluginMachineSeen> {
        let agents: Vec<PluginAgent> = plugin_agents_on(kit, &m.name)
            .into_iter()
            .map(convert_plugin_agent)
            .collect();
        if agents.is_empty() {
            return None;
        }
        let commits = kit
            .machines
            .iter()
            .any(|x| x.name == m.name && x.commits == Some(true));
        if let Some(away) = &seen.away {
            return Some(PluginMachineSeen {
                machine: m.name.clone(),
                at: seen.at,
                away: Some(away.clone()),
                shared: false,
                settings_dirty: false,
                unpushed: None,
                commits,
                agents: Vec::new(),
            });
        }
        let mut env = d.env.clone();
        if let Some(h) = Self::claude_home(d, m) {
            env.push(("KIT_CLAUDE_HOME".into(), h));
        }
        Some(
            see_plugins(
                &m.name,
                m.host.as_deref(),
                &agents,
                commits,
                &env,
                d.run.as_deref(),
                now_ms(),
            )
            .await,
        )
    }

    async fn scan_one(&self, s: &Arc<AppState>, kit: &KitManifest, kit_gen: u64, m: &Mine) {
        let n = self.scans.fetch_add(1, Ordering::SeqCst) + 1;
        let d = self.deps();
        let (env, run) = (d.env.as_slice(), d.run.as_deref());
        let mut seen = see_kit(kit, &m.name, m.host.as_deref(), &m.dev, env, run, now_ms()).await;
        if seen.away.is_none() && !kit.tools.is_empty() {
            match see_tools(kit, m.host.as_deref(), env, run).await {
                Ok(t) => {
                    seen.os = Some(t.os);
                    seen.os_like = Some(t.os_like);
                    seen.container = Some(t.container);
                    seen.tools = Some(t.tools);
                    seen.tools_error = None;
                }
                Err(err) => {
                    seen.tools_error = Some(err);
                }
            }
        }
        let (mcp, mcp_error) = if seen.away.is_some() {
            (None, None)
        } else {
            match see_mcp(kit, &m.name, m.host.as_deref(), env, run).await {
                Ok(v) => (v, None),
                Err(e) => (None, Some(e)),
            }
        };
        let plugins = Self::see_plugins_of(d, kit, m, &seen).await;
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.kit_gen != kit_gen {
                return;
            }
            if st.scan_of.get(&m.name).copied().unwrap_or(0) > n {
                return;
            }
            st.scan_of.insert(m.name.clone(), n);
            st.views.insert(
                m.name.clone(),
                MachineView {
                    seen,
                    dev: m.dev.clone(),
                    mcp,
                    ssh: m.host.is_some(),
                    mcp_error,
                    plugins,
                },
            );
        }
        self.publish(s, kit, kit_gen).await;
    }

    pub async fn republish(&self, s: &Arc<AppState>) {
        let pair = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.kit.clone().map(|k| (k, st.kit_gen))
        };
        if let Some((kit, kit_gen)) = pair {
            self.publish(s, &kit, kit_gen).await;
        }
    }

    fn home_of(d: &KitDeps, v: &MachineView) -> String {
        if v.ssh {
            v.seen.home.clone()
        } else {
            let h = Self::host_home_of(d);
            if h.is_empty() { v.seen.home.clone() } else { h }
        }
    }

    async fn publish(&self, s: &Arc<AppState>, kit: &KitManifest, kit_gen: u64) {
        let pub_n = self.publishes.fetch_add(1, Ordering::SeqCst) + 1;
        let d = self.deps();
        let secrets_val = if let Some(read) = &d.secrets {
            read().await
        } else if let Some(writer) = &s.secret_writer {
            writer.info_value().await
        } else {
            let origin = std::env::var("CANOPY_SECRETS_ORIGIN")
                .unwrap_or_else(|_| "https://canopy.beric.ca".into());
            s.secret_reader.info(&self.self_name, &origin)
        };
        let secrets: Option<SecretsInfo> = serde_json::from_value(secrets_val).ok();
        let loadouts =
            s.runs.loadouts.view(None).unwrap_or_else(
                || json!({ "base": [], "loadouts": [], "errors": [], "servers": [] }),
            );
        let env = d.proc_env.clone().unwrap_or_else(proc_env_map);
        let info = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.kit_gen != kit_gen || self.publishes.load(Ordering::SeqCst) != pub_n {
                return;
            }
            let mine = self.mine(kit);
            let vs: Vec<MachineView> = mine
                .iter()
                .filter_map(|m| st.views.get(&m.name).cloned())
                .collect();
            let hashes = st.hashes.clone();
            let mut machines_json = Vec::new();
            let mut machines_data = Vec::new();
            let mut ctxs: Vec<Option<KitMcpCtx>> = Vec::with_capacity(vs.len());
            for v in &vs {
                let home = Self::home_of(d, v);
                let ctx = v.mcp.as_ref().map(|mcp| KitMcpCtx {
                    mcp: mcp.clone(),
                    hashes: hashes.clone(),
                    secrets: secrets.clone(),
                    home: home.clone(),
                    env: env.clone(),
                });
                if let Some(c) = &ctx {
                    let planned = plan_mcp(kit, &v.seen, c);
                    st.entries.insert(v.seen.machine.clone(), planned.entries);
                    st.mcp_seen.insert(v.seen.machine.clone(), c.mcp.clone());
                } else {
                    st.entries.remove(&v.seen.machine);
                    st.mcp_seen.remove(&v.seen.machine);
                }
                let plan = plan_kit(kit, &v.seen, &v.dev, ctx.as_ref());
                machines_json.push(json!({
                    "machine": v.seen.machine,
                    "seen": v.seen,
                    "plan": plan,
                    "home": home,
                }));
                machines_data.push((v.seen.machine.clone(), v.seen.clone(), plan, home));
                ctxs.push(ctx);
            }
            let cell_views: Vec<CellView<'_>> = vs
                .iter()
                .zip(ctxs.iter())
                .map(|(v, c)| CellView {
                    seen: &v.seen,
                    dev: &v.dev,
                    ctx: c.as_ref(),
                    mcp_error: v.mcp_error.as_deref(),
                })
                .collect();
            let cells = cells_of(kit, &cell_views);
            let mcp_views: Vec<Value> = kit
                .mcp
                .iter()
                .filter(|srv| has_secrets(srv))
                .map(|srv| {
                    let on: Vec<String> = kit
                        .machines
                        .iter()
                        .filter(|m| {
                            mcp_targets(kit, &m.name)
                                .iter()
                                .any(|(t, _)| mcp_wanted(srv, &t.agent, &m.name))
                        })
                        .map(|m| m.name.clone())
                        .collect();
                    let sec = secrets_of(srv);
                    json!({
                        "name": srv.name,
                        "def": mcp_def_of(srv),
                        "hash": hashes.get(&srv.name).cloned().unwrap_or_default(),
                        "env": sec.env,
                        "headers": sec.headers,
                        "machines": on,
                    })
                })
                .collect();
            let mut out = json!({
                "ok": true,
                "error": null,
                "machines": machines_json,
                "cells": cells,
                "mcp": mcp_views,
                "loadouts": loadouts,
            });
            if !kit.plugins.is_empty() {
                let plugins: Vec<&PluginMachineSeen> =
                    vs.iter().filter_map(|v| v.plugins.as_ref()).collect();
                out["plugins"] = json!(plugins);
            }
            st.cells = cells;
            st.machines = machines_data;
            st.last = out.clone();
            out
        };
        let frame = json!({ "type": "kit", "kit": info });
        let _ = s
            .events
            .send(canopy_core::jsjson::stringify_compact(&frame));
    }

    fn reach(
        &self,
        machine: &str,
    ) -> Result<(KitManifest, u64, KitSeen, Vec<KitAction>, Mine), KitError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(kit) = st.kit.clone() else {
            let err = st
                .last
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("kit.json not read");
            return Err(KitError::new(StatusCode::CONFLICT, err));
        };
        let Some((_, seen, plan, _)) = st
            .machines
            .iter()
            .find(|(n, _, _, _)| n == machine)
            .cloned()
        else {
            return Err(KitError::new(
                StatusCode::BAD_REQUEST,
                format!("not a machine this backend reaches: {machine}"),
            ));
        };
        if let Some(away) = &seen.away {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("{machine} is away: {away}"),
            ));
        }
        let Some(m) = self.mine(&kit).into_iter().find(|m| m.name == machine) else {
            return Err(KitError::new(
                StatusCode::BAD_REQUEST,
                format!("not a machine this backend reaches: {machine}"),
            ));
        };
        Ok((kit, st.kit_gen, seen, plan, m))
    }

    async fn execute(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        todo: &[KitAction],
    ) -> Result<KitApplyResult, KitError> {
        let (kit, _gen, seen, _, m) = self.reach(machine)?;
        let (mcp_seen, entries) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.views.get(machine).and_then(|v| v.mcp.clone()),
                st.entries.get(machine).cloned().unwrap_or_default(),
            )
        };
        let formats: HashMap<String, KitMcpFormat> = mcp_targets(&kit, machine)
            .into_iter()
            .map(|(t, mcp)| (t.agent.clone(), mcp.format))
            .collect();
        let mcp_input = mcp_seen.as_ref().map(|ms| ApplyMcpInput {
            seen: ms,
            entries: &entries,
            formats: &formats,
        });
        let d = self.deps();
        let res = apply_kit(
            &seen,
            m.host.as_deref(),
            todo,
            &d.env,
            d.run.as_deref(),
            mcp_input,
        )
        .await;
        let (now_kit, now_gen) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.kit.clone().unwrap_or(kit), st.kit_gen)
        };
        let target_m = self
            .mine(&now_kit)
            .into_iter()
            .find(|x| x.name == machine)
            .unwrap_or(m);
        self.scan_one(s, &now_kit, now_gen, &target_m).await;
        Ok(res)
    }

    pub async fn apply(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        actions: Option<Vec<KitAction>>,
        dry_run: bool,
    ) -> Result<KitApplyResult, KitError> {
        let lock = self.machine_lock(machine);
        let _guard = lock.lock().await;
        let (_, _, _, plan, _) = self.reach(machine)?;
        let todo = if let Some(requested) = actions {
            let planned: HashSet<String> = plan
                .iter()
                .filter_map(|a| serde_json::to_string(a).ok())
                .collect();
            if !requested
                .iter()
                .all(|a| serde_json::to_string(a).is_ok_and(|s| planned.contains(&s)))
            {
                return Err(KitError::new(
                    StatusCode::CONFLICT,
                    "an action is not in the current plan; rescan first",
                ));
            }
            requested
        } else {
            plan
        };
        if dry_run {
            return Ok(KitApplyResult {
                machine: machine.to_string(),
                done: todo,
                failed: Vec::new(),
            });
        }
        self.execute(s, machine, &todo).await
    }

    pub fn preview(&self, machine: &str, agent: &str, name: &str) -> Result<Value, KitError> {
        self.reach(machine)?;
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = st.cells.iter().find(|c| {
            c.kind == Some(KitCellKind::Mcp)
                && c.machine == machine
                && c.agent == agent
                && c.skill == name
        }) else {
            return Err(KitError::new(
                StatusCode::NOT_FOUND,
                format!("no server {name} for {agent} on {machine}"),
            ));
        };
        let have = st
            .mcp_seen
            .get(machine)
            .and_then(|ms| ms.files.iter().find(|f| f.agent == agent))
            .and_then(|f| f.entries.as_ref())
            .and_then(|e| e.get(name))
            .map(mask_entry);
        let want = st
            .entries
            .get(machine)
            .and_then(|m| m.get(&format!("{agent}/{name}")))
            .map(mask_entry);
        Ok(json!({
            "state": c.state,
            "why": c.why,
            "have": have,
            "want": want,
        }))
    }

    pub async fn adopt(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        agent: &str,
        names: Option<Vec<String>>,
    ) -> Result<KitApplyResult, KitError> {
        let lock = self.machine_lock(machine);
        let _guard = lock.lock().await;
        self.reach(machine)?;
        let pick: Vec<String> = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st
                .views
                .get(machine)
                .and_then(|v| v.mcp.as_ref())
                .and_then(|m| m.owned_ignored)
                == Some(false)
            {
                return Err(KitError::new(
                    StatusCode::CONFLICT,
                    format!(
                        "adopt keeps the hand-made entry in ~/.claude/.canopy-kit-mcp.json, and {OWNED_NOT_IGNORED}"
                    ),
                ));
            }
            let raw_pick: Vec<String> = match names {
                Some(ns) => ns,
                None => st
                    .cells
                    .iter()
                    .filter(|c| {
                        c.kind == Some(KitCellKind::Mcp)
                            && c.machine == machine
                            && c.agent == agent
                            && c.state == KitCellState::Adoptable
                    })
                    .map(|c| c.skill.clone())
                    .collect(),
            };
            let mut seen = HashSet::new();
            let dedup: Vec<String> = raw_pick
                .into_iter()
                .filter(|n| seen.insert(n.clone()))
                .collect();
            if dedup.is_empty() {
                return Err(KitError::new(
                    StatusCode::CONFLICT,
                    format!("nothing to adopt for {agent} on {machine}"),
                ));
            }
            for n in &dedup {
                let cell = st.cells.iter().find(|c| {
                    c.kind == Some(KitCellKind::Mcp)
                        && c.machine == machine
                        && c.agent == agent
                        && c.skill == *n
                });
                if cell.is_none_or(|c| c.state != KitCellState::Adoptable) {
                    let why = match cell {
                        Some(c) if !c.why.is_empty() => c.why.clone(),
                        Some(c) => serde_json::to_value(c.state)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_string))
                            .unwrap_or_else(|| "not adoptable".into()),
                        None => "the kit has no such server here".into(),
                    };
                    return Err(KitError::new(
                        StatusCode::CONFLICT,
                        format!("{n} cannot be adopted: {why}"),
                    ));
                }
            }
            dedup
        };
        let todo: Vec<KitAction> = pick
            .into_iter()
            .map(|name| KitAction::McpAdopt {
                agent: agent.to_string(),
                name,
            })
            .collect();
        self.execute(s, machine, &todo).await
    }

    pub async fn restore(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        agent: &str,
        name: &str,
    ) -> Result<KitApplyResult, KitError> {
        let lock = self.machine_lock(machine);
        let _guard = lock.lock().await;
        self.reach(machine)?;
        let can_restore = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.cells.iter().any(|c| {
                c.kind == Some(KitCellKind::Mcp)
                    && c.machine == machine
                    && c.agent == agent
                    && c.skill == name
                    && c.restore == Some(true)
            })
        };
        if !can_restore {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("canopy keeps no hand-made {name} for {agent} on {machine}"),
            ));
        }
        self.execute(
            s,
            machine,
            &[KitAction::McpRestore {
                agent: agent.to_string(),
                name: name.to_string(),
            }],
        )
        .await
    }

    pub async fn adopt_skill(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        agent: &str,
        name: &str,
    ) -> Result<KitApplyResult, KitError> {
        let lock = self.machine_lock(machine);
        let _guard = lock.lock().await;
        let (kit, _, seen, _, m) = self.reach(machine)?;
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let cell = st.cells.iter().find(|c| {
                c.kind.is_none() && c.machine == machine && c.agent == agent && c.skill == name
            });
            if cell.is_none_or(|c| c.state != KitCellState::Adoptable) {
                let why = match cell {
                    Some(c) if !c.why.is_empty() => c.why.clone(),
                    Some(c) => serde_json::to_value(c.state)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_else(|| "not adoptable".into()),
                    None => "the kit has no such skill there".into(),
                };
                return Err(KitError::new(
                    StatusCode::CONFLICT,
                    format!("{name} cannot be adopted for {agent} on {machine}: {why}"),
                ));
            }
        }
        let Some(t) = seen.targets.iter().find(|t| t.agent == agent) else {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("{agent} is not a target on {machine}"),
            ));
        };
        let link = want_link(&kit, &seen, t, name, &m.dev);
        self.execute(
            s,
            machine,
            &[KitAction::SkillAdopt {
                agent: agent.to_string(),
                name: name.to_string(),
                link,
            }],
        )
        .await
    }

    pub async fn restore_skill(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        agent: &str,
        name: &str,
    ) -> Result<KitApplyResult, KitError> {
        let lock = self.machine_lock(machine);
        let _guard = lock.lock().await;
        self.reach(machine)?;
        let can_restore = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.cells.iter().any(|c| {
                c.kind.is_none()
                    && c.machine == machine
                    && c.agent == agent
                    && c.skill == name
                    && c.restore == Some(true)
            })
        };
        if !can_restore {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("canopy keeps no hand-made {name} for {agent} on {machine}"),
            ));
        }
        self.execute(
            s,
            machine,
            &[KitAction::SkillRestore {
                agent: agent.to_string(),
                name: name.to_string(),
            }],
        )
        .await
    }

    pub async fn install_tool(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        tool: &str,
        line: &str,
    ) -> Result<Value, KitError> {
        let lock = self.machine_lock(machine);
        let _guard = lock.lock().await;
        let (kit, _, _, _, m) = self.reach(machine)?;
        if !kit.tools.iter().any(|t| t.name == tool) {
            return Err(KitError::new(
                StatusCode::NOT_FOUND,
                format!("{tool} is not a tool kit.json lists"),
            ));
        }
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let cell = st.cells.iter().find(|c| {
                c.kind == Some(KitCellKind::Tool) && c.machine == machine && c.skill == tool
            });
            let Some(c) = cell.filter(|c| c.state == KitCellState::Missing && c.install.is_some())
            else {
                let why = match cell {
                    Some(c) if !c.why.is_empty() => c.why.clone(),
                    Some(c) => serde_json::to_value(c.state)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default(),
                    None => "not checked yet".into(),
                };
                return Err(KitError::new(
                    StatusCode::CONFLICT,
                    format!("{tool} on {machine} has nothing to install: {why}"),
                ));
            };
            if c.container == Some(true) {
                return Err(KitError::new(
                    StatusCode::CONFLICT,
                    format!(
                        "{machine} checks its tools in canopy's container, where an install would be gone at the next recreate; add {tool} to the image"
                    ),
                ));
            }
            let install = c.install.as_deref().unwrap_or("");
            if c.sudo == Some(true) || needs_sudo(install) {
                return Err(KitError::new(
                    StatusCode::CONFLICT,
                    format!(
                        "{tool}'s install line uses sudo, which cannot prompt over a non-interactive ssh; run it in a terminal on {machine}"
                    ),
                ));
            }
            if install != line {
                return Err(KitError::new(
                    StatusCode::CONFLICT,
                    format!(
                        "{tool}'s install line has changed since it was shown; look at it again"
                    ),
                ));
            }
        }
        let d = self.deps();
        let cmd: Vec<String> = ["sh", "-c", INSTALL_SCRIPT, "kit-install", line]
            .into_iter()
            .map(str::to_string)
            .collect();
        let opts = ExecOptions {
            env: d.env.clone(),
            timeout_ms: Some(INSTALL_TIMEOUT),
            ..Default::default()
        };
        let r = match &d.run {
            Some(run) => run(m.host.clone(), cmd, opts).await,
            None => on_host(m.host.as_deref(), &cmd, &opts).await,
        };
        let (now_kit, now_gen) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.kit.clone().unwrap_or(kit), st.kit_gen)
        };
        let target_m = self
            .mine(&now_kit)
            .into_iter()
            .find(|x| x.name == machine)
            .unwrap_or(m);
        self.scan_one(s, &now_kit, now_gen, &target_m).await;
        Ok(json!({
            "machine": machine,
            "tool": tool,
            "code": r.code,
            "output": tail_lines(&format!("{}{}", r.stdout, r.stderr), 40),
        }))
    }

    fn plugins_of(
        &self,
        machine: &str,
        agent: PluginAgent,
    ) -> Result<(KitManifest, Mine, PluginMachineSeen, String), KitError> {
        let (kit, _, _, _, m) = self.reach(machine)?;
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ps) = st.views.get(machine).and_then(|v| v.plugins.clone()) else {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!(
                    "the kit reads no plugins on {machine}; kit.json's plugins names the agents"
                ),
            ));
        };
        if let Some(away) = &ps.away {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("{machine} is away: {away}"),
            ));
        }
        let Some(path) = ps
            .agents
            .iter()
            .find(|a| a.agent == agent)
            .and_then(|a| a.path.clone())
        else {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!(
                    "{agent} is not installed on {machine}, or the kit does not read its plugins there"
                ),
            ));
        };
        Ok((kit, m, ps, path))
    }

    pub async fn plugin_op(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        spec: PluginOpSpec,
    ) -> Result<Value, KitError> {
        let lock = self.machine_lock(machine);
        let _guard = lock.lock().await;
        let (_, _, seen, _, _) = self.reach(machine)?;
        let kit_path = s.runs.kit.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (kit, _) = tokio::task::spawn_blocking(move || Self::read_manifest(&kit_path))
            .await
            .map_err(|e| KitError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
        let Some(m) = self.mine(&kit).into_iter().find(|x| x.name == machine) else {
            return Err(KitError::new(
                StatusCode::BAD_REQUEST,
                format!("not a machine this backend reaches: {machine}"),
            ));
        };
        let plan = op_plan(&spec).map_err(|e| KitError::new(StatusCode::BAD_REQUEST, e))?;
        let d = self.deps();
        let Some(ps) = Self::see_plugins_of(d, &kit, &m, &seen).await else {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!(
                    "the kit reads no plugins on {machine}; kit.json's plugins names the agents"
                ),
            ));
        };
        if let Some(away) = &ps.away {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("{machine} is away: {away}"),
            ));
        }
        let Some(path) = ps
            .agents
            .iter()
            .find(|a| a.agent == spec.agent)
            .and_then(|a| a.path.clone())
        else {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!(
                    "{} is not installed on {machine}, or the kit does not read its plugins there",
                    spec.agent
                ),
            ));
        };
        let committers: Vec<String> = kit
            .machines
            .iter()
            .filter(|x| x.commits == Some(true))
            .map(|x| x.name.clone())
            .collect();
        let committer_refs: Vec<&str> = committers.iter().map(String::as_str).collect();
        if let Some(why) = refusal(&ps, &spec, &committer_refs) {
            return Err(KitError::new(StatusCode::CONFLICT, why));
        }
        let out = match plan {
            OpPlan::Config { id, on } => self.switch_codex(d, &m, &path, &id, on).await,
            OpPlan::Cli { args } => {
                let env = Self::cli_env(d, &m, spec.agent);
                let r = run_cli(
                    m.host.as_deref(),
                    &path,
                    &args,
                    &env,
                    OP_TIMEOUT,
                    d.run.as_deref(),
                )
                .await;
                outcome_of(spec.agent, r.code, &r.stdout, &r.stderr)
            }
        };
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prefix = format!("{machine}/");
            st.catalogs.retain(|k, _| !k.starts_with(&prefix));
        }
        let (now_kit, now_gen) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.kit.clone().unwrap_or(kit), st.kit_gen)
        };
        let target_m = self
            .mine(&now_kit)
            .into_iter()
            .find(|x| x.name == machine)
            .unwrap_or(m);
        self.scan_one(s, &now_kit, now_gen, &target_m).await;

        let mut merged = serde_json::to_value(&out).unwrap_or_else(|_| json!({}));
        if let Some(obj) = merged.as_object_mut() {
            obj.insert("machine".into(), Value::String(machine.to_string()));
            obj.insert("agent".into(), json!(spec.agent));
            obj.insert("op".into(), json!(spec.op));
        }
        Ok(merged)
    }

    async fn switch_codex(
        &self,
        d: &KitDeps,
        m: &Mine,
        path: &str,
        id: &str,
        on: bool,
    ) -> PluginOutcome {
        let (env, run) = (d.env.as_slice(), d.run.as_deref());
        let word = if on { "on" } else { "off" };
        let set = codex_switch(
            m.host.as_deref(),
            &["set".into(), id.into(), on.to_string()],
            env,
            run,
        )
        .await;
        let said = js_trim(&set.stdout).split('\n').next().unwrap_or("");
        if set.code == 7 {
            return PluginOutcome::Ok {
                message: format!("{id} is already {word} in config.toml"),
            };
        }
        if set.code != 0 {
            let err_first = js_trim(&set.stderr).split('\n').next().unwrap_or("");
            let msg = if !said.is_empty() {
                said.to_string()
            } else if !err_first.is_empty() {
                err_first.to_string()
            } else {
                format!("the switch exited {}", set.code)
            };
            return PluginOutcome::Failed { message: msg };
        }
        let sum = said.strip_prefix("S\t").unwrap_or("");
        let list = run_cli(
            m.host.as_deref(),
            path,
            &["plugin".into(), "list".into(), "--json".into()],
            env,
            OP_TIMEOUT,
            run,
        )
        .await;
        let listed = if list.code == 0 {
            json_of(&list.stdout)
                .as_ref()
                .and_then(parse_codex_list)
                .and_then(|ps| ps.into_iter().find(|p| p.id == id))
        } else {
            None
        };
        if listed.as_ref().is_some_and(|p| p.enabled == on) {
            let _ = codex_switch(m.host.as_deref(), &["keep".into()], env, run).await;
            return PluginOutcome::Ok {
                message: format!("turned {word} in config.toml"),
            };
        }
        let undo = codex_switch(m.host.as_deref(), &["undo".into(), sum.into()], env, run).await;
        let seen = if list.code != 0 {
            let err_first = js_trim(&list.stderr).split('\n').next().unwrap_or("");
            let why = if !err_first.is_empty() {
                err_first.to_string()
            } else {
                format!("exited {}", list.code)
            };
            format!("codex plugin list failed after the edit ({why})")
        } else {
            let state_word = match listed {
                Some(p) if p.enabled => "on",
                Some(_) => "off",
                None => "nowhere",
            };
            format!("codex still lists {id} {state_word} after the edit")
        };
        let undo_msg = if undo.code == 0 {
            "config.toml is back as it was".into()
        } else {
            let u = js_trim(&undo.stdout);
            if u.is_empty() {
                "config.toml could not be put back".into()
            } else {
                u.to_string()
            }
        };
        PluginOutcome::Failed {
            message: format!("{seen}; {undo_msg}"),
        }
    }

    fn committing(&self, machine: &str) -> Result<Mine, KitError> {
        let (_, _, _, _, m) = self.reach(machine)?;
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ps) = st.views.get(machine).and_then(|v| v.plugins.as_ref()) else {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!(
                    "the kit reads no plugins on {machine}; kit.json's plugins names the agents"
                ),
            ));
        };
        if let Some(away) = &ps.away {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("{machine} is away: {away}"),
            ));
        }
        if !ps.commits {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!(
                    "kit.json does not mark {machine} as the machine dotclaude is committed on (machines.{machine}.commits)"
                ),
            ));
        }
        if !ps.shared {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("{machine}'s settings.json is not dotclaude's shared file"),
            ));
        }
        Ok(m)
    }

    async fn read_commit(&self, machine: &str, m: &Mine) -> Result<PluginCommitPreview, KitError> {
        let d = self.deps();
        let r = read_settings_git(m.host.as_deref(), &d.env, d.run.as_deref()).await;
        if r.code != 0 {
            let first_out = js_trim(&r.stdout).split('\n').next().unwrap_or("");
            let first_err = js_trim(&r.stderr).split('\n').next().unwrap_or("");
            let why = if !first_out.is_empty() {
                first_out.to_string()
            } else if !first_err.is_empty() {
                first_err.to_string()
            } else {
                format!("the read exited {}", r.code)
            };
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("{machine}: {why}"),
            ));
        }
        let g = parse_settings_read(&r.stdout);
        if !g.dirty {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                format!("{machine}'s settings.json has nothing to commit"),
            ));
        }
        let change = settings_change(&g.head, &g.work);
        let message = commit_message(&change, machine);
        Ok(PluginCommitPreview {
            machine: machine.to_string(),
            sha: g.sha,
            branch: g.branch,
            change,
            message,
        })
    }

    pub async fn commit_preview(&self, machine: &str) -> Result<Value, KitError> {
        let m = self.committing(machine)?;
        let p = self.read_commit(machine, &m).await?;
        let lines = change_lines(&p.change);
        let mut out = serde_json::to_value(&p).unwrap_or_else(|_| json!({}));
        out["lines"] = json!(lines);
        Ok(out)
    }

    pub async fn commit_settings(
        &self,
        s: &Arc<AppState>,
        machine: &str,
        sha: &str,
    ) -> Result<PluginCommitResult, KitError> {
        let lock = self.machine_lock(machine);
        let _guard = lock.lock().await;
        let m = self.committing(machine)?;
        let p = self.read_commit(machine, &m).await?;
        if p.sha != sha {
            return Err(KitError::new(
                StatusCode::CONFLICT,
                "settings.json changed since it was shown; look at it again",
            ));
        }
        let d = self.deps();
        let r =
            commit_settings_git(m.host.as_deref(), sha, &p.message, &d.env, d.run.as_deref()).await;
        let c = parse_commit_run(&r.stdout);
        let pair = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.kit.clone().map(|k| (k, st.kit_gen))
        };
        if let Some((kit, kit_gen)) = pair {
            let target_m = self
                .mine(&kit)
                .into_iter()
                .find(|x| x.name == machine)
                .unwrap_or(m);
            self.scan_one(s, &kit, kit_gen, &target_m).await;
        }
        let Some(commit) = c.commit else {
            let err_first = js_trim(&r.stderr).split('\n').next().unwrap_or("");
            let msg = c.error.unwrap_or_else(|| {
                if !err_first.is_empty() {
                    err_first.to_string()
                } else {
                    format!("the commit exited {}", r.code)
                }
            });
            return Ok(PluginCommitResult::Failed {
                machine: machine.to_string(),
                message: msg,
            });
        };
        if c.pushed {
            return Ok(PluginCommitResult::Pushed {
                machine: machine.to_string(),
                message: format!("committed {commit} and pushed"),
                commit,
            });
        }
        let why = if c.push_error.is_empty() {
            "git gave no reason"
        } else {
            &c.push_error
        };
        Ok(PluginCommitResult::Committed {
            machine: machine.to_string(),
            message: format!("committed {commit} on {machine}; the push failed: {why}"),
            commit,
        })
    }

    pub async fn catalog(
        &self,
        machine: &str,
        agent: PluginAgent,
        q: &str,
        limit: usize,
        fresh: bool,
    ) -> Result<Value, KitError> {
        let (_, m, _, path) = self.plugins_of(machine, agent)?;
        let key = format!("{machine}/{}", agent.as_str());
        let now = now_ms();
        let cached = if !fresh {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.catalogs
                .get(&key)
                .filter(|c| now - c.at <= CATALOG_TTL_MS)
                .map(|c| c.entries.clone())
        } else {
            None
        };
        let entries = match cached {
            Some(e) => e,
            None => {
                let d = self.deps();
                let env = Self::cli_env(d, &m, agent);
                let r = run_cli(
                    m.host.as_deref(),
                    &path,
                    &[
                        "plugin".into(),
                        "list".into(),
                        "--json".into(),
                        "--available".into(),
                    ],
                    &env,
                    CATALOG_TIMEOUT,
                    d.run.as_deref(),
                )
                .await;
                if r.code != 0 {
                    let err_first = js_trim(&r.stderr).split('\n').next().unwrap_or("");
                    let why = if !err_first.is_empty() {
                        err_first.to_string()
                    } else {
                        format!("exited {}", r.code)
                    };
                    return Err(KitError::new(
                        StatusCode::BAD_GATEWAY,
                        format!("{agent} plugin list on {machine}: {why}"),
                    ));
                }
                let entries = json_of(&r.stdout)
                    .map(|v| catalog_of(agent, &v))
                    .unwrap_or_default();
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .catalogs
                    .insert(
                        key,
                        CatalogCache {
                            at: now,
                            entries: entries.clone(),
                        },
                    );
                entries
            }
        };
        let search = search_catalog(&entries, q, limit);
        Ok(json!({
            "machine": machine,
            "agent": agent,
            "total": search.total,
            "entries": search.entries,
        }))
    }

    pub async fn details(
        &self,
        machine: &str,
        agent: PluginAgent,
        id: &str,
    ) -> Result<Value, KitError> {
        if agent != PluginAgent::Claude {
            return Err(KitError::new(
                StatusCode::BAD_REQUEST,
                format!("{agent} has no plugin details command"),
            ));
        }
        if !plugin_id_regex().is_match(id) {
            return Err(KitError::new(
                StatusCode::BAD_REQUEST,
                "a plugin is named name@marketplace",
            ));
        }
        let (_, m, _, path) = self.plugins_of(machine, agent)?;
        let d = self.deps();
        let env = Self::cli_env(d, &m, agent);
        let r = run_cli(
            m.host.as_deref(),
            &path,
            &["plugin".into(), "details".into(), id.into()],
            &env,
            60_000,
            d.run.as_deref(),
        )
        .await;
        let text = plain(&r.stdout).trim_end().to_string();
        if text.is_empty() {
            let err_plain = plain(&r.stderr);
            let err_first = js_trim(&err_plain).split('\n').next().unwrap_or("");
            let msg = if !err_first.is_empty() {
                err_first.to_string()
            } else {
                format!("claude plugin details exited {}", r.code)
            };
            return Err(KitError::new(StatusCode::BAD_GATEWAY, msg));
        }
        Ok(json!({ "text": text }))
    }
}

fn kit_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}

fn kit_res<T: serde::Serialize>(res: Result<T, KitError>) -> Response {
    match res {
        Ok(v) => kit_json(StatusCode::OK, json!(v)),
        Err(e) => kit_json(e.status, json!({ "error": e.message })),
    }
}

pub(crate) fn start(state: &Arc<AppState>) {
    let s = Arc::clone(state);
    let mut rx = state.events.subscribe();
    tokio::spawn(async move {
        let _ = s.kit.scan(&s).await;
        loop {
            match rx.recv().await {
                Ok(raw) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw)
                        && v.get("type").and_then(Value::as_str) == Some("secrets")
                    {
                        s.kit.republish(&s).await;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    s.kit.republish(&s).await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    use crate::routes::not_found;
    Router::new()
        .route("/api/kit", get(get_kit).fallback(not_found))
        .route("/api/kit/scan", post(post_scan).fallback(not_found))
        .route("/api/kit/apply", post(post_apply).fallback(not_found))
        .route("/api/kit/preview", get(get_preview).fallback(not_found))
        .route("/api/kit/adopt", post(post_adopt).fallback(not_found))
        .route("/api/kit/restore", post(post_restore).fallback(not_found))
        .route(
            "/api/kit/skill-adopt",
            post(post_skill_adopt).fallback(not_found),
        )
        .route(
            "/api/kit/skill-restore",
            post(post_skill_restore).fallback(not_found),
        )
        .route("/api/kit/install", post(post_install).fallback(not_found))
        .route("/api/kit/plugins", post(post_plugins).fallback(not_found))
        .route(
            "/api/kit/plugins/commit",
            get(get_plugins_commit)
                .post(post_plugins_commit)
                .fallback(not_found),
        )
        .route(
            "/api/kit/plugins/catalog",
            get(get_plugins_catalog).fallback(not_found),
        )
        .route(
            "/api/kit/plugins/details",
            get(get_plugins_details).fallback(not_found),
        )
}

async fn get_kit(State(s): State<Arc<AppState>>) -> Response {
    let info = s.kit.info();
    if info.get("error").and_then(Value::as_str) == Some("not scanned yet") {
        let path = s.runs.kit.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Err(e) = std::fs::metadata(&path)
            && e.kind() == std::io::ErrorKind::NotFound
        {
            let error = format!("kit.json: ENOENT: no such file or directory, open '{path}'");
            return kit_json(
                StatusCode::OK,
                json!({
                    "ok": false,
                    "error": error,
                    "machines": [],
                    "cells": [],
                    "loadouts": { "base": [], "loadouts": [], "errors": [error], "servers": [] },
                }),
            );
        }
    }
    kit_json(StatusCode::OK, info)
}

async fn post_scan(State(s): State<Arc<AppState>>) -> Response {
    kit_json(StatusCode::OK, s.kit.scan(&s).await)
}

async fn post_apply(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let Some(machine) = b.get("machine").and_then(Value::as_str) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine is required" }),
        );
    };
    let actions = b.get("actions").and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(|v| serde_json::from_value::<KitAction>(v.clone()).ok())
            .collect::<Vec<_>>()
    });
    let dry_run = b.get("dryRun").and_then(Value::as_bool) == Some(true);
    kit_res(s.kit.apply(&s, machine, actions, dry_run).await)
}

async fn get_preview(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let machine = param(&uri, "machine").unwrap_or_default();
    let agent = param(&uri, "agent").unwrap_or_default();
    let name = param(&uri, "name").unwrap_or_default();
    kit_res(s.kit.preview(&machine, &agent, &name))
}

async fn post_adopt(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let (Some(machine), Some(agent)) = (
        b.get("machine").and_then(Value::as_str),
        b.get("agent").and_then(Value::as_str),
    ) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine and agent are required" }),
        );
    };
    let names = match b.get("names") {
        None => None,
        Some(Value::Array(arr)) if arr.iter().all(Value::is_string) => Some(
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
        ),
        Some(_) => {
            return kit_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "names must be a list of server names" }),
            );
        }
    };
    kit_res(s.kit.adopt(&s, machine, agent, names).await)
}

async fn post_restore(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let (Some(machine), Some(agent)) = (
        b.get("machine").and_then(Value::as_str),
        b.get("agent").and_then(Value::as_str),
    ) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine and agent are required" }),
        );
    };
    let Some(name) = b.get("name").and_then(Value::as_str) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "name is required" }),
        );
    };
    kit_res(s.kit.restore(&s, machine, agent, name).await)
}

async fn post_skill_adopt(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let (Some(machine), Some(agent), Some(name)) = (
        b.get("machine").and_then(Value::as_str),
        b.get("agent").and_then(Value::as_str),
        b.get("name").and_then(Value::as_str),
    ) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine, agent and name are required" }),
        );
    };
    kit_res(s.kit.adopt_skill(&s, machine, agent, name).await)
}

async fn post_skill_restore(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let (Some(machine), Some(agent), Some(name)) = (
        b.get("machine").and_then(Value::as_str),
        b.get("agent").and_then(Value::as_str),
        b.get("name").and_then(Value::as_str),
    ) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine, agent and name are required" }),
        );
    };
    kit_res(s.kit.restore_skill(&s, machine, agent, name).await)
}

async fn post_install(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let (Some(machine), Some(tool), Some(line)) = (
        b.get("machine").and_then(Value::as_str),
        b.get("tool").and_then(Value::as_str),
        b.get("line").and_then(Value::as_str),
    ) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine, tool and line are required" }),
        );
    };
    kit_res(s.kit.install_tool(&s, machine, tool, line).await)
}

async fn post_plugins(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let machine = b.get("machine").and_then(Value::as_str);
    let agent = b
        .get("agent")
        .and_then(Value::as_str)
        .and_then(PluginAgent::parse);
    let op = b
        .get("op")
        .and_then(|v| serde_json::from_value::<PluginOp>(v.clone()).ok());
    let (Some(machine), Some(agent), Some(op)) = (machine, agent, op) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine, agent (claude or codex) and op are required" }),
        );
    };
    let opt = |k: &str| b.get(k).and_then(Value::as_str).map(str::to_string);
    let spec = PluginOpSpec {
        agent,
        op,
        id: opt("id"),
        source: opt("source"),
        name: opt("name"),
        accept: opt("accept"),
    };
    kit_res(s.kit.plugin_op(&s, machine, spec).await)
}

async fn get_plugins_commit(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let Some(machine) = param(&uri, "machine").filter(|m| !m.is_empty()) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine is required" }),
        );
    };
    kit_res(s.kit.commit_preview(&machine).await)
}

async fn post_plugins_commit(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    let b: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let machine = b.get("machine").and_then(Value::as_str);
    let sha = b.get("sha").and_then(Value::as_str).filter(|s| {
        (40..=64).contains(&s.len())
            && s.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    });
    let (Some(machine), Some(sha)) = (machine, sha) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine and the sha the preview gave are required" }),
        );
    };
    kit_res(s.kit.commit_settings(&s, machine, sha).await)
}

async fn get_plugins_catalog(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let machine = param(&uri, "machine").filter(|m| !m.is_empty());
    let agent = param(&uri, "agent").and_then(|a| PluginAgent::parse(&a));
    let (Some(machine), Some(agent)) = (machine, agent) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine and agent (claude or codex) are required" }),
        );
    };
    let q = param(&uri, "q").unwrap_or_default();
    let limit = param(&uri, "limit")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(50)
        .clamp(1, 200);
    let fresh = param(&uri, "fresh").as_deref() == Some("1");
    kit_res(s.kit.catalog(&machine, agent, &q, limit, fresh).await)
}

async fn get_plugins_details(State(s): State<Arc<AppState>>, uri: Uri) -> Response {
    let machine = param(&uri, "machine").filter(|m| !m.is_empty());
    let agent = param(&uri, "agent").and_then(|a| PluginAgent::parse(&a));
    let (Some(machine), Some(agent)) = (machine, agent) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "machine and agent (claude or codex) are required" }),
        );
    };
    let id = param(&uri, "id").unwrap_or_default();
    kit_res(s.kit.details(&machine, agent, &id).await)
}

#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod testkit;
#[cfg(test)]
mod tests;
