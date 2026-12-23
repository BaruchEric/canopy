#!/usr/bin/env python3
"""Checks the Linux app's debug build, on a desktop of the check's own.

    bash app/scripts/linux-box.sh build
    bash app/scripts/linux-box.sh check

Run it through linux-box.sh, in its container: it starts an X server, a window manager, a session
bus, a keyring, a sound server, a tray and a notification service, and it needs the certificate
the container's image trusts. It drives the debug app through its ask file, against scratch
canopy servers that enforce sign-in, two of them on https. Tokens are compared by their SHA-256
inside the page, and the app's output must hold none.

It covers sign-in and the keyring over a restart, who may call the shell, popouts, links,
downloads, notices, the tray, the microphone, the zoom keys, and what the app does with no
keyring and no tray. It does not cover Wayland or a graphics card: check-linux-appimage.py starts
the AppImage under a Wayland compositor, and the rest needs a person at a real desktop.
"""

from __future__ import annotations

import array
import http.server
import importlib.util
import io
import json
import math
import os
import re
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import wave
from pathlib import Path

HERE = Path(__file__).resolve().parent


def load(name: str, file: str):
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


mac = load("check_https_bridge", "check-https-bridge.py")
mac.APP = Path("/target/app/debug/canopy-app")
mac.SERVER = Path("/target/server/release/canopy-rs")
check, failed, passed = mac.check, mac.failed, mac.passed
TLS = Path("/check-tls")

INVOKE = "window.__TAURI__.core.invoke"
HELLO = f"{INVOKE}('hello')"
SUMMARY = mac.SUMMARY.replace(mac.HELLO, HELLO)
KEYS = f"{HELLO}.then(v=>Object.keys(v.tokens).sort())"


class Front:
    """An https address in front of a local port. It passes bytes on, websockets too, and can
    hold each new connection back for a while."""

    def __init__(self, name: str, target: int):
        self.target = target
        self.wait = 0.0
        self.ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.ctx.load_cert_chain(TLS / "cert.pem", TLS / "key.pem")
        self.sock = socket.create_server(("127.0.0.1", 0))
        self.origin = f"https://{name}.canopy.test:{self.sock.getsockname()[1]}"
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self) -> None:
        while True:
            try:
                plain, _ = self.sock.accept()
            except OSError:
                return
            threading.Thread(target=self.one, args=(plain,), daemon=True).start()

    def one(self, plain: socket.socket) -> None:
        try:
            time.sleep(self.wait)
            near = self.ctx.wrap_socket(plain, server_side=True)
            far = socket.create_connection(("127.0.0.1", self.target))
        except OSError:
            plain.close()
            return
        threading.Thread(target=self.pipe, args=(near, far), daemon=True).start()
        self.pipe(far, near)

    @staticmethod
    def pipe(a: socket.socket, b: socket.socket) -> None:
        try:
            while data := a.recv(65536):
                b.sendall(data)
        except (OSError, ValueError):
            pass
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


# What a page from another origin tries when a backend's page frames it, and what it tells its
# parent. It guesses at Tauri's key, which it does not have.
STRANGER = """<!doctype html><script>
(async()=>{const got={};
const say=()=>parent.postMessage({stranger:{...got}},'*');
const soon=(p)=>Promise.race([p,new Promise((_,no)=>setTimeout(()=>no(new Error('no answer')),4000))]);
got.tauri=typeof window.__TAURI__;
got.port=typeof (window.webkit&&webkit.messageHandlers&&webkit.messageHandlers.ipc);say();
const h=k=>({'Content-Type':'application/json','Tauri-Callback':'1','Tauri-Error':'2',...(k?{'Tauri-Invoke-Key':k}:{})});
for(const [n,k] of [['bare',''],['guess','abc']])
 try{const r=await soon(fetch('ipc://localhost/hello',{method:'POST',body:'{}',headers:h(k)}));got[n]=r.status+' '+(r.headers.get('Tauri-Response')||'')+' '+(await r.text()).slice(0,80)}catch(e){got[n]=String(e)}
say();
try{await soon(navigator.mediaDevices.getUserMedia({audio:true}));got.mic='given'}catch(e){got.mic=String(e)}
got.done=true;say()})()
</script>"""


