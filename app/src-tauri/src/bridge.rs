//! The commands a listed backend's page calls. Each one checks its caller with `caller` first.

use std::collections::BTreeMap;

use serde::Serialize;
use tauri::{AppHandle, Emitter, EventTarget, Manager, WebviewWindow};
use url::Url;

use crate::addr::origin_of;
use crate::commands::BRIDGE_COMMANDS;
use crate::config::Config;
use crate::tokens::{Vault, VaultError, put};
use crate::{Shell, lock, notes, tray, windows};

/// The bridge's version. A page compares it with the version it needs.
pub const APP_VERSION: u32 = 1;

const NOBODY: &str = "not a listed backend";

/// The longest title a notification shows, in characters.
const TITLE_MAX: usize = 120;
/// The longest body a notification shows, in characters.
const BODY_MAX: usize = 400;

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
    /// The label of the window that asked. The page listens for events with it as the target.
    pub window: String,
}

#[derive(Clone, Serialize)]
struct TokenChanged {
    key: String,
}

#[derive(Clone, Serialize)]
struct NoteClicked {
    key: String,
}

/// The caller's origin when the list holds it, else "not a listed backend".
/// Tauri has already matched the calling frame against the capability. This check covers a
/// backend removed since the app started, whose capability stays until a restart.
pub fn caller(cfg: &Config, webview_url: &Url) -> Result<String, String> {
    let origin = origin_of(webview_url);
    if matches!(webview_url.scheme(), "http" | "https") && cfg.lists(&origin) {
        Ok(origin)
    } else {
        Err(NOBODY.into())
    }
}

/// The caller of a command: its webview's address, checked against the current list.
/// Tauri puts its scripts only into a window's own page, so the webview's address is the caller.
pub fn caller_of(app: &AppHandle, window: &WebviewWindow) -> Result<String, String> {
    let url = window.url().map_err(|_| NOBODY.to_string())?;
    caller(&lock(&app.state::<Shell>().config), &url)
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
        window: String::new(),
    }
}

/// The version, platform, commands and the caller's own tokens.
#[tauri::command]
pub async fn hello(app: AppHandle, window: WebviewWindow) -> Result<Hello, String> {
    let page = caller_of(&app, &window)?;
    let label = window.label().to_string();
    let notes = off_main(|| notes::word(notes::state())).await?;
    with_vault(&app, move |v| {
        let mut hello = hello_for(v, &page, notes);
        hello.window = label;
        Ok(hello)
    })
    .await
}

/// Sets one token in the caller's entry and tells the caller's other windows.
#[tauri::command]
pub async fn token_set(
    app: AppHandle,
    window: WebviewWindow,
    key: String,
    value: String,
) -> Result<(), String> {
    let page = caller_of(&app, &window)?;
    let (page, key) = with_vault(&app, move |v| {
        put(v, &page, &key, Some(&value)).map_err(|err| err.to_string())?;
        Ok((page, key))
    })
    .await?;
    tell_others(&app, &window, &page, key);
    Ok(())
}

/// Removes one token from the caller's entry and tells the caller's other windows.
#[tauri::command]
pub async fn token_remove(
    app: AppHandle,
    window: WebviewWindow,
    key: String,
) -> Result<(), String> {
    let page = caller_of(&app, &window)?;
    let (page, key) = with_vault(&app, move |v| {
        put(v, &page, &key, None).map_err(|err| err.to_string())?;
        Ok((page, key))
    })
    .await?;
    tell_others(&app, &window, &page, key);
    Ok(())
}

/// Shows the count of what waits on the person on the menu bar item and the dock.
#[tauri::command]
pub async fn set_count(app: AppHandle, window: WebviewWindow, count: u32) -> Result<(), String> {
    caller_of(&app, &window)?;
    tray::set_count(&app, count);
    Ok(())
}

