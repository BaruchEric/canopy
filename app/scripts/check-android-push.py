#!/usr/bin/env python3
"""Checks push to the Android app on canopy's own emulator, through the real Firebase.

    bash app/scripts/firebase-config.sh <google account>    (once)
    bash app/scripts/android-emulator.sh start
    eval "$(bash app/scripts/android-emulator.sh env)"
    (cd app && bunx tauri android build --debug --target aarch64 --apk --ci)
    python3 app/scripts/check-android-push.py [path/to/fcm.json]

It needs what check-android-emulator.py needs, a network, and a Firebase key that may send,
by default ~/.config/canopy/push/fcm.json. The scratch server gets a copy of the key, which
goes when the check ends, and nothing prints it or a phone's token. Without the key it says
SKIP and exits 2.

A run that fails is pushed after Android ended the app, which takes the 90 seconds a backend
holds a push while a page was open a moment ago. The pushes that must show nothing are sent
by this file with the same key, each followed by one that must show, so a push that is only
late does not pass for one the phone dropped.
"""

import base64
import importlib.util
import json
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

_spec = importlib.util.spec_from_file_location("droid", Path(__file__).with_name("check-android-emulator.py"))
assert _spec and _spec.loader
droid = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(droid)
mac, check, adb, shell, notices, until_true = droid.mac, droid.check, droid.adb, droid.shell, droid.notices, droid.until_true

ROW = droid.NOTIFY_ROW
WORDS = droid.NOTIFY_WORDS
PUSH_BOX = f"({ROW}).querySelectorAll('input')[1]"
TOKEN_URL = "https://oauth2.googleapis.com/token"


