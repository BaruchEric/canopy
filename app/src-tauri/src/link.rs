//! Links that open the app: canopy://open?backend=<origin>&path=<path and query>.
//! Both values are URL-encoded. A good link sends window `main` to the backend's address.
//! The one other link, canopy://signed-in, brings a gate's sign-in back (`gate.rs`).

use std::sync::Mutex;

use tauri::{AppHandle, Manager};
use url::{Position, Url};

use crate::addr::origin_of;
use crate::{Shell, gate, lock, tray, windows};

/// Query keys that carry an invite, a token or a sign-in code. A link never carries them.
const SECRET_KEYS: [&str; 3] = ["join", "token", "code"];

/// Whether startup has placed its first window yet.
enum Startup {
    /// Startup is still running. The last link that arrived waits here.
    Running(Option<String>),
    Done,
}

static STARTUP: Mutex<Startup> = Mutex::new(Startup::Running(None));

/// Where a link sends window `main`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub origin: String,
    pub path: String,
}

impl Target {
    /// The address window `main` goes to.
    pub fn url(&self) -> String {
        format!("{}{}", self.origin, self.path)
    }
}

/// Why a link was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    Scheme,
    Action,
    UnknownBackend,
    BadPath,
    Secret,
    UnknownKey,
}

impl LinkError {
    /// The error's name for the log.
    pub fn name(&self) -> &'static str {
        match self {
            LinkError::Scheme => "not a canopy link",
            LinkError::Action => "unknown action",
            LinkError::UnknownBackend => "unknown backend",
            LinkError::BadPath => "bad path",
            LinkError::Secret => "secret in the path",
            LinkError::UnknownKey => "unknown key",
        }
    }
}

/// Reads a link against the listed origins. The backend must be a listed origin as written.
/// The path must start with one slash and stay on that origin. Its query may not carry a
/// key named join, token or code. The link itself carries no key but backend and path. With no
/// path, the link opens the backend's root.
pub fn parse(link: &str, listed: &[String]) -> Result<Target, LinkError> {
    let url = Url::parse(link).map_err(|_| LinkError::Scheme)?;
    if url.scheme() != "canopy" {
        return Err(LinkError::Scheme);
    }
    let plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    if !plain || url.host_str() != Some("open") || !matches!(url.path(), "" | "/") {
        return Err(LinkError::Action);
    }
    if url
        .query_pairs()
        .any(|(key, _)| key != "backend" && key != "path")
    {
        return Err(LinkError::UnknownKey);
    }
    let origin = only(&url, "backend", LinkError::UnknownBackend)?
        .filter(|backend| listed.contains(backend))
        .ok_or(LinkError::UnknownBackend)?;
    let path = only(&url, "path", LinkError::BadPath)?.unwrap_or_else(|| "/".to_string());
    target(origin, &path)
}

/// Reads a path on a listed origin.
fn target(origin: String, path: &str) -> Result<Target, LinkError> {
    // A second slash or a backslash would make the rest a host.
    let mut chars = path.chars();
    if chars.next() != Some('/') || matches!(chars.next(), Some('/' | '\\')) {
        return Err(LinkError::BadPath);
    }
    let base = Url::parse(&origin).map_err(|_| LinkError::UnknownBackend)?;
    let full = base.join(path).map_err(|_| LinkError::BadPath)?;
    if origin_of(&full) != origin || !full.username().is_empty() || full.password().is_some() {
        return Err(LinkError::BadPath);
    }
    if full
        .query_pairs()
        .any(|(key, _)| SECRET_KEYS.contains(&key.as_ref()))
    {
        return Err(LinkError::Secret);
    }
    Ok(Target {
        origin,
        path: full[Position::BeforePath..].to_string(),
    })
}

/// The longest path a link the shell writes carries, in characters.
const PATH_MAX: usize = 2000;

