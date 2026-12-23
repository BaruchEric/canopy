//! The shell's answers to a page on an https backend, bound to the frame that asked.
//!
//! WebKit refuses an https page's fetch to Tauri's `ipc` scheme, and Tauri's postMessage
//! answer runs in window `main`'s page, which a popout shares. So on macOS and iOS, whose
//! web views are both WebKit, `frame.m` puts two reply handlers on a backend window, `canopyHello` and `canopyCall`, and WebKit hands
//! each answer to the one document that posted the message. A page's origin comes from the
//! security origin of the frame that sent it, never from the message or the window's address.

use std::collections::HashSet;

use tauri::{AppHandle, Manager, WebviewWindow};
use url::{Host, Url};

use crate::addr::origin_of;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use crate::bridge;
#[cfg(any(target_os = "macos", target_os = "ios", test))]
use crate::bridge::Call;
use crate::config::Config;
use crate::{Shell, lock};

/// What a page asked through its frame.
#[cfg(any(target_os = "macos", target_os = "ios", test))]
enum Asked {
    Hello,
    Call(Call),
}

/// The page origin of an https frame, from its security origin's host and port, written as
/// `addr::origin_of` writes a listed backend. WebKit gives port 0 for the default port and
/// may give an IPv6 host with or without its brackets. A host that is anything but a host
/// gives None.
pub fn frame_origin(host: &str, port: i64) -> Option<String> {
    if host.is_empty() || !(0..=65535).contains(&port) {
        return None;
    }
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let text = if port == 0 {
        format!("https://{host}")
    } else {
        format!("https://{host}:{port}")
    };
    let url = Url::parse(&text).ok()?;
    let plain = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    // The host must come back as it went in, so no character in it was read as syntax.
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let same = match url.host() {
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case(&host),
        Some(Host::Ipv4(ip)) => host.parse() == Ok(ip),
        Some(Host::Ipv6(ip)) => bare.parse() == Ok(ip),
        None => false,
    };
    (plain && same).then(|| origin_of(&url))
}

/// True when the origin was granted its capability since the app started and the backend
/// list still holds it.
pub fn held(cfg: &Config, granted: &HashSet<String>, origin: &str) -> bool {
    granted.contains(origin) && cfg.lists(origin)
}

/// True when a window with this label can be a backend's.
pub fn backend_label(label: &str) -> bool {
    label == "main" || label.starts_with("pop-")
}

/// `held` for the running app.
pub fn listed(app: &AppHandle, origin: &str) -> bool {
    let shell = app.state::<Shell>();
    // No other code holds these two locks at once.
    let granted = lock(&shell.granted);
    held(&lock(&shell.config), &granted, origin)
}

/// What a page asked, from the kind and the command's JSON. A hello carries no body, and a
/// command must be one the bridge knows with the arguments it takes.
#[cfg(any(target_os = "macos", target_os = "ios", test))]
fn parse(kind: i32, body: Option<&str>) -> Option<Asked> {
    match (kind, body) {
        (0, None) => Some(Asked::Hello),
        (1, Some(body)) => serde_json::from_str(body).ok().map(Asked::Call),
        _ => None,
    }
}

/// Does what the page asked and gives the answer as JSON.
#[cfg(any(target_os = "macos", target_os = "ios"))]
async fn run(app: &AppHandle, page: &str, label: &str, asked: Asked) -> Result<String, String> {
    let value = match asked {
        Asked::Hello => serde_json::to_value(bridge::hello_framed(app, page).await?),
        Asked::Call(call) => Ok(bridge::framed(app, page, label, call).await?),
    };
    value
        .and_then(|value| serde_json::to_string(&value))
        .map_err(|err| err.to_string())
}

/// Lets a backend window's pages reach the shell through the reply handlers. Call it in the
/// turn of the main thread that built the window, before a page can run there.
pub fn attach(window: &WebviewWindow) {
    mac::attach(window);
}

/// Notes that a backend window's main frame took a new document, so an answer on its way to
/// the document before it is refused.
pub fn committed(window: &WebviewWindow) {
    mac::committed(window);
}

/// After a window went away: takes the handlers off a content controller no window uses.
pub fn sweep(app: &AppHandle) {
    mac::sweep(app);
}

/// Hears the pages' messages from now on. Call it once, at startup.
pub fn start(app: &AppHandle) {
    mac::start(app);
}

/// How long a debug build holds every answer, in milliseconds, so a check can change a
/// window while an answer is on its way.
#[cfg(debug_assertions)]
static WAIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Sets that wait. Debug builds only.
#[cfg(debug_assertions)]
pub fn set_wait(ms: u64) {
    WAIT_MS.store(ms, std::sync::atomic::Ordering::SeqCst);
}