class Stranger(http.server.BaseHTTPRequestHandler):
    """The other origin's server. It also takes what a page reports as it leaves."""

    told: list[str] = []

    def do_GET(self) -> None:
        body = STRANGER.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        Stranger.told.append(self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode())
        self.send_response(204)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()

    def log_message(self, format: str, *args: object) -> None:
        pass


class Speech(http.server.BaseHTTPRequestHandler):
    """A stand-in speech model: it keeps each clip's length in seconds and its loudest sample."""

    heard: list[tuple[float, int]] = []

    def do_POST(self) -> None:
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        at = body.find(b"RIFF")
        if at >= 0:
            with wave.open(io.BytesIO(body[at:])) as clip:
                samples = array.array("h", clip.readframes(clip.getnframes()))
                Speech.heard.append((round(len(samples) / clip.getframerate(), 2), max(map(abs, samples), default=0)))
        answer = json.dumps({"text": "heard in the box"}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(answer)))
        self.end_headers()
        self.wfile.write(answer)

    def log_message(self, format: str, *args: object) -> None:
        pass


class Part:
    """A tray or a notification service (linux-desktop.py)."""

    def __init__(self, what: str):
        self.lines: list[str] = []
        self.proc = subprocess.Popen([sys.executable, str(HERE / "linux-desktop.py"), what], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        threading.Thread(target=self.read, daemon=True).start()
        if not self.line(r"^READY"):
            raise SystemExit(f"the check's own {what} did not start")

    def read(self) -> None:
        assert self.proc.stdout
        for line in self.proc.stdout:
            self.lines.append(line.rstrip("\n"))

    def order(self, line: str) -> None:
        assert self.proc.stdin
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()

    def line(self, pattern: str, since: int = 0, timeout: float = 10) -> re.Match[str] | None:
        end = time.time() + timeout
        while time.time() < end:
            for text in self.lines[since:]:
                if found := re.search(pattern, text):
                    return found
            time.sleep(0.05)
        return None

    def notice(self, title: str, since: int = 0) -> dict | None:
        found = self.line(rf'^NOTICE (.*"title": "{re.escape(title)}".*)$', since)
        return json.loads(found.group(1)) if found else None

    def menu(self) -> list[str]:
        since = len(self.lines)
        self.order("menu")
        found = self.line(r"^MENU (.*)$", since)
        return json.loads(found.group(1)) if found else []

    def stop(self) -> None:
        self.proc.kill()
        self.proc.wait()


class Desktop:
    """The X server, the window manager, the session bus, the keyring and the sound server."""

    def __init__(self, work: Path):
        self.procs: list[subprocess.Popen] = []
        run, home = work / "run", work / "desk-home"
        run.mkdir(mode=0o700)
        home.mkdir()
        os.environ.update(XDG_RUNTIME_DIR=str(run), HOME=str(home), GDK_BACKEND="x11", LIBGL_ALWAYS_SOFTWARE="1", NO_AT_BRIDGE="1")
        for name in ("WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS"):
            os.environ.pop(name, None)
        read, write = os.pipe()
        self.start("Xvfb", "-displayfd", str(write), "-screen", "0", "1440x960x24", "-nolisten", "tcp", pass_fds=(write,))
        os.close(write)
        os.environ["DISPLAY"] = ":" + os.read(read, 16).decode().strip()
        self.start("openbox")
        os.environ["DBUS_SESSION_BUS_ADDRESS"] = self.bus()
        self.start("gnome-keyring-daemon", "--foreground", "--components=secrets", "--unlock", stdin=b"check\n")
        self.start("pulseaudio", "--daemonize=no", "--exit-idle-time=-1", "-n", "-L", "module-native-protocol-unix", "-L", "module-null-sink sink_name=check", "-L", "module-remap-source source_name=tone master=check.monitor")
        # What the microphone hears. PulseAudio's own sine source hands its sound over in
        # pieces of 2 seconds, which no microphone does.
        tone = work / "tone.raw"
        tone.write_bytes(array.array("h", (int(12000 * math.sin(2 * math.pi * 440 * i / 48000)) for i in range(48000))).tobytes() * 600)
        for _ in range(100):
            ready = subprocess.run(["pactl", "set-default-source", "tone"], capture_output=True, check=False).returncode == 0
            if ready and "org.freedesktop.secrets" in subprocess.run(["dbus-send", "--session", "--print-reply", "--dest=org.freedesktop.DBus", "/", "org.freedesktop.DBus.ListNames"], capture_output=True, text=True, check=False).stdout:
                self.start("pacat", "--playback", "--device=check", "--rate=48000", "--channels=1", "--format=s16le", "--latency-msec=50", str(tone))
                return
            time.sleep(0.1)
        raise SystemExit("the check's desktop did not come up")

    def start(self, *cmd: str, stdin: bytes | None = None, pass_fds: tuple[int, ...] = ()) -> subprocess.Popen:
        proc = subprocess.Popen(cmd, stdin=subprocess.PIPE if stdin else subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, pass_fds=pass_fds)
        if stdin and proc.stdin:
            proc.stdin.write(stdin)
            proc.stdin.close()
        self.procs.append(proc)
        return proc

    def bus(self, *more: str) -> str:
        proc = subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1", *more], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        self.procs.append(proc)
        assert proc.stdout
        return proc.stdout.readline().strip()

    def stop(self) -> None:
        for proc in reversed(self.procs):
            proc.kill()
            proc.wait()


def keys(*names: str, window: str = "canopy") -> None:
    """Presses keys in the app's window, as a person at the keyboard."""
    found = subprocess.run(["xdotool", "search", "--onlyvisible", "--class", window], capture_output=True, text=True, check=False).stdout.split()
    if found:
        subprocess.run(["xdotool", "windowactivate", "--sync", found[-1]], capture_output=True, check=False)
    subprocess.run(["xdotool", "key", "--clearmodifiers", *names], capture_output=True, check=False)


def click(app, selector: str) -> None:
    """Clicks something on window `main`'s page with the pointer."""
    at = app.value("main", f"JSON.stringify((e=>{{if(!e)return null;const r=e.getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2]}})(document.querySelector('{selector}')))")
    found = subprocess.run(["xdotool", "search", "--onlyvisible", "--class", "canopy"], capture_output=True, text=True, check=False).stdout.split()
    if at and found:
        subprocess.run(["xdotool", "mousemove", "--window", found[-1], str(round(at[0])), str(round(at[1])), "click", "1"], capture_output=True, check=False)


def running() -> int:
    """How many apps run on this part's session bus. The other parts have their own."""
    mine = f"DBUS_SESSION_BUS_ADDRESS={os.environ['DBUS_SESSION_BUS_ADDRESS']}".encode()
    n = 0
    for pid in subprocess.run(["pgrep", "-x", "canopy-app"], capture_output=True, text=True, check=False).stdout.split():
        try:
            n += mine in Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
        except OSError:
            pass
    return n


def link_of(origin: str, path: str) -> str:
    from urllib.parse import quote

    return f"canopy://open?backend={quote(origin, safe='')}&path={quote(path, safe='')}"


class Bench:
    """What one part of the check runs on: a desktop, the scratch servers and the apps."""

    def __init__(self, name: str):
        self.work = Path(tempfile.mkdtemp(prefix=f"canopy-linux-{name}-"))
        self.name = name
        self.shots = Path(os.environ["CANOPY_CHECK_SHOTS"]) if os.environ.get("CANOPY_CHECK_SHOTS") else None
        if self.shots:
            self.shots.mkdir(parents=True, exist_ok=True)
        self.apps: list = []
        self.codes: list[str] = []
        self.stops: list = []
        self.desk = Desktop(self.work)
        self.stops.append(self.desk.stop)

    def server(self, name: str, https: bool = True, more: dict[str, str] | None = None) -> tuple[Front | None, str, str]:
        """A scratch server: its https front, its origin and its first sign-in code."""
        port = mac.free_port()
        front = Front(name, port) if https else None
        server = mac.Server(self.work, name, [front.origin] if front else [], port, more)
        self.stops.append(server.stop)
        self.codes.append(server.code())
        return front, front.origin if front else server.http, self.codes[-1]

    def app(self, name: str, backends: list[str], vault: str):
        self.apps.append(mac.App(self.work, name, backends, vault))
        return self.apps[-1]

    def part(self, what: str) -> Part:
        self.stops.append((part := Part(what)).stop)
        return part

    def shot(self, name: str) -> None:
        if self.shots:
            subprocess.run(["import", "-window", "root", str(self.shots / f"{name}.png")], check=False, capture_output=True)

    def end(self) -> None:
        text = "\n".join(app.output() for app in self.apps)
        for code in self.codes:
            text = text.replace(code, "")
        check(bool(text) and "cnp_" not in text and "CHECKSENTINEL" not in text, "the app printed no token")
        if failed:
            self.shot(f"{self.name}-end")
        for app in self.apps:
            app.stop()
        for stop in reversed(self.stops):
            try:
                stop()
            except Exception as err:  # every stop gets its turn
                print(f"a cleanup step failed: {err}", file=sys.stderr)
        if failed and self.shots:
            for i, app in enumerate(self.apps):
                (self.shots / f"{self.name}-app{i + 1}.out").write_text("\n".join(app.lines))
        shutil.rmtree(self.work, ignore_errors=True)


def sign_in_part(bench: Bench) -> None:
    """Sign-in, the keyring, and who may call the shell."""
    side = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Stranger)
    threading.Thread(target=side.serve_forever, daemon=True).start()
    x = Front("x", side.server_address[1])
    a, _, code_a = bench.server("a")
    b, _, code_b = bench.server("b")
    assert a and b
    bench.part("tray")
    key_a, key_b = f"canopy.token.{a.origin}", f"canopy.token.{b.origin}"

    # ---------- sign-in and the keyring ----------
    app = bench.app("app1", [a.origin, b.origin], "keychain")
    check(mac.on(app, a.origin), "the app opens its first https backend")
    first = app.call("main", SUMMARY)
    check(first.get("ok") and first["v"]["vault"] == "ok" and first["v"]["tokens"] == {}, "an https page's hello is answered, with no tokens yet", first)
    check(app.value("main", mac.NOTE) == [], "the page says nothing about a missing bridge", app.value("main", mac.NOTE))
    check(mac.sign_in(app, "main", code_a), "a first code typed on the page signs it in")
    mine = app.call("main", SUMMARY)
    hash_a = (mine.get("v") or {}).get("tokens", {}).get(key_a)
    check(bool(hash_a), "the sign-in is in the app's token store", mine)
    check(app.value("main", mac.KEPT) == [], "and not in the page's own storage", app.value("main", mac.KEPT))
    held = subprocess.run(["secret-tool", "lookup", "service", "ca.beric.canopy", "username", a.origin], capture_output=True, text=True, check=False).stdout
    check(key_a in held, "the desktop's keyring holds it under canopy's name")
    bench.shot("board")

    # ---------- who may call ----------
    port = app.value("main", "JSON.stringify([typeof (window.webkit&&webkit.messageHandlers&&webkit.messageHandlers.ipc),(()=>{try{window.ipc.postMessage('x');return 'sent'}catch{return 'threw'}})()])")
    check(port == ["undefined", "threw"], "the window has no message handler, so a call has one way in", port)
    app.ask(f"eval main window.addEventListener('message',e=>{{if(e.data&&e.data.stranger)window.__stranger=e.data.stranger}});const f=document.createElement('iframe');f.src='{x.origin}/';document.body.append(f)")
    app.until("main", "window.__stranger&&window.__stranger.done", 20)
    got = app.value("main", "JSON.stringify(window.__stranger||null)") or {}
    check(got.get("tauri") == "undefined" and got.get("port") == "undefined", "a frame from another origin has no way to the shell on it", got)
    check(all("ok" not in str(got.get(k, "ok")).split() for k in ("bare", "guess")), "and its own calls to the shell's protocol are refused", got)
    check(got.get("mic") not in (None, "given"), "and it gets no microphone", got.get("mic"))

    # ---------- a popout ----------
    app.ask("eval main window.__pop=window.open(location.origin+'/?view=shells','canopy:check','popup=yes,width=760,height=520')")
    check(app.line(r"^APP-WINDOW pop-\d+ opened", 0, 15) is not None, "a window the page opens is a popout")
    pop = next((w for w in app.windows() if w.startswith("pop-")), "pop-1")
    check(app.until(pop, "document.querySelector('.app')&&!document.querySelector('.signin-first')"), "the popout's page is signed in from the keyring")
    check(app.value("main", "JSON.stringify(window.__pop!==null&&window.__pop.closed===false)") is True, "and the page that opened it holds its handle")
    port = app.value(pop, "JSON.stringify(typeof (window.webkit&&webkit.messageHandlers&&webkit.messageHandlers.ipc))")
    check(port == "undefined", "the popout has no message handler either", port)
    app.ask("eval main window.__heard=[];window.addEventListener('canopy-shell',e=>window.__heard.push(e.detail))")
    other = "canopy.token.https://other.invalid"
    wrote = app.call(pop, f"{INVOKE}('token_set',{{key:'{other}',value:['cnp','page','CHECK'+'SENTINEL'].join('_'),from:'check'}})")
    heard = app.until("main", "(window.__heard||[]).length", 6) and app.value("main", "JSON.stringify(window.__heard)")
    check(wrote.get("ok") and heard == [{"type": "token-changed", "key": other, "from": "check"}], "main hears of a token the popout wrote, by key and never by value", heard)
    app.call(pop, f"{INVOKE}('token_remove',{{key:'{other}',from:'check'}})")
    app.ask("eval main window.__blank=window.open('','canopy:blank','popup,width=400,height=300');window.__blank.document.body.textContent='written by its opener'")
    blank = app.line(r"^APP-WINDOW (pop-\d+) opened", app.mark() - 3, 10)
    label = max((w for w in app.windows() if w.startswith("pop-")), key=lambda w: int(w[4:]), default="")
    check(bool(blank) and app.until(label, "document.body.textContent==='written by its opener'", 8), "a blank popout takes what its opener writes", app.windows())
    app.ask("eval main window.__pop.close();window.__blank.close()")
    end = time.time() + 6
    while time.time() < end and app.windows() != ["main"]:
        time.sleep(0.2)
    check(app.windows() == ["main"], "popouts their page closes are gone", app.windows())

    # ---------- an address that is not listed ----------
    since = app.mark()
    app.ask(f"eval main window.__stayed=1;window.__calls=[];for(let i=0;i<12;i++)setTimeout(()=>{HELLO}.then(()=>window.__calls.push(1),e=>window.__calls.push(String(e))),i*20);setTimeout(()=>location.href='{x.origin}/',60)")
    opened = app.line(r"^APP-OPEN (\S+)", since, 15)
    check(opened is not None and opened.group(1).startswith(x.origin) and mac.on(app, a.origin, 20), "an address that is not listed goes to the browser, and the window stays")
    after = app.call("main", KEYS)
    check(after.get("v") == [key_a], "and the page can still call the shell", (after, app.value("main", "JSON.stringify([window.__stayed,window.__calls])")))

    # ---------- one backend's page in the name of another ----------
    app.ask(f"menu backend {b.origin}")
    check(mac.on(app, b.origin) and mac.sign_in(app, "main", code_b), "the second https backend takes a sign-in of its own")
    second = app.call("main", KEYS)
    check(second.get("v") == [key_b], "and reads only its own token", second)
    a.wait = 1.0
    Stranger.told.clear()
    app.ask(
        f"eval main (()=>{{let n=0;const say=(t)=>navigator.sendBeacon('{x.origin}/',t);location.href='{a.origin}/';"
        f"const t=setInterval(()=>{{if(++n>60)clearInterval(t);say('asked');{KEYS}.then(k=>say(JSON.stringify(k)),e=>say('refused: '+(e&&e.message||e)))}},25)}})()"
    )
    check(mac.on(app, a.origin, 20), "a page may send the window to another listed backend")
    a.wait = 0.0
    told, asked = set(Stranger.told), Stranger.told.count("asked")
    check(asked > 5, "the page it leaves asks for tokens meanwhile", asked)
    check(not any(key_a in line for line in told), "and never gets the next backend's", told)

    # ---------- a restart ----------
    app.stop()
    app = bench.app("app2", [a.origin], "keychain")
    check(app.until("main", "document.querySelector('.app')&&!document.querySelector('.signin-first')", 30), "a new start is signed in from the keyring")
    app.stop()


