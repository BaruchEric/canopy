//! The writer's side of secrets.json (src/secrets/store.ts).
//!
//! A store owns the mini's age identity and signing key in the data volume,
//! keeps the signed checkout at repo/secrets.json, and makes every change a
//! signed commit authored by canopy@mini. A failed push deliberately leaves
//! the commit in place: the next open or explicit push can retry it.

use canopy_core::exec::{ExecOptions, ExecResult, exec, first_line};
use canopy_core::host::shell_quote;
use canopy_core::secretcrypt::{
    SigningKey, identity_recipient, new_identity, new_signing_key, signing_key,
};
use canopy_core::secretfile::{
    SecretFile, empty_file, get, parse_secret_file, serialize_file, sign_file, verify_file,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;

pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorePaths {
    pub repo: PathBuf,
    pub file: PathBuf,
    pub keys: PathBuf,
    pub identity: PathBuf,
    pub signing_key: PathBuf,
    pub signing_pub: PathBuf,
    pub deploy_key: PathBuf,
    pub known_hosts: PathBuf,
    pub audit: PathBuf,
    pub passkeys: PathBuf,
    pub applied: PathBuf,
    pub proposals: PathBuf,
}

/// The equivalent of storePaths(data).
pub fn store_paths(data: impl AsRef<Path>) -> StorePaths {
    let data = data.as_ref();
    let repo = data.join("repo");
    let keys = data.join("keys");
    StorePaths {
        file: repo.join("secrets.json"),
        repo,
        identity: keys.join("mini.age"),
        signing_key: keys.join("signing.key"),
        signing_pub: keys.join("signing.pub"),
        deploy_key: keys.join("deploy"),
        known_hosts: keys.join("known_hosts"),
        keys,
        audit: data.join("audit.jsonl"),
        passkeys: data.join("passkeys.json"),
        applied: data.join("applied.json"),
        proposals: data.join("proposals.json"),
    }
}

pub struct StoreOptions {
    pub data: PathBuf,
    /// Forgejo's URL for eric/secrets; None keeps the store local.
    pub remote: Option<String>,
    pub breakglass: String,
    pub log: Log,
}

struct KeyState {
    identity: String,
    signer: SigningKey,
    public_b64: String,
    recipient: String,
}

pub struct Store {
    pub file: SecretFile,
    pub head: Option<String>,
    pub unpushed: u64,
    pub recipient: String,
    pub public_b64: String,
    identity: String,
    signer: SigningKey,
    opts: StoreOptions,
    paths: StorePaths,
}

async fn exists(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok()
}

fn io_error(path: &Path, error: std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// Write a key with create_new, matching Bun's flag wx.
async fn write_key(path: &Path, text: &str) -> Result<(), String> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        options.mode(0o400);
    }
    let mut file = options.open(path).await.map_err(|e| io_error(path, e))?;
    file.write_all(text.as_bytes())
        .await
        .map_err(|e| io_error(path, e))?;
    file.flush().await.map_err(|e| io_error(path, e))?;
    #[cfg(unix)]
    tokio::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o400))
        .await
        .map_err(|e| io_error(path, e))?;
    Ok(())
}

async fn chmod(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        tokio::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
            .await
            .map_err(|e| io_error(path, e))?;
    }
    Ok(())
}

async fn read_trimmed(path: &Path) -> Result<String, String> {
    tokio::fs::read_to_string(path)
        .await
        .map(|text| text.trim().to_string())
        .map_err(|e| io_error(path, e))
}

/// Publish a complete signed document in one rename. Each attempt owns its temporary file.
async fn replace_checkout_file(path: &Path, bytes: Vec<u8>) -> Result<(), String> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = path.parent().ok_or("missing checkout directory")?;
        let mut file = tempfile::Builder::new()
            .prefix(".secrets-")
            .permissions(std::fs::Permissions::from_mode(0o644))
            .tempfile_in(dir)
            .map_err(|e| io_error(&path, e))?;
        file.write_all(&bytes).map_err(|e| io_error(&path, e))?;
        file.persist(&path).map_err(|e| io_error(&path, e.error))?;
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())?
}

