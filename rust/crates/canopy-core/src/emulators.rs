//! A preview on a simulated device (FR-050), `src/core/emulators.ts`: the
//! iOS simulators Xcode's simctl knows and the Android emulators (AVDs) the
//! SDK knows, on the machine the browser sits at. All of it is pure: the
//! parsers of what simctl and an AVD's config.ini say, the list's wire form
//! in a helper's registration, the address a device is sent to, and the
//! menu's order. The part that runs the tools is `emulatord.rs`.
//!
//! `EMULATOR_KINDS`, `EMULATOR_FORMS` and the `Emulator` record are
//! types.ts's; they live here, beside the only code that reads them.
//! JavaScript's rules are kept where they show: `\w`, `\d` and `\b` are
//! ASCII, a regex's `i` folds ASCII letters only, a name is cut at 80 UTF-16
//! units, and the runtimes sort as `localeCompare(b, "en", { numeric: true })`
//! sorts them (`numeric_cmp`, exact for the names simctl gives runtimes).
//! A cut through a surrogate pair leaves U+FFFD (`js::slice_units`) where
//! JavaScript keeps half the pair. Bun writes that half as U+FFFD in text
//! (the helper's lines that name a device) and as a `\ud83d` escape in
//! JSON (the registration's list, the page's), which the menu shows as
//! U+FFFD: the lines match, and the JSON keeps the length and what the
//! menu shows, though not the escape's bytes.

use crate::js::{ascii_ci, number_of, slice_units, stringify};
use crate::jsjson;
use crate::pathx::{js_len, js_trim, js_ws};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::LazyLock;

/// types.ts's `EMULATOR_KINDS`.
pub const EMULATOR_KINDS: [&str; 2] = ["ios", "android"];
/// types.ts's `EMULATOR_FORMS`: "other" is a watch, a TV, glasses.
pub const EMULATOR_FORMS: [&str; 3] = ["phone", "tablet", "other"];

/// at most this many devices ride in a registration
pub const EMULATORS_MAX: usize = 40;

/// An iOS simulator (Xcode's simctl) or an Android emulator (an AVD).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmulatorKind {
    Ios,
    Android,
}

impl EmulatorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Android => "android",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ios" => Some(Self::Ios),
            "android" => Some(Self::Android),
            _ => None,
        }
    }
}

/// What the device is shaped like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmulatorForm {
    Phone,
    Tablet,
    Other,
}

impl EmulatorForm {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Tablet => "tablet",
            Self::Other => "other",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "phone" => Some(Self::Phone),
            "tablet" => Some(Self::Tablet),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// One device a machine can start and open a page in, in types.ts's key
/// order; `running` is there only when it is true, as the TS writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Emulator {
    pub kind: EmulatorKind,
    /// the simulator's UDID, or the AVD's name
    pub id: String,
    /// what the user sees: "iPhone 17 · iOS 26.5", "Pixel 7 (privatelm)"
    pub name: String,
    pub form: EmulatorForm,
    /// it is running now
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub running: Option<bool>,
}

static UDID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$")
        .unwrap()
});
static AVD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}$").unwrap());

/// Whether a device id is one of its kind's shape: a UDID, or an AVD name of
/// letters, digits, dots, dashes and underscores. Nothing else may reach
/// simctl's or the emulator's argv.
pub fn emulator_id_ok(kind: &str, id: &str) -> bool {
    if kind == "ios" {
        UDID.is_match(id)
    } else {
        AVD.is_match(id)
    }
}

/// A display name off the wire: plain characters, at most 80.
fn clean_name(v: &str) -> String {
    let plain: String = v
        .chars()
        .filter(|c| !matches!(*c as u32, 0..=0x1f | 0x7f))
        .collect();
    slice_units(js_trim(&plain), 0, Some(80))
}

