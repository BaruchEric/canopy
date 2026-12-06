//! The writer's waiting proposal lifecycle (`src/secrets/service.ts`).
//!
//! A proposal is kept sealed on disk until the caller has committed the value
//! to the signed secret file.  This module deliberately stops at the commit
//! boundary: [`ProposalQueue::prepare_approval`] validates and opens an
//! approval, while the service uses the returned value with its `values`
//! helper, changes the sink (when requested), and calls [`ProposalQueue::finish`]
//! only after the commit succeeds.

use crate::config::root_refusal;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use canopy_core::{
    secretcrypt::{ProposalRef, open_proposal, open_value, same_value},
    secretfile::{DOTENV_KEY, JSON_PATH, Obj, SecretFile, SinkDef, format_of, get},
    secretimport::suggest_name,
    secretwire::{PENDING, PROPOSAL_TTL_MS, parse_proposals},
    types::now_ms,
};
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::{collections::HashSet, path::PathBuf, sync::Arc};

use crate::pending::{KeptProposal, read_pending, write_pending};

/// The normalized incoming proposal.  The wire parser has already checked
/// the path, machine, key, sealed age payload and optional fields by the time
/// this type is constructed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalIn {
    pub from: String,
    pub source: String,
    pub key: String,
    pub sealed: String,
    pub merges: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub partial: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl ProposalIn {
    /// Parse and normalize untrusted proposal values with the shared wire
    /// validator.  This is useful to callers that receive the HTTP JSON
    /// before handing it to the service queue.
    pub fn parse_values(values: &[Value]) -> Result<Vec<Self>, String> {
        let normalized = parse_proposals(&Value::Array(values.to_vec()))?;
        normalized
            .into_iter()
            .map(|value| serde_json::from_value(value).map_err(|_| "invalid proposal".to_string()))
            .collect()
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("ProposalIn is serializable")
    }

    fn reference(&self) -> ProposalKey {
        ProposalKey(self.from.clone(), self.source.clone(), self.key.clone())
    }

    fn place(&self) -> ProposalRef {
        ProposalRef {
            from: self.from.clone(),
            source: self.source.clone(),
            key: self.key.clone(),
        }
    }
}

/// A proposal in memory, including the redaction-safe display metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingProposal {
    pub id: String,
    pub p: ProposalIn,
    pub expires: f64,
    pub suggested: String,
    /// The name of an existing secret or proposal with the same value.  It is
    /// only copied into an info response when the caller has a session.
    pub same: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposeCount {
    pub added: usize,
    pub dropped: usize,
    pub in_step: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RestoreResult {
    pub waiting: usize,
    pub expired: usize,
    pub settled: usize,
    pub lost: usize,
}

/// The redaction-safe shape sent to the secrets page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalInfo {
    pub id: String,
    pub from: String,
    pub source: String,
    pub key: String,
    pub suggested: String,
    pub merges: Option<String>,
    pub same: Option<String>,
    pub names_only: bool,
    pub sinkable: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub partial: bool,
    pub expires: f64,
}

/// The approval fields supplied by the gated service action.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ApprovalRequest {
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    /// Required for names-only sources; ignored for an age-sealed proposal.
    pub value: Option<String>,
    pub sink: Option<SinkRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SinkRequest {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretMetadata {
    pub description: String,
    pub tags: Vec<String>,
}

/// A sink update validated against the proposal and the current file.  The
/// service still calls `Writer::set_sink`, which adds the allowlist tag and
/// performs the final file transformation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSink {
    pub id: String,
    pub def: SinkDef,
}

/// Everything the service needs to construct and commit an approval.  No
/// secret value is serializable by this type; it is an in-memory hand-off
/// while the writer mutex is held.
#[derive(Clone, PartialEq, Eq)]
pub struct PreparedApproval {
    pub id: String,
    pub target: String,
    pub value: String,
    /// `true` for a merge or a new target; `false` when the target already
    /// holds the same value and only a sink may be changing.
    pub write_value: bool,
    pub metadata: Option<SecretMetadata>,
    pub sink: Option<PreparedSink>,
    pub message: String,
}

