//! The app's windows: a backend window on a listed origin, and the setup screen.

use std::net::{TcpStream, ToSocketAddrs};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tauri::ipc::CapabilityBuilder;
use tauri::webview::{PageLoadEvent, PageLoadPayload};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;
use url::Url;

use crate::addr::{origin_of, remote_pattern};
use crate::commands::BRIDGE_COMMANDS;
use crate::config::Config;
use crate::{Shell, lock};

/// How long `answers` waits for a backend to accept a connection.
const ANSWER_LIMIT: Duration = Duration::from_secs(3);

/// The origin the dev server serves the app's own pages from, set once at startup.
static DEV_ORIGIN: OnceLock<String> = OnceLock::new();

/// What a window does with an address it is asked to load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Allow,
    Refuse,
}

/// What a backend window does when its main frame leaves the listed origins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    /// Hand the address to the system browser and go back to the last listed page.
    Bounce,
    /// No listed page loaded yet, so there is nothing to go back to.
    Refused,
}

/// Where a backend window has been since it last left the listed origins.
#[derive(Debug, Clone, Default)]
pub struct Mark {
    settled: bool,
    last: Option<Url>,
}

/// True when a TCP connection to the origin's host and port opens within 3 seconds.
pub fn answers(origin: &str) -> bool {
    let Ok(url) = Url::parse(origin) else {
        return false;
    };
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let deadline = Instant::now() + ANSWER_LIMIT;
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        if TcpStream::connect_timeout(&addr, left).is_ok() {
            return true;
        }
    }
    false
}

/// Web addresses and the app's own pages may load. Every other scheme is refused.
pub fn nav_rule(url: &Url) -> Nav {
    match url.scheme() {
        "http" | "https" | "about" | "blob" | "data" | "tauri" => Nav::Allow,
        _ => Nav::Refuse,
    }
}

/// A window's main frame may show a listed origin, the app's own pages, or a blank page.
pub fn main_frame_ok(cfg: &Config, url: &Url) -> bool {
    own_page(url) || url.as_str() == "about:blank" || cfg.lists(&origin_of(url))
}

/// Bounce when a listed page finished loading since the last leave, else refuse.
pub fn on_leave(settled: bool) -> Leave {
    if settled {
        Leave::Bounce
    } else {
        Leave::Refused
    }
}

/// Records the dev server's address so its pages count as the app's own.
pub fn note_dev_url(url: Option<&Url>) {
    if let Some(url) = url {
        let _ = DEV_ORIGIN.set(origin_of(url));
    }
}

/// True for the app's own pages: the tauri scheme, or the dev server under tauri dev.
pub fn own_page(url: &Url) -> bool {
    if url.scheme() == "tauri" && url.host_str() == Some("localhost") {
        return true;
    }
    #[cfg(windows)]
    if matches!(url.scheme(), "http" | "https") && url.host_str() == Some("tauri.localhost") {
        return true;
    }
    matches!(url.scheme(), "http" | "https")
        && DEV_ORIGIN.get().is_some_and(|dev| *dev == origin_of(url))
}

/// Opens the first listed backend that answers, or the setup screen.
pub fn start(app: &AppHandle, backends: &[String]) {
    let opened = if backends.is_empty() {
        open_setup(app, "first-run").map(drop)
    } else if let Some(origin) = backends.iter().find(|origin| answers(origin)) {
        open_main(app, origin).map(drop)
    } else {
        open_setup(app, "unreachable").map(drop)
    };
    if let Err(err) = opened {
        eprintln!("canopy could not open a window: {err}");
    }
}

