//! The app's windows: a backend window on a listed origin, and the setup screen. A phone has
//! one window, `main`, which shows a backend's page or the setup screen in turn, and no
//! popouts.

use std::net::{TcpStream, ToSocketAddrs};
use std::sync::OnceLock;
#[cfg(desktop)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tauri::ipc::CapabilityBuilder;
use tauri::utils::config::BackgroundThrottlingPolicy;
#[cfg(desktop)]
use tauri::webview::{NewWindowFeatures, NewWindowResponse};
use tauri::webview::{PageLoadEvent, PageLoadPayload};
use tauri::{
    AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Window, WindowEvent,
};
#[cfg(not(target_os = "linux"))]
use tauri_plugin_opener::OpenerExt;
use url::Url;

use crate::addr::{granted_pattern, origin_of};
use crate::bridge::{Granted, OFFERED};
use crate::config::Config;
use crate::{Shell, frame, gate, lock, tray};

/// How long `answers` waits for a backend to accept a connection.
const ANSWER_LIMIT: Duration = Duration::from_secs(3);

/// The origin the dev server serves the app's own pages from, set once at startup.
static DEV_ORIGIN: OnceLock<String> = OnceLock::new();

/// True while `launch` or `show_main` looks for a backend that answers, so a click starts no
/// second look.
static STARTING: AtomicBool = AtomicBool::new(false);

/// The number in the next popout's label, `pop-<n>`.
#[cfg(desktop)]
static NEXT_POPOUT: AtomicU64 = AtomicU64::new(1);

/// True while a thread asks the popouts whether their pages closed them.
#[cfg(desktop)]
static WATCHING: AtomicBool = AtomicBool::new(false);

/// How often the shell asks each popout's page whether it closed its window.
#[cfg(desktop)]
const CLOSED_EVERY: Duration = Duration::from_secs(1);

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

/// Where an address a page opens with `window.open` goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    /// A window of the app's own, labelled `pop-<n>`.
    Native,
    /// The system browser.
    Browser,
    /// Nowhere.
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

/// A blank page and the opener's origin open in an app window. Other web addresses go to
/// the system browser. Every other scheme opens nowhere. The opener's origin is the one
/// window `main` shows, since its popouts show that origin too.
pub fn new_window_rule(opener_origin: &str, url: &Url) -> Opened {
    if url.as_str() == "about:blank" {
        return Opened::Native;
    }
    match url.scheme() {
        "http" | "https" if origin_of(url) == opener_origin => Opened::Native,
        "http" | "https" => Opened::Browser,
        _ => Opened::Refused,
    }
}