impl fmt::Debug for PreparedApproval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedApproval")
            .field("id", &self.id)
            .field("target", &self.target)
            .field("value", &"<redacted>")
            .field("write_value", &self.write_value)
            .field("metadata", &self.metadata)
            .field("sink", &self.sink)
            .field("message", &self.message)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProposalKey(String, String, String);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Opened {
    NamesOnly,
    Value(String),
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admit {
    Added,
    Dropped,
    InStep,
}

fn next_id(existing: &HashSet<String>) -> String {
    loop {
        let mut bytes = [0u8; 9];
        rand::rng().fill_bytes(&mut bytes);
        let id = URL_SAFE_NO_PAD.encode(bytes);
        if !existing.contains(&id) {
            return id;
        }
    }
}

fn ref_key(p: &ProposalIn) -> ProposalKey {
    p.reference()
}

/// The durable proposal queue.  It is intentionally not tied to `Store` or
/// `Writer`; the service can keep both under its existing serial mutex.
pub struct ProposalQueue {
    path: PathBuf,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    proposals: Vec<PendingProposal>,
    dirty: bool,
}

impl std::fmt::Debug for ProposalQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProposalQueue")
            .field("path", &self.path)
            .field("proposals", &self.proposals)
            .field("dirty", &self.dirty)
            .finish()
    }
}

