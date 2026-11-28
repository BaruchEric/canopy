//! Starting a simulated device and opening a page in it (FR-050),
//! `src/core/emulatord.ts`, on the machine this process runs on: the
//! helper's, or a Mac backend's own when the browser is on it. iOS goes
//! through Xcode's `xcrun simctl`, Android through the SDK's `emulator` and
//! `adb`. What the tools say is read by the pure `emulators.rs`.
//!
//! Every command goes through a `Desk` (`desk.rs`), so a test hands in a
//! fake and no simulator ever starts: exec, which, the environment
//! (ANDROID_HOME, ANDROID_SDK_ROOT, ANDROID_AVD_HOME, ANDROID_USER_HOME),
//! home, the platform, the detached `emulator -avd` and the waits between
//! polls. Files (the SDK's folders, the AVD .ini files) are read for real.
//!
//! A launchd job's PATH is short, so the tools are looked for where Xcode
//! and the Android SDK put them as well as on PATH. Every call has a
//! timeout: simctl's first run after an Xcode update migrates CoreSimulator
//! and can sit for minutes.

use crate::desk::Desk;
use crate::emulators::{
    CHROME_NO_FIRST_RUN, Emulator, EmulatorKind, android_rotation, avd_emulator, emulator_id_ok,
    emulator_url_ok, loopback_url, parse_adb_devices, parse_ini, parse_simctl,
};
use crate::exec::ExecResult;
use crate::host::shell_quote;
use crate::jsjson::read_text;
use crate::pathx::{join, js_cmp, js_trim};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// what a sideways page on iOS says, since simctl cannot turn a device
pub const IOS_NO_TURN: &str =
    "opened upright: simctl cannot turn an iOS simulator, so turn it from the simulator window";

/// how long listing the devices may take, per kind
pub const LIST_TIMEOUT: u64 = 10_000;
/// how long a device may take to boot before the open is called failed
pub const BOOT_TIMEOUT: u64 = 180_000;
/// how long the caller waits for the page to be open before it is told the
/// device is still starting; the rest goes on without it. A helper's answer
/// rides a request that a tunnel cuts at 100 s.
pub const ANSWER_BY: u64 = 40_000;

fn words(w: &[&str]) -> Vec<String> {
    w.iter().map(|s| s.to_string()).collect()
}

fn first_there(paths: &[Option<String>]) -> Option<String> {
    paths
        .iter()
        .flatten()
        .find(|p| !p.is_empty() && std::path::Path::new(p.as_str()).exists())
        .cloned()
}

/// `process.env[name]` as `||` reads it: an empty value counts as unset.
fn env_set(d: &dyn Desk, name: &str) -> Option<String> {
    d.env(name).filter(|v| !v.is_empty())
}

/// the Android SDK's folder: the environment's, else where Android Studio puts it
fn android_sdk(d: &dyn Desk) -> Option<String> {
    let home = d.home();
    let studio = if d.platform() == "darwin" {
        join(&home, "Library/Android/sdk")
    } else {
        join(&home, "Android/Sdk")
    };
    first_there(&[
        d.env("ANDROID_HOME"),
        d.env("ANDROID_SDK_ROOT"),
        Some(studio),
    ])
}

fn sdk_tool(d: &dyn Desk, sub: &str, name: &str) -> Option<String> {
    let sdk = android_sdk(d);
    first_there(&[sdk.map(|s| join(&join(&s, sub), name))]).or_else(|| d.which(name))
}

fn adb_bin(d: &dyn Desk) -> Option<String> {
    sdk_tool(d, "platform-tools", "adb")
}

fn emulator_bin(d: &dyn Desk) -> Option<String> {
    sdk_tool(d, "emulator", "emulator")
}

fn xcrun_bin(d: &dyn Desk) -> Option<String> {
    if d.platform() != "darwin" {
        return None;
    }
    d.which("xcrun")
        .or_else(|| first_there(&[Some("/usr/bin/xcrun".into())]))
}

/// where the AVDs live, by the emulator's own rules
fn avd_home(d: &dyn Desk) -> String {
    if let Some(own) = env_set(d, "ANDROID_AVD_HOME") {
        return own;
    }
    let user = env_set(d, "ANDROID_USER_HOME").unwrap_or_else(|| join(&d.home(), ".android"));
    join(&user, "avd")
}

