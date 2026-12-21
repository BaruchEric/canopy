#!/usr/bin/env python3
"""Checks the Android app on canopy's own emulator, and on nothing else.

    bash app/scripts/android-emulator.sh start
    eval "$(bash app/scripts/android-emulator.sh env)"
    (cd app && bunx tauri android build --debug --target aarch64 --apk --ci)
    python3 app/scripts/check-android-emulator.py

It installs the debug build on the emulator, clears the app's data there, starts
two scratch canopy servers on this machine that enforce sign-in, and makes each
reachable inside the emulator at the same loopback address with `adb reverse`.
Then it drives the app through its ask file: the first start's setup screen, an
address the app refuses, a backend added and signed in to with its first code,
what the shell tells the page, where the sign-in is kept, the commands a page
may not call, the keyboard, a force stop and a start again, the backends screen
opened from the page's Settings, a second backend, the back key, canopy:// links
to a running app and to one that is not, and a backend removed while its page
is still in the window's history. A marker file in the app's cache folder makes
the debug build take its web view as too old to say which frame sent a message,
and the check sees the app refuse to start there and start again once it is gone.

Every adb call names emulator-5584. A phone attached to this machine is never
touched, and the check stops when the emulator is not the one that answers.
The app's output is read from logcat under the tag RustStdoutStderr. Tokens are
compared by their SHA-256 inside the page, and that output must hold none.

The page the app loads is this checkout's dist/web, so build that first
(`bun run build`), and the server is rust/target/release/canopy-rs.
`--keep` leaves the work folder, with the screenshots, when every check passes.
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from urllib.parse import quote

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
APK = REPO / "app/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk"
SERIAL = "emulator-5584"
PACKAGE = "ca.beric.canopy"
OWN = "http://tauri.localhost"

# The scratch servers, the checks' tally and the page helpers are the Mac live check's.
_spec = importlib.util.spec_from_file_location("check_https_bridge", HERE / "check-https-bridge.py")
assert _spec and _spec.loader
mac = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mac)
check = mac.check


def adb_path() -> str:
    home = os.environ.get("ANDROID_HOME") or str(Path.home() / "Library/Android/sdk")
    return str(Path(home) / "platform-tools/adb")


def adb(*args: str, stdin: str | None = None, timeout: float = 120) -> subprocess.CompletedProcess[str]:
    """One adb call on the emulator. The serial is always named."""
    return subprocess.run([adb_path(), "-s", SERIAL, *args], input=stdin, capture_output=True, text=True, timeout=timeout, check=False)


def shell(command: str, stdin: str | None = None) -> str:
    return adb("shell", command, stdin=stdin).stdout


class Phone(mac.App):
    """The debug app on the emulator, driven through the ask file in its own cache folder."""

    def __init__(self) -> None:
        self.lines: list[str] = []
        self.lock = threading.Lock()
        self.n = 0
        adb("logcat", "-c")
        self.proc = subprocess.Popen(
            [adb_path(), "-s", SERIAL, "logcat", "-v", "raw", "-s", "RustStdoutStderr:I"],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        threading.Thread(target=self.read, daemon=True).start()

    def ask(self, *lines: str) -> None:
        for _ in range(80):
            if "ask" not in shell(f"run-as {PACKAGE} ls cache").split():
                break
            time.sleep(0.05)
        # The lines go in on standard input, so no script is quoted for a shell.
        shell(f"run-as {PACKAGE} sh -c 'cat > cache/ask.new && mv cache/ask.new cache/ask'", stdin="\n".join(lines) + "\n")

    def start(self) -> None:
        adb("shell", "am", "start", "-W", "-n", f"{PACKAGE}/.MainActivity")

    def force_stop(self) -> None:
        adb("shell", "am", "force-stop", PACKAGE)

    def key(self, code: int) -> None:
        adb("shell", "input", "keyevent", str(code))

    def shot(self, path: Path) -> None:
        with open(path, "wb") as out:
            subprocess.run([adb_path(), "-s", SERIAL, "exec-out", "screencap", "-p"], stdout=out, timeout=60, check=False)

    def screen(self) -> str:
        """The text uiautomator reads off the screen. It reads a web view's text through the
        accessibility tree. Only exec-out carries the dump back: adb shell gives just its last line."""
        dump = adb("exec-out", "uiautomator", "dump", "/dev/tty").stdout
        return " | ".join(text for text in re.findall(r'text="([^"]*)"', dump) if text)

    def href(self) -> str:
        return self.value("main", "JSON.stringify(location.href)") or ""

    def setup(self, why: str, timeout: float = 30) -> bool:
        """Waits until window `main` shows the setup screen, opened for this reason, with its list drawn."""
        return self.until("main", f"location.href==='{OWN}/setup.html?why={why}'&&document.body.dataset.ready==='yes'", timeout)

    def stop(self) -> None:
        self.proc.terminate()
        try:
            self.proc.wait(5)
        except subprocess.TimeoutExpired:
            self.proc.kill()


INVOKE = "window.__TAURI__.core.invoke"
# A hello with each token replaced by its SHA-256, so no token leaves the page.
SUMMARY = (
    f"(async()=>{{const v=await {INVOKE}('hello');"
    "const h=async s=>[...new Uint8Array(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(s)))].map(x=>x.toString(16).padStart(2,'0')).join('');"
    "const t={};for(const k of Object.keys(v.tokens).sort())t[k]=await h(v.tokens[k]);"
    "return {version:v.version,platform:v.platform,vault:v.vault,notes:v.notes,commands:[...v.commands].sort(),tokens:t}})()"
)
ROWS = "JSON.stringify([...document.querySelectorAll('#backends li')].map(li=>li.querySelector('.origin').textContent))"
ERROR = "JSON.stringify(document.getElementById('error').textContent)"
# The row of the page's Settings that is about the app.
APP_ROW = "[...document.querySelectorAll('.settings-row')].find(r=>r.querySelector('.panel-label')?.textContent==='canopy app')"
def front() -> str:
    """The activity the emulator shows in front, as dumpsys names it."""
    lines = [line.strip() for line in shell("dumpsys activity activities").splitlines() if "topResumedActivity" in line]
    return lines[0] if lines else ""


# The heading of the page the app shows when its web view is too old.
OLD_HEADING = "canopy cannot run here"
# Where the page's box sits in the screen, in CSS pixels, and whether anything is wider than it.
FIT = "JSON.stringify({w:innerWidth,h:innerHeight,wide:document.documentElement.scrollWidth,screen:screen.height,dpr:devicePixelRatio})"


def connect(phone: Phone, address: str) -> None:
    """Types an address into the setup screen's box and presses Connect, as a person does."""
    phone.ask(
        "eval main (()=>{const el=document.getElementById('address');"
        f"el.value={json.dumps(address)};"
        "document.querySelector('#connect button').click()})()"
    )


