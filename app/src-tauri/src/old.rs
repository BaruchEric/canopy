//! The app a phone gets when its web view cannot tell the app which frame sent a message.
//!
//! On such a web view wry names the main frame as the sender of every frame's message, so
//! Tauri's permission check would let a frame from another origin inside a backend's page
//! call the app's commands. This app has no plugins and no commands, and its one window
//! shows only the app's own page that says why canopy will not run.

use tauri::{WebviewUrl, WebviewWindowBuilder};

use crate::windows;

/// MainActivity sets this variable before the app starts when the web view is too old.
const OLD_WEBVIEW: &str = "CANOPY_APP_OLD_WEBVIEW";

/// True when MainActivity found that the web view cannot name the frame behind a message.
pub fn refuses() -> bool {
    std::env::var_os(OLD_WEBVIEW).is_some()
}

/// Runs the refusing app on the context the normal app would have used.
pub fn run(context: tauri::Context<tauri::Wry>) {
    eprintln!("canopy refused to start: this web view cannot tell which frame sent a message");
    tauri::Builder::default()
        .setup(|app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("old.html".into()))
                .title("canopy")
                .on_navigation(windows::own_page)
                .build()?;
            Ok(())
        })
        .build(context)
        .expect("canopy failed to start")
        .run(|_, _| {});
}
