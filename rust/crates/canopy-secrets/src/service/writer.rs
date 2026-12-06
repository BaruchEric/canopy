//! The signed checkout and its local sink state, serialized by the service.
use crate::{
    audit::{Audit, AuditFields},
    config::root_refusal,
    store::Store,
    values,
};
use canopy_core::{
    applied::{read_applied, write_applied},
    kit::{KitMcpDef, mcp_hash},
    pathx::js_cmp,
    secretcrypt::open_value,
    secretfile::{
        Obj, SecretFile, SecretStack, SinkDef, get, impact_of, mcp_env_path, reach_refusal,
        stack_for, used_by, with_key,
    },
    secretmcp::{McpAllowance, mcp_allow_file, mcp_revoke_file},
    sinks::{apply_keys, read_keys},
    sinksync::{FileIo, SinkIo, SinkState, SinkSync, mcp_env_keep, prune_mcp_env},
    types::now_ms,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

pub(super) struct Writer {
    pub store: Store,
    pub machine: String,
    pub roots: Vec<String>,
    pub applied: PathBuf,
    pub states: BTreeMap<String, SinkState>,
    pub sinks_at: Option<String>,
    pub audit: Arc<Audit>,
}

fn strings(v: &Value) -> Result<Vec<String>, String> {
    serde_json::from_value(v.clone()).map_err(|_| "invalid string list".into())
}

fn string_map(v: &Value) -> Result<Obj<String>, String> {
    canopy_core::js::keys(Some(v))
        .into_iter()
        .map(|k| Ok((k.clone(), text(v, k)?.into())))
        .collect()
}

pub(super) fn text<'a>(v: &'a Value, field: &str) -> Result<&'a str, String> {
    v[field].as_str().ok_or_else(|| format!("missing {field}"))
}

impl Writer {
    pub async fn sync(&mut self) -> Result<(), String> {
        let f = &self.store.file;
        let mut applied = read_applied(&self.applied).await;
        let mut states = BTreeMap::new();
        for (id, sink) in &f.sinks {
            if sink.machine != self.machine {
                continue;
            }
            let refusal = root_refusal(&sink.path, &self.roots);
            let state = SinkSync {
                file: f,
                id,
                sink,
                identity: self.store.identity(),
                refusal: refusal.as_deref(),
                notes: false,
            }
            .sync(&mut applied, &FileIo)
            .await;
            for write in &state.writes {
                self.audit
                    .add(AuditFields {
                        action: "sink-sync".into(),
                        name: get(&sink.keys, &write.key).cloned(),
                        by: None,
                        ok: write.ok,
                        detail: Some(format!("sink {id}, key {}", write.key)),
                    })
                    .await
                    .map_err(|e| e.to_string())?;
            }
            states.insert(id.clone(), state);
        }
        applied.retain(|id, _| states.contains_key(id));
        write_applied(&self.applied, &applied)
            .await
            .map_err(|e| e.to_string())?;
        self.states = states;
        self.sinks_at.clone_from(&self.store.head);
        for root in &self.roots {
            let dir = root.trim_end_matches('/');
            if !dir.ends_with("/.claude/mcp-env") {
                continue;
            }
            let p = prune_mcp_env(dir, &mcp_env_keep(f, &self.machine, dir)).await;
            for (names, ok) in [(p.removed, true), (p.failed, false)] {
                for n in names {
                    let _ = self
                        .audit
                        .add(AuditFields {
                            action: "sink-prune".into(),
                            name: None,
                            by: None,
                            ok,
                            detail: Some(format!("{dir}/{n}")),
                        })
                        .await;
                }
            }
        }
        Ok(())
    }

    pub async fn change(&mut self, next: SecretFile, message: &str) -> Result<Value, String> {
        let next = values::reseal(&self.store.file, &next, self.store.identity())?;
        self.store.commit(next, message).await?;
        self.sync().await?;
        Ok(json!({"head":self.store.head}))
    }

