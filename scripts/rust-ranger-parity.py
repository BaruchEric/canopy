#!/usr/bin/env python3
"""Compare the ranger supervisor over a private, stateful tmux fixture.

The fixture never starts Claude Code or contacts a real broker.  A tiny tmux
shim keeps one marked session in a scratch JSON file and runs a harmless fake
``claude`` process so both servers exercise launch, adoption, restart, fresh,
off, and the term-route protections over HTTP.  The later checks compare the
`ranger` frames each server streams, backend restarts with the pane alive,
gone or dead, requests that race a launch held in tmux, and what the ranger
reads from and posts to a loopback broker.

    python3 scripts/rust-ranger-parity.py [lifecycle|frames|races|adoption|registry ...]
"""

import contextlib
import hashlib
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import re
import shutil
import shlex
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlsplit

from rust_parity_http import ROOT, ask, git, server, until


@contextlib.contextmanager
def events(origin):
    """/api/events with no read timeout: a quiet stretch (the 30 s recheck)
    must not end the listener, as rust_parity_http's 20 s one would."""
    connection = HTTPConnection("127.0.0.1", urlsplit(origin).port, timeout=20)
    connection.request("GET", "/api/events")
    response = connection.getresponse()
    assert response.status == 200
    connection.sock.settimeout(None)
    frames = []

    def listen():
        named = False
        try:
            for line in response:
                # A named event (the 25 s `event: ping`, whose data is empty)
                # never reaches a page's onmessage, and each server pings on
                # its own clock: only unnamed frames count.
                if line.startswith(b"event:"):
                    named = True
                    continue
                if line in (b"\n", b"\r\n"):
                    named = False
                    continue
                if named or not line.startswith(b"data: "):
                    continue
                try:
                    frames.append(json.loads(line[6:]))
                except ValueError:
                    frames.append({"type": "unreadable", "raw": line[:120].decode("utf-8", "replace")})
        except OSError:
            pass
        frames.append({"type": "closed"})

    listener = threading.Thread(target=listen, daemon=True)
    listener.start()
    try:
        yield frames
    finally:
        with contextlib.suppress(OSError):
            connection.sock.shutdown(socket.SHUT_RDWR)
        listener.join(2)
        response.close()
        connection.close()


def write_executable(path: Path, text: str) -> None:
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