def desktop_part(bench: Bench) -> None:
    """Saved files, notices, the tray, the microphone and the zoom keys."""
    speech = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Speech)
    threading.Thread(target=speech.serve_forever, daemon=True).start()
    a, _, code = bench.server("a", more={"CANOPY_TRANSCRIBE_URL": f"http://127.0.0.1:{speech.server_address[1]}"})
    assert a
    tray = bench.part("tray")
    b_origin = "https://b.canopy.test"
    app = bench.app("app1", [a.origin, b_origin], "memory")
    check(mac.on(app, a.origin) and mac.sign_in(app, "main", code), "the app opens its backend and signs in")

    # ---------- a saved file, and its notice ----------
    denied = app.call("main", f"{INVOKE}('notify_state')")
    check(denied.get("v") == "denied", "with no notification service the permission reads as denied", denied)
    notes = bench.part("notices")
    granted = app.call("main", f"{INVOKE}('notify_state')")
    check(granted.get("v") == "granted", "and as granted once there is one", granted)
    save = "(()=>{const a=document.createElement('a');a.href=URL.createObjectURL(new Blob(['saved by the check']));a.download='canopy-check.txt';document.body.append(a);a.click();a.remove()})()"
    folder = app.dir / "home/Downloads"
    app.ask(f"eval main {save}")
    said = notes.notice("Saved canopy-check.txt")
    check((folder / "canopy-check.txt").exists() and (folder / "canopy-check.txt").read_text() == "saved by the check", "a file the page saves lands in Downloads", list(folder.iterdir()))
    check(bool(said) and said["body"] == "It is in Downloads.", "and a notice says so", said)
    app.ask(f"eval main {save}")
    check(notes.notice("Saved canopy-check (1).txt") is not None and (folder / "canopy-check (1).txt").exists(), "a second one gets a number", list(folder.iterdir()))

    # ---------- notices ----------
    app.call("main", f"{INVOKE}('notify',{{title:'one',body:'<b>a</b> & b',key:'k1',path:'/?view=shells'}})")
    one = notes.notice("one")
    check(bool(one) and one["body"] == "&lt;b&gt;a&lt;/b&gt; &amp; b" and "default" in one["actions"], "a page's notice reaches the desktop with its markup escaped", one)
    app.call("main", f"{INVOKE}('notify',{{title:'two',body:'b',key:'k1',path:'/?view=shells'}})")
    two = notes.notice("two")
    check(bool(one and two) and two["replaces"] == one["id"], "a newer notice with the same key takes its place", two)
    app.ask("close main")
    check(app.line(r"^APP-WINDOW main hidden", 0, 5) is not None, "closing the window hides it")
    since = app.mark()
    if two:
        notes.order(f"click {two['id']}")
    check(app.line(r"^APP-WINDOW main shown", since, 8) is not None, "a click on the notice brings the window back")
    check(app.until("main", "location.search.includes('view=shells')", 10), "and its page goes to the notice's item")

    # ---------- the tray ----------
    check(tray.line(r"^ITEM ") is not None, "the app puts an icon in the tray")
    app.call("main", f"{INVOKE}('set_count',{{count:3}})")
    time.sleep(0.5)
    rows = tray.menu()
    check(rows[:1] == ["Show canopy (3 waiting)"] and {a.origin, b_origin, "Backends…", "Quit canopy"} <= set(rows), "its menu has the count, the backends and the way out", rows)
    app.ask("eval main window.__ticks=0;setInterval(()=>window.__ticks++,200)", "close main")
    time.sleep(3)
    ticks = app.value("main", "JSON.stringify(window.__ticks)")
    check(app.proc.poll() is None and isinstance(ticks, int) and ticks >= 3, "with a tray the app runs on behind its closed window, and so does its page", ticks)
    since = app.mark()
    tray.order("pick Show canopy")
    check(app.line(r"^APP-WINDOW main shown", since, 8) is not None, "and the menu's first row shows it again")

    # ---------- the microphone ----------
    # A page may start sound only after the person pressed something on it.
    app.call("main", "(()=>{window.__pressed=new Promise(go=>addEventListener('keydown',()=>{const c=new AudioContext();c.resume().then(()=>go(c))},{once:true}))})()")
    keys("F9")
    level = app.call(
        "main",
        "(async()=>{const c=await window.__pressed;const s=await navigator.mediaDevices.getUserMedia({audio:true});const n=c.createAnalyser();c.createMediaStreamSource(s).connect(n);"
        "const d=new Float32Array(n.fftSize);let top=0;for(let i=0;i<30&&top<0.05;i++){await new Promise(r=>setTimeout(r,100));n.getFloatTimeDomainData(d);top=Math.max(top,...d.map(Math.abs))}"
        "s.getTracks().forEach(t=>t.stop());return top})()",
    )
    check(level.get("ok") and level["v"] > 0.05, "a backend's page hears the microphone", level)
    camera = app.call("main", "navigator.mediaDevices.getUserMedia({video:true}).then(()=>'given')")
    check(not camera.get("ok"), "and gets no camera", camera)

    # ---------- dictation, from the press to the words ----------
    field = "[...document.querySelectorAll('.app textarea, .app input')].find(e=>['text','search','textarea'].includes(e.type)&&e.offsetParent&&!e.closest('[data-no-dictate]'))"
    app.call("main", f"(()=>{{window.__field={field};window.__field.focus()}})()")
    app.until("main", "document.querySelector('.dictate-btn:not([disabled])')", 10)
    click(app, ".dictate-btn")
    listening = app.until("main", "document.querySelector('.dictate-btn[aria-label=\"Stop dictating\"]')", 8)
    time.sleep(3)
    click(app, ".dictate-btn")
    words = app.until("main", "window.__field.value.includes('heard in the box')", 10)
    heard = Speech.heard[-1] if Speech.heard else None
    check(listening and bool(heard) and 2 < heard[0] < 5 and heard[1] > 1000, "a press on a field's mic sends the speech model all that was said", heard or app.value("main", "document.querySelector('.dictate')?.innerText??'no mic'"))
    check(words, "and its words land in the field")

    # ---------- the keyboard and the zoom ----------
    wide = app.value("main", "JSON.stringify(innerWidth)") or 0
    since = app.mark()
    keys("ctrl+equal")
    check(app.line(r"^APP-ZOOM 110", since, 5) is not None and app.until("main", f"innerWidth<{wide}", 5), "Ctrl and + make the page larger", wide)


