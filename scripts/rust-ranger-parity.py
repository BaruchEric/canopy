#!/usr/bin/env python3
"""Compare the ranger supervisor over a private, stateful tmux fixture.

The fixture never starts Claude Code or contacts a broker.  A tiny tmux shim
keeps one marked session in a scratch JSON file and runs a harmless fake
``claude`` process so both servers exercise launch, adoption, restart, fresh,
off, and the term-route protections over HTTP.
"""

import hashlib
import json
import os
from pathlib import Path
import shutil
import shlex
import stat
import subprocess
import sys
import tempfile

from rust_parity_http import ROOT, ask, git, server, until


def write_executable(path: Path, text: str) -> None:
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


TMUX_SHIM = r'''#!/usr/bin/env python3
import json
import os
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


def fixture(base: Path):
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
    return argv[argv.index("--session-id") + 1]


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


def main():
    bun = shutil.which("bun")
    if not bun:
        raise SystemExit("bun is required")
    subprocess.run(["cargo", "build", "-q", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-cli"], check=True)
    rs = str(ROOT / "rust/target/debug/canopy-rs")
    with tempfile.TemporaryDirectory(prefix="canopy-ranger-parity-") as scratch:
        root = Path(scratch)
        expected = semantic_lifecycle(root / "bun", [bun, str(ROOT / "bin/canopy.ts")])
        actual = semantic_lifecycle(root / "rust", [rs])
        assert expected == actual, (expected, actual)
        print(f"ranger checks matched: {len(actual)} of {len(expected)}")


if __name__ == "__main__":
    main()
