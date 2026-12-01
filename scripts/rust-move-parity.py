#!/usr/bin/env python3
"""Compare shell moves between scratch Bun, Rust and mixed peers.

Run from any directory with python3 scripts/rust-move-parity.py. Each pair
uses separate clones, HOME directories, server ports and tmux sockets. Only
the stand-in Claude runs. The missing-harness case requires Codex or
Antigravity to be absent from the backend's detected system installations.
The peer Git transport is a local path.
"""
from concurrent.futures import ThreadPoolExecutor
import argparse
import contextlib
import difflib
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

ROOT = Path(__file__).resolve().parents[1]
SESSION = "0f5e2c1a-1111-4222-8333-444455556666"
SOURCE_TERM = "abc0" * 8
TARGET_TERM = "abc1" * 8
MOVE = "1234" * 8
LOCAL_HTTP = build_opener(ProxyHandler({}))


def git(cwd, *args):
    return subprocess.check_output(["git", "-C", str(cwd), *args], text=True,
                                   env={**os.environ, "GIT_CONFIG_GLOBAL": os.devnull,
                                        "GIT_CONFIG_NOSYSTEM": "1", "GIT_ALLOW_PROTOCOL": "file"})


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        selected = s.getsockname()[1]
        if selected == 7850:
            raise RuntimeError("the selected port is reserved for the live server")
        return selected


def ask(origin, path, body=None, expected=200, content_type=None):
    if body is not None and content_type is None:
        body = json.dumps(body).encode()
        content_type = "application/json"
    request = Request(origin + path, data=body, headers={"Content-Type": content_type} if content_type else {})
    try:
        response = LOCAL_HTTP.open(request, timeout=90)
    except HTTPError as error:
        response = error
    with response:
        raw = response.read()
        assert response.status == expected, (path, response.status, raw[:1000])
        return raw if "/transcript?" in path and response.status == 200 else json.loads(raw)


def wait(check, description):
    for _ in range(150):
        if check():
            return
        time.sleep(0.1)
    raise RuntimeError("timed out waiting for " + description)


