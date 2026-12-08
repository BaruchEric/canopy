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
//! The kit's machines and cells are kit.rs's. Provider hand-file adopt and
//! restore are here, and each publishes the kit hub's last info with the new
//! loadouts, as `providerAct` does. While a kit.json is there and will not
//! read, `unread` is true, and `GET /api/loadouts`, its resolve and a start
//! that would read the loadouts answer 500 (`KIT_UNREAD`).
//!
//! A failed write's reason is Node's words for the call that failed (open,
//! rename, mkdir, rm), as the Bun server's error message carries them. A
//! write that fails mid-sync marks its provider unresolved and the rest go
//! on; a record that cannot be written fails the sync, whose views fall
//! back to the last. An adopt or restore whose record cannot be written
//! leaves the files where it moved them, as the Bun server does, and
//! answers 500 with the reason as JSON where Bun answers its HTML error
//! page.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use canopy_core::fserr::{bun_message, bun_rename_message};
use canopy_core::kit::{self, BuildEntryResult, KitManifest, KitMcpFormat};
use canopy_core::loadout::{self, LoadoutServer, LoadoutsInfo};
use canopy_core::pathx::{join, normalize};
use canopy_core::providers::{
    self, PlanProvidersInput, ProviderAction, ProviderState, ProviderView,
};
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::routes::{bun_json, cannot_answer, not_found};

/// Why the loadouts are unknown while kit.json will not read.
pub(crate) const KIT_UNREAD: &str = "kit.json is not JSON, so the loadouts are unknown";

/// `KIT_EVERY`: how often the kit is read again.
pub const KIT_EVERY: Duration = Duration::from_secs(10 * 60);
/// `RECORD` in server/providers.ts: what the sync wrote, by provider.
pub const RECORD: &str = ".canopy-kit.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderActionError {
    pub status: u16,
    pub message: String,
}

impl ProviderActionError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn io(error: impl std::fmt::Display) -> Self {
        Self::new(500, error.to_string())
    }
}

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

/// `writePrivate`: through a temp file beside the target and a rename, at
/// 0600. A failure is Node's words for the call that failed, as the Bun
/// server's error message carries them.
fn write_private(path: &str, text: &str) -> Result<(), String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let tag: String = canopy_core::js::random_uuid().chars().take(6).collect();
    let tmp = format!("{path}.tmp-{}-{tag}", std::process::id());
    let put = || -> Result<(), String> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| bun_message(&e, "open", &tmp))?;
        f.write_all(text.as_bytes())
            .map_err(|e| bun_message(&e, "write", ""))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| bun_message(&e, "chmod", &tmp))?;
        std::fs::rename(&tmp, path).map_err(|e| bun_rename_message(&e, &tmp, path))
    };
    put().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// `rm(path, { force: true })`: a file that is not there is no failure; a
/// folder is Node's ERR_FS_EISDIR, which macOS's unlink calls EPERM.
fn rm_file(path: &str) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) => Err(format!(
            "Path is a directory: rm returned EISDIR (is a directory) {path}"
        )),
        Err(e) => Err(bun_message(&e, "rm", path)),
    }
}

/// `mkdir(dir, { recursive: true, mode: 0o700 })`
fn mkdir_private(dir: &str) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| bun_message(&e, "mkdir", dir))
}

