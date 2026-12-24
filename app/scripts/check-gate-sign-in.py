#!/usr/bin/env python3
"""Checks how the app signs in at a gate in front of a backend, against a stand-in gate.

    cd app/src-tauri && TAURI_CONFIG='{"identifier":"ca.beric.canopy.check"}' cargo build
    python3 app/scripts/check-gate-sign-in.py              the Mac app
    python3 app/scripts/check-gate-sign-in.py --emulator   the Android app on emulator-5584
    python3 app/scripts/check-gate-sign-in.py --simulator  the iOS app on the simulator canopy-check (CANOPY_IOS_SIMULATOR picks another)
    bash app/scripts/linux-box.sh check                    the Linux app: it runs this with --box in its container

The gate is a small server here that speaks the same protocol as the homelab's beric-gate
(`src/app-handoff.ts` there), whose own rules let it guard names under one domain only. It
stands in front of a page of its own, so no canopy server is needed. Both are put on https
addresses of this machine's tailnet name with `tailscale serve`, which end with the check. In the
Linux box they are on a name of that container's own.

The check drives the debug app through its ask file and plays the browser itself: a first
start, a wrong code, a code used twice, a session that ended under an open page, a popout, an
invite link, a page that asks for the sign-in of a second backend, and a gate that fails
half-way. `check-android-emulator.py` says how to build the Android app and start the
emulator, and `check-ios-simulator.py` does for iOS. No other check may run on the emulator or
the simulator beside this one, and no phone is touched. On iOS one sign-in comes back as a real
link from the system, which `simctl openurl` hands over.
"""

from __future__ import annotations

import base64
import hashlib
import importlib.util
import json
import os
import random
import secrets
import shutil
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, parse_qsl, quote, urlsplit

HERE = Path(__file__).resolve().parent


def load(name: str, file: str):
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


mac = load("check_https_bridge", "check-https-bridge.py")
check = mac.check
PAGE = "<!doctype html><title>backend</title><h1>the backend's page</h1>"


class Gate:
    """The gate's half: sessions, codes and what it was asked for."""

    def __init__(self) -> None:
        self.origin = self.backend = ""
        self.sessions: set[str] = set()
        self.codes: dict[str, str] = {}
        self.secrets: list[str] = []
        self.fail_redeem = False

    def code(self, start: str) -> str:
        """What a person's press on the gate's page gives the browser."""
        code = secrets.token_urlsafe(32)
        self.codes[code] = dict(parse_qsl(urlsplit(start).query))["challenge"]
        return code

    def login(self, next_: str) -> str:
        return f"{self.origin}/_gate/login?next={quote(next_, safe='')}&handoff=%2F_gate%2Fapp"

    def handler(gate, guarded: bool):
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_: object) -> None:
                pass

            def answer(self, status: int, body: str = "", headers: dict[str, str] | None = None) -> None:
                data = body.encode()
                self.send_response(status)
                for key, value in {"Content-Type": "text/html", "Cache-Control": "no-store", "Content-Length": str(len(data)), **(headers or {})}.items():
                    self.send_header(key, value)
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self) -> None:
                url = urlsplit(self.path)
                if url.path == "/up":
                    return self.answer(200, "up")
                if guarded:
                    cookie = dict(p.strip().split("=", 1) for p in (self.headers.get("Cookie") or "").split(";") if "=" in p)
                    if cookie.get("check_gate") in gate.sessions:
                        return self.answer(200, PAGE)
                    return self.answer(302, headers={"Location": gate.login(gate.backend + self.path)})
                if url.path == "/_gate/app/redeem":
                    q = {k: v[0] for k, v in parse_qs(url.query).items()}
                    if gate.fail_redeem:
                        return self.answer(502, "the gate is down")
                    gate.secrets.append(q["secret"])
                    made = base64.urlsafe_b64encode(hashlib.sha256(q["secret"].encode()).digest()).rstrip(b"=").decode()
                    headers = {"Location": q["next"]}
                    if gate.codes.pop(q["code"], None) == made:
                        session = secrets.token_hex(8)
                        gate.sessions.add(session)
                        headers["Set-Cookie"] = f"check_gate={session}; Path=/; Max-Age=3600; HttpOnly; Secure; SameSite=Lax"
                    return self.answer(302, headers=headers)
                return self.answer(200, "<h1>the gate's sign-in page</h1>")

        return Handler