/// Shows a system notification when the system allows it, and does nothing when it
/// does not. Remembers which window asked for the key, so a click comes back to it.
#[tauri::command]
pub async fn notify(
    app: AppHandle,
    window: WebviewWindow,
    title: String,
    body: String,
    key: String,
) -> Result<(), String> {
    caller_of(&app, &window)?;
    let label = window.label().to_string();
    off_main(move || {
        if notes::state() != notes::GRANTED {
            return;
        }
        lock(&app.state::<Shell>().note_windows).remember(&key, &label);
        notes::show(&cut(&title, TITLE_MAX), &cut(&body, BODY_MAX), &key);
    })
    .await
}

/// Asks the system to let the app notify, and answers the permission after the ask.
/// This is the only command that raises the system's prompt. The wait for the
/// person's answer runs on a blocking thread.
#[tauri::command]
pub async fn notify_ask(app: AppHandle, window: WebviewWindow) -> Result<&'static str, String> {
    caller_of(&app, &window)?;
    off_main(|| notes::word(notes::ask())).await
}

/// The permission the system holds for the app now, so a page can read it again after
/// the person changed it in the system's settings. Never raises the prompt.
#[tauri::command]
pub async fn notify_state(app: AppHandle, window: WebviewWindow) -> Result<&'static str, String> {
    caller_of(&app, &window)?;
    off_main(|| notes::word(notes::state())).await
}

/// A click on a notification, from any thread: shows and focuses the window that asked
/// for the key, or `main` when that window is gone, and sends `note-clicked` to it.
pub fn note_clicked(app: &AppHandle, key: &str) {
    let asked = lock(&app.state::<Shell>().note_windows)
        .window_for(key)
        .map(str::to_string);
    let window = asked
        .and_then(|label| app.get_webview_window(&label))
        .or_else(|| app.get_webview_window("main"));
    let Some(window) = window else {
        windows::show_main(app);
        return;
    };
    windows::show(app, &window);
    // Sent to one window by its label, as `token-changed` is.
    let _ = app.emit_to(
        EventTarget::webview_window(window.label()),
        "note-clicked",
        NoteClicked {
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
pub async fn show_window(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    caller_of(&app, &window)?;
    windows::show(&app, &window);
    Ok(())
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

/// Sends `token-changed` with the key to windows `main` and `pop-*` that show the same origin,
/// except the caller. The event never carries the value.
fn tell_others(app: &AppHandle, from: &WebviewWindow, page: &str, key: String) {
    let changed = TokenChanged { key };
    for (label, window) in app.webview_windows() {
        let backend = label == "main" || label.starts_with("pop-");
        if !backend || label == from.label() {
            continue;
        }
        if window.url().is_ok_and(|url| origin_of(&url) == page) {
            // Tauri hands every emit_to to each listener that has no target, in every window.
            // So the page must listen with its own label, from hello's `window`, as the target.
            let _ = app.emit_to(
                EventTarget::webview_window(label),
                "token-changed",
                changed.clone(),
            );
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
    fn an_unlisted_origin_is_nobody() {
        let cfg = Config {
            backends: vec!["http://127.0.0.1:7850".into()],
        };
        assert_eq!(
            caller(&cfg, &"http://127.0.0.1:7850/?view=x".parse().unwrap()).unwrap(),
            "http://127.0.0.1:7850"
        );
        assert!(caller(&cfg, &"http://127.0.0.1:7861/".parse().unwrap()).is_err());
        assert!(caller(&cfg, &"https://auth.example/login".parse().unwrap()).is_err());
        assert!(caller(&cfg, &"tauri://localhost/setup.html".parse().unwrap()).is_err());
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
    fn hello_for_leaves_the_window_for_the_command_to_fill() {
        let h = hello_for(&MemVault::default(), "http://127.0.0.1:7850", "denied");
        let json = serde_json::to_value(&h).unwrap();
        assert_eq!(json["window"], "");
        assert!(h.window.is_empty());
    }

    #[test]
    fn a_notification_is_cut_by_characters() {
        assert_eq!(cut("short", 120), "short");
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
