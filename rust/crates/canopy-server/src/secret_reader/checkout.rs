//! A pinned, read-only checkout of the secrets repository.
//!
//! This is the checkout half of `src/core/secretlocal.ts`: git may move the
//! local branch only after the remote file has parsed, carries the pinned
//! mini signature, and advances the signed sequence.  The last accepted
//! `file`/`head` stay in memory when a fetch, validation, merge, or checkout
//! fails.  The caller owns serialization around [`SecretCheckout::pull`].

use canopy_core::{
    exec::{ExecOptions, ExecResult, exec, first_line},
    secretfile::{SecretFile, parse_secret_file, verify_file},
};
use std::path::{Path, PathBuf};

const NO_PIN: &str = "no mini signing key pinned yet; run canopy secrets pin <key> --remote <url>";

/// The verified metadata a reader exposes to its surrounding service.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CheckoutState {
    pub file: Option<SecretFile>,
    pub head: Option<String>,
    pub refused: Option<String>,
    pub error: Option<String>,
}

/// A local checkout whose branch is advanced only after a pinned-file check.
pub(crate) struct SecretCheckout {
    path: PathBuf,
    state: CheckoutState,
}

impl std::fmt::Debug for SecretCheckout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretCheckout")
            .field("path", &self.path)
            .field("has_file", &self.state.file.is_some())
            .field("seq", &self.state.file.as_ref().map(|file| file.seq))
            .field("head", &self.state.head)
            .field("refused", &self.state.refused)
            .field("error", &self.state.error)
            .finish()
    }
}