/// One device off the wire, or None when any field is not its shape.
pub fn read_emulator(v: &Value) -> Option<Emulator> {
    let o = v.as_object()?;
    let kind = EmulatorKind::parse(o.get("kind")?.as_str()?)?;
    let id = o.get("id")?.as_str()?;
    if !emulator_id_ok(kind.as_str(), id) {
        return None;
    }
    let name = o.get("name")?.as_str()?;
    let form = EmulatorForm::parse(o.get("form")?.as_str()?)?;
    let cleaned = clean_name(name);
    Some(Emulator {
        kind,
        id: id.to_string(),
        name: if cleaned.is_empty() {
            id.to_string()
        } else {
            cleaned
        },
        form,
        running: (o.get("running") == Some(&Value::Bool(true))).then_some(true),
    })
}

/// The `emulators=` value of a helper's registration: the list as JSON.
pub fn emulators_param(list: &[Emulator]) -> String {
    let kept = &list[..list.len().min(EMULATORS_MAX)];
    stringify(&serde_json::to_value(kept).unwrap_or(Value::Array(vec![])))
}

/// The list out of a registration's `emulators=`. A malformed value is an
/// empty list, and a device that is not its shape is left out, so a newer
/// helper's kinds pass over an older backend without refusing it. A value
/// serde_json cannot hold (a lone surrogate) counts as malformed here.
pub fn parse_emulators_param(raw: Option<&str>) -> Option<Vec<Emulator>> {
    let raw = raw?;
    let Ok(Some(Value::Array(items))) = jsjson::parse(raw) else {
        return Some(vec![]);
    };
    let mut out: Vec<Emulator> = Vec::new();
    for item in items.iter().take(EMULATORS_MAX) {
        if let Some(e) = read_emulator(item)
            && !out.iter().any(|x| x.kind == e.kind && x.id == e.id)
        {
            out.push(e);
        }
    }
    Some(out)
}

static IOS_RUNTIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"SimRuntime\.iOS-([0-9]+)(?:-([0-9]+))?(?:-([0-9]+))?$").unwrap());

/// `iOS-26-5` out of a runtime identifier, as "iOS 26.5"; None for any
/// runtime that is not iOS (watchOS, tvOS, visionOS have no page to show).
fn ios_runtime(runtime: &str) -> Option<String> {
    let m = IOS_RUNTIME.captures(runtime)?;
    let parts: Vec<&str> = (1..=3)
        .filter_map(|i| m.get(i).map(|g| g.as_str()))
        .collect();
    Some(format!("iOS {}", parts.join(".")))
}

/// Where a character falls in the root collation's first level: spaces and
/// punctuation, then digits, then letters with case set aside.
fn primary(c: char) -> (u8, char) {
    if c.is_ascii_digit() {
        (1, c)
    } else if c.is_alphabetic() {
        (2, c.to_lowercase().next().unwrap_or(c))
    } else {
        (0, c)
    }
}

/// `a.localeCompare(b, "en", { numeric: true })` for the strings simctl
/// names its runtimes with: a run of digits weighs as its number, letters
/// weigh without case and after digits, punctuation before both, a string
/// that is the start of another comes first, and with all that equal a
/// lowercase letter comes before its capital.
pub fn numeric_cmp(a: &str, b: &str) -> Ordering {
    fn digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
        let mut s = String::new();
        while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
            s.push(c);
            it.next();
        }
        s
    }
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let (m, n) = (digits(&mut x), digits(&mut y));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                match m.len().cmp(&n.len()).then_with(|| m.cmp(n)) {
                    Ordering::Equal => {}
                    o => return o,
                }
            }
            (Some(c), Some(d)) => {
                x.next();
                y.next();
                match primary(c).cmp(&primary(d)) {
                    Ordering::Equal => {}
                    o => return o,
                }
            }
        }
    }
    for (c, d) in a.chars().zip(b.chars()) {
        if c != d {
            if c.is_lowercase() && d.is_uppercase() {
                return Ordering::Less;
            }
            if c.is_uppercase() && d.is_lowercase() {
                return Ordering::Greater;
            }
        }
    }
    a.cmp(b)
}

static IPAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(&ascii_ci("iPad")).unwrap());
static IPHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&ascii_ci("iPhone")).unwrap());

