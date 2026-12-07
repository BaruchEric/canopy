#!/usr/bin/env python3
"""Check a Linux stage-runner binary as PID 1 in a disposable local Docker container."""
import argparse
from pathlib import Path
import subprocess
import tempfile
import time

IMAGE = "rust:1.100.1-bookworm"
RUNNER = "/usr/local/bin/canopy-stage-runner"
SOCKET = "/run/canopy/stage.sock"
# The socket client the checks inside the container load as /fixture/stage.py:
# one request and its following frames out, the replies read to the final one.
CLIENT = """
import base64, json, socket

def frames(path, request, *following, process=False):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(20)
        conn.connect(str(path))
        conn.sendall(b"".join(json.dumps(f).encode() + b"\\n" for f in (request, *following)))
        out = bytearray()
        err = bytearray()
        with conn.makefile("rb") as reader:
            for line in reader:
                frame = json.loads(line)
                if frame["t"] in ("out", "err"):
                    (out if frame["t"] == "out" else err).extend(base64.b64decode(frame["d"]))
                else:
                    return (frame, bytes(out), bytes(err)) if process else frame
        raise AssertionError("runner closed before its final reply")
"""
SETUP = """
set -eu
mkdir -p /stages/fixture /run/canopy /stage-home
chown 10001:10001 /stages/fixture /stage-home
while [ ! -e /run/probe-ready ]; do sleep .05; done
exec /usr/local/bin/canopy-stage-runner
"""
LISTENER = """
import pathlib, socket
with socket.socket() as s:
    s.bind(("127.0.0.1", 18781))
    s.listen(16)
    pathlib.Path("/run/probe-ready").touch()
    sockets = []
    while True:
        sockets.append(s.accept()[0])
"""
CHILD = """
from pathlib import Path
import runpy, time
frames = runpy.run_path("/fixture/stage.py")["frames"]
socket = "/run/canopy/stage.sock"
end = time.monotonic() + 15
while True:
    hello = frames(socket, {"t":"hello"})
    if hello.get("fenced") is True:
        break
    if time.monotonic() > end:
        raise AssertionError(hello)
    time.sleep(.1)
command = 'id -u; id -g; id -G; pwd -P; touch child-owned'
exit_frame, out, err = frames(socket, {"t":"spawn", "argv":["sh","-c",command],
                                "cwd":"/stages/fixture", "env":{}}, process=True)
assert (exit_frame, out, err) == ({"t":"exit","code":0}, b"10001\\n10001\\n10001\\n/stages/fixture\\n", b""), (exit_frame,out,err)
exit_frame, out, err = frames(socket, {"t":"spawn","argv":["sh","-c","sleep 60 </dev/null >/dev/null 2>&1 & echo $!"],
                                      "cwd":"/stages/fixture","env":{}}, process=True)
assert exit_frame == {"t":"exit","code":0} and not err, (exit_frame,err)
pid = int(out.strip())
assert pid > 1
proc = Path(f"/proc/{pid}/stat")
end = time.monotonic() + 3
while proc.exists():
    try:
        if proc.read_text().rsplit(")", 1)[1].split()[0] == "Z":
            break
    except FileNotFoundError:
        break
    assert time.monotonic() < end, "the stage child left its background process running"
    time.sleep(.05)
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runner", type=Path, help="compiled Linux canopy-stage-runner")
    args = parser.parse_args()
    binary = args.runner.resolve(strict=True)
    scratch = tempfile.TemporaryDirectory()
    client = Path(scratch.name) / "stage.py"
    client.write_text(CLIENT)
    docker = ["docker"]
    argv = [*docker, "run", "--rm", "--detach", "--network", "none",
            "--mount", f"type=bind,source={binary},target={RUNNER},readonly",
            "--mount", f"type=bind,source={client},target=/fixture/stage.py,readonly"]
    env = {"HOME":"/stage-home", "NODE_ENV":"test", "CANOPY_STAGE_SOCKET":SOCKET,
           "CANOPY_STAGE_ROOT":"/stages", "CANOPY_STAGE_UID":"10001", "CANOPY_STAGE_GID":"10001",
           "CANOPY_STAGE_CALLER_GID":"10002", "CANOPY_FENCE_PROBE":"http://127.0.0.1:18781/"}
    for k, v in env.items():
        argv.extend(["-e", f"{k}={v}"])
    cid = subprocess.check_output([*argv, IMAGE, "sh", "-c", SETUP], text=True).strip()

    def inside(*command, user=None, check=True):
        user_args = ["--user", user] if user else []
        return subprocess.run([*docker, "exec", *user_args, cid, *command],
                              capture_output=True, text=True, timeout=30, check=check)

    try:
        subprocess.run([*docker, "exec", "--detach", cid, "python3", "-c", LISTENER], check=True)
        end = time.monotonic() + 15
        while inside("test", "-S", SOCKET, check=False).returncode:
            if time.monotonic() > end:
                raise RuntimeError(subprocess.check_output([*docker, "logs", cid], text=True))
            time.sleep(.1)
        logs = subprocess.check_output([*docker, "logs", cid], text=True)
        assert "orphans are swept at each run's end" in logs, logs
        modes = inside("stat", "-c", "%u:%g %a", "/run/canopy", SOCKET).stdout.splitlines()
        assert modes == ["0:10002 750", "0:10002 660"], modes
        assert inside(RUNNER, "--health", user="10003:10002", check=False).returncode == 0
        assert inside(RUNNER, "--health", user="10001:10001", check=False).returncode == 1
        assert inside(RUNNER, "--stage-chores", "[]", check=False).returncode == 2
        child = inside("python3", "-c", CHILD, user="10003:10002", check=False)
        assert child.returncode == 0, child.stderr
        assert inside("stat", "-c", "%u:%g", "/stages/fixture/child-owned").stdout.strip() == "10001:10001"
        inside("python3", "-c", """
from pathlib import Path
settings = Path("/stage-home/.claude/settings.json")
settings.parent.mkdir(exist_ok=True)
settings.write_text('{"editor":"plain"}')
""", user="10001:10001")
        inside("python3", "-c", """
import runpy
frames = runpy.run_path("/fixture/stage.py")["frames"]
reply = frames("/run/canopy/stage.sock", {"t":"spawn", "argv":["sh","-c","true"], "cwd":"/stages/fixture", "env":{}})
assert reply["t"] == "refused" and 'holds "editor"' in reply["reason"], reply
""", user="10003:10002")
        print("Linux stage checks passed for socket permissions, group access, settings checks, child identity and process cleanup.")
    finally:
        subprocess.run([*docker, "stop", "--time", "5", cid], check=False, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
