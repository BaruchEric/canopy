#!/usr/bin/env python3
"""Checks the Android release build on canopy's own emulator, and on nothing else.

    bash app/scripts/android-emulator.sh start
    eval "$(bash app/scripts/android-emulator.sh env)"
    (cd app && bunx tauri android build --target aarch64 --apk --ci)
    python3 app/scripts/check-android-release.py

A release build has no ask file, so this drives it with touches and reads the screen. It
signs the build with this machine's Android debug key, or takes the signed one that
`--apk FILE` names, as release-android.sh leaves it. The Firebase key serves only an app
signed with the release key or that debug key, so with any other the push part fails. It
installs the build in place of the debug app, adds a scratch backend over plain http, and
waits for that backend's sign-in screen. That takes the two things only a release build has:
its rule for plain http, and code R8 has shrunk, where the Kotlin plugins are found by name.
It signs in, saves a file from the page and sets the page to dark, which two of those plugins
do. With a Firebase key on this machine and an app built with Firebase it turns push on and
has a test push sent, through Google. Then it removes the backend, which needs one more
plugin to answer. The app is uninstalled at the end.
"""

import importlib.util
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

_spec = importlib.util.spec_from_file_location("droid", Path(__file__).with_name("check-android-emulator.py"))
assert _spec and _spec.loader
droid = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(droid)
mac, check, adb, shell = droid.mac, droid.check, droid.adb, droid.shell
_spec = importlib.util.spec_from_file_location("media", Path(__file__).with_name("check-android-media.py"))
assert _spec and _spec.loader
media = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(media)

APK = droid.REPO / "app/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk"


KEY = Path.home() / ".config/canopy/push/fcm.json"


def tap_box() -> bool:
    """Taps the text box on the screen."""
    dump = adb("exec-out", "uiautomator", "dump", "/dev/tty").stdout
    box = re.search(r'class="android.widget.EditText"[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"', dump)
    if box:
        left, top, right, bottom = map(int, box.groups())
        shell(f"input tap {(left + right) // 2} {(top + bottom) // 2}")
    return box is not None


def on_screen(words: str) -> bool:
    """Whether these words are where a tap reaches them. uiautomator also lists what a web page
    holds below the screen, with bounds past its foot or pressed flat against it, and a tap
    there lands on nothing."""
    dump = adb("exec-out", "uiautomator", "dump", "/dev/tty").stdout
    found = re.search(rf'text="{re.escape(words)}[^"]*"[^>]*bounds="\[\d+,(\d+)\]\[\d+,(\d+)\]"', dump)
    size = re.search(r"(\d+)x(\d+)\s*$", shell("wm size").strip())
    if not found or not size:
        return False
    top, bottom = int(found.group(1)), int(found.group(2))
    # clear of the gesture bar at the foot
    return bottom - top >= 10 and (top + bottom) // 2 <= int(size.group(2)) - 120


def reach(phone, words: str) -> bool:
    """Scrolls down until these words are on the screen, and taps them."""
    for _ in range(12):
        if on_screen(words) and phone.tap(words, 1):
            return True
        shell("input swipe 540 2000 540 1500 300")
        time.sleep(0.5)
    return False


def sign_in(phone, server) -> None:
    phone.tap("Sign in to")
    droid.until_true(lambda: "first code from" in phone.screen(), 10)
    tap_box()
    shell(f"input text {server.code()}")
    shell("input keyevent 66")
    check(droid.until_true(lambda: "Settings" in phone.screen(), 30), "the first code signs it in", phone.screen())


def plugins(phone) -> None:
    """Saves a file and darkens the page by touch. R8 could have taken away the Kotlin that
    writes the file or colors the system's bars, and only a release build would show it."""
    shell("cmd uimode night no")
    media.clean()
    droid.until_true(lambda: "Open repo" in phone.screen(), 20)
    shell("input tap 600 580")  # the repo's card
    phone.tap("skip tour", 6)
    for words in ("show more", "files", "README.md"):
        phone.tap(words, 10, still=True)
    pressed = phone.tap("download", 10, whole=True, still=True)
    there = droid.until_true(lambda: shell(f"cat {media.DOWNLOADS}/README.md 2>/dev/null").strip() == "# repo", 10)
    check(pressed and there, "a file saved from the page lands in Downloads", phone.screen())
    phone.force_stop()
    phone.start()
    phone.tap("Settings", 30, whole=True, still=True)
    phone.tap("look", 10, still=True)
    phone.tap("dark", 10, whole=True, still=True)
    check(media.bars_are(media.DARK, True), "a page set to dark takes the system's bars with it", media.bars())
    media.clean()
    phone.force_stop()
    phone.start()
    check(droid.until_true(lambda: "Settings" in phone.screen(), 30) and media.bars_are(media.DARK, True), "and does so again after a start", media.bars())