def links_part(bench: Bench) -> None:
    """Links, and what the app does with no tray and with no keyring."""
    _, origin, code_h = bench.server("h", https=False)
    tray = bench.part("tray")

    # ---------- links ----------
    os.environ["XDG_DATA_HOME"] = str(bench.work / "desk-home/.local/share")
    os.environ["XDG_CONFIG_HOME"] = str(bench.work / "desk-home/.config")
    keep = dict(os.environ)
    real = mac.subprocess.Popen

    def taking(cmd, env=None, **more):  # the app that takes the links
        if env is not None and cmd == [str(mac.APP)]:
            env["CANOPY_APP_TAKE_LINKS"] = "1"
        return real(cmd, env=env, **more)

    mac.subprocess.Popen = taking
    try:
        app = bench.app("app3", [origin], "memory")
    finally:
        mac.subprocess.Popen = real
    mac.on(app, origin)
    handler = ""
    for _ in range(40):
        handler = subprocess.run(["xdg-mime", "query", "default", "x-scheme-handler/canopy"], capture_output=True, text=True, check=False).stdout.strip()
        if handler:
            break
        time.sleep(0.25)
    check(handler == "canopy-app-handler.desktop", "the app takes canopy:// links for its desktop", handler)
    opened = subprocess.run(["xdg-open", link_of(origin, "/?view=shells")], env=keep, capture_output=True, text=True, timeout=20, check=False)
    check(app.until("main", "location.search.includes('view=shells')", 15), "a link reaches the app that runs", (opened.returncode, opened.stderr[-400:]))
    time.sleep(0.5)
    count = running()
    check(count == 1, "and starts no second one", count)

    # ---------- no tray ----------
    tray.stop()
    app.ask("close main")
    try:
        code = app.proc.wait(10)
    except subprocess.TimeoutExpired:
        code = None
    check(code == 0, "with no tray, closing the window ends the app", code)

    # ---------- no keyring ----------
    os.environ["DBUS_SESSION_BUS_ADDRESS"] = bench.desk.bus("--config-file", str(bare_bus(bench.work)))
    app = bench.app("app4", [origin], "keychain")
    check(app.until("main", "document.querySelector('.signin-first .app-note')", 30), "with no keyring the sign-in screen says so")
    down = app.call("main", SUMMARY)
    check(down.get("ok") and down["v"]["vault"] == "unavailable", "hello says the store is unavailable", down)
    check(mac.sign_in(app, "main", code_h) and app.value("main", mac.KEPT) == [], "a sign-in works for the window's life and lands in no other store")
    app.stop()