impl ProposalQueue {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_clock(path, || now_ms() as f64)
    }

    pub fn with_clock(
        path: impl Into<PathBuf>,
        now: impl Fn() -> f64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            path: path.into(),
            now: Arc::new(now),
            proposals: Vec::new(),
            dirty: false,
        }
    }

    #[cfg(test)]
    pub fn pending(&self) -> &[PendingProposal] {
        &self.proposals
    }

    /// Drop proposals past their timestamp.  Expiry is strict, matching the
    /// JavaScript `expires < now` comparison.
    pub fn expire(&mut self) -> usize {
        let t = (self.now)();
        let before = self.proposals.len();
        self.proposals.retain(|p| p.expires >= t);
        let removed = before - self.proposals.len();
        if removed > 0 {
            self.dirty = true;
        }
        removed
    }

    pub fn reject(&mut self, id: &str) -> bool {
        let before = self.proposals.len();
        self.proposals.retain(|p| p.id != id);
        let removed = before != self.proposals.len();
        if removed {
            self.dirty = true;
        }
        removed
    }

    /// Alias used after a successful writer commit.
    pub fn finish(&mut self, id: &str) -> bool {
        self.reject(id)
    }

    /// Persist changed entries with the pending module's 0600 atomic writer.
    /// A failure leaves `dirty` set so the next tick can retry it.
    pub async fn flush(&mut self) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        let list = self
            .proposals
            .iter()
            .map(|p| KeptProposal {
                id: p.id.clone(),
                p: p.p.to_value(),
                expires: p.expires,
            })
            .collect::<Vec<_>>();
        write_pending(&self.path, &list)
            .await
            .map_err(|error| error.to_string())?;
        self.dirty = false;
        Ok(())
    }

    /// Recover sealed proposals after a service restart.  Invalid rows are
    /// counted by `pending::read_pending`; an unreadable whole file is not
    /// overwritten, matching the Bun service's crash-safety behavior.
    pub async fn restore(
        &mut self,
        file: &SecretFile,
        identity: &str,
    ) -> Result<RestoreResult, String> {
        let read = read_pending(&self.path).await;
        let had_entries = !read.list.is_empty();
        let now = (self.now)();
        let known = if read.list.is_empty() {
            Vec::new()
        } else {
            self.known(file, identity)
        };
        let mut known = known;
        let mut result = RestoreResult {
            lost: read.dropped,
            ..RestoreResult::default()
        };
        let mut moved = false;
        for kept in read.list {
            let expires = kept.expires.min(now + PROPOSAL_TTL_MS as f64);
            if kept.expires < now {
                result.expired += 1;
                continue;
            }
            if self.proposals.len() >= PENDING || self.proposals.iter().any(|p| p.id == kept.id) {
                result.lost += 1;
                continue;
            }
            let p: ProposalIn = match serde_json::from_value(kept.p) {
                Ok(p) => p,
                Err(_) => {
                    result.lost += 1;
                    continue;
                }
            };
            match self.admit(kept.id, p, expires, file, identity, &mut known) {
                Admit::Added => {
                    if expires != kept.expires {
                        moved = true;
                    }
                }
                Admit::Dropped => result.lost += 1,
                Admit::InStep => result.settled += 1,
            }
        }
        result.waiting = self.proposals.len();
        self.dirty =
            had_entries && (result.lost > 0 || result.expired > 0 || result.settled > 0 || moved);
        self.flush().await.map(|()| result)
    }

    /// Queue a normalized batch.  The caller can flush after this operation;
    /// keeping that separate lets the service log a failed persistence write
    /// while still returning the successful proposal count.
    pub fn propose(
        &mut self,
        items: &[ProposalIn],
        file: &SecretFile,
        identity: &str,
    ) -> Result<ProposeCount, String> {
        self.expire();
        let mut known = self.known(file, identity);
        let opened: Vec<_> = items.iter().map(|p| self.open(p, identity)).collect();
        let waiting: HashSet<_> = self.proposals.iter().map(|q| ref_key(&q.p)).collect();
        let fresh: HashSet<_> = items
            .iter()
            .zip(&opened)
            .filter(|(p, value)| {
                !waiting.contains(&ref_key(p)) && self.refusal(p, value, file, &known).is_none()
            })
            .map(|(p, _)| ref_key(p))
            .collect();
        if self.proposals.len() + fresh.len() > PENDING {
            return Err(format!(
                "at most {PENDING} proposals wait at once; approve or reject some first"
            ));
        }

        let mut result = ProposeCount::default();
        for p in items {
            self.proposals.retain(|q| {
                let keep = ref_key(&q.p) != ref_key(p);
                if !keep {
                    self.dirty = true;
                }
                keep
            });
            let outcome = self.admit(
                next_id(&self.proposals.iter().map(|q| q.id.clone()).collect()),
                p.clone(),
                (self.now)() + PROPOSAL_TTL_MS as f64,
                file,
                identity,
                &mut known,
            );
            match outcome {
                Admit::Added => result.added += 1,
                Admit::Dropped => result.dropped += 1,
                Admit::InStep => result.in_step += 1,
            }
        }
        Ok(result)
    }

    /// Convenience wrapper for HTTP/service code that still has JSON values.
    pub fn propose_values(
        &mut self,
        items: &[Value],
        file: &SecretFile,
        identity: &str,
    ) -> Result<ProposeCount, String> {
        let parsed = ProposalIn::parse_values(items)?;
        self.propose(&parsed, file, identity)
    }

    /// Return the display projection.  Expiry is performed here just as it is
    /// by the TypeScript `info()` method.
    pub fn info(&mut self, session: bool, machine: &str, roots: &[String]) -> Vec<ProposalInfo> {
        self.expire();
        self.proposals
            .iter()
            .map(|q| ProposalInfo {
                id: q.id.clone(),
                from: q.p.from.clone(),
                source: q.p.source.clone(),
                key: q.p.key.clone(),
                suggested: q.suggested.clone(),
                merges: q.p.merges.clone(),
                same: session.then(|| q.same.clone()).flatten(),
                names_only: q.p.sealed.is_empty(),
                sinkable: sinkable(&q.p, machine, roots),
                partial: q.p.partial,
                expires: q.expires,
            })
            .collect()
    }

    /// Validate and prepare an approval.  This does not mutate the waiting
    /// list or the signed file; call [`finish`](Self::finish) only after the
    /// writer has successfully committed the returned operation.
    pub fn prepare_approval(
        &mut self,
        id: &str,
        request: &ApprovalRequest,
        file: &SecretFile,
        identity: &str,
        machine: &str,
        roots: &[String],
    ) -> Result<PreparedApproval, String> {
        self.expire();
        let q = self
            .proposals
            .iter()
            .find(|q| q.id == id)
            .cloned()
            .ok_or_else(|| "no such proposal; it may have expired".to_string())?;
        let value = match self.open(&q.p, identity) {
            Opened::Value(value) => value.to_string(),
            Opened::NamesOnly => request.value.clone().ok_or_else(|| {
                "this source can only be listed; type its value to approve it".to_string()
            })?,
            Opened::Failed => {
                return Err("this proposal's value cannot be opened with this key".into());
            }
        };
        let target = q.p.merges.clone().unwrap_or_else(|| request.name.clone());
        let mut write_value = false;
        let metadata = if q.p.merges.is_some() {
            if get(&file.secrets, &target).is_none() {
                return Err(format!("{target} is gone"));
            }
            write_value = true;
            None
        } else if let Some(existing) = get(&file.secrets, &target) {
            let current = open_value(&existing.value, identity, &target, &existing.rotated)?;
            if !same_value(&current, &value) {
                return Err(format!(
                    "{target} exists with another value; pick another name, or rotate it"
                ));
            }
            None
        } else {
            write_value = true;
            Some(SecretMetadata {
                description: request.description.clone(),
                tags: request.tags.clone(),
            })
        };

        let sink = if let Some(sink) = &request.sink {
            // This is intentionally before format/key checks: it is the
            // order and wording of the Bun approval path.
            if q.p.partial && q.p.from == machine {
                return Err(format!(
                    "{} has lines canopy cannot read, so it cannot be a sink on {machine}; approve this without one",
                    q.p.source
                ));
            }
            let format = format_of(&q.p.source).ok_or_else(|| {
                format!(
                    "{} cannot be a sink; only dotenv and json files can",
                    q.p.source
                )
            })?;
            let key_ok = match format {
                "dotenv" => DOTENV_KEY.is_match(&q.p.key),
                "json" => JSON_PATH.is_match(&q.p.key),
                _ => false,
            };
            if !key_ok {
                return Err(format!("{} cannot be a {format} sink key", q.p.key));
            }
            if q.p.from == machine
                && let Some(why) = root_refusal(&q.p.source, roots)
            {
                return Err(why);
            }
            let old = get(&file.sinks, &sink.id);
            if let Some(old) = old
                && (old.machine != q.p.from || old.path != q.p.source)
            {
                return Err(format!("sink {} writes another file", sink.id));
            }
            let mut keys: Obj<String> = old.map(|old| old.keys.clone()).unwrap_or_default();
            set_obj(&mut keys, &q.p.key, target.clone());
            Some(PreparedSink {
                id: sink.id.clone(),
                def: SinkDef {
                    machine: q.p.from.clone(),
                    path: q.p.source.clone(),
                    format: format.to_string(),
                    keys,
                    restart: old.and_then(|old| old.restart.clone()),
                },
            })
        } else {
            None
        };
        let message = if let Some(sink) = &sink {
            format!("secrets: import {target} into sink {}", sink.id)
        } else if q.p.merges.is_some() {
            format!("secrets: take {target} from {}", q.p.from)
        } else {
            format!("secrets: import {target}")
        };
        Ok(PreparedApproval {
            id: q.id,
            target,
            value,
            write_value,
            metadata,
            sink,
            message,
        })
    }

    fn open(&self, p: &ProposalIn, identity: &str) -> Opened {
        if p.sealed.is_empty() {
            Opened::NamesOnly
        } else {
            match open_proposal(&p.sealed, identity, &p.place()) {
                Ok(value) => Opened::Value(value),
                Err(_) => Opened::Failed,
            }
        }
    }

    fn known(&self, file: &SecretFile, identity: &str) -> Vec<(String, String)> {
        let mut known = Vec::new();
        for (name, entry) in &file.secrets {
            if let Ok(value) = open_value(&entry.value, identity, name, &entry.rotated) {
                known.push((name.clone(), value));
            }
        }
        for q in &self.proposals {
            if q.p.sealed.is_empty() {
                continue;
            }
            if let Opened::Value(value) = self.open(&q.p, identity) {
                known.push((format!("{} from {}", q.p.key, q.p.source), value));
            }
        }
        known
    }

    fn in_step(
        &self,
        p: &ProposalIn,
        value: &Opened,
        file: &SecretFile,
        known: &[(String, String)],
    ) -> bool {
        let Opened::Value(value) = value else {
            return false;
        };
        if p.merges.is_some() {
            return false;
        }
        for sink in file.sinks.iter().map(|(_, sink)| sink) {
            if sink.machine != p.from || sink.path != p.source {
                continue;
            }
            let Some(name) = get(&sink.keys, &p.key) else {
                continue;
            };
            let Some((_, held)) = known.iter().find(|(known_name, _)| known_name == name) else {
                continue;
            };
            return same_value(held, value);
        }
        false
    }

    fn refusal(
        &self,
        p: &ProposalIn,
        value: &Opened,
        file: &SecretFile,
        known: &[(String, String)],
    ) -> Option<Admit> {
        if matches!(value, Opened::Failed) {
            return Some(Admit::Dropped);
        }
        if p.merges
            .as_ref()
            .is_some_and(|name| get(&file.secrets, name).is_none())
        {
            return Some(Admit::Dropped);
        }
        self.in_step(p, value, file, known).then_some(Admit::InStep)
    }

    fn admit(
        &mut self,
        id: String,
        p: ProposalIn,
        expires: f64,
        file: &SecretFile,
        identity: &str,
        known: &mut Vec<(String, String)>,
    ) -> Admit {
        let value = self.open(&p, identity);
        if let Some(outcome) = self.refusal(&p, &value, file, known) {
            return outcome;
        }
        let same = match &value {
            Opened::Value(value) => known
                .iter()
                .find(|(_, known_value)| same_value(known_value, value))
                .map(|(name, _)| name.clone()),
            Opened::NamesOnly => None,
            Opened::Failed => None,
        };
        self.proposals.push(PendingProposal {
            id,
            suggested: suggest_name(&p.source, &p.key),
            p: p.clone(),
            expires,
            same,
        });
        self.dirty = true;
        if let Opened::Value(value) = value {
            known.push((format!("{} from {}", p.key, p.source), value));
        }
        Admit::Added
    }
}