/// `JSON.parse(await readFile(path, "utf8"))`, None for any failure: the
/// text is read as UTF-8 with bad bytes replaced, as Node reads it.
fn read_json(path: &str) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok()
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
    /// the kit's validated provider definitions, retained for adopt/restore
    /// after the scan has released its raw kit value
    declared: Vec<providers::KitProvider>,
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
    #[cfg(test)]
    record_write_failure: Mutex<bool>,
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
            #[cfg(test)]
            record_write_failure: Mutex::new(false),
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

    /// Whether kit.json is there and will not read, so nothing here can
    /// speak for the loadouts.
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
            declared: declared.clone(),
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
    ) -> Result<Vec<ProviderView>, String> {
        let file = join(&self.dir, RECORD);
        // the record's ids in the file's order, which the file is written
        // back in
        let (record, mut written) = self.record_parts();
        let files = self.provider_files();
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
            let done: Result<(), String> = match action {
                ProviderAction::Write { id, text, hash } => mkdir_private(&self.dir)
                    .and_then(|()| write_private(&join(&self.dir, &format!("{id}.json")), text))
                    .map(|()| {
                        written.insert(id.clone(), json!(hash));
                    }),
                ProviderAction::Remove { id } => rm_file(&join(&self.dir, &format!("{id}.json")))
                    .map(|()| {
                        written.shift_remove(id);
                    }),
                ProviderAction::Forget { id } => {
                    written.shift_remove(id);
                    Ok(())
                }
            };
            match done {
                Ok(()) => changed = true,
                Err(why) => {
                    failed.insert(action_id(action).to_string(), why);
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

    /// `readRecord()`: the record, empty when it cannot be read or is not
    /// JSON, with its `written` in the file's order.
    fn record_parts(&self) -> (providers::ProvidersRecord, Map<String, Value>) {
        let raw = read_json(&join(&self.dir, RECORD));
        let record = providers::parse_providers_record(raw.as_ref());
        let mut written = Map::new();
        if let Some(object) = raw
            .as_ref()
            .and_then(|value| value.get("written"))
            .and_then(Value::as_object)
        {
            for (id, _) in object {
                if let Some(hash) = record.written.get(id) {
                    written.insert(id.clone(), Value::String(hash.clone()));
                }
            }
        }
        (record, written)
    }

    fn save_record(&self, written: Map<String, Value>, adopted: &[String]) -> Result<(), String> {
        #[cfg(test)]
        if *self
            .record_write_failure
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            return Err("injected provider record write failure".into());
        }
        let record = json!({ "written": written, "adopted": adopted });
        write_private(
            &join(&self.dir, RECORD),
            &format!("{}\n", canopy_core::jsjson::stringify_pretty(&record)),
        )
    }

    /// `readFiles()`: each `<id>.json` in the folder with the hash of its
    /// text. One that cannot be read (a folder, a dangling link, no read
    /// permission) is left out, and so is every one when the folder cannot
    /// be listed.
    fn provider_files(&self) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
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
        files
    }

    fn resync_providers(
        &self,
        declared: &[providers::KitProvider],
        machine: Option<&str>,
        setup: &Setup,
    ) -> Vec<ProviderView> {
        let (record, _) = self.record_parts();
        let files = self.provider_files();
        let plan = providers::plan_providers(PlanProvidersInput {
            providers: declared,
            machine,
            container: setup.container,
            env: &setup.env,
            files: &files,
            record: &record,
            hash: |text: &str| canopy_core::spec::sha256(text),
        });
        let views = plan.views;
        let mut kept = self.kept();
        kept.views = Some(views.clone());
        kept.last = views.clone();
        views
    }

    /// Move a hand-written provider aside and install kit.json's resolved file.
    #[cfg(test)]
    pub fn adopt_provider(&self, id: &str) -> Result<Vec<ProviderView>, ProviderActionError> {
        let _one = self
            .scanning
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.adopt_provider_locked(id)
    }

    /// Adopt, then hand the loadouts to `publish` before releasing the
    /// mutation lock, so frames keep the actions' order on the event stream.
    pub fn adopt_provider_snapshot_and_publish(
        &self,
        id: &str,
        publish: impl FnOnce(&Value),
    ) -> Result<Value, ProviderActionError> {
        let _one = self
            .scanning
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.adopt_provider_locked(id)?;
        let snapshot = self.action_snapshot()?;
        publish(&snapshot);
        Ok(snapshot)
    }

    fn action_snapshot(&self) -> Result<Value, ProviderActionError> {
        self.view(None).ok_or_else(|| {
            ProviderActionError::new(500, "kit loadouts are unread after provider action")
        })
    }

    fn adopt_provider_locked(&self, id: &str) -> Result<Vec<ProviderView>, ProviderActionError> {
        let setup = self.setup();
        let (provider, view, declared, machine) = {
            let kept = self.kept();
            (
                kept.declared
                    .iter()
                    .find(|provider| provider.id == id)
                    .cloned(),
                kept.views
                    .as_ref()
                    .and_then(|views| views.iter().find(|view| view.id == id).cloned()),
                kept.declared.clone(),
                machine_of(kept.kit.as_ref(), &self.me),
            )
        };
        let Some(provider) = provider else {
            return Err(ProviderActionError::new(
                404,
                format!("no provider {id} in kit.json"),
            ));
        };
        if !providers::provider_here(provider.machines.as_deref(), machine.as_deref()) {
            return Err(ProviderActionError::new(
                409,
                format!("provider {id} is not for this machine"),
            ));
        }
        if view
            .as_ref()
            .is_none_or(|view| view.state != ProviderState::Hand)
            || provider.settings.is_none()
        {
            return Err(ProviderActionError::new(
                409,
                format!(
                    "provider {id} has no hand file to adopt here, or kit.json carries no settings for it"
                ),
            ));
        }
        if setup.container && view.as_ref().is_some_and(|view| !view.env_names.is_empty()) {
            return Err(ProviderActionError::new(
                409,
                format!("provider {id} reads the env, which this backend refuses"),
            ));
        }
        let resolved = match providers::resolve_provider(&provider, &setup.env) {
            providers::ResolveProviderResult::Text(text) => text,
            providers::ResolveProviderResult::Unresolved(missing) => {
                return Err(ProviderActionError::new(
                    409,
                    format!("the backend's env does not set {}", missing.join(", ")),
                ));
            }
        };
        let aside = join(&self.dir, ".canopy-kit-adopted");
        let kept_file = join(&aside, &format!("{id}.json"));
        if std::path::Path::new(&kept_file).exists() {
            return Err(ProviderActionError::new(
                409,
                format!(".canopy-kit-adopted/{id}.json is taken; put it back or remove it first"),
            ));
        }
        mkdir_private(&aside).map_err(ProviderActionError::io)?;
        let file = join(&self.dir, &format!("{id}.json"));
        std::fs::rename(&file, &kept_file)
            .map_err(|e| ProviderActionError::io(bun_rename_message(&e, &file, &kept_file)))?;
        if let Err(error) = write_private(&file, &resolved) {
            let _ = std::fs::rename(&kept_file, &file);
            return Err(ProviderActionError::io(error));
        }
        let (record, mut written) = self.record_parts();
        written.insert(
            id.to_string(),
            Value::String(canopy_core::spec::sha256(&resolved)),
        );
        let mut adopted = record.adopted;
        if !adopted.iter().any(|current| current == id) {
            adopted.push(id.to_string());
        }
        // as the Bun server does, a record that cannot be written leaves the
        // hand file aside and the kit's in its place, with the views as they
        // were: the next scan reads the kit's file as this machine's own
        self.save_record(written, &adopted)
            .map_err(ProviderActionError::io)?;
        Ok(self.resync_providers(&declared, machine.as_deref(), &setup))
    }

    /// Put an adopted hand-written provider back over the kit's file.
    #[cfg(test)]
    pub fn restore_provider(&self, id: &str) -> Result<Vec<ProviderView>, ProviderActionError> {
        if !canopy_core::harness::PROVIDER_RE.is_match(id) {
            return Err(ProviderActionError::new(
                400,
                format!("not a provider id: {id}"),
            ));
        }
        let _one = self
            .scanning
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.restore_provider_locked(id)
    }

    /// Restore, then hand the loadouts to `publish` before releasing the
    /// mutation lock, so frames keep the actions' order on the event stream.
    pub fn restore_provider_snapshot_and_publish(
        &self,
        id: &str,
        publish: impl FnOnce(&Value),
    ) -> Result<Value, ProviderActionError> {
        if !canopy_core::harness::PROVIDER_RE.is_match(id) {
            return Err(ProviderActionError::new(
                400,
                format!("not a provider id: {id}"),
            ));
        }
        let _one = self
            .scanning
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.restore_provider_locked(id)?;
        let snapshot = self.action_snapshot()?;
        publish(&snapshot);
        Ok(snapshot)
    }

    fn restore_provider_locked(&self, id: &str) -> Result<Vec<ProviderView>, ProviderActionError> {
        let setup = self.setup();
        let (record, mut written) = self.record_parts();
        let kept_file = join(&self.dir, &format!(".canopy-kit-adopted/{id}.json"));
        if !record.adopted.iter().any(|current| current == id)
            || !std::path::Path::new(&kept_file).exists()
        {
            return Err(ProviderActionError::new(
                409,
                format!("no adopted file for {id}"),
            ));
        }
        let file = join(&self.dir, &format!("{id}.json"));
        std::fs::rename(&kept_file, &file)
            .map_err(|e| ProviderActionError::io(bun_rename_message(&e, &kept_file, &file)))?;
        // `delete record.written[id]`: the others keep their order
        written.shift_remove(id);
        let adopted = record
            .adopted
            .into_iter()
            .filter(|current| current != id)
            .collect::<Vec<_>>();
        // as the Bun server does, a record that cannot be written leaves the
        // hand file back in place with the record still saying adopted
        self.save_record(written, &adopted)
            .map_err(ProviderActionError::io)?;
        let (declared, machine) = {
            let kept = self.kept();
            (
                kept.declared.clone(),
                machine_of(kept.kit.as_ref(), &self.me),
            )
        };
        Ok(self.resync_providers(&declared, machine.as_deref(), &setup))
    }
}

