//! Signing in at a gate that stands in front of a backend. The gate's own page cannot do it
//! in a web view: Google refuses one, and an emailed link opens in the browser. So the shell
//! sends the person to the gate in the system browser, with a challenge. The browser comes
//! back through a `canopy://signed-in` link with a code, and window `main` takes the code and
//! the secret behind the challenge to the gate, which sets a session there and sends the
//! window on to the backend.
//!
//! The shell names no gate itself. The gate's sign-in address carries `handoff`, the path the
//! app starts at, and `next`, the backend's address the window was on its way to. The gate's
//! half is in the homelab's beric-gate, `src/app-handoff.ts`.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};
use url::{Host, Url};

use crate::addr::origin_of;
use crate::{Shell, lock, windows};

/// The host of the link the gate sends the browser to: `canopy://signed-in?code=<code>`.
const RETURN: &str = "signed-in";

/// A sign-in the shell offers or has started. It holds the secret, and `target` can hold an
/// invite code, so it has no Debug and nothing logs it.
#[derive(Clone, PartialEq, Eq)]
pub struct Pending {
    /// Where the gate starts an app's sign-in.
    start: Url,
    /// The listed backend it is for.
    origin: String,
    /// Where window `main` goes once it is signed in.
    target: Url,
    /// The secret behind the challenge, made when the person first opens the browser.
    secret: Option<String>,
    /// The address that redeems the code, once one came back.
    redeem: Option<Url>,
}

/// Where the gate starts an app's sign-in, from its sign-in address: the `handoff` path on
/// that address's own origin. None for any other page.
pub fn start_of(login: &Url) -> Option<Url> {
    let plain =
        login.scheme() == "https" && login.username().is_empty() && login.password().is_none();
    if !plain {
        return None;
    }
    let path = only(login, "handoff")?;
    let start = login.join(&path).ok()?;
    // The path must come back as it went in: no other host, no query and no fragment.
    (path.starts_with('/') && start.path() == path && origin_of(&start) == origin_of(login))
        .then_some(start)
}

/// True when a gate on this host can keep a session for the backend: the same host, or a
/// name beside, above or below the backend's. A session is a cookie, and it reaches no
/// further. A page elsewhere that only looks like a gate is not offered to the person.
pub fn guards(gate: &Url, backend: &Url) -> bool {
    let (Some(gate_host), Some(host)) = (gate.host(), backend.host()) else {
        return false;
    };
    if gate_host == host {
        return true;
    }
    let (Host::Domain(gate), Host::Domain(host)) = (gate_host, host) else {
        return false;
    };
    let under = |parent: &str| {
        gate == parent
            || gate
                .strip_suffix(parent)
                .is_some_and(|rest| rest.ends_with('.'))
    };
    // The parent must have a dot of its own, or it would be a whole ending such as `com`.
    under(host)
        || host
            .split_once('.')
            .is_some_and(|(_, parent)| parent.contains('.') && under(parent))
}

/// The sign-in a gate asks for, from the address it sent a window to: one that says where an
/// app starts and was on its way to a listed https backend.
pub fn turned_away(url: &Url, listed: impl Fn(&str) -> bool) -> Option<Pending> {
    let start = start_of(url)?;
    let target = Url::parse(&only(url, "next")?).ok()?;
    let origin = origin_of(&target);
    let ok = target.scheme() == "https" && listed(&origin) && guards(&start, &target);
    ok.then_some(Pending {
        start,
        origin,
        target,
        secret: None,
        redeem: None,
    })
}

/// The one value of a query key. None when it is missing or given twice.
fn only(url: &Url, key: &str) -> Option<String> {
    let mut values = url.query_pairs().filter(|(k, _)| k == key);
    let first = values.next()?.1.into_owned();
    values.next().is_none().then_some(first)
}

impl Pending {
    /// The address the system browser opens. It names the backend by its origin alone, so an
    /// invite code in the target stays in the app.
    fn browser(&self, secret: &str) -> Url {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(secret));
        let mut url = self.start.clone();
        url.query_pairs_mut()
            .append_pair("challenge", &challenge)
            .append_pair("next", &format!("{}/", self.origin));
        url
    }

    /// The address window `main` loads to trade a code for a session.
    fn redeem(&self, code: &str) -> Option<Url> {
        let secret = self.secret.as_deref()?;
        let mut url = self.start.clone();
        url.path_segments_mut().ok()?.push("redeem");
        url.query_pairs_mut()
            .append_pair("code", code)
            .append_pair("secret", secret)
            .append_pair("next", self.target.as_str());
        Some(url)
    }
}