/// A popout's main frame may show a blank page and the origin window `main` shows, nothing
/// else. This is a rule for windows, not the guard on tokens: a command names its caller by
/// the calling frame's origin (`bridge::caller`), so a page that loads before the rule bounces
/// it gets its own origin's entry and no other.
pub fn popout_frame_ok(main_origin: Option<&str>, url: &Url) -> bool {
    url.as_str() == "about:blank"
        || matches!(url.scheme(), "http" | "https")
            && main_origin.is_some_and(|main| origin_of(url) == main)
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

/// True once a page has finished loading in a phone's window.
#[cfg(mobile)]
static LOADED: AtomicBool = AtomicBool::new(false);

/// Waits until a phone's window has loaded its first page, for 20 seconds at most. Android
/// makes the web view after the window. Until it has one, a navigation is dropped and a
/// question about the window's address waits ten seconds for no answer. Call it off the
/// main thread.
#[cfg(mobile)]
pub fn wait_for_first_page() {
    let end = Instant::now() + Duration::from_secs(20);
    while !LOADED.load(Ordering::SeqCst) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Where a phone's web view serves the app's own pages.
#[cfg(mobile)]
const OWN_PAGES: &str = if cfg!(target_os = "android") {
    "http://tauri.localhost/"
} else {
    "tauri://localhost/"
};

/// True for the app's own pages: the tauri scheme, the address Windows and Android serve
/// them from, or the dev server under tauri dev.
pub fn own_page(url: &Url) -> bool {
    if url.scheme() == "tauri" && url.host_str() == Some("localhost") {
        return true;
    }
    // Android's web view serves the app's own pages from this one address. No backend can be
    // listed under it, since plain http is for loopback and tailnet hosts only.
    #[cfg(target_os = "android")]
    if url.scheme() == "http" && url.host_str() == Some("tauri.localhost") && url.port().is_none() {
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

/// Opens the first window at launch on a thread of its own, then runs `then` there. Checking
/// which backend answers can take seconds. A dock click or a notification click meanwhile
/// starts no second look.
pub fn launch<F>(app: &AppHandle, backends: Vec<String>, then: F)
where
    F: FnOnce(&AppHandle) + Send + 'static,
{
    STARTING.store(true, Ordering::SeqCst);
    let app = app.clone();
    std::thread::spawn(move || {
        start(&app, &backends);
        STARTING.store(false, Ordering::SeqCst);
        then(&app);
    });
}

/// Shows and focuses window `main`. With no `main`, picks a backend as the app does at startup.
pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        show(app, &window);
        return;
    }
    if STARTING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    let backends = lock(&app.state::<Shell>().config).backends.clone();
    // Checking which backend answers can take seconds, so it runs off the main thread.
    std::thread::spawn(move || {
        start(&app, &backends);
        STARTING.store(false, Ordering::SeqCst);
    });
}

/// The listed origin window `main` shows, once a page of it has finished loading. None while
/// the app starts, on the app's own pages and while `main` is on its way elsewhere. It asks
/// no window for its address, so any thread may call it.
pub fn main_shows(app: &AppHandle) -> Option<String> {
    let shell = app.state::<Shell>();
    let marks = lock(&shell.marks);
    let mark = marks.get("main").filter(|mark| mark.settled)?;
    mark.last.as_ref().map(origin_of)
}

/// Shows and focuses a window, and the app with it. A phone's one window is on screen
/// whenever its app is, so there is nothing to do there.
pub fn show(app: &AppHandle, window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    let _ = app.show();
    #[cfg(desktop)]
    {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    #[cfg(debug_assertions)]
    println!("APP-WINDOW {} shown", window.label());
    #[cfg(not(target_os = "macos"))]
    let _ = (app, window);
}

/// A close request on `main` hides it, so its page keeps running. Other windows close.
/// The popouts go when `main` goes, and stay while it is hidden.
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != "main" {
        if let WindowEvent::Destroyed = event {
            let shell = window.app_handle().state::<Shell>();
            lock(&shell.marks).remove(window.label());
            frame::sweep(window.app_handle());
            #[cfg(debug_assertions)]
            println!("APP-WINDOW {} closed", window.label());
        }
        return;
    }
    match event {
        // A phone's system closes and brings back its one window itself.
        #[cfg(desktop)]
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let _ = window.hide();
            #[cfg(debug_assertions)]
            println!("APP-WINDOW main hidden");
            #[cfg(target_os = "linux")]
            crate::linux::closed(window.app_handle());
        }
        WindowEvent::Destroyed => {
            let app = window.app_handle();
            close_popouts(app);
            frame::sweep(app);
            #[cfg(debug_assertions)]
            println!("APP-WINDOW main closed");
            // The count came from the page that just went away.
            tray::set_count(app, 0);
            tray::refresh(app);
        }
        _ => {}
    }
}

/// After a backend leaves the list: no window's mark leads back to it, and when window `main`
/// shows it, the popouts close and `main` moves to the first other listed backend that
/// answers, or closes when none does. Blocks while it checks the backends, so call it off
/// the main thread.
pub fn after_remove(app: &AppHandle, origin: &str) {
    let shell = app.state::<Shell>();
    for mark in lock(&shell.marks).values_mut() {
        if mark
            .last
            .as_ref()
            .is_some_and(|url| origin_of(url) == origin)
        {
            *mark = Mark::default();
        }
    }
    let Some(main) = app.get_webview_window("main") else {
        tray::refresh(app);
        return;
    };
    if !main.url().is_ok_and(|url| origin_of(&url) == origin) {
        tray::refresh(app);
        return;
    }
    // The popouts show the removed origin too.
    close_popouts(app);
    lock(&shell.marks).insert("main".into(), Mark::default());
    let backends = lock(&shell.config).backends.clone();
    let next = backends
        .iter()
        .find(|other| answers(other))
        .and_then(|other| other.parse::<Url>().ok());
    match next {
        Some(url) => {
            if let Err(err) = main.navigate(url) {
                eprintln!("canopy could not open the next backend: {err}");
            }
        }
        // destroy, not close: a close request on `main` only hides it.
        #[cfg(desktop)]
        None => {
            let _ = main.destroy();
        }
        // A phone keeps its one window, which goes to the setup screen.
        #[cfg(mobile)]
        None => {
            let _ = open_setup(app, "unreachable");
        }
    }
    tray::refresh(app);
}

/// Shows the window that is open when someone starts the app a second time.
#[cfg(desktop)]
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
        // The popouts share `main`'s origin, so they go before `main` leaves it.
        if !window
            .url()
            .is_ok_and(|now| origin_of(&now) == origin_of(&url))
        {
            close_popouts(app);
        }
        // A phone's one window leaves the setup screen for the backend, and the backend's
        // page takes the setup screen's place in the window's history. The back button then
        // never lands on a setup screen under a backend's page, and at the page's first
        // entry it leaves the app. The script runs in the app's own page and carries only
        // the listed address.
        #[cfg(mobile)]
        if window.url().is_ok_and(|now| own_page(&now)) {
            let to = serde_json::to_string(url.as_str()).unwrap_or_default();
            window.eval(format!("location.replace({to})"))?;
            return Ok(window);
        }
        window.navigate(url)?;
        // Brings back a minimized window and a hidden app too.
        show(app, &window);
        return Ok(window);
    }
    build_main(app, WebviewUrl::External(url))
}

