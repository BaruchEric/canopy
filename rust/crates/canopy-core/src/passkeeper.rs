//! Where a reader's key passphrase can wait between canopy starts
//! (`src/core/passkeeper.ts`): the macOS login Keychain, through
//! /usr/bin/security.
//!
//! This is a trade the machine's owner makes with `canopy secrets unlock
//! --keep`, never a default. The passphrase exists so that an agent running
//! as the same user cannot open the machine's key from the key file alone.
//! An item `security` writes is one `security` reads back without a prompt,
//! for any process of that user, so a kept passphrase gives that up in return
//! for a key that opens itself when canopy starts.
//!
//! The passphrase goes to `security -i` on stdin, never on a command line,
//! where `ps` would show it. It is stored as base64 behind a tag: `security`
//! prints a value that is not plain ASCII as hex, and the tag tells canopy's
//! item from one typed into Keychain Access by hand.

use crate::exec::{ExecOptions, ExecResult, exec};
use crate::pathx::js_trim;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use sha2::{Digest, Sha256};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// What runs `security` for a keeper: the argv and what goes to its stdin
/// (`KeeperRun`). A test passes a stand-in.
pub type KeeperRun = Arc<
    dyn Fn(Vec<String>, Option<String>) -> Pin<Box<dyn Future<Output = ExecResult> + Send>>
        + Send
        + Sync,
>;

pub const KEYCHAIN_SERVICE: &str = "ca.beric.canopy.secrets-key";
const SECURITY: &str = "/usr/bin/security";
const TAG: &str = "canopy1:";
/// `security`'s exit code for an item that is not there
const NOT_FOUND: i32 = 44;