def push(phone, server, work: Path) -> None:
    """Turns push on by touch and has the page send a test."""
    droid.reconnect_push()
    into = server.dir / "config/push/fcm.json"
    shutil.copyfile(KEY, into)
    into.chmod(0o600)
    shell(f"pm grant {droid.PACKAGE} android.permission.POST_NOTIFICATIONS")
    phone.tap("Settings", 30, whole=True)
    for _ in range(4):
        time.sleep(1.5)
        shell("input swipe 900 1181 560 1181 300")  # the tabs, whose "this device" is past the edge
        phone.tap("this device", whole=True, still=True)
        if droid.until_true(lambda: "answer key" in phone.screen(), 4):
            break
    check(reach(phone, "push when canopy is closed"), "Settings offers push", phone.screen())
    time.sleep(6)
    phone.shot(work / "push.png")
    check(reach(phone, "send a test"), "it subscribes", phone.screen())
    check(droid.until_true(lambda: "test" in droid.notices(), 30), "and a push through Google shows", droid.notices())


def given() -> Path | None:
    """The APK `--apk` names, which keeps the signature it has."""
    args = sys.argv[1:]
    return Path(args[args.index("--apk") + 1]).resolve() if "--apk" in args else None


def signed(work: Path) -> Path:
    apk = given()
    if apk:
        return apk
    tools = sorted((Path(os.environ["ANDROID_HOME"]) / "build-tools").iterdir())[-1]
    out = work / "release.apk"
    for command in (
        [tools / "zipalign", "-f", "-p", "4", APK, out],
        [tools / "apksigner", "sign", "--ks", Path.home() / ".android/debug.keystore", "--ks-pass", "pass:android", out],
    ):
        subprocess.run([str(part) for part in command], check=True, capture_output=True, timeout=60)
    return out


def main() -> int:
    if not (given() or APK).exists() or "ANDROID_HOME" not in os.environ:
        raise SystemExit("build the release APK first; the header of this file says how")
    if shell("getprop ro.kernel.qemu").strip() != "1":
        raise SystemExit(f"{droid.SERIAL} does not say it is an emulator")
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("ended early"))
    work = Path(tempfile.mkdtemp(prefix="canopy-android-release-"))
    port = mac.free_port()
    server = mac.Server(work, "a", [f"http://127.0.0.1:{port}"], port)
    phone = droid.Phone()
    try:
        adb("reverse", f"tcp:{port}", f"tcp:{port}")
        adb("uninstall", droid.PACKAGE)
        done = adb("install", str(signed(work)), timeout=300)
        check("Success" in done.stdout, "the release build installs", done.stdout + done.stderr)
        flags = shell(f"dumpsys package {droid.PACKAGE} | grep -i flags=")
        check("HAS_CODE" in flags and "DEBUGGABLE" not in flags, "and is not a debug build", flags)
        check("ALLOW_BACKUP" not in flags, "and Android keeps its sign-ins out of backups", flags)
        phone.start()
        seen = lambda words, wait=30: droid.until_true(lambda: words in phone.screen(), wait)
        check(seen("Connect"), "it starts on the setup screen", phone.screen())
        check(tap_box(), "which has the address box")
        shell(f"input text 127.0.0.1:{port}")
        shell("input keyevent 66")
        check(seen("sign", 40) or seen("Sign", 1), "a backend over plain http loads its page", phone.screen())
        phone.shot(work / "release.png")
        sign_in(phone, server)
        plugins(phone)
        if KEY.exists() and droid.PUSH:
            push(phone, server, work)
        else:
            print("SKIP push: it needs the key and an app built with Firebase", flush=True)
        # With the backend out of reach, a start shows the setup screen with its row. The
        # emulator's port would still take a connection with only the server stopped.
        adb("reverse", "--remove", f"tcp:{port}")
        phone.force_stop()
        phone.start()
        check(phone.tap("Remove", 30), "with the backend out of reach the setup screen offers to remove it", phone.screen())
        removed = droid.until_true(lambda: "Remove" not in phone.screen() and "Connect" in phone.screen(), 25)
        check(removed, "and does", phone.screen())
        time.sleep(12)  # the longest the clearing may take
        check(removed and "could not clear" not in phone.output(), "and what its page kept was cleared, so the plugin answered", phone.output()[-400:])
        # The crash buffer holds what killed an app, a plugin R8 took away included.
        crashes = adb("logcat", "-b", "crash", "-d").stdout
        check(droid.PACKAGE not in crashes, "and nothing crashed", crashes[-600:])
    finally:
        phone.stop()
        adb("uninstall", droid.PACKAGE)
        adb("reverse", "--remove", f"tcp:{port}")
        server.stop()
        (server.dir / "config/push/fcm.json").unlink(missing_ok=True)
        if mac.failed or "--keep" in sys.argv[1:]:
            print(f"kept {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)
    print(f"{'FAIL' if mac.failed else 'PASS'} {len(mac.passed)} of {len(mac.passed) + len(mac.failed)} checks passed", flush=True)
    return 1 if mac.failed else 0


if __name__ == "__main__":
    sys.exit(main())
