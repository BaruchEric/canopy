//! What a Linux window needs beside what Tauri gives it: its page's only way to the shell, the
//! microphone, the zoom keys, and what closing the window means on a desktop with no tray.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gtk::gdk::ModifierType;
use gtk::gdk::keys::{Key, constants as keys};
use gtk::glib::Propagation;
use gtk::prelude::WidgetExt;
use tauri::webview::{PermissionKind, PermissionResponse};
use tauri::{AppHandle, Manager, WebviewWindow};
use webkit2gtk::{SettingsExt, UserContentManagerExt, WebViewExt};

use crate::Shell;

/// The page zoom's stops in percent, the same as in ui/src/surface.ts and zoom.m.
const STOPS: [u32; 11] = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200];
const NORMAL: usize = 5;

/// The stop every window shows.
static ZOOM: AtomicUsize = AtomicUsize::new(NORMAL);

/// How long the session bus gets to say whether a tray shows the app's icon.
const TRAY_LIMIT: Duration = Duration::from_secs(2);

/// Reads the zoom the person left. Call it once, before the first window.
pub fn start(app: &AppHandle) {
    let saved = std::fs::read_to_string(zoom_file(app)).unwrap_or_default();
    ZOOM.store(stop_of(&saved), Ordering::SeqCst);
}

fn zoom_file(app: &AppHandle) -> PathBuf {
    let shell = app.state::<Shell>();
    shell
        .config_path
        .parent()
        .unwrap_or(Path::new("."))
        .join("zoom")
}

/// The stop a saved percentage names. Anything else gives 100%.
fn stop_of(saved: &str) -> usize {
    saved
        .trim()
        .parse()
        .ok()
        .and_then(|percent: u32| STOPS.iter().position(|stop| *stop == percent))
        .unwrap_or(NORMAL)
}

/// What a key pressed with Ctrl does to the zoom: a step out or in, or 0 for back to 100%.
fn zoom_step(key: Key) -> Option<i32> {
    match key {
        keys::minus | keys::underscore | keys::KP_Subtract => Some(-1),
        keys::plus | keys::equal | keys::KP_Add => Some(1),
        keys::_0 | keys::KP_0 => Some(0),
        _ => None,
    }
}

/// The stop after a step from this one.
fn stepped(stop: usize, step: i32) -> usize {
    match step {
        0 => NORMAL,
        step if step < 0 => stop.saturating_sub(1),
        _ => (stop + 1).min(STOPS.len() - 1),
    }
}

/// Dresses a window that was just built. Call it on the main thread in the same turn as the
/// build, so no page in the window has run before it.
///
/// wry's message handler goes. A call that came through it is named by the window's address,
/// which is already the next page's while the old page still runs, so a page could call in the
/// name of the backend it is leaving for. Without the handler every call comes over Tauri's
/// custom protocol, whose `Origin` header WebKit writes from the page that asked. A frame from
/// another origin has the handler's name too, but never Tauri's key, which only the main frame
/// is given.
pub fn dress(window: &WebviewWindow) {
    let app = window.app_handle().clone();
    let popout = (window.label() != "main").then(|| window.clone());
    let _ = window.with_webview(move |view| {
        let view = view.inner();
        // When a page closes its window, wry takes the view away and leaves the window, which
        // then has no page to ask (`windows::watch_popouts`).
        if let Some(popout) = popout {
            view.connect_destroy(move |_| {
                let _ = popout.destroy();
            });
        }
        if let Some(manager) = view.user_content_manager() {
            manager.unregister_script_message_handler("ipc");
        }
        // WebKitGTK gives a page no microphone until the app says so.
        if let Some(settings) = WebViewExt::settings(&view) {
            settings.set_enable_media_stream(true);
        }
        view.set_zoom_level(f64::from(STOPS[ZOOM.load(Ordering::SeqCst)]) / 100.0);
        view.connect_key_press_event(move |_, event| {
            let state = event.state();
            if !state.contains(ModifierType::CONTROL_MASK)
                || state.intersects(ModifierType::MOD1_MASK | ModifierType::SUPER_MASK)
            {
                return Propagation::Proceed;
            }
            match zoom_step(event.keyval()) {
                Some(step) => {
                    zoom(&app, step);
                    Propagation::Stop
                }
                None => Propagation::Proceed,
            }
        });
    });
}

/// Steps the zoom of every window and keeps it for the next start.
fn zoom(app: &AppHandle, step: i32) {
    let stop = stepped(ZOOM.load(Ordering::SeqCst), step);
    ZOOM.store(stop, Ordering::SeqCst);
    let percent = STOPS[stop];
    for window in app.webview_windows().into_values() {
        let _ = window.with_webview(move |view| {
            view.inner().set_zoom_level(f64::from(percent) / 100.0);
        });
    }
    if let Err(err) = std::fs::write(zoom_file(app), percent.to_string()) {
        eprintln!("canopy could not keep the zoom: {err}");
    }
    #[cfg(debug_assertions)]
    println!("APP-ZOOM {percent}");
}