fn action_id(action: &ProviderAction) -> &str {
    match action {
        ProviderAction::Write { id, .. }
        | ProviderAction::Remove { id }
        | ProviderAction::Forget { id } => id,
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
        Some(v) => bun_json(StatusCode::OK, v),
        None => cannot_answer(StatusCode::INTERNAL_SERVER_ERROR, &method, &uri, KIT_UNREAD),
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
    let workflow = crate::routes::param(&uri, "workflow");
    if s.runs.loadouts.unread() {
        return cannot_answer(StatusCode::INTERNAL_SERVER_ERROR, &method, &uri, KIT_UNREAD);
    }
    let raw = match (s.config)() {
        Ok(c) => c.raw,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let claude_only = match action.as_deref() {
        Some("propose") => Some("plan, then build needs Claude Code"),
        Some("workflow") => Some("a card's flow needs Claude Code"),
        _ => None,
    };
    let routing = canopy_core::route::Routing::from_config(&raw);
    let route =
        if action.as_deref() == Some("workflow") {
            let scope = workflow
                .as_deref()
                .filter(|w| canopy_core::route::is_agent_scope_name(w))
                .map(|w| canopy_core::route::AgentScope {
                    kind: "workflow".into(),
                    name: w.into(),
                });
            canopy_core::route::resolve_claude(
                &routing,
                &repo.path,
                "job",
                "a card's flow needs Claude Code",
                scope.as_ref(),
            )
        } else {
            let role = if action.as_deref() == Some("chat") {
                "chat"
            } else {
                "job"
            };
            let scope = action.as_deref().filter(|a| !a.is_empty()).map(|a| {
                canopy_core::route::AgentScope {
                    kind: "task".into(),
                    name: a.into(),
                }
            });
            canopy_core::route::resolve_agent(&routing, &repo.path, role, None, scope.as_ref())
        };
    let got =
        crate::runstart::inherited_loadout(&s, &raw, &repo, claude_only, Some(&route.from)).await;
    bun_json(
        StatusCode::OK,
        serde_json::to_value(got).unwrap_or(Value::Null),
    )
}

/// index.ts's `json()` is `Response.json`, which names the charset
fn refuse(status: StatusCode, error: String) -> Response {
    bun_json(status, json!({ "error": error }))
}

/// Kit routes use the same bare content type as `src/server/kit.ts`'s
/// `json()` helper, rather than the older server-wide `bun_json` helper which
/// appends a charset.
fn kit_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        canopy_core::jsjson::stringify_compact(&body),
    )
        .into_response()
}