/// Builds window `main` and puts the frame answers on it (`frame.rs`) in one turn of the
/// main thread, so the handlers are there before any page in it can run. From another
/// thread this waits for the main thread, which must not be waiting on the caller.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn build_main(app: &AppHandle, url: WebviewUrl) -> tauri::Result<WebviewWindow> {
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let built = backend_window(&handle, "main", url).build();
        if let Ok(window) = &built {
            frame::attach(window);
            #[cfg(target_os = "ios")]
            dress_phone(window);
        }
        let _ = tx.send(built);
    })?;
    rx.recv()
        .map_err(|_| tauri::Error::FailedToReceiveMessage)?
}

/// Gives an iPhone's window the swipe that goes back and the page's own background.
/// `phone.m` says why each is needed.
#[cfg(target_os = "ios")]
fn dress_phone(window: &WebviewWindow) {
    unsafe extern "C" {
        fn canopy_phone_dress(webview: *mut std::ffi::c_void);
    }
    let _ = window.with_webview(|view| {
        // SAFETY: Tauri supplies a live WKWebView on the main thread, and phone.m catches
        // every Objective-C exception.
        unsafe { canopy_phone_dress(view.inner()) }
    });
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn build_main(app: &AppHandle, url: WebviewUrl) -> tauri::Result<WebviewWindow> {
    backend_window(app, "main", url).build()
}

/// A window on a backend: window `main` or a popout. Each gets the same rules for where its
/// main frame goes, what its title says and what a `window.open` in it does. A phone's `main`
/// is built the same way when it starts on the setup screen.
fn backend_window<'a>(
    app: &'a AppHandle,
    label: &str,
    url: WebviewUrl,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    lock(&app.state::<Shell>().marks).insert(label.to_string(), Mark::default());
    let builder = WebviewWindowBuilder::new(app, label, url)
        .on_navigation(|url| nav_rule(url) == Nav::Allow)
        .on_page_load(on_backend_load)
        // The page must keep running while the window is hidden, for the count and for
        // notifications. WebKit otherwise stops a hidden page after about 4 minutes, as
        // measured in Task 7. Linux, Windows and Android do not support this setting.
        .background_throttling(BackgroundThrottlingPolicy::Disabled);
    // Without this WebKit drops a page's download with no word.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let builder = builder.on_download(|_, event| crate::saved::on_download(event));
    // On Linux every window's handler hears of every window's downloads, and each would pick a
    // name of its own. The first window's stays for the app's life and is enough.
    #[cfg(target_os = "linux")]
    let builder = {
        static TAKEN: std::sync::Once = std::sync::Once::new();
        let mut builder = Some(builder);
        TAKEN.call_once(|| {
            builder = builder
                .take()
                .map(|b| b.on_download(|_, event| crate::saved::on_download(event)));
        });
        builder.expect("the builder is put back")
    };
    #[cfg(target_os = "linux")]
    let builder = builder
        .initialization_script(crate::linux::PATIENT)
        .on_permission_request(|_, kind| crate::linux::permission(kind));
    #[cfg(desktop)]
    let builder = {
        let handle = app.clone();
        builder
            // The page reads File objects from DataTransfer. Tauri's native handler
            // consumes the drop before WebKit can deliver it to the composer.
            .disable_drag_drop_handler()
            .title("canopy")
            .inner_size(1280.0, 820.0)
            .on_document_title_changed(|window, title| {
                let _ = window.set_title(&title);
            })
            .on_new_window(move |url, features| on_new_window(&handle, &url, features))
    };
    builder
}