fn set_obj(values: &mut Obj<String>, key: &str, value: String) {
    if let Some((_, slot)) = values.iter_mut().find(|(name, _)| name == key) {
        *slot = value;
    } else {
        values.push((key.to_string(), value));
    }
}

fn sinkable(p: &ProposalIn, machine: &str, roots: &[String]) -> bool {
    format_of(&p.source).is_some()
        && (p.from != machine || (!p.partial && root_refusal(&p.source, roots).is_none()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::{
        secretcrypt::{new_identity, seal_proposal, seal_value},
        secretfile::{SecretEntry, empty_file},
    };
    use serde_json::json;
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex},
    };
    use tempfile::tempdir;

    fn clock(value: f64) -> (Arc<Mutex<f64>>, impl Fn() -> f64 + Send + Sync + 'static) {
        let now = Arc::new(Mutex::new(value));
        let copy = Arc::clone(&now);
        (now, move || *copy.lock().unwrap())
    }

    fn proposal(
        from: &str,
        source: &str,
        key: &str,
        sealed: String,
        merges: Option<&str>,
    ) -> ProposalIn {
        ProposalIn {
            from: from.into(),
            source: source.into(),
            key: key.into(),
            sealed,
            merges: merges.map(str::to_owned),
            partial: false,
        }
    }

    fn held_file(identity: &str, recipient: &str, name: &str, value: &str) -> SecretFile {
        let mut file = empty_file(&[("mini", recipient), ("breakglass", recipient)]);
        let stamp = "2026-12-05T00:00:00.000Z";
        file.secrets.push((
            name.into(),
            SecretEntry {
                description: String::new(),
                tags: vec![],
                created: stamp.into(),
                rotated: stamp.into(),
                to: vec!["breakglass".into(), "mini".into()],
                allow: vec![],
                value: seal_value(name, value, stamp, &[recipient.into()]).unwrap(),
            },
        ));
        // Open once here so the fixture fails at construction if its age
        // identity/recipient pair ever stops matching.
        assert_eq!(
            open_value(&file.secrets[0].1.value, identity, name, stamp).unwrap(),
            value
        );
        file
    }

    fn roots(path: &str) -> Vec<String> {
        vec![path.into()]
    }

    #[test]
    fn proposes_redacted_entries_and_session_only_same_matches() {
        let (identity, recipient) = new_identity();
        let file = held_file(&identity, &recipient, "held", "same-value");
        let p = proposal(
            "mac",
            "/Users/e/dev/.env",
            "API_KEY",
            seal_proposal(
                &ProposalRef {
                    from: "mac".into(),
                    source: "/Users/e/dev/.env".into(),
                    key: "API_KEY".into(),
                },
                "same-value",
                &recipient,
            )
            .unwrap(),
            None,
        );
        let mut queue = ProposalQueue::new("/tmp/unused-proposals.json");
        let count = queue.propose(&[p], &file, &identity).unwrap();
        assert_eq!(
            count,
            ProposeCount {
                added: 1,
                ..ProposeCount::default()
            }
        );
        let hidden = queue.info(false, "mini", &roots("/opt/stacks"));
        assert_eq!(hidden[0].same, None);
        assert_eq!(
            queue.info(true, "mini", &roots("/opt/stacks"))[0].same,
            Some("held".into())
        );
        assert_eq!(hidden[0].suggested, "api_key");
        let json = serde_json::to_string(&hidden[0]).unwrap();
        assert!(!json.contains("same-value"));
    }

    #[test]
    fn names_only_requires_a_value_and_expiry_is_strict() {
        let (now, make_clock) = clock(1_000.0);
        let (_, recipient) = new_identity();
        let file = empty_file(&[("mini", &recipient)]);
        let p = proposal("mac", "/Users/e/.sops.yaml", "TOKEN", String::new(), None);
        let mut queue = ProposalQueue::with_clock(PathBuf::from("/tmp/proposals"), make_clock);
        queue.propose(&[p], &file, "not-an-identity").unwrap();
        let id = queue.pending()[0].id.clone();
        let request = ApprovalRequest {
            name: "token".into(),
            description: String::new(),
            tags: vec![],
            value: None,
            sink: None,
        };
        assert_eq!(
            queue.prepare_approval(&id, &request, &file, "not-an-identity", "mini", &[]),
            Err("this source can only be listed; type its value to approve it".into())
        );
        *now.lock().unwrap() = 1_000.0 + PROPOSAL_TTL_MS as f64 + 1.0;
        assert!(queue.info(false, "mini", &[]).is_empty());
    }

    #[tokio::test]
    async fn flush_and_restore_keep_ids_times_and_never_write_plaintext() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("proposals.json");
        let (identity, recipient) = new_identity();
        let file = empty_file(&[("mini", &recipient)]);
        let p = proposal(
            "mac",
            "/Users/e/.env",
            "TOKEN",
            seal_proposal(
                &ProposalRef {
                    from: "mac".into(),
                    source: "/Users/e/.env".into(),
                    key: "TOKEN".into(),
                },
                "do-not-store-this",
                &recipient,
            )
            .unwrap(),
            None,
        );
        let (now, make_clock) = clock(10_000.0);
        let mut first = ProposalQueue::with_clock(path.clone(), make_clock);
        first.propose(&[p], &file, &identity).unwrap();
        let before = first.pending().to_vec();
        first.flush().await.unwrap();
        let text = tokio::fs::read_to_string(&path).await.unwrap();
        assert!(!text.contains("do-not-store-this"));
        let (_, restore_clock) = clock(*now.lock().unwrap());
        let mut second = ProposalQueue::with_clock(path, restore_clock);
        let result = second.restore(&file, &identity).await.unwrap();
        assert_eq!(result.waiting, 1);
        assert_eq!(second.pending()[0].id, before[0].id);
        assert_eq!(second.pending()[0].expires, before[0].expires);
    }

    #[test]
    fn in_step_is_counted_but_a_different_machine_is_not() {
        let (identity, recipient) = new_identity();
        let mut file = held_file(&identity, &recipient, "api", "v1");
        file.sinks.push((
            "app".into(),
            SinkDef {
                machine: "mini".into(),
                path: "/opt/stacks/app/.env".into(),
                format: "dotenv".into(),
                keys: vec![("API".into(), "api".into())],
                restart: None,
            },
        ));
        let p = proposal(
            "mini",
            "/opt/stacks/app/.env",
            "API",
            seal_proposal(
                &ProposalRef {
                    from: "mini".into(),
                    source: "/opt/stacks/app/.env".into(),
                    key: "API".into(),
                },
                "v1",
                &recipient,
            )
            .unwrap(),
            None,
        );
        let mut queue = ProposalQueue::new("/tmp/unused-proposals.json");
        assert_eq!(queue.propose(&[p], &file, &identity).unwrap().in_step, 1);
        assert!(queue.pending().is_empty());
    }

    #[test]
    fn prepare_approval_returns_value_metadata_and_sink_without_mutating_queue() {
        let (identity, recipient) = new_identity();
        let file = empty_file(&[("mini", &recipient)]);
        let p = proposal(
            "mac",
            "/Users/e/dev/.env",
            "CF_TOKEN",
            seal_proposal(
                &ProposalRef {
                    from: "mac".into(),
                    source: "/Users/e/dev/.env".into(),
                    key: "CF_TOKEN".into(),
                },
                "secret",
                &recipient,
            )
            .unwrap(),
            None,
        );
        let mut queue = ProposalQueue::new("/tmp/unused-proposals.json");
        queue.propose(&[p], &file, &identity).unwrap();
        let id = queue.pending()[0].id.clone();
        let prepared = queue
            .prepare_approval(
                &id,
                &ApprovalRequest {
                    name: "cf_token".into(),
                    description: "Cloudflare".into(),
                    tags: vec!["infra".into()],
                    value: None,
                    sink: Some(SinkRequest { id: "dns".into() }),
                },
                &file,
                &identity,
                "mini",
                &roots("/opt/stacks"),
            )
            .unwrap();
        assert_eq!(prepared.target, "cf_token");
        assert_eq!(prepared.value, "secret");
        assert!(prepared.write_value);
        assert_eq!(
            prepared.metadata.as_ref().unwrap().description,
            "Cloudflare"
        );
        assert_eq!(prepared.sink.as_ref().unwrap().def.machine, "mac");
        assert_eq!(prepared.message, "secrets: import cf_token into sink dns");
        assert_eq!(queue.pending().len(), 1);
    }

    #[test]
    fn partial_own_file_cannot_be_approved_as_a_sink() {
        let (identity, recipient) = new_identity();
        let file = empty_file(&[("mini", &recipient)]);
        let mut p = proposal(
            "mini",
            "/opt/stacks/app/.env",
            "TOKEN",
            seal_proposal(
                &ProposalRef {
                    from: "mini".into(),
                    source: "/opt/stacks/app/.env".into(),
                    key: "TOKEN".into(),
                },
                "secret",
                &recipient,
            )
            .unwrap(),
            None,
        );
        p.partial = true;
        let mut queue = ProposalQueue::new("/tmp/unused-proposals.json");
        queue.propose(&[p], &file, &identity).unwrap();
        let id = queue.pending()[0].id.clone();
        let error = queue
            .prepare_approval(
                &id,
                &ApprovalRequest {
                    name: "token".into(),
                    description: String::new(),
                    tags: vec![],
                    value: None,
                    sink: Some(SinkRequest { id: "app".into() }),
                },
                &file,
                &identity,
                "mini",
                &roots("/opt/stacks"),
            )
            .unwrap_err();
        assert!(error.contains("cannot be a sink on mini"));
    }

    #[test]
    fn merge_replaces_existing_target_and_uses_take_message() {
        let (identity, recipient) = new_identity();
        let file = held_file(&identity, &recipient, "target", "old");
        let p = proposal(
            "mini",
            "/opt/stacks/app/.env",
            "TOKEN",
            seal_proposal(
                &ProposalRef {
                    from: "mini".into(),
                    source: "/opt/stacks/app/.env".into(),
                    key: "TOKEN".into(),
                },
                "new",
                &recipient,
            )
            .unwrap(),
            Some("target"),
        );
        let mut queue = ProposalQueue::new("/tmp/unused-proposals.json");
        queue.propose(&[p], &file, &identity).unwrap();
        let id = queue.pending()[0].id.clone();
        let prepared = queue
            .prepare_approval(
                &id,
                &ApprovalRequest {
                    name: "ignored".into(),
                    description: String::new(),
                    tags: vec![],
                    value: None,
                    sink: None,
                },
                &file,
                &identity,
                "mini",
                &[],
            )
            .unwrap();
        assert_eq!(prepared.target, "target");
        assert_eq!(prepared.value, "new");
        assert!(prepared.write_value);
        assert_eq!(prepared.metadata, None);
        assert_eq!(prepared.message, "secrets: take target from mini");
    }

    #[test]
    fn values_from_wire_are_normalized_before_queueing() {
        let values = vec![json!({
            "from": "mac",
            "source": "/Users/e/.env",
            "key": "TOKEN",
            "sealed": "",
            "merges": null,
            "partial": false,
            "extra": "dropped"
        })];
        let parsed = ProposalIn::parse_values(&values).unwrap();
        assert_eq!(parsed.len(), 1);
        assert!(!parsed[0].partial);
        assert!(parsed[0].to_value().get("extra").is_none());
    }
}