/// The iOS simulators in `xcrun simctl list devices available -j`: an
/// iPhone is a phone, an iPad a tablet, the newest runtime first.
pub fn parse_simctl(json: &str) -> Vec<Emulator> {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return vec![];
    };
    let Some(devices) = v.get("devices").and_then(Value::as_object) else {
        return vec![];
    };
    let mut runtimes: Vec<(String, &Vec<Value>, &str)> = devices
        .iter()
        .filter_map(|(runtime, list)| {
            let label = ios_runtime(runtime)?;
            Some((label, list.as_array()?, runtime.as_str()))
        })
        .collect();
    // a stable sort, newest first
    runtimes.sort_by(|a, b| numeric_cmp(b.2, a.2));
    let mut out = Vec::new();
    for (label, list, _) in runtimes {
        for d in list {
            let Some(o) = d.as_object() else { continue };
            let Some(udid) = o.get("udid").and_then(Value::as_str) else {
                continue;
            };
            let Some(name) = o.get("name").and_then(Value::as_str) else {
                continue;
            };
            if !UDID.is_match(udid) || o.get("isAvailable") == Some(&Value::Bool(false)) {
                continue;
            }
            let kind_of = o
                .get("deviceTypeIdentifier")
                .and_then(Value::as_str)
                .unwrap_or(name);
            let form = if IPAD.is_match(kind_of) {
                EmulatorForm::Tablet
            } else if IPHONE.is_match(kind_of) {
                EmulatorForm::Phone
            } else {
                EmulatorForm::Other
            };
            out.push(Emulator {
                kind: EmulatorKind::Ios,
                id: udid.to_string(),
                name: clean_name(&format!("{name} · {label}")),
                form,
                running: (o.get("state").and_then(Value::as_str) == Some("Booted")).then_some(true),
            });
        }
    }
    out
}

/// `key=value` lines, as an AVD's config.ini and its pointer .ini hold.
pub fn parse_ini(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.split('\n') {
        let Some(i) = line.find('=') else { continue };
        if i == 0 || line.trim_start_matches(js_ws).starts_with('#') {
            continue;
        }
        out.insert(
            js_trim(&line[..i]).to_string(),
            js_trim(&line[i + 1..]).to_string(),
        );
    }
    out
}

static NOT_A_SCREEN: LazyLock<Regex> = LazyLock::new(|| {
    let words = ["wear", "android-tv", "google-tv", "automotive", "glasses"]
        .iter()
        .map(|w| ascii_ci(w))
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!("{words}|(?-u:\\b){}(?-u:\\b)", ascii_ci("xr"))).unwrap()
});

/// `Number(x)` of a field that may be missing (undefined is NaN).
fn number_at(config: &HashMap<String, String>, key: &str) -> f64 {
    config.get(key).map_or(f64::NAN, |s| number_of(s))
}

/// What an AVD is shaped like by its config.ini: a watch, TV, car or
/// glasses image is "other"; otherwise its screen's short side in dp, 600
/// and up being a tablet, the line Android's own layouts draw.
pub fn avd_form(config: &HashMap<String, String>) -> EmulatorForm {
    let at = |k: &str| config.get(k).map(String::as_str).unwrap_or("");
    let tags = format!("{},{}", at("tag.id"), at("tag.ids"));
    if NOT_A_SCREEN.is_match(&tags.replace("ai_glasses_compatible", "")) {
        return EmulatorForm::Other;
    }
    let w = number_at(config, "hw.lcd.width");
    let h = number_at(config, "hw.lcd.height");
    let d = number_at(config, "hw.lcd.density");
    let density = if d.is_nan() || d == 0.0 { 160.0 } else { d };
    if !(w > 0.0 && h > 0.0) {
        return EmulatorForm::Phone;
    }
    if (w.min(h) * 160.0) / density >= 600.0 {
        EmulatorForm::Tablet
    } else {
        EmulatorForm::Phone
    }
}

