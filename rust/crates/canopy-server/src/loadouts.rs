//! kit.json's loadouts and providers on this backend (FR-065, FR-069): the
//! loadouts half of the Bun server's kit hub (server/kit.ts `doScan`,
//! `syncProviders`, `machineName`, `providerRefusal`, `runEntry`) and the
//! providers folder's sync (server/providers.ts `ProviderSync.sync`).
//!
//! A scan reads kit.json, parses it (`kit::parse_kit`, `with_canopy_server`,
//! `loadout::parse_loadouts`), lists the kit's servers with whether a run
//! here would get each, and brings `<config dir>/providers/<id>.json` in
//! step with the kit's `providers` block, recording what it wrote in
//! `providers/.canopy-kit.json`. The scan runs at the server's start and
//! every ten minutes, as the kit hub's does. A start reads the last scan.
//!
//! Not here, and answered 501 where a route would need them: the kit's
//! cells (`GET /api/kit` with a kit.json, `POST /api/kit/scan`, the applies),
//! adopt and put back of a provider's hand file, and a kit.json that is
//! there and is not JSON, whose error is JavaScriptCore's words: while one
//! is, `unread` is true, `GET /api/loadouts` answers 501 and so does a
//! start that would read the loadouts. A failed write's reason is the
//! operating system's words as Rust has them, not Node's.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use canopy_core::kit::{self, BuildEntryResult, KitManifest, KitMcpFormat};
use canopy_core::loadout::{self, LoadoutServer, LoadoutsInfo};
use canopy_core::pathx::{join, normalize};
use canopy_core::providers::{
    self, PlanProvidersInput, ProviderAction, ProviderState, ProviderView,
};
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::not_ported;

/// `KIT_EVERY`: how often the kit is read again.
pub const KIT_EVERY: Duration = Duration::from_secs(10 * 60);
/// `RECORD` in server/providers.ts: what the sync wrote, by provider.
pub const RECORD: &str = ".canopy-kit.json";

/// `inContainer()`: whether this process runs in a container. `KIT_CONTAINER`
/// decides when set, as it does for the kit's tools.
pub fn in_container(env: &BTreeMap<String, String>) -> bool {
    match env.get("KIT_CONTAINER").filter(|v| !v.is_empty()) {
        Some(set) => set == "1" || set == "true",
        None => {
            std::path::Path::new("/.dockerenv").exists()
                || std::path::Path::new("/run/.containerenv").exists()
        }
    }
}

/// `writePrivate`: through a temp file beside the target and a rename, at 0600.
fn write_private(path: &str, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let tag: String = canopy_core::js::random_uuid().chars().take(6).collect();
    let tmp = format!("{path}.tmp-{}-{tag}", std::process::id());
    let put = || -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&tmp, path)
    };
    put().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// What a scan reads beside kit.json: the home the kit's entries are built
/// for, the env its `${env:NAME}` values read, and whether this is a
/// container. A test sets its own.
#[derive(Debug, Clone)]
pub struct Setup {
    pub home: String,
    pub env: BTreeMap<String, String>,
    pub container: bool,
}

#[derive(Default)]
struct Kept {
    kit: Option<KitManifest>,
    info: LoadoutsInfo,
    /// `machine` on the loadouts, set once a scan has synced the providers
    machine: Option<Option<String>>,
    /// `providers` on the loadouts: each one's state here
    views: Option<Vec<ProviderView>>,
    /// the last sync's views, which a sync that fails falls back on
    last: Vec<ProviderView>,
    unread: bool,
}

/// kit.json's loadouts as the last scan parsed them, and this backend's
/// providers folder.
pub struct LoadoutsHub {
    /// `<config dir>/providers`
    pub dir: String,
    /// this backend's name, which kit.json's machines name
    me: String,
    pub setup: Mutex<Setup>,
    /// a home to read a repo's skills under, for a test; None is the host's
    pub skills: Mutex<Option<String>>,
    kept: Mutex<Kept>,
    /// one scan at a time, so a sync's writes never cross another's read
    scanning: Mutex<()>,
}

impl LoadoutsHub {
    pub fn new(config_dir: &str, me: &str) -> LoadoutsHub {
        let env: BTreeMap<String, String> = std::env::vars().collect();
        // the mini's canopy writes for the host's home, not the container's
        let home = env
            .get("CANOPY_HOST_HOME")
            .filter(|h| !h.is_empty())
            .or_else(|| env.get("HOME"))
            .cloned()
            .unwrap_or_default();
        let container = in_container(&env);
        LoadoutsHub {
            dir: join(config_dir, "providers"),
            me: me.to_string(),
            setup: Mutex::new(Setup {
                home,
                env,
                container,
            }),
            skills: Mutex::new(None),
            kept: Mutex::new(Kept::default()),
            scanning: Mutex::new(()),
        }
    }

