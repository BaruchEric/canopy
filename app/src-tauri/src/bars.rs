//! Has Android's status bar and navigation bar follow the page in the window, whose theme the
//! person picks in canopy's own Settings, through `BarsPlugin.kt`. The app's own pages follow
//! the system's light or dark scheme, and the bars do too while one is up. An iPhone needs
//! none of this: `phone.m` paints its strips in the page's `theme-color`.

use std::sync::OnceLock;

use serde::Serialize;
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};

static BARS: OnceLock<PluginHandle<tauri::Wry>> = OnceLock::new();

/// Registers the Kotlin side. No page is granted its commands.
pub fn plugin() -> TauriPlugin<tauri::Wry> {
    Builder::new("canopy-bars")
        .setup(|_app, api| {
            let _ = BARS.set(api.register_android_plugin("ca.beric.canopy", "BarsPlugin")?);
            Ok(())
        })
        .build()
}

#[derive(Serialize)]
struct Page {
    dark: bool,
    color: u32,
}

/// Gives the bars the page's color, 0xRRGGBB, with light icons on a dark page. Call it off
/// the main thread, which Kotlin answers from.
pub fn page(dark: bool, color: u32) {
    call(
        "page",
        Page {
            dark,
            color: color & 0x00ff_ffff,
        },
    );
}

/// Gives the bars back to the system's scheme. Call it off the main thread.
pub fn system() {
    call("system", ());
}

fn call(command: &str, args: impl Serialize) {
    let Some(bars) = BARS.get() else { return };
    if let Err(err) = bars.run_mobile_plugin::<serde_json::Value>(command, args) {
        eprintln!("canopy could not color the system's bars: {err}");
    }
}