/// "pixel_9_pro" as "Pixel 9 Pro".
fn device_words(raw: &str) -> String {
    raw.split(|c: char| c == '_' || js_ws(c))
        .filter(|w| !w.is_empty())
        .map(|w| {
            if js_len(w) <= 2 && w.chars().any(|c| c.is_ascii_digit()) {
                return w.to_string();
            }
            let mut cs = w.chars();
            match cs.next() {
                Some(first) => first.to_uppercase().chain(cs).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One AVD by its name and config.ini, or None for a name not its shape.
pub fn avd_emulator(
    name: &str,
    config: &HashMap<String, String>,
    running: bool,
) -> Option<Emulator> {
    if !AVD.is_match(name) {
        return None;
    }
    let device = config
        .get("hw.device.name")
        .map(String::as_str)
        .unwrap_or("");
    let label = match config.get("avd.ini.displayname").map(String::as_str) {
        Some(d) if !d.is_empty() => d.to_string(),
        _ if !device.is_empty() => format!("{} ({name})", device_words(device)),
        _ => name.to_string(),
    };
    let cleaned = clean_name(&label);
    Some(Emulator {
        kind: EmulatorKind::Android,
        id: name.to_string(),
        name: if cleaned.is_empty() {
            name.to_string()
        } else {
            cleaned
        },
        form: avd_form(config),
        running: running.then_some(true),
    })
}

static EMULATOR_SERIAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^emulator-[0-9]+$").unwrap());

/// The serials of the emulators `adb devices` lists as up ("device");
/// `adb -s <serial> emu avd name` then says which AVD each one is.
pub fn parse_adb_devices(out: &str) -> Vec<String> {
    out.split('\n')
        .skip(1)
        .filter_map(|line| {
            let mut words = js_trim(line).split(js_ws).filter(|w| !w.is_empty());
            let serial = words.next()?;
            let state = words.next();
            (EMULATOR_SERIAL.is_match(serial) && state == Some("device"))
                .then(|| serial.to_string())
        })
        .collect()
}

/// The adb shell commands that turn Chrome's first-run screens off on an
/// emulator: its flags file, read only while Chrome is the debug app, and
/// the notification permission, whose own prompt covers the first page.
pub const CHROME_NO_FIRST_RUN: [&[&str]; 3] = [
    &[
        "echo",
        "'_ --disable-fre --no-default-browser-check --no-first-run'",
        ">",
        "/data/local/tmp/chrome-command-line",
    ],
    &["am", "set-debug-app", "--persistent", "com.android.chrome"],
    &[
        "pm",
        "grant",
        "com.android.chrome",
        "android.permission.POST_NOTIFICATIONS",
    ],
];

/// The adb shell commands that hold an emulator upright or sideways:
/// auto-rotate off, then the rotation from its natural (portrait) one.
pub fn android_rotation(turned: bool) -> Vec<Vec<String>> {
    let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    vec![
        words(&["settings", "put", "system", "accelerometer_rotation", "0"]),
        words(&[
            "settings",
            "put",
            "system",
            "user_rotation",
            if turned { "1" } else { "0" },
        ]),
    ]
}

/// Whether an address is the machine's own loopback, which an Android
/// emulator reaches only through `adb reverse`: its port, or None.
pub fn loopback_url(url: &str) -> Option<u16> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    if !["localhost", "127.0.0.1", "[::1]"].contains(&host) {
        return None;
    }
    let port = match u.port() {
        Some(p) => u32::from(p),
        None if u.scheme() == "https" => 443,
        None => 80,
    };
    (port > 0 && port < 65536).then_some(port as u16)
}

/// An address a device may be sent to: http or https, nothing else, at most
/// 2000 characters (UTF-16 units); None otherwise. What comes back is the
/// URL's `href`.
pub fn emulator_url_ok(url: &str) -> Option<String> {
    if js_len(url) > 2000 {
        return None;
    }
    let u = url::Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.as_str().to_string())
}

/// Where the machine starting the device stands to the backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Where {
    /// the backend's own machine
    Local,
    /// another machine: the backend's tailnet address and the preview slot
    Remote {
        host: Option<String>,
        slot: Option<u32>,
    },
}

/// Where a device is sent for a dev server on `port` at `path`: the dev
/// server itself when the machine starting the device is the backend's
/// (`Where::Local`), else the backend's preview slot at its tailnet address,
/// the one an http page frames. The slot's public https name sits behind
/// the gate, whose sign-in a fresh simulator has never done, so it is not
/// used. An error says what is missing.
pub fn emulator_target(place: &Where, port: u32, path: &str) -> Result<String, String> {
    let p = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    match place {
        Where::Local => Ok(format!("http://localhost:{port}{p}")),
        Where::Remote { host, slot } => {
            let host = host.as_deref().filter(|h| !h.is_empty()).ok_or_else(|| {
                "the backend has no CANOPY_PREVIEW_HOST, so another machine's simulator cannot reach its dev servers".to_string()
            })?;
            let slot = slot
                .ok_or_else(|| "no preview port could be opened for that dev server".to_string())?;
            let host = if host.contains(':') {
                format!("[{host}]")
            } else {
                host.to_string()
            };
            Ok(format!("http://{host}:{slot}{p}"))
        }
    }
}

/// The menu's order for a page shown as `form`: that form first, running
/// ones first within it, iOS before Android, then the rest the same way;
/// "other" devices last.
pub fn emulator_order(list: &[Emulator], form: Option<EmulatorForm>) -> Vec<Emulator> {
    let rank = |e: &Emulator| {
        let place = if Some(e.form) == form {
            0
        } else if e.form == EmulatorForm::Other {
            2
        } else {
            1
        };
        place * 4
            + if e.running == Some(true) { 0 } else { 2 }
            + if e.kind == EmulatorKind::Ios { 0 } else { 1 }
    };
    let mut out = list.to_vec();
    out.sort_by_key(rank);
    out
}

/// a device's menu key, its kind and id
pub fn emulator_key(kind: EmulatorKind, id: &str) -> String {
    format!("{}:{id}", kind.as_str())
}

/// A menu key back into a kind and an id, or None.
pub fn read_emulator_key(key: &str) -> Option<(EmulatorKind, String)> {
    let i = key.find(':').filter(|i| *i > 0)?;
    let kind = EmulatorKind::parse(&key[..i])?;
    let id = &key[i + 1..];
    emulator_id_ok(kind.as_str(), id).then(|| (kind, id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PHONE: &str = "1A627B96-6489-42B5-B90F-8DF99F59A631";
    const PAD: &str = "2B738C07-7590-43C6-C01F-9EF00F60B742";

    fn emu(
        kind: EmulatorKind,
        id: &str,
        name: &str,
        form: EmulatorForm,
        running: bool,
    ) -> Emulator {
        Emulator {
            kind,
            id: id.into(),
            name: name.into(),
            form,
            running: running.then_some(true),
        }
    }

    fn simctl_json() -> String {
        json!({
            "devices": {
                "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [
                    { "udid": PAD, "name": "iPad Air 11-inch (M3)", "state": "Shutdown", "isAvailable": true, "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPad-Air-11-inch-M3" },
                ],
                "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [
                    { "udid": PHONE, "name": "iPhone 17", "state": "Booted", "isAvailable": true, "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17" },
                    { "udid": "not-a-udid", "name": "Broken", "state": "Shutdown" },
                ],
                "com.apple.CoreSimulator.SimRuntime.watchOS-11-0": [
                    { "udid": "3C849D18-8601-44D7-D12A-AF011A71C853", "name": "Apple Watch", "state": "Shutdown" },
                ],
            }
        })
        .to_string()
    }

    /// parseSimctl: "iPhones are phones and iPads tablets, newest runtime
    /// first, watches left out"
    #[test]
    fn iphones_are_phones_and_ipads_tablets_newest_runtime_first_watches_left_out() {
        assert_eq!(
            parse_simctl(&simctl_json()),
            vec![
                emu(
                    EmulatorKind::Ios,
                    PHONE,
                    "iPhone 17 · iOS 26.5",
                    EmulatorForm::Phone,
                    true
                ),
                emu(
                    EmulatorKind::Ios,
                    PAD,
                    "iPad Air 11-inch (M3) · iOS 18.2",
                    EmulatorForm::Tablet,
                    false
                ),
            ]
        );
    }

    #[test]
    fn anything_that_is_not_simctls_json_is_no_devices() {
        assert_eq!(parse_simctl("Install Started\n"), vec![]);
        assert_eq!(parse_simctl("{}"), vec![]);
    }

    #[test]
    fn runtimes_sort_by_their_numbers_not_their_characters() {
        let r = |v: &str| format!("com.apple.CoreSimulator.SimRuntime.iOS-{v}");
        assert_eq!(numeric_cmp(&r("26-5"), &r("18-2")), Ordering::Greater);
        assert_eq!(numeric_cmp(&r("9-3"), &r("10-0")), Ordering::Less);
        assert_eq!(numeric_cmp(&r("26"), &r("26-1")), Ordering::Less);
        assert_eq!(numeric_cmp(&r("26-10"), &r("26-9")), Ordering::Greater);
        assert_eq!(numeric_cmp("a", "A"), Ordering::Less);
        assert_eq!(numeric_cmp("a-1", "a1"), Ordering::Less);
    }

    fn pixel() -> HashMap<String, String> {
        parse_ini(
            "hw.device.name=pixel_7\nhw.lcd.density=420\nhw.lcd.height=2400\nhw.lcd.width=1080\ntag.id=google_apis\n",
        )
    }

    fn ini(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_phones_short_side_is_under_600dp_a_tablets_at_or_over_it() {
        assert_eq!(avd_form(&pixel()), EmulatorForm::Phone);
        assert_eq!(
            avd_form(&ini(&[
                ("hw.lcd.width", "1600"),
                ("hw.lcd.height", "2560"),
                ("hw.lcd.density", "320")
            ])),
            EmulatorForm::Tablet
        );
        assert_eq!(
            avd_form(&ini(&[
                ("hw.lcd.width", "320"),
                ("hw.lcd.height", "640"),
                ("hw.lcd.density", "160")
            ])),
            EmulatorForm::Phone
        );
    }

    #[test]
    fn a_watch_tv_or_glasses_image_is_other_a_phone_that_pairs_with_glasses_is_still_a_phone() {
        assert_eq!(
            avd_form(&ini(&[
                ("tag.id", "ai-glasses"),
                ("hw.lcd.width", "450"),
                ("hw.lcd.height", "450")
            ])),
            EmulatorForm::Other
        );
        assert_eq!(
            avd_form(&ini(&[("tag.id", "android-wear")])),
            EmulatorForm::Other
        );
        let mut paired = pixel();
        paired.insert(
            "tag.ids".into(),
            "google_apis_playstore,page_size_16kb,ai_glasses_compatible".into(),
        );
        assert_eq!(avd_form(&paired), EmulatorForm::Phone);
        // xr only as a word of its own, as JavaScript's ASCII \b has it
        assert_eq!(
            avd_form(&ini(&[("tag.id", "android-xr")])),
            EmulatorForm::Other
        );
        assert_eq!(avd_form(&ini(&[("tag.id", "xray")])), EmulatorForm::Phone);
    }

    #[test]
    fn named_by_its_device_and_avd_a_name_not_its_shape_is_left_out() {
        assert_eq!(
            avd_emulator("privatelm", &pixel(), true),
            Some(emu(
                EmulatorKind::Android,
                "privatelm",
                "Pixel 7 (privatelm)",
                EmulatorForm::Phone,
                true
            ))
        );
        assert_eq!(
            avd_emulator("bare", &HashMap::new(), false),
            Some(emu(
                EmulatorKind::Android,
                "bare",
                "bare",
                EmulatorForm::Phone,
                false
            ))
        );
        assert_eq!(avd_emulator("a b;rm", &pixel(), false), None);
    }

    #[test]
    fn adb_devices_the_emulators_that_are_up() {
        let out = "List of devices attached\nemulator-5554\tdevice\nemulator-5556\toffline\nR58N123\tdevice\n\n";
        assert_eq!(parse_adb_devices(out), vec!["emulator-5554".to_string()]);
    }

    fn wire_list() -> Vec<Emulator> {
        vec![
            emu(
                EmulatorKind::Ios,
                PHONE,
                "iPhone 17 · iOS 26.5",
                EmulatorForm::Phone,
                true,
            ),
            emu(
                EmulatorKind::Android,
                "privatelm",
                "Pixel 7 (privatelm)",
                EmulatorForm::Phone,
                false,
            ),
        ]
    }

    #[test]
    fn the_list_rides_a_registration_and_reads_back_the_same() {
        let list = wire_list();
        assert_eq!(
            parse_emulators_param(Some(&emulators_param(&list))),
            Some(list)
        );
        assert_eq!(parse_emulators_param(None), None);
        // JSON.stringify's own bytes: types.ts's key order, running only when set
        assert_eq!(
            emulators_param(&wire_list()),
            format!(
                r#"[{{"kind":"ios","id":"{PHONE}","name":"iPhone 17 · iOS 26.5","form":"phone","running":true}},{{"kind":"android","id":"privatelm","name":"Pixel 7 (privatelm)","form":"phone"}}]"#
            )
        );
    }

    #[test]
    fn garbage_is_an_empty_list_and_a_device_not_its_shape_is_dropped() {
        assert_eq!(parse_emulators_param(Some("not json")), Some(vec![]));
        assert_eq!(parse_emulators_param(Some(r#"{"a":1}"#)), Some(vec![]));
        let first = serde_json::to_value(&wire_list()[0]).unwrap();
        let mixed = json!([
            first,
            { "kind": "ios", "id": "x; rm -rf /", "name": "bad", "form": "phone" },
            { "kind": "winphone", "id": "a", "name": "a", "form": "phone" },
            { "kind": "android", "id": "privatelm", "name": "Pixel\u{0007} 7", "form": "phone" },
            first,
        ])
        .to_string();
        assert_eq!(
            parse_emulators_param(Some(&mixed)),
            Some(vec![
                wire_list()[0].clone(),
                emu(
                    EmulatorKind::Android,
                    "privatelm",
                    "Pixel 7",
                    EmulatorForm::Phone,
                    false
                ),
            ])
        );
    }

    #[test]
    fn ids_a_udid_for_ios_a_plain_avd_name_for_android() {
        assert!(emulator_id_ok("ios", PHONE));
        assert!(!emulator_id_ok("ios", "privatelm"));
        assert!(emulator_id_ok("android", "Pixel_7_API_35"));
        assert!(!emulator_id_ok("android", "-wipe-data"));
        assert!(!emulator_id_ok("android", "a/b"));
        // \w is ASCII in JavaScript
        assert!(!emulator_id_ok("android", "pixél"));
    }

    #[test]
    fn a_menu_key_goes_there_and_back_and_a_bad_one_is_null() {
        let l = &wire_list()[0];
        assert_eq!(
            read_emulator_key(&emulator_key(l.kind, &l.id)),
            Some((EmulatorKind::Ios, PHONE.to_string()))
        );
        assert_eq!(
            read_emulator_key("android:privatelm"),
            Some((EmulatorKind::Android, "privatelm".to_string()))
        );
        assert_eq!(read_emulator_key("ios:nope"), None);
        assert_eq!(read_emulator_key(""), None);
    }

    #[test]
    fn the_dev_server_itself_on_the_backends_own_machine_the_slot_at_its_tailnet_address_elsewhere()
    {
        assert_eq!(
            emulator_target(&Where::Local, 5173, "/app?x=1"),
            Ok("http://localhost:5173/app?x=1".into())
        );
        let remote = |host: &str| Where::Remote {
            host: Some(host.into()),
            slot: Some(7861),
        };
        assert_eq!(
            emulator_target(&remote("100.68.139.95"), 5173, "app"),
            Ok("http://100.68.139.95:7861/app".into())
        );
        assert_eq!(
            emulator_target(&remote("fd7a::1"), 5173, "/"),
            Ok("http://[fd7a::1]:7861/".into())
        );
    }

    #[test]
    fn says_what_is_missing() {
        assert!(
            emulator_target(
                &Where::Remote {
                    host: None,
                    slot: Some(7861)
                },
                5173,
                "/"
            )
            .is_err()
        );
        assert!(
            emulator_target(
                &Where::Remote {
                    host: Some("100.1.2.3".into()),
                    slot: None
                },
                5173,
                "/"
            )
            .is_err()
        );
    }

    #[test]
    fn only_http_and_https_addresses_loopback_ones_say_their_port_for_adb_reverse() {
        assert_eq!(
            emulator_url_ok("http://localhost:5173/a"),
            Some("http://localhost:5173/a".into())
        );
        assert_eq!(emulator_url_ok("javascript:alert(1)"), None);
        assert_eq!(emulator_url_ok("file:///etc/passwd"), None);
        assert_eq!(
            emulator_url_ok(&format!("http://a/{}", "x".repeat(2001))),
            None
        );
        assert_eq!(loopback_url("http://localhost:5173/"), Some(5173));
        assert_eq!(loopback_url("http://127.0.0.1/"), Some(80));
        assert_eq!(loopback_url("http://100.68.139.95:7861/"), None);
        // href as new URL() writes it: a bare origin gains its slash
        assert_eq!(
            emulator_url_ok("http://100.68.139.95:7861"),
            Some("http://100.68.139.95:7861/".into())
        );
        assert_eq!(loopback_url("https://[::1]/"), Some(443));
    }

    #[test]
    fn upright_or_sideways_with_auto_rotate_off_first() {
        assert_eq!(
            android_rotation(true),
            vec![
                vec!["settings", "put", "system", "accelerometer_rotation", "0"],
                vec!["settings", "put", "system", "user_rotation", "1"],
            ]
        );
        assert_eq!(
            android_rotation(false)[1],
            vec!["settings", "put", "system", "user_rotation", "0"]
        );
    }

    #[test]
    fn chromes_first_run_is_turned_off_by_its_flags_file_one_quoted_word_for_the_devices_sh() {
        assert_eq!(
            CHROME_NO_FIRST_RUN[0],
            [
                "echo",
                "'_ --disable-fre --no-default-browser-check --no-first-run'",
                ">",
                "/data/local/tmp/chrome-command-line"
            ]
        );
        assert_eq!(
            CHROME_NO_FIRST_RUN[1],
            ["am", "set-debug-app", "--persistent", "com.android.chrome"]
        );
        assert_eq!(
            CHROME_NO_FIRST_RUN[2],
            [
                "pm",
                "grant",
                "com.android.chrome",
                "android.permission.POST_NOTIFICATIONS"
            ]
        );
    }

    #[test]
    fn the_pages_form_first_running_ones_first_in_it_other_devices_last() {
        let ipad = emu(EmulatorKind::Ios, PAD, "iPad", EmulatorForm::Tablet, false);
        let iphone = emu(
            EmulatorKind::Ios,
            PHONE,
            "iPhone",
            EmulatorForm::Phone,
            false,
        );
        let pixel = emu(
            EmulatorKind::Android,
            "p",
            "Pixel",
            EmulatorForm::Phone,
            true,
        );
        let glasses = emu(
            EmulatorKind::Android,
            "g",
            "Glasses",
            EmulatorForm::Other,
            false,
        );
        let names = |l: Vec<Emulator>| l.into_iter().map(|e| e.name).collect::<Vec<_>>();
        let all = [glasses.clone(), ipad.clone(), iphone.clone(), pixel.clone()];
        assert_eq!(
            names(emulator_order(&all, Some(EmulatorForm::Phone))),
            ["Pixel", "iPhone", "iPad", "Glasses"]
        );
        assert_eq!(
            names(emulator_order(&all, Some(EmulatorForm::Tablet))),
            ["iPad", "Pixel", "iPhone", "Glasses"]
        );
        assert_eq!(
            names(emulator_order(&[glasses, ipad, iphone], None)),
            ["iPad", "iPhone", "Glasses"]
        );
    }

    /// Not a TypeScript test: `cleanName` keeps half of a pair cut at 80
    /// units, which reads as U+FFFD; the cut here keeps that length.
    #[test]
    fn a_name_cut_through_a_surrogate_pair_ends_in_u_fffd() {
        let name = format!(" {}\u{1F600} tail ", "b".repeat(79));
        let e =
            read_emulator(&json!({ "kind": "ios", "id": PHONE, "name": name, "form": "phone" }))
                .unwrap();
        assert_eq!(e.name, format!("{}\u{FFFD}", "b".repeat(79)));
        assert_eq!(js_len(&e.name), 80);
    }
}