TMUX_SHIM = r'''#!/usr/bin/env python3
import json
import os
import re
import shlex
import signal
import subprocess
import sys
import time
from pathlib import Path

root = Path(os.environ["FAKE_TMUX_DIR"])
root.mkdir(parents=True, exist_ok=True)
state_file = root / "session.json"
screen_file = root / "screen.txt"

args = sys.argv[1:]
commands = {
    "list-sessions", "has-session", "new-session", "respawn-pane",
    "capture-pane", "kill-session", "attach-session", "set-option",
    "display-message", "send-keys", "resize-pane", "kill-server",
    "cleanup",
}
command = next((arg for arg in args if arg in commands), "")


def load():
    try:
        data = json.loads(state_file.read_text())
    except (FileNotFoundError, json.JSONDecodeError):
        return None
    pid = int(data.get("pid", 0) or 0)
    if pid and not data.get("dead"):
        try:
            os.kill(pid, 0)
        except OSError:
            data["dead"] = True
            data["code"] = data.get("code", 0)
            state_file.write_text(json.dumps(data))
    return data


def save(data):
    state_file.write_text(json.dumps(data))


def target():
    try:
        value = args[args.index("-t") + 1]
    except (ValueError, IndexError):
        return ""
    return value.removeprefix("canopy-")


def terminate(data):
    pid = int(data.get("pid", 0) or 0)
    if pid:
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass


def render(fmt, data):
    pid = int(data.get("pid", 0) or 0)
    dead = bool(data.get("dead"))
    values = {
        "#{session_name}": "canopy-" + data["id"],
        "#{@canopy_ranger}": "1",
        "#{@canopy_repo}": "",
        "#{@canopy_place}": "strip",
        "#{@canopy_path}": data.get("home", ""),
        "#{@canopy_handle}": "ranger",
        "#{@canopy_task}": "",
        "#{@canopy_label}": "",
        "#{pane_dead}": "1" if dead else "0",
        "#{pane_dead_status}": str(data.get("code", 0) or 0),
        "#{session_created}": str(data.get("created", int(time.time()))),
        "#{window_activity}": str(data.get("activity", int(time.time()))),
        "#{pane_current_command}": "claude" if not dead else "",
        "#{pane_title}": "fake-claude",
        "#{alternate_on}": "0",
        "#{pane_pid}": str(pid),
        "#{history_size}": "0",
    }
    for key, value in values.items():
        fmt = fmt.replace(key, value)
    return fmt


if command == "cleanup":
    data = load()
    if data:
        terminate(data)
    for file in (state_file, screen_file):
        try:
            file.unlink()
        except FileNotFoundError:
            pass
    raise SystemExit(0)

if command in {"kill-server", "kill-session"}:
    data = load()
    if data and (command == "kill-server" or not target() or target() == data.get("id")):
        terminate(data)
        try:
            state_file.unlink()
        except FileNotFoundError:
            pass
    raise SystemExit(0)

if command == "has-session":
    raise SystemExit(0 if load() else 1)

if command == "new-session":
    data = load()
    if data:
        print("duplicate session", file=sys.stderr)
        raise SystemExit(1)
    try:
        sid = args[args.index("-s") + 1].removeprefix("canopy-")
        home = args[args.index("-c") + 1]
    except (ValueError, IndexError):
        raise SystemExit(2)
    now = int(time.time())
    save({"id": sid, "home": home, "created": now, "activity": now, "pid": 0, "dead": False, "code": 0})
    screen_file.write_text("")
    raise SystemExit(0)

if command == "respawn-pane":
    # A check holds a respawn here (respawn.wait) to put a second request in
    # flight beside it; respawn.entered gets a line per respawn that arrived.
    with (root / "respawn.entered").open("a") as entered:
        entered.write("respawn\n")
    while (root / "respawn.wait").exists():
        time.sleep(0.01)
    data = load()
    if not data:
        print("no such session", file=sys.stderr)
        raise SystemExit(1)
    terminate(data)
    try:
        home = args[args.index("-c") + 1]
    except (ValueError, IndexError):
        home = data.get("home", ".")
    launch_env = os.environ.copy()
    for index, value in enumerate(args):
        if value == "-e" and index + 1 < len(args) and "=" in args[index + 1]:
            key, val = args[index + 1].split("=", 1)
            launch_env[key] = val
    command_line = args[-1]
    try:
        shell_words = shlex.split(command_line)
        words = shlex.split(shell_words[-1])
        claude_at = words.index("claude")
    except (ValueError, IndexError):
        print("fixture refused a non-Claude launch", file=sys.stderr)
        raise SystemExit(2)
    # The transcript Claude would keep, so a restart resumes it, a fresh
    # start points back at it and the info carries its size. It goes under
    # the folder canopy named, not the real path the process starts in.
    for flag in ("--session-id", "--resume"):
        if flag in words:
            session = words[words.index(flag) + 1]
            claude_home = launch_env.get("CLAUDE_CONFIG_DIR") or os.path.join(launch_env["HOME"], ".claude")
            folder = Path(claude_home) / "projects" / re.sub(r"[^A-Za-z0-9]", "-", home)
            folder.mkdir(parents=True, exist_ok=True)
            transcript = folder / f"{session}.jsonl"
            if not transcript.exists():
                transcript.write_text('{"type":"fixture"}\n')
    (root / "launch.log").open("a").write(json.dumps({
        "command": command_line,
        "shell": shell_words,
        "argv": words[claude_at:],
    }) + "\n")
    fake_claude = os.environ["FAKE_CLAUDE"]
    output = screen_file.open("ab")
    child = subprocess.Popen(
        [fake_claude, *words[claude_at + 1:]],
        cwd=home,
        env=launch_env,
        stdout=output,
        stderr=subprocess.STDOUT,
    )
    output.close()
    data.update({"pid": child.pid, "dead": False, "code": 0, "activity": int(time.time())})
    save(data)
    raise SystemExit(0)

if command == "list-sessions":
    data = load()
    if data:
        try:
            fmt = args[args.index("-F") + 1]
        except (ValueError, IndexError):
            fmt = "#{session_name}"
        print(render(fmt, data))
    raise SystemExit(0)

if command == "capture-pane":
    try:
        sys.stdout.write(screen_file.read_text())
    except FileNotFoundError:
        pass
    raise SystemExit(0)

if command == "display-message":
    try:
        fmt = args[args.index("-p") + 1]
    except (ValueError, IndexError):
        fmt = ""
    data = load()
    if data:
        print(render(fmt, data))
    raise SystemExit(0)

if command == "attach-session":
    try:
        sys.stdout.write(screen_file.read_text())
    except FileNotFoundError:
        pass
    sys.stdout.flush()
    while sys.stdin.buffer.read(4096):
        pass
    raise SystemExit(0)

# set-option, send-keys and resize-pane only change tmux metadata or terminal
# geometry in this fixture.  The supervisor does not need either to be real.
raise SystemExit(0)
'''


CLAUDE_SH = r'''#!/bin/sh
printf 'fake-claude-started\n'
trap 'exit 0' TERM INT HUP
while :; do sleep 1; done
'''


