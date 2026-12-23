//! Lets a page in the Mac app, the iPhone app and the Linux app save a file. WebKit drops a
//! download when the app has no handler for it.
//!
//! On the Mac the file goes into Downloads under the name the page gave it, as a browser does.
//! wry numbers a second file of the same name. WebKit shows nothing for a download, so the
//! dock's Downloads stack bounces when a file is done. An iPhone app has no such folder that
//! the person can see. There the file waits in the app's temporary folder while the system's
//! own sheet asks where to put it (`phone.m`). On Linux the file goes into Downloads as on the
//! Mac, and a notice says so.

use std::collections::HashMap;
#[cfg(not(target_os = "linux"))]
use std::ffi::{CString, c_char};
use std::path::PathBuf;
use std::sync::Mutex;

use tauri::webview::DownloadEvent;

use crate::lock;

#[cfg(not(target_os = "linux"))]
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
            #[cfg(target_os = "linux")]
            if let Err(err) = into_downloads(destination) {
                eprintln!("canopy could not make the Downloads folder: {err}");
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
            #[cfg(target_os = "linux")]
            if let Some(path) = path {
                tell(&path, success);
            }
            #[cfg(not(target_os = "linux"))]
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

/// wry puts a file into the working folder on a system that names no Downloads folder, as one
/// without `xdg-user-dirs` does. That is wherever the app was started from. The file goes to
/// Downloads in the home folder there.
#[cfg(target_os = "linux")]
fn into_downloads(destination: &mut PathBuf) -> std::io::Result<()> {
    let named = destination.parent().map(PathBuf::from);
    let started_in = std::env::current_dir().ok();
    if named.is_some() && named != started_in {
        return std::fs::create_dir_all(named.unwrap_or_default());
    }
    let (Some(home), Some(name)) = (std::env::home_dir(), destination.file_name()) else {
        return Ok(());
    };
    let folder = home.join("Downloads");
    std::fs::create_dir_all(&folder)?;
    let free = free_name(&folder, &name.to_string_lossy(), |path| path.exists());
    *destination = free;
    Ok(())
}

/// The first name of this file in the folder that nothing has, numbered as wry numbers one.
#[cfg(target_os = "linux")]
fn free_name(
    folder: &std::path::Path,
    name: &str,
    taken: impl Fn(&std::path::Path) -> bool,
) -> PathBuf {
    let (base, ext) = match name.split_once('.') {
        Some((base, ext)) => (base, format!(".{ext}")),
        None => (name, String::new()),
    };
    let mut path = folder.join(name);
    let mut n = 1;
    while taken(&path) {
        path = folder.join(format!("{base} ({n}){ext}"));
        n += 1;
    }
    path
}

/// Says where the file is. The notice waits on the session bus, so it goes from a thread.
#[cfg(target_os = "linux")]
fn tell(path: &std::path::Path, success: bool) {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let folder = path
        .parent()
        .and_then(|folder| folder.file_name())
        .unwrap_or_default();
    let (title, body) = if success {
        (
            format!("Saved {name}"),
            format!("It is in {}.", folder.to_string_lossy()),
        )
    } else {
        (format!("Could not save {name}"), String::new())
    };
    std::thread::spawn(move || crate::notes::show(&title, &body, &format!("saved:{name}"), ""));
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_second_file_of_a_name_gets_a_number() {
        let folder = std::path::Path::new("/d");
        let has = |names: &'static [&'static str]| {
            move |path: &std::path::Path| names.iter().any(|n| path == folder.join(n))
        };
        assert_eq!(
            free_name(folder, "a.tar.gz", has(&[])),
            folder.join("a.tar.gz")
        );
        assert_eq!(
            free_name(folder, "a.tar.gz", has(&["a.tar.gz"])),
            folder.join("a (1).tar.gz")
        );
        assert_eq!(
            free_name(folder, "a", has(&["a", "a (1)"])),
            folder.join("a (2)")
        );
    }
}
