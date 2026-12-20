//! The commands a listed backend's page calls. Each one checks its caller with `caller` first.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tauri::http::HeaderMap;
use tauri::http::header::ORIGIN;
use tauri::ipc::{CommandScope, Request};
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::addr::origin_of;
use crate::commands::BRIDGE_COMMANDS;
use crate::config::Config;
use crate::tokens::{Vault, VaultError, put};
use crate::{Shell, lock, notes, tray, windows};

/// The bridge's version. A page compares it with the version it needs.
pub const APP_VERSION: u32 = 1;

const NOBODY: &str = "not a listed backend";
/// The one answer to a `hello` that did not come over the app's custom protocol.
pub const NOT_OVER_PROTOCOL: &str = "hello answers only over the app's own protocol";

/// The longest title a notification shows, in characters.
const TITLE_MAX: usize = 120;
/// The longest body a notification shows, in characters.
const BODY_MAX: usize = 400;
/// The longest page id `from` the shell copies into an event, in characters.
const FROM_MAX: usize = 64;
/// The longest notification key the shell hands the system, in characters.
const NOTE_KEY_MAX: usize = 300;

/// The operating system the app runs on.
const PLATFORM: &str = if cfg!(target_os = "macos") {
    "macos"
} else if cfg!(target_os = "windows") {
    "windows"
} else if cfg!(target_os = "ios") {
    "ios"
} else if cfg!(target_os = "android") {
    "android"
} else {
    "linux"
};

/// The shell's answer to `hello`. It holds the page's tokens, so it has no Debug.
#[derive(Clone, Serialize)]
pub struct Hello {
    pub version: u32,
    pub platform: &'static str,
    pub commands: &'static [&'static str],
    pub tokens: BTreeMap<String, String>,
    pub vault: &'static str,
    pub notes: String,
}

/// What the shell tells a page through the `canopy-shell` event on the page's window.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ShellEvent {
    /// A page of this origin kept or dropped a token. `from` is that page's own id, so the
    /// page that made the change knows to ignore it.
    TokenChanged { key: String, from: Option<String> },
    /// The person clicked the notification with this key.
    NoteClicked { key: String },
}

/// The script that hands an event to a page: it dispatches `canopy-shell` on the page's
/// window with the event as the detail. The detail is JSON, with `<`, U+2028 and U+2029
/// escaped, so no text in it can end the script or the string it sits in.
pub fn event_script(event: &ShellEvent) -> String {
    let detail = serde_json::to_string(event)
        .unwrap_or_else(|_| "null".into())
        .replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    format!("window.dispatchEvent(new CustomEvent(\"canopy-shell\", {{ detail: {detail} }}));")
}

/// Hands an event to one window's page.
fn send(window: &WebviewWindow, event: &ShellEvent) {
    let _ = window.eval(event_script(event));
}

/// The scope `windows::grant` puts on each bridge command: the backend origin its capability
/// is for. Tauri matches a call against the capabilities by the calling frame's own address,
/// and hands the command the scopes of the ones that matched.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Granted {
    pub origin: String,
}

/// The caller's origin, from the origins of the capabilities that matched the call: exactly
/// one distinct origin that the list still holds. None, two different ones, or one the list
/// no longer holds is "not a listed backend". A removed backend's capability stays until a
/// restart, so the list is checked again here.
pub fn caller_from(cfg: &Config, granted: &[&str]) -> Result<String, String> {
    let mut origins = granted.iter();
    let Some(first) = origins.next() else {
        return Err(NOBODY.into());
    };
    if origins.any(|other| other != first) || !cfg.lists(first) {
        return Err(NOBODY.into());
    }
    Ok((*first).to_string())
}

/// The caller of a command, named by the frame that called it, as Tauri's own check found it.
/// The window does not name the caller: on macOS a popout's commands arrive as `main`, and
/// `main`'s address can already be the next page's while the old page still runs.
pub fn caller(app: &AppHandle, scope: &CommandScope<Granted>) -> Result<String, String> {
    let granted: Vec<&str> = scope
        .allows()
        .iter()
        .map(|granted| granted.origin.as_str())
        .collect();
    caller_from(&lock(&app.state::<Shell>().config), &granted)
}