class Sender:
    """Sends to one phone as a backend does. openssl signs, with the key on its standard input."""

    def __init__(self, key: Path, work: Path) -> None:
        self.key = json.loads(key.read_text())
        part = lambda value: base64.urlsafe_b64encode(json.dumps(value).encode()).rstrip(b"=").decode()
        now = int(time.time())
        claims = {"iss": self.key["client_email"], "scope": "https://www.googleapis.com/auth/firebase.messaging", "aud": TOKEN_URL, "iat": now, "exp": now + 3600}
        signed = f"{part({'alg': 'RS256', 'typ': 'JWT'})}.{part(claims)}"
        data = work / "assertion"
        data.write_text(signed)
        made = subprocess.run(["openssl", "dgst", "-sha256", "-sign", "/dev/stdin", str(data)], input=self.key["private_key"].encode(), capture_output=True, timeout=20, check=True).stdout
        jwt = f"{signed}.{base64.urlsafe_b64encode(made).rstrip(b'=').decode()}"
        form = urllib.parse.urlencode({"grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer", "assertion": jwt}).encode()
        with urllib.request.urlopen(urllib.request.Request(TOKEN_URL, data=form), timeout=20) as answer:
            self.access = json.load(answer)["access_token"]

    def send(self, to: dict[str, str], key: str, title: str, page: str | None = None) -> str:
        """The answer in a word: sent, or Google's own code."""
        data = {"page": page or to["page"], "key": key, "title": title, "body": "from the check", "url": "/?view=shells"}
        body = {"message": {"token": to["token"], "android": {"priority": "HIGH", "ttl": "60s"}, "data": data}}
        ask = urllib.request.Request(
            f"https://fcm.googleapis.com/v1/projects/{self.key['project_id']}/messages:send",
            data=json.dumps(body).encode(),
            headers={"Authorization": f"Bearer {self.access}", "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(ask, timeout=20):
                return "sent"
        except urllib.error.HTTPError as err:
            found = re.search(r'"errorCode": *"([A-Z_]+)"', err.read().decode())
            return found.group(1) if found else str(err.code)


def ended() -> bool:
    """Ends the app as Android does, which leaves its notices and its pushes alone."""
    return until_true(lambda: not shell(f"am kill {droid.PACKAGE}; pidof {droid.PACKAGE}").strip(), 20)


def main() -> int:
    args = [a for a in sys.argv[1:] if a != "--keep"]
    source = Path(args[0]) if args else Path.home() / ".config/canopy/push/fcm.json"
    if not source.exists():
        print(f"SKIP: no Firebase key at {source}")
        return 2
    droid.preflight()
    # Ended early, it still cleans up: the work folder holds a copy of the key.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("ended early"))
    work = Path(tempfile.mkdtemp(prefix="canopy-android-push-"))
    port = mac.free_port()
    a = f"http://127.0.0.1:{port}"
    server = None
    phone = None
    kept: dict[str, str] = {}
    try:
        server = mac.Server(work, "a", [a], port)
        push = server.dir / "config/push"
        adb("reverse", f"tcp:{port}", f"tcp:{port}")
        installed = adb("install", "-r", str(droid.APK), timeout=300)
        if "Success" not in installed.stdout:
            raise SystemExit(f"the APK did not install:\n{installed.stdout}{installed.stderr}")
        adb("shell", "pm", "clear", droid.PACKAGE)
        shell(f"pm grant {droid.PACKAGE} android.permission.POST_NOTIFICATIONS")
        droid.reconnect_push()
        phone = droid.Phone()
        phone.start()
        phone.setup("first-run")
        droid.connect(phone, a.removeprefix("http://"))
        mac.on(phone, a)
        check(mac.sign_in(phone, "main", server.code()), "a scratch backend's page is signed in")
        check("push_on" in (phone.call("main", f"{droid.INVOKE}('hello').then(v=>v.commands)").get("v") or []), "the shell offers push")
        for cmd in ("on", "off"):
            got = phone.call("main", f"{droid.INVOKE}('plugin:canopy-push|{cmd}',{{origin:'{a}'}})")
            check(got.get("ok") is False, f"a page may not call the push plugin's own {cmd}", got)

        def entries() -> list[dict]:
            file = push / "subscriptions.json"
            held = json.loads(file.read_text()) if file.exists() else []
            return held if isinstance(held, list) else held.get("subs", held.get("subscriptions", []))

        def flip() -> None:
            phone.ask(f"eval main {PUSH_BOX}.click()")
            time.sleep(0.5)
            phone.until("main", f"!{PUSH_BOX}.disabled", 40)

        # The switch, first on a backend with no key.
        droid.open_device_tab(phone)
        words = phone.value("main", WORDS) or ""
        check("push when canopy is closed" in words and "goes through Google, which can read" in words, "the row says a push goes through Google", words)
        flip()
        check(phone.until("main", f"({ROW}).innerText.includes('cannot push to a phone')", 10), "a backend without a Firebase key says so", phone.value("main", WORDS))
        check(entries() == [], "and keeps nothing", len(entries()))
        flip()
        shutil.copyfile(source, push / "fcm.json")
        (push / "fcm.json").chmod(0o600)
        flip()
        check(phone.until("main", f"({ROW}).innerText.includes('Subscribed as')", 40), "with the key in place the phone subscribes, and the server was not started again", phone.value("main", WORDS))
        check("From then on push brings you what waits" in (phone.value("main", WORDS) or ""), "and the row says push takes over once Android stops the app", phone.value("main", WORDS))
        held = entries()
        check(len(held) == 1 and "fcm" in held[0], "the backend holds one phone", len(held))
        kept = held[0]["fcm"]
        check(a not in json.dumps(kept) and str(port) not in kept["page"], "and an id for the page that is no address")

        # The button, with the app in front.
        phone.ask(f"eval main [...({ROW}).querySelectorAll('button')].find(b=>b.textContent==='send a test').click()")
        check(until_true(lambda: "test" in notices(), 30), "the test button brings a notice through Google", notices())
        check(phone.until("main", f"({ROW}).innerText.includes('sent to 1 device')", 10), "and the row says where it went", phone.value("main", WORDS))
        phone.shot(work / "1-test.png")

        # A run whose claude fails, with the page there to see it. The backend holds its push.
        run = phone.call(
            "main",
            "(async()=>{const h={'Content-Type':'application/json','X-Canopy-Token':localStorage.getItem('canopy.token.'+location.origin)};"
            "const {repos}=await(await fetch('/api/tree',{headers:h})).json();"
            "const r=await fetch('/api/repos/run?id='+encodeURIComponent(repos[0].id),{method:'POST',headers:h,body:JSON.stringify({action:'chat',harness:'claude',note:'hello'})});"
            "const v=await r.json();if(!v.id)throw new Error(r.status+' '+v.error);return v.id})()",
        )
        began = time.monotonic()
        check(run.get("ok") is True, "a run starts whose claude fails", run)

        # What the phone must drop.
        sender = Sender(source, work)
        phone.until("main", "document.visibilityState==='visible'", 5)
        sent = [sender.send(kept, "check:front", "In front"), sender.send(kept, "check:other", "Another page", "0" * 32), sender.send(kept, "test", "Marker")]
        check(sent == ["sent"] * 3, "Google takes three pushes", sent)
        came = until_true(lambda: notices().get("test") == "Marker", 30)
        time.sleep(3)
        check(came and "check:front" not in notices(), "a push with the app in front shows nothing", notices())
        phone.leave()
        time.sleep(2)  # Android says the app has left the screen a moment after the page knows
        sent = [sender.send(kept, "check:other", "Another page", "0" * 32), sender.send(kept, "check:away", "Away")]
        came = until_true(lambda: "check:away" in notices(), 30)
        time.sleep(3)
        check(came, "a push with the app off the screen shows", (sent, notices()))
        check("check:other" not in notices(), "and one for a page id the phone does not know shows nothing", notices())

        # The real thing: the run failed a while ago, and by the time the backend pushes it the
        # app is gone.
        key = f"failed:run:{run.get('v')}"
        phone.leave()
        check(ended(), "Android ends the app")
        check(key not in notices(), "before anything about the run was shown", notices())
        check(until_true(lambda: key in notices(), 130), f"the run's failure reaches a phone with no canopy running", notices())
        print(f"     {round(time.monotonic() - began)} s after it failed", flush=True)
        phone.shot(work / "2-cold.png")
        title = notices().get(key, "?")
        phone.key(3)
        ended()
        check(phone.tap_notice(title), "which is in the shade", title)
        check(mac.on(phone, a) and phone.until("main", "document.querySelector('.app')", 30), "a tap on it starts the app on that backend", phone.href())
        check(phone.until("main", "location.search.includes('repo')||!!document.querySelector('.panel')", 15), "at the run's repo", phone.href())
        check(key not in notices() and "check:away" in notices(), "and takes that notice away and no other", notices())
        phone.shot(work / "3-tapped.png")

        # After a start the page sends the token it holds again, under the same entry.
        check(until_true(lambda: len(entries()) == 1 and entries()[0]["fcm"] == kept, 10), "a new start keeps the one entry", len(entries()))

        # Off, and on again, is a new start: the phone's old token is dead.
        droid.open_device_tab(phone)
        flip()
        check(until_true(lambda: entries() == [], 10), "push turned off takes the phone off the backend", len(entries()))
        dead = lambda to: until_true(lambda: sender.send(to, "check:dead", "Dead") == "UNREGISTERED", 40)
        check(dead(kept), "and Google no longer knows its token")
        flip()
        check(until_true(lambda: len(entries()) == 1, 40) and entries()[0]["fcm"] != kept, "turned on again it subscribes with a new token and page id", len(entries()))
        kept = entries()[0]["fcm"]

        # A backend removed on the setup screen stops pushing at once.
        phone.call("main", f"{droid.INVOKE}('show_backends')")
        phone.setup("manage")
        droid.press(phone, a, "Remove")
        check(phone.until("main", f"{droid.ROWS}==='[]'", 15), "the backend is removed", phone.value("main", droid.ROWS))
        check(dead(kept), "and Google no longer knows the phone's token")
        check("check:dead" not in notices(), "nor did a push for it show", notices())

        held = [kept["token"], json.loads(source.read_text())["private_key"].splitlines()[1]]
        log = server.log.read_text() + phone.output()
        check(not any(secret in log for secret in held), "no log holds a phone's token or the key")
        check("panicked" not in log, "and no panic")
        crashes = adb("logcat", "-b", "crash", "-d").stdout
        check(droid.PACKAGE not in crashes, "and nothing crashed", crashes[-600:])
    finally:
        if phone is not None:
            phone.force_stop()
            phone.stop()
        adb("reverse", "--remove", f"tcp:{port}")
        if server is not None:
            server.stop()
        # The copy of the key goes whatever happens, and so do the tokens.
        shutil.rmtree(work / "a/config/push", ignore_errors=True)
        (work / "assertion").unlink(missing_ok=True)
        if mac.failed or "--keep" in sys.argv[1:]:
            print(f"kept {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)
    print(f"{'FAIL' if mac.failed else 'PASS'} {len(mac.passed)} of {len(mac.passed) + len(mac.failed)} checks passed", flush=True)
    return 1 if mac.failed else 0


if __name__ == "__main__":
    sys.exit(main())
