//! The menu bar item: the count of what waits on the person, and a menu of the listed backends.
//! A phone has no menu bar. There `set_count` sets the badge on an iPhone's app icon, `pick`
//! does the backends row, and every other call does nothing.

use tauri::AppHandle;
#[cfg(desktop)]
use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
#[cfg(desktop)]
use tauri::tray::TrayIconBuilder;
#[cfg(desktop)]
use tauri::{Manager, Wry};

#[cfg(desktop)]
use crate::addr::origin_of;
use crate::windows;
#[cfg(desktop)]
use crate::{Shell, lock};

/// The tray item's id.
#[cfg(desktop)]
const TRAY: &str = "canopy";
#[cfg(desktop)]
const SHOW: &str = "show";
const BACKENDS: &str = "backends";
#[cfg(desktop)]
const QUIT: &str = "quit";
/// A backend row's id is this and the backend's origin.
const PICK: &str = "backend ";

/// The menu bar title for a count: none for 0, and "99+" above 99.
pub fn count_title(n: u32) -> Option<String> {
    match n {
        0 => None,
        1..=99 => Some(n.to_string()),
        _ => Some("99+".into()),
    }
}

/// The last count, for a menu row where the bar may not draw a title.
#[cfg(target_os = "linux")]
static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The words of the menu's first row. Most Linux bars draw an icon and leave its title out,
/// so there the row carries the count.
#[cfg(desktop)]
fn show_words() -> String {
    #[cfg(target_os = "linux")]
    if let Some(count) = count_title(COUNT.load(std::sync::atomic::Ordering::SeqCst)) {
        return format!("Show canopy ({count} waiting)");
    }
    "Show canopy".into()
}

/// The origin a backend row's menu id names.
pub fn picked(id: &str) -> Option<&str> {
    id.strip_prefix(PICK)
}

/// Puts the item in the menu bar with the template icon and the menu.
#[cfg(desktop)]
pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let icon = TrayIconBuilder::with_id(TRAY);
    #[cfg(target_os = "macos")]
    let icon = icon.icon_templated(tauri::include_image!("icons/tray.png"));
    // Only macOS colors a template icon to fit its bar. Elsewhere the black one is lost on a
    // dark bar, so the tray gets the app's own icon.
    #[cfg(not(target_os = "macos"))]
    let icon = icon.icon(tauri::include_image!("icons/32x32.png"));
    icon.tooltip("canopy")
        .menu(&menu(app)?)
        .show_menu_on_left_click(true)
        .on_menu_event(on_menu)
        .build(app)?;
    Ok(())
}

/// Builds the menu again, so its rows follow the list and the check follows window `main`.
#[cfg(desktop)]
pub fn refresh(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY) else {
        return;
    };
    match menu(app) {
        Ok(menu) => {
            let _ = tray.set_menu(Some(menu));
        }
        Err(err) => eprintln!("canopy could not build its menu: {err}"),
    }
}

/// Shows the count as the item's title and as the dock badge. The last count wins.
#[cfg(desktop)]
pub fn set_count(app: &AppHandle, n: u32) {
    let title = count_title(n);
    if let Some(tray) = app.tray_by_id(TRAY) {
        let _ = tray.set_title(title.as_deref());
    }
    // The dock badge belongs to the app, so any window sets it.
    if let Some(window) = app.webview_windows().into_values().next() {
        #[cfg(target_os = "macos")]
        let _ = window.set_badge_label(title.clone());
        #[cfg(not(target_os = "macos"))]
        let _ = window.set_badge_count((n > 0).then_some(i64::from(n)));
    }
    #[cfg(target_os = "linux")]
    {
        COUNT.store(n, std::sync::atomic::Ordering::SeqCst);
        refresh(app);
    }
    #[cfg(debug_assertions)]
    println!("APP-COUNT {n} title={}", title.as_deref().unwrap_or("none"));
}