def press(phone: Phone, origin: str, button: str) -> None:
    """Presses Open or Remove on a backend's row of the setup screen."""
    phone.ask(
        "eval main (()=>{const li=[...document.querySelectorAll('#backends li')]"
        f".find(li=>li.querySelector('.origin').textContent==={json.dumps(origin)});"
        f"[...li.querySelectorAll('button')].find(b=>b.textContent==={json.dumps(button)}).click()}})()"
    )


def link_to(backend: str, path: str) -> str:
    return f"canopy://open?backend={quote(backend, safe='')}&path={quote(path, safe='')}"


def open_link(link: str) -> None:
    """Hands the emulator's system a link, as a tap on one does. The quotes keep its & from the device's shell."""
    adb("shell", f"am start -W -a android.intent.action.VIEW -d '{link}'")


def until_true(test, timeout: float) -> bool:
    """Asks again every half second until the test holds or the time is up."""
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if test():
            return True
        time.sleep(0.5)
    return False


def preflight() -> None:
    if not Path(adb_path()).exists():
        raise SystemExit(f"no adb at {adb_path()}: set ANDROID_HOME")
    serials = [line.split()[0] for line in subprocess.run([adb_path(), "devices"], capture_output=True, text=True, check=False).stdout.splitlines()[1:] if line.strip()]
    if SERIAL not in serials or shell("getprop sys.boot_completed").strip() != "1":
        raise SystemExit(f"{SERIAL} is not up: bash app/scripts/android-emulator.sh start")
    if shell("getprop ro.kernel.qemu").strip() != "1":
        raise SystemExit(f"{SERIAL} does not say it is an emulator, so this check will not touch it")
    for path, how in ((APK, "build the debug APK, as this file's header says"), (mac.SERVER, "cd rust && cargo build --release -p canopy-cli"), (REPO / "dist/web/index.html", "bun run build")):
        if not path.exists():
            raise SystemExit(f"missing {path.relative_to(REPO)}: {how}")


