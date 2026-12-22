//! System notifications: on a Mac and an iPhone through the shell's own Objective-C file,
//! `notes.m`, and on Android through its own Kotlin plugin, `NotesPlugin.kt`.
//! On a Mac the calls reach the system only inside a `.app` bundle, because the
//! notification centre throws outside one. There, and on other systems, they answer denied
//! and do nothing.

use std::sync::OnceLock;

use tauri::AppHandle;

/// The permission has not been asked for yet.
pub const NOT_DETERMINED: i32 = 0;
/// The person or the system refused notifications.
pub const DENIED: i32 = 1;
/// Notifications may show.
pub const GRANTED: i32 = 2;

/// A permission number in the words of the browser's Notification.
pub fn word(state: i32) -> &'static str {
    match state {
        GRANTED => "granted",
        NOT_DETERMINED => "default",
        _ => "denied",
    }
}

/// True when the app runs from a bundle, read once. A phone runs an app no other way.
fn bundled() -> bool {
    static BUNDLED: OnceLock<bool> = OnceLock::new();
    cfg!(mobile) || *BUNDLED.get_or_init(crate::in_bundle)
}

/// The app the click callback hands its key to.
static APP: OnceLock<AppHandle> = OnceLock::new();

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod system {
    use std::ffi::{CStr, CString, c_char, c_int};

    use tauri::AppHandle;

    unsafe extern "C" {
        fn canopy_notes_state() -> c_int;
        fn canopy_notes_ask() -> c_int;
        fn canopy_notes_show(
            title: *const c_char,
            body: *const c_char,
            key: *const c_char,
            link: *const c_char,
        );
        fn canopy_notes_start(clicked: extern "C" fn(*const c_char, *const c_char));
        #[cfg(target_os = "ios")]
        fn canopy_notes_badge(count: c_int);
        #[cfg(debug_assertions)]
        fn canopy_notes_delivered(each: extern "C" fn(*const c_char, *const c_char));
    }

    /// A C string of the text, without the NUL bytes C cannot carry.
    fn c_text(text: &str) -> CString {
        CString::new(text.replace('\0', "")).unwrap_or_default()
    }

    pub fn state() -> i32 {
        // SAFETY: notes.m catches every Objective-C exception and takes no arguments here.
        unsafe { canopy_notes_state() }
    }

    pub fn ask() -> i32 {
        // SAFETY: as for `state`.
        unsafe { canopy_notes_ask() }
    }

    pub fn show(title: &str, body: &str, key: &str, link: &str) {
        let (title, body, key, link) = (c_text(title), c_text(body), c_text(key), c_text(link));
        // SAFETY: the four strings live until the call returns, and notes.m copies them.
        unsafe {
            canopy_notes_show(title.as_ptr(), body.as_ptr(), key.as_ptr(), link.as_ptr());
        }
    }

    #[cfg(target_os = "ios")]
    pub fn badge(n: u32) {
        // SAFETY: notes.m catches every Objective-C exception and takes only the number.
        unsafe { canopy_notes_badge(c_int::try_from(n).unwrap_or(c_int::MAX)) }
    }

    pub fn start(_app: &AppHandle) {
        // SAFETY: `clicked` is a plain function that lives as long as the program.
        unsafe { canopy_notes_start(clicked) }
    }

    /// The text of a C string notes.m passed, or none for NULL.
    ///
    /// # Safety
    /// `text` is NULL or a NUL-terminated string that lives for this call.
    unsafe fn text_of(text: *const c_char) -> Option<String> {
        if text.is_null() {
            return None;
        }
        // SAFETY: the caller's promise.
        let text = unsafe { CStr::from_ptr(text) };
        Some(text.to_string_lossy().into_owned())
    }

    /// Called by notes.m, on any thread, with the key and the link of a clicked notification.
    extern "C" fn clicked(key: *const c_char, link: *const c_char) {
        // SAFETY: notes.m passes NUL-terminated strings that live for this call.
        let (Some(key), Some(link)) = (unsafe { (text_of(key), text_of(link)) }) else {
            return;
        };
        // A panic must not unwind into Objective-C.
        let _ = std::panic::catch_unwind(|| super::clicked(&key, &link));
    }

    #[cfg(debug_assertions)]
    static DELIVERED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// The key and title of each notice the system still shows, as JSON.
    #[cfg(debug_assertions)]
    pub fn delivered() -> String {
        extern "C" fn each(key: *const c_char, title: *const c_char) {
            // SAFETY: as for `clicked`.
            if let (Some(key), Some(title)) = unsafe { (text_of(key), text_of(title)) } {
                crate::lock(&DELIVERED).push(format!("{key} {title}"));
            }
        }
        crate::lock(&DELIVERED).clear();
        // SAFETY: `each` is a plain function, called only until the call returns.
        unsafe { canopy_notes_delivered(each) };
        serde_json::to_string(&*crate::lock(&DELIVERED)).unwrap_or_default()
    }
}

#[cfg(target_os = "android")]
mod system {
    use std::sync::OnceLock;
    use std::sync::mpsc;
    use std::time::Duration;

    use serde::de::DeserializeOwned;
    use serde::{Deserialize, Serialize};
    use tauri::AppHandle;
    use tauri::ipc::{Channel, InvokeResponseBody};
    use tauri::plugin::{Builder, PluginHandle, TauriPlugin};

