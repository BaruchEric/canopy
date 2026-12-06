#!/usr/bin/env python3
"""Exercise the native writer as PID 1 with a private store and no network."""
import argparse
from pathlib import Path
import subprocess
import time

IMAGE = "rust:1.100.1-bookworm"
BIN = "/usr/local/bin/canopy-secrets"
SOCKET = "/run/writer/secrets.sock"


def docker(*args, check=True):
    return subprocess.run(["docker", *args], capture_output=True, text=True, check=check)


def main(binary):
    result = docker(
        "create", "--pull=never", "--network=none",
        "--mount", f"type=bind,source={binary.resolve(strict=True)},target={BIN},readonly",
        "-e", "CANOPY_SECRETS_CALLER_GID=4242", "-e", f"CANOPY_SECRETS_SOCKET={SOCKET}",
        "-e", "CANOPY_SECRETS_DATA=/scratch/data", "-e", "CANOPY_RESTART_DIR=/scratch/restart",
        IMAGE, BIN,
    )
    container = result.stdout.strip()

    def run(*args, user=None, check=True):
        identity = ["-u", user] if user else []
        return docker("exec", *identity, container, *args, check=check)

    def start():
        docker("start", container)
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if run(BIN, "--health", user="10001:4242", check=False).returncode == 0:
                return
            if docker("inspect", "--format={{.State.Running}}", container).stdout.strip() == "false":
                break
            time.sleep(0.2)
        raise RuntimeError("writer did not become healthy in the disposable container")

    try:
        start()
        assert run("stat", "-c", "%u:%g %a", "/run/writer", SOCKET).stdout.splitlines() == [
            "0:4242 750", "0:4242 660",
        ]
        assert run(BIN, "--health", user="10002:10003", check=False).returncode == 1
        run("python3", "-c", """
import json, socket
def ask(req):
    with socket.socket(socket.AF_UNIX) as s:
        s.connect('/run/writer/secrets.sock')
        s.sendall(json.dumps(req).encode()+b'\\n')
        return json.load(s.makefile())
info = ask({'t':'info'})['data']
assert info['role'] == 'writer' and info['firstPasskey'] and not info['session']
assert info['head'] and info['sinksAt'] == info['head']
refused = ask({'t':'act', 'act':{'a':'reveal','name':'sample'}})
assert refused == {'ok':False, 'error':'open the passkey gate first','gate':'passkey'}
log = ask({'t':'audit'})['data']
assert log[0]['action'] == 'reveal' and log[0]['detail'] == 'no passkey session'
""", user="10001:4242")
        path = "/scratch/data/repo"
        head = run("git", "-C", path, "rev-parse", "HEAD").stdout.strip()
        # A second writer must leave the live Unix socket in place.
        assert run(BIN, check=False).returncode == 1
        assert run(BIN, "--health", user="10001:4242").returncode == 0
        docker("stop", "-t", "10", container)
        assert docker("inspect", "--format={{.State.ExitCode}}", container).stdout.strip() == "0"
        start()
        assert run("git", "-C", path, "rev-parse", "HEAD").stdout.strip() == head
        assert run("stat", "-c", "%a", "/scratch/data/audit.jsonl").stdout.strip() == "600"
        print("Linux writer startup, socket ownership, caller access, gate refusal, audit, shutdown and restart passed")
    finally:
        docker("rm", "-f", container, check=False)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    main(parser.parse_args().binary)