impl Store {
    pub async fn open(opts: StoreOptions) -> Result<Self, String> {
        let paths = store_paths(&opts.data);
        let keys = Self::keys(&opts, &paths).await?;
        let mut store = Self {
            file: empty_file(&[]),
            head: None,
            unpushed: 0,
            recipient: keys.recipient,
            public_b64: keys.public_b64,
            identity: keys.identity,
            signer: keys.signer,
            opts,
            paths,
        };
        store.checkout().await?;
        Ok(store)
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }

    async fn keys(opts: &StoreOptions, paths: &StorePaths) -> Result<KeyState, String> {
        tokio::fs::create_dir_all(&paths.keys)
            .await
            .map_err(|e| io_error(&paths.keys, e))?;
        chmod(&paths.keys, 0o700).await?;

        if !exists(&paths.identity).await {
            let (identity, _) = new_identity();
            write_key(&paths.identity, &format!("{identity}\n")).await?;
        }
        if !exists(&paths.signing_key).await {
            let (private_b64, public_b64) = new_signing_key();
            write_key(&paths.signing_key, &format!("{private_b64}\n")).await?;
            tokio::fs::write(&paths.signing_pub, format!("{public_b64}\n"))
                .await
                .map_err(|e| io_error(&paths.signing_pub, e))?;
            chmod(&paths.signing_pub, 0o444).await?;
        }
        if opts
            .remote
            .as_deref()
            .is_some_and(|remote| remote.starts_with("ssh://"))
            && !exists(&paths.deploy_key).await
        {
            let args = vec![
                "ssh-keygen".to_string(),
                "-q".to_string(),
                "-t".to_string(),
                "ed25519".to_string(),
                "-N".to_string(),
                String::new(),
                "-C".to_string(),
                "canopy-secrets@mini".to_string(),
                "-f".to_string(),
                paths.deploy_key.display().to_string(),
            ];
            let result = exec(
                &args,
                &ExecOptions {
                    timeout_ms: Some(30_000),
                    ..ExecOptions::default()
                },
            )
            .await;
            if result.code != 0 {
                return Err(format!("ssh-keygen failed: {}", result.stderr.trim()));
            }
            chmod(&paths.deploy_key, 0o400).await?;
            let public = read_trimmed(&paths.deploy_key.with_extension("pub")).await?;
            (opts.log)(&format!(
                "secrets: new deploy key for Forgejo (add it to eric/secrets with write access): {public}"
            ));
        }

        let identity = read_trimmed(&paths.identity).await?;
        let private_b64 = read_trimmed(&paths.signing_key).await?;
        let signer = signing_key(&private_b64)?;
        let public_b64 = read_trimmed(&paths.signing_pub).await?;
        let recipient = identity_recipient(&identity)?;
        (opts.log)(&format!(
            "secrets: mini recipient {recipient}, signing key {public_b64}"
        ));
        Ok(KeyState {
            identity,
            signer,
            public_b64,
            recipient,
        })
    }

    fn ssh_command(&self) -> String {
        format!(
            "ssh -i {} -o IdentitiesOnly=yes -o {} -o StrictHostKeyChecking=accept-new -o BatchMode=yes",
            shell_quote(&self.paths.deploy_key.to_string_lossy()),
            shell_quote(&crate::known_hosts_option(
                &self.paths.known_hosts.to_string_lossy()
            ))
        )
    }

    fn git_options(&self, timeout_ms: u64) -> ExecOptions {
        ExecOptions {
            cwd: None,
            timeout_ms: Some(timeout_ms),
            env: vec![
                ("GIT_AUTHOR_NAME".into(), "canopy".into()),
                ("GIT_AUTHOR_EMAIL".into(), "canopy@mini".into()),
                ("GIT_COMMITTER_NAME".into(), "canopy".into()),
                ("GIT_COMMITTER_EMAIL".into(), "canopy@mini".into()),
                ("GIT_TERMINAL_PROMPT".into(), "0".into()),
                ("GIT_SSH_COMMAND".into(), self.ssh_command()),
            ],
            ..ExecOptions::default()
        }
    }

    async fn git_owned(&self, args: &[String]) -> ExecResult {
        let mut command = Vec::with_capacity(args.len() + 3);
        command.push("git".to_string());
        command.push("-C".to_string());
        command.push(self.paths.repo.display().to_string());
        command.extend(args.iter().cloned());
        exec(&command, &self.git_options(60_000)).await
    }

