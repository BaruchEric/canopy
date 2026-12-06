#!/usr/bin/env python3
"""Compare the Bun and native stage-runner executables over a local Unix socket."""
import base64
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def frames(path, request, *following, process=False):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(20)
        conn.connect(str(path))
        conn.sendall(b"".join(json.dumps(f).encode() + b"\n" for f in (request, *following)))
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


def exercise(argv, base, probe):
    root, home = base / "seeds", base / "home"
    seed = root / "sample"
    seed.mkdir(parents=True)
    home.mkdir()
    path = base / "stage.sock"
    env = dict(HOME=str(home), PATH="/usr/bin:/bin:/usr/sbin", NODE_ENV="test", LANG="C",
               CANOPY_STAGE_ROOT=str(root), CANOPY_STAGE_SOCKET=str(path))
    checks = []

    def run(args, environ):
        result = subprocess.run([*argv, *args], env=environ, capture_output=True, timeout=10)
        return result.returncode, result.stdout, result.stderr

    for environ, args, code in [
        ({}, [], 2), ({"CANOPY_STAGE_PASS_ENV": "unknown"}, [], 2),
        ({"CANOPY_STAGE_PROXY": "bad"}, ["--health"], 2),
        ({}, ["--stage-chores", "{}"], 2), ({}, ["--stage-chores", "[]"], 0),
        ({}, ["--health"], 1),
    ]:
        given = dict(env, **environ)
        if not args and not environ:
            del given["CANOPY_STAGE_SOCKET"]
        result = run(args, given)
        assert result[0] == code, result
        checks.append(result)

    subprocess.run(["git", "init", "-q", "-b", "main", str(seed)], env=env, check=True)
    # The volume holding the seeds can become available after the socket does.
    unmounted = base / "unmounted"
    root.rename(unmounted)
    env["CANOPY_FENCE_PROBE"] = probe
    with tempfile.TemporaryFile() as log:
        proc = subprocess.Popen(argv, env=env, stdout=log, stderr=log)
        try:
            end = time.monotonic() + 20
            while not path.is_socket():
                if proc.poll() is not None or time.monotonic() >= end:
                    log.seek(0)
                    raise RuntimeError(log.read())
                time.sleep(.05)
            result = run(["--health"], env)
            assert result == (0, b"", b""), result
            checks.append(result)
            while True:
                hello = frames(path, {"t": "hello"})
                if hello["fenced"] is True:
                    break
                if time.monotonic() >= end:
                    raise AssertionError(hello)
                time.sleep(.1)
            assert hello["harnesses"] == []
            checks.append(hello)
            missing = frames(path, {"t": "busy", "seed": str(seed)})
            assert missing == {"t": "refused", "reason": "the stage root does not exist"}, missing
            checks.append(missing)
            unmounted.rename(root)

            for req, expected in [
                ({"t": "busy", "seed": str(seed)}, {"t": "busy", "busy": False}),
                ({"t": "busy", "seed": "relative"}, {"t": "refused", "reason": "the seed must be an absolute path"}),
            ]:
                reply = frames(path, req)
                assert reply == expected, reply
                checks.append(reply)

            first = frames(path, {"t": "eof"})
            assert first == {"t": "refused", "reason": "the first frame must be a request"}, first
            checks.append(first)

            shell = {"t": "spawn", "argv": ["sh", "-c", "cat; printf warning >&2; exit 3"],
                     "cwd": str(seed), "env": {}}
            data = b"input\x00with\nbytes\xff"
            completed = frames(path, shell, {"t": "hello"},
                               {"t": "in", "d": base64.b64encode(data).decode()},
                               {"t": "eof"}, process=True)
            assert completed == ({"t": "exit", "code": 3}, data, b"warning"), completed
            checks.append(completed)

            stopped = frames(path, {**shell, "argv": ["sh", "-c", "exec sleep 25"]},
                             {"t": "kill"}, process=True)
            assert stopped[0]["t"] == "exit" and stopped[1:] == (b"", b""), stopped
            checks.append(stopped)

            sleeper = subprocess.Popen(["/bin/sleep", "30"], cwd=seed, env=env)
            try:
                busy = frames(path, {"t": "busy", "seed": str(seed)})
                assert busy == {"t": "busy", "busy": True}, busy
                checks.append(busy)
            finally:
                sleeper.terminate()
                sleeper.wait(5)

            for request, output in [
                ({"t": "git", "seed": str(seed), "args": ["symbolic-ref", "--short", "HEAD"], "env": {}}, b"main\n"),
                ({"t": "spawn", "argv": ["sh", "-c", 'printf "%s" "$CANOPY_RUN"'],
                  "cwd": str(seed), "env": {"CANOPY_RUN": "stage-fixture"}}, b"stage-fixture"),
            ]:
                reply = frames(path, request, process=True)
                assert reply == ({"t": "exit", "code": 0}, output, b""), reply
                checks.append(reply)
        finally:
            proc.terminate()
            try:
                proc.wait(5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
    return checks


def main():
    if os.getuid() == 0:
        raise SystemExit("Run this scratch host comparison as an ordinary user.")
    bun = shutil.which("bun")
    if not bun:
        raise SystemExit("bun is required")
    subprocess.run(["cargo", "build", "-q", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-stage", "--bin", "canopy-stage-runner"], check=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp, socket.socket() as silent:
        # The local listener accepts TCP connections into its backlog and sends no HTTP reply.
        silent.bind(("127.0.0.1", 0))
        silent.listen(8)
        url = f"http://127.0.0.1:{silent.getsockname()[1]}/"
        base = Path(tmp).resolve()
        expected = exercise([bun, str(ROOT / "src/stage/main.ts")], base / "bun", url)
        actual = exercise([str(ROOT / "rust/target/debug/canopy-stage-runner")], base / "rust", url)
        assert actual == expected, (actual, expected)
        print(f"standalone stage runner checks matched: {len(actual)} of {len(expected)}")


if __name__ == "__main__":
    main()