/// The answer to `hello` for a page origin. A vault that fails gives no tokens.
pub fn hello_for(v: &dyn Vault, page: &str, notes: &str) -> Hello {
    let (tokens, vault) = match v.read(page) {
        Ok(tokens) => (tokens, "ok"),
        Err(_) => (BTreeMap::new(), "unavailable"),
    };
    Hello {
        version: APP_VERSION,
        platform: PLATFORM,
        commands: BRIDGE_COMMANDS,
        tokens,
        vault,
        notes: notes.to_string(),
    }
}

/// Lets a `hello` through when it came over the custom protocol, where Tauri requires the
/// `Origin` header that WebKit sets. On the postMessage path a call carries only the headers
/// its page chose, and an honest page sends none.
pub fn over_custom_protocol(headers: &HeaderMap) -> Result<(), String> {
    if headers.contains_key(ORIGIN) {
        Ok(())
    } else {
        Err(NOT_OVER_PROTOCOL.into())
    }
}

/// The version, platform, commands and the caller's own tokens.
/// It is the only command that returns token values.
#[tauri::command]
pub async fn hello(
    app: AppHandle,
    scope: CommandScope<Granted>,
    request: Request<'_>,
) -> Result<Hello, String> {
    // On macOS a popout shares `main`'s message handler, so on the postMessage path Tauri
    // runs the answer in `main`'s page, which may be another origin's. A page that fakes
    // the header there gives away only its own entry, which it could do anyway. Linux,
    // Windows and Android use postMessage as the normal path on some of them, and need
    // their own answer when their apps are built.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    over_custom_protocol(request.headers())?;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = request;
    let page = caller(&app, &scope)?;
    let notes = off_main(|| notes::word(notes::state())).await?;
    with_vault(&app, move |v| Ok(hello_for(v, &page, notes))).await
}

/// Sets one token in the caller's entry and tells every window on the caller's origin.
/// `from` is the calling page's own id, copied into the event.
#[tauri::command]
pub async fn token_set(
    app: AppHandle,
    scope: CommandScope<Granted>,
    key: String,
    value: String,
    from: Option<String>,
) -> Result<(), String> {
    let page = caller(&app, &scope)?;
    let (page, key) = put_listed(&app, page, key, Some(value)).await?;
    tell_origin(&app, &page, key, from);
    Ok(())
}

/// Removes one token from the caller's entry and tells every window on the caller's origin.
/// `from` is the calling page's own id, copied into the event.
#[tauri::command]
pub async fn token_remove(
    app: AppHandle,
    scope: CommandScope<Granted>,
    key: String,
    from: Option<String>,
) -> Result<(), String> {
    let page = caller(&app, &scope)?;
    let (page, key) = put_listed(&app, page, key, None).await?;
    tell_origin(&app, &page, key, from);
    Ok(())
}

/// Shows the count of what waits on the person on the menu bar item and the dock.
#[tauri::command]
pub async fn set_count(
    app: AppHandle,
    scope: CommandScope<Granted>,
    count: u32,
) -> Result<(), String> {
    caller(&app, &scope)?;
    tray::set_count(&app, count);
    Ok(())
}

/// Shows a system notification when the system allows it, and does nothing when it
/// does not. A click on it goes to window `main`.
#[tauri::command]
pub async fn notify(
    app: AppHandle,
    scope: CommandScope<Granted>,
    title: String,
    body: String,
    key: String,
) -> Result<(), String> {
    caller(&app, &scope)?;
    off_main(move || {
        if notes::state() != notes::GRANTED {
            return;
        }
        notes::show(
            &cut(&title, TITLE_MAX),
            &cut(&body, BODY_MAX),
            &cut(&key, NOTE_KEY_MAX),
        );
    })
    .await
}