    pub fn set_sink(
        &self,
        mut f: SecretFile,
        id: &str,
        def: Option<SinkDef>,
    ) -> Result<SecretFile, String> {
        if let Some(sink) = &def {
            for (k, name) in &sink.keys {
                if get(&f.secrets, name).is_none() {
                    return Err(format!("{k} maps to {name}, which the store does not hold"));
                }
            }
            if sink.machine == self.machine
                && let Some(why) = root_refusal(&sink.path, &self.roots)
            {
                return Err(why);
            }
            if let Some((other, _)) = f
                .sinks
                .iter()
                .find(|(other, s)| other != id && s.machine == sink.machine && s.path == sink.path)
            {
                return Err(format!(
                    "sink {other} already writes {} on {}",
                    sink.path, sink.machine
                ));
            }
        }
        let tag = format!("sink:{id}");
        let used: HashSet<_> = def
            .iter()
            .flat_map(|s| s.keys.iter().map(|(_, n)| n))
            .collect();
        for (name, entry) in &mut f.secrets {
            if used.contains(name) {
                if !entry.allow.contains(&tag) {
                    entry.allow.push(tag.clone());
                    entry.allow.sort_by(|a, b| js_cmp(a, b));
                }
            } else {
                entry.allow.retain(|t| t != &tag);
            }
        }
        f.sinks.retain(|(k, _)| k != id);
        if let Some(sink) = def {
            f.sinks.push((id.into(), sink));
        }
        Ok(f)
    }

    pub async fn action(&mut self, act: &Value) -> Result<Value, String> {
        let kind = text(act, "a")?;
        let f = &self.store.file;
        let name = act["name"].as_str().unwrap_or_default();
        let id = act["id"].as_str().unwrap_or_default();
        let entry = || get(&f.secrets, name).ok_or_else(|| format!("no secret named {name}"));
        let (next, message) = match kind {
            "reveal" => {
                let e = entry()?;
                return Ok(
                    json!({"value":open_value(&e.value,self.store.identity(),name,&e.rotated)?, "hideAfterMs":20000}),
                );
            }
            "add" | "rotate" => {
                let tags;
                let meta = if kind == "add" {
                    if get(&f.secrets, name).is_some() {
                        return Err(format!("{name} exists; rotate it instead"));
                    }
                    tags = strings(&act["tags"])?;
                    Some((text(act, "description")?, tags.as_slice()))
                } else {
                    entry()?;
                    None
                };
                (
                    values::with_value(f, name, text(act, "value")?, meta, now_ms())?,
                    format!("secrets: {kind} {name}"),
                )
            }
            "delete" => {
                entry()?;
                let reach = impact_of(f, name);
                if !reach.sinks.is_empty() || !reach.servers.is_empty() {
                    return Err(reach_refusal(name, &reach));
                }
                let mut next = f.clone();
                next.secrets.retain(|(n, _)| n != name);
                (next, format!("secrets: delete {name}"))
            }
            "edit" | "allow" => {
                let mut next = f.clone();
                let (_, e) = next
                    .secrets
                    .iter_mut()
                    .find(|(n, _)| n == name)
                    .ok_or_else(|| format!("no secret named {name}"))?;
                if kind == "edit" {
                    e.description = text(act, "description")?.into();
                    e.tags = strings(&act["tags"])?;
                    (next, format!("secrets: describe {name}"))
                } else {
                    let mut allow = strings(&act["allow"])?;
                    let still: Vec<_> = used_by(f, name)
                        .iter()
                        .map(|s| format!("sink:{s}"))
                        .filter(|s| !allow.contains(s))
                        .collect();
                    if !still.is_empty() {
                        return Err(format!(
                            "{} still use {name}; take it out of those sinks first",
                            still.join(", ")
                        ));
                    }
                    allow.sort_by(|a, b| js_cmp(a, b));
                    allow.dedup();
                    e.allow = allow;
                    (next, format!("secrets: allowlist {name}"))
                }
            }
            "machine-key" => {
                let machine = text(act, "machine")?;
                let mut next = f.clone();
                next.keys = with_key(&f.keys, machine, text(act, "recipient")?);
                (next, format!("secrets: key for {machine}"))
            }
            "sink-set" => {
                let def = SinkDef {
                    machine: text(act, "machine")?.into(),
                    path: text(act, "path")?.into(),
                    format: text(act, "format")?.into(),
                    keys: string_map(&act["keys"])?,
                    restart: act["restart"].as_str().map(str::to_owned),
                };
                (
                    self.set_sink(f.clone(), id, Some(def))?,
                    format!("secrets: sink {id}"),
                )
            }
            "sink-remove" => {
                if get(&f.sinks, id).is_none() {
                    return Err(format!("no sink named {id}"));
                }
                (
                    self.set_sink(f.clone(), id, None)?,
                    format!("secrets: remove sink {id}"),
                )
            }
            "mcp-revoke" => {
                let server = text(act, "server")?;
                (
                    mcp_revoke_file(f, server)?,
                    format!("secrets: revoke MCP server {server}"),
                )
            }
            "mcp-allow" => {
                let server = text(act, "server")?;
                let hash = text(act, "hash")?;
                let def: KitMcpDef = serde_json::from_value(act["def"].clone())
                    .map_err(|_| "invalid MCP definition")?;
                if mcp_hash(&def) != hash {
                    return Err(format!(
                        "the hash does not match the definition of {server} that came with it"
                    ));
                }
                let grant = McpAllowance {
                    server: server.into(),
                    hash: hash.into(),
                    env: string_map(&act["env"])?,
                    headers: string_map(&act["headers"])?,
                    homes: string_map(&act["homes"])?,
                };
                if let Some(home) = get(&grant.homes, &self.machine)
                    && let Some(reason) =
                        root_refusal(&mcp_env_path(home, server, false), &self.roots)
                {
                    return Err(reason);
                }
                (
                    mcp_allow_file(f, &grant)?,
                    format!("secrets: allow MCP server {server}"),
                )
            }
            "sink-write" | "take" => {
                return self.reconcile(id, text(act, "key")?, kind == "take").await;
            }
            _ => return Err(format!("unknown writer action {kind}")),
        };
        self.change(next, &message).await
    }