PARTS = {"sign-in": sign_in_part, "desktop": desktop_part, "links": links_part}


def main() -> int:
    for need in (mac.SERVER, mac.APP, mac.REPO / "dist/web/index.html", TLS / "key.pem"):
        if not need.exists():
            raise SystemExit(f"{need} is missing; the header of this script says how to run it")
    if len(sys.argv) < 2:
        # Each part has a desktop of its own, so they run side by side.
        # The sign-in at a gate is one more, in the script that checks it for every app.
        parts = [[__file__, name] for name in PARTS] + [[str(Path(__file__).with_name("check-gate-sign-in.py")), "--box"]]
        runs = [subprocess.Popen([sys.executable, *part], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True) for part in parts]
        texts = ["".join(line for line in run.communicate()[0].splitlines(True) if not line.endswith("checks passed\n")) for run in runs]
        print("".join(texts), end="")
        good, bad = (sum(text.count(f"\n{word} ") + text.startswith(f"{word} ") for text in texts) for word in ("PASS", "FAIL"))
        broken = any(run.returncode for run in runs)
        print(f"{'NOT GOOD' if broken else 'GOOD'}: {good} of {good + bad} checks passed", flush=True)
        return 1 if broken else 0
    bench = Bench(sys.argv[1])
    try:
        PARTS[sys.argv[1]](bench)
    finally:
        bench.end()
    return 1 if failed else 0


def bare_bus(work: Path) -> Path:
    """The settings of a bus that starts no service when one is asked for."""
    conf = work / "bare-bus.conf"
    conf.write_text(
        '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">'
        "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><policy context='default'>"
        "<allow send_destination='*' eavesdrop='true'/><allow eavesdrop='true'/><allow own='*'/></policy></busconfig>"
    )
    return conf


if __name__ == "__main__":
    sys.exit(main())