    async fn git(&self, args: &[&str]) -> ExecResult {
        let args = args
            .iter()
            .map(|arg| (*arg).to_string())
            .collect::<Vec<_>>();
        self.git_owned(&args).await
    }

    async fn checkout(&mut self) -> Result<(), String> {
        if !exists(&self.paths.repo.join(".git")).await {
            let result = if let Some(remote) = &self.opts.remote {
                let args = vec![
                    "git".to_string(),
                    "clone".to_string(),
                    "-q".to_string(),
                    remote.clone(),
                    self.paths.repo.display().to_string(),
                ];
                exec(
                    &args,
                    &ExecOptions {
                        timeout_ms: Some(120_000),
                        env: vec![
                            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
                            ("GIT_SSH_COMMAND".into(), self.ssh_command()),
                        ],
                        ..ExecOptions::default()
                    },
                )
                .await
            } else {
                let args = vec![
                    "git".to_string(),
                    "init".to_string(),
                    "-q".to_string(),
                    "-b".to_string(),
                    "main".to_string(),
                    self.paths.repo.display().to_string(),
                ];
                exec(&args, &ExecOptions::default()).await
            };
            if result.code != 0 {
                return Err(format!(
                    "the checkout could not be made: {}",
                    result.stderr.trim()
                ));
            }
            let _ = self.git(&["symbolic-ref", "HEAD", "refs/heads/main"]).await;
        } else if let Some(remote) = self.opts.remote.clone() {
            let url = self.git(&["remote", "get-url", "origin"]).await;
            if url.code != 0 {
                let args = vec![
                    "remote".to_string(),
                    "add".to_string(),
                    "origin".to_string(),
                    remote,
                ];
                let _ = self.git_owned(&args).await;
            } else if url.stdout.trim() != remote {
                let args = vec![
                    "remote".to_string(),
                    "set-url".to_string(),
                    "origin".to_string(),
                    remote,
                ];
                let _ = self.git_owned(&args).await;
                let _ = self
                    .git(&["update-ref", "-d", "refs/remotes/origin/main"])
                    .await;
            }
            self.fast_forward().await;
        }

        if !exists(&self.paths.file).await {
            let empty = empty_file(&[
                ("mini", self.recipient.as_str()),
                ("breakglass", self.opts.breakglass.as_str()),
            ]);
            self.commit(empty, "secrets: start the store").await?;
            return Ok(());
        }
        let text = tokio::fs::read_to_string(&self.paths.file)
            .await
            .map_err(|e| io_error(&self.paths.file, e))?;
        let parsed = parse_secret_file(&text)
            .map_err(|error| format!("secrets.json does not parse: {error}"))?;
        if !verify_file(&parsed, &self.public_b64) {
            return Err(
                "secrets.json is not signed by this mini's key; restore the key or run canopy secrets recover".into(),
            );
        }
        if get(&parsed.keys, "mini") != Some(&self.recipient) {
            return Err(
                "secrets.json names another mini key; restore the key or run canopy secrets recover".into(),
            );
        }
        self.file = parsed;
        self.refresh_head().await;
        if self.opts.remote.is_some() && self.unpushed > 0 {
            self.push().await?;
        }
        Ok(())
    }

    async fn fast_forward(&self) {
        let fetched = self.git(&["fetch", "-q", "origin"]).await;
        if fetched.code != 0 {
            (self.opts.log)(&format!(
                "secrets: fetch failed, going on with the local checkout: {}",
                first_line(&fetched.stderr)
            ));
            return;
        }
        if self
            .git(&["rev-parse", "-q", "--verify", "refs/remotes/origin/main"])
            .await
            .code
            != 0
        {
            return;
        }
        let same = self
            .git(&["rev-parse", "HEAD", "refs/remotes/origin/main"])
            .await;
        let mut lines = same.stdout.trim().lines();
        let here = lines.next().unwrap_or("");
        let there = lines.next().unwrap_or("");
        if same.code == 0 && here == there {
            return;
        }
        let ahead = self
            .git(&["merge-base", "--is-ancestor", "HEAD", "origin/main"])
            .await;
        if ahead.code == 0 {
            if let Some(why) = self.refusal("origin/main").await {
                (self.opts.log)(&format!(
                    "secrets: Forgejo's main is not taken: {why}; pushes will fail until it is reset"
                ));
            } else {
                let _ = self.git(&["merge", "-q", "--ff-only", "origin/main"]).await;
            }
            return;
        }
        let behind = self
            .git(&["merge-base", "--is-ancestor", "origin/main", "HEAD"])
            .await;
        if behind.code != 0 {
            (self.opts.log)(
                "secrets: Forgejo's history and this checkout have split; pushes will fail until one is reset",
            );
        }
    }

