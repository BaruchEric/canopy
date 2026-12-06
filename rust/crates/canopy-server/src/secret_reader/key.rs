//! The local reader's machine key (`src/core/secretlocal.ts`).
//!
//! `KeyManager` owns the age identity after an unlock.  Callers get only the
//! public recipient and a crate-private borrow for sink decryption; neither a
//! passphrase nor the identity is part of a reply or diagnostic.  The keeper
//! is tried once at startup, wrong interactive passphrases back off by two
//! seconds per failure, and key files are replaced through a private temporary
//! file and an atomic rename.

use canopy_core::{
    passkeeper::KeychainKeeper,
    secretcrypt::{identity_recipient, new_identity, unwrap_identity, wrap_identity},
    secretwire::PASSPHRASE,
};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

const BACKOFF_MS: u64 = 2_000;

/// An injectable timer seam keeps the retry behavior deterministic in tests.
pub(crate) type Sleep = Arc<dyn Fn(u64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

fn real_sleep(ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(tokio::time::sleep(Duration::from_millis(ms)))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyState {
    pub has_key: bool,
    pub open: bool,
    pub kept: bool,
    pub recipient: Option<String>,
}

impl KeyState {
    pub(crate) fn lock(&self) -> &'static str {
        if self.open {
            "open"
        } else if self.has_key {
            "locked"
        } else {
            "none"
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartupState {
    pub state: KeyState,
    /// A keeper that cannot answer leaves the key locked.  The caller may log
    /// this safe reason, but it must never log a passphrase.
    pub keeper_error: Option<String>,
    /// A kept passphrase was present but did not open this key.
    pub kept_failed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UnlockResult {
    pub ok: bool,
    pub kept: Option<bool>,
    pub why: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CreateResult {
    pub recipient: String,
    /// Creating a replacement still succeeds when removing the old kept item
    /// fails, matching Bun's best-effort cleanup.  The caller can log this.
    pub old_keeper_error: Option<String>,
}

/// The private machine key state for one reader.
pub(crate) struct KeyManager {
    identity_path: String,
    keeper: Option<KeychainKeeper>,
    scrypt_log_n: u8,
    identity: Option<String>,
    state: KeyState,
    failures: u32,
    sleep: Sleep,
}

impl KeyManager {
    pub(crate) fn new(
        identity_path: impl Into<String>,
        keeper: Option<KeychainKeeper>,
        scrypt_log_n: u8,
    ) -> Self {
        Self::with_sleep(identity_path, keeper, scrypt_log_n, Arc::new(real_sleep))
    }

    pub(crate) fn with_sleep(
        identity_path: impl Into<String>,
        keeper: Option<KeychainKeeper>,
        scrypt_log_n: u8,
        sleep: Sleep,
    ) -> Self {
        Self {
            identity_path: identity_path.into(),
            keeper,
            scrypt_log_n,
            identity: None,
            state: KeyState::default(),
            failures: 0,
            sleep,
        }
    }

    pub(crate) fn state(&self) -> KeyState {
        self.state.clone()
    }

    pub(crate) fn lock_state(&self) -> &'static str {
        self.state.lock()
    }

    pub(crate) fn recipient(&self) -> Option<&str> {
        self.state.recipient.as_deref()
    }

    /// The identity is only available to the server's sink pass.  It is not a
    /// public response field and never enters `KeyState` or a log.
    pub(crate) fn identity_for_sinks(&self) -> Option<&str> {
        self.identity.as_deref()
    }

    /// Check the key file and try one passphrase from the keeper.  A kept but
    /// stale passphrase remains marked as kept so the caller can offer
    /// `forget`, while the failure counter is reset before a person types.
    pub(crate) async fn startup(&mut self) -> StartupState {
        self.state.has_key = tokio::fs::metadata(&self.identity_path).await.is_ok();
        self.identity = None;
        self.state.open = false;
        self.state.recipient = None;
        self.state.kept = false;
        self.failures = 0;

        let mut out = StartupState {
            state: self.state.clone(),
            ..StartupState::default()
        };
        if !self.state.has_key {
            return out;
        }
        let Some(keeper) = self.keeper.clone() else {
            out.state = self.state.clone();
            return out;
        };
        match keeper.read().await {
            Err(error) => out.keeper_error = Some(error),
            Ok(None) => {}
            Ok(Some(passphrase)) => {
                self.state.kept = true;
                if !self.open_with(&passphrase).await {
                    out.kept_failed = true;
                    self.failures = 0;
                }
            }
        }
        out.state = self.state.clone();
        out
    }

    /// Open the local identity.  A failed attempt is deliberately worded
    /// without the passphrase or any age identity material.
    pub(crate) async fn unlock(&mut self, passphrase: &str, keep: bool) -> UnlockResult {
        if self.failures > 0 {
            let delay = u64::from(self.failures).saturating_mul(BACKOFF_MS);
            (self.sleep)(delay).await;
        }
        let armored = match tokio::fs::read_to_string(&self.identity_path).await {
            Ok(armored) => armored,
            Err(_) => {
                return UnlockResult {
                    error: Some("no key for this machine yet; create one first".into()),
                    ..UnlockResult::default()
                };
            }
        };
        let passphrase_for_open = passphrase.to_owned();
        let identity = match tokio::task::spawn_blocking(move || {
            unwrap_identity(&armored, &passphrase_for_open)
        })
        .await
        {
            Ok(Ok(identity)) => identity,
            _ => {
                self.failures = self.failures.saturating_add(1);
                return UnlockResult {
                    error: Some("wrong passphrase".into()),
                    ..UnlockResult::default()
                };
            }
        };
        let Ok(recipient) = identity_recipient(&identity) else {
            self.failures = self.failures.saturating_add(1);
            return UnlockResult {
                error: Some("wrong passphrase".into()),
                ..UnlockResult::default()
            };
        };
        self.identity = Some(identity);
        self.state.has_key = true;
        self.state.open = true;
        self.state.recipient = Some(recipient);
        self.failures = 0;

        if !keep {
            return UnlockResult {
                ok: true,
                ..UnlockResult::default()
            };
        }
        let Some(keeper) = self.keeper.clone() else {
            return UnlockResult {
                ok: true,
                kept: Some(false),
                why: Some("this machine has no keychain canopy can keep a passphrase in".into()),
                ..UnlockResult::default()
            };
        };
        match keeper.write(passphrase).await {
            Ok(()) => {
                self.state.kept = true;
                UnlockResult {
                    ok: true,
                    kept: Some(true),
                    ..UnlockResult::default()
                }
            }
            Err(why) => UnlockResult {
                ok: true,
                kept: Some(false),
                why: Some(why),
                ..UnlockResult::default()
            },
        }
    }

    /// Remove the kept passphrase.  The open identity stays open.
    pub(crate) async fn forget(&mut self) -> Result<(), String> {
        if let Some(keeper) = &self.keeper {
            keeper.drop_item().await?;
        }
        self.state.kept = false;
        Ok(())
    }

    /// Drop the in-memory identity.  A kept passphrase remains marked as
    /// kept, because the next startup may open it again.
    pub(crate) fn lock(&mut self) {
        self.identity = None;
        self.state.open = false;
        self.state.recipient = None;
    }

    /// Make a fresh wrapped key, or replace an existing one when explicitly
    /// requested.  The old keeper item is removed best-effort after the new
    /// file has been atomically installed.
    pub(crate) async fn create_or_replace(
        &mut self,
        passphrase: &str,
        replace: bool,
    ) -> Result<CreateResult, String> {
        if passphrase.encode_utf16().count() < PASSPHRASE {
            return Err(format!(
                "use a passphrase of at least {PASSPHRASE} characters"
            ));
        }
        if self.state.has_key && !replace {
            return Err(
                "this machine has a key; replace it only when its passphrase is lost".into(),
            );
        }
        let (identity, recipient) = new_identity();
        let identity_for_wrap = identity.clone();
        let passphrase_for_wrap = passphrase.to_owned();
        let log_n = self.scrypt_log_n;
        let wrapped = tokio::task::spawn_blocking(move || {
            wrap_identity(&identity_for_wrap, &passphrase_for_wrap, log_n)
        })
        .await
        .map_err(|error| error.to_string())??;
        match atomic_write(&self.identity_path, wrapped, !replace).await {
            Ok(()) => {}
            Err(error) if !replace && error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(
                    "this machine has a key; replace it only when its passphrase is lost".into(),
                );
            }
            Err(error) => return Err(error.to_string()),
        }

        self.state.has_key = true;
        self.state.open = true;
        self.state.recipient = Some(recipient.clone());
        self.identity = Some(identity);
        self.failures = 0;
        let old_keeper_error = self.forget().await.err();
        Ok(CreateResult {
            recipient,
            old_keeper_error,
        })
    }
}

impl KeyManager {
    async fn open_with(&mut self, passphrase: &str) -> bool {
        let Ok(armored) = tokio::fs::read_to_string(&self.identity_path).await else {
            return false;
        };
        let passphrase = passphrase.to_owned();
        let identity =
            match tokio::task::spawn_blocking(move || unwrap_identity(&armored, &passphrase)).await
            {
                Ok(Ok(identity)) => identity,
                _ => return false,
            };
        let Ok(recipient) = identity_recipient(&identity) else {
            return false;
        };
        self.identity = Some(identity);
        self.state.open = true;
        self.state.recipient = Some(recipient);
        true
    }
}

async fn atomic_write(path: &str, contents: String, exclusive: bool) -> Result<(), std::io::Error> {
    let tmp = format!(
        "{path}.tmp-{}-{:016x}",
        std::process::id(),
        rand::random::<u64>()
    );
    let mut created = false;
    let result = async {
        use tokio::io::AsyncWriteExt as _;
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).await?;
        created = true;
        file.write_all(contents.as_bytes()).await?;
        file.sync_all().await?;
        drop(file);
        if exclusive {
            tokio::fs::hard_link(&tmp, path).await?;
            tokio::fs::remove_file(&tmp).await
        } else {
            tokio::fs::rename(&tmp, path).await
        }
    }
    .await;
    if result.is_err() && created {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::{
        exec::ExecResult,
        passkeeper::{KeeperRun, keychain_keeper},
        secretcrypt::unwrap_identity,
    };
    use std::sync::Mutex;
    use tempfile::tempdir;

    const PASS: &str = "correct horse battery";
    const OTHER_PASS: &str = "a brand new passphrase";
    const STORED_PASS: &str = "canopy1:Y29ycmVjdCBob3JzZSBiYXR0ZXJ5";
    const STORED_WRONG: &str = "canopy1:dGhlIHBhc3NwaHJhc2Ugb2YgYSBrZXkgbG9uZyBnb25l";

    fn sleeper() -> (Sleep, Arc<Mutex<Vec<u64>>>) {
        let waits = Arc::new(Mutex::new(Vec::new()));
        let seen = waits.clone();
        let sleep: Sleep = Arc::new(move |ms| {
            seen.lock().unwrap().push(ms);
            Box::pin(async {})
        });
        (sleep, waits)
    }

    #[derive(Clone, Copy, Default)]
    struct KeeperFailures {
        read: bool,
        write: bool,
        drop: bool,
    }

    fn keeper(held: Arc<Mutex<Option<&'static str>>>, failures: KeeperFailures) -> KeychainKeeper {
        let run: KeeperRun = Arc::new(move |argv, _input| {
            let held = held.clone();
            Box::pin(async move {
                let command = argv.get(1).map(String::as_str).unwrap_or_default();
                if command == "find-generic-password" {
                    if failures.read {
                        return ExecResult {
                            code: 1,
                            stdout: String::new(),
                            stderr: "the login keychain is locked\n".into(),
                        };
                    }
                    return match *held.lock().unwrap() {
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
                    };
                }
                if command == "delete-generic-password" {
                    if failures.drop {
                        return ExecResult {
                            code: 1,
                            stdout: String::new(),
                            stderr: "the keychain did not answer\n".into(),
                        };
                    }
                    *held.lock().unwrap() = None;
                    return ExecResult {
                        code: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    };
                }
                if command == "-i" {
                    if failures.write {
                        return ExecResult {
                            code: 1,
                            stdout: String::new(),
                            stderr: "the keychain did not answer\n".into(),
                        };
                    }
                    *held.lock().unwrap() = Some(STORED_PASS);
                }
                ExecResult {
                    code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                }
            })
        });
        keychain_keeper("mac", Some(run)).unwrap()
    }

    #[tokio::test]
    async fn no_key_has_no_lock_and_never_reads_the_keeper() {
        let dir = tempdir().unwrap();
        let held = Arc::new(Mutex::new(Some(STORED_PASS)));
        let (sleep, _) = sleeper();
        let mut manager = KeyManager::with_sleep(
            dir.path().join("secrets-key.age").display().to_string(),
            Some(keeper(held, KeeperFailures::default())),
            4,
            sleep,
        );
        let startup = manager.startup().await;
        assert_eq!(startup.state, KeyState::default());
        assert!(!startup.kept_failed);
    }

    #[tokio::test]
    async fn create_lock_and_wrong_passphrases_back_off_before_unlocking() {
        let dir = tempdir().unwrap();
        let (sleep, waits) = sleeper();
        let path = dir.path().join("secrets-key.age");
        let mut manager = KeyManager::with_sleep(path.display().to_string(), None, 4, sleep);
        assert_eq!(manager.startup().await.state.lock(), "none");
        assert_eq!(
            manager.create_or_replace("short", false).await.unwrap_err(),
            "use a passphrase of at least 8 characters"
        );
        assert_eq!(
            manager
                .create_or_replace("seven77", false)
                .await
                .unwrap_err(),
            "use a passphrase of at least 8 characters"
        );
        let made = manager.create_or_replace(PASS, false).await.unwrap();
        assert_eq!(manager.recipient(), Some(made.recipient.as_str()));
        assert_eq!(manager.lock_state(), "open");
        assert_eq!(
            manager.create_or_replace(PASS, false).await.unwrap_err(),
            "this machine has a key; replace it only when its passphrase is lost"
        );
        manager.lock();
        assert_eq!(manager.lock_state(), "locked");
        assert!(manager.recipient().is_none());
        assert!(!manager.unlock("wrong one", false).await.ok);
        assert!(!manager.unlock("wrong two", false).await.ok);
        assert!(manager.unlock(PASS, false).await.ok);
        assert_eq!(*waits.lock().unwrap(), [2_000, 4_000]);
        let wrapped = tokio::fs::read_to_string(&path).await.unwrap();
        assert!(wrapped.contains("BEGIN AGE ENCRYPTED FILE"));
        assert!(!wrapped.contains("AGE-SECRET-KEY-"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                tokio::fs::metadata(&path)
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[tokio::test]
    async fn two_unstarted_readers_cannot_overwrite_a_new_key() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("secrets-key.age");
        let mut first = KeyManager::new(path.display().to_string(), None, 4);
        let mut second = KeyManager::new(path.display().to_string(), None, 4);
        assert!(!first.startup().await.state.has_key);
        assert!(!second.startup().await.state.has_key);

        let (left, right) = tokio::join!(
            first.create_or_replace("first passphrase", false),
            second.create_or_replace("second passphrase", false),
        );
        let (winner, loser) = match (left, right) {
            (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
            (left, right) => panic!("expected one exclusive create to win: {left:?}, {right:?}"),
        };
        assert_eq!(
            loser,
            "this machine has a key; replace it only when its passphrase is lost"
        );
        let wrapped = tokio::fs::read_to_string(path).await.unwrap();
        assert!(
            unwrap_identity(&wrapped, "first passphrase").is_ok()
                || unwrap_identity(&wrapped, "second passphrase").is_ok()
        );
        assert!(!winner.recipient.is_empty());
    }

    #[tokio::test]
    async fn kept_passphrase_reopens_on_start_and_forget_leaves_open_key_locked_next_time() {
        let dir = tempdir().unwrap();
        let held = Arc::new(Mutex::new(None));
        let path = dir.path().join("secrets-key.age");
        let (sleep, _) = sleeper();
        let mut first = KeyManager::with_sleep(
            path.display().to_string(),
            Some(keeper(held.clone(), KeeperFailures::default())),
            4,
            sleep.clone(),
        );
        let made = first.create_or_replace(PASS, false).await.unwrap();
        first.lock();
        assert_eq!(first.unlock(PASS, true).await.kept, Some(true));
        assert_eq!(*held.lock().unwrap(), Some(STORED_PASS));

        let mut next = KeyManager::with_sleep(
            path.display().to_string(),
            Some(keeper(held.clone(), KeeperFailures::default())),
            4,
            sleep,
        );
        let startup = next.startup().await;
        assert_eq!(startup.state.recipient, Some(made.recipient));
        assert!(startup.state.open && startup.state.kept);
        next.forget().await.unwrap();
        assert!(!next.state().kept && next.state().open);
        assert!(held.lock().unwrap().is_none());

        let mut locked = KeyManager::new(path.display().to_string(), None, 4);
        assert_eq!(locked.startup().await.state.lock(), "locked");
    }

    #[tokio::test]
    async fn stale_kept_passphrase_resets_backoff_and_replace_removes_old_keeper_item() {
        let dir = tempdir().unwrap();
        let held = Arc::new(Mutex::new(None));
        let path = dir.path().join("secrets-key.age");
        let mut first = KeyManager::new(path.display().to_string(), None, 4);
        let old = first.create_or_replace(PASS, false).await.unwrap();
        *held.lock().unwrap() = Some(STORED_WRONG);

        let (sleep, waits) = sleeper();
        let mut next = KeyManager::with_sleep(
            path.display().to_string(),
            Some(keeper(held.clone(), KeeperFailures::default())),
            4,
            sleep,
        );
        let startup = next.startup().await;
        assert!(startup.state.kept && startup.kept_failed);
        assert!(next.unlock(PASS, false).await.ok);
        assert!(waits.lock().unwrap().is_empty());
        let replacement = next.create_or_replace(OTHER_PASS, true).await.unwrap();
        assert_ne!(replacement.recipient, old.recipient);
        assert!(held.lock().unwrap().is_none());
        let wrapped = tokio::fs::read_to_string(path).await.unwrap();
        assert!(unwrap_identity(&wrapped, OTHER_PASS).is_ok());
        assert!(unwrap_identity(&wrapped, PASS).is_err());
    }

    #[tokio::test]
    async fn keep_without_a_keeper_or_with_a_broken_keeper_still_opens() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("secrets-key.age");
        let mut bare = KeyManager::new(path.display().to_string(), None, 4);
        bare.create_or_replace(PASS, false).await.unwrap();
        bare.lock();
        let result = bare.unlock(PASS, true).await;
        assert_eq!(result.kept, Some(false));
        assert_eq!(
            result.why.as_deref(),
            Some("this machine has no keychain canopy can keep a passphrase in")
        );

        let held = Arc::new(Mutex::new(None));
        let (sleep, _) = sleeper();
        let mut broken = KeyManager::with_sleep(
            path.display().to_string(),
            Some(keeper(
                held,
                KeeperFailures {
                    write: true,
                    ..KeeperFailures::default()
                },
            )),
            4,
            sleep,
        );
        broken.startup().await;
        broken.lock();
        let result = broken.unlock(PASS, true).await;
        assert_eq!(result.kept, Some(false));
        assert_eq!(result.why.as_deref(), Some("the keychain did not answer"));
    }

    #[tokio::test]
    async fn a_keeper_that_does_not_answer_at_start_leaves_the_key_locked() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("secrets-key.age");
        let mut made = KeyManager::new(path.display().to_string(), None, 4);
        made.create_or_replace(PASS, false).await.unwrap();
        let (sleep, _) = sleeper();
        let held = Arc::new(Mutex::new(Some(STORED_PASS)));
        let mut manager = KeyManager::with_sleep(
            path.display().to_string(),
            Some(keeper(
                held,
                KeeperFailures {
                    read: true,
                    ..KeeperFailures::default()
                },
            )),
            4,
            sleep,
        );
        let startup = manager.startup().await;
        assert_eq!(startup.state.lock(), "locked");
        assert_eq!(
            startup.keeper_error.as_deref(),
            Some("the login keychain is locked")
        );
        assert!(!startup.state.open);
    }
}
