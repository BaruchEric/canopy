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
//! cells (`GET /api/kit` with a kit.json, `POST /api/kit/scan`, the applies);
//! provider hand-file adopt and restore are handled below. A kit.json that is
//! there and is not JSON, whose error is JavaScriptCore's words: while one
//! is, `unread` is true, `GET /api/loadouts` answers 501 and so does a
//! start that would read the loadouts. A failed write's reason is the
//! operating system's words as Rust has them, not Node's.

use crate::routes::BunJson;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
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

    /// The native server currently owns only the loadouts portion of a kit
    /// event.  It can nevertheless publish the exact complete `KitInfo`
    /// shape for a backend that is not one of kit.json's machines, matching
    /// KitHub's no-machine scan branch.  For a machine-backed kit, machine
    /// and cell observations belong to the not-yet-native scan runtime, so
    /// suppressing the event is safer than replacing a browser's full state
    /// with an incomplete projection.
    #[cfg(test)]
    pub fn provider_kit_event(&self, loadouts: &Value) -> Option<Value> {
        let kept = self.kept();
        self.provider_kit_event_locked(&kept, loadouts)
    }

    fn provider_kit_event_locked(&self, kept: &Kept, loadouts: &Value) -> Option<Value> {
        let no_mine = match kept.kit.as_ref() {
            Some(kit) => !kit.machines.iter().any(|machine| {
                machine.backend.as_deref() == Some(self.me.as_str())
                    || (machine.ssh.is_some()
                        && machine.via.as_deref() == Some(self.me.as_str())
                        && machine.dev.is_some())
            }),
            None => kept.machine == Some(None),
        };
        if !no_mine {
            return None;
        }
        Some(json!({
            "type": "kit",
            "kit": {
                "ok": true,
                "error": null,
                "machines": [],
                "cells": [],
                "loadouts": loadouts,
            },
        }))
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

    fn record_parts(&self) -> (providers::ProvidersRecord, Map<String, Value>) {
        let raw: Option<Value> = std::fs::read_to_string(join(&self.dir, RECORD))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok());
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

    fn save_record(&self, written: Map<String, Value>, adopted: &[String]) -> std::io::Result<()> {
        #[cfg(test)]
        if *self
            .record_write_failure
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            return Err(std::io::Error::other(
                "injected provider record write failure",
            ));
        }
        let record = json!({ "written": written, "adopted": adopted });
        write_private(
            &join(&self.dir, RECORD),
            &format!("{}\n", canopy_core::jsjson::stringify_pretty(&record)),
        )
    }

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

    /// Adopt and publish the eligible complete kit frame before releasing the
    /// mutation lock, preserving action order on the event stream.
    pub fn adopt_provider_snapshot_and_publish(
        &self,
        id: &str,
        events: &tokio::sync::broadcast::Sender<String>,
    ) -> Result<Value, ProviderActionError> {
        let _one = self
            .scanning
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.adopt_provider_locked(id)?;
        let snapshot = self.action_snapshot()?;
        self.publish_provider_event(&snapshot, events);
        Ok(snapshot)
    }

    fn action_snapshot(&self) -> Result<Value, ProviderActionError> {
        self.view(None).ok_or_else(|| {
            ProviderActionError::new(500, "kit loadouts are unread after provider action")
        })
    }

    fn publish_provider_event(
        &self,
        loadouts: &Value,
        events: &tokio::sync::broadcast::Sender<String>,
    ) {
        let kept = self.kept();
        if let Some(frame) = self.provider_kit_event_locked(&kept, loadouts) {
            let _ = events.send(canopy_core::jsjson::stringify_compact(&frame));
        }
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
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&aside)
            .map_err(ProviderActionError::io)?;
        let file = join(&self.dir, &format!("{id}.json"));
        std::fs::rename(&file, &kept_file).map_err(ProviderActionError::io)?;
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
        if let Err(error) = self.save_record(written, &adopted) {
            // Keep a failed adopt retryable: the original hand file is still
            // authoritative until its record commit succeeds.
            let _ = std::fs::rename(&kept_file, &file);
            return Err(ProviderActionError::io(error));
        }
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

    /// Restore and publish the eligible complete kit frame before releasing
    /// the mutation lock, preserving action order on the event stream.
    pub fn restore_provider_snapshot_and_publish(
        &self,
        id: &str,
        events: &tokio::sync::broadcast::Sender<String>,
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
        self.publish_provider_event(&snapshot, events);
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
        let tag: String = canopy_core::js::random_uuid().chars().take(8).collect();
        let backup = join(&self.dir, &format!(".{id}.restore-{tag}.json"));
        let had_file = match std::fs::hard_link(&file, &backup) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(ProviderActionError::io(error)),
        };
        if let Err(error) = std::fs::rename(&kept_file, &file) {
            if had_file {
                let _ = std::fs::remove_file(&backup);
            }
            return Err(ProviderActionError::io(error));
        }
        written.remove(id);
        let adopted = record
            .adopted
            .into_iter()
            .filter(|current| current != id)
            .collect::<Vec<_>>();
        if let Err(error) = self.save_record(written, &adopted) {
            // The record still says adopted, so put the hand file back in
            // the private aside when committing the restore fails.  Keep a
            // hard-link backup because the first rename replaced the kit
            // file and would otherwise lose the adopted contents.
            let _ = std::fs::rename(&file, &kept_file);
            if had_file {
                let _ = std::fs::rename(&backup, &file);
            }
            return Err(ProviderActionError::io(error));
        }
        if had_file {
            let _ = std::fs::remove_file(&backup);
        }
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
        Some(v) => BunJson(v).into_response(),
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
    let workflow = crate::routes::param(&uri, "workflow");
    if s.runs.loadouts.unread() {
        return not_ported(method, uri).await;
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
    let route = if action.as_deref() == Some("workflow") {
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
        let scope =
            action
                .as_deref()
                .filter(|a| !a.is_empty())
                .map(|a| canopy_core::route::AgentScope {
                    kind: "task".into(),
                    name: a.into(),
                });
        canopy_core::route::resolve_agent(&routing, &repo.path, role, None, scope.as_ref())
    };
    let got =
        crate::runstart::inherited_loadout(&s, &raw, &repo, claude_only, Some(&route.from)).await;
    BunJson(serde_json::to_value(got).unwrap_or(Value::Null)).into_response()
}

