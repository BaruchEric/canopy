#!/usr/bin/env python3
"""Checks the iOS app on canopy's own simulator, and on nothing else.

    bash app/scripts/ios-simulator.sh start
    bash app/scripts/ios-simulator.sh build
    python3 app/scripts/check-ios-simulator.py

It removes the app from the simulator canopy-check and installs the build again, so
every run starts clean. It starts two scratch canopy servers on this Mac that enforce
sign-in: one the app reaches at its loopback address over http, which the simulator
shares with the Mac, and one behind an https address of this Mac's tailnet name with
`tailscale serve` in the foreground (the entry goes when the check ends). Then it
drives the app through its ask file: the first start's setup screen, an address the
app refuses, the http backend added and signed in to with its first code, what the
shell tells the page, where the sign-in is kept, the commands a page may not call,
notifications and the icon's count, files a page saves, the https backend and what its frame handler
answers, the backends screen asked for from a page, a step back with history.back() in
place of the swipe, a stop and a start again, the backends screen opened from the
page's Settings, canopy:// links to a running app and to one that is not, and a backend
removed while its page is one step back.

CANOPY_IOS_SIMULATOR in front of all three picks another: iphone27 is an iPhone 16 on
iOS 27.0, and duo is an iPhone Duo on iOS 27.1.

Every simctl call names the UDID that `ios-simulator.sh udid` prints, so no other
simulator and no real iPhone or iPad is touched. The app on the simulator is a Mac
process, so its ask file and config folder are in this check's work folder. They and
CANOPY_APP_OPEN=print reach the app through `launchctl setenv` inside the simulator,
which an app that a link starts gets too, and they are unset when the check ends.
The app's output is the os_log of its subsystem, where Tauri writes its stdout and
stderr; `log stream` inside the simulator hands it to this check line by line.
Tokens are compared by their SHA-256 inside the page, and that output must hold none.

For notifications it presses the system's own prompt, notices and home screen with
`ios-simulator.sh touch`, a UI test that stands in for a finger, since simctl presses
nothing. A tap on a notice is tried with the page still there, with another backend's
page in the window, and after the app was stopped.

A canopy:// link that simctl openurl hands over can make the system ask "Open in
canopy?" first, and nothing here presses that. The preflight runs
`ios-simulator.sh approve-links`, which writes the approval into the device's own
preferences (and boots the device again when the entry is new), so the dialog does
not come up. When a link check fails anyway, it leaves a screenshot of the screen.

The page the app loads is this checkout's dist/web, so build that first
(`bun run build`), and the server is rust/target/release/canopy-rs.
`--keep` leaves the work folder, with the screenshots, when every check passes.
"""

from __future__ import annotations

import importlib.util
import json
import random
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
SIM = HERE / "ios-simulator.sh"
BUNDLE = "ca.beric.canopy"
OWN = "tauri://localhost"

# The Android check's page helpers, and through it the Mac live check's servers and tally.
_spec = importlib.util.spec_from_file_location("check_android_emulator", HERE / "check-android-emulator.py")
assert _spec and _spec.loader
droid = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(droid)
mac = droid.mac
check = mac.check
INVOKE = droid.INVOKE
ROWS = droid.ROWS
PLANT = droid.PLANT
LEFT = droid.LEFT
ERROR = droid.ERROR
APP_ROW = droid.APP_ROW
NOTIFY_ROW = droid.NOTIFY_ROW
NOTIFY_WORDS = droid.NOTIFY_WORDS
open_device_tab = droid.open_device_tab
flip_notify = droid.flip_notify
notice_soon = droid.notice_soon
until_true = droid.until_true
FIT = droid.FIT
SUMMARY = droid.SUMMARY
connect = droid.connect
press = droid.press
link_to = droid.link_to

# The same summary of a hello, asked through the frame handler an https page has on iOS.
FRAME_SUMMARY = SUMMARY.replace(f"{INVOKE}('hello')", mac.HELLO)
assert FRAME_SUMMARY != SUMMARY