impl SecretCheckout {
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            state: CheckoutState::default(),
        }
    }

    pub(crate) fn state(&self) -> &CheckoutState {
        &self.state
    }

    /// Pull the configured remote once.  A missing pin or remote leaves any
    /// previously accepted snapshot in place, just as the Bun reader does.
    pub(crate) async fn pull(&mut self, pin: Option<&str>, remote: Option<&str>) {
        let (Some(pin), Some(remote)) = (pin, remote) else {
            self.state.error = Some(NO_PIN.to_string());
            return;
        };
        self.state.error = None;

        if !exists(&self.path.join(".git")).await {
            let result = exec(
                &[
                    "git".to_string(),
                    "init".to_string(),
                    "-q".to_string(),
                    "-b".to_string(),
                    "main".to_string(),
                    self.path.display().to_string(),
                ],
                &git_options(),
            )
            .await;
            if result.code != 0 {
                self.state.error = Some(format!(
                    "the checkout could not be made: {}",
                    first_line(&result.stderr)
                ));
                return;
            }
            let _ = self.git(&["remote", "add", "origin", remote]).await;
        } else {
            // The configured URL is authoritative for this run.  The Bun
            // implementation deliberately lets fetch report a bad URL.
            let _ = self.git(&["remote", "set-url", "origin", remote]).await;
        }

        if self.state.file.is_none() {
            self.load_head(pin).await;
        }

        let fetched = self.git(&["fetch", "-q", "origin", "main"]).await;
        if fetched.code != 0 {
            self.state.error = Some(format!(
                "Forgejo did not answer: {}",
                first_line(&fetched.stderr)
            ));
            return;
        }

        // Resolve the fetched ref once and use this immutable object name for
        // every check/read/move below.  The short name is presentation only;
        // another process may update origin/main after fetch returns.
        let tip_result = self.git(&["rev-parse", "origin/main^{commit}"]).await;
        let tip_full = tip_result.stdout.trim().to_string();
        if tip_result.code != 0 || tip_full.is_empty() {
            self.state.error = Some(format!(
                "the checkout did not read origin/main: {}",
                first_line(&tip_result.stderr)
            ));
            return;
        }
        let short_result = self.git(&["rev-parse", "--short", &tip_full]).await;
        let tip = short_result.stdout.trim().to_string();
        if short_result.code != 0 || tip.is_empty() {
            self.state.error = Some(format!(
                "the checkout did not read origin/main: {}",
                first_line(&short_result.stderr)
            ));
            return;
        }
        let at_tip = if self.state.head.is_some() {
            let head_result = self.git(&["rev-parse", "HEAD^{commit}"]).await;
            head_result.code == 0 && head_result.stdout.trim() == tip_full
        } else {
            false
        };
        if at_tip {
            return;
        }

        if let Some(head) = self.state.head.clone()
            && self
                .git(&["merge-base", "--is-ancestor", "HEAD", &tip_full])
                .await
                .code
                != 0
        {
            self.state.refused = Some(format!(
                "Forgejo's main ({tip}) does not follow {head}: not a fast-forward, so {head} stays"
            ));
            return;
        }

        let show_ref = format!("{tip_full}:secrets.json");
        let shown = self.git(&["show", &show_ref]).await;
        let parsed = if shown.code == 0 {
            parse_secret_file(&shown.stdout)
        } else {
            Err("origin/main has no secrets.json".to_string())
        };
        let parsed = match parsed {
            Ok(file) if verify_file(&file, pin) => file,
            Ok(_) => {
                self.state.refused = Some(format!(
                    "the newest commit ({tip}) is not signed by the pinned mini key; {} stays",
                    self.state.head.as_deref().unwrap_or("nothing")
                ));
                return;
            }
            Err(error) => {
                self.state.refused = Some(format!(
                    "the newest commit ({tip}) does not parse ({error}); {} stays",
                    self.state.head.as_deref().unwrap_or("nothing")
                ));
                return;
            }
        };

        if let Some(current) = self.state.file.as_ref()
            && parsed.seq <= current.seq
        {
            self.state.refused = Some(format!(
                "the newest commit ({tip}) holds an older file (seq {}, not after {}); {} stays",
                parsed.seq,
                current.seq,
                self.state.head.as_deref().unwrap_or("nothing")
            ));
            return;
        }

        let moved = if self.state.head.is_some() {
            self.git(&["merge", "-q", "--ff-only", &tip_full]).await
        } else {
            self.git(&["checkout", "-q", "-B", "main", &tip_full]).await
        };
        if moved.code != 0 {
            self.state.error = Some(format!(
                "the checkout did not move: {}",
                first_line(&moved.stderr)
            ));
            return;
        }
        self.state.file = Some(parsed);
        self.state.head = Some(tip);
        self.state.refused = None;
    }

    /// Re-read a checked-out HEAD after a server restart.  This never trusts
    /// an unverified file and never replaces a previously accepted snapshot.
    pub(crate) async fn load_head(&mut self, pin: &str) {
        let head_result = self.git(&["rev-parse", "HEAD^{commit}"]).await;
        let head_full = head_result.stdout.trim().to_string();
        if head_result.code != 0 || head_full.is_empty() {
            return;
        }
        let show_ref = format!("{head_full}:secrets.json");
        let shown = self.git(&["show", &show_ref]).await;
        if shown.code != 0 {
            return;
        }
        let parsed = match parse_secret_file(&shown.stdout) {
            Ok(file) if verify_file(&file, pin) => file,
            _ => {
                self.state.error = Some(
                    "the local checkout's secrets.json fails the pinned key; delete the checkout folder and let canopy fetch it again".into(),
                );
                return;
            }
        };
        let head = self.git(&["rev-parse", "--short", &head_full]).await;
        if head.code != 0 || head.stdout.trim().is_empty() {
            return;
        }
        self.state.file = Some(parsed);
        self.state.head = Some(head.stdout.trim().to_string());
    }

    async fn git(&self, args: &[&str]) -> ExecResult {
        let mut command = Vec::with_capacity(args.len() + 3);
        command.push("git".to_string());
        command.push("-C".to_string());
        command.push(self.path.display().to_string());
        command.extend(args.iter().map(|arg| (*arg).to_string()));
        exec(&command, &git_options()).await
    }
}

fn git_options() -> ExecOptions {
    ExecOptions {
        timeout_ms: Some(60_000),
        env: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
        ..ExecOptions::default()
    }
}