/// Asks the system to let the app notify, and answers the permission after the ask.
/// This is the only command that raises the system's prompt. The wait for the
/// person's answer runs on a blocking thread.
#[tauri::command]
pub async fn notify_ask(
    app: AppHandle,
    scope: CommandScope<Granted>,
) -> Result<&'static str, String> {
    caller(&app, &scope)?;
    off_main(|| notes::word(notes::ask())).await
}

/// The permission the system holds for the app now, so a page can read it again after
/// the person changed it in the system's settings. Never raises the prompt.
#[tauri::command]
pub async fn notify_state(
    app: AppHandle,
    scope: CommandScope<Granted>,
) -> Result<&'static str, String> {
    caller(&app, &scope)?;
    off_main(|| notes::word(notes::state())).await
}

/// A click on a notification, from any thread: shows and focuses window `main` and hands
/// its page the key. With no `main`, starts it as the app does at startup.
/// Only `main`: a popout's commands run as `main`, so the shell cannot tell which asked.
pub fn note_clicked(app: &AppHandle, key: &str) {
    let Some(window) = app.get_webview_window("main") else {
        windows::show_main(app);
        return;
    };
    windows::show(app, &window);
    send(
        &window,
        &ShellEvent::NoteClicked {
            key: key.to_string(),
        },
    );
}

/// The first `max` characters of a text.
pub fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Runs a call that can wait on the system off the async workers and the main thread.
async fn off_main<T, F>(run: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(run)
        .await
        .map_err(|err| err.to_string())
}

/// Shows and focuses the window that asked.
#[tauri::command]
pub async fn show_window(
    app: AppHandle,
    window: WebviewWindow,
    scope: CommandScope<Granted>,
) -> Result<(), String> {
    caller(&app, &scope)?;
    windows::show(&app, &window);
    Ok(())
}

/// Sets or removes one key in a page origin's entry, while the vault is locked, if the list
/// still holds the origin. A Remove that came after the caller check has cleared the entry
/// already, and this write must not bring it back.
async fn put_listed(
    app: &AppHandle,
    page: String,
    key: String,
    value: Option<String>,
) -> Result<(String, String), String> {
    let shell = app.clone();
    with_vault(app, move |v| {
        if !lock(&shell.state::<Shell>().config).lists(&page) {
            return Err(NOBODY.into());
        }
        put(v, &page, &key, value.as_deref()).map_err(|err| err.to_string())?;
        Ok((page, key))
    })
    .await
}

/// Runs a vault call off the async workers, because the keychain can block.
pub async fn with_vault<T, F>(app: &AppHandle, run: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&dyn Vault) -> Result<T, String> + Send + 'static,
{
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        let vault = lock(&shell.vault);
        run(vault.as_ref())
    })
    .await
    .map_err(|_| VaultError::Unavailable.to_string())?
}

