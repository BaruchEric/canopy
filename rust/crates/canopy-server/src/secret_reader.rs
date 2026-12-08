//! A reader serves metadata from a signed checkout. Its local key and signed
//! sink passes share a lock so a completed lock request cannot race a write.
mod checkout;
mod key;
pub(crate) mod routes;
mod sinks;

use axum::{http::StatusCode, response::Response};
use canopy_core::{
    passkeeper::{KeychainKeeper, local_keeper},
    pathx::join,
    secretfile::{get, meta_list},
    types::ScanResult,
};
use checkout::SecretCheckout;
use serde_json::{Value, json};
use sinks::{Context, SinkPass};
use std::{
    path::PathBuf,
    sync::{
        Arc, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, OnceCell, broadcast};

const NO_PIN: &str = "no mini signing key pinned yet; run canopy secrets pin <key> --remote <url>";

use key::KeyState as ReaderState;

struct ReaderData {
    keys: key::KeyManager,
    checkout: SecretCheckout,
    pass: SinkPass,
}

pub(crate) struct SecretReader {
    machine: String,
    config_dir: PathBuf,
    board: Option<Arc<tokio::sync::RwLock<ScanResult>>>,
    data: Mutex<ReaderData>,
    last_pull: AtomicU64,
    start: OnceCell<()>,
    public: RwLock<(ReaderState, Value)>,
    last_event: Mutex<String>,
}

impl SecretReader {
    pub(crate) fn new(config_dir: &str, backend: &str) -> Self {
        let keeper = local_keeper(backend, &join(config_dir, "secrets-key.age"), None);
        Self::build(config_dir, backend, keeper)
    }
    #[cfg(test)]
    pub(crate) fn with_keeper(config_dir: &str, keeper: Option<KeychainKeeper>) -> Self {
        Self::build(config_dir, "mac", keeper)
    }
    fn build(config_dir: &str, machine: &str, keeper: Option<KeychainKeeper>) -> Self {
        let data = ReaderData {
            keys: key::KeyManager::new(join(config_dir, "secrets-key.age"), keeper, 18),
            checkout: SecretCheckout::new(join(config_dir, "secrets")),
            pass: SinkPass::default(),
        };
        let public = Self::metadata(machine, &data);
        Self {
            machine: machine.into(),
            config_dir: config_dir.into(),
            board: None,
            data: Mutex::new(data),
            last_pull: AtomicU64::new(0),
            start: OnceCell::new(),
            public: RwLock::new(public),
            last_event: Mutex::new(String::new()),
        }
    }
    pub(crate) fn with_board(mut self, board: Arc<tokio::sync::RwLock<ScanResult>>) -> Self {
        self.board = Some(board);
        self
    }
    pub(crate) async fn start(&self) -> ReaderState {
        self.start.get_or_init(||async {
            let mut d = self.data.lock().await;
            let startup = d.keys.startup().await;
            if let Some(why)=startup.keeper_error { eprintln!("secrets: the keychain did not give up a kept passphrase: {why}"); }
            else if startup.kept_failed { eprintln!("secrets: the kept passphrase did not open the local key"); }
            else if startup.state.open { eprintln!("secrets: this machine's key opened with the passphrase kept in the keychain"); }
            self.refresh(&mut d).await;
        }).await;
        self.public.read().unwrap().0.clone()
    }
    pub(crate) async fn pull(&self) {
        let before = self.last_pull.load(Ordering::Acquire);
        self.start().await;
        let mut data = self.data.lock().await;
        if before == self.last_pull.load(Ordering::Acquire) {
            self.refresh(&mut data).await;
        }
    }
    async fn refresh(&self, data: &mut ReaderData) {
        let config: Value = tokio::fs::read(self.config_dir.join("secrets-config.json"))
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let pin = config["pin"]
            .as_str()
            .filter(|v| crate::settings_reads::is_pin(v));
        let remote = config["remote"].as_str().filter(|v| !v.is_empty());
        data.checkout.pull(pin, remote).await;
        if data.checkout.state().file.is_some() {
            let remotes = sinks::remotes(&self.machine).await;
            if data.pass.at != data.checkout.state().head
                || data.pass.retry
                || data.pass.machines != remotes.iter().map(|r| r.machine.clone()).collect()
            {
                self.sync(data, &remotes).await;
            }
        }
        self.publish(data);
        self.last_pull.fetch_add(1, Ordering::Release);
    }
    async fn sync(&self, data: &mut ReaderData, remotes: &[canopy_core::sinkssh::RemoteSinks]) {
        let snap = data.checkout.state();
        let Some(file) = &snap.file else { return };
        let mut roots = match &self.board {
            Some(board) => board
                .read()
                .await
                .repos
                .iter()
                .filter(|r| r.host.is_none())
                .map(|r| r.path.clone())
                .collect(),
            None => Vec::new(),
        };
        let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
        let claude = home.map(|h| join(&h, ".claude"));
        roots.extend(claude.iter().cloned());
        let mcp_dir = claude.map(|c| join(&c, "mcp-env"));
        let ctx = Context {
            machine: &self.machine,
            roots: &roots,
            applied_path: &self.config_dir.join("secrets-applied.json"),
            mcp_dir: mcp_dir.as_deref(),
            remotes,
        };
        if let Err(e) = data
            .pass
            .apply(
                file,
                snap.head.as_deref(),
                data.keys.identity_for_sinks(),
                ctx,
            )
            .await
        {
            data.pass.retry = true;
            eprintln!("secrets: the reader's sink pass failed: {e}");
        }
    }
    fn metadata(machine: &str, data: &ReaderData) -> (ReaderState, Value) {
        let state = data.keys.state();
        let snap = data.checkout.state();
        let f = snap.file.as_ref();
        let error = snap
            .error
            .as_deref()
            .or_else(|| if f.is_none() { Some(NO_PIN) } else { None });
        let mut info = json!({"ok":f.is_some(),"error":error,"backend":machine,"role":"reader","head":snap.head,"sinksAt":data.pass.at,"refused":snap.refused,
            "lock":data.keys.lock_state(),"recipient":data.keys.recipient()});
        if let (Some(f), Some(recipient)) = (f, state.recipient.as_ref())
            && get(&f.keys, machine) != Some(recipient)
        {
            info["keyUnlisted"] = json!(true);
        }
        if state.kept {
            info["kept"] = json!(true);
        }
        info["secrets"] = json!(f.map(meta_list).unwrap_or_default());
        let mut sinks: Vec<_> = f.into_iter().flat_map(|f| &f.sinks).collect();
        sinks.sort_by(|a, b| a.0.cmp(&b.0));
        let rows = sinks.into_iter().map(|(id, sink)| {
            let owned = sink.machine == machine || data.pass.machines.contains(&sink.machine);
            let status = data.pass.states.get(id).filter(|_| owned);
            let states = status.map(|s| json!(s.state)).unwrap_or_else(|| json!({}));
            let mut row = json!({
                "id": id, "machine": sink.machine, "path": sink.path, "format": sink.format,
                "keys": sink.to_value()["keys"], "state": states, "error": status.and_then(|s| s.error.as_ref())
            });
            if let Some(restart) = &sink.restart {
                row["restart"] = json!(restart);
            }
            row
        }).collect();
        info["sinks"] = Value::Array(rows);
        info["proposals"] = json!([]);
        info["passkeys"] = json!([]);
        info["session"] = json!(false);
        info["firstPasskey"] = json!(false);
        info["gate"] = Value::Null;
        info["unpushed"] = json!(0);
        (state, info)
    }
    fn publish(&self, data: &ReaderData) {
        *self.public.write().unwrap() = Self::metadata(&self.machine, data);
    }
    pub(crate) fn info(&self, backend: &str, origin: &str) -> Value {
        let mut info = self.public.read().unwrap().1.clone();
        info["backend"] = json!(backend);
        info["gate"] = json!(format!("{origin}/?view=secrets"));
        info
    }
    pub(crate) async fn proposals(
        &self,
        match_terms: &[String],
        offset: usize,
        dev_root: &str,
    ) -> Result<Value, String> {
        use canopy_core::secretimport::mac_sources;
        self.start().await;
        let mini = {
            let data = self.data.lock().await;
            data.checkout
                .state()
                .file
                .as_ref()
                .and_then(|file| get(&file.keys, "mini"))
                .filter(|k| !k.is_empty())
                .cloned()
        };
        let Some(mini) = mini else {
            return Err("no verified secrets.json here yet, so no mini key to seal to".into());
        };
        let home = std::env::var("HOME").unwrap_or_default();
        let sources = mac_sources(&home, dev_root);
        self.proposals_from(&sources, &mini, match_terms, offset)
            .await
    }

    async fn proposals_from(
        &self,
        sources: &[canopy_core::secretimport::ImportSource],
        mini: &str,
        match_terms: &[String],
        offset: usize,
    ) -> Result<Value, String> {
        use canopy_core::{
            secretcrypt::{ProposalRef, seal_proposal},
            secretimport::scan_files,
            secretwire::{PENDING, SEALED_LIMIT},
        };
        let scan = scan_files(sources).await;
        let want: Vec<String> = match_terms.iter().map(|t| t.to_lowercase()).collect();
        let max_value = SEALED_LIMIT / 2;
        let fits: Vec<_> = scan
            .found
            .into_iter()
            .filter(|x| {
                let len_ok = x
                    .value
                    .as_ref()
                    .is_none_or(|v| canopy_core::pathx::js_len(v) <= max_value);
                let match_ok = want.is_empty()
                    || want.iter().any(|t| {
                        x.key.to_lowercase().contains(t) || x.source.to_lowercase().contains(t)
                    });
                len_ok && match_ok
            })
            .collect();
        let total = fits.len();
        let start = offset.min(total);
        let end = (start + PENDING).min(total);
        let mut items = Vec::with_capacity(end - start);
        for x in &fits[start..end] {
            let reference = ProposalRef {
                from: self.machine.clone(),
                source: x.source.clone(),
                key: x.key.clone(),
            };
            let sealed = match &x.value {
                None => String::new(),
                Some(v) => seal_proposal(&reference, v, mini)?,
            };
            let mut item = json!({
                "from": reference.from,
                "source": reference.source,
                "key": reference.key,
                "sealed": sealed,
                "merges": Value::Null,
            });
            if x.partial {
                item["partial"] = json!(true);
            }
            items.push(item);
        }
        let left = total.saturating_sub(start + items.len());
        let skipped: Vec<Value> = scan
            .skipped
            .into_iter()
            .map(|s| json!({ "path": s.path, "lines": s.lines }))
            .collect();
        Ok(json!({
            "items": items,
            "missing": scan.missing,
            "left": left,
            "skipped": skipped,
        }))
    }

    async fn take(&self, id: &str, key: &str) -> Result<Value, String> {
        use canopy_core::{
            secretcrypt::{ProposalRef, seal_proposal},
            sinks::read_keys,
            sinksync::{FileIo, SinkIo},
        };
        self.start().await;
        let data = self.data.lock().await;
        let missing = || format!("sink {id} has no key {key}");
        let file = data.checkout.state().file.as_ref().ok_or_else(missing)?;
        let sink = get(&file.sinks, id).ok_or_else(missing)?;
        let name = get(&sink.keys, key).ok_or_else(missing)?;
        let mini = get(&file.keys, "mini").ok_or_else(missing)?;
        if sink.machine != self.machine {
            return Err(format!("sink {id} lives on {}", sink.machine));
        }
        let contents = FileIo
            .read(&sink.path)
            .await?
            .ok_or_else(|| format!("{} does not exist", sink.path))?;
        let values = read_keys(&contents, &sink.format, &[key.to_owned()], true)
            .map_err(|e| format!("{}: {e}", sink.path))?;
        let value = get(&values, key)
            .and_then(|v| v.as_deref())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("{} has no {key}", sink.path))?;
        let reference = ProposalRef {
            from: self.machine.clone(),
            source: sink.path.clone(),
            key: key.to_owned(),
        };
        let sealed = seal_proposal(&reference, value, mini)?;
        Ok(
            json!({"from":reference.from,"source":reference.source,"key":key,"sealed":sealed,"merges":name}),
        )
    }
    async fn key_action(&self, path: &str, body: &Value) -> Response {
        use crate::secret_reads::reply;
        self.start().await;
        let mut data = self.data.lock().await;
        let pass = body["passphrase"].as_str().unwrap_or_default();
        let mut sync = false;
        let (status, result) = match path {
            "/api/secrets/lock" => {
                data.keys.lock();
                sync = true;
                (StatusCode::OK, json!({"ok":true}))
            }
            "/api/secrets/forget" => match data.keys.forget().await {
                Ok(()) => (StatusCode::OK, json!({"ok":true})),
                Err(why) => (StatusCode::INTERNAL_SERVER_ERROR, json!({"error":why})),
            },
            "/api/secrets/unlock" => {
                let result = data.keys.unlock(pass, body["keep"] == true).await;
                if result.ok {
                    sync = true;
                    let mut body = json!({"ok":true});
                    if let Some(kept) = result.kept {
                        body["kept"] = json!(kept);
                    }
                    if let Some(why) = result.why {
                        body["why"] = json!(why);
                    }
                    (StatusCode::OK, body)
                } else {
                    (StatusCode::FORBIDDEN, json!({"error":result.error}))
                }
            }
            "/api/secrets/key" => match data
                .keys
                .create_or_replace(pass, body["replace"] == true)
                .await
            {
                Ok(key) => {
                    if let Some(why) = key.old_keeper_error {
                        eprintln!("secrets: the old kept passphrase could not be removed: {why}");
                    }
                    (StatusCode::OK, json!({"recipient":key.recipient}))
                }
                Err(error) => (StatusCode::CONFLICT, json!({"error":error})),
            },
            _ => (StatusCode::NOT_FOUND, json!({"error":"not found"})),
        };
        if sync && data.checkout.state().file.is_some() {
            self.sync(&mut data, &sinks::remotes(&self.machine).await)
                .await;
        }
        self.publish(&data);
        reply(status, result)
    }
    pub(super) async fn announce(&self, origin: &str, events: &broadcast::Sender<String>) -> Value {
        let mut last = self.last_event.lock().await;
        let info = self.info(&self.machine, origin);
        let text = canopy_core::jsjson::stringify_compact(&info);
        if *last != text {
            *last = text;
            let _ = events.send(canopy_core::jsjson::stringify_compact(
                &json!({"type":"secrets","info":info}),
            ));
        }
        info
    }
    pub(crate) async fn run(reader: Weak<Self>, events: broadcast::Sender<String>, poll: bool) {
        let origin = std::env::var("CANOPY_SECRETS_ORIGIN")
            .unwrap_or_else(|_| "https://canopy.beric.ca".into());
        let mut first = true;
        loop {
            {
                let Some(r) = reader.upgrade() else { return };
                if first {
                    r.start().await;
                    first = false;
                } else {
                    r.pull().await;
                }
                r.announce(&origin, &events).await;
            }
            if !poll {
                return;
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::exec::ExecResult;
    use canopy_core::passkeeper::{KeeperRun, keeper_account, keychain_keeper};
    use canopy_core::secretcrypt::{new_identity, wrap_identity};
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    const PASS: &str = "reader-passphrase-0x5eed";
    const STORED_PASS: &str = "canopy1:cmVhZGVyLXBhc3NwaHJhc2UtMHg1ZWVk";

    fn key(config: &std::path::Path, passphrase: &str) -> String {
        let (identity, recipient) = new_identity();
        let wrapped = wrap_identity(&identity, passphrase, 4).unwrap();
        std::fs::write(config.join("secrets-key.age"), wrapped).unwrap();
        recipient
    }

    fn fake_keeper(
        account: &str,
        stored: Option<&str>,
    ) -> (KeychainKeeper, Arc<Mutex<Vec<Vec<String>>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let value = stored.map(str::to_owned);
        let run: KeeperRun = Arc::new(move |argv, _input| {
            let seen = seen.clone();
            let value = value.clone();
            Box::pin(async move {
                seen.lock().unwrap().push(argv);
                match value {
                    Some(value) => ExecResult {
                        code: 0,
                        stdout: format!("{value}\n"),
                        stderr: String::new(),
                    },
                    None => ExecResult {
                        code: 44,
                        stdout: String::new(),
                        stderr: String::new(),
                    },
                }
            })
        });
        (keychain_keeper(account, Some(run)).unwrap(), calls)
    }

    #[tokio::test]
    async fn no_key_has_no_lock_and_never_reads_the_keeper() {
        let dir = tempdir().unwrap();
        let identity = join(dir.path().to_str().unwrap(), "secrets-key.age");
        let account = keeper_account("mac", &identity);
        let (keeper, calls) = fake_keeper(&account, Some(STORED_PASS));
        let reader = SecretReader::with_keeper(dir.path().to_str().unwrap(), Some(keeper));

        assert_eq!(reader.start().await, ReaderState::default());
        assert_eq!(reader.start().await, ReaderState::default());
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(
            reader.info("mac", "https://canopy.beric.ca")["lock"],
            "none"
        );
    }

    #[tokio::test]
    async fn a_missing_kept_passphrase_is_cached_as_locked_and_uses_the_identity_account() {
        let dir = tempdir().unwrap();
        let identity = dir.path().join("secrets-key.age");
        key(dir.path(), PASS);
        let account = keeper_account("mac", identity.to_str().unwrap());
        let (keeper, calls) = fake_keeper(&account, None);
        let reader = SecretReader::with_keeper(dir.path().to_str().unwrap(), Some(keeper));

        let state = reader.start().await;
        assert_eq!(
            state,
            ReaderState {
                has_key: true,
                ..ReaderState::default()
            }
        );
        let _ = reader.start().await;
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].iter().find(|arg| *arg == "-a").and_then(
                |_| calls[0].get(calls[0].iter().position(|arg| arg == "-a").unwrap() + 1)
            ),
            Some(&account)
        );
        let info = reader.info("mac", "https://canopy.beric.ca");
        assert_eq!(info["lock"], "locked");
        assert_eq!(info["recipient"], Value::Null);
        assert!(info.get("kept").is_none());
    }

    #[tokio::test]
    async fn a_kept_passphrase_opens_once_and_reports_only_public_metadata() {
        let dir = tempdir().unwrap();
        let identity = dir.path().join("secrets-key.age");
        let recipient = key(dir.path(), PASS);
        let account = keeper_account("mac", identity.to_str().unwrap());
        let (keeper, calls) = fake_keeper(&account, Some(STORED_PASS));
        let reader = SecretReader::with_keeper(dir.path().to_str().unwrap(), Some(keeper));

        let state = reader.start().await;
        assert_eq!(state.recipient.as_deref(), Some(recipient.as_str()));
        assert!(state.open && state.kept);
        assert_eq!(calls.lock().unwrap().len(), 1);
        let text = reader.info("mac", "https://canopy.beric.ca").to_string();
        assert!(text.contains(&recipient));
        assert!(!text.contains(PASS));
        assert!(!text.contains("AGE-SECRET-KEY-"));
        assert_eq!(
            reader.info("mac", "https://canopy.beric.ca")["lock"],
            "open"
        );
        assert_eq!(reader.info("mac", "https://canopy.beric.ca")["kept"], true);
    }

    #[tokio::test]
    async fn a_wrong_kept_passphrase_stays_locked_but_kept_without_leaking_it() {
        let dir = tempdir().unwrap();
        let identity = dir.path().join("secrets-key.age");
        key(dir.path(), PASS);
        let account = keeper_account("mac", identity.to_str().unwrap());
        let (keeper, calls) = fake_keeper(
            &account,
            Some("canopy1:b3RoZXItcGFzc3BocmFzZS1uZXZlci1pbi1yZXNwb25zZQ"),
        );
        let reader = SecretReader::with_keeper(dir.path().to_str().unwrap(), Some(keeper));

        let state = reader.start().await;
        assert_eq!(
            state,
            ReaderState {
                has_key: true,
                kept: true,
                ..ReaderState::default()
            }
        );
        assert_eq!(calls.lock().unwrap().len(), 1);
        let info = reader.info("mac", "https://canopy.beric.ca");
        assert_eq!(info["lock"], "locked");
        assert_eq!(info["kept"], true);
        assert!(
            !info
                .to_string()
                .contains("other-passphrase-never-in-response")
        );
    }

    #[tokio::test]
    async fn proposals_scan_filters_seals_and_pages_sources() {
        use canopy_core::secretcrypt::open_proposal;
        use canopy_core::secretimport::{ImportKind, ImportSource};

        let dir = tempdir().unwrap();
        let env_path = dir.path().join(".env");
        std::fs::write(
            &env_path,
            "ALPHA_KEY=secret-alpha\nBETA_TOKEN=secret-beta\n",
        )
        .unwrap();
        let missing_path = dir.path().join("missing.env");
        let (mini_id, mini_pub) = new_identity();
        let reader = SecretReader::with_keeper(dir.path().to_str().unwrap(), None);
        let sources = vec![
            ImportSource {
                path: env_path.to_str().unwrap().into(),
                kind: ImportKind::Dotenv,
            },
            ImportSource {
                path: missing_path.to_str().unwrap().into(),
                kind: ImportKind::Dotenv,
            },
        ];

        let out = reader
            .proposals_from(&sources, &mini_pub, &["alpha".into()], 0)
            .await
            .unwrap();
        assert_eq!(out["missing"], json!([missing_path.to_str().unwrap()]));
        assert_eq!(out["left"], 0);
        let items = out["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["key"], "ALPHA_KEY");
        assert_eq!(items[0]["from"], "mac");
        let opened = open_proposal(
            items[0]["sealed"].as_str().unwrap(),
            &mini_id,
            &canopy_core::secretcrypt::ProposalRef {
                from: "mac".into(),
                source: env_path.to_str().unwrap().into(),
                key: "ALPHA_KEY".into(),
            },
        )
        .unwrap();
        assert_eq!(opened, "secret-alpha");
    }
}