# What a phone's shell says to a page, http or https.
PHONE_HELLO = {"version": 1, "platform": "ios", "vault": "page", "notes": "default", "commands": ["gate_sign_in", "hello", "notify", "notify_ask", "notify_state", "set_count", "show_backends"], "tokens": {}}

SIGNED_IN = "document.querySelector('.app')&&!document.querySelector('.signin-first')"

# The page's size, the screen's, where the top bar starts and the safe-area insets, read
# through a probe element whose padding is each env(safe-area-inset-*).
LAYOUT = (
    "(()=>{const p=document.createElement('div');"
    "p.style.cssText='position:fixed;left:0;top:0;width:0;height:0;visibility:hidden;"
    "padding:env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left)';"
    "document.body.append(p);const s=getComputedStyle(p);"
    "const bar=document.querySelector('.app')?.firstElementChild;"
    "const r={innerWidth,innerHeight,screenWidth:screen.width,screenHeight:screen.height,"
    "barTop:bar?bar.getBoundingClientRect().top:null,"
    "safe:{top:s.paddingTop,right:s.paddingRight,bottom:s.paddingBottom,left:s.paddingLeft}};"
    "p.remove();return JSON.stringify(r)})()"
)

UDID = ""


def simctl(sub: str, *args: str, before: tuple[str, ...] = (), timeout: float = 120) -> subprocess.CompletedProcess[str]:
    """One simctl call on canopy-check. The UDID is always named, after any options."""
    assert UDID
    return subprocess.run(["xcrun", "simctl", sub, *before, UDID, *args], capture_output=True, text=True, timeout=timeout, check=False)


def sim_script(command: str) -> str:
    return subprocess.run(["bash", str(SIM), command], capture_output=True, text=True, check=False).stdout.strip()


