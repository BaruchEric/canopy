//! The helper daemon's parts that need no socket (`src/core/helperd.ts`):
//! the websocket url it dials, the name it registers under, the openers
//! this machine has, and running one intent through the desktop openers.
//! The loop itself (`runHelper`: the dial, the ticket, the ping, the retry)
//! is canopy-cli's `helperd.rs`, since its ticket request goes through the
//! CLI's one HTTP client.
//!
//! Every command an intent runs goes through the `Desk` (desk.rs), so a test
//! or a parity step hands in a recording fake or a scratch PATH and nothing
//! opens on a real desktop.

use crate::desk::Desk;
use crate::emulatord::{EmulatorOpts, open_in_emulator};
use crate::emulators::{Emulator, emulators_param};
use crate::helper::{Ask, helper_openers};
use crate::openers::{open_file, open_group, open_in};
use serde_json::Value;
use std::sync::Arc;

/// A ticket fetch slower than this is a failed dial, retried after the wait.
pub const TICKET_TIMEOUT: u64 = 8_000;

/// `helperUrl()`: the backend's origin as the websocket url the helper
/// dials, with its name, platform, openers, the harnesses it reads (every
/// one this version knows, so it may be sent a codex start) and, when it
/// lists them, its simulators and emulators.
pub fn helper_url(
    backend: &str,
    name: &str,
    platform: &str,
    openers: &[String],
    harnesses: &[&str],
    emulators: Option<&[Emulator]>,
) -> Result<String, String> {
    let base = url::Url::parse(backend).map_err(|_| "Invalid URL".to_string())?;
    let mut u = base
        .join("/api/helper")
        .map_err(|_| "Invalid URL".to_string())?;
    let ws = if u.scheme() == "https" { "wss" } else { "ws" };
    u.set_scheme(ws).map_err(|()| "Invalid URL".to_string())?;
    // the path is absolute, so the backend's own query does not carry over
    {
        let mut q = u.query_pairs_mut();
        q.clear();
        q.append_pair("name", name);
        q.append_pair("platform", platform);
        q.append_pair("openers", &openers.join(","));
        q.append_pair("harnesses", &harnesses.join(","));
        if let Some(e) = emulators {
            q.append_pair("emulators", &emulators_param(e));
        }
    }
    Ok(u.to_string())
}

/// `helperName()`: the hostname's first label, in the character set a
/// backend takes (letters, digits, `_`, `.`, `-`), 64 at most.
pub fn helper_name(host: &str) -> String {
    let first = host.split('.').next().unwrap_or(host);
    let units: Vec<u16> = first
        .encode_utf16()
        .map(|u| {
            let c = u as u32;
            let keep = (c < 0x80)
                && ((c as u8).is_ascii_alphanumeric() || matches!(c as u8, b'_' | b'.' | b'-'));
            if keep { u } else { u16::from(b'-') }
        })
        .take(64)
        .collect();
    let safe = String::from_utf16_lossy(&units);
    if safe.is_empty() {
        "helper".into()
    } else {
        safe
    }
}

/// `localOpeners()`: the openers this machine has, by what is on PATH and,
/// on a Mac, in /Applications for the apps whose CLI is not there.
pub fn local_openers(d: &dyn Desk) -> Vec<String> {
    let platform = d.platform();
    let has = |name: &str| {
        if d.which(name).is_some() {
            return true;
        }
        if platform != "darwin" {
            return false;
        }
        let app = match name {
            "kitty" => "/Applications/kitty.app",
            "herdr" => "/Applications/herdr.app",
            _ => return false,
        };
        std::fs::metadata(format!("{app}/Contents/Info.plist")).is_ok_and(|m| m.len() > 0)
    };
    helper_openers(&platform, has)
        .into_iter()
        .map(String::from)
        .collect()
}