/// True for the link a gate sends the browser back with.
pub fn is_return(link: &str) -> bool {
    Url::parse(link).is_ok_and(|url| url.scheme() == "canopy" && url.host_str() == Some(RETURN))
}

/// The code in that link, which carries nothing else.
fn code_of(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    let bare = is_return(link)
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(url.path(), "" | "/")
        && url.query_pairs().count() == 1;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    only(&url, "code")
        .filter(|code| bare && (20..=200).contains(&code.len()) && code.chars().all(plain))
}

/// 32 random bytes from the system.
fn secret() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| err.to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Keeps a sign-in, and says whether the one before it was tried and did not hold. A browser
/// page already open for the same backend stays good: its secret is kept until a code uses it.
fn keep(slot: &mut Option<Pending>, mut new: Pending) -> bool {
    let before = slot.take();
    let failed = before.as_ref().is_some_and(|p| p.redeem.is_some());
    if let Some(old) = before
        && !failed
        && old.start == new.start
        && old.origin == new.origin
    {
        new.secret = old.secret;
    }
    *slot = Some(new);
    failed
}

/// Offers the sign-in on the app's own screen when a gate sent a window to its sign-in page.
/// False when the address is no such page. The window that was turned away shows the gate's
/// page by now, so it goes: a phone's one window goes to the screen instead. When a popout
/// was turned away, `main` still has its page and keeps it, and comes back to it.
pub fn offer(app: &AppHandle, window: &tauri::WebviewWindow, url: &Url) -> bool {
    let shell = app.state::<Shell>();
    let Some(mut pending) = turned_away(url, |origin| lock(&shell.config).lists(origin)) else {
        return false;
    };
    let (app, window) = (app.clone(), window.clone());
    // Opening a window from inside a web view's callback would re-enter the web view.
    tauri::async_runtime::spawn(async move {
        if window.label() != "main" {
            pending.target = main_at(&app, &pending.origin).unwrap_or(pending.target);
        }
        let host = pending.target.host_str().unwrap_or_default().to_string();
        let again = keep(&mut lock(&app.state::<Shell>().gate), pending);
        show_offer(&app, &host, again);
        // destroy, not close: a close request on `main` only hides it.
        #[cfg(desktop)]
        let _ = window.destroy();
    });
    true
}

/// Shows the app's own sign-in screen. `again` says the last try did not hold.
fn show_offer(app: &AppHandle, host: &str, again: bool) {
    let why = if again { "signin-again" } else { "signin" };
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("why", why)
        .append_pair("host", host)
        .finish();
    if let Err(err) = windows::turn_to_setup(app, &query) {
        eprintln!("canopy could not open the sign-in screen: {err}");
    }
}

/// The address window `main` is on, when it is on this origin.
fn main_at(app: &AppHandle, origin: &str) -> Option<Url> {
    let url = app.get_webview_window("main")?.url().ok()?;
    (origin_of(&url) == origin).then_some(url)
}

/// Opens the gate's sign-in for the kept sign-in in the system browser.
pub fn open(app: &AppHandle) -> Result<(), String> {
    let url = {
        let shell = app.state::<Shell>();
        let mut slot = lock(&shell.gate);
        let pending = slot.as_mut().ok_or("There is no sign-in to open.")?;
        let secret = match &pending.secret {
            Some(secret) => secret.clone(),
            None => pending.secret.insert(secret()?).clone(),
        };
        pending.browser(&secret)
    };
    windows::browse(app, &url)
}

/// A backend's page asked for the sign-in a gate's answer named. The gate may stand in front
/// of another backend than the page's own. Its session covers both when they are neighbours,
/// so `main` comes back to the page that asked. Only the place to start is read from `login`.
pub fn from_page(app: &AppHandle, page: &str, login: &str) -> Result<(), String> {
    const NO: &str = "this app cannot sign in there";
    let login = Url::parse(login).map_err(|_| NO)?;
    let start = start_of(&login).ok_or(NO)?;
    let own = Url::parse(page).map_err(|_| NO)?;
    if own.scheme() != "https" || !guards(&start, &own) {
        return Err(NO.into());
    }
    let pending = Pending {
        start,
        origin: page.to_string(),
        target: main_at(app, page).unwrap_or(own),
        secret: None,
        redeem: None,
    };
    keep(&mut lock(&app.state::<Shell>().gate), pending);
    open(app)
}