    pub fn skills_home(&self) -> Option<String> {
        self.skills
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn setup(&self) -> Setup {
        self.setup.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// `loadouts()`: the last scan's loadouts.
    pub fn info(&self) -> LoadoutsInfo {
        self.kept().info.clone()
    }

    /// Whether kit.json is there and could not be read as the Bun server
    /// reads it, so nothing here can speak for the loadouts.
    pub fn unread(&self) -> bool {
        self.kept().unread
    }

    /// `machineName()`: the kit machine this backend is, or None when
    /// kit.json names none.
    pub fn machine_name(&self) -> Option<String> {
        machine_of(self.kept().kit.as_ref(), &self.me)
    }

    /// `providerRefusal()`: why a start here cannot use a provider, or None.
    /// A provider kit.json declares must be for this machine and in a state
    /// a start can read; one it does not declare is a hand file the start
    /// reads as before.
    pub fn provider_refusal(&self, id: &str) -> Option<String> {
        let kept = self.kept();
        let view = kept.views.as_ref()?.iter().find(|p| p.id == id)?;
        let place = machine_of(kept.kit.as_ref(), &self.me).unwrap_or_else(|| self.me.clone());
        match view.state {
            ProviderState::Off => Some(format!("provider {id} is not for {place}")),
            ProviderState::Missing | ProviderState::Unresolved | ProviderState::Refused => {
                let why = view.why.clone().unwrap_or_else(|| {
                    serde_json::to_value(view.state)
                        .ok()
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_default()
                });
                Some(format!("provider {id} cannot serve here: {why}"))
            }
            _ => None,
        }
    }

    /// `runEntry()`: the claude entry a run on this backend gets for a kit
    /// server, or why it gets none.
    pub fn run_entry(&self, server: &str) -> Result<Value, String> {
        let kept = self.kept();
        run_entry_of(kept.kit.as_ref(), &self.me, &self.setup(), server)
    }

    /// What `GET /api/loadouts` answers a caller (`loadoutsView`), or None
    /// while kit.json cannot be read here.
    pub fn view(&self, caller: Option<&str>) -> Option<Value> {
        let kept = self.kept();
        if kept.unread {
            return None;
        }
        if caller == Some("coordinator") {
            return Some(loadout::loadouts_view(&kept.info, caller));
        }
        let mut out = Map::new();
        out.insert("base".into(), json!(kept.info.base));
        out.insert("loadouts".into(), json!(kept.info.loadouts));
        out.insert("errors".into(), json!(kept.info.errors));
        out.insert("servers".into(), json!(kept.info.servers));
        if let Some(d) = &kept.info.defaults {
            out.insert("defaults".into(), json!(d));
        }
        if let Some(m) = &kept.machine {
            out.insert("machine".into(), json!(m));
        }
        if let Some(v) = &kept.views {
            out.insert("providers".into(), json!(v));
        }
        Some(Value::Object(out))
    }

    /// `doScan()`'s loadouts: kit.json read again, and the providers folder
    /// brought in step with it.
    pub fn scan(&self, path: &str) {
        let _one = self.scanning.lock().unwrap_or_else(|e| e.into_inner());
        let setup = self.setup();
        let failed = |error: String| Kept {
            info: LoadoutsInfo {
                errors: vec![error],
                ..LoadoutsInfo::default()
            },
            ..Kept::default()
        };
        let unread = || Kept {
            unread: true,
            ..Kept::default()
        };
        // a path Bun would name otherwise than as given is not answered
        if !path.starts_with('/') || normalize(path) != path {
            *self.kept() = unread();
            return;
        }
        let text = match std::fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *self.kept() = failed(format!(
                    "kit.json: ENOENT: no such file or directory, open '{path}'"
                ));
                return;
            }
            Err(_) => {
                *self.kept() = unread();
                return;
            }
        };
        let Ok(raw) = serde_json::from_str::<Value>(&text) else {
            *self.kept() = unread();
            return;
        };
        let parsed = match kit::parse_kit(&raw) {
            Ok(k) => kit::with_canopy_server(&k),
            Err(errors) => {
                *self.kept() = failed(format!("kit.json: {}", errors.join("; ")));
                return;
            }
        };
        let view = loadout::KitManifest {
            machines: parsed.machines.iter().map(|m| m.name.clone()).collect(),
            mcp: parsed
                .mcp
                .iter()
                .map(|s| loadout::KitMcpServer {
                    name: s.name.clone(),
                    agents: s.agents.clone(),
                })
                .collect(),
        };
        let mut info = loadout::parse_loadouts(&raw, Some(&view));
        let mut names: Vec<String> = parsed
            .mcp
            .iter()
            .filter(|x| x.name != "canopy")
            .map(|x| x.name.clone())
            .collect();
        names.sort();
        info.servers = names
            .into_iter()
            .map(|name| LoadoutServer {
                here: run_entry_of(Some(&parsed), &self.me, &setup, &name).is_ok(),
                name,
            })
            .collect();
        // syncProviders: the kit's providers written here, and each one's state
        let block = raw.as_object().and_then(|o| o.get("providers"));
        let declared = providers::parse_providers(block, &parsed.machines).providers;
        let machine = machine_of(Some(&parsed), &self.me);
        let last = std::mem::take(&mut self.kept().last);
        let views = match self.sync(&declared, machine.as_deref(), &setup) {
            Ok(v) => v,
            Err(e) => {
                info.errors.push(format!("providers: {e}"));
                last
            }
        };
        *self.kept() = Kept {
            kit: Some(parsed),
            info,
            machine: Some(machine),
            views: (block.is_some() || !views.is_empty()).then(|| views.clone()),
            last: views,
            unread: false,
        };
    }