class Sim(mac.App):
    """The debug app on the simulator, driven through an ask file in the work folder."""

    ENV = ("CANOPY_APP_CONFIG_DIR", "CANOPY_APP_ASK_FILE", "CANOPY_APP_OPEN")

    def __init__(self, work: Path) -> None:
        self.dir = work / "app"
        self.dir.mkdir()
        self.askfile = self.dir / "ask"
        self.lines: list[str] = []
        self.lock = threading.Lock()
        self.n = 0
        for key, value in zip(self.ENV, (str(self.dir), str(self.askfile), "print")):
            simctl("spawn", "launchctl", "setenv", key, value)
        # Tauri writes the app's stdout and stderr to os_log under the app's own subsystem,
        # one entry per write, with "[stdout] " or "[stderr] " in front.
        self.proc = subprocess.Popen(
            ["xcrun", "simctl", "spawn", UDID, "log", "stream", "--style", "ndjson", "--level", "debug", "--predicate", f'subsystem == "{BUNDLE}"'],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        threading.Thread(target=self.read, daemon=True).start()
        time.sleep(1.5)  # the stream takes a moment before it hands on entries

    def read(self) -> None:
        assert self.proc.stdout
        for raw in self.proc.stdout:
            try:
                message = json.loads(raw).get("eventMessage", "")
            except ValueError:
                continue  # the stream's own first line is not JSON
            for prefix in ("[stdout] ", "[stderr] "):
                message = message.removeprefix(prefix)
            with self.lock:
                self.lines.extend(message.split("\n"))

    def start(self) -> None:
        simctl("launch", BUNDLE)

    def terminate(self) -> None:
        simctl("terminate", BUNDLE)

    def shot(self, path: Path) -> None:
        simctl("io", "screenshot", str(path))

    def open_link(self, link: str) -> None:
        """Hands the simulator's system a link, as a tap on one does."""
        simctl("openurl", link)

    def touch(self, words: str) -> tuple[bool, str]:
        """Presses something on the simulator's screen (ios-touch/Touch.swift): whether it went, and what it said."""
        done = subprocess.run(["bash", str(SIM), "touch", words], capture_output=True, text=True, timeout=180, check=False)
        if done.returncode != 0 and words.startswith("note "):
            self.start()  # a list of notices left open holds the app suspended
        return done.returncode == 0, (done.stdout + done.stderr).strip()

    def leave(self) -> None:
        """Goes to the home screen, and waits until the page knows it is hidden: a moment after."""
        self.touch("home")
        self.until("main", "document.hidden", 8)

    def notices(self) -> dict[str, str]:
        """The title of each notice of canopy's that iOS holds, by its key. The app must not be suspended."""
        since = self.mark()
        self.ask("notes")
        found = self.line(r"^APP-NOTES (.*)$", since, 3)
        return dict(row.split(" ", 1) for row in json.loads(found.group(1))) if found else {}

    def href(self) -> str:
        return self.value("main", "JSON.stringify(location.href)") or ""

    def setup(self, why: str, timeout: float = 30) -> bool:
        """Waits until window `main` shows the setup screen, opened for this reason, with its list drawn."""
        return self.until("main", f"location.href==='{OWN}/setup.html?why={why}'&&document.body.dataset.ready==='yes'", timeout)

    def stop(self) -> None:
        for key in self.ENV:
            simctl("spawn", "launchctl", "unsetenv", key)
        self.proc.terminate()
        try:
            self.proc.wait(5)
        except subprocess.TimeoutExpired:
            self.proc.kill()


def show_backends(phone: Sim) -> None:
    """Asks for the backends screen from the page in `main`, the way that page's scheme allows."""
    phone.ask(
        "eval main (location.protocol==='https:'?"
        f"{mac.call_of('show_backends')}:{INVOKE}('show_backends')).catch(()=>{{}})"
    )


def preflight() -> tuple[Path, str]:
    global UDID
    UDID = sim_script("udid")
    if not UDID:
        raise SystemExit("there is no simulator canopy-check: bash app/scripts/ios-simulator.sh start")
    listed = json.loads(subprocess.run(["xcrun", "simctl", "list", "devices", "-j"], capture_output=True, text=True, check=False).stdout or "{}")
    state = next((d.get("state") for ds in listed.get("devices", {}).values() for d in ds if d.get("udid") == UDID), None)
    if state != "Booted":
        raise SystemExit(f"canopy-check is {state or 'missing'}, not booted: bash app/scripts/ios-simulator.sh start")
    app = Path(sim_script("app"))
    for path, how in ((app, "bash app/scripts/ios-simulator.sh build"), (mac.SERVER, "cd rust && cargo build --release -p canopy-cli"), (REPO / "dist/web/index.html", "bun run build")):
        if not path.exists():
            raise SystemExit(f"missing {path.relative_to(REPO) if path.is_relative_to(REPO) else path}: {how}")
    approved = subprocess.run(["bash", str(SIM), "approve-links"], capture_output=True, text=True, check=False)
    if approved.returncode != 0:
        raise SystemExit(f"canopy:// links could not be approved on canopy-check:\n{approved.stdout}{approved.stderr}")
    status = json.loads(mac.run("tailscale", "status", "--json") or "{}")
    host = (status.get("Self", {}).get("DNSName") or "").rstrip(".")
    if status.get("BackendState") != "Running" or not host:
        raise SystemExit("tailscale is not running here, so there is no https address to check with")
    return app, host


def save_from_page(phone: Sim, *names: str) -> None:
    """Saves files the way every save on the page does: a click on a link with a download."""
    for name in names:
        phone.ask(
            "eval main (()=>{const a=document.createElement('a');a.href=URL.createObjectURL(new Blob(['saved by the check']));"
            f"a.download='{name}';document.body.append(a);a.click();a.remove()}})()"
        )


def in_files(name: str) -> list[Path]:
    """Where the Files app's "On My iPhone" holds a file of this name."""
    groups = Path.home() / f"Library/Developer/CoreSimulator/Devices/{UDID}/data/Containers/Shared/AppGroup"
    return [found for storage in groups.glob("*/File Provider Storage") for found in storage.rglob(name + "*")]


def waiting_files() -> list[str]:
    """The folders of saved files the app still holds in its temporary folder."""
    data = simctl("get_app_container", BUNDLE, "data").stdout.strip()
    return [found.name for found in Path(data, "tmp").glob("saved-*")]


def saved_files(phone: Sim, kind: str) -> None:
    """A page's file goes where the person says, in the system's sheet."""
    names = [f"canopy-check-{kind}-{n}.txt" for n in ("one", "two")]
    try:
        save_from_page(phone, *names)
        went, said = phone.touch("away")
        check(went, f"a file saved on the {kind} page asks where to put it, and the sheet is pulled away", said)
        check(until_true(lambda: len(waiting_files()) == 1, 8), "which drops the file", waiting_files())
        went, said = phone.touch("sheet Save")
        check(went, "the second file asks after it, and Save is pressed", said)
        until_true(lambda: bool(in_files(names[1])), 10)
        there = {name: [found.read_text() for found in in_files(name)] for name in names}
        check(there == {names[0]: [], names[1]: ["saved by the check"]}, "only the saved one is in Files, whole and by its name", there)
        check(until_true(lambda: waiting_files() == [], 5), "and the app keeps no copy of either", waiting_files())
    finally:
        for name in names:
            for found in in_files(name):
                found.unlink()


def main() -> int:
    keep = "--keep" in sys.argv[1:]
    app_path, host = preflight()
    served_before = mac.run("tailscale", "serve", "status")
    port = random.randint(21000, 28999)
    while f":{port}" in served_before:
        port = random.randint(21000, 28999)

    work = Path(tempfile.mkdtemp(prefix="canopy-ios-check-"))
    stops: list = []
    phone: Sim | None = None
    codes: list[str] = []
    try:
        a = f"http://127.0.0.1:{mac.free_port()}"
        front = mac.Front(host, port)
        s = front.origin
        sa = mac.Server(work, "a", [a], int(a.rsplit(":", 1)[1]))
        stops.append(sa.stop)
        near = f"http://127.0.0.1:{mac.free_port()}"
        stops.append(mac.Server(work, "near", [near], int(near.rsplit(":", 1)[1])).stop)
        ss = mac.Server(work, "s", [s])
        stops.append(ss.stop)
        front.to(ss.port)
        stops.append(front.stop)
        codes = [sa.code(), ss.code()]
        print(f"backends: http {a}, https {s}", flush=True)

        simctl("terminate", BUNDLE)
        simctl("uninstall", BUNDLE)
        installed = simctl("install", str(app_path), timeout=300)
        if installed.returncode != 0:
            raise SystemExit(f"the app did not install on canopy-check:\n{installed.stdout}{installed.stderr}")
        phone = Sim(work)
        phone.start()

        # The first start.
        check(phone.setup("first-run"), "a first start shows the setup screen from the app's own address", phone.href())
        check(phone.windows() == ["main"], "the app has one window, main", phone.windows())
        check(phone.value("main", ROWS) == [], "the setup screen lists no backend yet")
        check(phone.value("main", "JSON.stringify(document.getElementById('local-row').hidden)") is True, "a phone is not offered this Mac's canopy")
        phone.shot(work / "1-setup.png")

        # What the app will not list.
        connect(phone, "http://example.com")
        check(phone.until("main", "document.getElementById('error').textContent!==''", 10), "plain http off the loopback and the tailnet is refused in words", phone.value("main", ERROR))
        check(phone.href().startswith(f"{OWN}/setup.html") and phone.value("main", ROWS) == [], "and nothing was listed")

        # An http backend by its loopback address.
        connect(phone, a.removeprefix("http://"))
        check(mac.on(phone, a), "an http backend added by its loopback address opens in the window", phone.href())
        hello = phone.call("main", SUMMARY)
        check(hello == {"ok": True, "v": PHONE_HELLO}, "hello names ios, a store the page keeps, no token, and only the commands a phone's shell does", hello)
        check(mac.sign_in(phone, "main", codes[0]), "the page signs in with the first code")
        kept = phone.value("main", mac.KEPT)
        check(kept == [f"canopy.token.{a}"], "the sign-in is in the web view's own storage", kept)
        again = phone.call("main", SUMMARY)
        check(again.get("ok") is True and again["v"]["tokens"] == {}, "and the shell still holds no token", again)
        check(phone.value("main", mac.NOTE) == [], "the page draws none of the app's warning lines", phone.value("main", mac.NOTE))
        fit = phone.value("main", FIT) or {}
        check(bool(fit) and fit["wide"] <= fit["w"], "nothing on the page is wider than the screen", fit)
        print(f"layout: {json.dumps(phone.value('main', LAYOUT))}", flush=True)
        phone.shot(work / "2-page.png")

        # What a page may not call.
        for cmd, args in (("token_set", "{key:'canopy.token.x',value:'v'}"), ("token_remove", "{key:'canopy.token.x'}"), ("backend_list", "{}"), ("backend_add", "{input:'https://example.com'}")):
            got = phone.call("main", f"{INVOKE}('{cmd}',{args})")
            check(got.get("ok") is False, f"a backend's page may not call {cmd}", got)

        # Notifications: the setting, and the system's own prompt.
        check(open_device_tab(phone), "Settings has a row for notifications")
        words = phone.value("main", NOTIFY_WORDS) or ""
        check("when I leave canopy" in words and "about 30 seconds" in words, "which says when notices come on an iPhone", words)
        flip_notify(phone)
        time.sleep(1)
        phone.shot(work / "6-prompt.png")
        went, said = phone.touch("alert Allow")
        check(went, "turning it on raises the system's prompt, and Allow is pressed", said)
        granted = phone.call("main", f"{INVOKE}('notify_state')")
        check(granted == {"ok": True, "v": "granted"}, "the shell says notifications are allowed", granted)
        check("no answer for canopy yet" not in (phone.value("main", NOTIFY_WORDS) or ""), "and the row asks for nothing more")

        # Something that waits while the app is off the screen. The page holds its tongue for
        # its first 10 seconds.
        phone.until("main", "performance.now()>12000", 15)
        phone.call("main", f"{INVOKE}('notify',{{title:'In front',body:'b',key:'check:front',path:'/'}})")
        time.sleep(1)
        check("check:front" not in phone.notices(), "a notice that comes with the app in front is dropped", phone.notices())
        phone.ask("eval main window.__here='kept'")
        phone.leave()
        since = phone.mark()
        sa.ask_to_sign_in()
        check(phone.line(r"^APP-COUNT 1$", since, 10) is not None, "something that starts to wait with the app off the screen is counted")
        check(until_true(lambda: any(t.startswith("Waiting on you") for t in phone.notices().values()), 6), "and raises a notice", phone.notices())
        went, said = phone.touch("badge")
        check(went and re.search(r"TOUCH-BADGE .*\b1\b", said) is not None, "the icon on the home screen wears the count", said)
        phone.shot(work / "7-home.png")
        went, said = phone.touch("note Waiting on you")
        check(went, "the notice is in the system's list, and is pressed", said)
        back = phone.until("main", "!document.hidden&&window.__here==='kept'", 10)
        check(back, "which brings the same page back", phone.href())
        notice_soon(phone, "Check the path", "check:path", "/?view=shells")
        phone.leave()
        until_true(lambda: "check:path" in phone.notices(), 6)
        went, said = phone.touch("note Check the path")
        check(went and phone.until("main", "location.search==='?view=shells'", 15), "a tap on a notice the page does not know by its key opens its path", {"said": said, "href": phone.href()})
        phone.until("main", SIGNED_IN, 30)
        saved_files(phone, "http")

        # An https backend, added on the setup screen.
        show_backends(phone)
        check(phone.setup("manage"), "show_backends from the http page puts the backends screen in the window", phone.href())
        connect(phone, s)
        check(mac.on(phone, s), "an https backend added on the setup screen opens in the window", phone.href())
        hello = phone.call("main", FRAME_SUMMARY)
        check(hello == {"ok": True, "v": {**PHONE_HELLO, "notes": "granted"}}, "its hello comes through the frame handler, with the same answer as over http", hello)
        check(mac.sign_in(phone, "main", codes[1]), "the https page signs in with its first code")
        kept = phone.value("main", mac.KEPT)
        check(kept == [f"canopy.token.{s}"], "and keeps the sign-in in its own storage", kept)
        saved_files(phone, "https")
        phone.shot(work / "3-https-page.png")
        got = phone.call("main", mac.call_of("token_set", "{key:'canopy.token.x',value:'v'}"))
        check(got.get("ok") is False and "this canopy app does not take that command" in got.get("e", ""), "token_set through canopyCall is refused in words", got)
        phone.ask(f"eval main {mac.call_of('show_backends')}.catch(()=>{{}})")
        check(phone.setup("manage"), "show_backends through canopyCall puts the backends screen in the window", phone.href())
        phone.shot(work / "4-backends.png")

        # There is no back key, and a swipe a UI test draws does not go back in the
        # simulator's own Safari either, so history.back() stands in for it.
        phone.ask("eval main history.back()")
        check(mac.on(phone, s) and phone.until("main", SIGNED_IN, 30), "a step back leaves the backends screen for the https page, still signed in", phone.href())

        # A stop, and a start again.
        phone.terminate()
        phone.start()
        check(mac.on(phone, a), "after a stop the app opens on its first backend, with no setup screen", phone.href())
        check(phone.until("main", SIGNED_IN, 30), "and the page is still signed in")

        # The backends screen, the way a person gets there: Settings, this device, the app's row.
        open_device_tab(phone)
        shown = phone.until("main", APP_ROW, 10)
        words = phone.value("main", f"JSON.stringify(({APP_ROW})?.querySelector('.settings-hint')?.textContent??'')") or ""
        check(shown and "an iPhone or iPad" in words, "Settings has a row for the app that says it is an iPhone or iPad", words)
        phone.ask(f"eval main ({APP_ROW}).scrollIntoView({{block:'center'}})")
        time.sleep(0.5)
        phone.shot(work / "5-settings.png")
        phone.ask(f"eval main ({APP_ROW}).querySelector('button').click()")
        check(phone.setup("manage"), "and its backends button puts the backends screen in the window", phone.href())
        check(phone.value("main", ROWS) == [a, s], "which lists both backends", phone.value("main", ROWS))
        phone.ask("eval main history.back()")
        mac.on(phone, a)

        # Links the system hands the app.
        phone.open_link(link_to(a, "/?view=shells"))
        took = mac.on(phone, a) and phone.until("main", "location.search==='?view=shells'", 10)
        if not took:
            phone.shot(work / "link-running.png")
        check(took, "a link to a listed backend sends the running app's window there, at the link's path", phone.href())
        since = phone.mark()
        phone.open_link(link_to("http://127.0.0.1:9", "/"))
        refused = phone.line(r"canopy refused a link: unknown backend", since, 10)
        if refused is None:
            phone.shot(work / "link-refused.png")
        check(refused is not None and phone.href().startswith(a), "a link to an address that is not listed is refused and changes nothing", phone.href())
        phone.terminate()
        phone.open_link(link_to(s, "/?view=shells"))
        took = mac.on(phone, s) and phone.until("main", "location.search==='?view=shells'", 10)
        if not took:
            phone.shot(work / "link-start.png")
        check(took, "a link that starts the app opens it on the link's backend and path", phone.href())
        check(phone.until("main", SIGNED_IN, 30), "signed in as before")

        # Taps on notices of the https backend, asked for through the frame handler, with the
        # http one's page in the window and after the app was stopped.
        for title, key in (("Check another", "check:other"), ("Check a start", "check:cold")):
            notice_soon(phone, title, key, "/?view=grove", lambda note: mac.call_of("notify", note))
        phone.leave()
        both = until_true(lambda: {"check:other", "check:cold"} <= set(phone.notices()), 10)
        check(both, "two notices of the https backend show", phone.notices())
        phone.open_link(link_to(a, "/"))
        mac.on(phone, a)
        went, said = phone.touch("note Check another")
        check(went and mac.on(phone, s) and phone.until("main", "location.search==='?view=grove'", 10), "a tap on one with the http backend's page in the window goes to the notice's backend and path", {"said": said, "href": phone.href()})
        phone.open_link(link_to(a, "/"))
        mac.on(phone, a)
        phone.terminate()
        went, said = phone.touch("note Check a start")
        check(went and mac.on(phone, s) and phone.until("main", "location.search==='?view=grove'", 10), "a tap on the other with the app stopped starts it on the notice's backend and path", {"said": said, "href": phone.href()})
        phone.until("main", SIGNED_IN, 30)

        # A backend removed while its page is one step back.
        phone.open_link(link_to(s, "/"))
        mac.on(phone, s)
        phone.call("main", PLANT)
        show_backends(phone)
        phone.setup("manage")
        press(phone, s, "Remove")
        check(phone.until("main", f"{ROWS}==='{json.dumps([a])}'", 15), "a removed backend leaves the list", phone.value("main", ROWS))
        phone.ask("eval main history.back()")
        check(phone.setup("refused"), "going back to a removed backend's page lands on the setup screen", phone.href())
        connect(phone, s)
        mac.on(phone, s)
        left = phone.call("main", LEFT)
        check(left == {"ok": True, "v": {"tokens": [], "probe": None, "dbs": []}}, "the removed backend, added again, finds nothing its page had kept", left)

        # One on the other backend's host, which the systems count as the same site.
        show_backends(phone)
        phone.setup("manage")
        connect(phone, near)
        mac.on(phone, near)
        phone.call("main", PLANT)
        show_backends(phone)
        phone.setup("manage")
        press(phone, near, "Remove")
        phone.until("main", f"{ROWS}==='{json.dumps([a, s])}'", 15)
        phone.open_link(link_to(a, "/"))
        check(mac.on(phone, a) and phone.value("main", mac.KEPT) == [f"canopy.token.{a}"], "a backend removed from the same host leaves the other one signed in", phone.value("main", mac.KEPT))

        # The first codes are there, in the echo of the asks that typed them.
        check("cnp_" not in phone.output(), "the app's output holds no token")
        check("could not clear" not in phone.output(), "no removal left something behind")
        check("panicked" not in phone.output(), "and no panic")
    finally:
        if phone is not None:
            phone.terminate()
            phone.stop()
        for stop in reversed(stops):
            try:
                stop()
            except Exception as err:  # every stop gets its turn
                print(f"a cleanup step failed: {err}", file=sys.stderr)
        served_after = served_before
        for _ in range(20):
            served_after = mac.run("tailscale", "serve", "status")
            if served_after == served_before:
                break
            time.sleep(0.5)
        check(served_after == served_before, "tailscale serve is as it was before the check", served_after)
        if mac.failed or keep:
            print(f"kept {work}")
            if phone is not None:
                (work / "app.out").write_text("\n".join(line for line in phone.lines if not any(code in line for code in codes)))
        else:
            shutil.rmtree(work, ignore_errors=True)

    print(f"{'FAIL' if mac.failed else 'PASS'} {len(mac.passed)} of {len(mac.passed) + len(mac.failed)} checks passed", flush=True)
    return 1 if mac.failed else 0


if __name__ == "__main__":
    sys.exit(main())
