//! The socket request dispatcher for the native secrets writer.
mod projects;
mod proposal_actions;
mod runtime;
mod writer;

use crate::{
    audit::{Audit, AuditFields},
    config::ServiceEnv,
    gate::{Gate, GateKind, GateOptions},
    proposals::ProposalQueue,
    stacks::StackRunner,
    store::{Log, Store, StoreOptions, store_paths},
};
use canopy_core::{
    secretfile::{meta_list_with, stack_for},
    secretwire::PASSKEY,
};
use projects::Projects;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio::sync::Mutex;
use writer::{Writer, text};

struct State {
    writer: Writer,
    proposals: ProposalQueue,
}

pub struct Service {
    _data_lock: std::fs::File,
    state: Mutex<State>,
    gate: Mutex<Gate>,
    audit: Arc<Audit>,
    projects: Projects,
    stacks_dir: PathBuf,
    extra: Vec<String>,
    log: Log,
    gate_url: String,
}

fn ok(data: Value) -> Value {
    json!({"ok":true,"data":data})
}
fn fail(error: &str) -> Value {
    json!({"ok":false,"error":error})
}

fn gate_kind(kind: &str) -> Result<GateKind, String> {
    match kind {
        "login" => Ok(GateKind::Login),
        "register" => Ok(GateKind::Register),
        _ => Err("kind is login or register".into()),
    }
}

fn subject(act: &Value) -> Option<String> {
    let field = match act["a"].as_str()? {
        "reveal" | "add" | "rotate" | "edit" | "allow" | "delete" | "approve" => "name",
        "sink-set" | "sink-remove" | "passkey-remove" | "passkey-label" => "id",
        "sink-write" | "take" => {
            return Some(format!("{}:{}", act["id"].as_str()?, act["key"].as_str()?));
        }
        "reject" => "proposal",
        "mcp-allow" | "mcp-revoke" => "server",
        "machine-key" => "machine",
        "stack-restart" => "project",
        _ => return None,
    };
    act[field].as_str().map(str::to_owned)
}

impl Service {
    pub async fn open(env: ServiceEnv, log: Log) -> Result<Arc<Self>, String> {
        Self::open_with(env, log, None).await
    }

    /// `open` with the host's compose projects reached through `stacks`
    /// in place of the restart key's ssh, as the Bun service's `stacks` dep was.
    pub async fn open_with(
        env: ServiceEnv,
        log: Log,
        stacks: Option<Box<dyn StackRunner>>,
    ) -> Result<Arc<Self>, String> {
        tokio::fs::create_dir_all(&env.data)
            .await
            .map_err(|e| e.to_string())?;
        let data_lock = std::fs::File::open(&env.data).map_err(|e| e.to_string())?;
        data_lock
            .try_lock()
            .map_err(|e| format!("could not lock the secrets data directory: {e}"))?;
        let paths = store_paths(&env.data);
        let store = Store::open(StoreOptions {
            data: env.data.clone(),
            remote: env.remote.clone(),
            breakglass: env.breakglass.clone(),
            log: log.clone(),
        })
        .await?;
        let gate = Gate::open(GateOptions {
            file: paths.passkeys,
            rp_id: env.rp_id.clone(),
            origin: env.origin.clone(),
            log: log.clone(),
            now: None,
        })
        .await?;
        let audit = Arc::new(Audit::new(paths.audit));
        let projects = Projects::new(&env, stacks).await;
        let mut proposals = ProposalQueue::new(paths.proposals);
        match proposals.restore(&store.file, store.identity()).await {
            Ok(restored) => {
                let total = restored.waiting + restored.expired + restored.settled + restored.lost;
                if total > 0 {
                    let mut msg = format!(
                        "secrets: {} waiting proposals kept across the restart",
                        restored.waiting
                    );
                    for (n, description) in [
                        (restored.expired, "past their time"),
                        (restored.settled, "a sink keeps in step now"),
                        (restored.lost, "that could not be read left out"),
                    ] {
                        if n != 0 {
                            msg.push_str(&format!(", {n} {description}"));
                        }
                    }
                    log(&msg);
                }
            }
            Err(e) => log(&format!(
                "secrets: the waiting proposals could not be kept for a restart: {e}"
            )),
        }
        let writer = Writer {
            store,
            machine: "mini".into(),
            roots: env.sink_roots,
            applied: paths.applied,
            states: BTreeMap::new(),
            sinks_at: None,
            audit: audit.clone(),
        };
        let service = Arc::new(Self {
            _data_lock: data_lock,
            state: Mutex::new(State { writer, proposals }),
            gate: Mutex::new(gate),
            audit,
            projects,
            stacks_dir: env.stacks,
            extra: env.extra,
            log,
            gate_url: env.gate_url,
        });
        service.tick().await?;
        Ok(service)
    }

    /// Write the sinks this machine owns where the store changed and read
    /// the rest, the timer's pass without its project list (`syncSinks`).
    pub async fn sync_sinks(&self) -> Result<(), String> {
        self.state.lock().await.writer.sync().await
    }

    async fn tick(&self) -> Result<(), String> {
        self.projects.refresh(false).await;
        let mut state = self.state.lock().await;
        state.proposals.expire();
        self.flush(&mut state.proposals).await;
        state.writer.sync().await
    }

