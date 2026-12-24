pub mod addr;
#[cfg(target_os = "android")]
mod bars;
pub mod bridge;
pub mod config;
#[cfg(mobile)]
mod forget;
pub mod frame;
pub mod gate;
pub mod link;
#[cfg(target_os = "linux")]
mod linux;
pub mod notes;
#[cfg(target_os = "android")]
mod old;
#[cfg(target_os = "android")]
mod push;
#[cfg(target_os = "android")]
mod save;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod saved;
pub mod screens;
pub mod tokens;
pub mod tray;
pub mod windows;

/// The shell's command names, shared with build.rs.
pub mod commands {
    include!("../commands.in");
}

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use tauri::Manager;
use tauri_plugin_deep_link::DeepLinkExt;

use config::Config;
use tokens::Vault;
use windows::Mark;

/// The state the shell keeps while it runs.
pub struct Shell {
    /// Where the backend list is saved.
    pub config_path: PathBuf,
    /// The backend list.
    pub config: Mutex<Config>,
    /// The origins granted a capability since the app started.
    pub granted: Mutex<HashSet<String>>,
    /// Each backend window's mark, by window label.
    pub marks: Mutex<HashMap<String, Mark>>,
    /// The sign-in at a backend's gate that the app offers or has started.
    pub gate: Mutex<Option<gate::Pending>>,
    /// The pages' tokens. The lock keeps each read and write of an entry together.
    pub vault: Mutex<Box<dyn Vault>>,
}

/// Locks a mutex, and keeps going when a thread panicked while holding it.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// True when the executable sits in a `.app` bundle's `Contents/MacOS` folder.
pub fn bundled(exe: &Path) -> bool {
    let Some(macos) = exe.parent() else {
        return false;
    };
    let Some(contents) = macos.parent() else {
        return false;
    };
    let Some(bundle) = contents.parent() else {
        return false;
    };
    macos.ends_with("MacOS")
        && contents.ends_with("Contents")
        && bundle.to_string_lossy().ends_with(".app")
}

/// True when the running app is a `.app` bundle. Notifications work only there.
pub fn in_bundle() -> bool {
    std::env::current_exe().is_ok_and(|exe| bundled(&exe))
}

/// Builds the app and runs it. On a phone this is the library's entry point.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // The crate may make its context only once, so whichever app runs takes this one.
    let context = tauri::generate_context!();
    #[cfg(target_os = "android")]
    if old::refuses() {
        old::run(context);
        return;
    }
    let builder = tauri::Builder::default();
    // A phone runs one copy of an app, so only a desktop needs the guard.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        windows::focus_existing(app);
    }));
    #[cfg(target_os = "android")]
    let builder = builder
        .plugin(notes::plugin())
        .plugin(forget::plugin())
        .plugin(push::plugin())
        .plugin(save::plugin())
        .plugin(bars::plugin());
    let builder = builder
        // Takes canopy:// links. No window is granted the plugin's commands.
        .plugin(tauri_plugin_deep_link::init())
        // The shell opens addresses from Rust only. The plugin's own click handler stays out of pages.
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .setup(|app| {
            #[cfg(dev)]
            windows::note_dev_url(app.config().build.dev_url.as_ref());
            let config_path = config_dir(app.handle())?.join("config.json");
            let config = Config::load(&config_path);
            let backends = config.backends.clone();
            app.manage(Shell {
                config_path,
                config: Mutex::new(config),
                granted: Mutex::new(HashSet::new()),
                marks: Mutex::new(HashMap::new()),
                gate: Mutex::new(None),
                vault: Mutex::new(tokens::vault_from_env()),
            });
            let handle = app.handle().clone();
            let links = handle.clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    link::arrived(&links, url.as_str());
                }
            });
            // A link that started the app may have come before the listener.
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                for url in urls {
                    link::arrived(&handle, url.as_str());
                }
            }
            for origin in &backends {
                windows::grant(&handle, origin);
            }
            #[cfg(target_os = "linux")]
            {
                linux::start(&handle);
                linux::take_links(&handle);
            }
            tray::build(&handle)?;
            notes::start(&handle);
            frame::start(&handle);
            #[cfg(debug_assertions)]
            windows::watch_ask_file(&handle);
            // A link that arrived meanwhile waits until the first window is placed.
            windows::launch(&handle, backends, link::started);
            Ok(())
        })
        .on_window_event(windows::on_window_event);

    #[cfg(target_os = "macos")]
    let builder = builder.on_page_load(|webview, payload| {
        if payload.event() == tauri::webview::PageLoadEvent::Finished {
            let _ = webview.with_webview(|view| {
                unsafe extern "C" {
                    fn canopy_zoom_attach(webview: *mut std::ffi::c_void);
                }
                // SAFETY: Tauri supplies a live WKWebView on the main thread.
                // zoom.m keeps only a weak reference and catches Objective-C exceptions.
                unsafe { canopy_zoom_attach(view.inner()) }
            });
        }
    });

    #[cfg(debug_assertions)]
    let builder = builder.invoke_handler(tauri::generate_handler![
        screens::backend_add,
        screens::backend_list,
        screens::backend_remove,
        screens::backend_open,
        screens::offer_local,
        screens::gate_open,
        bridge::hello,
        bridge::token_set,
        bridge::token_remove,
        bridge::set_count,
        bridge::notify,
        bridge::notify_ask,
        bridge::notify_state,
        bridge::show_window,
        bridge::show_backends,
        bridge::gate_sign_in,
        bridge::push_on,
        bridge::push_off,
        bridge::save_part,
        bridge::set_bars,
        report,
    ]);
    #[cfg(not(debug_assertions))]
    let builder = builder.invoke_handler(tauri::generate_handler![
        screens::backend_add,
        screens::backend_list,
        screens::backend_remove,
        screens::backend_open,
        screens::offer_local,
        screens::gate_open,
        bridge::hello,
        bridge::token_set,
        bridge::token_remove,
        bridge::set_count,
        bridge::notify,
        bridge::notify_ask,
        bridge::notify_state,
        bridge::show_window,
        bridge::show_backends,
        bridge::gate_sign_in,
        bridge::push_on,
        bridge::push_off,
        bridge::save_part,
        bridge::set_bars,
    ]);

    builder
        .build(context)
        .expect("canopy failed to start")
        .run(on_run_event);
}