def fixture(base: Path, broker=None):
    root = base / "root"
    repo = root / "app"
    config = base / "config"
    home = base / "home"
    bin_dir = base / "bin"
    tmux_dir = base / "tmux"
    for path in (repo, config, home, bin_dir, tmux_dir):
        path.mkdir(parents=True)
    git_env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_NAME": "fixture",
        "GIT_AUTHOR_EMAIL": "fixture@example.test",
        "GIT_COMMITTER_NAME": "fixture",
        "GIT_COMMITTER_EMAIL": "fixture@example.test",
        "GIT_AUTHOR_DATE": "2026-01-01T12:00:00Z",
        "GIT_COMMITTER_DATE": "2026-01-01T12:00:00Z",
    }
    git(repo, git_env, "init", "-q", "-b", "main")
    git(repo, git_env, "commit", "-q", "--allow-empty", "-m", "fixture")
    (config / "config.json").write_text(json.dumps({
        "self": "scratch",
        "ranger": {"on": False, "profile": None, "handle": None,
                   "telegram": False, "fresh": {"daily": None, "maxMb": None},
                   "home": "own"},
        "profiles": {"wrong": {"harness": "codex", "model": "fake"}},
    }) + "\n")
    write_executable(bin_dir / "tmux", TMUX_SHIM)
    write_executable(bin_dir / "claude", CLAUDE_SH)
    python_dir = str(Path(sys.executable).resolve().parent)
    path = f"{bin_dir}:{python_dir}:/usr/bin:/bin"
    env = {
        "HOME": str(home),
        "CODEX_HOME": str(home / ".codex"),
        "PATH": path,
        "SHELL": "/bin/sh",
        "NODE_ENV": "test",
        "CANOPY_CONFIG_DIR": str(config),
        "CANOPY_TAILCHAN_URL": "off",
        "CANOPY_NO_DESKTOP": "1",
        "CANOPY_AGENT_SCAN": "0",
        "CANOPY_LOOPBACK_AUTH": "1",
        "CANOPY_PREVIEW_PORTS": "0",
        "FAKE_TMUX_DIR": str(tmux_dir),
        "FAKE_CLAUDE": str(bin_dir / "claude"),
        "TZ": "UTC",
        "GIT_TERMINAL_PROMPT": "0",
        "GIT_ALLOW_PROTOCOL": "file",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_NAME": "fixture",
        "GIT_AUTHOR_EMAIL": "fixture@example.test",
        "GIT_COMMITTER_NAME": "fixture",
        "GIT_COMMITTER_EMAIL": "fixture@example.test",
    }
    if broker is not None:
        # canopy's bot is the UI's own handle, so a DM to the human is
        # echoed to the page as a chan frame, which the checks compare too
        env.update({
            "CANOPY_TAILCHAN_URL": f"http://127.0.0.1:{broker.server_port}",
            "CANOPY_TAILCHAN_AS": "canopy",
            "CANOPY_TAILCHAN_BOT": "canopy",
        })
    return root, config, bin_dir / "tmux", tmux_dir, env


def term_id():
    return hashlib.sha256(b"ranger\x00scratch").hexdigest()[:32]


def ranger(origin):
    return ask(origin, "GET", "/api/ranger")


def wait_state(origin, state):
    def ready():
        info = ranger(origin)
        return info if info.get("state") == state else None

    return until(ready, f"ranger {state}")


def launched(tmux_dir, count):
    """The fake Claude launches, once the stand-in tmux has made `count`."""
    def ready():
        log = tmux_dir / "launch.log"
        lines = log.read_text().splitlines() if log.exists() else []
        return [json.loads(line)["argv"] for line in lines] if len(lines) >= count else None

    return until(ready, f"fake Claude launch {count}")


def session_arg(argv):
    flag = "--resume" if "--resume" in argv else "--session-id"
    return argv[argv.index(flag) + 1]


def wait_pane(origin, route, rid):
    def ready():
        pane = ask(origin, "GET", f"/api/terms/{route}?term={rid}")
        return pane if "fake-claude-started" in (pane.get("text") or "") else None

    return until(ready, f"fake Claude {route}")