    /// `ProviderSync.sync()`: brings the folder in step with kit.json's
    /// providers and answers each one's state here. A write that fails reads
    /// as the provider's state with the error, and the rest go on.
    fn sync(
        &self,
        declared: &[providers::KitProvider],
        machine: Option<&str>,
        setup: &Setup,
    ) -> std::io::Result<Vec<ProviderView>> {
        let file = join(&self.dir, RECORD);
        let on_disk: Option<Value> = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        let record = providers::parse_providers_record(on_disk.as_ref());
        // the record's ids in the file's order, which the file is written
        // back in
        let mut written: Map<String, Value> = on_disk
            .as_ref()
            .and_then(|v| v.get("written"))
            .and_then(Value::as_object)
            .map(|w| {
                w.iter()
                    .filter(|(id, _)| record.written.contains_key(*id))
                    .map(|(id, h)| (id.clone(), h.clone()))
                    .collect()
            })
            .unwrap_or_default();
        // each `<id>.json` in the folder with the hash of its text
        let mut files: BTreeMap<String, String> = BTreeMap::new();
        if let Ok(dir) = std::fs::read_dir(&self.dir) {
            for entry in dir.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(id) = name.strip_suffix(".json") else {
                    continue;
                };
                if name.starts_with('.') || !canopy_core::harness::PROVIDER_RE.is_match(id) {
                    continue;
                }
                if let Ok(bytes) = std::fs::read(entry.path()) {
                    files.insert(
                        id.to_string(),
                        canopy_core::spec::sha256(&String::from_utf8_lossy(&bytes)),
                    );
                }
            }
        }
        let plan = providers::plan_providers(PlanProvidersInput {
            providers: declared,
            machine,
            container: setup.container,
            env: &setup.env,
            files: &files,
            record: &record,
            hash: |text: &str| canopy_core::spec::sha256(text),
        });
        let mut failed: BTreeMap<String, String> = BTreeMap::new();
        let mut changed = false;
        for action in &plan.actions {
            let done: Result<(), (String, std::io::Error)> = match action {
                ProviderAction::Write { id, text, hash } => {
                    use std::os::unix::fs::DirBuilderExt;
                    std::fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o700)
                        .create(&self.dir)
                        .and_then(|()| write_private(&join(&self.dir, &format!("{id}.json")), text))
                        .map(|()| {
                            written.insert(id.clone(), json!(hash));
                        })
                        .map_err(|e| (id.clone(), e))
                }
                ProviderAction::Remove { id } => {
                    match std::fs::remove_file(join(&self.dir, &format!("{id}.json"))) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err((id.clone(), e)),
                        _ => {
                            written.shift_remove(id);
                            Ok(())
                        }
                    }
                }
                ProviderAction::Forget { id } => {
                    written.shift_remove(id);
                    Ok(())
                }
            };
            match done {
                Ok(()) => changed = true,
                Err((id, e)) => {
                    failed.insert(id, e.to_string());
                }
            }
        }
        if changed {
            let rec = json!({ "written": written, "adopted": record.adopted });
            write_private(
                &file,
                &format!("{}\n", canopy_core::jsjson::stringify_pretty(&rec)),
            )?;
        }
        Ok(plan
            .views
            .into_iter()
            .map(|v| match failed.get(&v.id) {
                Some(why) => ProviderView {
                    state: ProviderState::Unresolved,
                    why: Some(format!("could not write providers/{}.json: {why}", v.id)),
                    ..v
                },
                None => v,
            })
            .collect())
    }
}

