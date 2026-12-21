//! The page's sign-in tokens, kept in the OS keychain with one entry per page origin. A phone's
//! shell keeps none: there a page keeps its own, in the web view's storage, which is private
//! to the app.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use url::Url;

use crate::addr::origin_of;
use crate::lock;

/// Every token key starts with this, followed by a backend origin.
pub const TOKEN_PREFIX: &str = "canopy.token.";

/// The keychain service that holds the tokens.
#[cfg(desktop)]
const SERVICE: &str = "ca.beric.canopy";
const KEY_MAX: usize = 300;
const VALUE_MAX: usize = 512;

/// Why the vault refused a change or could not answer. The words never hold a key's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultError {
    BadKey,
    BadValue,
    Unavailable,
}

impl VaultError {
    /// The words a page sees.
    pub fn words(self) -> &'static str {
        match self {
            VaultError::BadKey => "That is not a canopy token key.",
            VaultError::BadValue => "That token is not valid.",
            VaultError::Unavailable => "canopy could not reach its token store.",
        }
    }
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.words())
    }
}

impl std::error::Error for VaultError {}

/// A store that keeps each page origin's tokens apart.
pub trait Vault: Send + Sync {
    /// All tokens of one page origin. An origin with none has an empty map.
    fn read(&self, page: &str) -> Result<BTreeMap<String, String>, VaultError>;
    /// Replaces all tokens of one page origin. An empty map deletes its entry.
    fn write(&self, page: &str, all: &BTreeMap<String, String>) -> Result<(), VaultError>;
    /// What `hello` tells a page about a store that answered: `ok` when the store keeps the
    /// page's tokens, `page` when the page keeps its own.
    fn word(&self) -> &'static str {
        "ok"
    }
}

/// The OS keychain: one entry per page origin, holding a JSON object of key to token.
#[cfg(desktop)]
pub struct Keychain;

#[cfg(desktop)]
impl Keychain {
    fn entry(page: &str) -> Result<keyring::Entry, VaultError> {
        keyring::Entry::new(SERVICE, page).map_err(|_| VaultError::Unavailable)
    }
}

#[cfg(desktop)]
impl Vault for Keychain {
    fn read(&self, page: &str) -> Result<BTreeMap<String, String>, VaultError> {
        match Self::entry(page)?.get_password() {
            // An entry that is not a JSON object reads as empty, so the next write replaces it.
            Ok(json) => Ok(serde_json::from_str(&json).unwrap_or_default()),
            Err(keyring::Error::NoEntry) => Ok(BTreeMap::new()),
            Err(_) => Err(VaultError::Unavailable),
        }
    }

    fn write(&self, page: &str, all: &BTreeMap<String, String>) -> Result<(), VaultError> {
        let entry = Self::entry(page)?;
        if all.is_empty() {
            return match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(_) => Err(VaultError::Unavailable),
            };
        }
        let json = serde_json::to_string(all).map_err(|_| VaultError::Unavailable)?;
        entry
            .set_password(&json)
            .map_err(|_| VaultError::Unavailable)
    }
}

/// A vault that lives in memory and is gone when the app quits.
#[derive(Default)]
pub struct MemVault {
    pages: Mutex<BTreeMap<String, BTreeMap<String, String>>>,
}

impl Vault for MemVault {
    fn read(&self, page: &str) -> Result<BTreeMap<String, String>, VaultError> {
        Ok(lock(&self.pages).get(page).cloned().unwrap_or_default())
    }

    fn write(&self, page: &str, all: &BTreeMap<String, String>) -> Result<(), VaultError> {
        let mut pages = lock(&self.pages);
        if all.is_empty() {
            pages.remove(page);
        } else {
            pages.insert(page.to_string(), all.clone());
        }
        Ok(())
    }
}

/// A vault nothing can be read from or written to, as a locked or denied keychain is. A check
/// uses it to see what a page does without its token store.
pub struct NoVault;

impl Vault for NoVault {
    fn read(&self, _page: &str) -> Result<BTreeMap<String, String>, VaultError> {
        Err(VaultError::Unavailable)
    }

    fn write(&self, _page: &str, _all: &BTreeMap<String, String>) -> Result<(), VaultError> {
        Err(VaultError::Unavailable)
    }
}

/// The store of a shell that keeps no tokens, as on a phone: it has none to give, takes none,
/// and tells the page to keep its own. Clearing an origin's entry succeeds, since there is
/// nothing to clear.
pub struct PageKept;

impl Vault for PageKept {
    fn read(&self, _page: &str) -> Result<BTreeMap<String, String>, VaultError> {
        Ok(BTreeMap::new())
    }