/// A click on the dock icon shows window `main`.
///
/// On Android the back key can end the app, and Android hands an app opened again a moment
/// later to the same process while it lives. An ordinary exit takes a second or two and pulls
/// down what the system's drawing thread still uses, which crashed the app under the person who
/// had just opened it. So the process ends at once there, and Android starts a new one.
fn on_run_event(app: &tauri::AppHandle, event: tauri::RunEvent) {
    #[cfg(target_os = "android")]
    if let tauri::RunEvent::Exit = event {
        unsafe extern "C" {
            fn _exit(code: std::ffi::c_int) -> !;
        }
        // SAFETY: it takes only the number and does not return.
        unsafe { _exit(0) }
    }
    #[cfg(target_os = "macos")]
    if let tauri::RunEvent::Reopen { .. } = event {
        windows::show_main(app);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, event);
}

/// The folder that holds config.json. CANOPY_APP_CONFIG_DIR names another folder.
fn config_dir(app: &tauri::AppHandle) -> tauri::Result<PathBuf> {
    match std::env::var_os("CANOPY_APP_CONFIG_DIR") {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => app.path().app_config_dir(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::bundled;

    #[test]
    fn only_an_executable_in_a_bundles_macos_folder_is_bundled() {
        assert!(bundled(Path::new(
            "/Applications/canopy.app/Contents/MacOS/canopy-app"
        )));
        assert!(!bundled(Path::new(
            "/repo/app/src-tauri/target/debug/canopy-app"
        )));
        assert!(!bundled(Path::new(
            "/Applications/canopy/Contents/MacOS/canopy-app"
        )));
        assert!(!bundled(Path::new(
            "/Applications/canopy.app/Contents/Resources/canopy-app"
        )));
        assert!(!bundled(Path::new("/canopy-app")));
        assert!(!bundled(Path::new("canopy-app")));
    }
}

/// Prints a line a check script waits for. Debug builds only.
#[cfg(debug_assertions)]
#[tauri::command]
fn report(
    app: tauri::AppHandle,
    scope: tauri::ipc::CommandScope<bridge::Granted>,
    text: String,
) -> Result<(), String> {
    bridge::caller(&app, &scope)?;
    println!("APP-REPORT {text}");
    Ok(())
}