    // Only transport enters here, after the shared wire parser validates and normalizes the request.
    async fn handle(&self, req: Value) -> Value {
        match self.dispatch(&req).await {
            Ok(reply) => reply,
            Err(error) => {
                (self.log)(&format!(
                    "secrets: {} failed: {error}",
                    req["t"].as_str().unwrap_or("request")
                ));
                fail(&error)
            }
        }
    }

    async fn dispatch(&self, req: &Value) -> Result<Value, String> {
        let token = req["token"].as_str();
        match text(req, "t")? {
            "info" => Ok(ok(self.info(token).await)),
            "audit" => Ok(ok(json!(
                self.audit
                    .last(req["limit"].as_u64().unwrap_or(100) as usize)
                    .await
            ))),
            "logout" => {
                self.gate.lock().await.logout(text(req, "token")?);
                Ok(ok(Value::Null))
            }
            "begin" => Ok(json!(
                self.gate
                    .lock()
                    .await
                    .begin(gate_kind(text(req, "kind")?)?, token, req["code"].as_str())
                    .await
            )),
            "finish" => {
                let kind = text(req, "kind")?;
                let label = req["label"].as_str().unwrap_or_default();
                let verified = self
                    .gate
                    .lock()
                    .await
                    .finish(
                        gate_kind(kind)?,
                        token,
                        req["code"].as_str(),
                        req["response"].clone(),
                        label,
                    )
                    .await;
                let r = match verified {
                    Ok(result) => json!(result),
                    Err(error) => {
                        (self.log)(&format!(
                            "secrets: could not finish the passkey ceremony: {error}"
                        ));
                        fail("the passkey did not verify")
                    }
                };
                self.audit
                    .add(AuditFields {
                        action: if kind == "login" {
                            "login"
                        } else {
                            "passkey-add"
                        }
                        .into(),
                        name: None,
                        ok: r["ok"] == true,
                        by: (kind == "register" && r["ok"] == true && !label.is_empty())
                            .then(|| label.to_owned()),
                        detail: r["error"].as_str().map(str::to_owned),
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(r)
            }
            "propose" => {
                let mut state = self.state.lock().await;
                let State { writer, proposals } = &mut *state;
                let items = req["items"].as_array().ok_or("invalid proposals")?;
                let data =
                    proposals.propose_values(items, &writer.store.file, writer.store.identity());
                self.flush(proposals).await;
                data.map(|count| ok(proposal_actions::counts(count)))
            }
            "act" => self.act(token, &req["act"]).await,
            _ => Err("unknown writer request".into()),
        }
    }

    async fn act(&self, token: Option<&str>, act: &Value) -> Result<Value, String> {
        let kind = text(act, "a")?;
        let label = self.gate.lock().await.session(token).map(|s| s.label);
        let result = if label.is_none() {
            json!({"ok":false,"error":"open the passkey gate first","gate":PASSKEY})
        } else {
            let response = match kind {
                "stack-restart" => self.restart(text(act, "project")?).await,
                _ => self.serial_act(kind, act).await,
            };
            response.unwrap_or_else(|error| fail(&error))
        };
        self.audit
            .add(AuditFields {
                action: kind.into(),
                name: subject(act),
                ok: result["ok"] == true,
                detail: if label.is_none() {
                    Some("no passkey session".into())
                } else {
                    result["error"].as_str().map(str::to_owned)
                },
                by: label,
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(result)
    }

    async fn serial_act(&self, kind: &str, act: &Value) -> Result<Value, String> {
        let mut state = self.state.lock().await;
        let State { writer, proposals } = &mut *state;
        let result = async {
            match kind {
                "passkey-remove" => Ok(json!(
                    self.gate.lock().await.remove(text(act, "id")?).await?
                )),
                "passkey-label" => Ok(json!(
                    self.gate
                        .lock()
                        .await
                        .relabel(text(act, "id")?, text(act, "label")?)
                        .await?
                )),
                "approve" | "reject" | "import-scan" => self
                    .proposal_act(writer, proposals, kind, act)
                    .await
                    .map(ok),
                _ => writer.action(act).await.map(ok),
            }
        }
        .await;
        self.flush(proposals).await;
        result
    }

    async fn restart(&self, project: &str) -> Result<Value, String> {
        let list = self.projects.check_project(project).await?;
        {
            let state = self.state.lock().await;
            Projects::ready(&state.writer, project, &list.projects)?;
        }
        self.projects.restart(project).await.map(ok)
    }

    async fn info(&self, token: Option<&str>) -> Value {
        let list = self.projects.snapshot().await;
        let mut state = self.state.lock().await;
        let mut gate = self.gate.lock().await;
        let session = gate.session(token).is_some();
        let State { writer, proposals } = &mut *state;
        let f = &writer.store.file;
        json!({
            "ok":true,"error":null,"backend":writer.machine,"role":"writer","head":writer.store.head,
            "sinksAt":writer.sinks_at,"refused":null,"lock":"open","recipient":null,
            "secrets":meta_list_with(f,|_,s|stack_for(s,&writer.machine,&list.projects)),
            "sinks":writer.sink_info(&list.projects,&self.extra),
            "proposals":proposals.info(session,&writer.machine,&writer.roots),
            "passkeys":gate.passkeys(),"session":session,"firstPasskey":gate.first_passkey(),"gate":self.gate_url,
            "unpushed":writer.store.unpushed,"stacks":list.projects,"stacksError":list.error
        })
    }
}
