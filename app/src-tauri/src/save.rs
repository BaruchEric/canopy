//! Writes a file a page saves into the phone's Downloads, through `SavePlugin.kt`. Android's
//! web view does nothing with a link that has a download, and it does not tell the app the
//! name the page gave the file. So the page hands the shell the name and the bytes, in parts:
//! one message with a whole file of 200 MB would not fit the web view's memory.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};

static SAVE: OnceLock<PluginHandle<tauri::Wry>> = OnceLock::new();

/// Registers the Kotlin side. No page is granted its command.
pub fn plugin() -> TauriPlugin<tauri::Wry> {
    Builder::new("canopy-save")
        .setup(|_app, api| {
            let _ = SAVE.set(api.register_android_plugin("ca.beric.canopy", "SavePlugin")?);
            Ok(())
        })
        .build()
}

#[derive(Serialize)]
struct Part {
    id: Option<String>,
    name: String,
    part: String,
    last: bool,
}

#[derive(Deserialize)]
struct Written {
    id: String,
}

/// Writes one part and answers the file's id, which the next part names. Waits on the disk,
/// so call it off the main thread.
pub fn part(id: Option<String>, name: String, part: String, last: bool) -> Result<String, String> {
    SAVE.get()
        .ok_or("saving did not load")?
        .run_mobile_plugin::<Written>(
            "part",
            Part {
                id,
                name,
                part,
                last,
            },
        )
        .map(|written| written.id)
        .map_err(|err| err.to_string())
}