async fn exists(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::secretcrypt::{new_identity, new_signing_key, signing_key};
    use canopy_core::secretfile::{empty_file, serialize_file, sign_file};
    use std::process::Command;
    use tempfile::{TempDir, tempdir};

    const BREAKGLASS: &str = "age1xtc4cftnu55fn3enurt9jexnrenmru3w0xl93uz5q20e34mefs6stg2vra";

    struct Fixture {
        dir: TempDir,
        remote: PathBuf,
        source: PathBuf,
        checkout: PathBuf,
        pin: String,
        private: String,
        mini: String,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempdir().unwrap();
            let remote = dir.path().join("remote.git");
            let source = dir.path().join("source");
            let checkout = dir.path().join("checkout");
            run_git(
                dir.path(),
                &[
                    "init",
                    "--bare",
                    "-q",
                    "-b",
                    "main",
                    remote.to_str().unwrap(),
                ],
            );
            run_git(
                dir.path(),
                &["init", "-q", "-b", "main", source.to_str().unwrap()],
            );
            run_git(&source, &["config", "user.name", "fixture"]);
            run_git(&source, &["config", "user.email", "fixture@example.test"]);
            run_git(
                &source,
                &["remote", "add", "origin", remote.to_str().unwrap()],
            );
            let (private, pin) = new_signing_key();
            let (_, mini) = new_identity();
            let fixture = Self {
                dir,
                remote,
                source,
                checkout,
                pin,
                private,
                mini,
            };
            fixture.publish(0, &fixture.private, &fixture.pin);
            fixture
        }

        fn publish(&self, seq: u64, private: &str, _pin: &str) {
            let signer = signing_key(private).unwrap();
            let mut file = empty_file(&[("mini", &self.mini), ("breakglass", BREAKGLASS)]);
            file.seq = seq;
            let signed = sign_file(&file, &signer, "mini");
            std::fs::write(self.source.join("secrets.json"), serialize_file(&signed)).unwrap();
            run_git(&self.source, &["add", "secrets.json"]);
            run_git(&self.source, &["commit", "-q", "-m", &format!("seq {seq}")]);
            run_git(&self.source, &["push", "-q", "origin", "main"]);
        }
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let result = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[tokio::test]
    async fn initializes_and_moves_only_to_a_valid_pinned_head() {
        let fixture = Fixture::new();
        let mut checkout = SecretCheckout::new(&fixture.checkout);
        checkout
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        let state = checkout.state();
        assert_eq!(state.file.as_ref().map(|file| file.seq), Some(0));
        assert!(state.head.as_ref().is_some_and(|head| !head.is_empty()));
        assert_eq!(state.error, None);
        assert_eq!(state.refused, None);
        assert!(fixture.checkout.join(".git").exists());
    }

    #[tokio::test]
    async fn an_untrusted_remote_keeps_the_last_snapshot_and_restart_reloads_it() {
        let fixture = Fixture::new();
        let mut checkout = SecretCheckout::new(&fixture.checkout);
        checkout
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        let old = checkout.state().clone();
        let (foreign_private, foreign_pin) = new_signing_key();
        fixture.publish(1, &foreign_private, &foreign_pin);
        checkout
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        assert_eq!(checkout.state().file, old.file);
        assert_eq!(checkout.state().head, old.head);
        assert!(
            checkout
                .state()
                .refused
                .as_deref()
                .is_some_and(|why| why.contains("not signed by the pinned mini key"))
        );

        let mut restarted = SecretCheckout::new(&fixture.checkout);
        restarted
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        assert_eq!(restarted.state().file, old.file);
        assert_eq!(restarted.state().head, old.head);
        assert!(restarted.state().refused.is_some());
    }

    #[tokio::test]
    async fn a_signed_older_sequence_is_refused_without_moving_head() {
        let fixture = Fixture::new();
        let mut checkout = SecretCheckout::new(&fixture.checkout);
        checkout
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        fixture.publish(1, &fixture.private, &fixture.pin);
        checkout
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        let old = checkout.state().clone();
        fixture.publish(0, &fixture.private, &fixture.pin);
        checkout
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        assert_eq!(checkout.state().file, old.file);
        assert_eq!(checkout.state().head, old.head);
        assert!(
            checkout
                .state()
                .refused
                .as_deref()
                .is_some_and(|why| why.contains("holds an older file"))
        );
    }

    #[tokio::test]
    async fn a_fetch_error_retains_the_prior_verified_snapshot() {
        let fixture = Fixture::new();
        let mut checkout = SecretCheckout::new(&fixture.checkout);
        checkout
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        let old = checkout.state().clone();
        let missing = fixture.dir.path().join("missing.git");
        checkout
            .pull(Some(&fixture.pin), Some(missing.to_str().unwrap()))
            .await;
        assert_eq!(checkout.state().file, old.file);
        assert_eq!(checkout.state().head, old.head);
        assert!(
            checkout
                .state()
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("Forgejo did not answer:"))
        );
    }

    #[tokio::test]
    async fn unpinned_pull_does_not_discard_a_verified_snapshot() {
        let fixture = Fixture::new();
        let mut checkout = SecretCheckout::new(&fixture.checkout);
        checkout
            .pull(Some(&fixture.pin), Some(fixture.remote.to_str().unwrap()))
            .await;
        let old = checkout.state().clone();
        checkout
            .pull(None, Some(fixture.remote.to_str().unwrap()))
            .await;
        assert_eq!(checkout.state().file, old.file);
        assert_eq!(checkout.state().head, old.head);
        assert_eq!(checkout.state().error.as_deref(), Some(NO_PIN));
    }
}