/// Answers a page's `window.open`, in `main` or in a popout, against `main`'s origin.
#[cfg(desktop)]
fn on_new_window(
    app: &AppHandle,
    url: &Url,
    features: NewWindowFeatures,
) -> NewWindowResponse<tauri::Wry> {
    let from = main_origin(app).unwrap_or_default();
    match new_window_rule(&from, url) {
        Opened::Native => match open_popout(app, features) {
            Ok(window) => NewWindowResponse::Create { window },
            Err(err) => {
                eprintln!("canopy could not open a window: {err}");
                NewWindowResponse::Deny
            }
        },
        Opened::Browser => {
            hand_out(app, url);
            NewWindowResponse::Deny
        }
        Opened::Refused => NewWindowResponse::Deny,
    }
}

/// Builds a popout on a blank page. WebKit then loads the address the page asked for into
/// it, and the opener's `window.open` returns a handle to it. Labels are never reused.
#[cfg(desktop)]
fn open_popout(app: &AppHandle, features: NewWindowFeatures) -> tauri::Result<WebviewWindow> {
    let label = format!("pop-{}", NEXT_POPOUT.fetch_add(1, Ordering::SeqCst));
    let blank: Url = "about:blank".parse().map_err(tauri::Error::InvalidUrl)?;
    // window_features carries the opener's webview configuration, which WebKit requires.
    let window = backend_window(app, &label, WebviewUrl::External(blank))
        .window_features(features)
        .build()?;
    // The popout shares its opener's content controller, which holds the handlers already.
    // This names the popout's own view as a backend window's.
    frame::attach(&window);
    #[cfg(debug_assertions)]
    println!("APP-WINDOW {label} opened");
    watch_popouts(app);
    Ok(window)
}

/// The listed origin window `main` shows, if any.
fn main_origin(app: &AppHandle) -> Option<String> {
    let url = app.get_webview_window("main")?.url().ok()?;
    let origin = origin_of(&url);
    lock(&app.state::<Shell>().config)
        .lists(&origin)
        .then_some(origin)
}

/// True when a popout shows a web page on `main`'s origin. A blank popout is not on it.
pub fn popout_on(main_origin: &str, popout_url: Option<&Url>) -> bool {
    popout_url.is_some_and(|url| {
        matches!(url.scheme(), "http" | "https") && origin_of(url) == main_origin
    })
}

/// Destroys every popout that is not on `main`'s origin. Never touches `main` or `setup`.
#[cfg(desktop)]
fn close_popouts_off(app: &AppHandle, main_origin: &str) {
    for (label, window) in app.webview_windows() {
        if label.starts_with("pop-") && !popout_on(main_origin, window.url().ok().as_ref()) {
            let _ = window.destroy();
        }
    }
}

/// A phone has no popouts to close.
#[cfg(mobile)]
fn close_popouts_off(_app: &AppHandle, _main_origin: &str) {}

/// A phone has no popouts to close.
#[cfg(mobile)]
fn close_popouts(_app: &AppHandle) {}

/// Destroys every popout. Never touches `main` or `setup`.
#[cfg(desktop)]
fn close_popouts(app: &AppHandle) {
    for (label, window) in app.webview_windows() {
        if label.starts_with("pop-") {
            let _ = window.destroy();
        }
    }
}