async fn provider_adopt(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    provider_action(s, body, true).await
}

async fn provider_restore(State(s): State<Arc<AppState>>, body: Bytes) -> Response {
    provider_action(s, body, false).await
}

async fn provider_action(s: Arc<AppState>, body: Bytes, adopt: bool) -> Response {
    let id = crate::routes::object_body(&body)
        .ok()
        .and_then(|object| object.get("id").and_then(Value::as_str).map(str::to_string));
    let Some(id) = id.filter(|id| !id.is_empty()) else {
        return kit_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "id is required" }),
        );
    };
    let hub = s.runs.loadouts.clone();
    let state = s.clone();
    let result = tokio::task::spawn_blocking(move || {
        // providerAct: the kit hub's last info with these loadouts, to every page
        let publish = |loadouts: &Value| state.kit.publish_loadouts(loadouts, &state.events);
        if adopt {
            hub.adopt_provider_snapshot_and_publish(&id, publish)
        } else {
            hub.restore_provider_snapshot_and_publish(&id, publish)
        }
    })
    .await;
    match result {
        Ok(Ok(snapshot)) => kit_json(StatusCode::OK, snapshot),
        Ok(Err(error)) => kit_json(
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!({ "error": error.message }),
        ),
        Err(error) => kit_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": error.to_string() }),
        ),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/kit/providers/adopt",
            post(provider_adopt).fallback(not_found),
        )
        .route(
            "/api/kit/providers/restore",
            post(provider_restore).fallback(not_found),
        )
        .route("/api/loadouts", get(list).fallback(not_found))
        .route("/api/loadouts/resolve", get(resolve).fallback(not_found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn provider() -> providers::KitProvider {
        providers::KitProvider {
            id: "handp".into(),
            note: String::new(),
            harness: "claude".into(),
            machines: None,
            settings: Some(
                json!({
                    "env": {
                        "URL": "http://kit",
                        "TOKEN": "${env:PROVIDER_TEST_TOKEN}"
                    }
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        }
    }

    fn hand_view() -> ProviderView {
        ProviderView {
            id: "handp".into(),
            note: String::new(),
            harness: "claude".into(),
            machines: None,
            central: true,
            env_names: vec!["PROVIDER_TEST_TOKEN".into()],
            keys: vec!["env".into(), "env.URL".into(), "env.TOKEN".into()],
            state: ProviderState::Hand,
            why: Some("hand".into()),
            adopted: None,
        }
    }

    fn seeded() -> (tempfile::TempDir, LoadoutsHub) {
        let scratch = tempfile::tempdir().unwrap();
        let config = scratch.path().join("config");
        let providers_dir = config.join("providers");
        std::fs::create_dir_all(&providers_dir).unwrap();
        std::fs::write(
            providers_dir.join("handp.json"),
            "{\"env\":{\"URL\":\"http://hand\"}}\n",
        )
        .unwrap();
        let config = config.to_string_lossy().into_owned();
        let hub = LoadoutsHub::new(&config, "here");
        {
            let mut setup = hub.setup.lock().unwrap();
            setup.container = false;
            setup
                .env
                .insert("PROVIDER_TEST_TOKEN".into(), "token".into());
        }
        {
            let mut kept = hub.kept();
            kept.declared = vec![provider()];
            kept.views = Some(vec![hand_view()]);
            kept.last = kept.views.clone().unwrap();
            kept.machine = Some(None);
        }
        (scratch, hub)
    }

    #[test]
    fn adopt_and_restore_preserve_hand_file_and_record() {
        let (_scratch, hub) = seeded();
        let views = hub.adopt_provider("handp").unwrap();
        assert_eq!(views[0].state, ProviderState::Ok);
        assert_eq!(views[0].adopted, Some(true));
        let file = join(&hub.dir, "handp.json");
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("http://kit")
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let kept = join(&hub.dir, ".canopy-kit-adopted/handp.json");
        assert!(
            std::fs::read_to_string(&kept)
                .unwrap()
                .contains("http://hand")
        );
        assert_eq!(
            std::fs::metadata(join(&hub.dir, ".canopy-kit-adopted"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let record: Value =
            serde_json::from_str(&std::fs::read_to_string(join(&hub.dir, RECORD)).unwrap())
                .unwrap();
        assert_eq!(record["adopted"], json!(["handp"]));

        let restored = hub.restore_provider("handp").unwrap();
        assert_eq!(restored[0].state, ProviderState::Hand);
        assert_eq!(restored[0].adopted, None);
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("http://hand")
        );
        assert!(!std::path::Path::new(&kept).exists());
        assert_eq!(
            serde_json::from_str::<Value>(
                &std::fs::read_to_string(join(&hub.dir, RECORD)).unwrap()
            )
            .unwrap()["adopted"],
            json!([])
        );
    }

    #[test]
    fn provider_actions_match_bun_refusals() {
        let (_scratch, hub) = seeded();
        assert_eq!(hub.adopt_provider("nope").unwrap_err().status, 404);
        assert_eq!(hub.restore_provider("bad/id").unwrap_err().status, 400);
        assert_eq!(hub.restore_provider("handp").unwrap_err().status, 409);
        hub.adopt_provider("handp").unwrap();
        assert_eq!(hub.adopt_provider("handp").unwrap_err().status, 409);
    }

    /// An adopt or a restore hands its loadouts to the publish before the
    /// lock goes, and a failed one publishes nothing.
    #[test]
    fn a_provider_action_publishes_its_loadouts() {
        let (_scratch, hub) = seeded();
        let mut published = Vec::new();
        let snapshot = hub
            .adopt_provider_snapshot_and_publish("handp", |l| published.push(l.clone()))
            .unwrap();
        assert_eq!(published, std::slice::from_ref(&snapshot));
        assert_eq!(snapshot["providers"][0]["adopted"], true);
        let refused =
            hub.adopt_provider_snapshot_and_publish("handp", |l| published.push(l.clone()));
        assert_eq!(refused.unwrap_err().status, 409);
        let back = hub
            .restore_provider_snapshot_and_publish("handp", |l| published.push(l.clone()))
            .unwrap();
        assert_eq!(published, [snapshot, back]);
    }

    /// `providerAct()` sends `{ ...last, loadouts }` on a backend that is one
    /// of kit.json's machines too; this port sent nothing there.
    #[test]
    fn a_kit_frame_after_an_action_keeps_the_machines_and_cells() {
        let kit = crate::kit::KitHub::new("here".into(), "/dev".into());
        let (events, mut received) = tokio::sync::broadcast::channel(4);
        kit.publish_loadouts(&json!({ "providers": [] }), &events);
        let first: Value = serde_json::from_str(&received.try_recv().unwrap()).unwrap();
        assert_eq!(
            first,
            json!({ "type": "kit", "kit": {
                "ok": false, "error": "not scanned yet", "machines": [], "cells": [],
                "loadouts": { "providers": [] }
            } })
        );
        kit.publish_loadouts(&json!({ "providers": [1] }), &events);
        let second = received.try_recv().unwrap();
        // the key keeps its place, as a spread over an object with it does
        assert_eq!(
            second,
            r#"{"type":"kit","kit":{"ok":false,"error":"not scanned yet","machines":[],"cells":[],"loadouts":{"providers":[1]}}}"#
        );
        assert_eq!(kit.info()["loadouts"], json!({ "providers": [1] }));
    }

    /// As the Bun server does: an adopt whose record cannot be written
    /// leaves the hand file aside and the kit's in its place; a restore
    /// leaves the hand file back with the record still saying adopted.
    #[test]
    fn a_record_that_cannot_be_written_leaves_the_files_where_bun_does() {
        let (_scratch, hub) = seeded();
        let file = join(&hub.dir, "handp.json");
        let aside = join(&hub.dir, ".canopy-kit-adopted/handp.json");
        *hub.record_write_failure.lock().unwrap() = true;
        let failed = hub.adopt_provider("handp").unwrap_err();
        assert_eq!(failed.status, 500);
        assert_eq!(failed.message, "injected provider record write failure");
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("http://kit")
        );
        assert!(
            std::fs::read_to_string(&aside)
                .unwrap()
                .contains("http://hand")
        );
        // the views stay as they were
        assert_eq!(hub.kept().last[0].state, ProviderState::Hand);
        // the aside is taken until someone moves it
        *hub.record_write_failure.lock().unwrap() = false;
        assert_eq!(hub.adopt_provider("handp").unwrap_err().status, 409);
        std::fs::remove_file(&aside).unwrap();
        std::fs::write(&file, "{\"env\":{\"URL\":\"http://hand\"}}\n").unwrap();
        hub.adopt_provider("handp").unwrap();
        *hub.record_write_failure.lock().unwrap() = true;
        assert_eq!(hub.restore_provider("handp").unwrap_err().status, 500);
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("http://hand")
        );
        assert!(!std::path::Path::new(&aside).exists());
        let (record, _) = hub.record_parts();
        assert_eq!(record.adopted, ["handp"]);
    }

    /// `delete record.written[id]` keeps the others in their order; the
    /// map's `remove` swapped the last one into its place.
    #[test]
    fn a_restore_keeps_the_records_order() {
        let (_scratch, hub) = seeded();
        hub.adopt_provider("handp").unwrap();
        let (record, mut written) = hub.record_parts();
        let ours = written["handp"].clone();
        written.clear();
        written.insert("handp".into(), ours);
        written.insert("b".into(), json!("1"));
        written.insert("c".into(), json!("2"));
        hub.save_record(written, &record.adopted).unwrap();
        hub.restore_provider("handp").unwrap();
        let text = std::fs::read_to_string(join(&hub.dir, RECORD)).unwrap();
        assert_eq!(
            text,
            "{\n  \"written\": {\n    \"b\": \"1\",\n    \"c\": \"2\"\n  },\n  \"adopted\": []\n}\n"
        );
    }

    /// Node reads the record as UTF-8 with bad bytes replaced; a strict read
    /// called the whole record unreadable and every file the kit wrote a
    /// hand file.
    #[test]
    fn a_record_with_a_bad_byte_still_reads() {
        let (_scratch, hub) = seeded();
        let mut bytes = b"{\"written\":{\"handp\":\"h\"},\"adopted\":[],\"note\":\"".to_vec();
        bytes.extend([0xff, b'"', b'}']);
        std::fs::write(join(&hub.dir, RECORD), bytes).unwrap();
        let (record, written) = hub.record_parts();
        assert_eq!(record.written.get("handp").map(String::as_str), Some("h"));
        assert_eq!(written["handp"], "h");
    }

    fn declared(id: &str) -> providers::KitProvider {
        providers::KitProvider {
            id: id.into(),
            settings: Some(json!({ "env": { "M": id } }).as_object().unwrap().clone()),
            ..provider()
        }
    }

    /// What Bun 1.4 put in a view's why and the loadouts' errors, read off
    /// the Bun server on macOS. Rust's own words were "Is a directory (os
    /// error 21)" and "Permission denied (os error 13)".
    #[test]
    fn a_write_that_fails_mid_sync_says_what_node_says_and_the_rest_go_on() {
        let (_scratch, hub) = seeded();
        let setup = hub.setup();
        std::fs::create_dir_all(join(&hub.dir, "dirlike.json/inner")).unwrap();
        let ids = [declared("dirlike"), declared("fine")];
        let views = hub.sync(&ids, None, &setup).unwrap();
        let tmp = |id: &str| {
            let why = views
                .iter()
                .find(|v| v.id == id)
                .unwrap()
                .why
                .clone()
                .unwrap();
            let cut = why.find(".tmp-").unwrap();
            why[cut..].split('\'').next().unwrap().to_string()
        };
        let dir = &hub.dir;
        assert_eq!(views[0].state, ProviderState::Unresolved);
        assert_eq!(
            views[0].why.as_deref(),
            Some(
                format!(
                    "could not write providers/dirlike.json: EISDIR: illegal operation on a directory, rename '{dir}/dirlike.json{}' -> '{dir}/dirlike.json'",
                    tmp("dirlike")
                )
                .as_str()
            )
        );
        assert_eq!(views[1].state, ProviderState::Ok);
        assert!(
            std::fs::read_to_string(join(dir, "fine.json"))
                .unwrap()
                .contains("\"M\": \"fine\"")
        );
        // no temp file is left behind
        let names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.contains(".tmp-")), "{names:?}");

        // a record that cannot be written fails the sync, in Node's words
        std::fs::remove_file(join(dir, RECORD)).unwrap();
        std::fs::create_dir(join(dir, RECORD)).unwrap();
        let failed = hub.sync(&[declared("fresh")], None, &setup).unwrap_err();
        let record = join(dir, RECORD);
        assert!(
            failed.starts_with(&format!(
                "EISDIR: illegal operation on a directory, rename '{record}.tmp-"
            )) && failed.ends_with(&format!("' -> '{record}'")),
            "{failed}"
        );
    }

    #[test]
    fn a_folder_that_cannot_be_written_or_a_folder_to_remove_says_what_node_says() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path().join("p");
        std::fs::create_dir_all(dir.join("sub.json")).unwrap();
        let sub = dir.join("sub.json").to_string_lossy().into_owned();
        assert_eq!(
            rm_file(&sub).unwrap_err(),
            format!("Path is a directory: rm returned EISDIR (is a directory) {sub}")
        );
        assert_eq!(rm_file(&format!("{sub}/absent")), Ok(()));
        let file = scratch.path().join("plain").to_string_lossy().into_owned();
        std::fs::write(&file, "x").unwrap();
        assert_eq!(
            mkdir_private(&file).unwrap_err(),
            format!("EEXIST: file already exists, mkdir '{file}'")
        );
        if rustix::process::getuid().is_root() {
            return; // root writes through a folder's permissions
        }
        let kept = dir.join("kept.json").to_string_lossy().into_owned();
        std::fs::write(&kept, "x").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let removed = rm_file(&kept);
        let written = write_private(&format!("{}/new.json", dir.display()), "x");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            removed.unwrap_err(),
            format!("EACCES: permission denied, rm '{kept}'")
        );
        let written = written.unwrap_err();
        assert!(
            written.starts_with(&format!(
                "EACCES: permission denied, open '{}/new.json.tmp-",
                dir.display()
            )),
            "{written}"
        );
    }
}