async fn ios_devices(d: &dyn Desk) -> Vec<Emulator> {
    let Some(xcrun) = xcrun_bin(d) else {
        return vec![];
    };
    let r = d
        .exec(
            vec![
                xcrun,
                "simctl".into(),
                "list".into(),
                "devices".into(),
                "available".into(),
                "-j".into(),
            ],
            LIST_TIMEOUT,
        )
        .await;
    if r.code == 0 {
        parse_simctl(&r.stdout)
    } else {
        vec![]
    }
}

/// the running emulators' serials by AVD name, in the order found; a name
/// found twice keeps its first place and its last serial, as a Map does
async fn running_avds(d: &dyn Desk, adb: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let r = d.exec(vec![adb.into(), "devices".into()], 5_000).await;
    if r.code != 0 {
        return out;
    }
    for serial in parse_adb_devices(&r.stdout) {
        let n = d
            .exec(
                vec![
                    adb.into(),
                    "-s".into(),
                    serial.clone(),
                    "emu".into(),
                    "avd".into(),
                    "name".into(),
                ],
                3_000,
            )
            .await;
        let name = js_trim(n.stdout.split('\n').next().unwrap_or("")).to_string();
        if n.code == 0 && !name.is_empty() {
            match out.iter_mut().find(|(k, _)| *k == name) {
                Some(slot) => slot.1 = serial,
                None => out.push((name, serial)),
            }
        }
    }
    out
}

fn serial_of(running: &[(String, String)], id: &str) -> Option<String> {
    running
        .iter()
        .find(|(name, _)| name == id)
        .map(|(_, s)| s.clone())
}

