//! Lets a page in the Mac app and the iPhone app save a file. WebKit drops a download when the
//! app has no handler for it.
//!
//! On the Mac the file goes into Downloads under the name the page gave it, as a browser does.
//! wry numbers a second file of the same name. WebKit shows nothing for a download, so the
//! dock's Downloads stack bounces when a file is done. An iPhone app has no such folder that
//! the person can see. There the file waits in the app's temporary folder while the system's
//! own sheet asks where to put it (`phone.m`).

use std::collections::HashMap;
use std::ffi::{CString, c_char};
use std::path::PathBuf;
use std::sync::Mutex;

use tauri::webview::DownloadEvent;

use crate::lock;

unsafe extern "C" {
    #[cfg(target_os = "macos")]
    fn canopy_saved(path: *const c_char);
    #[cfg(target_os = "ios")]
    fn canopy_phone_save(path: *const c_char);
}

/// Where each download under way goes, by its address. WebKit does not say it at the end.
static GOING: Mutex<Option<HashMap<String, PathBuf>>> = Mutex::new(None);

/// Takes every download, and tells the system about each one that finished.
pub fn on_download(event: DownloadEvent<'_>) -> bool {
    match event {
        DownloadEvent::Requested { url, destination } => {
            #[cfg(target_os = "ios")]
            if let Err(err) = wait_aside(destination) {
                eprintln!("canopy could not make room for a file: {err}");
                return false;
            }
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
                // SAFETY: both copy the string before they return.
                #[cfg(target_os = "macos")]
                unsafe {
                    canopy_saved(path.as_ptr())
                }
                #[cfg(target_os = "ios")]
                unsafe {
                    canopy_phone_save(path.as_ptr())
                }
            }
        }
        _ => {}
    }
    true
}

/// Moves a download's place into a new folder of its own in the app's temporary folder, so the
/// file keeps the name the page gave it. `phone.m` takes the folder away after the sheet.
#[cfg(target_os = "ios")]
fn wait_aside(destination: &mut PathBuf) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = destination
        .file_name()
        .map_or_else(|| "file".into(), |name| name.to_owned());
    let turn = NEXT.fetch_add(1, Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("saved-{}-{turn}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    *destination = folder.join(name);
    Ok(())
}
