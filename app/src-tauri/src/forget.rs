//! Clears what a removed backend's page kept in a phone's web view, its sign-in with it. A
//! desktop's shell keeps the sign-in itself and empties its own entry (`tokens.rs`).
//!
//! The systems clear a web view by site or all at once, and two backends on one machine, or
//! on one tailnet, are one site to them. So the app loads an empty page of its own under the
//! backend's address in a web view nobody sees, and that page clears its own origin and no
//! other. It asks the network for nothing, so the backend need not answer. A page loaded this
//! way may not touch service workers, which keep no sign-in: what one cached is cleared here.

/// The page. Its title says when it is done, and which part failed when one did.
const PAGE: &str = r"<!doctype html><title>clearing</title><script>
(async () => {
  const failed = [];
  const part = async (name, clear) => {
    try { await clear(); } catch (err) { failed.push(`${name} ${err?.name ?? err?.type ?? err}`); }
  };
  await part('storage', () => { localStorage.clear(); sessionStorage.clear(); });
  await part('databases', async () => {
    for (const db of await indexedDB.databases()) {
      await new Promise((done, failed) => {
        const gone = indexedDB.deleteDatabase(db.name);
        gone.onsuccess = done;
        gone.onerror = gone.onblocked = failed;
      });
    }
  });
  if (window.isSecureContext) {
    await part('caches', async () => { for (const name of await caches.keys()) await caches.delete(name); });
  }
  document.title = failed.length ? `failed: ${failed.join(', ')}` : 'cleared';
})();
</script>";

/// Clears the origin's storage, or says why not: which part failed, or that the web view
/// gave no answer within 10 seconds. Call it off the main thread, once no window shows the
/// origin.
pub fn origin(origin: &str) -> Result<(), String> {
    let said = system::clear(&format!("{origin}/"))?;
    if said == "cleared" { Ok(()) } else { Err(said) }
}

#[cfg(target_os = "ios")]
mod system {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;

    unsafe extern "C" {
        fn canopy_phone_forget(
            address: *const c_char,
            page: *const c_char,
            done: extern "C" fn(*mut c_void, *const c_char),
            to: *mut c_void,
        );
    }

    extern "C" fn done(to: *mut c_void, said: *const c_char) {
        // SAFETY: phone.m calls this once, with the pointer `clear` made from this box and a
        // C string that lives until this returns.
        let (tx, said) = unsafe {
            (
                Box::from_raw(to.cast::<Sender<String>>()),
                CStr::from_ptr(said),
            )
        };
        let _ = tx.send(said.to_string_lossy().into_owned());
    }

    pub fn clear(address: &str) -> Result<String, String> {
        let address = CString::new(address).map_err(|err| err.to_string())?;
        let page = CString::new(super::PAGE).map_err(|err| err.to_string())?;
        let (tx, rx) = channel::<String>();
        // SAFETY: phone.m copies both strings before it returns and calls `done` once.
        unsafe {
            canopy_phone_forget(
                address.as_ptr(),
                page.as_ptr(),
                done,
                Box::into_raw(Box::new(tx)).cast(),
            );
        }
        rx.recv_timeout(Duration::from_secs(12))
            .map_err(|err| err.to_string())
    }
}

#[cfg(target_os = "android")]
mod system {
    use std::sync::OnceLock;

    use serde::{Deserialize, Serialize};
    use tauri::plugin::{Builder, PluginHandle, TauriPlugin};

    /// The Kotlin side, `ForgetPlugin.kt`.
    static FORGET: OnceLock<PluginHandle<tauri::Wry>> = OnceLock::new();

    /// Registers the Kotlin side. No page is granted its command.
    pub fn plugin() -> TauriPlugin<tauri::Wry> {
        Builder::new("canopy-forget")
            .setup(|_app, api| {
                let _ = FORGET.set(api.register_android_plugin("ca.beric.canopy", "ForgetPlugin")?);
                Ok(())
            })
            .build()
    }

    #[derive(Serialize)]
    struct Clear<'a> {
        address: &'a str,
        page: &'a str,
    }

    #[derive(Deserialize)]
    struct Cleared {
        said: String,
    }

    pub fn clear(address: &str) -> Result<String, String> {
        let page = super::PAGE;
        FORGET
            .get()
            .ok_or("its plugin did not load")?
            .run_mobile_plugin::<Cleared>("clear", Clear { address, page })
            .map(|answer| answer.said)
            .map_err(|err| err.to_string())
    }
}

#[cfg(target_os = "android")]
pub use system::plugin;