async fn android_devices(d: &dyn Desk) -> Vec<Emulator> {
    if emulator_bin(d).is_none() {
        return vec![];
    }
    let dir = avd_home(d);
    let at = dir.clone();
    let listed = tokio::task::spawn_blocking(move || {
        std::fs::read_dir(&at).map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter_map(|f| f.strip_suffix(".ini").map(String::from))
                .collect::<Vec<String>>()
        })
    })
    .await;
    let Ok(Ok(mut names)) = listed else {
        return vec![];
    };
    let running = match adb_bin(d) {
        Some(adb) => running_avds(d, &adb).await,
        None => vec![],
    };
    names.sort_by(|a, b| js_cmp(a, b));
    // each AVD's pointer .ini, then the config.ini in the folder it names
    let configs = tokio::task::spawn_blocking(move || {
        names
            .into_iter()
            .map(|name| {
                let pointer =
                    parse_ini(&read_text(&join(&dir, &format!("{name}.ini"))).unwrap_or_default());
                let folder = match pointer.get("path") {
                    Some(p) if !p.is_empty() => p.clone(),
                    _ => join(&dir, &format!("{name}.avd")),
                };
                let config =
                    parse_ini(&read_text(&join(&folder, "config.ini")).unwrap_or_default());
                (name, config)
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    configs
        .into_iter()
        .filter_map(|(name, config)| {
            let is_running = running.iter().any(|(n, _)| *n == name);
            avd_emulator(&name, &config, is_running)
        })
        .collect()
}

/// Every simulator and emulator this machine can start a page in: none on
/// a machine without Xcode or the Android SDK, and none of a kind whose
/// tool did not answer in time.
pub async fn local_emulators(d: &dyn Desk) -> Vec<Emulator> {
    let (ios, android) = tokio::join!(ios_devices(d), android_devices(d));
    ios.into_iter().chain(android).collect()
}

/// `failed()`: what a tool said, its first line, or "no answer".
fn failed(what: &str, r: &ExecResult) -> String {
    let err = js_trim(&r.stderr);
    let text = if err.is_empty() {
        js_trim(&r.stdout)
    } else {
        err
    };
    let first = text.split('\n').next().unwrap_or("");
    format!(
        "{what}: {}",
        if first.is_empty() { "no answer" } else { first }
    )
}

/// The app that shows a booted simulator: Simulator.app up to Xcode 26,
/// DeviceHub from Xcode 27, which dropped Simulator.app.
const SIMULATOR_APPS: [&str; 2] = ["com.apple.iphonesimulator", "com.apple.dt.Devices"];

async fn open_ios(d: &dyn Desk, id: &str, url: &str) -> Result<Option<String>, String> {
    let xcrun = xcrun_bin(d).ok_or_else(|| "Xcode's xcrun is not here".to_string())?;
    // bootstatus -b boots the device when it is down and returns once it is
    // ready for a URL; the app only shows it, so it comes after
    let boot = d
        .exec(
            vec![
                xcrun.clone(),
                "simctl".into(),
                "bootstatus".into(),
                id.into(),
                "-b".into(),
            ],
            BOOT_TIMEOUT,
        )
        .await;
    if boot.code != 0 {
        return Err(failed("the simulator did not boot", &boot));
    }
    let mut shown = false;
    for bundle in SIMULATOR_APPS {
        let app = d
            .exec(
                words(&["open", "-b", bundle, "--args", "-CurrentDeviceUDID", id]),
                15_000,
            )
            .await;
        if app.code == 0 {
            shown = true;
            break;
        }
    }
    let open = d
        .exec(
            vec![
                xcrun,
                "simctl".into(),
                "openurl".into(),
                id.into(),
                url.into(),
            ],
            30_000,
        )
        .await;
    if open.code != 0 {
        return Err(failed("the simulator did not open the page", &open));
    }
    if !shown {
        return Err("the page is open in the simulator, but neither Simulator nor DeviceHub opened to show it".into());
    }
    Ok(None)
}

async fn open_android(
    d: &dyn Desk,
    id: &str,
    url: &str,
    turned: Option<bool>,
) -> Result<(), String> {
    let (Some(adb), Some(emulator)) = (adb_bin(d), emulator_bin(d)) else {
        return Err("the Android SDK's adb and emulator are not here".into());
    };
    // adb with -s and the words after it, the serial first among them
    let adb_s = |rest: &[String]| {
        let mut argv = vec![adb.clone(), "-s".into()];
        argv.extend_from_slice(rest);
        argv
    };
    let mut serial = serial_of(&running_avds(d, &adb).await, id);
    let until = Instant::now() + Duration::from_millis(BOOT_TIMEOUT);
    if serial.is_none() {
        // the emulator outlives this call and this process: its own group, no pipes
        let mut proc = d
            .spawn_detached(vec![emulator, "-avd".into(), id.into()])
            .map_err(|e| e.to_string())?;
        while serial.is_none() {
            if Instant::now() > until {
                return Err(format!("the emulator {id} did not come up in time"));
            }
            if let Some(code) = proc.exit_code().filter(|c| *c != 0) {
                return Err(format!("the emulator {id} exited with {code}"));
            }
            d.sleep(1_000).await;
            serial = serial_of(&running_avds(d, &adb).await, id);
        }
    }
    let serial = serial.unwrap_or_default();
    loop {
        let r = d
            .exec(
                adb_s(&words(&[&serial, "shell", "getprop", "sys.boot_completed"])),
                5_000,
            )
            .await;
        if r.code == 0 && js_trim(&r.stdout) == "1" {
            break;
        }
        if Instant::now() > until {
            return Err(format!("the emulator {id} did not finish booting in time"));
        }
        d.sleep(1_000).await;
    }
    // Chrome's first-run screens stand between a fresh AVD and the page: the
    // flags file turns them off, and Chrome reads it only as a debug app.
    // Best effort, since a Play Store image refuses set-debug-app; a Chrome
    // already running keeps the flags it started with.
    for cmd in CHROME_NO_FIRST_RUN {
        let mut rest = words(&[&serial, "shell"]);
        rest.extend(words(cmd));
        d.exec(adb_s(&rest), 10_000).await;
    }
    if let Some(turned) = turned {
        for cmd in android_rotation(turned) {
            let mut rest = words(&[&serial, "shell"]);
            rest.extend(cmd);
            let r = d.exec(adb_s(&rest), 10_000).await;
            if r.code != 0 {
                return Err(failed("the emulator did not turn", &r));
            }
        }
    }
    // the machine's own loopback is the emulator's own inside it; reverse
    // hands that port back to this machine, so the page stays on localhost
    if let Some(port) = loopback_url(url) {
        let tcp = format!("tcp:{port}");
        let rev = d
            .exec(adb_s(&words(&[&serial, "reverse", &tcp, &tcp])), 10_000)
            .await;
        if rev.code != 0 {
            return Err(failed("adb reverse failed", &rev));
        }
    }
    // adb shell joins its arguments into one line for the device's sh
    let quoted = shell_quote(url);
    let view = d
        .exec(
            adb_s(&words(&[
                &serial,
                "shell",
                "am",
                "start",
                "-a",
                "android.intent.action.VIEW",
                "-d",
                &quoted,
            ])),
            20_000,
        )
        .await;
    if view.code != 0 || view.stdout.contains("Error:") {
        return Err(failed("the emulator did not open the page", &view));
    }
    Ok(())
}

/// What `open_in_emulator` takes beside the device and the page.
#[derive(Default, Clone)]
pub struct EmulatorOpts {
    /// how long to wait before answering that the device is still starting;
    /// `ANSWER_BY` when None
    pub answer_by: Option<u64>,
    /// where a late outcome goes
    pub log: Option<Arc<dyn Fn(String) + Send + Sync>>,
    /// the devices to pick from in place of this machine's own list
    pub list: Option<Vec<Emulator>>,
    /// the page is shown sideways (true) or upright (false); left as it is when None
    pub turned: Option<bool>,
}

/// Start the device `id` of `kind` and open `url` in it. The id must be one
/// this machine lists now, so a name off the wire never reaches a command
/// line unless it is a device here. Resolves once the page is open, or at
/// `answer_by` with a note that it is still starting, the rest going on in
/// the background and its outcome going to `log`.
pub async fn open_in_emulator(
    d: Arc<dyn Desk>,
    kind: &str,
    id: &str,
    url: &str,
    opts: EmulatorOpts,
) -> Result<Option<String>, String> {
    if !emulator_id_ok(kind, id) {
        return Err("that is not a simulator or emulator id".into());
    }
    let href = emulator_url_ok(url)
        .ok_or_else(|| "only an http or https address opens in a simulator".to_string())?;
    let list = match opts.list {
        Some(l) => l,
        None => local_emulators(d.as_ref()).await,
    };
    let device = list
        .into_iter()
        .find(|e| e.kind.as_str() == kind && e.id == id)
        .ok_or_else(|| {
            format!(
                "no {} {id} here",
                if kind == "ios" {
                    "iOS simulator"
                } else {
                    "Android emulator"
                }
            )
        })?;
    let turned = opts.turned;
    let (desk, id_owned, href_owned) = (d.clone(), id.to_string(), href.clone());
    let ios = device.kind == EmulatorKind::Ios;
    // simctl has no way to turn a simulator, so iOS says so instead
    let mut work = tokio::spawn(async move {
        if ios {
            open_ios(desk.as_ref(), &id_owned, &href_owned)
                .await
                .map(|n| n.or_else(|| (turned == Some(true)).then(|| IOS_NO_TURN.to_string())))
        } else {
            open_android(desk.as_ref(), &id_owned, &href_owned, turned)
                .await
                .map(|()| None)
        }
    });
    let wait = Duration::from_millis(opts.answer_by.unwrap_or(ANSWER_BY));
    match tokio::time::timeout(wait, &mut work).await {
        Ok(Ok(r)) => return r,
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_late) => {}
    }
    let (log, name, page) = (opts.log, device.name.clone(), href);
    tokio::spawn(async move {
        let line = match work.await {
            Ok(Ok(_)) => format!("opened {page} in {name}"),
            Ok(Err(e)) => format!("could not open {page} in {name}: {e}"),
            Err(e) => format!("could not open {page} in {name}: {e}"),
        };
        if let Some(log) = log {
            log(line);
        }
    });
    Ok(Some(format!(
        "{} is still starting; the page opens once it has booted",
        device.name
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::{Detached, Fut, Recorder};
    use crate::emulators::EmulatorForm;
    use std::sync::Mutex;

    const PHONE: &str = "1A627B96-6489-42B5-B90F-8DF99F59A631";

    fn phone() -> Emulator {
        Emulator {
            kind: EmulatorKind::Ios,
            id: PHONE.into(),
            name: "iPhone 17 · iOS 26.5".into(),
            form: EmulatorForm::Phone,
            running: None,
        }
    }

    fn pixel() -> Emulator {
        Emulator {
            kind: EmulatorKind::Android,
            id: "privatelm".into(),
            name: "Pixel 7 (privatelm)".into(),
            form: EmulatorForm::Phone,
            running: None,
        }
    }

    fn opts(list: Vec<Emulator>, turned: Option<bool>) -> EmulatorOpts {
        EmulatorOpts {
            list: Some(list),
            turned,
            ..Default::default()
        }
    }

    fn sv(xs: &[&str]) -> Vec<String> {
        words(xs)
    }

    /// A scratch folder that goes when the test ends.
    struct Scratch(String);
    impl Scratch {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p =
                std::env::temp_dir().join(format!("canopy-emulatord-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            Scratch(p.to_string_lossy().into_owned())
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A Mac whose xcrun answers every call.
    fn mac() -> Recorder {
        Recorder::new("darwin", &["xcrun"], "/cfg")
    }

    /// A Linux machine with an Android SDK in a scratch folder, its emulator
    /// already up as emulator-5554 and booted.
    fn android(sdk: &Scratch) -> Recorder {
        for (sub, bin) in [("platform-tools", "adb"), ("emulator", "emulator")] {
            std::fs::create_dir_all(format!("{}/{sub}", sdk.0)).unwrap();
            std::fs::write(format!("{}/{sub}/{bin}", sdk.0), "").unwrap();
        }
        let mut d = Recorder::new("linux", &[], "/cfg");
        d.env = vec![("ANDROID_HOME".into(), sdk.0.clone())];
        d.answer = Box::new(|argv| {
            let tail: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
            let out = |s: &str| {
                Some(ExecResult {
                    code: 0,
                    stdout: s.into(),
                    stderr: String::new(),
                })
            };
            match tail.as_slice() {
                ["devices"] => out("List of devices attached\nemulator-5554\tdevice\n"),
                [_, _, "emu", "avd", "name"] => out("privatelm\nOK\n"),
                [_, _, "shell", "getprop", "sys.boot_completed"] => out("1\n"),
                _ => None,
            }
        });
        d
    }

    #[tokio::test]
    async fn an_id_not_of_its_kinds_shape_is_refused_before_anything_runs() {
        let d = Arc::new(mac());
        let r = open_in_emulator(
            d.clone(),
            "ios",
            "privatelm",
            "http://a/",
            opts(vec![phone()], None),
        )
        .await;
        assert_eq!(r, Err("that is not a simulator or emulator id".into()));
        let r = open_in_emulator(
            d.clone(),
            "android",
            "-wipe-data",
            "http://a/",
            opts(vec![], None),
        )
        .await;
        assert_eq!(r, Err("that is not a simulator or emulator id".into()));
        assert!(d.seen().is_empty());
    }

    #[tokio::test]
    async fn only_an_http_or_https_address_opens() {
        let d = Arc::new(mac());
        let r = open_in_emulator(
            d.clone(),
            "ios",
            PHONE,
            "file:///etc/hosts",
            opts(vec![phone()], None),
        )
        .await;
        assert_eq!(
            r,
            Err("only an http or https address opens in a simulator".into())
        );
        assert!(d.seen().is_empty());
    }

    #[tokio::test]
    async fn a_device_this_machine_does_not_list_is_named_and_refused() {
        let d = Arc::new(mac());
        let r = open_in_emulator(
            d.clone(),
            "ios",
            PHONE,
            "http://a/",
            opts(vec![pixel()], None),
        )
        .await;
        assert_eq!(r, Err(format!("no iOS simulator {PHONE} here")));
        let r = open_in_emulator(
            d.clone(),
            "android",
            "other",
            "http://a/",
            opts(vec![pixel()], None),
        )
        .await;
        assert_eq!(r, Err("no Android emulator other here".into()));
        assert!(d.seen().is_empty());
    }

    #[tokio::test]
    async fn ios_boots_shows_and_opens_through_simctl_and_a_sideways_page_says_it_opened_upright() {
        let d = Arc::new(mac());
        let url = "http://100.64.0.9:7861/app?x=1";
        let r = open_in_emulator(
            d.clone(),
            "ios",
            PHONE,
            url,
            opts(vec![phone()], Some(true)),
        )
        .await;
        assert_eq!(r, Ok(Some(IOS_NO_TURN.to_string())));
        assert_eq!(
            d.seen(),
            vec![
                sv(&["/fake/bin/xcrun", "simctl", "bootstatus", PHONE, "-b"]),
                sv(&[
                    "open",
                    "-b",
                    "com.apple.iphonesimulator",
                    "--args",
                    "-CurrentDeviceUDID",
                    PHONE
                ]),
                sv(&["/fake/bin/xcrun", "simctl", "openurl", PHONE, url]),
            ]
        );
        // upright, or turned left as it is, comes back with no note
        let d = Arc::new(mac());
        let r = open_in_emulator(
            d.clone(),
            "ios",
            PHONE,
            url,
            opts(vec![phone()], Some(false)),
        )
        .await;
        assert_eq!(r, Ok(None));
    }

    #[tokio::test]
    async fn ios_falls_to_devicehub_and_says_when_nothing_showed_the_page() {
        let mut d = mac();
        d.answer = Box::new(|argv| {
            (argv[0] == "open").then(|| ExecResult::fail(1, "Unable to find application"))
        });
        let d = Arc::new(d);
        let r = open_in_emulator(
            d.clone(),
            "ios",
            PHONE,
            "http://a/",
            opts(vec![phone()], None),
        )
        .await;
        assert_eq!(
            r,
            Err("the page is open in the simulator, but neither Simulator nor DeviceHub opened to show it".into())
        );
        let opens: Vec<String> = d
            .seen()
            .into_iter()
            .filter(|a| a[0] == "open")
            .map(|a| a[2].clone())
            .collect();
        assert_eq!(opens, ["com.apple.iphonesimulator", "com.apple.dt.Devices"]);
    }

    #[tokio::test]
    async fn a_simulator_that_does_not_boot_says_what_simctl_said_first() {
        let mut d = mac();
        d.answer = Box::new(|argv| {
            (argv.get(2).map(String::as_str) == Some("bootstatus"))
                .then(|| ExecResult::fail(148, "\nInvalid device: x\nmore\n"))
        });
        let r = open_in_emulator(
            Arc::new(d),
            "ios",
            PHONE,
            "http://a/",
            opts(vec![phone()], None),
        )
        .await;
        assert_eq!(
            r,
            Err("the simulator did not boot: Invalid device: x".into())
        );
    }

    #[tokio::test]
    async fn android_on_a_running_emulator_waits_for_boot_turns_reverses_a_loopback_port_and_opens_the_page()
     {
        let sdk = Scratch::new();
        let d = Arc::new(android(&sdk));
        let adb = format!("{}/platform-tools/adb", sdk.0);
        let url = "http://localhost:5173/a b";
        let r = open_in_emulator(
            d.clone(),
            "android",
            "privatelm",
            url,
            opts(vec![pixel()], Some(true)),
        )
        .await;
        assert_eq!(r, Ok(None));
        let a = |rest: &[&str]| {
            let mut v = vec![adb.clone()];
            v.extend(sv(rest));
            v
        };
        assert_eq!(
            d.seen(),
            vec![
                a(&["devices"]),
                a(&["-s", "emulator-5554", "emu", "avd", "name"]),
                a(&[
                    "-s",
                    "emulator-5554",
                    "shell",
                    "getprop",
                    "sys.boot_completed"
                ]),
                a(&[
                    "-s",
                    "emulator-5554",
                    "shell",
                    "echo",
                    "'_ --disable-fre --no-default-browser-check --no-first-run'",
                    ">",
                    "/data/local/tmp/chrome-command-line"
                ]),
                a(&[
                    "-s",
                    "emulator-5554",
                    "shell",
                    "am",
                    "set-debug-app",
                    "--persistent",
                    "com.android.chrome"
                ]),
                a(&[
                    "-s",
                    "emulator-5554",
                    "shell",
                    "pm",
                    "grant",
                    "com.android.chrome",
                    "android.permission.POST_NOTIFICATIONS"
                ]),
                a(&[
                    "-s",
                    "emulator-5554",
                    "shell",
                    "settings",
                    "put",
                    "system",
                    "accelerometer_rotation",
                    "0"
                ]),
                a(&[
                    "-s",
                    "emulator-5554",
                    "shell",
                    "settings",
                    "put",
                    "system",
                    "user_rotation",
                    "1"
                ]),
                a(&["-s", "emulator-5554", "reverse", "tcp:5173", "tcp:5173"]),
                a(&[
                    "-s",
                    "emulator-5554",
                    "shell",
                    "am",
                    "start",
                    "-a",
                    "android.intent.action.VIEW",
                    "-d",
                    "'http://localhost:5173/a%20b'"
                ]),
            ]
        );
    }

    #[tokio::test]
    async fn android_with_no_emulator_up_starts_one_detached_and_polls_until_adb_names_it() {
        let sdk = Scratch::new();
        let mut d = android(&sdk);
        let polls = Arc::new(Mutex::new(0));
        let n = polls.clone();
        d.answer = Box::new(move |argv| {
            let tail: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
            let out = |s: &str| {
                Some(ExecResult {
                    code: 0,
                    stdout: s.into(),
                    stderr: String::new(),
                })
            };
            match tail.as_slice() {
                ["devices"] => {
                    let mut k = n.lock().unwrap();
                    *k += 1;
                    if *k < 3 {
                        out("List of devices attached\n")
                    } else {
                        out("List of devices attached\nemulator-5556\tdevice\n")
                    }
                }
                [_, _, "emu", "avd", "name"] => out("privatelm\n"),
                [_, _, "shell", "getprop", "sys.boot_completed"] => out("1"),
                _ => None,
            }
        });
        let d = Arc::new(d);
        let r = open_in_emulator(
            d.clone(),
            "android",
            "privatelm",
            "http://100.64.0.9:7861/",
            opts(vec![pixel()], None),
        )
        .await;
        assert_eq!(r, Ok(None));
        let seen = d.seen();
        assert_eq!(
            seen[1],
            vec![
                format!("{}/emulator/emulator", sdk.0),
                "-avd".into(),
                "privatelm".into()
            ]
        );
        assert_eq!(*polls.lock().unwrap(), 3);
        // no loopback address, so no reverse; turned unset, so no rotation
        assert!(
            !seen
                .iter()
                .any(|a| a.iter().any(|w| w == "reverse" || w == "settings"))
        );
        assert_eq!(
            seen.last().unwrap()[1..4],
            sv(&["-s", "emulator-5556", "shell"])
        );
    }

    #[tokio::test]
    async fn android_without_the_sdk_says_so() {
        let d = Arc::new(Recorder::new("linux", &[], "/cfg"));
        let r = open_in_emulator(
            d,
            "android",
            "privatelm",
            "http://a/",
            opts(vec![pixel()], None),
        )
        .await;
        assert_eq!(
            r,
            Err("the Android SDK's adb and emulator are not here".into())
        );
    }

    #[tokio::test]
    async fn a_page_the_emulator_refuses_names_the_first_line_it_said() {
        let sdk = Scratch::new();
        let mut d = android(&sdk);
        let base = std::mem::replace(&mut d.answer, Box::new(|_| None));
        d.answer = Box::new(move |argv| {
            if argv.iter().any(|w| w == "android.intent.action.VIEW") {
                return Some(ExecResult {
                    code: 0,
                    stdout: "Starting: Intent\nError: Activity not started\n".into(),
                    stderr: String::new(),
                });
            }
            base(argv)
        });
        let r = open_in_emulator(
            Arc::new(d),
            "android",
            "privatelm",
            "http://a/",
            opts(vec![pixel()], None),
        )
        .await;
        assert_eq!(
            r,
            Err("the emulator did not open the page: Starting: Intent".into())
        );
    }

    /// A Mac whose simctl takes `boot_ms` to boot, and every other call none.
    struct SlowMac {
        inner: Recorder,
        boot_ms: u64,
    }

    impl Desk for SlowMac {
        fn exec(&self, argv: Vec<String>, t: u64) -> Fut<'_, ExecResult> {
            let slow = argv.get(2).map(String::as_str) == Some("bootstatus");
            let ms = self.boot_ms;
            let r = self.inner.exec(argv, t);
            Box::pin(async move {
                if slow {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                r.await
            })
        }
        fn which(&self, name: &str) -> Option<String> {
            self.inner.which(name)
        }
        fn platform(&self) -> String {
            self.inner.platform()
        }
        fn env(&self, name: &str) -> Option<String> {
            self.inner.env(name)
        }
        fn home(&self) -> String {
            self.inner.home()
        }
        fn config_dir(&self) -> String {
            self.inner.config_dir()
        }
        fn spawn_detached(&self, argv: Vec<String>) -> std::io::Result<Box<dyn Detached>> {
            self.inner.spawn_detached(argv)
        }
    }

    #[tokio::test]
    async fn a_device_still_booting_at_answer_by_is_said_to_be_starting_and_its_outcome_goes_to_the_log_after()
     {
        let d: Arc<dyn Desk> = Arc::new(SlowMac {
            inner: mac(),
            boot_ms: 150,
        });
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let kept = lines.clone();
        let o = EmulatorOpts {
            answer_by: Some(20),
            log: Some(Arc::new(move |l| kept.lock().unwrap().push(l))),
            list: Some(vec![phone()]),
            turned: None,
        };
        let r = open_in_emulator(d, "ios", PHONE, "http://100.64.0.9:7861", o).await;
        assert_eq!(
            r,
            Ok(Some(
                "iPhone 17 · iOS 26.5 is still starting; the page opens once it has booted".into()
            ))
        );
        assert!(lines.lock().unwrap().is_empty());
        let start = Instant::now();
        while lines.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            *lines.lock().unwrap(),
            ["opened http://100.64.0.9:7861/ in iPhone 17 · iOS 26.5"]
        );
    }

    #[tokio::test]
    async fn the_machines_own_list_comes_from_simctl_on_a_mac_and_the_avd_folder_with_adb() {
        let mut d = mac();
        let json = serde_json::json!({
            "devices": {
                "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [
                    { "udid": PHONE, "name": "iPhone 17", "state": "Shutdown", "deviceTypeIdentifier": "iPhone-17" }
                ]
            }
        })
        .to_string();
        d.answer = Box::new(move |argv| {
            (argv.get(2).map(String::as_str) == Some("list")).then(|| ExecResult {
                code: 0,
                stdout: json.clone(),
                stderr: String::new(),
            })
        });
        let list = local_emulators(&d).await;
        assert_eq!(list, vec![phone()]);
        assert_eq!(
            d.seen(),
            vec![sv(&[
                "/fake/bin/xcrun",
                "simctl",
                "list",
                "devices",
                "available",
                "-j"
            ])]
        );

        // Linux: no xcrun at all, the AVDs from ANDROID_AVD_HOME, running ones marked
        let sdk = Scratch::new();
        let avds = Scratch::new();
        let mut d = android(&sdk);
        d.env.push(("ANDROID_AVD_HOME".into(), avds.0.clone()));
        let pixel_dir = format!("{}/elsewhere.avd", avds.0);
        std::fs::create_dir_all(&pixel_dir).unwrap();
        std::fs::write(
            format!("{}/privatelm.ini", avds.0),
            format!("path={pixel_dir}\n"),
        )
        .unwrap();
        std::fs::write(
            format!("{pixel_dir}/config.ini"),
            "hw.device.name=pixel_7\nhw.lcd.width=1080\nhw.lcd.height=2400\nhw.lcd.density=420\n",
        )
        .unwrap();
        std::fs::create_dir_all(format!("{}/Tab.avd", avds.0)).unwrap();
        std::fs::write(format!("{}/Tab.ini", avds.0), "").unwrap();
        std::fs::write(
            format!("{}/Tab.avd/config.ini", avds.0),
            "avd.ini.displayname=Big Tab\nhw.lcd.width=1600\nhw.lcd.height=2560\nhw.lcd.density=320\n",
        )
        .unwrap();
        std::fs::write(format!("{}/notes.txt", avds.0), "").unwrap();
        let list = local_emulators(&d).await;
        assert_eq!(
            list,
            vec![
                Emulator {
                    kind: EmulatorKind::Android,
                    id: "Tab".into(),
                    name: "Big Tab".into(),
                    form: EmulatorForm::Tablet,
                    running: None,
                },
                Emulator {
                    running: Some(true),
                    ..pixel()
                },
            ]
        );
    }
}
