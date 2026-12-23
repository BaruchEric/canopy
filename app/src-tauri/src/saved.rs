//! Lets a page in the Mac app save a file, as a browser does: into Downloads, under the name
//! the page gave it. wry numbers a second file of the same name. WebKit shows nothing for a
//! download, so the dock's Downloads stack bounces when a file is done.

use std::collections::HashMap;
use std::ffi::{CString, c_char};
use std::path::PathBuf;
use std::sync::Mutex;

use tauri::webview::DownloadEvent;

use crate::lock;

unsafe extern "C" {
    fn canopy_saved(path: *const c_char);
}

/// Where each download under way goes, by its address. WebKit does not say it at the end.
static GOING: Mutex<Option<HashMap<String, PathBuf>>> = Mutex::new(None);

/// Takes every download, and tells the dock about each one that finished.
pub fn on_download(event: DownloadEvent<'_>) -> bool {
    match event {
        DownloadEvent::Requested { url, destination } => {
            lock(&GOING)
                .get_or_insert_default()
                .insert(url.into(), destination.clone());
        }
        DownloadEvent::Finished { url, success, .. } => {
            let path = lock(&GOING)
                .as_mut()
                .and_then(|going| going.remove(url.as_str()));
            if !success {
                eprintln!("canopy could not save a file");
            } else if let Some(path) =
                path.and_then(|path| CString::new(path.to_string_lossy().as_bytes()).ok())
            {
                // SAFETY: saved.m copies the string before it returns.
                unsafe { canopy_saved(path.as_ptr()) }
            }
        }
        _ => {}
    }
    true
}