    async fn reconcile(&mut self, id: &str, key: &str, take: bool) -> Result<Value, String> {
        let missing = || format!("sink {id} has no key {key}");
        let f = &self.store.file;
        let sink = get(&f.sinks, id).ok_or_else(missing)?;
        let name = get(&sink.keys, key).ok_or_else(missing)?;
        let e = get(&f.secrets, name).ok_or_else(missing)?;
        if sink.machine != self.machine {
            let why = if take {
                "take it from that machine's page"
            } else {
                "its own canopy writes it"
            };
            return Err(format!("sink {id} lives on {}; {why}", sink.machine));
        }
        if let Some(refused) = root_refusal(&sink.path, &self.roots) {
            return Err(refused);
        }
        let local = FileIo.read(&sink.path).await?;
        if take {
            let local = local.ok_or_else(|| format!("{} does not exist", sink.path))?;
            let value = read_keys(&local, &sink.format, &[key.into()], false)
                .map_err(|why| format!("{}: {why}", sink.path))?
                .into_iter()
                .next()
                .and_then(|(_, v)| v)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{} has no {key}", sink.path))?;
            let next = values::with_value(f, name, &value, None, now_ms())?;
            let message = format!("secrets: take {name} from sink {id}");
            return self.change(next, &message).await;
        }
        let value = open_value(&e.value, self.store.identity(), name, &e.rotated)?;
        let next = apply_keys(
            local.as_deref(),
            &sink.format,
            &[(key.into(), value)],
            false,
        )
        .map_err(|why| format!("{}: {why}", sink.path))?;
        FileIo.write(&sink.path, next).await?;
        let mut applied = read_applied(&self.applied).await;
        applied
            .entry(id.into())
            .or_default()
            .insert(key.into(), e.rotated.clone());
        write_applied(&self.applied, &applied)
            .await
            .map_err(|e| e.to_string())?;
        self.sync().await?;
        Ok(Value::Null)
    }

    pub fn sink_info(&self, projects: &[SecretStack], own_env: &[String]) -> Vec<Value> {
        let mut sinks: Vec<_> = self.store.file.sinks.iter().collect();
        sinks.sort_by(|(a, _), (b, _)| js_cmp(a, b));
        sinks.into_iter().map(|(id,k)|{
            let own = k.machine == self.machine;
            let state = own.then(||self.states.get(id)).flatten();
            let mut row = json!({"id":id,"machine":k.machine,"path":k.path,"format":k.format,"keys":k.to_value()["keys"],"state":state.map(|s|json!(s.state)).unwrap_or_else(||json!({})),"error":state.and_then(|s|s.error.as_deref())});
            if let Some(r)=&k.restart {row["restart"]=json!(r);}
            row["stack"]=json!(stack_for(k,&self.machine,projects));
            if own && own_env.contains(&k.path) {row["backendEnv"]=true.into();}
            row
        }).collect()
    }
}

#[cfg(test)]
mod tests;