/// `runIntent()`: one intent through the openers here. A device still
/// booting comes back as a note, its outcome going to `log`.
pub async fn run_intent(
    d: Arc<dyn Desk>,
    ask: &Ask,
    log: Arc<dyn Fn(String) + Send + Sync>,
) -> Result<Option<String>, String> {
    match ask {
        Ask::Emulator {
            kind,
            device,
            url,
            turned,
        } => {
            let opts = EmulatorOpts {
                log: Some(log),
                turned: *turned,
                ..Default::default()
            };
            open_in_emulator(d, kind, device, url, opts).await
        }
        Ask::Open {
            app,
            path,
            agent,
            tab,
        } => open_in(&*d, app, path, agent, *tab).await.map(|()| None),
        Ask::File {
            path,
            file,
            line,
            column,
        } => open_file(&*d, path, file, *line, *column)
            .await
            .map(|()| None),
        Ask::Group {
            app,
            name,
            repos,
            agents,
            primary,
        } => {
            let agent_for = |p: &str| -> Value {
                agents
                    .iter()
                    .find(|(k, _)| k == p)
                    .map(|(_, a)| a.clone())
                    .unwrap_or_else(crate::agent::default_agent)
            };
            open_group(&*d, app, name, repos, &agent_for, primary.as_deref())
                .await
                .map(|()| None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::Recorder;
    use crate::harness::HARNESSES;

    fn sv(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    /// helper.test.ts: "this helper says so when it dials"
    #[test]
    fn the_url_names_every_harness_this_version_reads_and_encodes_as_urlsearchparams_does() {
        let u = helper_url(
            "http://mini:7850",
            "mbp",
            "darwin",
            &sv(&["agent"]),
            &HARNESSES,
            None,
        )
        .unwrap();
        assert_eq!(
            u,
            "ws://mini:7850/api/helper?name=mbp&platform=darwin&openers=agent&harnesses=claude%2Ccodex%2Cantigravity"
        );
        let s = helper_url(
            "https://canopy.example/x?y=1",
            "a b",
            "linux",
            &sv(&["kitty", "code"]),
            &HARNESSES,
            Some(&[]),
        )
        .unwrap();
        assert_eq!(
            s,
            "wss://canopy.example/api/helper?name=a+b&platform=linux&openers=kitty%2Ccode&harnesses=claude%2Ccodex%2Cantigravity&emulators=%5B%5D"
        );
    }

    #[test]
    fn a_name_is_the_hostnames_first_label_in_the_backends_characters() {
        assert_eq!(helper_name("eric-mbp.local"), "eric-mbp");
        assert_eq!(helper_name("box_1"), "box_1");
        assert_eq!(helper_name("café.lan"), "caf-");
        assert_eq!(helper_name(""), "helper");
        assert_eq!(helper_name(&"x".repeat(80)), "x".repeat(64));
    }

    #[test]
    fn the_openers_here_are_what_is_on_path() {
        let linux = Recorder::new("linux", &["kitty", "xdg-open"], "/c");
        assert_eq!(local_openers(&linux), ["kitty", "finder", "agent"]);
        let bare = Recorder::new("linux", &[], "/c");
        assert!(local_openers(&bare).is_empty());
    }

    #[tokio::test]
    async fn an_open_runs_its_opener_and_a_group_takes_each_repos_settings() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().to_string_lossy().into_owned();
        let rec = Arc::new(Recorder::new("linux", &["xdg-open", "code"], &cfg));
        let d: Arc<dyn Desk> = rec.clone();
        let log: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_| {});
        let open = Ask::Open {
            app: "finder".into(),
            path: "/r".into(),
            agent: crate::agent::default_agent(),
            tab: false,
        };
        assert_eq!(run_intent(d.clone(), &open, log.clone()).await, Ok(None));
        let file = Ask::File {
            path: "/r".into(),
            file: "a.ts".into(),
            line: 3,
            column: Some(4),
        };
        assert_eq!(run_intent(d.clone(), &file, log.clone()).await, Ok(None));
        let group = Ask::Group {
            app: "code".into(),
            name: "web".into(),
            repos: sv(&["/a", "/b"]),
            agents: vec![],
            primary: None,
        };
        assert_eq!(run_intent(d.clone(), &group, log.clone()).await, Ok(None));
        let kitty = Ask::Open {
            app: "kitty".into(),
            path: "/r".into(),
            agent: crate::agent::default_agent(),
            tab: false,
        };
        assert_eq!(
            run_intent(d.clone(), &kitty, log).await,
            Err("kitty is not on PATH here".into())
        );
        assert_eq!(
            rec.seen(),
            [
                sv(&["xdg-open", "/r"]),
                sv(&["code", "-g", "/r/a.ts:3:4"]),
                vec![
                    "code".to_string(),
                    format!("{cfg}/workspaces/web.code-workspace")
                ],
            ]
        );
    }
}
