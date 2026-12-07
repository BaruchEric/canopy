//! The environment canopy was started with, and the names the server takes
//! out of it (`startServer` in src/server/index.ts deletes them from
//! `process.env`): canopy's own secrets and the answer token
//! (`PRIVATE_ENV`), what a canopy shell hands a canopy started inside it
//! (`INHERITED_ENV`), and every `CANOPY_TRIGGER_` variable. Without this a
//! run, a check or a git command the server starts would inherit the vault
//! token, the Vercel and Firebase tokens, the voice keys and a trigger's
//! write-back token, which only the server may hold.
//!
//! `scrub` runs first in main, before the async runtime starts any thread,
//! and keeps the whole environment as it was for the readers that need the
//! secrets (`vars`): the incubator's keeper, voice and the trigger engine.
//! Everything else reads the process environment, which no longer has them,
//! and a child inherits that.

use crate::term::{INHERITED_ENV, PRIVATE_ENV, TRIGGER_ENV_PREFIX};
use std::sync::OnceLock;

static START: OnceLock<Vec<(String, String)>> = OnceLock::new();

/// Whether the server takes `name` out of its own environment at start.
pub fn dropped(name: &str) -> bool {
    PRIVATE_ENV.contains(&name)
        || INHERITED_ENV.contains(&name)
        || name.starts_with(TRIGGER_ENV_PREFIX)
}

/// Keep the environment as it is for `vars`, then remove every `dropped`
/// name from this process's environment. Call it from main before any
/// other thread starts: the `#[tokio::main]` attribute starts the runtime's
/// threads before the body runs, so a server's main builds its runtime by
/// hand after this. A second call changes nothing.
#[allow(unsafe_code)]
pub fn scrub() {
    if START.get().is_some() {
        return;
    }
    let all = utf8_vars(std::env::vars_os());
    let names: Vec<std::ffi::OsString> = std::env::vars_os()
        .map(|(k, _)| k)
        .filter(|k| k.to_str().is_some_and(dropped))
        .collect();
    let _ = START.set(all);
    for name in names {
        // SAFETY: main calls this before the async runtime or any other
        // thread exists, so nothing reads the environment while it changes
        // (the hazard `remove_var` is unsafe for).
        unsafe { std::env::remove_var(name) };
    }
}

/// The environment as canopy was started, before `scrub`; the live one
/// where `scrub` never ran (tests, and every verb but a server's). Names
/// or values that are not UTF-8 are left out, as `keeper.rs` always did.
pub fn vars() -> Vec<(String, String)> {
    START
        .get()
        .cloned()
        .unwrap_or_else(|| utf8_vars(std::env::vars_os()))
}

/// One variable of `vars`, empty counted as unset.
pub fn var(name: &str) -> Option<String> {
    match START.get() {
        Some(all) => all.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()),
        None => std::env::var(name).ok(),
    }
    .filter(|v| !v.is_empty())
}

fn utf8_vars(
    env: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(String, String)> {
    env.filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_the_typescript_deletes_are_the_ones_dropped() {
        for name in [
            "CANOPY_VAULT_TOKEN",
            "CANOPY_TRANSCRIBE_KEY",
            "VERCEL_TOKEN",
            "FIREBASE_TOKEN",
            "CANOPY_VOICE_KEY",
            "CANOPY_LIVE_KEY",
            "CANOPY_TAILCHAN_ANSWER_TOKEN",
            "CANOPY_TERM",
            "CANOPY_API",
            "CANOPY_REPO",
            "CANOPY_BACKEND",
            "CANOPY_RUN",
            "CANOPY_TOKEN",
            "TAILCHAN_AS",
            "CANOPY_TRIGGER_SENTRY_SECRET",
        ] {
            assert!(dropped(name), "{name}");
        }
        for name in [
            "PATH",
            "HOME",
            "CANOPY_CONFIG_DIR",
            "CANOPY_BIND",
            "CANOPY_VAULT_URL",
            "CANOPY_TRANSCRIBE_URL",
            "VERCEL_SCOPE",
            "GH_TOKEN",
            "CANOPY_TRIGGER",
        ] {
            assert!(!dropped(name), "{name}");
        }
    }
}