/// Waits as `set_wait` said. A release build never waits.
#[cfg_attr(not(any(target_os = "macos", target_os = "ios")), allow(dead_code))]
async fn held_back() {
    #[cfg(debug_assertions)]
    {
        let ms = WAIT_MS.load(std::sync::atomic::Ordering::SeqCst);
        if ms > 0 {
            let wait = std::time::Duration::from_millis(ms);
            let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(wait)).await;
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod mac {
    use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
    use std::sync::OnceLock;

    use tauri::{AppHandle, Manager, WebviewWindow};

    use super::{Asked, backend_label, frame_origin, held_back, listed, parse, run};

    unsafe extern "C" {
        fn canopy_frame_start(
            asked: extern "C" fn(u64, c_int, *const c_char, c_long, *const c_char, *const c_char),
        );
        fn canopy_frame_attach(webview: *mut c_void, label: *const c_char);
        fn canopy_frame_committed(webview: *mut c_void);
        fn canopy_frame_sweep();
        fn canopy_frame_answer(ask: u64, json: *const c_char, error: *const c_char);
    }

    /// The app the messages are answered for.
    static APP: OnceLock<AppHandle> = OnceLock::new();

    /// One message's answer. It is given at most once, and a message nobody answered is
    /// refused when this drops, so WebKit's reply block is always called exactly once.
    struct Reply(Option<u64>);

    impl Reply {
        /// Answers with a value, as JSON.
        fn give(mut self, json: &str) {
            if let (Some(ask), Ok(json)) = (self.0, CString::new(json)) {
                self.0 = None;
                // SAFETY: the string lives until the call returns, and frame.m copies it.
                unsafe { canopy_frame_answer(ask, json.as_ptr(), std::ptr::null()) }
            }
        }

        /// Refuses with the command's own words. They never hold a token.
        fn refuse(mut self, why: &str) {
            if let (Some(ask), Ok(why)) = (self.0, CString::new(why)) {
                self.0 = None;
                // SAFETY: as for `give`.
                unsafe { canopy_frame_answer(ask, std::ptr::null(), why.as_ptr()) }
            }
        }
    }

    impl Drop for Reply {
        fn drop(&mut self) {
            if let Some(ask) = self.0.take() {
                // SAFETY: frame.m takes two null strings as a plain refusal, from any thread.
                unsafe { canopy_frame_answer(ask, std::ptr::null(), std::ptr::null()) }
            }
        }
    }

    /// A C string frame.m passed, or None for a null one.
    fn text(s: *const c_char) -> Option<String> {
        if s.is_null() {
            return None;
        }
        // SAFETY: frame.m passes NUL-terminated strings that live for the call.
        Some(unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned())
    }

    /// Called by frame.m on the main thread with a message from the main frame of a backend
    /// window's page on an https origin. Every way out of here answers the message.
    extern "C" fn asked(
        ask: u64,
        kind: c_int,
        host: *const c_char,
        port: c_long,
        label: *const c_char,
        body: *const c_char,
    ) {
        let reply = Reply(Some(ask));
        let (host, label, body) = (text(host), text(label), text(body));
        // A panic must not unwind into Objective-C. The reply refuses as it drops.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let (Some(app), Some(host), Some(label)) = (APP.get(), host, label) else {
                return;
            };
            let Some(page) = frame_origin(&host, port) else {
                return;
            };
            if !listed(app, &page)
                || !backend_label(&label)
                || app.get_webview_window(&label).is_none()
            {
                return;
            }
            let Some(asked) = parse(kind, body.as_deref()) else {
                return;
            };
            let hello = matches!(asked, Asked::Hello);
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let answer = run(&app, &page, &label, asked).await;
                held_back().await;
                let shell = app.clone();
                // Back on the main thread: the backend may have left the list while the
                // vault was read. frame.m refuses a window or a document that went away.
                let _ = app.run_on_main_thread(move || match answer {
                    Ok(json) if listed(&shell, &page) => reply.give(&json),
                    // A hello's refusal never says why.
                    Err(why) if !hello => reply.refuse(&why),
                    _ => drop(reply),
                });
            });
        }));
    }

    pub fn start(app: &AppHandle) {
        if APP.set(app.clone()).is_ok() {
            // SAFETY: `asked` is a plain function that lives as long as the program.
            unsafe { canopy_frame_start(asked) }
        }
    }

    pub fn attach(window: &WebviewWindow) {
        let Ok(label) = CString::new(window.label()) else {
            return;
        };
        let _ = window.with_webview(move |view| {
            // SAFETY: Tauri supplies a live WKWebView on the main thread, the label lives
            // until the call returns, and frame.m copies it and keeps the view weakly.
            unsafe { canopy_frame_attach(view.inner(), label.as_ptr()) }
        });
    }

    pub fn committed(window: &WebviewWindow) {
        let _ = window.with_webview(|view| {
            // SAFETY: as for `attach`.
            unsafe { canopy_frame_committed(view.inner()) }
        });
    }

    pub fn sweep(app: &AppHandle) {
        let _ = app.run_on_main_thread(|| {
            // SAFETY: frame.m catches every Objective-C exception and takes no arguments.
            unsafe { canopy_frame_sweep() }
        });
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod mac {
    use tauri::{AppHandle, WebviewWindow};

    pub fn start(_app: &AppHandle) {}
    /// On Linux an https page may fetch Tauri's own protocol, so its answers already come
    /// back to the frame that asked. The other way in goes (`linux::dress`).
    pub fn attach(_window: &WebviewWindow) {
        #[cfg(target_os = "linux")]
        crate::linux::dress(_window);
    }
    pub fn committed(_window: &WebviewWindow) {}
    pub fn sweep(_app: &AppHandle) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frames_origin_is_written_as_a_listed_backend_is() {
        // the default port comes as 0, and 443 written out is the same origin
        assert_eq!(
            frame_origin("canopy.example", 0).as_deref(),
            Some("https://canopy.example")
        );
        assert_eq!(
            frame_origin("canopy.example", 443).as_deref(),
            Some("https://canopy.example")
        );
        assert_eq!(
            frame_origin("canopy.example", 8443).as_deref(),
            Some("https://canopy.example:8443")
        );
        assert_eq!(
            frame_origin("Canopy.Example", 8443).as_deref(),
            Some("https://canopy.example:8443")
        );
        assert_eq!(
            frame_origin("127.0.0.1", 7850).as_deref(),
            Some("https://127.0.0.1:7850")
        );
        // an IPv6 host with its brackets and without them
        for host in ["[2001:db8::1]", "2001:db8::1"] {
            assert_eq!(
                frame_origin(host, 8443).as_deref(),
                Some("https://[2001:db8::1]:8443"),
                "{host}"
            );
        }
        assert_eq!(
            frame_origin("[2001:db8:0:0:0:0:0:1]", 0).as_deref(),
            Some("https://[2001:db8::1]")
        );
        assert_eq!(
            frame_origin("xn--bcher-kva.example", 0).as_deref(),
            Some("https://xn--bcher-kva.example")
        );
    }

    #[test]
    fn a_frame_with_no_real_host_has_no_origin() {
        // an opaque origin has an empty host
        assert_eq!(frame_origin("", 0), None);
        for host in [
            "canopy.example/path",
            "user@canopy.example",
            "user:pw@canopy.example",
            "canopy.example?x",
            "canopy.example#x",
            "canopy.example:8443",
            "a b",
            "[::1",
        ] {
            assert_eq!(frame_origin(host, 0), None, "{host}");
        }
        assert_eq!(frame_origin("canopy.example", -1), None);
        assert_eq!(frame_origin("canopy.example", 65536), None);
    }

    #[test]
    fn an_origin_is_held_only_when_granted_and_still_listed() {
        let a = "https://a.example:8443".to_string();
        let b = "https://b.example".to_string();
        let cfg = Config {
            backends: vec![a.clone()],
        };
        let granted: HashSet<String> = [a.clone(), b.clone()].into();
        assert!(held(&cfg, &granted, &a));
        // granted at startup and removed from the list since
        assert!(!held(&cfg, &granted, &b));
        // listed, and its capability failed
        assert!(!held(&cfg, &HashSet::new(), &a));
        // the same host on another port or scheme is another origin
        assert!(!held(&cfg, &granted, "https://a.example"));
        assert!(!held(&cfg, &granted, "http://a.example:8443"));
    }

    #[test]
    fn only_backend_windows_have_backend_labels() {
        assert!(backend_label("main"));
        assert!(backend_label("pop-3"));
        assert!(!backend_label("setup"));
        assert!(!backend_label(""));
    }

    #[test]
    fn a_message_is_a_bare_hello_or_a_known_command() {
        assert!(matches!(parse(0, None), Some(Asked::Hello)));
        // a hello carries nothing, and no command is named hello
        assert!(parse(0, Some("{}")).is_none());
        assert!(parse(1, Some(r#"{"cmd":"hello","args":{}}"#)).is_none());
        assert!(parse(1, None).is_none());
        assert!(parse(2, None).is_none());
        assert!(matches!(
            parse(1, Some(r#"{"cmd":"notify_state","args":{}}"#)),
            Some(Asked::Call(Call::NotifyState {}))
        ));
        for no in [
            "",
            "hello",
            "[]",
            r#"{"cmd":"backend_remove","args":{"origin":"https://a.example"}}"#,
            r#"{"cmd":"token_set","args":{"key":"k"}}"#,
            r#"{"cmd":"set_count","args":{"count":-1}}"#,
            r#"{"args":{}}"#,
        ] {
            assert!(parse(1, Some(no)).is_none(), "{no}");
        }
    }
}
