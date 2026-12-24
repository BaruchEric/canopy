//! The commands a listed backend's page calls. Each one checks its caller with `caller` first.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tauri::http::HeaderMap;
use tauri::http::header::ORIGIN;
use tauri::ipc::{CommandScope, Request};
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::addr::origin_of;
#[cfg(desktop)]
use crate::commands::BRIDGE_COMMANDS;
use crate::config::Config;
use crate::tokens::{Vault, VaultError, put};
use crate::{Shell, frame, gate, link, lock, notes, tray, windows};

/// The bridge's version. A page compares it with the version it needs.
pub const APP_VERSION: u32 = 1;

const NOBODY: &str = "not a listed backend";
/// What a frame hears for a command the shell does not do on this system.
const NOT_OFFERED: &str = "this canopy app does not take that command";
/// The one answer to a `hello` that did not come over the app's custom protocol.
pub const NOT_OVER_PROTOCOL: &str = "hello answers only over the app's own protocol";

/// The longest title a notification shows, in characters.
const TITLE_MAX: usize = 120;
/// The longest body a notification shows, in characters.
const BODY_MAX: usize = 400;
/// The longest page id `from` the shell copies into an event, in characters.
const FROM_MAX: usize = 64;
/// The longest name a saved file keeps, in characters.
#[cfg(any(target_os = "android", test))]
const FILE_NAME_MAX: usize = 120;
/// The longest notification key the shell hands the system, in characters.
const NOTE_KEY_MAX: usize = 300;

/// The commands this system's shell does, as `hello` names them. A phone's shell keeps no
/// tokens and has no window to show, so it names none of those and a page offers none of
/// what they do. Android gives an app no count of its own on its icon: the launcher counts
/// the notices, or draws a dot. So only an iPhone's shell takes the count.
#[cfg(desktop)]
pub const OFFERED: &[&str] = BRIDGE_COMMANDS;
#[cfg(target_os = "ios")]
pub const OFFERED: &[&str] = &[
    "hello",
    "set_count",
    "notify",
    "notify_ask",
    "notify_state",
    "show_backends",
    "gate_sign_in",
];
#[cfg(target_os = "android")]
pub const OFFERED: &[&str] = &[
    "hello",
    "notify",
    "notify_ask",
    "notify_state",
    "show_backends",
    "gate_sign_in",
    "save_part",
    "set_bars",
    #[cfg(canopy_push)]
    "push_on",
    #[cfg(canopy_push)]
    "push_off",
];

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
    /// The person clicked the notification with this key. `path` is where its item is on
    /// the backend, for a page that no longer knows the key.
    NoteClicked {
        key: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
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
        Ok(tokens) => (tokens, v.word()),
        Err(_) => (BTreeMap::new(), "unavailable"),
    };
    Hello {
        version: APP_VERSION,
        platform: PLATFORM,
        commands: OFFERED,
        tokens,
        vault,
        notes: notes.to_string(),
    }
}

/// The answer to `hello` for a page origin, read while `still` says the origin may have it.
/// Call it with the vault locked: a backend removed meanwhile gets nothing, and the vault
/// is not read for it.
pub fn hello_while(
    v: &dyn Vault,
    still: impl FnOnce() -> bool,
    page: &str,
    notes: &str,
) -> Result<Hello, String> {
    if !still() {
        return Err(NOBODY.into());
    }
    Ok(hello_for(v, page, notes))
}

/// The answer to a `hello` that a page on an https backend sent through its frame
/// (`frame.rs`), which named the page's origin. WebKit hands it to that frame's document.
pub async fn hello_framed(app: &AppHandle, page: &str) -> Result<Hello, String> {
    let notes = off_main(|| notes::word(notes::state())).await?;
    let (shell, page) = (app.clone(), page.to_string());
    with_vault(app, move |v| {
        hello_while(v, || frame::listed(&shell, &page), &page, notes)
    })
    .await
}

/// A command a page sent through its frame, by its name in `BRIDGE_COMMANDS` and with the
/// arguments its Tauri command takes. `hello` is not one of them: it has a message of its
/// own. It can hold a token, so it has no Debug.
#[derive(Deserialize)]
#[serde(tag = "cmd", content = "args", rename_all = "snake_case")]
pub enum Call {
    TokenSet {
        key: String,
        value: String,
        from: Option<String>,
    },
    TokenRemove {
        key: String,
        from: Option<String>,
    },
    SetCount {
        count: u32,
    },
    Notify {
        title: String,
        body: String,
        key: String,
        path: Option<String>,
    },
    NotifyAsk {},
    NotifyState {},
    ShowWindow {},
    ShowBackends {},
    GateSignIn {
        login: String,
    },
}