/// index.ts's `json()` is `Response.json`, which names the charset
fn refuse(status: StatusCode, error: String) -> Response {
    (status, BunJson(json!({ "error": error }))).into_response()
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
    let events = s.events.clone();
    let result = tokio::task::spawn_blocking(move || {
        if adopt {
            hub.adopt_provider_snapshot_and_publish(&id, &events)
        } else {
            hub.restore_provider_snapshot_and_publish(&id, &events)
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
            post(provider_adopt).fallback(not_ported),
        )
        .route(
            "/api/kit/providers/restore",
            post(provider_restore).fallback(not_ported),
        )
        .route("/api/loadouts", get(list).fallback(not_ported))
        .route("/api/loadouts/resolve", get(resolve).fallback(not_ported))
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

    fn via_only_kit(ssh: Option<&str>, dev: Option<&str>) -> KitManifest {
        serde_json::from_value(json!({
            "machines": [{
                "name": "remote",
                "backend": null,
                "ssh": ssh,
                "via": "here",
                "dev": dev
            }],
            "targets": [],
            "default": { "agents": [], "machines": [] },
            "only": {},
            "exclude": [],
            "mcp": [],
            "tools": []
        }))
        .unwrap()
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

    #[test]
    fn no_machine_provider_event_is_a_complete_kit_snapshot() {
        let (_scratch, hub) = seeded();
        let (events, mut received) = tokio::sync::broadcast::channel(1);
        let snapshot = hub
            .adopt_provider_snapshot_and_publish("handp", &events)
            .unwrap();
        let event: Value = serde_json::from_str(&received.try_recv().unwrap()).unwrap();
        assert_eq!(event["type"], "kit");
        assert_eq!(event["kit"]["ok"], true);
        assert_eq!(event["kit"]["error"], Value::Null);
        assert_eq!(event["kit"]["machines"], json!([]));
        assert_eq!(event["kit"]["cells"], json!([]));
        assert_eq!(event["kit"]["loadouts"], snapshot);

        {
            let mut kept = hub.kept();
            kept.kit = Some(via_only_kit(None, None));
            kept.machine = Some(None);
        }
        assert!(hub.provider_kit_event(&json!({})).is_some());

        {
            let mut kept = hub.kept();
            kept.kit = Some(via_only_kit(Some("remote"), Some("/dev")));
            kept.machine = Some(None);
        }
        assert!(hub.provider_kit_event(&json!({})).is_none());

        {
            let mut kept = hub.kept();
            kept.machine = Some(Some("here".into()));
        }
        assert!(hub.provider_kit_event(&json!({})).is_none());
    }

    #[test]
    fn record_write_failure_rolls_back_adopt_and_restore() {
        let (_scratch, hub) = seeded();
        let file = join(&hub.dir, "handp.json");
        let aside = join(&hub.dir, ".canopy-kit-adopted/handp.json");
        *hub.record_write_failure.lock().unwrap() = true;
        assert_eq!(hub.adopt_provider("handp").unwrap_err().status, 500);
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("http://hand")
        );
        assert!(!std::path::Path::new(&aside).exists());

        *hub.record_write_failure.lock().unwrap() = false;
        hub.adopt_provider("handp").unwrap();
        *hub.record_write_failure.lock().unwrap() = true;
        assert_eq!(hub.restore_provider("handp").unwrap_err().status, 500);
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
    }
}