/// While any popout is open, asks each popout's page about once a second whether it closed
/// its window, and destroys the ones that did. wry 0.58 gives the app no signal when a page
/// calls `window.close()`, so without this the window would stay on screen.
#[cfg(desktop)]
fn watch_popouts(app: &AppHandle) {
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(CLOSED_EVERY);
            let popouts: Vec<WebviewWindow> = app
                .webview_windows()
                .into_iter()
                .filter(|(label, _)| label.starts_with("pop-"))
                .map(|(_, window)| window)
                .collect();
            if popouts.is_empty() {
                WATCHING.store(false, Ordering::SeqCst);
                // A popout that opened since the list was read may have found this thread
                // still running, so look once more before stopping.
                let more = app.webview_windows().keys().any(|l| l.starts_with("pop-"));
                if !more || WATCHING.swap(true, Ordering::SeqCst) {
                    return;
                }
                continue;
            }
            for window in popouts {
                let gone = window.clone();
                let _ = window.eval_with_callback("window.closed", move |json| {
                    if json == "true" {
                        // Destroying a window from inside its own script's callback would
                        // re-enter its webview.
                        let gone = gone.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = gone.destroy();
                        });
                    }
                });
            }
        }
    });
}

/// Shows the setup screen with the reason it opened: first-run, unreachable, refused or
/// manage. A gate's sign-in adds more to the query (`gate.rs`).
pub fn open_setup(app: &AppHandle, why: &str) -> tauri::Result<WebviewWindow> {
    open_setup_at(app, &format!("why={why}"))
}

/// Shows the setup screen on a phone with this query. The one window, `main`, goes
/// to the app's own page, and is built on it when the app has no window yet. The window's
/// mark is cleared when that page starts loading (`on_backend_load`), so nothing leads back
/// past the setup screen.
#[cfg(mobile)]
pub fn open_setup_at(app: &AppHandle, query: &str) -> tauri::Result<WebviewWindow> {
    let page = format!("setup.html?{query}");
    if let Some(window) = app.get_webview_window("main") {
        let url = Url::parse(OWN_PAGES)
            .and_then(|own| own.join(&page))
            .map_err(tauri::Error::InvalidUrl)?;
        window.navigate(url)?;
        return Ok(window);
    }
    build_main(app, WebviewUrl::App(page.into()))
}

/// Shows the setup screen in place of a page that `main` may not show, such as a sign-in
/// page. On Android the screen also takes that page's place in the window's history. Else
/// the back key would load the page again, which brings the screen back, and nobody could
/// leave the app with it. The script runs in whatever page is there and holds only the
/// address of the app's own screen.
pub fn turn_to_setup(app: &AppHandle, query: &str) -> tauri::Result<WebviewWindow> {
    #[cfg(target_os = "android")]
    if let Some(window) = app.get_webview_window("main") {
        let to = serde_json::to_string(&format!("{OWN_PAGES}setup.html?{query}"))?;
        window.eval(format!("location.replace({to})"))?;
        return Ok(window);
    }
    open_setup_at(app, query)
}