/// Takes the link a gate sent the browser back with. Window `main` redeems its code. A code
/// for a sign-in this run of the app did not start is dropped, as when the system ended the
/// app while the browser was in front: the app then starts as always and offers the sign-in.
pub fn returned(app: &AppHandle, link: &str) {
    let url = {
        let shell = app.state::<Shell>();
        let mut slot = lock(&shell.gate);
        slot.as_mut().filter(|p| p.redeem.is_none()).and_then(|p| {
            p.redeem = p.redeem(&code_of(link)?);
            p.redeem.clone()
        })
    };
    let Some(url) = url else {
        eprintln!("canopy dropped a sign-in it did not start");
        #[cfg(desktop)]
        windows::focus_existing(app);
        return;
    };
    match windows::open_main(app, url.as_str()) {
        Ok(window) => windows::show(app, &window),
        // The error can name the address, which holds the secret.
        Err(_) => eprintln!("canopy could not open the gate's answer"),
    }
    #[cfg(desktop)]
    if let Some(setup) = app.get_webview_window("setup") {
        let _ = setup.close();
    }
}

/// True for the one address that redeems the code that came back. `main` may load it.
pub fn redeeming(app: &AppHandle, url: &Url) -> bool {
    lock(&app.state::<Shell>().gate)
        .as_ref()
        .is_some_and(|p| p.redeem.as_ref() == Some(url))
}

/// Window `main` finished a page. On a listed page a redeemed sign-in is over. The redeem
/// address itself always sends the window on, so a window still there after a second got an
/// error from the gate, and the app offers the sign-in again.
pub fn finished(app: &AppHandle, window: &tauri::WebviewWindow, url: &Url) {
    if !redeeming(app, url) {
        let shell = app.state::<Shell>();
        let mut slot = lock(&shell.gate);
        if slot
            .as_ref()
            .is_some_and(|p| p.redeem.is_some() && p.origin == origin_of(url))
        {
            *slot = None;
        }
        return;
    }
    let (app, window, url) = (app.clone(), window.clone(), url.clone());
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if !redeeming(&app, &url) || !window.url().is_ok_and(|now| now == url) {
            return;
        }
        let host = {
            let shell = app.state::<Shell>();
            let mut slot = lock(&shell.gate);
            let Some(pending) = slot.as_mut() else { return };
            (pending.secret, pending.redeem) = (None, None);
            pending.target.host_str().unwrap_or_default().to_string()
        };
        show_offer(&app, &host, true);
        #[cfg(desktop)]
        let _ = window.destroy();
    });
}

