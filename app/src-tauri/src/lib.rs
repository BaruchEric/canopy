pub mod addr;
pub mod bridge;
pub mod config;
pub mod notes;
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
    /// The pages' tokens. The lock keeps each read and write of an entry together.
    pub vault: Mutex<Box<dyn Vault>>,
    /// Which window asked for each notification key.
    pub note_windows: Mutex<notes::KeyWindows>,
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

/// Builds the app and runs it.
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            windows::focus_existing(app);
        }))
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
                vault: Mutex::new(tokens::vault_from_env()),
                note_windows: Mutex::new(notes::KeyWindows::default()),
            });
            let handle = app.handle().clone();
            for origin in &backends {
                windows::grant(&handle, origin);
            }
            tray::build(&handle)?;
            notes::start(&handle);
            #[cfg(debug_assertions)]
            windows::watch_ask_file(&handle);
            // Checking which backend answers can take seconds, so it runs off the main thread.
            std::thread::spawn(move || windows::start(&handle, &backends));
            Ok(())
        })
        .on_window_event(windows::on_window_event);

    #[cfg(debug_assertions)]
    let builder = builder.invoke_handler(tauri::generate_handler![
        screens::backend_add,
        screens::backend_list,
        screens::backend_remove,
        screens::backend_open,
        screens::offer_local,
        bridge::hello,
        bridge::token_set,
        bridge::token_remove,
        bridge::set_count,
        bridge::notify,
        bridge::notify_ask,
        bridge::notify_state,
        bridge::show_window,
        report,
    ]);
    #[cfg(not(debug_assertions))]
    let builder = builder.invoke_handler(tauri::generate_handler![
        screens::backend_add,
        screens::backend_list,
        screens::backend_remove,
        screens::backend_open,
        screens::offer_local,
        bridge::hello,
        bridge::token_set,
        bridge::token_remove,
        bridge::set_count,
        bridge::notify,
        bridge::notify_ask,
        bridge::notify_state,
        bridge::show_window,
    ]);

    builder
        .build(tauri::generate_context!())
        .expect("canopy failed to start")
        .run(on_run_event);
}

/// A click on the dock icon shows window `main`.
fn on_run_event(app: &tauri::AppHandle, event: tauri::RunEvent) {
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
fn report(app: tauri::AppHandle, window: tauri::WebviewWindow, text: String) -> Result<(), String> {
    bridge::caller_of(&app, &window)?;
    println!("APP-REPORT {text}");
    Ok(())
}