def semantic_lifecycle(base: Path, cli):
    root, config, tmux, tmux_dir, env = fixture(base)
    rid = term_id()
    outcomes = []
    try:
        with server(cli, env, root) as origin:
            initial = ranger(origin)
            assert initial["on"] is False and initial["state"] == "off", initial
            assert ask(origin, "GET", "/api/terms") == []
            outcomes.append("off and no ranger term")

            bad = ask(origin, "POST", "/api/ranger", {"on": "yes"}, 400)
            assert "on" in bad["error"]
            assert ask(origin, "POST", "/api/ranger/restart", None, 409)["error"].startswith("the ranger is off")
            assert ask(origin, "POST", "/api/ranger/fresh", None, 409)["error"].startswith("the ranger is off")
            outcomes.append("off refusals")

            started = ask(origin, "POST", "/api/ranger", {"on": True})
            assert started["on"] is True
            running = wait_state(origin, "running")
            assert running["term"] == rid
            assert ask(origin, "GET", "/api/terms") == []
            wait_pane(origin, "text", rid)
            wait_pane(origin, "screen", rid)
            assert ask(origin, "GET", f"/api/terms/watched?term={rid}") == {"watched": False}
            assert "(attach=1)" in ask(origin, "GET", f"/api/term?term={rid}", None, 400)["error"]
            launches = [json.loads(line) for line in (tmux_dir / "launch.log").read_text().splitlines()]
            assert launches and launches[0]["argv"][0] == "claude"
            assert "--name" in launches[0]["argv"] and "ranger" in launches[0]["argv"]
            assert "--dangerously-skip-permissions" not in launches[0]["argv"]
            session = running["session"]
            assert isinstance(session, str) and session
            outcomes.append("launch visibility")

            restarted = ask(origin, "POST", "/api/ranger/restart")
            after_restart = wait_state(origin, "running")
            assert restarted["term"] == rid and after_restart["session"] == session
            # Each restart and fresh must relaunch the fake Claude.  Before
            # the stand-in imported signal, its respawn died on a NameError,
            # no relaunch happened and the checks still passed.
            relaunched = launched(tmux_dir, 2)
            assert session_arg(relaunched[1]) == session_arg(relaunched[0])
            outcomes.append("restart preserved session")

            fresh = ask(origin, "POST", "/api/ranger/fresh")
            after_fresh = wait_state(origin, "running")
            assert fresh["term"] == rid and after_fresh["session"] != session
            session = after_fresh["session"]
            renewed = launched(tmux_dir, 3)
            assert session_arg(renewed[2]) != session_arg(renewed[1])
            outcomes.append("fresh changed session")

            refused = ask(origin, "POST", "/api/ranger", {"profile": "wrong"}, 400)
            assert "Claude Code" in refused["error"]
            assert ranger(origin)["settings"]["profile"] is None
            outcomes.append("profile refusal")
        # Leave the marked pane alive.  The second server must adopt it from
        # the private tmux list rather than respawning another fake Claude.
        with server(cli, env, root) as origin:
            adopted = wait_state(origin, "running")
            assert adopted["session"] == session
            assert ask(origin, "GET", "/api/terms") == []
            outcomes.append("restart adopted live pane")

            off = ask(origin, "POST", "/api/ranger", {"on": False})
            assert off["on"] is False
            wait_state(origin, "off")
            assert ask(origin, "GET", "/api/terms") == []
            assert ask(origin, "POST", "/api/ranger/restart", None, 409)["error"].startswith("the ranger is off")
            outcomes.append("off dropped pane")
        state_path = config / "ranger" / "state.json"
        record = json.loads(state_path.read_text())
        assert record["session"] == session
        outcomes.append("state persisted")
    finally:
        subprocess.run([str(tmux), "cleanup"], env=env, cwd=ROOT, check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return outcomes


"""What follows compares what each server says, not only that it gets there:
every `ranger` and `chan` frame on /api/events, each answer and state.json,
in key order, with clocks, session ids, wake ids and the scratch folder
masked so the Bun and Rust runs line up."""

UUID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
WAKE_TAG = re.compile(r"\[wake [0-9a-f]{8}\]")
CLOCKS = {"startedAt", "sessionAt", "retryAt", "exitedAt", "at", "created", "next", "ts"}


def folder_of(path: str) -> str:
    return re.sub(r"[^A-Za-z0-9]", "-", path)


class Mask:
    """Masks one server's run: its scratch folder, clocks and ids."""

    def __init__(self, base: Path):
        forms = {str(base), str(base.resolve())}
        self.paths = sorted(forms, key=len, reverse=True)
        self.folders = sorted({folder_of(f) for f in forms}, key=len, reverse=True)
        self.ids = {}

    def token(self, value: str, prefix: str) -> str:
        if value not in self.ids:
            self.ids[value] = f"{prefix}{sum(1 for t in self.ids.values() if t.startswith(prefix)) + 1}"
        return self.ids[value]

    def text(self, s: str) -> str:
        for path in self.paths:
            s = s.replace(path, "<base>")
        for folder in self.folders:
            s = s.replace(folder, "<base-folder>")
        s = UUID.sub(lambda m: self.token(m.group(0), "S"), s)
        return WAKE_TAG.sub(lambda m: f"[wake {self.token(m.group(0)[6:14], 'W')}]", s)

    def __call__(self, value, key=None):
        if isinstance(value, dict):
            return {k: self(v, k) for k, v in value.items()}
        if isinstance(value, list):
            return [self(v) for v in value]
        if isinstance(value, str):
            if key == "id" and re.fullmatch(r"[0-9a-f]{8}", value):
                return self.token(value, "W")
            return self.text(value)
        if key in CLOCKS and isinstance(value, (int, float)) and not isinstance(value, bool):
            return "<t>"
        return value


def shown(value) -> str:
    """One observation as compared: JSON in the order the server wrote it."""
    return json.dumps(value)


def settle(stream, quiet=2.6, timeout=20):
    """Waits until no frame has come for longer than a supervisor tick."""
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        count = len(stream)
        time.sleep(quiet)
        if len(stream) == count:
            return
    raise AssertionError("the event stream never went quiet")


def frames_since(stream, mark, mask):
    """The ranger and chan frames from `mark` on, masked, each kind in its
    own list (a DM's echo and the next ranger frame race on either server),
    with a run of the same masked frame told once."""
    kinds = {"ranger": [], "chan": [], "faults": []}
    for frame in list(stream)[mark:]:
        if frame.get("type") in ("closed", "unreadable"):
            # the listener lost its stream or met a frame it could not parse:
            # kept, so a check that stopped listening shows as a difference
            # instead of two empty lists that agree
            kinds["faults"].append(frame["type"])
            if os.environ.get("RANGER_PARITY_DEBUG") and "raw" in frame:
                print(f"UNREADABLE {frame['raw']}", file=sys.stderr)
            continue
        if frame.get("type") not in ("ranger", "chan"):
            continue
        if os.environ.get("RANGER_PARITY_DEBUG"):
            print(f"FRAME {time.time():.3f} {json.dumps(frame)}", file=sys.stderr)
        ranger_info = frame.get("ranger") or {}
        if ranger_info.get("on") is True and ranger_info.get("state") == "off":
            # Bun only, and only now and then: a tick that read tmux before a
            # turn-on landed tells the new settings before the launch it
            # began has set "starting". Rust's supervisor lock orders the two.
            continue
        out = kinds[frame["type"]]
        masked = shown(mask(frame))
        if not out or out[-1] != masked:
            out.append(masked)
    return kinds


def record(config, mask):
    """state.json as the server wrote it: the text's shape and its fields."""
    text = (config / "ranger" / "state.json").read_text()
    parsed = json.loads(text)
    assert text == json.dumps(parsed, indent=2) + "\n", text
    return shown(mask(parsed))


def launches(tmux_dir):
    log = tmux_dir / "launch.log"
    return [json.loads(line)["argv"] for line in log.read_text().splitlines()] if log.exists() else []


def entered(tmux_dir):
    log = tmux_dir / "respawn.entered"
    return len(log.read_text().splitlines()) if log.exists() else 0


def launch_view(argv, mask):
    """What a launch resumed or began, and how it said hello."""
    flag = "--resume" if "--resume" in argv else "--session-id"
    return shown(mask({"flag": flag, "session": argv[argv.index(flag) + 1], "hello": argv[-1]}))


class Call:
    """One request on a thread of its own, so another can land beside it."""

    def __init__(self, origin, method, path, data=None, status=200):
        self.result = None
        self.error = None

        def go():
            try:
                self.result = ask(origin, method, path, data, status)
            except BaseException as err:  # noqa: BLE001 - reported by join()
                self.error = err

        self.thread = threading.Thread(target=go, daemon=True)
        self.thread.start()

    def join(self, timeout=30):
        self.thread.join(timeout)
        if self.thread.is_alive():
            return "blocked"
        if self.error:
            raise self.error
        return self.result


def frames_lifecycle(base: Path, cli):
    """Every frame across turning it on, a restart, a fresh one and off."""
    root, config, tmux, tmux_dir, env = fixture(base)
    mask = Mask(base)
    seen = {}
    try:
        with server(cli, env, root) as origin, events(origin) as stream:
            seen["off answer"] = shown(mask(ranger(origin)))
            # the startup frame may land before or after the stream connects
            settle(stream)
            steps = [
                ("turned on", lambda: ask(origin, "POST", "/api/ranger", {"on": True}), 1),
                ("restart", lambda: ask(origin, "POST", "/api/ranger/restart"), 2),
                ("fresh", lambda: ask(origin, "POST", "/api/ranger/fresh"), 3),
            ]
            for name, act, count in steps:
                mark = len(stream)
                seen[f"{name} answer"] = shown(mask(act()))
                launched(tmux_dir, count)
                wait_state(origin, "running")
                settle(stream)
                seen[f"{name} frames"] = frames_since(stream, mark, mask)
                seen[f"{name} launch"] = launch_view(launches(tmux_dir)[-1], mask)
                seen[f"{name} record"] = record(config, mask)
            mark = len(stream)
            seen["turned off answer"] = shown(mask(ask(origin, "POST", "/api/ranger", {"on": False})))
            wait_state(origin, "off")
            settle(stream)
            seen["turned off frames"] = frames_since(stream, mark, mask)
            seen["turned off record"] = record(config, mask)
            seen["launch count"] = len(launches(tmux_dir))
    finally:
        cleanup(tmux, env)
    return seen


def races(base: Path, cli):
    """Two restarts at once, and a restart while a fresh start is in tmux."""
    root, config, tmux, tmux_dir, env = fixture(base)
    mask = Mask(base)
    gate = tmux_dir / "respawn.wait"
    seen = {}
    try:
        with server(cli, env, root) as origin, events(origin) as stream:
            ask(origin, "POST", "/api/ranger", {"on": True})
            launched(tmux_dir, 1)
            wait_state(origin, "running")
            settle(stream)
            for name, first, second in (("two restarts", "restart", "restart"),
                                        ("restart during fresh", "fresh", "restart")):
                mark = len(stream)
                before = entered(tmux_dir)
                count = len(launches(tmux_dir))
                gate.touch()
                try:
                    one = Call(origin, "POST", f"/api/ranger/{first}")
                    until(lambda: entered(tmux_dir) > before, f"{name}: first respawn held")
                    two = Call(origin, "POST", f"/api/ranger/{second}")
                    time.sleep(0.5)
                    # what a page reads while the first launch is in tmux
                    held = Call(origin, "GET", "/api/ranger").join(4)
                finally:
                    gate.unlink(missing_ok=True)
                seen[f"{name}: read while held"] = held if held == "blocked" else shown(mask(held))
                seen[f"{name}: first answer"] = shown(mask(one.join()))
                seen[f"{name}: second answer"] = shown(mask(two.join()))
                launched(tmux_dir, count + 2)
                wait_state(origin, "running")
                settle(stream)
                seen[f"{name}: frames"] = frames_since(stream, mark, mask)
                seen[f"{name}: launches"] = [launch_view(a, mask) for a in launches(tmux_dir)[count:]]
                seen[f"{name}: record"] = record(config, mask)
    finally:
        gate.unlink(missing_ok=True)
        cleanup(tmux, env)
    return seen


def seed(config, **fields):
    """Writes fields into state.json while no server runs, as a crash leaves it."""
    path = config / "ranger" / "state.json"
    rec = json.loads(path.read_text())
    rec.update(fields)
    path.write_text(json.dumps(rec, indent=2) + "\n")


def kill_pane(tmux_dir, code):
    """The fake Claude exits and its pane stays, dead, with `code`."""
    state_file = tmux_dir / "session.json"
    data = json.loads(state_file.read_text())
    try:
        os.kill(int(data["pid"]), signal.SIGTERM)
    except OSError:
        pass
    data.update({"dead": True, "code": code})
    state_file.write_text(json.dumps(data))


def adoption(base: Path, cli):
    """Backend restarts: the pane alive, gone, and dead with a code."""
    root, config, tmux, tmux_dir, env = fixture(base)
    mask = Mask(base)
    rid = term_id()
    seen = {}
    try:
        with server(cli, env, root) as origin:
            ask(origin, "POST", "/api/ranger", {"on": True})
            launched(tmux_dir, 1)
            wait_state(origin, "running")
            until(lambda: ranger(origin).get("transcriptBytes"), "transcript size")
        seen["record left running"] = record(config, mask)

        with server(cli, env, root) as origin, events(origin) as stream:
            wait_state(origin, "running")
            settle(stream)
            seen["alive: answer"] = shown(mask(ranger(origin)))
            seen["alive: launch count"] = len(launches(tmux_dir))
            seen["alive: pane held"] = "fake-claude-started" in (wait_pane(origin, "text", rid).get("text") or "")
            seen["alive: record"] = record(config, mask)

        # the shells container recreated: the record says running, tmux has nothing
        cleanup(tmux, env)
        with server(cli, env, root) as origin, events(origin) as stream:
            launched(tmux_dir, 2)
            wait_state(origin, "running")
            settle(stream)
            seen["gone: answer"] = shown(mask(ranger(origin)))
            seen["gone: launch"] = launch_view(launches(tmux_dir)[-1], mask)
            seen["gone: record"] = record(config, mask)

        # claude died while canopy was down, after two deaths on record
        seed(config, fails=2)
        kill_pane(tmux_dir, 3)
        with server(cli, env, root) as origin, events(origin) as stream:
            backoff = wait_state(origin, "backoff")
            mark = len(stream)
            seen["dead: backoff answer"] = shown(mask(backoff))
            launched(tmux_dir, 3)
            wait_state(origin, "running")
            settle(stream)
            after = frames_since(stream, mark, mask)
            after["ranger"] = [f for f in after["ranger"] if '"state": "backoff"' not in f]
            seen["dead: frames after the backoff"] = after
            seen["dead: answer"] = shown(mask(ranger(origin)))
            seen["dead: launch"] = launch_view(launches(tmux_dir)[-1], mask)
            seen["dead: record"] = record(config, mask)
            # a fourth death, and canopy goes down inside the backoff
            kill_pane(tmux_dir, 3)
            seen["backoff: answer"] = shown(mask(wait_state(origin, "backoff")))
            seen["backoff: record"] = record(config, mask)

        # the record carries the death, so the new server retries at once
        with server(cli, env, root) as origin:
            launched(tmux_dir, 4)
            wait_state(origin, "running")
            seen["after the backoff: answer"] = shown(mask(ranger(origin)))
            seen["after the backoff: launch"] = launch_view(launches(tmux_dir)[-1], mask)
            seen["after the backoff: record"] = record(config, mask)
    finally:
        cleanup(tmux, env)
    return seen


class Broker(ThreadingHTTPServer):
    """A loopback tailchan broker: the registry's cards and stream, and every
    message canopy posts."""

    daemon_threads = True

    def __init__(self, rows):
        super().__init__(("127.0.0.1", 0), BrokerHandler)
        self.rows = rows
        self.frames = queue.Queue()
        self.posts = []
        self.closing = threading.Event()
        self.seq = 100

    def emit(self, card):
        self.seq += 1
        msg = {"id": self.seq, "channel": "agents", "handle": "tailchan", "node": "tailchan",
               "ts": 1, "kind": "event", "meta": {},
               "body": json.dumps({"type": "agent", "card": card})}
        self.frames.put(("event: message\ndata: " + json.dumps(msg) + "\n\n").encode())

    def close(self):
        self.closing.set()
        self.frames.put(None)
        self.shutdown()
        self.server_close()


class BrokerHandler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        broker = self.server
        path = urlsplit(self.path)
        query = parse_qs(path.query)
        if path.path == "/v1/stream":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(b"event: ready\ndata: {}\n\n")
            self.wfile.flush()
            try:
                if "agents" in ",".join(query.get("channels", [])).split(","):
                    while (frame := broker.frames.get()) is not None:
                        self.wfile.write(frame)
                        self.wfile.flush()
                    broker.frames.put(None)
                else:
                    broker.closing.wait()
            except OSError:
                pass
            return
        if path.path == "/v1/agents":
            return self.answer(200, broker.rows)
        return self.answer(404, {"error": "not in this fixture"})

    def do_POST(self):
        broker = self.server
        length = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(length) or b"null")
        if self.path == "/v1/messages":
            sender = self.headers["x-tailchan-as"]
            broker.posts.append({"as": sender, **body})
            broker.seq += 1
            channel = body.get("channel") or "dm." + "+".join(sorted([sender, body.get("to", "")]))
            return self.answer(200, {"id": broker.seq, "channel": channel, "handle": sender, "node": "fixture",
                                     "ts": 1, "kind": body.get("kind", "text"), "body": body.get("body", ""),
                                     "meta": body.get("meta") or {}})
        if self.path == "/v1/subs":
            return self.answer(200, {})
        return self.answer(404, {"error": "not in this fixture"})