@contextlib.contextmanager
def backend(kind, machine, other, bin_dir):
    name, peer = machine.name, other.name
    home = machine / "home"
    config = machine / "cfg"
    home.mkdir()
    config.mkdir()
    local_port = port()
    peers = {"self": name, "peerSync": "on", "harness": [], "seed": [], "peers": [
        {"name": peer, "root": str(other / "root"), "alias": peer, "role": "git"}
    ]}
    (config / "config.json").write_text(json.dumps(peers))
    # Exercise the normal validated peer configuration. Only Git rewrites the
    # two scratch host aliases to a file transport, scoped to this backend.
    (home / ".gitconfig").write_text(f'[url "file://{other}/root/"]\n\tinsteadOf = {peer}:{other}/root/\n')
    env = dict(HOME=str(home), PATH=f"{bin_dir}:/usr/bin:/bin", SHELL=str(bin_dir / "shell"),
               TZ="UTC", LANG="C", CANOPY_CONFIG_DIR=str(config), CODEX_HOME=str(home / ".codex"),
               CLAUDE_CONFIG_DIR=str(home / ".claude"), GIT_CONFIG_NOSYSTEM="1", GIT_ALLOW_PROTOCOL="file",
               CANOPY_NO_DESKTOP="1", CANOPY_LOOPBACK_AUTH="1", CANOPY_PREVIEW_PORTS="0",
               CANOPY_AGENT_SCAN="0", CANOPY_TAILCHAN_URL="off")
    args = ([str(bin_dir / "bun"), str(ROOT / "bin/canopy.ts"), "ui"] if kind == "bun"
            else [str(bin_dir / "canopy-server")])
    args += [str(machine / "root"), "--port", str(local_port)]
    args += ["--no-open"] if kind == "bun" else ["--web", str(ROOT / "dist/web")]
    log_path = machine / "server.log"
    origin = f"http://127.0.0.1:{local_port}"
    with log_path.open("w") as log:
        process = subprocess.Popen(args, cwd=ROOT, env=env, stdout=log, stderr=log)
        try:
            def ready():
                if process.poll() is not None:
                    raise RuntimeError(log_path.read_text()[-4000:])
                try:
                    return any(r["id"] == "app" for r in ask(origin, "/api/tree")["repos"])
                except OSError:
                    return False
            wait(ready, name)
            yield origin
        finally:
            process.terminate()
            try:
                process.wait(5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            subprocess.run([str(bin_dir / "tmux"), "-S", str(config / "tmux.sock"), "kill-server"],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def form(meta, transcript):
    boundary = "canopy-fixture"
    data = (f'--{boundary}\r\nContent-Disposition: form-data; name="meta"\r\n\r\n'
            + json.dumps(meta)
            + f'\r\n--{boundary}\r\nContent-Disposition: form-data; name="transcript"; filename="move.jsonl"\r\n'
              'Content-Type: application/octet-stream\r\n\r\n').encode()
    return data + transcript + f"\r\n--{boundary}--\r\n".encode(), "multipart/form-data; boundary=" + boundary


def conversation(machine):
    project = re.sub("[^A-Za-z0-9]", "-", str(machine / "root/app"))
    return machine / "home/.claude/projects" / project / (SESSION + ".jsonl")


def exercise(source_kind, target_kind, base, seed, bin_dir):
    source, target = base / "src", base / "dst"
    for side in source, target:
        (side / "root").mkdir(parents=True)
        git(side / "root", "clone", "-q", str(seed), "app")
    app, dest = source / "root/app", target / "root/app"
    report = {}
    with backend(source_kind, source, target, bin_dir) as src, backend(target_kind, target, source, bin_dir) as dst:
        transcript = conversation(source)
        transcript.parent.mkdir(parents=True)
        transcript.write_text(json.dumps({"type": "user", "cwd": str(app), "message": {"content": "carry this fix"}}, separators=(",", ":")) + "\n")
        os.utime(transcript, (1700000000, 1700000000))
        info = {"term": SOURCE_TERM, "place": "panel", "session": SESSION}
        report["resume"] = ask(src, "/api/repos/resume?id=app", info, 201)
        agent = "/api/terms/agent?term="
        wait(lambda: ask(src, agent + SOURCE_TERM)["agent"] == "claude", "source stand-in")
        (app / "tracked").unlink()
        (app / "change").write_text("carried\n")
        query = "?term=" + SOURCE_TERM + "&move=" + MOVE
        plan = ask(src, "/api/terms/move/plan" + query + "&session=" + SESSION)
        report["plan"] = plan
        assert plan["prompt"] == "carry this fix" and plan["changed"] == 2, plan
        check = {**plan, "from": "src"}
        (dest / "local").write_text("mine\n")
        refused = ask(dst, "/api/repos/movecheck?id=app", check)
        report["dirty"] = refused
        assert not refused["ok"] and (dest / "local").read_text() == "mine\n"
        (dest / "local").unlink()
        report["check"] = ask(dst, "/api/repos/movecheck?id=app", check)
        assert report["check"]["ok"]
        take = {"session": SESSION, "harness": "claude"}
        ask(src, "/api/terms/move/out" + query, take)
        report["undo"] = ask(src, "/api/terms/move/undo" + query, {})
        assert report["undo"]["resumed"]
        wait(lambda: ask(src, agent + SOURCE_TERM)["agent"] == "claude", "undo")
        out = ask(src, "/api/terms/move/out" + query, take)
        wip = out["wip"]
        assert wip and git(app, "rev-parse", "refs/wip/main").strip() == wip
        report["out"] = {**out, "wip": "<snapshot>"}
        data = ask(src, "/api/terms/move/transcript" + query + "&session=" + SESSION)
        assert data == transcript.read_bytes()
        meta = {**out, "from": "src", "term": TARGET_TERM, "place": "strip", "rows": 24, "cols": 80}
        load = "/api/repos/movein?id=app"
        installed = ask(dst, "/api/tree")["backend"]["harnesses"]
        missing = next((h for h in ("codex", "antigravity") if h not in installed), None)
        assert missing, f"missing-harness case needs one unavailable harness, found {installed}"
        for case, submitted, transcript_bytes, status in (
            ("wrongSnapshot", {**meta, "wip": "0" * 40}, data, 409),
            ("cutTranscript", meta, b'{"type":"user","cwd":', 400),
            ("missingHarness", {**meta, "harness": missing}, data, 400),
        ):
            body, ctype = form(submitted, transcript_bytes)
            report[case] = ask(dst, load, body, status, ctype)
            assert git(dest, "status", "--porcelain") == "" and (dest / "tracked").is_file()
        assert report["missingHarness"]["error"].startswith(f"{missing} is not installed on ")
        other_transcript = conversation(target)
        other_transcript.parent.mkdir(parents=True, exist_ok=True)
        other_transcript.write_text('{"type":"user","message":{"content":"different conversation"}}\n')
        body, ctype = form(meta, data)
        report["conflict"] = ask(dst, load, body, 409, ctype)
        assert git(dest, "status", "--porcelain") == "" and other_transcript.is_file()
        other_transcript.unlink()
        # Retries may arrive before the first request finishes opening the shell.
        with ThreadPoolExecutor(max_workers=2) as threads:
            first, second = [threads.submit(ask, dst, load, body, 201, ctype) for _ in range(2)]
            report["load"] = first.result()
            report["retry"] = second.result()
        assert ask(dst, load, body, 201, ctype)["id"] == TARGET_TERM
        assert report["retry"]["id"] == TARGET_TERM
        wait(lambda: ask(dst, agent + TARGET_TERM)["agent"] == "claude", "target stand-in")
        moved = conversation(target).read_bytes()
        assert moved == data.replace(str(app).encode(), str(dest).encode())
        assert (dest / "change").read_text() == "carried\n" and not (dest / "tracked").exists()
        report["targetTree"] = git(dest, "status", "--porcelain")
        report["finish"] = ask(src, "/api/terms/move/finish" + query, {})
        assert report["finish"]["reset"] == "reset" and not git(app, "status", "--porcelain")
        assert git(app, "rev-parse", "refs/canopy-moved/" + SESSION).strip() == wip
        assert not any(t["id"] == SOURCE_TERM for t in ask(src, "/api/terms"))
        assert sum(t["id"] == TARGET_TERM for t in ask(dst, "/api/terms")) == 1
    for key in ("resume", "load", "retry"):
        report[key]["startedAt"] = "<clock>"
    return json.dumps(report, indent=2, sort_keys=True).replace(str(base), "<pair>")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, help="test an already built canopy-server")
    binary = parser.parse_args().binary
    if binary is None:
        subprocess.run(["cargo", "build", "-q", "-p", "canopy-server"], cwd=ROOT / "rust", check=True)
        binary = ROOT / "rust/target/debug/canopy-server"
    if not (ROOT / "dist/web/index.html").is_file():
        subprocess.run(["bun", "run", "build"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="cmp.", dir="/tmp") as directory:
        scratch = Path(directory).resolve()
        bin_dir = scratch / "bin"
        bin_dir.mkdir()
        shutil.copy2(binary, bin_dir / "canopy-server")
        for name in ("bun", "tmux"):
            tool = shutil.which(name)
            if not tool:
                raise RuntimeError(name + " is required")
            (bin_dir / name).symlink_to(tool)
        (bin_dir / "claude").write_text("#!/usr/bin/perl\n$SIG{INT} = 'IGNORE';\nwhile (<STDIN>) { exit 0 if m{^/exit\\s*$}; }\n")
        # Strip login mode even when tmux starts a login shell, preserving the fixture PATH.
        (bin_dir / "shell").write_text('#!/bin/sh\n[ "$1" = -l ] && shift\nexec /bin/sh "$@"\n')
        for name in ("shell", "claude"):
            (bin_dir / name).chmod(0o755)
        found = subprocess.run(["/usr/bin/which", "-a", "claude", "codex", "agy"],
                               env={"PATH": f"{bin_dir}:/usr/bin:/bin"}, capture_output=True, text=True).stdout.splitlines()
        assert found == [str(bin_dir / "claude")], found
        seed = scratch / "seed"
        seed.mkdir()
        git(seed, "init", "-q", "-b", "main")
        (seed / "tracked").write_text("original\n")
        git(seed, "add", "tracked")
        git(seed, "-c", "user.name=Test", "-c", "user.email=test@local", "-c", "commit.gpgsign=false", "commit", "-qm", "seed")
        reference = exercise("bun", "bun", scratch / "bun", seed, bin_dir)
        differences = []
        for name, source, target in (("rst", "rust", "rust"), ("b2r", "bun", "rust"), ("r2b", "rust", "bun")):
            actual = exercise(source, target, scratch / name, seed, bin_dir)
            if actual != reference:
                differences.extend(difflib.unified_diff(reference.splitlines(), actual.splitlines(),
                                                        "bun to bun", f"{source} to {target}", lineterm=""))
            else:
                print(f"{source} to {target} matched the Bun reference", flush=True)
        if differences:
            sys.exit("\n".join(differences))


if __name__ == "__main__":
    main()
