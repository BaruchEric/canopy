#!/usr/bin/env python3
"""Checks the iOS app when iOS is slow to say whether canopy may notify.

    bash app/scripts/ios-simulator.sh start
    bash app/scripts/ios-simulator.sh build
    python3 app/scripts/check-late-notes.py

A settled simulator answers at once, so check-ios-simulator.py never meets a slow one. This
one has the debug app hold every answer back (CANOPY_APP_NOTES_HOLD, in seconds from the
app's start). On a new install that never gets an answer, the switch must still raise the
system's prompt, and Allow must count. On a later start the answer comes after 25 seconds,
and the page must take it without the person leaving the app and coming back.

It runs on the simulator CANOPY_IOS_SIMULATOR picks, for about a minute and a half, never
beside another check. The Mac app has the same code (notes.m).
"""

from __future__ import annotations

import importlib.util
import shutil
import sys
import tempfile
import time
from pathlib import Path

_spec = importlib.util.spec_from_file_location("check_ios_simulator", Path(__file__).resolve().parent / "check-ios-simulator.py")
assert _spec and _spec.loader
ios = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ios)
mac = ios.mac
check = mac.check
HOLD = "CANOPY_APP_NOTES_HOLD"
NO_ANSWER = "no answer for canopy yet"


class Slow(ios.Sim):
    ENV = (*ios.Sim.ENV, HOLD)

    def hold(self, seconds: int) -> None:
        ios.simctl("spawn", "launchctl", "setenv", HOLD, str(seconds))


def main() -> int:
    app_path, _ = ios.preflight()
    work = Path(tempfile.mkdtemp(prefix="canopy-late-notes-"))
    server = phone = None
    try:
        a = f"http://127.0.0.1:{mac.free_port()}"
        server = mac.Server(work, "a", [a], int(a.rsplit(":", 1)[1]))
        code = server.code()
        ios.simctl("terminate", ios.BUNDLE)
        ios.simctl("uninstall", ios.BUNDLE)
        installed = ios.simctl("install", str(app_path), timeout=300)
        if installed.returncode != 0:
            raise SystemExit(f"the app did not install:\n{installed.stdout}{installed.stderr}")
        phone = Slow(work)

        def words() -> str:
            return phone.value("main", ios.NOTIFY_WORDS) or ""

        phone.hold(600)
        phone.start()
        phone.setup("first-run")
        ios.connect(phone, a)
        mac.on(phone, a)
        hello = phone.call("main", ios.SUMMARY)
        check(hello.get("ok") is True and hello["v"]["notes"] == "default", "with no answer from iOS, hello does not say refused", hello)
        check(mac.sign_in(phone, "main", code), "the page signs in")
        ios.open_device_tab(phone)
        ios.flip_notify(phone)
        time.sleep(1)
        went, said = phone.touch("alert Allow")
        check(went, "the switch raises the system's prompt, and Allow is pressed", said)
        state = phone.call("main", f"{ios.INVOKE}('notify_state')")
        check(state == {"ok": True, "v": "granted"}, "Allow counts, with iOS still silent", state)
        shown = words()
        check("notify me" in shown and NO_ANSWER not in shown and "blocks notifications" not in shown, "and the row has nothing to say", shown)

        phone.terminate()
        phone.hold(25)
        phone.start()
        began = time.monotonic()
        mac.on(phone, a)
        phone.until("main", ios.SIGNED_IN, 20)
        ios.open_device_tab(phone)
        shown = words()
        check(NO_ANSWER in shown, f"a later start says the system has no answer yet, {time.monotonic() - began:.0f} seconds in", shown)
        phone.ask("eval main window.__left=0;for(const e of ['focus','visibilitychange'])window.addEventListener(e,()=>window.__left++,true)")
        took = ios.until_true(lambda: (w := words()) and NO_ANSWER not in w and "blocks notifications" not in w, 45)
        check(took, "and takes the answer when it comes", words())
        check(phone.value("main", "String(window.__left)") == 0, "with the app in front all along", phone.value("main", "String(window.__left)"))
        check("panicked" not in phone.output(), "no panic")
    finally:
        if phone is not None:
            phone.terminate()
            phone.stop()
        if server is not None:
            server.stop()
        shutil.rmtree(work, ignore_errors=True)
    print(f"{'FAIL' if mac.failed else 'PASS'} {len(mac.passed)} of {len(mac.passed) + len(mac.failed)} checks passed")
    return 1 if mac.failed else 0


if __name__ == "__main__":
    sys.exit(main())