def card(handle, session, state, backend):
    """An agent card with every field the TypeScript type has."""
    return {
        "id": f"claude:{session}", "handle": handle, "node": backend, "harness": "claude",
        "session": session, "origin": "canopy-shell", "cwd": "/", "repo": None, "branch": None,
        "model": None, "mode": None, "state": state, "waiting": None, "caps": [], "offers": [],
        "notifyIdle": False,
        "where": {"os": "linux", "container": False, "pid": None, "term": None,
                  "canopy": {"backend": backend, "term": "t"}},
        "transcript": None, "startedAt": 1, "seenAt": 2, "endedAt": None,
    }


TAKEN = "11111111-1111-4111-8111-111111111111"
OTHER = "22222222-2222-4222-8222-222222222222"


def registry_card(origin, card_id, state):
    def ready():
        cards = ask(origin, "GET", "/api/registry").get("cards", [])
        return any(c["id"] == card_id and c["state"] == state for c in cards)

    until(ready, f"registry card {card_id} {state}")


def registry(base: Path, cli):
    """What the ranger reads from the agent registry and posts to the broker:
    a handle another backend holds, its own card clearing the trust dialog,
    the gave-up DM and its echo, and a wake's DM."""
    broker = Broker([card("taken", TAKEN, "idle", "elsewhere")])
    worker = threading.Thread(target=broker.serve_forever, daemon=True)
    worker.start()
    root, config, tmux, tmux_dir, env = fixture(base, broker)
    mask = Mask(base)
    screen = tmux_dir / "screen.txt"
    seen = {}
    try:
        with server(cli, env, root) as origin, events(origin) as stream:
            registry_card(origin, f"claude:{TAKEN}", "idle")
            ask(origin, "POST", "/api/ranger", {"on": True})
            launched(tmux_dir, 1)
            session = wait_state(origin, "running")["session"]
            settle(stream)
            seen["handle refused"] = shown(mask(ask(origin, "POST", "/api/ranger", {"handle": "taken"}, 409)))

            # the trust dialog shows until the ranger's own card comes
            mark = len(stream)
            screen.write_text("fake-claude-started\nYes, I trust this folder\n")
            seen["trust answer"] = shown(mask(wait_state(origin, "trust")))
            broker.emit(card("ranger", session, "idle", "scratch"))
            registry_card(origin, f"claude:{session}", "idle")
            wait_state(origin, "running")
            screen.write_text("fake-claude-started\n")
            settle(stream)
            seen["trust frames"] = frames_since(stream, mark, mask)

            # its handle live on another backend: a restart waits, the old one runs on
            mark = len(stream)
            broker.emit(card("ranger", OTHER, "working", "elsewhere"))
            registry_card(origin, f"claude:{OTHER}", "working")
            count = len(launches(tmux_dir))
            seen["handle-taken restart answer"] = shown(mask(ask(origin, "POST", "/api/ranger/restart")))
            settle(stream)
            seen["handle-taken answer"] = shown(mask(ranger(origin)))
            broker.emit(card("ranger", OTHER, "ended", "elsewhere"))
            registry_card(origin, f"claude:{OTHER}", "ended")
            until(lambda: len(launches(tmux_dir)) > count, "restart on the recheck", timeout=45)
            wait_state(origin, "running")
            settle(stream)
            seen["handle-taken frames"] = frames_since(stream, mark, mask)

            # a wake at a time: a DM from canopy's bot to the ranger's handle
            mark = len(stream)
            sent = len(broker.posts)
            wake = ask(origin, "POST", "/api/ranger/wakes", {"prompt": "look at the queue", "at": int(time.time() * 1000) + 1500}, 201)
            seen["wake answer"] = shown(mask(wake))
            until(lambda: len(broker.posts) > sent, "the wake's DM", timeout=40)
            until(lambda: not ranger(origin)["wakes"], "the wake gone")
            settle(stream)
            seen["wake DM"] = shown(mask(broker.posts[sent:]))
            seen["wake frames"] = frames_since(stream, mark, mask)

        # four deaths on record and the pane adopted, then a fifth: it gives up
        seed(config, fails=4)
        with server(cli, env, root) as origin, events(origin) as stream:
            wait_state(origin, "running")
            settle(stream)
            mark = len(stream)
            sent = len(broker.posts)
            kill_pane(tmux_dir, 0)
            seen["gave-up answer"] = shown(mask(wait_state(origin, "gave-up")))
            until(lambda: len(broker.posts) > sent, "the gave-up DM")
            settle(stream)
            seen["gave-up DM"] = shown(mask(broker.posts[sent:]))
            seen["gave-up frames"] = frames_since(stream, mark, mask)
            seen["gave-up record"] = record(config, mask)
            mark = len(stream)
            count = len(launches(tmux_dir))
            seen["restart after gave-up"] = shown(mask(ask(origin, "POST", "/api/ranger/restart")))
            launched(tmux_dir, count + 1)
            wait_state(origin, "running")
            settle(stream)
            seen["restart after gave-up frames"] = frames_since(stream, mark, mask)
            seen["restart after gave-up record"] = record(config, mask)
    finally:
        cleanup(tmux, env)
        broker.close()
        worker.join(5)
    return seen


