//! Push to the Android app through Firebase (FR-093). Its Kotlin side is `PushPlugin.kt`,
//! which holds the phone's token, and `PushService.kt`, which shows a push with no Rust and
//! no page running. A build without `google-services.json` has no push, and its shell does
//! not name these commands to a page (`bridge::OFFERED`).

use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};

static PUSH: OnceLock<PluginHandle<tauri::Wry>> = OnceLock::new();

/// Registers the Kotlin side. No page can call it: `windows::grant` gives pages the bridge's
/// own commands and nothing else.
pub fn plugin() -> TauriPlugin<tauri::Wry> {
    Builder::new("canopy-push")
        .setup(|_app, api| {
            let _ = PUSH.set(api.register_android_plugin("ca.beric.canopy", "PushPlugin")?);
            Ok(())
        })
        .build()
}

#[derive(Serialize)]
struct Args {
    origin: String,
}

/// What a backend needs to push to this phone. The token lets nobody push without the
/// Firebase key, and it is still kept out of every log, so this has no Debug.
#[derive(Serialize, Deserialize)]
pub struct Target {
    pub token: String,
    pub page: String,
}

/// Runs one Kotlin command on a thread of its own. Google can take a while, or never answer
/// on a phone with no network.
fn call<T>(command: &'static str, origin: &str) -> Result<T, String>
where
    T: DeserializeOwned + Send + 'static,
{
    let push = PUSH.get().ok_or("push did not load")?;
    let args = Args {
        origin: origin.to_string(),
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(push.run_mobile_plugin::<T>(command, args));
    });
    rx.recv_timeout(Duration::from_secs(30))
        .map_err(|_| "Google did not answer in 30 seconds. Is the phone online?".to_string())?
        .map_err(|err| err.to_string())
}

/// Turns push on for a backend. Can wait 30 seconds, so call it off the main thread.
pub fn on(origin: &str) -> Result<Target, String> {
    call("on", origin)
}

/// Turns push off for a backend. The phone drops its pushes from the first moment, whatever
/// Google answers after. Can wait 30 seconds.
pub fn off(origin: &str) -> Result<(), String> {
    call::<serde_json::Value>("off", origin).map(drop)
}