/// Shows the window that is open when someone starts the app a second time.
pub fn focus_existing(app: &AppHandle) {
    for label in ["main", "setup"] {
        if let Some(window) = app.get_webview_window(label) {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
    }
}

/// Shows window `main` on a backend address, creating it or navigating the one that exists.
pub fn open_main(app: &AppHandle, url: &str) -> tauri::Result<WebviewWindow> {
    let url: Url = url.parse().map_err(tauri::Error::InvalidUrl)?;
    if let Some(window) = app.get_webview_window("main") {
        window.navigate(url)?;
        window.show()?;
        window.set_focus()?;
        return Ok(window);
    }
    lock(&app.state::<Shell>().marks).insert("main".into(), Mark::default());
    WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
        .title("canopy")
        .inner_size(1280.0, 820.0)
        .on_navigation(|url| nav_rule(url) == Nav::Allow)
        .on_document_title_changed(|window, title| {
            let _ = window.set_title(&title);
        })
        .on_page_load(on_backend_load)
        .build()
}

/// Shows window `setup` with the reason it opened: first-run, unreachable, refused or manage.
pub fn open_setup(app: &AppHandle, why: &str) -> tauri::Result<WebviewWindow> {
    let page = format!("setup.html?why={why}");
    if let Some(window) = app.get_webview_window("setup") {
        let url = window
            .url()?
            .join(&page)
            .map_err(tauri::Error::InvalidUrl)?;
        window.navigate(url)?;
        window.show()?;
        window.set_focus()?;
        return Ok(window);
    }
    WebviewWindowBuilder::new(app, "setup", WebviewUrl::App(page.into()))
        .title("canopy")
        .inner_size(560.0, 680.0)
        .on_navigation(|url| own_page(url) || url.as_str() == "about:blank")
        .on_page_load(on_setup_load)
        .build()
}

/// Lets pages on the origin call the bridge commands, in windows `main` and `pop-*`.
pub fn grant(app: &AppHandle, origin: &str) {
    let shell = app.state::<Shell>();
    if !lock(&shell.granted).insert(origin.to_string()) {
        return;
    }
    let id: String = origin
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut capability = CapabilityBuilder::new(format!("backend-{id}"))
        .remote(remote_pattern(origin))
        .local(false)
        .windows(["main", "pop-*"])
        .permission("core:event:allow-listen")
        .permission("core:event:allow-unlisten");
    for name in BRIDGE_COMMANDS {
        capability = capability.permission(allow(name));
    }
    #[cfg(debug_assertions)]
    for name in crate::commands::DEBUG_COMMANDS {
        capability = capability.permission(allow(name));
    }
    if let Err(err) = app.add_capability(capability) {
        lock(&shell.granted).remove(origin);
        eprintln!("canopy could not grant {origin}: {err}");
    }
}

/// The permission build.rs made for a command.
fn allow(name: &str) -> String {
    format!("allow-{}", name.replace('_', "-"))
}

/// Applies the main frame rule when a page starts loading, and marks a listed page that finished.
fn on_backend_load(window: WebviewWindow, payload: PageLoadPayload<'_>) {
    let url = payload.url().clone();
    let app = window.app_handle().clone();
    let shell = app.state::<Shell>();
    let label = window.label().to_string();
    match payload.event() {
        PageLoadEvent::Started => {
            if main_frame_ok(&lock(&shell.config), &url) {
                return;
            }
            let (leave, back) = {
                let mut marks = lock(&shell.marks);
                let mark = marks.entry(label).or_default();
                let leave = on_leave(mark.settled);
                mark.settled = false;
                (leave, mark.last.clone())
            };
            // Navigating or opening a window from inside this callback would re-enter the webview.
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                match (leave, back) {
                    (Leave::Bounce, Some(back)) => {
                        hand_out(&app, &url);
                        let _ = window.navigate(back);
                    }
                    _ => {
                        if let Err(err) = open_setup(&app, "refused") {
                            eprintln!("canopy could not open the setup screen: {err}");
                        }
                        let _ = window.close();
                    }
                }
            });
        }
        PageLoadEvent::Finished => {
            if lock(&shell.config).lists(&origin_of(&url)) {
                let mut marks = lock(&shell.marks);
                let mark = marks.entry(label).or_default();
                mark.settled = true;
                mark.last = Some(url);
            }
            #[cfg(debug_assertions)]
            debug::run_eval_file(&window);
        }
    }
}

fn on_setup_load(window: WebviewWindow, payload: PageLoadPayload<'_>) {
    #[cfg(debug_assertions)]
    if payload.event() == PageLoadEvent::Finished {
        debug::report_setup(window);
    }
    #[cfg(not(debug_assertions))]
    let _ = (window, payload);
}