/// An account goes on a command line and into a line `security -i` splits
/// on spaces: one to 64 of letters, digits, dot, underscore and hyphen.
fn plain_account(account: &str) -> bool {
    (1..=64).contains(&account.len())
        && account
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn spawn_run() -> KeeperRun {
    Arc::new(|argv, input| {
        Box::pin(async move {
            let opts = ExecOptions {
                timeout_ms: Some(15_000),
                input,
                ..ExecOptions::default()
            };
            exec(&argv, &opts).await
        })
    })
}

fn encode(passphrase: &str) -> String {
    format!("{TAG}{}", URL_SAFE_NO_PAD.encode(passphrase.as_bytes()))
}

/// What a stored value holds, or None for one canopy did not write. Node
/// reads base64url leniently and its text with replacement characters, and
/// so does this.
fn decode(stored: &str) -> Option<String> {
    let body = stored.strip_prefix(TAG)?;
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
    if body.is_empty() || !body.bytes().all(plain) {
        return None;
    }
    // one digit past a whole group carries no byte: Node drops it
    let whole = if body.len() % 4 == 1 {
        &body[..body.len() - 1]
    } else {
        body
    };
    let lenient = GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let bytes = lenient.decode(whole).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// `security`'s own words for a failure, without anything canopy handed it
fn reason(r: &ExecResult, hide: Option<&str>) -> String {
    let line = r
        .stderr
        .split('\n')
        .map(js_trim)
        .find(|l| !l.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("security ended with code {}", r.code));
    match hide {
        None => line,
        Some(hide) => line.split(hide).collect::<Vec<_>>().join("…"),
    }
}

/// The login Keychain's item for one machine's key (`PassKeeper`).
#[derive(Clone)]
pub struct KeychainKeeper {
    account: String,
    run: KeeperRun,
}

impl KeychainKeeper {
    fn item(&self) -> [String; 4] {
        [
            "-s".to_string(),
            KEYCHAIN_SERVICE.to_string(),
            "-a".to_string(),
            self.account.clone(),
        ]
    }

    /// The kept passphrase, or None when none is kept; an error when the
    /// keychain does not answer.
    pub async fn read(&self) -> Result<Option<String>, String> {
        let mut argv = vec![SECURITY.to_string(), "find-generic-password".to_string()];
        argv.extend(self.item());
        argv.push("-w".to_string());
        let r = (self.run)(argv, None).await;
        if r.code == NOT_FOUND {
            return Ok(None);
        }
        if r.code != 0 {
            return Err(reason(&r, None));
        }
        let out = r
            .stdout
            .strip_suffix('\n')
            .map(|s| s.strip_suffix('\r').unwrap_or(s))
            .unwrap_or(&r.stdout);
        Ok(decode(out))
    }

    /// Keeps a passphrase. An error carries the reason, and never the
    /// passphrase.
    pub async fn write(&self, passphrase: &str) -> Result<(), String> {
        let stored = encode(passphrase);
        let line = format!(
            "add-generic-password -U {} -w {stored}\n",
            self.item().join(" ")
        );
        let argv = vec![SECURITY.to_string(), "-i".to_string()];
        let r = (self.run)(argv, Some(line)).await;
        if r.code != 0 {
            return Err(reason(&r, Some(&stored)));
        }
        // `security -i` goes on after a line it could not run, so only a
        // read says the item is there
        if self.read().await?.as_deref() != Some(passphrase) {
            return Err("the keychain took the passphrase but it did not read back".into());
        }
        Ok(())
    }

    /// Takes it out; none kept is no failure.
    pub async fn drop_item(&self) -> Result<(), String> {
        let mut argv = vec![SECURITY.to_string(), "delete-generic-password".to_string()];
        argv.extend(self.item());
        let r = (self.run)(argv, None).await;
        if r.code != 0 && r.code != NOT_FOUND {
            return Err(reason(&r, None));
        }
        Ok(())
    }
}

/// `keychainKeeper`: the keeper of one account's item, run through `run` or
/// the real `security`. An account that is no plain word is refused.
pub fn keychain_keeper(account: &str, run: Option<KeeperRun>) -> Result<KeychainKeeper, String> {
    if !plain_account(account) {
        let quoted = serde_json::to_string(account).unwrap_or_else(|_| format!("{account:?}"));
        return Err(format!("{quoted} cannot name a keychain item"));
    }
    Ok(KeychainKeeper {
        account: account.to_string(),
        run: run.unwrap_or_else(spawn_run),
    })
}

/// The item's account: the machine's name and a mark of its key file's
/// path. A second canopy on the machine with its own config folder (a
/// scratch server, a test) has its own key file, and so its own item: it can
/// neither try this one's passphrase nor take it out when it makes a key.
pub fn keeper_account(machine: &str, identity_path: &str) -> String {
    let digest = Sha256::digest(identity_path.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{machine}.{}", &hex[..8])
}

/// Node's `process.platform` for the machine this runs on.
fn this_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    }
}

/// The keeper for one machine's key file, or None where there is no login
/// Keychain (`localKeeper`). `platform` is this machine's when left out.
pub fn local_keeper(
    machine: &str,
    identity_path: &str,
    platform: Option<&str>,
) -> Option<KeychainKeeper> {
    let account = keeper_account(machine, identity_path);
    if platform.unwrap_or(this_platform()) != "darwin" {
        return None;
    }
    keychain_keeper(&account, None).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    const NONE: &str = "security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.";

    type Calls = Arc<Mutex<Vec<(Vec<String>, Option<String>)>>>;

    /// /usr/bin/security as far as the keeper uses it: one item for a
    /// service and an account
    struct FakeSecurity {
        run: KeeperRun,
        items: Arc<Mutex<HashMap<String, String>>>,
        calls: Calls,
        down: Arc<AtomicBool>,
    }

    fn answer(code: i32, stdout: &str, stderr: &str) -> ExecResult {
        ExecResult {
            code,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
        }
    }

    fn after(words: &[String], flag: &str) -> String {
        words
            .iter()
            .position(|w| w == flag)
            .and_then(|i| words.get(i + 1))
            .cloned()
            .unwrap_or_default()
    }

    fn fake_security(deaf: bool) -> FakeSecurity {
        let items: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let calls: Calls = Arc::default();
        let down = Arc::new(AtomicBool::new(false));
        let (held, seen, off) = (items.clone(), calls.clone(), down.clone());
        let run: KeeperRun = Arc::new(move |argv, input| {
            let (held, seen, off) = (held.clone(), seen.clone(), off.clone());
            Box::pin(async move {
                seen.lock().unwrap().push((argv.clone(), input.clone()));
                if off.load(Ordering::SeqCst) {
                    return answer(1, "", "security: the keychain did not answer\n");
                }
                let mut items = held.lock().unwrap();
                if argv[1] == "-i" {
                    let words: Vec<String> = input
                        .unwrap_or_default()
                        .split_whitespace()
                        .map(String::from)
                        .collect();
                    let add = words.first().map(String::as_str) == Some("add-generic-password");
                    if !add || !words.iter().any(|w| w == "-U") {
                        return answer(2, "", "usage");
                    }
                    if !deaf {
                        let key = format!("{}/{}", after(&words, "-s"), after(&words, "-a"));
                        items.insert(key, after(&words, "-w"));
                    }
                    return answer(0, "", "");
                }
                let key = format!("{}/{}", after(&argv, "-s"), after(&argv, "-a"));
                match argv[1].as_str() {
                    "find-generic-password" => match items.get(&key) {
                        Some(v) => answer(0, &format!("{v}\n"), ""),
                        None => answer(44, "", NONE),
                    },
                    "delete-generic-password" => match items.remove(&key) {
                        Some(_) => answer(0, "", ""),
                        None => answer(44, "", NONE),
                    },
                    _ => answer(2, "", "usage"),
                }
            })
        });
        FakeSecurity {
            run,
            items,
            calls,
            down,
        }
    }

    fn keeper(account: &str, s: &FakeSecurity) -> KeychainKeeper {
        keychain_keeper(account, Some(s.run.clone())).unwrap()
    }

    fn mac_item() -> String {
        format!("{KEYCHAIN_SERVICE}/mac")
    }

    #[tokio::test]
    async fn it_is_kept_read_back_and_taken_out_and_taking_out_nothing_is_no_failure() {
        let s = fake_security(false);
        let k = keeper("mac", &s);
        assert_eq!(k.read().await, Ok(None));
        k.write("correct horse battery").await.unwrap();
        let keys: Vec<String> = s.items.lock().unwrap().keys().cloned().collect();
        assert_eq!(keys, [mac_item()]);
        assert_eq!(k.read().await, Ok(Some("correct horse battery".into())));
        k.write("another one entirely").await.unwrap();
        assert_eq!(k.read().await, Ok(Some("another one entirely".into())));
        k.drop_item().await.unwrap();
        assert_eq!(k.read().await, Ok(None));
        k.drop_item().await.unwrap();
    }

    #[tokio::test]
    async fn each_machine_has_its_own_item() {
        let s = fake_security(false);
        keeper("mac", &s)
            .write("the mac's passphrase")
            .await
            .unwrap();
        assert_eq!(keeper("gpd", &s).read().await, Ok(None));
    }

    #[tokio::test]
    async fn the_passphrase_never_rides_a_command_line_and_what_is_stored_is_plain_ascii_whatever_was_typed()
     {
        let s = fake_security(false);
        let k = keeper("mac", &s);
        let pass = " With Spaces & 'quotes' \"too\" \\ pässwörd-日本語 ";
        k.write(pass).await.unwrap();
        assert_eq!(k.read().await, Ok(Some(pass.to_string())));
        let stored = s.items.lock().unwrap().get(&mac_item()).cloned().unwrap();
        let body = stored.strip_prefix("canopy1:").expect("the tag");
        assert!(!body.is_empty());
        assert!(
            body.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
            "{stored}"
        );
        for (argv, input) in s.calls.lock().unwrap().iter() {
            let line = argv.join(" ");
            assert!(!line.contains("pässwörd"));
            assert!(!line.contains("canopy1:"));
            assert!(!input.clone().unwrap_or_default().contains("pässwörd"));
        }
    }

    #[tokio::test]
    async fn an_item_canopy_did_not_write_reads_as_none() {
        let s = fake_security(false);
        let set = |v: &str| s.items.lock().unwrap().insert(mac_item(), v.to_string());
        set("typed into Keychain Access by hand");
        assert_eq!(keeper("mac", &s).read().await, Ok(None));
        set("canopy1:not*base64");
        assert_eq!(keeper("mac", &s).read().await, Ok(None));
    }

    #[tokio::test]
    async fn a_keychain_that_does_not_answer_fails_with_its_reason_and_never_with_the_passphrase() {
        let s = fake_security(false);
        let k = keeper("mac", &s);
        s.down.store(true, Ordering::SeqCst);
        let err = k.read().await.unwrap_err();
        assert!(err.contains("the keychain did not answer"), "{err}");
        let err = k.write("correct horse battery").await.unwrap_err();
        assert!(err.contains("the keychain did not answer"), "{err}");
        assert!(!err.contains("correct horse"));
        assert!(!err.contains("canopy1:"));
        let err = k.drop_item().await.unwrap_err();
        assert!(err.contains("the keychain did not answer"), "{err}");
    }

    #[tokio::test]
    async fn a_write_that_does_not_read_back_is_a_failure() {
        let s = fake_security(true);
        let err = keeper("mac", &s)
            .write("correct horse battery")
            .await
            .unwrap_err();
        assert!(err.contains("did not read back"), "{err}");
    }

    #[test]
    fn the_account_is_a_plain_word_and_nothing_else() {
        let refused = |account: &str| {
            keychain_keeper(account, Some(fake_security(false).run))
                .err()
                .unwrap_or_default()
        };
        assert_eq!(
            refused("mac; rm -rf"),
            r#""mac; rm -rf" cannot name a keychain item"#
        );
        assert_eq!(refused(""), r#""" cannot name a keychain item"#);
    }

    #[test]
    fn an_item_belongs_to_one_key_file_a_second_canopy_on_the_machine_with_its_own_config_folder_has_another()
     {
        let real = keeper_account("mac", "/Users/e/.config/canopy/secrets-key.age");
        let scratch = keeper_account("mac", "/tmp/scratch/config/secrets-key.age");
        let mark = real.strip_prefix("mac.").expect("the machine's name");
        assert_eq!(mark.len(), 8);
        assert!(mark.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(scratch, real);
        assert_eq!(
            keeper_account("mac", "/Users/e/.config/canopy/secrets-key.age"),
            real
        );
    }

    #[test]
    fn only_a_mac_has_a_keychain_to_keep_one_in_and_only_for_a_machine_with_a_plain_name() {
        let mac = "/Users/e/.config/canopy/secrets-key.age";
        assert!(local_keeper("mac", mac, Some("darwin")).is_some());
        let linux = "/home/e/.config/canopy/secrets-key.age";
        assert!(local_keeper("mac", linux, Some("linux")).is_none());
        assert!(local_keeper("my mac", mac, Some("darwin")).is_none());
    }
}