/// The link to a path on a listed origin, or to the backend's root when a link may not
/// carry that path.
pub fn to(origin: &str, path: Option<&str>) -> String {
    let path = path
        .filter(|path| path.chars().count() <= PATH_MAX)
        .and_then(|path| target(origin.to_string(), path).ok())
        .map_or_else(|| "/".to_string(), |target| target.path);
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("backend", origin)
        .append_pair("path", &path);
    format!("canopy://open?{}", query.finish())
}

/// The one value of a query key, or none. A key given twice is the error.
fn only(url: &Url, key: &str, twice: LinkError) -> Result<Option<String>, LinkError> {
    let mut values = url
        .query_pairs()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned());
    let first = values.next();
    if values.next().is_some() {
        return Err(twice);
    }
    Ok(first)
}

/// Takes a link the system handed the app. While startup runs, the link waits for `started`.
pub fn arrived(app: &AppHandle, link: &str) {
    if let Startup::Running(waiting) = &mut *lock(&STARTUP) {
        *waiting = Some(link.to_string());
        return;
    }
    // Android hands the app its link on the main thread, and a phone's web view tells its
    // address only to another thread: asked from the main thread it waits ten seconds for
    // itself, and its late answer panics (wry 0.58.2, android/main_pipe.rs). The link that
    // started the app can also arrive here once startup is over and before the window has
    // loaded anything, when the first page's own load would undo the link's.
    //
    // macOS hands it over on the main thread too, while Tauri tells its plugins of the event
    // and holds their lock. A new window needs that lock, so when `main` is gone, as while the
    // app shows a sign-in screen, building it there would stop the app for good.
    let (app, link) = (app.clone(), link.to_string());
    std::thread::spawn(move || {
        #[cfg(mobile)]
        windows::wait_for_first_page();
        follow(&app, &link);
    });
}

/// Marks startup done once it has placed its first window, and follows the link that waited.
pub fn started(app: &AppHandle) {
    let waiting = match std::mem::replace(&mut *lock(&STARTUP), Startup::Done) {
        Startup::Running(link) => link,
        Startup::Done => None,
    };
    if let Some(link) = waiting {
        // A link that started a phone's app waits for the first page, since the window has
        // no web view to send anywhere before it. Startup runs on a thread of its own.
        #[cfg(mobile)]
        windows::wait_for_first_page();
        follow(app, &link);
    }
}

