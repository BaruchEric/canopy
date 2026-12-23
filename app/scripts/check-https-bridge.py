#!/usr/bin/env python3
"""Checks the Mac app's bridge on https backends against a debug build of the app.

    cd app/src-tauri && TAURI_CONFIG='{"identifier":"ca.beric.canopy.check"}' cargo build
    python3 app/scripts/check-https-bridge.py

It starts scratch canopy servers that enforce sign-in, puts each behind an https
address of this machine's tailnet name with `tailscale serve` in the foreground
(the entries go when the check ends), and drives the debug app through its ask
file: a real sign-in on two https backends and one http backend, a reload, the
backends window asked for from a page, a file the page saves, a popout, a token written in one window and heard in the other, a move between
backends while an answer is on its way, a backend removed while one is, an
address that is not listed, and a token store that fails. Tokens are compared
by their SHA-256 inside the page, and the app's output must hold none.

The build's own identifier keeps the debug app from handing its start to the
installed one. The page it loads is this checkout's dist/web, so build that
first (`bun run build`), and the server is rust/target/release/canopy-rs.
"""

from __future__ import annotations

import json
import os
import random
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SERVER = REPO / "rust/target/release/canopy-rs"
APP = REPO / "app/src-tauri/target/debug/canopy-app"

passed: list[str] = []
failed: list[str] = []


def check(ok: bool, name: str, detail: object = "") -> bool:
    (passed if ok else failed).append(name)
    print(f"{'PASS' if ok else 'FAIL'} {name}" + ("" if ok or detail == "" else f": {detail}"), flush=True)
    return ok


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def run(*cmd: str) -> str:
    return subprocess.run(cmd, capture_output=True, text=True, check=False).stdout