impl Call {
    /// The command's name in `BRIDGE_COMMANDS`.
    pub fn name(&self) -> &'static str {
        match self {
            Call::TokenSet { .. } => "token_set",
            Call::TokenRemove { .. } => "token_remove",
            Call::SetCount { .. } => "set_count",
            Call::Notify { .. } => "notify",
            Call::NotifyAsk {} => "notify_ask",
            Call::NotifyState {} => "notify_state",
            Call::ShowWindow {} => "show_window",
            Call::ShowBackends {} => "show_backends",
            Call::GateSignIn { .. } => "gate_sign_in",
        }
    }
}

/// Does a command for the page origin its frame named, in the window with this label. Each
/// arm does what the Tauri command of the same name does once `caller` has named the page.
pub async fn framed(
    app: &AppHandle,
    page: &str,
    label: &str,
    call: Call,
) -> Result<serde_json::Value, String> {
    use serde_json::Value;
    // A phone's shell does fewer commands than a desktop's. Tauri's grant holds a page to
    // them on its own protocol, and this holds a frame to them here.
    if !OFFERED.contains(&call.name()) {
        return Err(NOT_OFFERED.into());
    }
    match call {
        Call::TokenSet { key, value, from } => {
            change_token(app, page.to_string(), key, Some(value), from).await?;
            Ok(Value::Null)
        }
        Call::TokenRemove { key, from } => {
            change_token(app, page.to_string(), key, None, from).await?;
            Ok(Value::Null)
        }
        Call::SetCount { count } => {
            tray::set_count(app, count);
            Ok(Value::Null)
        }
        Call::Notify {
            title,
            body,
            key,
            path,
        } => {
            show_note(page.to_string(), title, body, key, path).await?;
            Ok(Value::Null)
        }
        Call::NotifyAsk {} => Ok(off_main(|| notes::known(notes::ask())).await??.into()),
        Call::NotifyState {} => Ok(off_main(|| notes::known(notes::state())).await??.into()),
        Call::ShowWindow {} => {
            let window = app.get_webview_window(label).ok_or(NOBODY)?;
            windows::show(app, &window);
            Ok(Value::Null)
        }
        Call::ShowBackends {} => {
            open_backends(app)?;
            Ok(Value::Null)
        }
        Call::GateSignIn { login } => {
            gate::from_page(app, page, &login)?;
            Ok(Value::Null)
        }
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
    // the header there gives away only its own entry, which it could do anyway. A Linux
    // window has no message handler (`linux::dress`), so every call there comes over the
    // protocol. Android always takes the postMessage path: wry names the frame that sent a
    // message by its own origin (WebView's message listener), and Tauri runs the answer in
    // the page the one window shows by then. A phone's hello holds no tokens
    // (`tokens::PageKept`), so that answer gives nothing away. Windows needs its own answer
    // when its app is built.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
    over_custom_protocol(request.headers())?;
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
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
    change_token(&app, page, key, Some(value), from).await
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
    change_token(&app, page, key, None, from).await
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
/// does not. A click on it goes to window `main`. `path` is where the notice's item is on
/// the caller's backend.
#[tauri::command]
pub async fn notify(
    app: AppHandle,
    scope: CommandScope<Granted>,
    title: String,
    body: String,
    key: String,
    path: Option<String>,
) -> Result<(), String> {
    let page = caller(&app, &scope)?;
    show_note(page, title, body, key, path).await
}

/// Shows a notification, cut to the lengths the shell hands the system, when the system
/// allows one. The notice carries a `canopy://` link to its item, which the shell writes
/// itself from the caller's origin and the path. A path a link may not carry is left out.
async fn show_note(
    page: String,
    title: String,
    body: String,
    key: String,
    path: Option<String>,
) -> Result<(), String> {
    off_main(move || {
        if !notes::may_show(notes::state()) {
            return;
        }
        notes::show(
            &cut(&title, TITLE_MAX),
            &cut(&body, BODY_MAX),
            &cut(&key, NOTE_KEY_MAX),
            &link::to(&page, path.as_deref()),
        );
    })
    .await
}

/// Sets one token in a page origin's entry, or removes it when the value is None, and tells
/// every window on that origin.
async fn change_token(
    app: &AppHandle,
    page: String,
    key: String,
    value: Option<String>,
    from: Option<String>,
) -> Result<(), String> {
    let (page, key) = put_listed(app, page, key, value).await?;
    tell_origin(app, &page, key, from);
    Ok(())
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
    off_main(|| notes::known(notes::ask())).await?
}

/// The permission the system holds for the app now, so a page can read it again after
/// the person changed it in the system's settings. Refuses while the system has not said.
/// Never raises the prompt.
#[tauri::command]
pub async fn notify_state(
    app: AppHandle,
    scope: CommandScope<Granted>,
) -> Result<&'static str, String> {
    caller(&app, &scope)?;
    off_main(|| notes::known(notes::state())).await?
}

/// Turns push on for the caller's backend and answers what it needs to push here: the
/// phone's token and the id the phone knows this backend by. Only an Android build with a
/// Firebase app of its own offers it.
#[tauri::command]
pub async fn push_on(
    app: AppHandle,
    scope: CommandScope<Granted>,
) -> Result<serde_json::Value, String> {
    let page = caller(&app, &scope)?;
    #[cfg(target_os = "android")]
    {
        let asked = page.clone();
        let target = off_main(move || crate::push::on(&asked)).await??;
        // A backend removed while Google answered must not keep its id.
        if !lock(&app.state::<Shell>().config).lists(&page) {
            let _ = off_main(move || crate::push::off(&page)).await;
            return Err(NOBODY.into());
        }
        serde_json::to_value(target).map_err(|err| err.to_string())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = page;
        Err(NOT_OFFERED.into())
    }
}

/// Turns push off for the caller's backend.
#[tauri::command]
pub async fn push_off(app: AppHandle, scope: CommandScope<Granted>) -> Result<(), String> {
    let page = caller(&app, &scope)?;
    #[cfg(target_os = "android")]
    return off_main(move || crate::push::off(&page)).await?;
    #[cfg(not(target_os = "android"))]
    {
        let _ = page;
        Err(NOT_OFFERED.into())
    }
}

/// Writes one part of a file the page saves into the phone's Downloads. The first part has no
/// `id` and its answer names one, which the parts after it carry. `part` is base64.
#[tauri::command]
pub async fn save_part(
    app: AppHandle,
    scope: CommandScope<Granted>,
    id: Option<String>,
    name: String,
    part: String,
    last: bool,
) -> Result<String, String> {
    caller(&app, &scope)?;
    #[cfg(target_os = "android")]
    return off_main(move || crate::save::part(id, file_name(&name), part, last)).await?;
    #[cfg(not(target_os = "android"))]
    {
        let _ = (id, name, part, last);
        Err(NOT_OFFERED.into())
    }
}

/// A page's name for a file, cut from the front so its ending stays. Android itself takes out
/// what a file name may not hold, such as a slash.
#[cfg(any(target_os = "android", test))]
fn file_name(name: &str) -> String {
    let over = name.chars().count().saturating_sub(FILE_NAME_MAX);
    let kept: String = name.chars().skip(over).collect();
    if kept.trim().is_empty() {
        "file".into()
    } else {
        kept
    }
}

/// Colors the system's bars as the page is: `color` is 0xRRGGBB, and `dark` gives the bars
/// light icons.
#[tauri::command]
pub async fn set_bars(
    app: AppHandle,
    scope: CommandScope<Granted>,
    dark: bool,
    color: u32,
) -> Result<(), String> {
    caller(&app, &scope)?;
    #[cfg(target_os = "android")]
    return off_main(move || crate::bars::page(dark, color)).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = (dark, color);
        Err(NOT_OFFERED.into())
    }
}

