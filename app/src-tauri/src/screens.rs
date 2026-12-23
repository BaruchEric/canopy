//! The commands the setup screen calls. Each one refuses a call from any window but `setup`,
//! or on a phone from window `main` while it shows anything but the app's own pages.

use std::collections::BTreeMap;

use serde::Serialize;
use tauri::{AppHandle, Manager, WebviewWindow};
use url::Url;

use crate::addr::{AddrError, origin_of, parse_entered};
use crate::bridge::with_vault;
use crate::windows::{self, answers};
use crate::{Shell, gate, lock, tray};

/// The address of this Mac's own canopy.
const LOCAL: &str = "http://127.0.0.1:7850";

const NOT_SETUP: &str = "Only the setup screen may do that.";
const NOT_LISTED: &str = "That backend is not in the list.";
const NOT_SAVED: &str = "canopy could not save its backend list.";
const NO_ANSWER: &str = "That address did not answer.";

/// One listed backend, and whether it answered just now.
#[derive(Debug, Clone, Serialize)]
pub struct BackendRow {
    pub origin: String,
    pub answers: bool,
}

/// Lists an address, lets its pages call the bridge, and opens it. An address that does not
/// answer is not listed, and the setup screen stays open with the reason.
#[tauri::command]
pub async fn backend_add(
    app: AppHandle,
    window: WebviewWindow,
    input: String,
) -> Result<(), String> {
    from_setup(&window)?;
    let entered = parse_entered(&input).map_err(|err| err.words().to_string())?;
    let origin = entered.origin.clone();
    let answered = tauri::async_runtime::spawn_blocking(move || answers(&origin))
        .await
        .map_err(|err| err.to_string())?;
    if !answered {
        return Err(NO_ANSWER.into());
    }
    {
        let shell = app.state::<Shell>();
        let mut config = lock(&shell.config);
        if config.add(&entered.origin) && config.save(&shell.config_path).is_err() {
            config.remove(&entered.origin);
            return Err(NOT_SAVED.into());
        }
    }
    windows::grant(&app, &entered.origin);
    tray::refresh(&app);
    let target = entered.invite.as_deref().unwrap_or(&entered.origin);
    show_main(&app, &window, target)
}

/// The listed backends, each checked for an answer at the same time.
#[tauri::command]
pub async fn backend_list(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<Vec<BackendRow>, String> {
    from_setup(&window)?;
    let backends = lock(&app.state::<Shell>().config).backends.clone();
    let rows = tauri::async_runtime::spawn_blocking(move || {
        std::thread::scope(|scope| {
            let checks: Vec<_> = backends
                .into_iter()
                .map(|origin| {
                    scope.spawn(move || BackendRow {
                        answers: answers(&origin),
                        origin,
                    })
                })
                .collect();
            checks
                .into_iter()
                .filter_map(|check| check.join().ok())
                .collect()
        })
    });
    rows.await.map_err(|err| err.to_string())
}

/// Drops a backend from the list and clears its tokens. Window `main` leaves it for the
/// first other listed backend that answers, or closes. The setup screen stays open.
/// A capability already granted stays until the app restarts, and `bridge::caller_from` refuses it.
#[tauri::command]
pub async fn backend_remove(
    app: AppHandle,
    window: WebviewWindow,
    origin: String,
) -> Result<(), String> {
    from_setup(&window)?;
    let origin = origin_from(&origin)?;
    {
        let shell = app.state::<Shell>();
        let mut config = lock(&shell.config);
        if config.remove(&origin) && config.save(&shell.config_path).is_err() {
            config.add(&origin);
            return Err(NOT_SAVED.into());
        }
    }
    gate::forget(&app, &origin);
    let (handle, gone) = (app.clone(), origin.clone());
    let _ = tauri::async_runtime::spawn_blocking(move || {
        windows::after_remove(&handle, &gone);
        // Its pushes stop too. Google may take its time over the token, so nothing waits.
        #[cfg(target_os = "android")]
        {
            let gone = gone.clone();
            std::thread::spawn(move || crate::push::off(&gone));
        }
        // A phone's page keeps its own sign-in, and it goes with the backend.
        #[cfg(mobile)]
        if let Err(why) = crate::forget::origin(&gone) {
            eprintln!("canopy could not clear what a removed backend's page kept: {why}");
        }
    })
    .await;
    // A vault that fails does not undo the removal. Its entry stays behind.
    let _ = with_vault(&app, move |v| {
        v.write(&origin, &BTreeMap::new())
            .map_err(|err| err.to_string())
    })
    .await;
    Ok(())
}

/// Opens a listed backend in window `main` and closes the setup screen.
#[tauri::command]
pub async fn backend_open(
    app: AppHandle,
    window: WebviewWindow,
    origin: String,
) -> Result<(), String> {
    from_setup(&window)?;
    let origin = origin_from(&origin)?;
    if !lock(&app.state::<Shell>().config).lists(&origin) {
        return Err(NOT_LISTED.into());
    }
    show_main(&app, &window, &origin)
}

/// True on macOS when this Mac's canopy answers and is not listed yet.
#[tauri::command]
pub async fn offer_local(app: AppHandle, window: WebviewWindow) -> Result<bool, String> {
    from_setup(&window)?;
    if !cfg!(target_os = "macos") || lock(&app.state::<Shell>().config).lists(LOCAL) {
        return Ok(false);
    }
    tauri::async_runtime::spawn_blocking(|| answers(LOCAL))
        .await
        .map_err(|err| err.to_string())
}

/// Opens the gate's sign-in in the system browser, for the backend the screen names.
#[tauri::command]
pub async fn gate_open(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    from_setup(&window)?;
    gate::open(&app)
}

/// The setup screen is window `setup` on a desktop. A phone has one window, `main`, and the
/// setup screen is that window while it shows one of the app's own pages.
fn from_setup(window: &WebviewWindow) -> Result<(), String> {
    #[cfg(desktop)]
    let ok = window.label() == "setup";
    #[cfg(mobile)]
    let ok = window.label() == "main" && window.url().is_ok_and(|url| windows::own_page(&url));
    if ok { Ok(()) } else { Err(NOT_SETUP.into()) }
}

fn origin_from(text: &str) -> Result<String, String> {
    Url::parse(text)
        .map(|url| origin_of(&url))
        .map_err(|_| AddrError::NotUrl.words().to_string())
}

fn show_main(app: &AppHandle, setup: &WebviewWindow, url: &str) -> Result<(), String> {
    windows::open_main(app, url).map_err(|err| err.to_string())?;
    // On a phone the setup screen was window `main` itself, which has just left it.
    #[cfg(desktop)]
    setup.close().map_err(|err| err.to_string())?;
    #[cfg(mobile)]
    let _ = setup;
    Ok(())
}
