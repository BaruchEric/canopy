//! System notifications through the shell's own Objective-C file, `notes.m`.
//! The calls reach the system only inside a `.app` bundle, because the notification
//! centre throws outside one. Elsewhere, and on other systems, they answer denied and
//! do nothing.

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

/// True when the app runs from a bundle, read once.
fn bundled() -> bool {
    static BUNDLED: OnceLock<bool> = OnceLock::new();
    *BUNDLED.get_or_init(crate::in_bundle)
}

/// The app the click callback hands its key to.
static APP: OnceLock<AppHandle> = OnceLock::new();

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CStr, CString, c_char, c_int};

    unsafe extern "C" {
        fn canopy_notes_state() -> c_int;
        fn canopy_notes_ask() -> c_int;
        fn canopy_notes_show(title: *const c_char, body: *const c_char, key: *const c_char);
        fn canopy_notes_start(clicked: extern "C" fn(*const c_char));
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

    pub fn show(title: &str, body: &str, key: &str) {
        let (title, body, key) = (c_text(title), c_text(body), c_text(key));
        // SAFETY: the three strings live until the call returns, and notes.m copies them.
        unsafe { canopy_notes_show(title.as_ptr(), body.as_ptr(), key.as_ptr()) }
    }

    pub fn start() {
        // SAFETY: `clicked` is a plain function that lives as long as the program.
        unsafe { canopy_notes_start(clicked) }
    }

    /// Called by notes.m, on any thread, with the key of a clicked notification.
    extern "C" fn clicked(key: *const c_char) {
        if key.is_null() {
            return;
        }
        // SAFETY: notes.m passes a NUL-terminated string that lives for this call.
        let key = unsafe { CStr::from_ptr(key) }
            .to_string_lossy()
            .into_owned();
        // A panic must not unwind into Objective-C.
        let _ = std::panic::catch_unwind(|| {
            if let Some(app) = super::APP.get() {
                crate::bridge::note_clicked(app, &key);
            }
        });
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    pub fn state() -> i32 {
        super::DENIED
    }
    pub fn ask() -> i32 {
        super::DENIED
    }
    pub fn show(_title: &str, _body: &str, _key: &str) {}
    pub fn start() {}
}

/// The permission the system holds for the app. Never raises the prompt. Can wait 2 seconds.
pub fn state() -> i32 {
    if bundled() { mac::state() } else { DENIED }
}

/// Asks the person to allow notifications, and answers the permission after. Can wait
/// 5 minutes for the answer, so call it off the main thread.
pub fn ask() -> i32 {
    if bundled() { mac::ask() } else { DENIED }
}

/// Shows one notification. A newer one with the same key replaces the older one.
pub fn show(title: &str, body: &str, key: &str) {
    if bundled() {
        mac::show(title, body, key);
    }
}

/// Hands clicks on the shell's notifications to `bridge::note_clicked`. Call it once, at startup.
pub fn start(app: &AppHandle) {
    if bundled() && APP.set(app.clone()).is_ok() {
        mac::start();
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