    fn write(&self, _page: &str, all: &BTreeMap<String, String>) -> Result<(), VaultError> {
        if all.is_empty() {
            Ok(())
        } else {
            Err(VaultError::Unavailable)
        }
    }

    fn word(&self) -> &'static str {
        "page"
    }
}

/// The keychain on a desktop, and on a phone the store that keeps nothing. A debug build
/// uses the memory vault when CANOPY_APP_VAULT is memory, because macOS asks for the keychain
/// again after every unsigned rebuild, a vault that always fails when it is blocked, and the
/// phone's store when it is page. A release build never reads it.
pub fn vault_from_env() -> Box<dyn Vault> {
    #[cfg(debug_assertions)]
    match std::env::var("CANOPY_APP_VAULT").as_deref() {
        Ok("memory") => return Box::new(MemVault::default()),
        Ok("blocked") => return Box::new(NoVault),
        Ok("page") => return Box::new(PageKept),
        _ => {}
    }
    #[cfg(desktop)]
    return Box::new(Keychain);
    #[cfg(mobile)]
    return Box::new(PageKept);
}

/// True for the prefix followed by an http or https origin, at most 300 characters in all.
pub fn key_ok(key: &str) -> bool {
    if key.len() > KEY_MAX {
        return false;
    }
    let Some(origin) = key.strip_prefix(TOKEN_PREFIX) else {
        return false;
    };
    let Ok(url) = Url::parse(origin) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https") && origin_of(&url) == origin
}

/// True for 1 to 512 printable ASCII characters with no space.
pub fn value_ok(value: &str) -> bool {
    (1..=VALUE_MAX).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic())
}

/// Sets a token in a page origin's entry, or removes it when the value is None.
/// A bad key or value changes nothing.
pub fn put(v: &dyn Vault, page: &str, key: &str, value: Option<&str>) -> Result<(), VaultError> {
    if !key_ok(key) {
        return Err(VaultError::BadKey);
    }
    if value.is_some_and(|value| !value_ok(value)) {
        return Err(VaultError::BadValue);
    }
    let mut all = v.read(page)?;
    match value {
        Some(value) => {
            all.insert(key.to_string(), value.to_string());
        }
        None => {
            all.remove(key);
        }
    }
    v.write(page, &all)
}

#[cfg(test)]
mod page_kept {
    use std::collections::BTreeMap;

    use super::{PageKept, Vault, VaultError, put};

    #[test]
    fn a_shell_that_keeps_no_tokens_gives_none_and_takes_none() {
        let v = PageKept;
        let page = "http://127.0.0.1:7850";
        assert_eq!(v.word(), "page");
        assert!(v.read(page).unwrap().is_empty());
        // a removed backend's entry clears without error, since there is none
        assert_eq!(v.write(page, &BTreeMap::new()), Ok(()));
        let key = format!("canopy.token.{page}");
        assert_eq!(
            put(&v, page, &key, Some("cnp_test")),
            Err(VaultError::Unavailable)
        );
        assert!(v.read(page).unwrap().is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_values() {
        assert!(key_ok("canopy.token.http://127.0.0.1:7850"));
        assert!(key_ok("canopy.token.https://canopy.example"));
        assert!(!key_ok("canopy.token."));
        assert!(!key_ok("other.key"));
        assert!(!key_ok("canopy.token.not an origin"));
        assert!(value_ok("abc123"));
        assert!(!value_ok(""));
        assert!(!value_ok("a b"));
        assert!(!value_ok(&"x".repeat(513)));
    }

    #[test]
    fn each_page_origin_has_its_own_tokens() {
        let v = MemVault::default();
        put(
            &v,
            "http://127.0.0.1:7850",
            "canopy.token.http://127.0.0.1:7850",
            Some("t1"),
        )
        .unwrap();
        put(
            &v,
            "https://canopy.example",
            "canopy.token.https://canopy.example",
            Some("t2"),
        )
        .unwrap();
        assert_eq!(v.read("http://127.0.0.1:7850").unwrap().len(), 1);
        put(
            &v,
            "http://127.0.0.1:7850",
            "canopy.token.http://127.0.0.1:7850",
            None,
        )
        .unwrap();
        assert!(v.read("http://127.0.0.1:7850").unwrap().is_empty());
        assert_eq!(
            v.read("https://canopy.example").unwrap()["canopy.token.https://canopy.example"],
            "t2"
        );
    }

    #[test]
    fn bad_keys_and_values_are_refused() {
        let v = MemVault::default();
        assert!(put(&v, "http://127.0.0.1:7850", "other.key", Some("t")).is_err());
        assert!(
            put(
                &v,
                "http://127.0.0.1:7850",
                "canopy.token.http://127.0.0.1:7850",
                Some("")
            )
            .is_err()
        );
    }
}