class Server:
    """A scratch canopy server that enforces who calls, on a port of its own."""

    def __init__(self, work: Path, name: str, origins: list[str], port: int | None = None, more: dict[str, str] | None = None):
        self.dir = work / name
        self.port = port or free_port()
        self.log = self.dir / "server.log"
        root = self.dir / "root" / "repo"
        root.mkdir(parents=True)
        (self.dir / "config").mkdir()
        (self.dir / "home").mkdir()
        (root / "README.md").write_text("# repo\n")
        git = ["git", "-C", str(root), "-c", "user.name=check", "-c", "user.email=check@localhost"]
        subprocess.run(["git", "-C", str(root), "init", "-q", "-b", "main"], check=True)
        subprocess.run([*git, "add", "-A"], check=True)
        subprocess.run([*git, "commit", "-qm", "init"], check=True)
        stand = self.dir / "stand-ins"
        stand.mkdir()
        for agent in ("claude", "codex", "agy"):
            (stand / agent).write_text("#!/bin/sh\nexit 1\n")
            (stand / agent).chmod(0o755)
        env = {
            "HOME": str(self.dir / "home"),
            "PATH": f"{stand}:/usr/local/bin:/usr/bin:/bin",
            "SHELL": "/bin/bash",
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
            "CANOPY_CONFIG_DIR": str(self.dir / "config"),
            "CANOPY_CALLERS": "enforce",
            "CANOPY_PREVIEW_PORTS": "0",
            "CANOPY_NO_DESKTOP": "1",
            "CANOPY_AGENT_SCAN": "0",
            "CANOPY_TAILCHAN_URL": "off",
            "CANOPY_ORIGINS": ",".join(origins),
            **(more or {}),
        }
        self.out = open(self.log, "w")
        self.proc = subprocess.Popen(
            [str(SERVER), "ui", str((self.dir / "root").resolve()), "--port", str(self.port), "--no-open"],
            env=env,
            stdout=self.out,
            stderr=subprocess.STDOUT,
        )
        self.http = f"http://127.0.0.1:{self.port}"
        self.asks: list[subprocess.Popen[bytes]] = []
        for _ in range(120):
            if subprocess.run(["curl", "-sf", "-o", "/dev/null", self.http + "/"], check=False).returncode == 0:
                return
            time.sleep(0.25)
        raise SystemExit(f"the scratch server {name} did not come up:\n{self.log.read_text()[-2000:]}")

    def code(self) -> str:
        """The first sign-in code, from the server's log."""
        for _ in range(40):
            found = re.search(r"first sign-in code (\S+) ", self.log.read_text())
            if found:
                return found.group(1)
            time.sleep(0.25)
        raise SystemExit("the scratch server printed no first sign-in code")

    def ask_to_sign_in(self) -> None:
        """Raises one thing that waits on the person: a CLI that asks to be let in. The server
        holds three such requests at most."""
        home = self.dir / f"cli{len(self.asks)}"
        home.mkdir()
        env = {"HOME": str(home), "CANOPY_CONFIG_DIR": str(home), "PATH": "/usr/bin:/bin"}
        self.asks.append(
            subprocess.Popen([str(SERVER), "auth", "login", "--backend", self.http], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        )

    def stop(self) -> None:
        for ask in self.asks:
            ask.kill()
            ask.wait()
        self.proc.terminate()
        try:
            self.proc.wait(5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        self.out.close()
        sock = self.dir / "config" / "tmux.sock"
        if sock.exists():
            subprocess.run(["tmux", "-S", str(sock), "kill-server"], capture_output=True, check=False)


class Front:
    """An https address of this machine's tailnet name in front of a local port. The entry
    lives as long as its `tailscale serve` process."""

    def __init__(self, host: str, port: int):
        self.origin = f"https://{host}:{port}"
        self.port = port
        self.proc: subprocess.Popen[bytes] | None = None

    def to(self, target: int) -> "Front":
        self.proc = subprocess.Popen(
            ["tailscale", "serve", f"--https={self.port}", f"http://127.0.0.1:{target}"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        for _ in range(80):
            if subprocess.run(["curl", "-sf", "-m", "5", "-o", "/dev/null", self.origin + "/"], check=False).returncode == 0:
                return self
            if self.proc.poll() is not None:
                break
            time.sleep(0.5)
        raise SystemExit(f"{self.origin} did not answer through tailscale serve")

    def stop(self) -> None:
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()


class App:
    """The debug app, driven through its ask file and read from its output."""

    def __init__(self, work: Path, name: str, backends: list[str], vault: str):
        self.dir = work / name
        self.dir.mkdir()
        (self.dir / "config.json").write_text(json.dumps({"backends": backends}))
        self.askfile = self.dir / "ask"
        self.lines: list[str] = []
        self.lock = threading.Lock()
        self.n = 0
        env = dict(os.environ)
        for key in [k for k in env if k.startswith("CANOPY_")]:
            del env[key]
        env.update(
            CANOPY_APP_CONFIG_DIR=str(self.dir),
            CANOPY_APP_VAULT=vault,
            CANOPY_APP_ASK_FILE=str(self.askfile),
            CANOPY_APP_OPEN="print",
            # The app saves files in this home's Downloads. macOS asks the person before
            # anything new reads the real one, and the app waits for that answer.
            HOME=str(self.dir / "home"),
        )
        (self.dir / "home/Downloads").mkdir(parents=True)
        self.proc = subprocess.Popen([str(APP)], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        threading.Thread(target=self.read, daemon=True).start()

    def read(self) -> None:
        assert self.proc.stdout
        for line in self.proc.stdout:
            with self.lock:
                self.lines.append(line.rstrip("\n"))

    def output(self) -> str:
        with self.lock:
            return "\n".join(self.lines)

    def mark(self) -> int:
        with self.lock:
            return len(self.lines)

    def ask(self, *lines: str) -> None:
        for _ in range(80):
            if not self.askfile.exists():
                break
            time.sleep(0.05)
        tmp = self.askfile.with_suffix(".new")
        tmp.write_text("\n".join(lines) + "\n")
        tmp.rename(self.askfile)

    def line(self, pattern: str, since: int = 0, timeout: float = 20) -> re.Match[str] | None:
        """The first line of output from `since` on that matches."""
        end = time.time() + timeout
        while time.time() < end:
            with self.lock:
                for text in self.lines[since:]:
                    found = re.search(pattern, text)
                    if found:
                        return found
            if self.proc.poll() is not None:
                return None
            time.sleep(0.1)
        return None

    def value(self, label: str, script: str, timeout: float = 4):
        """What a script gives in a window's page. The script must give a JSON string."""
        since = self.mark()
        self.ask(f"value {label} {script}")
        found = self.line(rf"^APP-VALUE {re.escape(label)} (.*)$", since, timeout)
        if not found or found.group(1) == "no-window":
            return None
        try:
            inner = json.loads(found.group(1))
            return json.loads(inner) if isinstance(inner, str) else inner
        except ValueError:
            return None

    def until(self, label: str, cond: str, timeout: float = 40) -> bool:
        """Waits until a condition holds in a window's page."""
        end = time.time() + timeout
        while time.time() < end:
            if self.value(label, f"JSON.stringify(Boolean({cond}))") is True:
                return True
            time.sleep(0.4)
        return False

    def call(self, label: str, expr: str, timeout: float = 25):
        """Awaits an expression in a window's page: {"ok": true, "v": ...} or {"ok": false, "e": words}."""
        self.n += 1
        name = f"k{self.n}"
        self.ask(
            f"eval {label} (async()=>{{const c=(window.__c=window.__c||{{}});"
            f"try{{c.{name}={{ok:true,v:await ({expr})}}}}catch(e){{c.{name}={{ok:false,e:String(e&&e.message||e)}}}}}})()"
        )
        end = time.time() + timeout
        while time.time() < end:
            got = self.value(label, f"JSON.stringify((window.__c||{{}}).{name}??null)")
            if got is not None:
                return got
            time.sleep(0.3)
        return {"ok": False, "e": "no answer in time"}

    def windows(self) -> list[str]:
        since = self.mark()
        self.ask("windows")
        found = self.line(r"^APP-WINDOWS ?(.*)$", since, 5)
        return found.group(1).split() if found else []

    def stop(self) -> None:
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()


HELLO = "webkit.messageHandlers.canopyHello.postMessage('hello')"
# A hello with each token replaced by its SHA-256, so no token leaves the page.
SUMMARY = (
    f"(async()=>{{const v=await {HELLO};"
    "const h=async s=>[...new Uint8Array(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(s)))].map(x=>x.toString(16).padStart(2,'0')).join('');"
    "const t={};for(const k of Object.keys(v.tokens).sort())t[k]=await h(v.tokens[k]);"
    "return {version:v.version,vault:v.vault,commands:v.commands.length,tokens:t}})()"
)
KEPT = "JSON.stringify(Object.keys(localStorage).filter(k=>k.startsWith('canopy.token.')))"
NOTE = "JSON.stringify([...document.querySelectorAll('.app-note')].map(p=>p.innerText.replace(/\\s+/g,' ').trim()))"


def call_of(cmd: str, args: str = "{}") -> str:
    return f"webkit.messageHandlers.canopyCall.postMessage({{cmd:'{cmd}',args:{args}}})"


def sign_in(app: App, label: str, code: str) -> bool:
    """Types a first code into the sign-in screen, as a person does."""
    if not app.until(label, "document.querySelector('.signin-first button.signin-chip')"):
        return False
    got = app.call(
        label,
        "(async()=>{document.querySelector('button.signin-chip').click();"
        "for(let i=0;i<60&&!document.querySelector('.signin-input');i++)await new Promise(r=>setTimeout(r,100));"
        "const el=document.querySelector('.signin-input');"
        f"Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,'{code}');"
        "el.dispatchEvent(new Event('input',{bubbles:true}));await new Promise(r=>setTimeout(r,200));"
        "el.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true}));return true})()",
    )
    return bool(got.get("ok")) and app.until(label, "document.querySelector('.app')")


def on(app: App, origin: str, timeout: float = 40) -> bool:
    """Waits until window `main` shows a page of this origin."""
    return app.until("main", f"location.origin==='{origin}'&&document.readyState==='complete'", timeout)


def main() -> int:
    for need in (SERVER, APP, REPO / "dist/web/index.html"):
        if not need.exists():
            raise SystemExit(f"{need} is missing; the header of this script says what to build")
    status = json.loads(run("tailscale", "status", "--json") or "{}")
    host = (status.get("Self", {}).get("DNSName") or "").rstrip(".")
    if status.get("BackendState") != "Running" or not host:
        raise SystemExit("tailscale is not running here, so there is no https address to check with")
    taken = run("tailscale", "serve", "status")
    ports: list[int] = []
    while len(ports) < 4:
        port = random.randint(21000, 28999)
        if f":{port}" not in taken and port not in ports:
            ports.append(port)

    work = Path(tempfile.mkdtemp(prefix="canopy-bridge-"))
    stops: list = []
    apps: list[App] = []
    codes: list[str] = []
    try:
        a, b, c, d = (Front(host, port) for port in ports)
        sa = Server(work, "a", [a.origin, c.origin])
        stops.append(sa.stop)
        sb = Server(work, "b", [b.origin])
        stops.append(sb.stop)
        sh = Server(work, "h", [])
        stops.append(sh.stop)
        sd = Server(work, "d", [d.origin])
        stops.append(sd.stop)
        for front, server in ((a, sa), (b, sb), (c, sa), (d, sd)):
            front.to(server.port)
            stops.append(front.stop)
        codes = [sa.code(), sb.code(), sh.code(), sd.code()]
        key_a, key_b = f"canopy.token.{a.origin}", f"canopy.token.{b.origin}"
        print(f"backends: A {a.origin}, B {b.origin}, http {sh.http}, unlisted {c.origin}, D {d.origin}", flush=True)

        # ---------- a working token store ----------
        app = App(work, "app1", [a.origin, b.origin, sh.http], "memory")
        apps.append(app)
        check(on(app, a.origin), "the app opens its first https backend")
        check(app.until("main", "document.querySelector('.signin-first')"), "a backend that enforces sign-in shows its sign-in screen")
        first = app.call("main", SUMMARY)
        check(
            first.get("ok") and first["v"]["version"] == 1 and first["v"]["vault"] == "ok" and first["v"]["tokens"] == {},
            "cold start: an https page's hello is answered through its frame, with no tokens yet",
            first,
        )
        check(app.value("main", NOTE) == [], "the page says nothing about a missing bridge", app.value("main", NOTE))

        check(sign_in(app, "main", codes[0]), "a first code typed on the https page signs it in")
        mine = app.call("main", SUMMARY)
        hash_a = (mine.get("v") or {}).get("tokens", {}).get(key_a)
        check(bool(hash_a) and list(mine["v"]["tokens"]) == [key_a], "the sign-in is in the app's token store under this backend's key", mine)
        check(app.value("main", KEPT) == [], "and not in the page's own storage", app.value("main", KEPT))

        app.ask("eval main location.reload()")
        time.sleep(1.5)
        check(app.until("main", "document.querySelector('.app')&&!document.querySelector('.signin-first')"), "after a reload the page is still signed in")
        check(app.value("main", KEPT) == [], "and its own storage still holds no token")

        # the backends screen, asked for through the frame
        shown = app.call("main", call_of("show_backends"))
        check(bool(shown.get("ok")) and "setup" in app.windows(), "show_backends from an https page opens the backends window", {"answer": shown, "windows": app.windows()})
        app.ask("close setup")
        time.sleep(0.8)
        check(app.windows() == ["main"], "which closes and leaves main", app.windows())

        # A file the page saves, the way every save on the page does it.
        name = "canopy-check.txt"
        landed = app.dir / "home/Downloads" / name
        app.ask(f"eval main (()=>{{const a=document.createElement('a');a.href=URL.createObjectURL(new Blob(['saved by the check']));a.download='{name}';document.body.append(a);a.click();a.remove()}})()")
        end = time.time() + 10
        while time.time() < end and not (landed.exists() and landed.stat().st_size):
            time.sleep(0.2)
        check(landed.exists() and landed.read_text() == "saved by the check", "a file the page saves lands in Downloads")

        # a popout: its hello and its commands come back to its own document
        app.ask("eval main window.open(location.origin+'/?view=shells','canopy:check','popup=yes,width=760,height=520,left=120,top=120')")
        check(app.line(r"^APP-WINDOW pop-\d+ opened", 0, 15) is not None, "a window the page opens is a popout")
        pop = next((w for w in app.windows() if w.startswith("pop-")), "pop-1")
        check(app.until(pop, "document.querySelector('.app')&&!document.querySelector('.signin-first')"), "the popout's page is signed in from the token store")
        app.ask(f"eval main window.__both={HELLO}.then(v=>Object.keys(v.tokens).length,e=>'refused:'+e.message)", f"eval {pop} window.__both={HELLO}.then(v=>Object.keys(v.tokens).length,e=>'refused:'+e.message)")
        time.sleep(1)
        both = [app.call(w, "window.__both") for w in ("main", pop)]
        check(all(x.get("ok") and x["v"] == 1 for x in both), "main and the popout ask at once and each gets its own answer", both)
        theirs = app.call(pop, SUMMARY)
        check(theirs.get("ok") and theirs["v"]["tokens"] == {key_a: hash_a}, "the popout reads the same token as main", theirs)
        state = app.call(pop, call_of("notify_state"))
        check(state.get("ok") and isinstance(state["v"], str), "a command's answer comes back to the popout", state)
        count = app.call(pop, call_of("set_count", "{count:2}"))
        check(count.get("ok") and count["v"] is None, "a command with no answer resolves in the popout", count)
        for what, expr, words in (
            ("an unknown command", call_of("backend_remove", "{origin:location.origin}"), "refused"),
            ("hello as a command", call_of("hello"), "refused"),
            ("a hello with another body", "webkit.messageHandlers.canopyHello.postMessage({cmd:'hello'})", "refused"),
            ("a token under a key that is no token key", call_of("token_set", "{key:'canopy.settings',value:'x'}"), "not a canopy token key"),
        ):
            got = app.call(pop, expr)
            check(not got.get("ok") and words in got.get("e", ""), f"{what} is refused", got)

        # a write in the popout is heard in main, which reads it with a new hello
        other = "canopy.token.https://other.invalid"
        app.ask("eval main window.__heard=[];window.addEventListener('canopy-shell',e=>window.__heard.push(e.detail))")
        wrote = app.call(pop, call_of("token_set", f"{{key:'{other}',value:['cnp','page','CHECK'+'SENTINEL'].join('_'),from:'check'}}"))
        check(wrote.get("ok"), "the popout writes a second token", wrote)
        heard = None
        for _ in range(20):
            heard = app.value("main", "JSON.stringify(window.__heard||[])")
            if heard:
                break
            time.sleep(0.25)
        check(heard == [{"type": "token-changed", "key": other, "from": "check"}], "main hears of the change, by key and never by value", heard)
        two = app.call("main", SUMMARY)
        check(two.get("ok") and sorted(two["v"]["tokens"]) == sorted([key_a, other]), "and reads the new token with a hello of its own", two)
        app.call(pop, call_of("token_remove", f"{{key:'{other}',from:'check'}}"))
        one = app.call("main", SUMMARY)
        check(one.get("ok") and list(one["v"]["tokens"]) == [key_a], "a removed token is gone for main too", one)

        # an address that is not listed never loads in the app
        since = app.mark()
        app.ask(f"eval main location.href='{c.origin}/'")
        opened = app.line(r"^APP-OPEN (\S+)", since, 15)
        check(opened is not None and opened.group(1).startswith(c.origin), "an https address that is not listed goes to the browser", opened and opened.group(1))
        check(on(app, a.origin, 20), "and the window stays on its backend")

        # the other https backend gets none of the first one's tokens
        app.ask(f"menu backend {b.origin}")
        check(on(app, b.origin), "the menu moves main to the second https backend")
        check(app.until("main", "document.querySelector('.signin-first')"), "which asks for its own sign-in")
        blank = app.call("main", SUMMARY)
        check(blank.get("ok") and blank["v"]["tokens"] == {}, "its hello holds none of the first backend's tokens", blank)
        check(sign_in(app, "main", codes[1]), "a first code signs the second backend in")
        second = app.call("main", SUMMARY)
        hash_b = (second.get("v") or {}).get("tokens", {}).get(key_b)
        check(bool(hash_b) and list(second["v"]["tokens"]) == [key_b] and hash_b != hash_a, "its token is its own, under its own key", second)
        check(app.value("main", KEPT) == [], "and its page's own storage holds none")

        # a move to another backend while an answer is on its way
        app.ask("frame-wait 2500", f"eval main window.__late={HELLO}.then(v=>{{window.__leak=Object.keys(v.tokens)}})")
        time.sleep(0.4)
        app.ask(f"menu backend {a.origin}", "frame-wait 0")
        check(on(app, a.origin), "main moves to the first backend while the second's answer is held")
        time.sleep(3)
        check(app.proc.poll() is None, "the held answer for the page that went away breaks nothing")
        leak = app.value("main", "JSON.stringify([typeof window.__leak,typeof window.__late])")
        check(leak == ["undefined", "undefined"], "and nothing of it reaches the new page", leak)
        back = app.call("main", SUMMARY)
        check(back.get("ok") and back["v"]["tokens"] == {key_a: hash_a}, "the first backend's page reads its own token and not the second's", back)

        # a backend removed while its answer is on its way
        app.ask("menu backends")
        check(app.until("setup", "document.body.dataset.ready==='yes'", 20), "the menu opens the backend list")
        bare = app.value("setup", "JSON.stringify(typeof (window.webkit&&webkit.messageHandlers&&webkit.messageHandlers.canopyHello))")
        check(bare == "undefined", "the app's own setup page has no reply handler", bare)
        app.ask("frame-wait 2500", f"eval main window.__late={HELLO}.then(v=>{{window.__leak=Object.keys(v.tokens)}})")
        time.sleep(0.4)
        app.ask(f"eval setup window.__TAURI__.core.invoke('backend_remove',{{origin:'{a.origin}'}})", "frame-wait 0")
        check(on(app, b.origin), "removing the first backend moves main to the next one")
        time.sleep(3)
        check(app.proc.poll() is None, "the held answer for the removed backend breaks nothing")
        after = app.call("main", SUMMARY)
        check(after.get("ok") and after["v"]["tokens"] == {key_b: hash_b}, "the second backend still reads only its own token", after)
        app.ask(f"eval setup window.__TAURI__.core.invoke('backend_add',{{input:'{a.origin}'}})")
        time.sleep(1.5)
        app.ask(f"menu backend {a.origin}")
        check(on(app, a.origin) and app.until("main", "document.querySelector('.signin-first')"), "added again, the first backend asks for a sign-in")
        again = app.call("main", SUMMARY)
        check(again.get("ok") and again["v"]["tokens"] == {}, "its removed token is not in the store", again)

        # the http backend keeps Tauri's own protocol
        app.ask(f"menu backend {sh.http}")
        check(on(app, sh.http), "the menu moves main to the http backend")
        check(sign_in(app, "main", codes[2]), "a first code signs the http backend in")
        check(app.value("main", KEPT) == [], "its sign-in is not in the page's own storage either")
        app.ask("eval main location.reload()")
        time.sleep(1.5)
        check(app.until("main", "document.querySelector('.app')&&!document.querySelector('.signin-first')"), "and a reload keeps it signed in, through Tauri's protocol")
        shown = app.call("main", "window.__TAURI__.core.invoke('show_backends')")
        check(bool(shown.get("ok")) and "setup" in app.windows(), "show_backends over Tauri's protocol opens the backends window too", {"answer": shown, "windows": app.windows()})
        app.ask("close setup")
        time.sleep(0.8)
        plain = app.call("main", HELLO)
        check(not plain.get("ok") and "refused" in plain.get("e", ""), "the reply handler refuses an http page", {"ok": plain.get("ok"), "e": plain.get("e")})

        out = app.output()
        for code in codes:
            out = out.replace(code, "")
        check("cnp_" not in out and "CHECKSENTINEL" not in out, "the app printed no token")
        check(app.proc.poll() is None, "the app is still running at the end of the first pass")
        app.stop()

        # ---------- a token store that fails ----------
        app = App(work, "app2", [d.origin], "blocked")
        apps.append(app)
        check(on(app, d.origin), "with a token store that fails, the app still opens its backend")
        check(app.until("main", "document.querySelector('.signin-first .app-note')"), "the sign-in screen says the store is down")
        said = app.value("main", NOTE) or []
        check(len(said) == 1 and "could not reach its token store" in said[0] and said[0].endswith("try again"), "in one line with a try again button", said)
        down = app.call("main", SUMMARY)
        check(down.get("ok") and down["v"]["vault"] == "unavailable" and down["v"]["tokens"] == {}, "hello says the store is unavailable and gives no tokens", down)
        refused = app.call("main", call_of("token_set", f"{{key:'canopy.token.{d.origin}',value:'x'}}"))
        check(not refused.get("ok") and "could not reach its token store" in refused.get("e", ""), "a write says the store could not be reached", refused)
        check(sign_in(app, "main", codes[3]), "a sign-in still works for the window's life")
        check(app.value("main", KEPT) == [], "and does not fall back to the page's own storage", app.value("main", KEPT))
        app.ask("eval main window.__mark=1;[...document.querySelectorAll('.app-note button')].find(b=>b.innerText.trim()==='try again').click()")
        time.sleep(2)
        check(
            app.until("main", "window.__mark===undefined&&document.querySelector('.signin-first')", 30),
            "try again loads the page anew, and with the store still down the sign-in is gone",
        )
        out = app.output()
        check("cnp_" not in out.replace(codes[3], ""), "the app printed no token in the second pass")
        app.stop()
    finally:
        for app in apps:
            app.stop()
        for stop in reversed(stops):
            try:
                stop()
            except Exception as err:  # every stop gets its turn
                print(f"a cleanup step failed: {err}", file=sys.stderr)
        if failed and os.environ.get("CANOPY_CHECK_KEEP"):
            print(f"kept {work}")
            for i, app in enumerate(apps):
                (work / f"app{i + 1}.out").write_text("\n".join(line for line in app.lines if not any(code in line for code in codes)))
        else:
            shutil.rmtree(work, ignore_errors=True)

    print(f"{'FAIL' if failed else 'PASS'} {len(passed)} of {len(passed) + len(failed)} checks passed", flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