/// Gives a web address to the system browser. Other schemes are dropped.
fn hand_out(app: &AppHandle, url: &Url) {
    if !matches!(url.scheme(), "http" | "https") {
        return;
    }
    #[cfg(debug_assertions)]
    if std::env::var("CANOPY_APP_OPEN").as_deref() == Ok("print") {
        println!("APP-OPEN {url}");
        return;
    }
    if let Err(err) = app.opener().open_url(url.as_str(), None::<&str>) {
        eprintln!("canopy could not open {url}: {err}");
    }
}

/// Hooks that let a script check the app without a person. Debug builds only.
#[cfg(debug_assertions)]
mod debug {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use tauri::WebviewWindow;

    /// Reads the setup screen's address and text once it has drawn its list.
    const SETUP_TEXT: &str = r#"document.body.dataset.ready === "yes" ? location.href + "\n" + document.body.innerText : """#;

    /// Evaluates the file named by CANOPY_APP_EVAL_FILE in window `main`.
    pub fn run_eval_file(window: &WebviewWindow) {
        if window.label() == "main" {
            eval_file(window, "CANOPY_APP_EVAL_FILE");
        }
    }

    /// When CANOPY_APP_SETUP_EVAL_FILE names a file, prints APP-SETUP and the setup
    /// screen's text once the screen has drawn its list, then evaluates the file there.
    pub fn report_setup(window: WebviewWindow) {
        if std::env::var_os("CANOPY_APP_SETUP_EVAL_FILE").is_none() {
            return;
        }
        std::thread::spawn(move || {
            let done = Arc::new(AtomicBool::new(false));
            for _ in 0..40 {
                if done.load(Ordering::SeqCst) {
                    eval_file(&window, "CANOPY_APP_SETUP_EVAL_FILE");
                    return;
                }
                let flag = done.clone();
                let _ = window.eval_with_callback(SETUP_TEXT, move |json| {
                    let text: String = serde_json::from_str(&json).unwrap_or_default();
                    if !text.is_empty() && !flag.swap(true, Ordering::SeqCst) {
                        let lines: Vec<&str> = text
                            .lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .collect();
                        println!("APP-SETUP {}", lines.join(" | "));
                    }
                });
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }

    fn eval_file(window: &WebviewWindow, var: &str) {
        let Some(path) = std::env::var_os(var) else {
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(js) => {
                let _ = window.eval(js);
            }
            Err(err) => eprintln!("canopy could not read {var}: {err}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn the_main_frame_stays_on_listed_origins_and_the_apps_own_pages() {
        let cfg = Config {
            backends: vec!["http://127.0.0.1:7850".into()],
        };
        assert!(main_frame_ok(
            &cfg,
            &"http://127.0.0.1:7850/?view=shells".parse().unwrap()
        ));
        assert!(main_frame_ok(
            &cfg,
            &"tauri://localhost/setup.html?why=manage".parse().unwrap()
        ));
        assert!(!main_frame_ok(
            &cfg,
            &"http://127.0.0.1:7851/".parse().unwrap()
        ));
        assert!(!main_frame_ok(
            &cfg,
            &"https://example.com/".parse().unwrap()
        ));
    }

    #[test]
    fn only_web_schemes_navigate() {
        for ok in [
            "https://example.com/",
            "http://127.0.0.1:7861/app",
            "about:srcdoc",
            "blob:http://127.0.0.1:7850/1b2c",
        ] {
            assert!(matches!(nav_rule(&ok.parse().unwrap()), Nav::Allow), "{ok}");
        }
        for no in [
            "file:///etc/hosts",
            "javascript:alert(1)",
            "canopy://open",
            "smb://box/share",
        ] {
            assert!(
                matches!(nav_rule(&no.parse().unwrap()), Nav::Refuse),
                "{no}"
            );
        }
    }

    #[test]
    fn leaving_before_any_listed_page_loaded_is_a_refusal() {
        assert!(matches!(on_leave(true), Leave::Bounce));
        assert!(matches!(on_leave(false), Leave::Refused));
    }

    #[test]
    fn a_closed_port_does_not_answer() {
        assert!(!answers("http://127.0.0.1:1"));
    }
}