/// What a backend's page may use. Linux asks nobody for the microphone, as it asks for no
/// other desktop app, and WebKit holds a frame from another origin off it unless the page
/// lends it. For the screen WebKit goes through the desktop's portal, which asks the person
/// what to share. Everything else keeps WebKit's own answer, which is no.
pub fn permission(kind: PermissionKind) -> PermissionResponse {
    match kind {
        PermissionKind::Microphone | PermissionKind::DisplayCapture => PermissionResponse::Allow,
        _ => PermissionResponse::Default,
    }
}

/// Ends the app after its window closed on a desktop where nothing shows the tray icon. It
/// would run on with no window and no way to one. The question waits on the session bus, so
/// it runs on a thread of its own.
pub fn closed(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        if !tray_shown() {
            #[cfg(debug_assertions)]
            println!("APP-NO-TRAY");
            app.exit(0);
        }
    });
}

/// True when a tray is there to show icons.
fn tray_shown() -> bool {
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    let ask = || -> zbus::Result<bool> {
        let bus = zbus::blocking::connection::Builder::session()?
            .method_timeout(TRAY_LIMIT)
            .build()?;
        let watcher = zbus::blocking::Proxy::new(&bus, WATCHER, "/StatusNotifierWatcher", WATCHER)?;
        watcher.get_property("IsStatusNotifierHostRegistered")
    };
    ask().unwrap_or(false)
}

/// Runs in a page before its own scripts, in its main frame only. A navigation that starts
/// ends the calls under way, also one the app turns down, such as a link to another site.
/// Tauri then drops its protocol for good and turns to the message handler, which a Linux
/// window does not have. So a call that got no answer goes out again for up to 5 seconds.
pub const PATIENT: &str = r#"(() => {
  const real = window.fetch;
  const again = (args, left) =>
    real.apply(window, args).catch((err) => {
      if (left === 0) throw err;
      return new Promise((go) => setTimeout(go, 250)).then(() => again(args, left - 1));
    });
  window.fetch = function (...args) {
    const ours = typeof args[0] === "string" && args[0].startsWith("ipc://localhost/");
    return ours ? again(args, 20) : real.apply(this, args);
  };
})();"#;

/// The desktop file that hands `canopy://` links to the app.
const HANDLER: &str = "canopy-app-handler.desktop";

/// Makes this program the one that opens `canopy://` links. An AppImage is one file that
/// nothing installed, so it says so itself at each start, from wherever it is now.
///
/// The deep-link plugin can write such a file too, but it puts the program's path in quotes,
/// and `xdg-open` cannot read those on a desktop it has no opener for, Hyprland among them.
/// There a link, and the way back from a gate's sign-in, would open nothing.
pub fn take_links(app: &AppHandle) {
    // A debug build must not take the links from the installed app.
    if cfg!(debug_assertions) && std::env::var_os("CANOPY_APP_TAKE_LINKS").is_none() {
        return;
    }
    let app = app.clone();
    // It runs xdg-mime and waits for it.
    std::thread::spawn(move || {
        if let Err(err) = register(&app) {
            eprintln!("canopy could not take canopy:// links: {err}");
        }
    });
}

fn register(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let program = match app.env().appimage {
        Some(image) => PathBuf::from(image),
        None => std::env::current_exe()?,
    };
    let folder = app.path().data_dir()?.join("applications");
    let file = folder.join(HANDLER);
    let words = handler(&program.to_string_lossy());
    if std::fs::read_to_string(&file).is_ok_and(|now| now == words) {
        return Ok(());
    }
    std::fs::create_dir_all(&folder)?;
    std::fs::write(&file, words)?;
    // Some desktops look links up in a list that this command makes. It is not everywhere.
    let _ = outside("update-desktop-database").arg(&folder).status();
    let taken = outside("xdg-mime")
        .args(["default", HANDLER, "x-scheme-handler/canopy"])
        .status()?;
    if !taken.success() {
        // The next start tries again.
        let _ = std::fs::remove_file(&file);
        return Err(format!("xdg-mime ended with {taken}").into());
    }
    Ok(())
}

/// Opens an address in the person's browser. `xdg-open` can run for as long as the browser
/// does, so a thread waits for it.
pub fn open_url(url: &str) -> std::io::Result<()> {
    let mut opener = outside("xdg-open").arg(url).spawn()?;
    std::thread::spawn(move || opener.wait());
    Ok(())
}

/// A program of the system's, to be started as if no AppImage had started this app. The
/// AppImage puts its own folders in `LD_LIBRARY_PATH`, `PATH` and some twenty more, and a
/// browser that loads this app's older libraries does not start.
fn outside(program: &str) -> Command {
    let mut command = Command::new(program);
    if let Some(inside) = std::env::var_os("APPDIR").and_then(|dir| dir.into_string().ok()) {
        let vars = std::env::vars_os().filter_map(|(name, value)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        });
        for (name, value) in without(vars, &inside) {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        // The AppImage starts the app in its own folder.
        command.current_dir(std::env::var_os("HOME").unwrap_or("/".into()));
    }
    command
}