fn machine_of(kit: Option<&KitManifest>, me: &str) -> Option<String> {
    kit?.machines
        .iter()
        .find(|m| m.backend.as_deref() == Some(me))
        .map(|m| m.name.clone())
}

fn run_entry_of(
    kit: Option<&KitManifest>,
    me: &str,
    setup: &Setup,
    server: &str,
) -> Result<Value, String> {
    let (Some(kit), Some(machine)) = (kit, machine_of(kit, me)) else {
        return Err("this backend is not a machine in kit.json".into());
    };
    let Some(s) = kit.mcp.iter().find(|x| x.name == server) else {
        return Err(format!("no server named {server} in the kit"));
    };
    if !kit::mcp_wanted(s, "claude", &machine) {
        return Err(format!("the kit does not put {server} on {machine}"));
    }
    match kit::build_entry(
        s,
        "claude",
        KitMcpFormat::ClaudeJson,
        &setup.home,
        &setup.env,
    ) {
        BuildEntryResult::Entry(e) => Ok(Value::Object(e)),
        BuildEntryResult::Blocked { why, .. } => Err(why),
    }
}

/// A scan every `KIT_EVERY`, after the one the server's start awaits.
pub fn start(s: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + KIT_EVERY, KIT_EVERY);
        loop {
            tick.tick().await;
            rescan(&s).await;
        }
    });
}

/// One scan of the kit path the server holds, off the async threads.
pub async fn rescan(s: &Arc<AppState>) {
    let hub = s.runs.loadouts.clone();
    let path = s.runs.kit.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let _ = tokio::task::spawn_blocking(move || hub.scan(&path)).await;
}

/* ---------- routes ---------- */

/// `GET /api/loadouts`: a coordinator reads the loadouts to name one on a
/// card and gets base, loadouts and defaults only.
async fn list(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    method: Method,
    uri: Uri,
) -> Response {
    let coordinator = crate::runs::caller_of(&caller)
        .is_some_and(|c| c.kind == canopy_auth::rights::CallerKind::Coordinator);
    match s.runs.loadouts.view(coordinator.then_some("coordinator")) {
        Some(v) => Json(v).into_response(),
        None => not_ported(method, uri).await,
    }
}

/// `GET /api/loadouts/resolve?id=&action=&workflow=`: the loadout a start in
/// this repo takes when it names none (FR-069), weighed against the route
/// the start would take (FR-083).
async fn resolve(State(s): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    let id = crate::routes::param(&uri, "id").unwrap_or_default();
    let repo = {
        let result = s.result.read().await;
        result.repos.iter().find(|r| r.id == id).cloned()
    };
    let Some(repo) = repo else {
        return refuse(StatusCode::NOT_FOUND, format!("no repo {id}"));
    };
    let action = crate::routes::param(&uri, "action");
    // a card's flow's route is the coordinator's to read
    if action.as_deref() == Some("workflow") || s.runs.loadouts.unread() {
        return not_ported(method, uri).await;
    }
    let raw = match (s.config)() {
        Ok(c) => c.raw,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let claude_only =
        (action.as_deref() == Some("propose")).then_some("plan, then build needs Claude Code");
    let routing = canopy_core::route::Routing::from_config(&raw);
    let role = if action.as_deref() == Some("chat") {
        "chat"
    } else {
        "job"
    };
    let scope =
        action
            .as_deref()
            .filter(|a| !a.is_empty())
            .map(|a| canopy_core::route::AgentScope {
                kind: "task".into(),
                name: a.into(),
            });
    let route = canopy_core::route::resolve_agent(&routing, &repo.path, role, None, scope.as_ref());
    let got =
        crate::runstart::inherited_loadout(&s, &raw, &repo, claude_only, Some(&route.from)).await;
    Json(serde_json::to_value(got).unwrap_or(Value::Null)).into_response()
}

fn refuse(status: StatusCode, error: String) -> Response {
    (status, Json(json!({ "error": error }))).into_response()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/loadouts", get(list).fallback(not_ported))
        .route("/api/loadouts/resolve", get(resolve).fallback(not_ported))
}