/// Does what the menu row with this id does.
#[cfg(desktop)]
pub fn pick(app: &AppHandle, id: &str) {
    match id {
        SHOW => windows::show_main(app),
        BACKENDS => {
            if let Err(err) = windows::open_setup(app, "manage") {
                eprintln!("canopy could not open the setup screen: {err}");
            }
        }
        QUIT => app.exit(0),
        _ => {
            let Some(origin) = picked(id) else {
                return;
            };
            if !lock(&app.state::<Shell>().config).lists(origin) {
                return;
            }
            if let Err(err) = windows::open_main(app, origin) {
                eprintln!("canopy could not open {origin}: {err}");
            }
            // A check row checks or unchecks itself when clicked. The menu is drawn again
            // here, and once more when the page lands.
            refresh(app);
        }
    }
}

#[cfg(desktop)]
fn on_menu(app: &AppHandle, event: MenuEvent) {
    pick(app, event.id().as_ref());
}

#[cfg(desktop)]
fn menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let backends = lock(&app.state::<Shell>().config).backends.clone();
    let shown = app
        .get_webview_window("main")
        .and_then(|window| window.url().ok())
        .map(|url| origin_of(&url));
    let menu = Menu::new(app)?;
    menu.append(&MenuItem::with_id(
        app,
        SHOW,
        show_words(),
        true,
        None::<&str>,
    )?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    for origin in &backends {
        let checked = shown.as_deref() == Some(origin.as_str());
        menu.append(&CheckMenuItem::with_id(
            app,
            format!("{PICK}{origin}"),
            origin,
            true,
            checked,
            None::<&str>,
        )?)?;
    }
    if !backends.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    #[cfg(debug_assertions)]
    println!(
        "APP-MENU {}",
        backends
            .iter()
            .map(|origin| match shown.as_deref() == Some(origin.as_str()) {
                true => format!("[x] {origin}"),
                false => format!("[ ] {origin}"),
            })
            .collect::<Vec<_>>()
            .join(" | ")
    );
    menu.append(&MenuItem::with_id(
        app,
        BACKENDS,
        "Backends…",
        true,
        None::<&str>,
    )?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(
        app,
        QUIT,
        "Quit canopy",
        true,
        None::<&str>,
    )?)?;
    Ok(menu)
}

/// A phone has no menu bar item to build.
#[cfg(mobile)]
pub fn build(_app: &AppHandle) -> tauri::Result<()> {
    Ok(())
}

/// A phone has no menu to draw again.
#[cfg(mobile)]
pub fn refresh(_app: &AppHandle) {}

/// Shows the count as the badge on an iPhone's app icon, which iOS draws once the person
/// allowed notifications. The last count stays while iOS has the app suspended.
#[cfg(target_os = "ios")]
pub fn set_count(_app: &AppHandle, n: u32) {
    crate::notes::badge(n);
    #[cfg(debug_assertions)]
    println!("APP-COUNT {n}");
}

/// An Android app cannot set a count on its icon. The launcher draws one from the notices
/// themselves, so the shell there offers no `set_count` (`bridge::OFFERED`).
#[cfg(target_os = "android")]
pub fn set_count(_app: &AppHandle, _n: u32) {}

/// The one row a phone has: the backends screen.
#[cfg(mobile)]
pub fn pick(app: &AppHandle, id: &str) {
    if id == BACKENDS
        && let Err(err) = windows::open_setup(app, "manage")
    {
        eprintln!("canopy could not open the setup screen: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_shows_the_count_up_to_99() {
        assert_eq!(count_title(0), None);
        assert_eq!(count_title(3), Some("3".to_string()));
        assert_eq!(count_title(99), Some("99".to_string()));
        assert_eq!(count_title(100), Some("99+".to_string()));
    }

    #[test]
    fn a_backend_row_names_its_origin() {
        let id = format!("{PICK}http://127.0.0.1:7850");
        assert_eq!(picked(&id), Some("http://127.0.0.1:7850"));
        for other in [SHOW, BACKENDS, QUIT] {
            assert_eq!(picked(other), None);
        }
    }
}