    async fn refusal(&self, revision: &str) -> Option<String> {
        let ours = self.git(&["show", "HEAD:secrets.json"]).await;
        let revision_file = format!("{revision}:secrets.json");
        let theirs = self.git_owned(&["show".into(), revision_file]).await;
        if theirs.code != 0 {
            return (ours.code == 0).then_some("it has no secrets.json".into());
        }
        let parsed = match parse_secret_file(&theirs.stdout) {
            Ok(file) => file,
            Err(error) => return Some(format!("its secrets.json does not parse ({error})")),
        };
        if !verify_file(&parsed, &self.public_b64) {
            return Some("its secrets.json is not signed by this mini's key".into());
        }
        if ours.code == 0
            && let Ok(mine) = parse_secret_file(&ours.stdout)
            && parsed.seq <= mine.seq
        {
            return Some(format!(
                "it holds an older file (seq {}, not after {})",
                parsed.seq, mine.seq
            ));
        }
        None
    }

    async fn refresh_head(&mut self) {
        let head = self.git(&["rev-parse", "--short", "HEAD"]).await;
        self.head = (head.code == 0).then(|| head.stdout.trim().to_string());
        if self.opts.remote.is_none() {
            self.unpushed = 0;
            return;
        }
        let count = self
            .git(&["rev-list", "--count", "origin/main..HEAD"])
            .await;
        self.unpushed = if count.code == 0 {
            count.stdout.trim().parse().unwrap_or(0)
        } else {
            self.git(&["rev-list", "--count", "HEAD"])
                .await
                .stdout
                .trim()
                .parse()
                .unwrap_or(0)
        };
    }

    pub async fn commit(&mut self, mut next: SecretFile, message: &str) -> Result<(), String> {
        next.seq = next
            .seq
            .checked_add(1)
            .ok_or_else(|| "the secrets sequence is too large".to_string())?;
        next.signature = None;
        let signed = sign_file(&next, &self.signer, "mini");
        let previous = match tokio::fs::read(&self.paths.file).await {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_error(&self.paths.file, e)),
        };
        replace_checkout_file(&self.paths.file, serialize_file(&signed).into_bytes()).await?;
        let add = self.git(&["add", "secrets.json"]).await;
        let committed = if add.code == 0 {
            self.git_owned(&["commit".into(), "-q".into(), "-m".into(), message.into()])
                .await
        } else {
            add
        };
        if committed.code != 0 {
            let failure = committed.stderr.trim().to_string();
            let restored = match previous {
                Some(bytes) => replace_checkout_file(&self.paths.file, bytes).await,
                None => tokio::fs::remove_file(&self.paths.file)
                    .await
                    .map_err(|e| io_error(&self.paths.file, e)),
            };
            let index = if self.head.is_some() {
                self.git(&["reset", "-q", "HEAD", "--", "secrets.json"])
                    .await
            } else {
                self.git(&[
                    "rm",
                    "-q",
                    "--cached",
                    "--ignore-unmatch",
                    "--",
                    "secrets.json",
                ])
                .await
            };
            if index.code != 0 {
                return Err(format!(
                    "the commit failed: {failure}; could not restore the index: {}",
                    index.stderr.trim()
                ));
            }
            return match restored {
                Ok(()) => Err(format!("the commit failed: {failure}")),
                Err(error) => Err(format!(
                    "the commit failed: {failure}; could not restore secrets.json: {error}"
                )),
            };
        }
        self.file = signed;
        self.push().await
    }

    pub async fn push(&mut self) -> Result<(), String> {
        if self.opts.remote.is_some() {
            let pushed = self.git(&["push", "-q", "origin", "HEAD:main"]).await;
            if pushed.code != 0 {
                (self.opts.log)(&format!(
                    "secrets: push failed, the commit waits: {}",
                    first_line(&pushed.stderr)
                ));
            } else {
                let _ = self.git(&["fetch", "-q", "origin"]).await;
            }
        }
        self.refresh_head().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