def main() -> int:
    keep = "--keep" in sys.argv[1:]
    preflight()
    work = Path(tempfile.mkdtemp(prefix="canopy-android-check-"))
    ports = [mac.free_port(), mac.free_port()]
    a, b = (f"http://127.0.0.1:{port}" for port in ports)
    servers: list = []
    phone: Phone | None = None
    codes: list[str] = []
    try:
        servers = [mac.Server(work, name, [origin], port) for name, origin, port in (("a", a, ports[0]), ("b", b, ports[1]))]
        codes = [server.code() for server in servers]
        for port in ports:
            adb("reverse", f"tcp:{port}", f"tcp:{port}")

        installed = adb("install", "-r", str(APK), timeout=300)
        if "Success" not in installed.stdout:
            raise SystemExit(f"the APK did not install on {SERIAL}:\n{installed.stdout}{installed.stderr}")
        adb("shell", "pm", "clear", PACKAGE)
        phone = Phone()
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

        # A backend by its loopback address.
        connect(phone, a.removeprefix("http://"))
        check(mac.on(phone, a), "a backend added by its loopback address opens in the window", phone.href())
        hello = phone.call("main", SUMMARY)
        check(
            hello == {"ok": True, "v": {"version": 1, "platform": "android", "vault": "page", "notes": "denied", "commands": ["hello", "show_backends"], "tokens": {}}},
            "hello names android, a store the page keeps, no token, and only the commands a phone's shell does",
            hello,
        )
        check(mac.sign_in(phone, "main", codes[0]), "the page signs in with the first code")
        kept = phone.value("main", mac.KEPT)
        check(kept == [f"canopy.token.{a}"], "the sign-in is in the web view's own storage", kept)
        again = phone.call("main", SUMMARY)
        check(again.get("ok") is True and again["v"]["tokens"] == {}, "and the shell still holds no token", again)
        check(phone.value("main", mac.NOTE) == [], "the page draws none of the app's warning lines", phone.value("main", mac.NOTE))
        fit = phone.value("main", FIT) or {}
        check(bool(fit) and fit["wide"] <= fit["w"], "nothing on the page is wider than the screen", fit)
        check(bool(fit) and fit["h"] < fit["screen"] - 40, "the web view stops short of the system's bars", fit)
        phone.shot(work / "2-page.png")

        # What a page may not call.
        for cmd, args in (("token_set", "{key:'canopy.token.x',value:'v'}"), ("token_remove", "{key:'canopy.token.x'}"), ("backend_list", "{}"), ("backend_add", "{input:'https://example.com'}")):
            got = phone.call("main", f"{INVOKE}('{cmd}',{args})")
            check(got.get("ok") is False, f"a backend's page may not call {cmd}", got)

        # The keyboard. A script's focus() raises no keyboard, so a tap does it. The probe
        # covers the middle of the page, where a tap at the screen's middle lands whatever
        # the bars take.
        before = (phone.value("main", FIT) or {}).get("h", 0)
        phone.ask("eval main (()=>{const el=document.createElement('input');el.id='kb-probe';el.style.cssText='position:fixed;left:10%;top:30%;width:80%;height:25%;z-index:99999';document.body.append(el)})()")
        phone.until("main", "document.getElementById('kb-probe')", 5)
        size = re.search(r"(\d+)x(\d+)", shell("wm size"))
        if size:
            adb("shell", "input", "tap", str(int(size.group(1)) // 2), str(int(size.group(2)) * 45 // 100))
        shrunk = phone.until("main", f"document.activeElement&&document.activeElement.id==='kb-probe'&&innerHeight<{before}-100", 15)
        check(shrunk, "the keyboard makes the page shorter instead of covering its foot", {"before": before, "after": (phone.value("main", FIT) or {}).get("h")})
        phone.shot(work / "3-keyboard.png")
        phone.key(4)  # the back key puts the keyboard away
        check(phone.until("main", f"innerHeight>={before}-1", 10) and phone.href().startswith(a), "and the back key puts it away without leaving the page")
        phone.ask("eval main document.getElementById('kb-probe')?.remove()")

        # A force stop, and a start again.
        phone.force_stop()
        phone.start()
        check(mac.on(phone, a), "after a force stop the app opens on its backend, with no setup screen")
        check(phone.until("main", "document.querySelector('.app')", 30) and phone.value("main", "JSON.stringify(Boolean(document.querySelector('.signin-first')))") is False, "and the page is still signed in")

        # A web view too old to say which frame sent a message. The debug build takes the
        # marker as that, and then runs an app with no commands that shows only a page saying
        # why. That app has no ask file, so the screen and the output are all there is to read.
        shell(f"run-as {PACKAGE} touch cache/old-webview")
        phone.force_stop()
        since = phone.mark()
        phone.start()
        refusal = phone.line(r"^canopy refused to start: this web view cannot tell which frame sent a message$", since, 20)
        check(refusal is not None, "a web view that cannot name a message's frame makes the app refuse to start, in one line")
        shown = until_true(lambda: OLD_HEADING in phone.screen(), 30)
        check(shown, "the screen says canopy cannot run here", phone.screen())
        phone.shot(work / "6-old-webview.png")
        started = [line for line in phone.lines[since:] if line.startswith("APP-")]
        check(started == [], "and the normal app did not start", started)
        since = phone.mark()
        open_link(link_to(a, "/?view=shells"))
        time.sleep(3)
        linked = [line for line in phone.lines[since:] if line.startswith("APP-")]
        check(linked == [] and OLD_HEADING in phone.screen(), "a canopy:// link changes nothing there", linked)
        shell(f"run-as {PACKAGE} rm cache/old-webview")
        phone.force_stop()
        phone.start()
        check(mac.on(phone, a), "once the web view will do, a start opens the app on its backend again")
        check(phone.until("main", "document.querySelector('.app')", 30) and phone.value("main", "JSON.stringify(Boolean(document.querySelector('.signin-first')))") is False, "and the page is still signed in")

        # An address outside the backend. wry has no new-window hook on Android, so the
        # address starts to load in main. The shell hands it to the system browser and puts
        # the backend's page back.
        phone.ask("eval main location.href='https://example.com/canopy-check'")
        away = until_true(lambda: PACKAGE not in front(), 20)
        check(away, "an address outside the backend opens in the system browser", front())
        phone.start()
        check(until_true(lambda: PACKAGE in front(), 10) and mac.on(phone, a), "and canopy still shows its backend's page when it comes back", front())
        check(phone.until("main", "document.querySelector('.app')", 30) and phone.value("main", "JSON.stringify(Boolean(document.querySelector('.signin-first')))") is False, "still signed in")

        # The backends screen, the way a person gets there: Settings, this device, the app's row.
        phone.ask("eval main document.querySelector('button[aria-label=\"Settings\"]').click()")
        phone.until("main", "document.querySelector('[role=tab][id$=\"-tab-device\"]')", 10)
        phone.ask("eval main document.querySelector('[role=tab][id$=\"-tab-device\"]').click()")
        shown = phone.until("main", APP_ROW, 10)
        words = phone.value("main", f"JSON.stringify(({APP_ROW})?.querySelector('.settings-hint')?.textContent??'')") or ""
        check(shown and "on Android" in words, "Settings has a row for the app that names its system", words)
        phone.ask(f"eval main ({APP_ROW}).scrollIntoView({{block:'center'}})")
        time.sleep(0.5)
        phone.shot(work / "5-settings.png")
        phone.ask(f"eval main ({APP_ROW}).querySelector('button').click()")
        check(phone.setup("manage"), "and its backends button puts the backends screen in the window", phone.href())
        check(phone.value("main", ROWS) == [a], "which lists the backend", phone.value("main", ROWS))
        phone.shot(work / "4-backends.png")
        phone.key(4)
        check(mac.on(phone, a) and phone.until("main", "document.querySelector('.app')", 30), "the back key leaves the backends screen for the page")

        # A second backend.
        phone.call("main", f"{INVOKE}('show_backends')")
        phone.setup("manage")
        connect(phone, b)
        check(mac.on(phone, b), "a second backend opens from the backends screen", phone.href())
        check(mac.sign_in(phone, "main", codes[1]), "and takes a sign-in of its own")
        check(phone.value("main", mac.KEPT) == [f"canopy.token.{b}"], "each backend's page sees only its own sign-in", phone.value("main", mac.KEPT))
        phone.key(4)
        check(mac.on(phone, a), "the back key goes to the first backend's page, with no setup screen in between", phone.href())
        check(phone.until("main", "document.querySelector('.app')", 30), "which is still signed in")

        # Links the system hands the app.
        open_link(link_to(b, "/?view=shells"))
        check(mac.on(phone, b) and phone.until("main", "location.search==='?view=shells'", 10), "a link to a listed backend sends the window there, at the link's path", phone.href())
        since = phone.mark()
        open_link(link_to("http://127.0.0.1:9", "/"))
        refused = phone.line(r"canopy refused a link: unknown backend", since, 10)
        check(refused is not None and phone.href().startswith(b), "a link to an address that is not listed is refused and changes nothing", phone.href())
        phone.force_stop()
        open_link(link_to(a, "/?view=shells"))
        check(mac.on(phone, a) and phone.until("main", "location.search==='?view=shells'", 10), "a link that starts the app opens it on the link's backend and path", phone.href())
        check(phone.until("main", "document.querySelector('.app')", 30), "signed in as before")

        # A backend removed while its page is one step back.
        phone.call("main", f"{INVOKE}('show_backends')")
        phone.setup("manage")
        press(phone, a, "Remove")
        check(phone.until("main", f"{ROWS}==='{json.dumps([b])}'", 15), "a removed backend leaves the list", phone.value("main", ROWS))
        phone.key(4)
        check(phone.setup("refused"), "going back to a removed backend's page lands on the setup screen", phone.href())
        gone = phone.call("main", f"{INVOKE}('backend_list')")
        check(gone.get("ok") is True and [row["origin"] for row in gone.get("v", [])] == [b], "where the app's own page may list the backends", gone)

        # The first codes are there, in the echo of the asks that typed them.
        check("cnp_" not in phone.output(), "the app's output holds no token")
        check("panicked" not in phone.output(), "and no panic")
    finally:
        if phone is not None:
            phone.force_stop()
            phone.stop()
        for port in ports:
            adb("reverse", "--remove", f"tcp:{port}")
        for server in servers:
            server.stop()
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