/// Drops a sign-in for a backend that left the list.
pub fn forget(app: &AppHandle, origin: &str) {
    let shell = app.state::<Shell>();
    let mut slot = lock(&shell.gate);
    if slot.as_ref().is_some_and(|p| p.origin == origin) {
        *slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGIN: &str = "https://auth.home.example/_gate/login?next=https%3A%2F%2Fcanopy.home.example%2F%3Fjoin%3Dcnv_x&handoff=%2F_gate%2Fapp";

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn away(text: &str) -> Option<Pending> {
        turned_away(&url(text), |origin| origin == "https://canopy.home.example")
    }

    fn query(url: &Url) -> Vec<(String, String)> {
        url.query_pairs().into_owned().collect()
    }

    #[test]
    fn a_gates_sign_in_page_says_where_the_app_starts() {
        let pending = away(LOGIN).unwrap();
        assert_eq!(
            pending.start.as_str(),
            "https://auth.home.example/_gate/app"
        );
        assert_eq!(pending.origin, "https://canopy.home.example");
        assert_eq!(
            pending.target.as_str(),
            "https://canopy.home.example/?join=cnv_x"
        );
    }

    #[test]
    fn any_other_page_is_not_a_gates() {
        let next = "next=https%3A%2F%2Fcanopy.home.example%2F";
        for no in [
            // no handoff, or no next, or one given twice
            format!("https://auth.home.example/_gate/login?{next}"),
            "https://auth.home.example/_gate/login?handoff=%2Fapp".into(),
            format!("https://auth.home.example/login?{next}&{next}&handoff=%2Fapp"),
            format!("https://auth.home.example/login?{next}&handoff=%2Fapp&handoff=%2Fb"),
            // not https, or with a user name
            format!("http://auth.home.example/login?{next}&handoff=%2Fapp"),
            format!("https://me@auth.home.example/login?{next}&handoff=%2Fapp"),
            // a handoff that is no plain path on the same origin
            format!("https://auth.home.example/login?{next}&handoff=%2F%2Fevil.example%2Fapp"),
            format!("https://auth.home.example/login?{next}&handoff=%2F%5Cevil.example"),
            format!("https://auth.home.example/login?{next}&handoff=https%3A%2F%2Fevil.example%2F"),
            format!("https://auth.home.example/login?{next}&handoff=app"),
            format!("https://auth.home.example/login?{next}&handoff=%2Fapp%3Fx%3D1"),
            format!("https://auth.home.example/login?{next}&handoff=%2Fa%2F..%2Fapp"),
            // a gate that could keep no session for the backend
            format!("https://evil.example/login?{next}&handoff=%2Fapp"),
            format!("https://nothome.example/login?{next}&handoff=%2Fapp"),
            // on its way to a backend nobody listed
            "https://auth.home.example/login?next=https%3A%2F%2Fother.home.example%2F&handoff=%2Fapp".into(),
            "https://auth.home.example/login?next=%2F&handoff=%2Fapp".into(),
        ] {
            assert!(away(&no).is_none(), "{no}");
        }
    }

    #[test]
    fn a_gate_is_a_neighbour_of_its_backend() {
        let ok = |gate: &str, backend: &str| guards(&url(gate), &url(backend));
        assert!(ok(
            "https://auth.beric.example",
            "https://canopy.beric.example"
        ));
        assert!(ok("https://beric.example", "https://canopy.beric.example"));
        assert!(ok("https://auth.beric.example", "https://beric.example"));
        assert!(ok(
            "https://box.ts.example:9000",
            "https://box.ts.example:8443"
        ));
        assert!(ok("https://10.0.0.1:1", "https://10.0.0.1:2"));
        assert!(!ok("https://evil.com", "https://canopy.com"));
        assert!(!ok(
            "https://xberic.example",
            "https://canopy.beric.example"
        ));
        assert!(!ok("https://10.0.0.1", "https://10.0.0.2"));
        assert!(!ok("https://0.0.1", "https://10.0.0.1"));
    }

    #[test]
    fn the_browser_gets_the_challenge_and_no_secret_or_invite() {
        let pending = away(LOGIN).unwrap();
        // RFC 7636, appendix B.
        let secret = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let url = pending.browser(secret);
        assert_eq!(url.path(), "/_gate/app");
        assert_eq!(
            query(&url),
            [
                (
                    "challenge".to_string(),
                    "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string()
                ),
                ("next".into(), "https://canopy.home.example/".into())
            ]
        );
    }

    #[test]
    fn the_window_gets_the_code_the_secret_and_where_it_was_going() {
        let mut pending = away(LOGIN).unwrap();
        assert!(pending.redeem("c0de").is_none(), "no secret, no redeem");
        pending.secret = Some("s3cret".into());
        let url = pending.redeem("c0de").unwrap();
        assert_eq!(
            format!("{}{}", origin_of(&url), url.path()),
            "https://auth.home.example/_gate/app/redeem"
        );
        assert_eq!(
            query(&url),
            [
                ("code".to_string(), "c0de".to_string()),
                ("secret".into(), "s3cret".into()),
                (
                    "next".into(),
                    "https://canopy.home.example/?join=cnv_x".into()
                )
            ]
        );
    }

    #[test]
    fn the_link_back_carries_a_code_and_nothing_else() {
        let code = "a".repeat(43);
        assert_eq!(
            code_of(&format!("canopy://signed-in?code={code}")),
            Some(code.clone())
        );
        assert!(!is_return("canopy://open?backend=x"));
        assert!(!is_return("https://signed-in/?code=x"));
        for no in [
            "canopy://signed-in".to_string(),
            "canopy://signed-in?code=short".into(),
            format!("canopy://signed-in?code={code}%26next%3Dx"),
            format!("canopy://signed-in?code={code}&next=x"),
            format!("canopy://signed-in?code={code}&code={code}"),
            format!("canopy://signed-in/more?code={code}"),
            format!("canopy://me@signed-in?code={code}"),
        ] {
            assert_eq!(code_of(&no), None, "{no}");
        }
    }

    #[test]
    fn a_page_open_in_the_browser_stays_good_until_a_code_is_used() {
        let mut slot = None;
        assert!(!keep(&mut slot, away(LOGIN).unwrap()));
        slot.as_mut().unwrap().secret = Some("one".into());
        // Turned away again, as after "Show canopy": the same browser page still works.
        assert!(!keep(&mut slot, away(LOGIN).unwrap()));
        assert_eq!(slot.as_ref().unwrap().secret.as_deref(), Some("one"));
        // Turned away after a redeem: that try is over, and the next one has its own secret.
        let pending = slot.as_mut().unwrap();
        pending.redeem = pending.redeem("c0de");
        assert!(keep(&mut slot, away(LOGIN).unwrap()));
        assert_eq!(slot.as_ref().unwrap().secret, None);
        assert!(slot.as_ref().unwrap().redeem.is_none());
    }

    #[test]
    fn secrets_are_long_and_never_the_same() {
        let (a, b) = (secret().unwrap(), secret().unwrap());
        assert_eq!(a.len(), 43);
        assert_ne!(a, b);
    }
}