def cleanup(tmux, env):
    subprocess.run([str(tmux), "cleanup"], env=env, cwd=ROOT, check=False,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def compare(name, expected, actual):
    """Each observation one check; every difference printed, not only the first."""
    assert list(expected) == list(actual), (name, list(expected), list(actual))
    bad = []
    for key in expected:
        if expected[key] != actual[key]:
            bad.append(key)
            print(f"DIFF {name}: {key}\n  bun:  {expected[key]}\n  rust: {actual[key]}", file=sys.stderr)
    return len(expected) - len(bad), len(expected)


def main():
    bun = shutil.which("bun")
    if not bun:
        raise SystemExit("bun is required")
    subprocess.run(["cargo", "build", "-q", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-cli"], check=True)
    rs = str(ROOT / "rust/target/debug/canopy-rs")
    only = set(sys.argv[1:])
    matched = total = 0
    with tempfile.TemporaryDirectory(prefix="canopy-ranger-parity-") as scratch:
        root = Path(scratch)
        if not only or "lifecycle" in only:
            expected = semantic_lifecycle(root / "bun", [bun, str(ROOT / "bin/canopy.ts")])
            actual = semantic_lifecycle(root / "rust", [rs])
            assert expected == actual, (expected, actual)
            matched += len(actual)
            total += len(expected)
        for name, scenario in (("frames", frames_lifecycle), ("races", races),
                               ("adoption", adoption), ("registry", registry)):
            if only and name not in only:
                continue
            expected = scenario(root / f"bun-{name}", [bun, str(ROOT / "bin/canopy.ts")])
            actual = scenario(root / f"rust-{name}", [rs])
            good, count = compare(name, expected, actual)
            matched += good
            total += count
    print(f"ranger checks matched: {matched} of {total}")
    if matched != total:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