    /// The Kotlin side, `NotesPlugin.kt`.
    static NOTES: OnceLock<PluginHandle<tauri::Wry>> = OnceLock::new();

    /// Registers the Kotlin side. The plugin has no commands a page could call: `grant`
    /// gives pages the bridge's own commands and nothing else.
    pub fn plugin() -> TauriPlugin<tauri::Wry> {
        Builder::new("canopy-notes")
            .setup(|_app, api| {
                let _ = NOTES.set(api.register_android_plugin("ca.beric.canopy", "NotesPlugin")?);
                Ok(())
            })
            .build()
    }

    /// Runs one Kotlin command on a thread of its own and waits this long for its answer. A
    /// page's first hello reads the permission, and no page may wait on it for good.
    fn call<T>(command: &'static str, payload: impl Serialize, wait: Duration) -> Option<T>
    where
        T: DeserializeOwned + Send + 'static,
    {
        let notes = NOTES.get()?;
        let payload = serde_json::to_value(payload).ok()?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(notes.run_mobile_plugin::<T>(command, payload));
        });
        match rx.recv_timeout(wait).ok()? {
            Ok(answer) => Some(answer),
            Err(err) => {
                eprintln!("canopy's notifications did not answer {command}: {err}");
                None
            }
        }
    }

    #[derive(Deserialize)]
    struct State {
        state: i32,
    }

    pub fn state() -> i32 {
        call::<State>("state", (), Duration::from_secs(2)).map_or(super::DENIED, |s| s.state)
    }

    pub fn ask() -> i32 {
        call::<State>("ask", (), Duration::from_secs(300)).map_or_else(state, |s| s.state)
    }

    #[derive(Serialize)]
    struct Note<'a> {
        title: &'a str,
        body: &'a str,
        key: &'a str,
        link: &'a str,
    }

    pub fn show(title: &str, body: &str, key: &str, link: &str) {
        let note = Note {
            title,
            body,
            key,
            link,
        };
        let _ = call::<serde_json::Value>("show", note, Duration::from_secs(5));
    }

    #[derive(Serialize)]
    struct Clicks {
        handler: Channel,
    }

    #[derive(Deserialize)]
    struct Click {
        key: String,
        link: String,
    }

    /// Hands taps to the shell. Kotlin keeps a tap that started the app until this runs.
    pub fn start(_app: &AppHandle) {
        let handler = Channel::new(|event| {
            if let InvokeResponseBody::Json(json) = event
                && let Ok(click) = serde_json::from_str::<Click>(&json)
            {
                // Kotlin sends this on Android's main thread, which must not wait on the shell.
                std::thread::spawn(move || super::clicked(&click.key, &click.link));
            }
            Ok(())
        });
        std::thread::spawn(move || {
            let _ =
                call::<serde_json::Value>("clicks", Clicks { handler }, Duration::from_secs(20));
        });
    }

    /// The check reads Android's own list of notices with adb.
    #[cfg(debug_assertions)]
    pub fn delivered() -> String {
        "[]".into()
    }
}

#[cfg(target_os = "android")]
pub use system::plugin;

/// Puts a count on an iPhone's app icon, or takes it off at 0.
#[cfg(target_os = "ios")]
pub use system::badge;

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
mod system {
    use tauri::AppHandle;

    pub fn state() -> i32 {
        super::DENIED
    }
    pub fn ask() -> i32 {
        super::DENIED
    }
    pub fn show(_title: &str, _body: &str, _key: &str, _link: &str) {}
    pub fn start(_app: &AppHandle) {}
    #[cfg(debug_assertions)]
    pub fn delivered() -> String {
        "[]".into()
    }
}

/// A click on a notice, from any thread but Android's main one.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
fn clicked(key: &str, link: &str) {
    if let Some(app) = APP.get() {
        crate::bridge::note_clicked(app, key, link);
    }
}

/// The permission the system holds for the app. Never raises the prompt. Can wait 2 seconds.
pub fn state() -> i32 {
    if bundled() { system::state() } else { DENIED }
}

/// Asks the person to allow notifications, and answers the permission after. Can wait
/// 5 minutes for the answer, so call it off the main thread.
pub fn ask() -> i32 {
    if bundled() { system::ask() } else { DENIED }
}

/// Shows one notification. A newer one with the same key replaces the older one. A click
/// hands back the key and the link (`link::to`).
pub fn show(title: &str, body: &str, key: &str, link: &str) {
    if bundled() {
        system::show(title, body, key, link);
    }
}

/// The key and title of each notice the system still shows, as a JSON list of strings.
/// Debug builds only.
#[cfg(debug_assertions)]
pub fn delivered() -> String {
    if bundled() {
        system::delivered()
    } else {
        "[]".into()
    }
}

/// Hands clicks on the shell's notifications to `bridge::note_clicked`. Call it once, at startup.
pub fn start(app: &AppHandle) {
    if bundled() && APP.set(app.clone()).is_ok() {
        system::start(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_states_read_as_the_browser_says_them() {
        assert_eq!(word(NOT_DETERMINED), "default");
        assert_eq!(word(DENIED), "denied");
        assert_eq!(word(GRANTED), "granted");
        assert_eq!(word(7), "denied");
        assert_eq!(word(-1), "denied");
    }
}