class Front(mac.Front):
    """`tailscale serve` in front of a port, found up by a path neither side guards."""

    def to(self, target: int) -> "Front":
        origin, self.origin = self.origin, self.origin + "/up#"
        try:
            super().to(target)
        finally:
            self.origin = origin
        return self


def main() -> int:
    emulator, simulator = "--emulator" in sys.argv[1:], "--simulator" in sys.argv[1:]
    phone = emulator or simulator
    box = load("box", "check-linux.py") if "--box" in sys.argv[1:] else None
    if box:
        host, mac.APP = "a.canopy.test", box.mac.APP
    else:
        status = json.loads(mac.run("tailscale", "status", "--json") or "{}")
        host = (status.get("Self", {}).get("DNSName") or "").rstrip(".")
        if status.get("BackendState") != "Running" or not host:
            raise SystemExit("tailscale is not running here, so there is no https address to check with")
    droid = load("droid", "check-android-emulator.py") if emulator else None
    if droid:
        droid.mac.passed, droid.mac.failed = mac.passed, mac.failed
        droid.preflight()
    ios = load("ios", "check-ios-simulator.py") if simulator else None
    if ios:
        ios.mac.passed, ios.mac.failed = mac.passed, mac.failed
        ios_app, _ = ios.preflight()
    if not phone and not mac.APP.exists():
        raise SystemExit(f"{mac.APP} is missing; the header of this script says what to build")

    gate = Gate()
    work = Path(tempfile.mkdtemp(prefix="canopy-gate-"))
    stops: list = []
    ports: list[int] = []
    if not box:
        taken = mac.run("tailscale", "serve", "status")
        ports = [p for p in random.sample(range(21000, 28999), 12) if f":{p}" not in taken][:2]
        gate.backend, gate.origin = (f"https://{host}:{p}" for p in ports)
    app = None
    setup = "main" if phone else "setup"
    call = (lambda cmd, args="{}": f"window.__TAURI__.core.invoke('{cmd}',{args})") if emulator or box else mac.call_of
    codes: list[str] = []

    def screen(why: str, timeout: float = 25) -> bool:
        """The app's own sign-in screen, opened for this reason and naming the backend."""
        return app.until(setup, f"location.pathname==='/setup.html'&&new URLSearchParams(location.search).get('why')==='{why}'&&document.body.dataset.ready==='yes'"
                         f"&&!document.getElementById('signin').hidden&&document.getElementById('signin-host').textContent==='{host}'", timeout)

    def press() -> str:
        """Presses the screen's button, and gives the address the browser is sent to."""
        since = app.mark()
        app.ask(f"eval {setup} document.getElementById('signin-open').click()")
        found = app.line(r"^APP-OPEN (\S+)", since, 15)
        return found.group(1) if found else ""

    def link(code: str) -> None:
        codes.append(code)
        app.ask(f"link canopy://signed-in?code={code}")

    def shows(path: str) -> bool:
        return app.until("main", f"location.href==='{gate.backend}{path}'&&document.readyState==='complete'&&document.title==='backend'", 25)

    try:
        if box:
            stops.append(box.Desktop(work).stop)
        fronts = []
        for i, guarded in enumerate((True, False)):
            server = ThreadingHTTPServer(("127.0.0.1", 0), gate.handler(guarded))
            threading.Thread(target=server.serve_forever, daemon=True).start()
            stops.append(server.shutdown)
            if box:
                fronts.append(box.Front("a", server.server_address[1]))
            else:
                stops.append(Front(host, ports[i]).to(server.server_address[1]).stop)
        if box:
            gate.backend, gate.origin = (front.origin for front in fronts)

        if droid:
            droid.adb("install", "-r", str(droid.APK))
            droid.shell(f"pm clear {droid.PACKAGE}")
            app = droid.Phone()
            app.start()
            check(app.setup("first-run"), "the app starts on its setup screen")
            app.ask("open-print")
            droid.connect(app, gate.backend)
        elif ios:
            ios.simctl("terminate", ios.BUNDLE)
            ios.simctl("uninstall", ios.BUNDLE)
            installed = ios.simctl("install", str(ios_app), timeout=300)
            if installed.returncode != 0:
                raise SystemExit(f"the app did not install on canopy-check:\n{installed.stdout}{installed.stderr}")
            app = ios.Sim(work)
            app.start()
            check(app.setup("first-run"), "the app starts on its setup screen")
            ios.connect(app, gate.backend)
        else:
            app = mac.App(work, "app", [gate.backend], "memory")

        # ---------- a first sign-in ----------
        check(screen("signin"), "a backend behind a gate gets the app's own sign-in screen, which names it")
        if not phone:
            check(app.windows() == ["setup"], "and the window that showed the gate's page is gone", app.windows())
        start = press()
        asked = parse_qs(urlsplit(start).query)
        check(start.startswith(f"{gate.origin}/_gate/app?") and sorted(asked) == ["challenge", "next"] and asked["next"] == [gate.backend + "/"],
              "its button opens the gate where the gate said, with a challenge and the backend's address", start)
        again = press()
        check(again == start, "a second press opens the same address, so either page in the browser will do")

        link(secrets.token_urlsafe(32))
        check(screen("signin-again"), "a code the gate did not give signs nobody in, and the app offers the sign-in again")
        start = press()
        check(parse_qs(urlsplit(start).query).get("challenge") != asked["challenge"], "with a new secret")
        code = gate.code(start)
        link(code)
        check(shows("/"), "the gate's code brings the window to the backend")
        check(app.windows() == ["main"], "and the sign-in screen is gone", app.windows())
        hello = app.call("main", call("hello") if emulator or box else mac.HELLO)
        check(bool(hello.get("ok")) and "gate_sign_in" in hello["v"]["commands"], "its page reaches the shell, which can sign in at a gate", hello.get("e"))

        since = app.mark()
        link(code)
        check(app.line(r"canopy dropped a sign-in it did not start", since, 15) is not None and shows("/"), "the same link again does nothing")

        # ---------- a page that asks for a sign-in itself ----------
        app.ask("eval main history.replaceState(null,'','/?view=shells')")
        since = app.mark()
        login = gate.login(f"https://{host}:1/api/auth")
        got = app.call("main", call("gate_sign_in", f"{{login:{json.dumps(login)}}}"))
        found = app.line(r"^APP-OPEN (\S+)", since, 15)
        start = found.group(1) if found else ""
        check(bool(got.get("ok")) and parse_qs(urlsplit(start).query).get("next") == [gate.backend + "/"],
              "a page can ask for the sign-in a second backend's gate named, for its own window", got)
        gate.sessions.clear()
        link(gate.code(start))
        check(shows("/?view=shells"), "and the window comes back to the address it was on, with a session")
        for what, bad in (("a gate somewhere else", login.replace(host, "auth.example.com", 1)), ("a gate that offers the app nothing", login.replace("handoff", "other")), ("a path to another host", login.replace("%2F_gate", "%2F%2Fevil.example"))):
            got = app.call("main", call("gate_sign_in", f"{{login:{json.dumps(bad)}}}"))
            check(not got.get("ok") and "cannot sign in there" in got.get("e", ""), f"{what} is refused", got)

        # ---------- a session that ends under an open page ----------
        gate.sessions.clear()
        since = app.mark()
        app.ask("eval main location.reload()")
        check(screen("signin"), "a page whose session ended gets the sign-in screen when it loads again")
        check(app.line(r"^APP-OPEN", since, 1) is None, "and nothing was opened in the browser unasked")
        gate.fail_redeem = True
        link(gate.code(press()))
        check(screen("signin-again"), "a gate that fails half-way leaves the person on the sign-in screen")
        gate.fail_redeem = False
        link(gate.code(press()))
        check(shows("/?view=shells"), "and the next try goes through to the page the window was on")

        if ios:
            gate.sessions.clear()
            app.ask("eval main location.reload()")
            screen("signin")
            start = press()
            app.leave()
            code = gate.code(start)
            codes.append(code)
            app.open_link(f"canopy://signed-in?code={code}")
            check(shows("/?view=shells"), "a real link from the system, with the app off the screen, brings it back signed in")

        if phone:
            app.leave()
            app.terminate() if ios else app.force_stop()
            time.sleep(1)
            app.start()
            check(app.until("main", f"location.origin==='{gate.backend}'&&document.title==='backend'", 30), "the session is still there after the app left the screen and was ended")
            if ios:
                ios.show_backends(app)
            else:
                app.ask("open-print")
                app.ask(f"eval main {call('show_backends')}")
            check(app.setup("manage"), "the page opens the backends screen")
        else:
            app.ask("eval main window.open(location.origin+'/?view=x','canopy:check','popup=yes,width=500,height=400')")
            check(app.line(r"^APP-WINDOW pop-\d+ opened", 0, 15) is not None, "a popout opens")
            pop = next((w for w in app.windows() if w.startswith("pop-")), "pop-1")
            app.until(pop, "document.title==='backend'")
            gate.sessions.clear()
            app.ask(f"eval {pop} location.reload()")
            check(screen("signin") and app.windows() == ["main", "setup"], "a popout the gate turns away closes, and main keeps its page", app.windows())
            link(gate.code(press()))
            check(shows("/?view=shells") and app.windows() == ["main"], "and main comes back signed in where it was", app.windows())
            app.ask("menu backends")
            app.until("setup", "document.body.dataset.ready==='yes'", 20)

        # ---------- an invite ----------
        gate.sessions.clear()
        app.ask(f"eval {setup} document.getElementById('address').value={json.dumps(gate.backend + '/?join=cnv_CHECK')};document.querySelector('#connect button').click()")
        check(screen("signin"), "an invite link behind a gate gets the sign-in screen")
        start = press()
        check("CHECK" not in start and start != "", "the browser is not told the invite's code", start)
        link(gate.code(start))
        check(shows("/?join=cnv_CHECK"), "and the window opens the invite once it is signed in")

        if droid:
            def back_leaves(presses: int) -> bool:
                for _ in range(presses):
                    app.key(4)
                    time.sleep(1.5)
                    if droid.PACKAGE not in droid.front():
                        return True
                return False

            # The session has ended and the app starts again, on the sign-in screen alone.
            gate.sessions.clear()
            app.force_stop()
            app.start()
            check(screen("signin") and back_leaves(1), "the back key leaves the app from the sign-in screen, and does not load the gate's page again", droid.front())
            # Opened again at once, four times: the start can meet the old process on its way out.
            back = 0
            for n in range(4):
                app.start()
                back += screen("signin")
                if n < 3:
                    back_leaves(1)
            check(back == 4, "which is there when the app comes back at once, four times of four", back)
            app.ask("open-print")
            link(gate.code(press()))
            check(shows("/") and back_leaves(1), "and it leaves the app from the backend's page, with no sign-in under it", droid.front())

        out = app.output()
        check(bool(gate.secrets) and not any(s in out for s in gate.secrets), "the app printed no secret")
        check(not any(code in line for code in codes for line in out.splitlines() if not line.startswith("APP-ASK")), "and no code")
    finally:
        if app and failed_any() and os.environ.get("CANOPY_CHECK_KEEP"):
            print("\n".join(line for line in app.output().splitlines()[-60:]))
        if app:
            app.stop()
        if droid:
            droid.shell(f"pm clear {droid.PACKAGE}")
        if ios:
            ios.simctl("terminate", ios.BUNDLE)
            ios.simctl("uninstall", ios.BUNDLE)
        for stop in reversed(stops):
            try:
                stop()
            except Exception as err:  # every stop gets its turn
                print(f"a cleanup step failed: {err}", file=sys.stderr)
        shutil.rmtree(work, ignore_errors=True)
    print(f"{'FAIL' if mac.failed else 'PASS'} {len(mac.passed)} of {len(mac.passed) + len(mac.failed)} checks passed", flush=True)
    return 1 if mac.failed else 0


def failed_any() -> bool:
    return bool(mac.failed)


if __name__ == "__main__":
    sys.exit(main())