/// Shows window `setup` with this query.
#[cfg(desktop)]
pub fn open_setup_at(app: &AppHandle, query: &str) -> tauri::Result<WebviewWindow> {
    let page = format!("setup.html?{query}");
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

/// Lets pages on the origin call the bridge commands, in windows `main` and `pop-*`, and
/// nothing else. They get no event permissions: the shell reaches a page through the
/// `canopy-shell` event it dispatches in the page, and a page that could listen to Tauri's
/// events would hear every link the deep-link plugin broadcasts. An origin whose pattern does
/// not parse, or does not match the origin's own pages, is skipped with one log line that does
/// not name it, since Tauri panics on a bad pattern with its permission lock held.
pub fn grant(app: &AppHandle, origin: &str) {
    let Some(pattern) = granted_pattern(origin) else {
        eprintln!("canopy skipped a listed address that it cannot grant");
        return;
    };
    let shell = app.state::<Shell>();
    if !lock(&shell.granted).insert(origin.to_string()) {
        return;
    }
    let id: String = origin
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut capability = CapabilityBuilder::new(format!("backend-{id}"))
        .remote(pattern)
        .local(false)
        .windows(["main", "pop-*"]);
    // Each command carries the origin as its scope, so a command names its caller by the
    // capability Tauri matched against the calling frame's own address.
    let granted = || {
        vec![Granted {
            origin: origin.to_string(),
        }]
    };
    // Only what this system's shell does: on a phone that leaves out the token commands.
    for name in OFFERED {
        capability = capability.permission_scoped(allow(name), granted(), Vec::<Granted>::new());
    }
    #[cfg(debug_assertions)]
    for name in crate::commands::DEBUG_COMMANDS {
        capability = capability.permission_scoped(allow(name), granted(), Vec::<Granted>::new());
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
            // WebKitGTK says "started" for a file the page saves too, before it turns the load
            // into a download. The page stays, so nothing here has to bring it back.
            #[cfg(target_os = "linux")]
            if url.scheme() == "blob" && lock(&shell.config).lists(&origin_of(&url)) {
                return;
            }
            frame::committed(&window);
            let ok = if label == "main" {
                main_frame_ok(&lock(&shell.config), &url) || gate::redeeming(&app, &url)
            } else {
                popout_frame_ok(main_origin(&app).as_deref(), &url)
            };
            if ok {
                // A phone's `main` that goes to the setup screen has nothing to go back to.
                #[cfg(mobile)]
                if own_page(&url) {
                    lock(&shell.marks).insert(label, Mark::default());
                    #[cfg(target_os = "android")]
                    std::thread::spawn(crate::bars::system);
                    return;
                }
                if label == "main" && matches!(url.scheme(), "http" | "https") {
                    // `main` committed a listed page, so every popout off its origin goes,
                    // blank ones too. This runs on the main frame only: wry's navigation
                    // handler also sees every frame inside the page, such as a preview.
                    let (app, origin) = (app.clone(), origin_of(&url));
                    tauri::async_runtime::spawn(async move { close_popouts_off(&app, &origin) });
                }
                return;
            }
            // Before any bounce: a page whose session at the gate ended is turned away too.
            if gate::offer(&app, &window, &url) {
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
                    // A popout that has nothing to go back to closes, and nothing else changes.
                    _ if window.label() != "main" => {
                        let _ = window.close();
                    }
                    _ => {
                        if let Err(err) = turn_to_setup(&app, "why=refused") {
                            eprintln!("canopy could not open the setup screen: {err}");
                        }
                        // destroy, not close: a close request on `main` only hides it. A
                        // phone's one window stays, on the setup screen.
                        #[cfg(desktop)]
                        let _ = window.destroy();
                    }
                }
            });
        }
        PageLoadEvent::Finished => {
            let finished = url.clone();
            #[cfg(mobile)]
            LOADED.store(true, Ordering::SeqCst);
            if lock(&shell.config).lists(&origin_of(&url)) {
                let mut marks = lock(&shell.marks);
                let mark = marks.entry(label).or_default();
                mark.settled = true;
                mark.last = Some(url);
            }
            if window.label() == "main" {
                gate::finished(&app, &window, &finished);
                tray::refresh(&app);
            }
            #[cfg(debug_assertions)]
            debug::run_eval_file(&window);
        }
    }
}

#[cfg(desktop)]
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
    if matches!(url.scheme(), "http" | "https") {
        let _ = open_out(app, url, None);
    }
}

/// Opens a gate's sign-in in the system browser. On Android that is the browser's own sheet
/// over the app, which has the browser's sign-ins and closes when the app comes back.
pub fn browse(app: &AppHandle, url: &Url) -> Result<(), String> {
    let sheet = cfg!(target_os = "android").then_some("inAppBrowser");
    open_out(app, url, sheet).map_err(|()| "canopy could not open your browser.".into())
}

fn open_out(app: &AppHandle, url: &Url, with: Option<&str>) -> Result<(), ()> {
    #[cfg(debug_assertions)]
    if debug::prints_opens() {
        println!("APP-OPEN {url}");
        return Ok(());
    }
    // The plugin starts the browser with the AppImage's own library folders.
    #[cfg(target_os = "linux")]
    let opened = {
        let _ = (app, with);
        crate::linux::open_url(url.as_str())
    };
    #[cfg(not(target_os = "linux"))]
    let opened = app.opener().open_url(url.as_str(), with);
    opened.map_err(|err| {
        // The origin only: the path and query can carry what the page put there.
        eprintln!(
            "canopy could not open an address on {}: {err}",
            origin_of(url)
        );
    })
}