/// Sends window `main` to a good link's address and shows it. A refused link is dropped
/// with one log line that names the error and nothing from the link.
fn follow(app: &AppHandle, link: &str) {
    if gate::is_return(link) {
        gate::returned(app, link);
        return;
    }
    let listed = lock(&app.state::<Shell>().config).backends.clone();
    let target = match parse(link, &listed) {
        Ok(target) => target,
        Err(err) => {
            eprintln!("canopy refused a link: {}", err.name());
            return;
        }
    };
    match windows::open_main(app, &target.url()) {
        Ok(window) => windows::show(app, &window),
        Err(err) => eprintln!("canopy could not open a link: {err}"),
    }
    tray::refresh(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed() -> Vec<String> {
        vec!["http://127.0.0.1:7850".to_string()]
    }

    #[test]
    fn a_view_on_a_listed_backend() {
        let listed = listed();
        let t = parse(
            "canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%3Fview%3Dshells",
            &listed,
        )
        .unwrap();
        assert_eq!(
            (t.origin.as_str(), t.path.as_str()),
            ("http://127.0.0.1:7850", "/?view=shells")
        );
        assert_eq!(
            parse(
                "canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850",
                &listed
            )
            .unwrap()
            .path,
            "/"
        );
    }

    #[test]
    fn a_link_the_shell_writes_reads_back_as_the_same_place() {
        let listed = listed();
        let back = |path: Option<&str>| parse(&to(&listed[0], path), &listed).unwrap().path;
        assert_eq!(
            back(Some("/?repo=mini%7C%2Fhome%2Fe%2Fa%20b&view=x")),
            "/?repo=mini%7C%2Fhome%2Fe%2Fa%20b&view=x"
        );
        assert_eq!(back(None), "/");
        // What a link may not carry is left out, and the link still opens the backend.
        let long = format!("/?repo={}", "a".repeat(PATH_MAX));
        for bad in [
            "//evil.example/",
            "/\\evil.example",
            "x",
            "",
            "/?token=t",
            &long,
        ] {
            assert_eq!(back(Some(bad)), "/", "{bad}");
        }
        assert_eq!(
            parse(&to("https://gone.example", Some("/")), &listed),
            Err(LinkError::UnknownBackend)
        );
    }

    #[test]
    fn everything_else_does_nothing() {
        let listed = listed();
        assert!(matches!(
            parse("https://x/open", &listed),
            Err(LinkError::Scheme)
        ));
        assert!(matches!(
            parse("canopy://run?cmd=ls", &listed),
            Err(LinkError::Action)
        ));
        assert!(matches!(
            parse("canopy://open?backend=https%3A%2F%2Fevil.example", &listed),
            Err(LinkError::UnknownBackend)
        ));
        assert!(matches!(
            parse(
                "canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%2Fevil.example",
                &listed
            ),
            Err(LinkError::BadPath)
        ));
        assert!(matches!(
            parse(
                "canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=https%3A%2F%2Fevil.example",
                &listed
            ),
            Err(LinkError::BadPath)
        ));
        assert!(matches!(
            parse(
                "canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%3Fjoin%3Dcnv_abc",
                &listed
            ),
            Err(LinkError::Secret)
        ));
        assert!(matches!(
            parse(
                "canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%3Ftoken%3Dabc",
                &listed
            ),
            Err(LinkError::Secret)
        ));
    }

    #[test]
    fn a_path_that_could_leave_the_origin_is_refused() {
        let listed = listed();
        let path = |p: &str| {
            parse(
                &format!("canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path={p}"),
                &listed,
            )
        };
        // A backslash reads as a slash in a web address, so this is //evil.example.
        assert_eq!(path("%2F%5Cevil.example"), Err(LinkError::BadPath));
        // Glued to the origin, this would make 127.0.0.1:7850 a user name on evil.example.
        assert_eq!(path("%40evil.example%2F"), Err(LinkError::BadPath));
        assert_eq!(path("view%3Dshells"), Err(LinkError::BadPath));
        // A web address drops a tab, so this is //evil.example too.
        assert_eq!(path("%2F%09%2Fevil.example"), Err(LinkError::BadPath));
        // After the first slash an @ is part of the path and stays on the origin.
        assert_eq!(
            path("%2F%40evil.example").map(|t| t.path),
            Ok("/@evil.example".to_string())
        );
    }

    #[test]
    fn a_code_in_the_query_is_a_secret() {
        let listed = listed();
        assert_eq!(
            parse(
                "canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%3Fview%3Dshells%26code%3D1",
                &listed
            ),
            Err(LinkError::Secret)
        );
    }

    #[test]
    fn the_backend_must_be_a_listed_origin_as_written() {
        let listed = listed();
        assert_eq!(
            parse("canopy://open", &listed),
            Err(LinkError::UnknownBackend)
        );
        assert_eq!(
            parse(
                "canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850%2F%3Fview%3Dshells",
                &listed
            ),
            Err(LinkError::UnknownBackend)
        );
    }

    #[test]
    fn a_key_other_than_backend_and_path_is_refused() {
        let listed = listed();
        for key in [
            "join=abc",
            "token=abc",
            "code=1",
            "view=shells",
            "path2=%2F",
        ] {
            let link = format!("canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&{key}");
            assert_eq!(parse(&link, &listed), Err(LinkError::UnknownKey), "{link}");
        }
    }

    #[test]
    fn only_the_open_action_is_read() {
        let listed = listed();
        for link in [
            "canopy:open?backend=http%3A%2F%2F127.0.0.1%3A7850",
            "canopy://open/more?backend=http%3A%2F%2F127.0.0.1%3A7850",
            "canopy://someone@open?backend=http%3A%2F%2F127.0.0.1%3A7850",
        ] {
            assert_eq!(parse(link, &listed), Err(LinkError::Action), "{link}");
        }
        assert_eq!(parse("not a link", &listed), Err(LinkError::Scheme));
    }
}