/// A click on a notification, from any thread. When window `main` shows the backend the
/// notice came from, it comes to the front and its page gets the key. Otherwise the notice's
/// own link opens the item, as any `canopy://` link does: when the click started the app,
/// and when `main` shows another backend or the app's own page. A notice whose link is no
/// longer good, as when its backend was removed, only brings the app up.
/// Only `main`: a popout's commands run as `main`, so the shell cannot tell which asked.
pub fn note_clicked(app: &AppHandle, key: &str, link: &str) {
    let listed = lock(&app.state::<Shell>().config).backends.clone();
    let target = link::parse(link, &listed).ok();
    let shown = windows::main_shows(app);
    if let Some(target) = &target
        && shown.as_ref() != Some(&target.origin)
    {
        link::arrived(app, link);
        return;
    }
    let Some(window) = app.get_webview_window("main") else {
        windows::show_main(app);
        return;
    };
    windows::show(app, &window);
    if let Some(target) = target {
        send(
            &window,
            &ShellEvent::NoteClicked {
                key: key.to_string(),
                path: Some(target.path),
            },
        );
    }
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

/// Opens the app's own backends screen, where the person adds, opens and removes backends.
/// A phone's page offers it, because a phone has no menu bar item to offer it from.
#[tauri::command]
pub async fn show_backends(app: AppHandle, scope: CommandScope<Granted>) -> Result<(), String> {
    caller(&app, &scope)?;
    open_backends(&app)
}

/// Opens the sign-in of the gate that turned a call of the page away, in the system browser.
/// `login` is the address the gate answered with. Window `main` comes back to its page.
#[tauri::command]
pub async fn gate_sign_in(
    app: AppHandle,
    scope: CommandScope<Granted>,
    login: String,
) -> Result<(), String> {
    let page = caller(&app, &scope)?;
    gate::from_page(&app, &page, &login)
}

fn open_backends(app: &AppHandle) -> Result<(), String> {
    windows::open_setup(app, "manage")
        .map(drop)
        .map_err(|err| err.to_string())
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
    fn a_saved_files_name_keeps_its_ending() {
        assert_eq!(file_name("notes.md"), "notes.md");
        let long = file_name(&format!("{}.tsx", "é".repeat(300)));
        assert_eq!(long.chars().count(), FILE_NAME_MAX);
        assert!(long.ends_with("é.tsx"));
        assert_eq!(file_name("  "), "file");
    }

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
        let click = |path: Option<&str>| {
            event_script(&ShellEvent::NoteClicked {
                key: "k".into(),
                path: path.map(str::to_string),
            })
        };
        assert!(click(None).contains(r#"{"type":"note-clicked","key":"k"}"#));
        assert!(
            click(Some("/?repo=a"))
                .contains(r#"{"type":"note-clicked","key":"k","path":"/?repo=a"}"#)
        );
    }

    #[test]
    fn every_command_a_frame_can_send_is_one_the_bridge_names() {
        let text = String::new;
        let calls = [
            Call::TokenSet {
                key: text(),
                value: text(),
                from: None,
            },
            Call::TokenRemove {
                key: text(),
                from: None,
            },
            Call::SetCount { count: 0 },
            Call::Notify {
                title: text(),
                body: text(),
                key: text(),
                path: None,
            },
            Call::NotifyAsk {},
            Call::NotifyState {},
            Call::ShowWindow {},
            Call::ShowBackends {},
        ];
        for call in calls {
            assert!(BRIDGE_COMMANDS.contains(&call.name()), "{}", call.name());
            // A desktop offers every one of them, so none is refused there.
            assert!(OFFERED.contains(&call.name()), "{}", call.name());
        }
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
    fn a_hello_for_a_backend_removed_meanwhile_reads_no_vault() {
        struct Sentinel;
        impl Vault for Sentinel {
            fn read(&self, _page: &str) -> Result<BTreeMap<String, String>, VaultError> {
                Ok([(
                    "canopy.token.https://a.example".to_string(),
                    "SENTINEL-A".to_string(),
                )]
                .into())
            }
            fn write(
                &self,
                _page: &str,
                _all: &BTreeMap<String, String>,
            ) -> Result<(), VaultError> {
                Ok(())
            }
        }
        let page = "https://a.example";
        let h = hello_while(&Sentinel, || true, page, "granted").unwrap();
        assert_eq!(h.tokens.len(), 1);
        let Err(why) = hello_while(&Sentinel, || false, page, "granted") else {
            panic!("a removed backend got a hello");
        };
        assert_eq!(why, NOBODY);
        assert!(!why.contains("SENTINEL"));
    }

    #[test]
    fn every_bridge_command_but_hello_is_a_frame_command() {
        let args = |name: &str| match name {
            "token_set" => serde_json::json!({ "key": "k", "value": "v", "from": "p1" }),
            "token_remove" => serde_json::json!({ "key": "k" }),
            "set_count" => serde_json::json!({ "count": 3 }),
            // A page from before notices had a path sends none.
            "notify" => serde_json::json!({ "title": "t", "body": "b", "key": "k" }),
            "gate_sign_in" => serde_json::json!({ "login": "https://a.example/login" }),
            _ => serde_json::json!({}),
        };
        for name in BRIDGE_COMMANDS {
            let call = serde_json::json!({ "cmd": name, "args": args(name) });
            assert_eq!(
                serde_json::from_value::<Call>(call).is_ok(),
                *name != "hello",
                "{name}"
            );
        }
    }

    #[test]
    fn a_hello_from_a_shell_that_keeps_no_tokens_says_the_page_keeps_them() {
        let h = hello_for(&crate::tokens::PageKept, "http://127.0.0.1:7850", "denied");
        assert_eq!(h.vault, "page");
        assert!(h.tokens.is_empty());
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