#[cfg(debug_assertions)]
pub use debug::watch_ask_file;

/// Hooks that let a script check the app without a person. Debug builds only.
#[cfg(debug_assertions)]
mod debug {
    #[cfg(desktop)]
    use std::sync::Arc;
    #[cfg(desktop)]
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use tauri::{AppHandle, Manager, WebviewWindow};

    /// Set by the ask file's "open-print", for a phone's app, which gets no environment.
    static PRINT_OPENS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// True when an address for the system browser is printed as APP-OPEN and not opened.
    pub fn prints_opens() -> bool {
        PRINT_OPENS.load(std::sync::atomic::Ordering::SeqCst)
            || std::env::var("CANOPY_APP_OPEN").as_deref() == Ok("print")
    }

    /// When CANOPY_APP_ASK_FILE names a file, looks for it every 250 ms. When it appears, the
    /// shell removes it and does each of its lines: "close <label>" asks that window to close,
    /// as its red button does, "windows" prints the open windows' labels, "text <label>" prints
    /// that window's address and text, "eval <label> <script>" runs the script in that window's
    /// page, "value <label> <script>" runs it and prints APP-VALUE with the label and what the
    /// script gave as JSON, "menu <id>" does what the menu row with that id does, "note-click
    /// <key> <link>" does what a click on the notification with that key and link does,
    /// "notes" prints the notices the system still shows, where the shell can ask (`notes.m`),
    /// "link <link>" does what the system does with a canopy:// link, "open-print" prints
    /// addresses for the system browser from then on instead of opening them,
    /// and "frame-wait <ms>" makes every frame answer (`frame.rs`) wait that long from then on.
    pub fn watch_ask_file(app: &AppHandle) {
        let path = match std::env::var_os("CANOPY_APP_ASK_FILE") {
            Some(path) => std::path::PathBuf::from(path),
            // A script cannot hand an Android app its environment. A debug build there looks
            // for `ask` in the app's own cache folder, which only the app and `run-as` reach.
            #[cfg(target_os = "android")]
            None => match app.path().app_cache_dir() {
                Ok(dir) => dir.join("ask"),
                Err(_) => return,
            },
            #[cfg(not(target_os = "android"))]
            None => return,
        };
        let app = app.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let _ = std::fs::remove_file(&path);
                for line in text.lines().map(str::trim) {
                    println!("APP-ASK {line}");
                    if let Some(label) = line.strip_prefix("close ") {
                        if let Some(window) = app.get_webview_window(label) {
                            let _ = window.close();
                        }
                    } else if let Some(label) = line.strip_prefix("text ") {
                        if let Some(window) = app.get_webview_window(label) {
                            print_text(&window);
                        }
                    } else if let Some((label, script)) = line
                        .strip_prefix("eval ")
                        .and_then(|rest| rest.split_once(' '))
                    {
                        if let Some(window) = app.get_webview_window(label) {
                            let _ = window.eval(script);
                        }
                    } else if let Some((label, script)) = line
                        .strip_prefix("value ")
                        .and_then(|rest| rest.split_once(' '))
                    {
                        match app.get_webview_window(label) {
                            Some(window) => {
                                let label = label.to_string();
                                let _ = window.eval_with_callback(script, move |json| {
                                    println!("APP-VALUE {label} {json}");
                                });
                            }
                            None => println!("APP-VALUE {label} no-window"),
                        }
                    } else if let Some(ms) = line.strip_prefix("frame-wait ") {
                        crate::frame::set_wait(ms.parse().unwrap_or(0));
                    } else if line == "open-print" {
                        PRINT_OPENS.store(true, std::sync::atomic::Ordering::SeqCst);
                    } else if let Some(link) = line.strip_prefix("link ") {
                        // On the main thread, where the system hands a link over.
                        let (to, link) = (app.clone(), link.to_string());
                        let _ = app.run_on_main_thread(move || crate::link::arrived(&to, &link));
                    } else if line == "windows" {
                        let mut labels: Vec<String> = app.webview_windows().into_keys().collect();
                        labels.sort();
                        println!("APP-WINDOWS {}", labels.join(" "));
                    } else if let Some(id) = line.strip_prefix("menu ") {
                        let (handle, id) = (app.clone(), id.to_string());
                        let _ = app.run_on_main_thread(move || crate::tray::pick(&handle, &id));
                    } else if let Some((key, link)) = line
                        .strip_prefix("note-click ")
                        .and_then(|rest| rest.rsplit_once(' '))
                    {
                        crate::bridge::note_clicked(&app, key, link);
                    } else if line == "notes" {
                        println!("APP-NOTES {}", crate::notes::delivered());
                    }
                }
            }
        });
    }

    /// Prints APP-TEXT with a window's label, its address and the start of its page's text.
    fn print_text(window: &WebviewWindow) {
        let label = window.label().to_string();
        let _ = window.eval_with_callback(WINDOW_TEXT, move |json| {
            let text: String = serde_json::from_str(&json).unwrap_or_default();
            println!(
                "APP-TEXT {label} {}",
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        });
    }

    /// Reads a page's address and the first 160 characters of its text.
    const WINDOW_TEXT: &str =
        r#"location.href + " | " + (document.body ? document.body.innerText : "").slice(0, 160)"#;

    /// Reads the setup screen's address and text once it has drawn its list.
    #[cfg(desktop)]
    const SETUP_TEXT: &str = r#"document.body.dataset.ready === "yes" ? location.href + "\n" + document.body.innerText : """#;

    /// Evaluates the file named by CANOPY_APP_EVAL_FILE in window `main`.
    pub fn run_eval_file(window: &WebviewWindow) {
        if window.label() == "main" {
            eval_file(window, "CANOPY_APP_EVAL_FILE");
        }
    }

    /// When CANOPY_APP_SETUP_EVAL_FILE names a file, prints APP-SETUP and the setup
    /// screen's text once the screen has drawn its list, then evaluates the file there.
    #[cfg(desktop)]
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
    fn what_a_page_may_open() {
        let from = "http://127.0.0.1:7850";
        assert!(matches!(
            new_window_rule(from, &"about:blank".parse().unwrap()),
            Opened::Native
        ));
        assert!(matches!(
            new_window_rule(
                from,
                &"http://127.0.0.1:7850/?repo=x&view=shell".parse().unwrap()
            ),
            Opened::Native
        ));
        assert!(matches!(
            new_window_rule(from, &"https://github.com/x/y".parse().unwrap()),
            Opened::Browser
        ));
        assert!(matches!(
            new_window_rule(from, &"file:///etc/hosts".parse().unwrap()),
            Opened::Refused
        ));
        assert!(matches!(
            new_window_rule(from, &"canopy://open".parse().unwrap()),
            Opened::Refused
        ));
    }

    #[test]
    fn a_popout_stays_on_mains_origin() {
        let main = Some("http://127.0.0.1:7850");
        assert!(popout_frame_ok(main, &"about:blank".parse().unwrap()));
        assert!(popout_frame_ok(
            main,
            &"http://127.0.0.1:7850/?view=shells".parse().unwrap()
        ));
        assert!(!popout_frame_ok(
            main,
            &"http://127.0.0.1:7851/".parse().unwrap()
        ));
        assert!(!popout_frame_ok(
            main,
            &"tauri://localhost/setup.html".parse().unwrap()
        ));
        assert!(!popout_frame_ok(
            None,
            &"http://127.0.0.1:7850/".parse().unwrap()
        ));
    }

    #[test]
    fn a_popout_is_on_mains_origin_only_with_a_web_page_there() {
        let main = "http://127.0.0.1:7850";
        let on = |url: &str| popout_on(main, Some(&url.parse().unwrap()));
        assert!(on("http://127.0.0.1:7850/?view=shells"));
        assert!(!on("http://127.0.0.1:7851/"));
        assert!(!on("about:blank"));
        assert!(!popout_on(main, None));
    }

    #[test]
    fn a_closed_port_does_not_answer() {
        assert!(!answers("http://127.0.0.1:1"));
    }
}