/// What to change in these variables so that none names the AppImage's folder: a new value, or
/// `None` for one that has nothing else in it.
fn without(
    vars: impl Iterator<Item = (String, String)>,
    inside: &str,
) -> Vec<(String, Option<String>)> {
    /// Set by the AppImage's start script to words of its own.
    const OWN: [&str; 3] = ["APPIMAGE", "GTK_THEME", "GST_REGISTRY_REUSE_PLUGIN_SCANNER"];
    vars.filter_map(|(name, value)| {
        if OWN.contains(&name.as_str()) {
            return Some((name, None));
        }
        if inside.is_empty() || !value.contains(inside) {
            return None;
        }
        let kept: Vec<&str> = value
            .split(':')
            .filter(|part| !part.is_empty() && !part.starts_with(inside))
            .collect();
        Some((name, (!kept.is_empty()).then(|| kept.join(":"))))
    })
    .collect()
}

/// The desktop file for a program at this path.
fn handler(program: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=canopy\nExec={} %u\nTerminal=false\n\
         MimeType=x-scheme-handler/canopy;\nNoDisplay=true\n",
        exec_word(program)
    )
}

/// A path as the first word of an `Exec` line. One of plain characters goes in as it is, and
/// any other in quotes with the escapes the desktop entry format asks for.
fn exec_word(path: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-+@:,".contains(c);
    if path.chars().all(plain) {
        return path.to_string();
    }
    let mut word = String::from("\"");
    for c in path.chars() {
        match c {
            // Escaped once for the quotes and once more for the file's own strings.
            '\\' => word.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                word.push_str(r"\\");
                word.push(c);
            }
            '%' => word.push_str("%%"),
            c => word.push(c),
        }
    }
    word.push('"');
    word
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_zoom_is_one_of_the_stops() {
        assert_eq!(STOPS[stop_of("125\n")], 125);
        for odd in ["", "101", "-50", "x"] {
            assert_eq!(STOPS[stop_of(odd)], 100);
        }
    }

    #[test]
    fn the_zoom_steps_and_stays_in_its_stops() {
        assert_eq!(STOPS[stepped(NORMAL, 1)], 110);
        assert_eq!(STOPS[stepped(NORMAL, -1)], 90);
        assert_eq!(stepped(0, -1), 0);
        assert_eq!(stepped(STOPS.len() - 1, 1), STOPS.len() - 1);
        assert_eq!(stepped(0, 0), NORMAL);
        assert_eq!(zoom_step(keys::equal), Some(1));
        assert_eq!(zoom_step(keys::minus), Some(-1));
        assert_eq!(zoom_step(keys::a), None);
    }

    #[test]
    fn a_plain_path_goes_into_the_desktop_file_without_quotes() {
        assert!(
            handler("/home/a/canopy_0.3.0_amd64.AppImage")
                .contains("\nExec=/home/a/canopy_0.3.0_amd64.AppImage %u\n")
        );
        assert_eq!(exec_word("/home/a b/canopy"), "\"/home/a b/canopy\"");
        assert_eq!(exec_word("/a$b"), r#""/a\\$b""#);
        assert_eq!(exec_word("/a%b"), "\"/a%%b\"");
    }

    #[test]
    fn a_page_gets_the_microphone_and_not_the_camera() {
        let gets = |kind| matches!(permission(kind), PermissionResponse::Allow);
        assert!(gets(PermissionKind::Microphone));
        assert!(!gets(PermissionKind::Camera));
        assert!(!gets(PermissionKind::Geolocation));
    }

    #[test]
    fn a_program_outside_gets_nothing_of_the_appimage() {
        let vars = [
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_c1/usr/lib/:/tmp/.mount_c1/lib/:",
            ),
            ("PATH", "/tmp/.mount_c1/usr/bin/:/usr/local/bin:/usr/bin"),
            ("XDG_DATA_DIRS", "/tmp/.mount_c1/usr/share:/usr/share:"),
            ("GTK_THEME", "Adwaita:light"),
            ("APPIMAGE", "/home/box/canopy.AppImage"),
            ("LANG", "C.UTF-8"),
        ];
        let vars = vars.map(|(name, value)| (name.to_string(), value.to_string()));
        let changed = without(vars.into_iter(), "/tmp/.mount_c1");
        let changed: Vec<_> = changed
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_deref()))
            .collect();
        assert_eq!(
            changed,
            [
                ("LD_LIBRARY_PATH", None),
                ("PATH", Some("/usr/local/bin:/usr/bin")),
                ("XDG_DATA_DIRS", Some("/usr/share")),
                ("GTK_THEME", None),
                ("APPIMAGE", None),
            ]
        );
    }
}