/// Sends `token-changed` with the key and the caller's `from` to windows `main` and `pop-*`
/// that show the caller's origin, the caller among them. On macOS a popout's commands arrive
/// as `main`, so the shell cannot tell which window called, and the page skips its own change
/// by `from`. The event never carries the value.
fn tell_origin(app: &AppHandle, page: &str, key: String, from: Option<String>) {
    let changed = ShellEvent::TokenChanged {
        key,
        from: from.map(|from| cut(&from, FROM_MAX)),
    };
    for (label, window) in app.webview_windows() {
        let backend = label == "main" || label.starts_with("pop-");
        if backend && window.url().is_ok_and(|url| origin_of(&url) == page) {
            send(&window, &changed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::commands::BRIDGE_COMMANDS;
    use crate::config::Config;
    use crate::tokens::{MemVault, Vault, VaultError};

    #[test]
    fn the_caller_is_the_one_listed_origin_its_call_was_granted_by() {
        let a = "http://127.0.0.1:7850";
        let b = "http://127.0.0.1:7851";
        let cfg = Config {
            backends: vec![a.into(), b.into()],
        };
        // none: no capability matched the calling frame
        assert_eq!(caller_from(&cfg, &[]).unwrap_err(), NOBODY);
        // one listed origin, once or matched twice
        assert_eq!(caller_from(&cfg, &[a]).unwrap(), a);
        assert_eq!(caller_from(&cfg, &[b, b]).unwrap(), b);
        // one the list no longer holds: removed since its capability was granted
        assert_eq!(
            caller_from(&cfg, &["http://127.0.0.1:7861"]).unwrap_err(),
            NOBODY
        );
        // two different origins: no single caller
        assert_eq!(caller_from(&cfg, &[a, b]).unwrap_err(), NOBODY);
        assert_eq!(caller_from(&cfg, &[a, a, b]).unwrap_err(), NOBODY);
    }

    #[test]
    fn a_vault_that_fails_reads_as_unavailable() {
        struct Broken;
        impl Vault for Broken {
            fn read(&self, _page: &str) -> Result<BTreeMap<String, String>, VaultError> {
                Err(VaultError::Unavailable)
            }
            fn write(
                &self,
                _page: &str,
                _all: &BTreeMap<String, String>,
            ) -> Result<(), VaultError> {
                Err(VaultError::Unavailable)
            }
        }
        let h = hello_for(&Broken, "http://127.0.0.1:7850", "denied");
        assert!(h.tokens.is_empty());
        assert_eq!(h.vault, "unavailable");
    }

    #[test]
    fn an_event_script_carries_any_key_as_data() {
        let key = "a\"b\\c\nd</script>e\u{2028}f";
        let script = event_script(&ShellEvent::TokenChanged {
            key: key.into(),
            from: Some("p1".into()),
        });
        let head = "window.dispatchEvent(new CustomEvent(\"canopy-shell\", { detail: ";
        let tail = " }));";
        assert!(
            script.starts_with(head) && script.ends_with(tail),
            "{script}"
        );
        assert!(!script.contains("</script>") && !script.contains('\n'));
        assert!(!script.contains('\u{2028}'));
        let detail: serde_json::Value =
            serde_json::from_str(&script[head.len()..script.len() - tail.len()]).unwrap();
        assert_eq!(
            detail,
            serde_json::json!({ "type": "token-changed", "key": key, "from": "p1" })
        );
        let click = event_script(&ShellEvent::NoteClicked { key: "k".into() });
        assert!(
            click.contains(r#"{"type":"note-clicked","key":"k"}"#),
            "{click}"
        );
    }

    #[test]
    fn hello_goes_only_to_a_call_with_an_origin_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(
            over_custom_protocol(&headers).unwrap_err(),
            NOT_OVER_PROTOCOL
        );
        headers.insert("content-type", "application/json".parse().unwrap());
        assert!(over_custom_protocol(&headers).is_err());
        headers.insert(ORIGIN, "http://127.0.0.1:7850".parse().unwrap());
        assert!(over_custom_protocol(&headers).is_ok());
    }

    #[test]
    fn hello_answers_no_window() {
        let h = hello_for(&MemVault::default(), "http://127.0.0.1:7850", "denied");
        let json = serde_json::to_value(&h).unwrap();
        assert!(json.get("window").is_none());
    }

    #[test]
    fn a_notification_is_cut_by_characters() {
        assert_eq!(cut("short", 120), "short");
        assert_eq!(cut(&"k".repeat(5000), NOTE_KEY_MAX).len(), 300);
        let long = "é".repeat(130);
        assert_eq!(cut(&long, 120).chars().count(), 120);
        assert_eq!(cut(&long, 120).len(), 240);
        assert_eq!(cut("ab🙂cd", 3), "ab🙂");
        assert_eq!(cut("", 400), "");
    }

    #[test]
    fn the_command_list_matches_what_hello_reports() {
        assert_eq!(
            hello_for(&MemVault::default(), "http://127.0.0.1:7850", "denied").commands,
            BRIDGE_COMMANDS
        );
    }
}
