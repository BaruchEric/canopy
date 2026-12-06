#!/usr/bin/env python3
"""Compare the HTTP secrets relay, its session cookie and the requests seen by a local writer."""
import contextlib
import json
from pathlib import Path
import shutil
import socketserver
import subprocess
import tempfile
import threading
from urllib.error import HTTPError
from urllib.request import Request

from rust_parity_http import HTTP, ROOT, git, server

PAGE = "https://page.example.test"
TOKEN = "X" * 43


class Writer(socketserver.StreamRequestHandler):
    def handle(self):
        req = json.loads(self.rfile.readline())
        self.server.requests.append(req)
        kind = req["t"]
        if kind == "info":
            data = {"role": "writer", "session": req["token"] == TOKEN}
        elif kind == "finish":
            data = {"token": TOKEN, "maxAgeS": 3600.5}
        elif kind == "act" and req["token"] != TOKEN:
            self.wfile.write(b'{"ok":false,"gate":"passkey","error":"open the passkey gate first"}\n')
            return
        elif kind == "audit":
            data = [{"action": "login", "ok": True}]
        else:
            data = {"received": kind}
        self.wfile.write(json.dumps({"ok": True, "data": data}).encode() + b"\n")


def exercise(cli, scratch, side):
    home, config, root = scratch / "home", scratch / side, scratch / "tree"
    for folder in [home, config, root]:
        folder.mkdir(exist_ok=True)
    (config / "config.json").write_text('{"self":"fixture"}')
    socket = scratch / f"{side}.sock"
    env = dict(HOME=str(home), CODEX_HOME=str(home / ".codex"), PATH="/usr/bin:/bin",
               SHELL="/bin/sh", NODE_ENV="test", CANOPY_CONFIG_DIR=str(config),
               CANOPY_SECRETS_SOCKET=str(socket), CANOPY_SECRETS_ORIGIN=PAGE,
               CANOPY_ORIGINS=PAGE + ",https://other.example.test", CANOPY_TMUX="0",
               CANOPY_TAILCHAN_URL="off", CANOPY_NO_DESKTOP="1", CANOPY_AGENT_SCAN="0",
               CANOPY_LOOPBACK_AUTH="1", CANOPY_PREVIEW_PORTS="0", GIT_ALLOW_PROTOCOL="file")
    dotclaude = home / ".claude"
    dotclaude.mkdir(exist_ok=True)
    git(dotclaude, env, "init", "-q")
    ignore = dotclaude / ".gitignore"
    ignore.write_text("")
    results = []
    with contextlib.ExitStack() as stack:
        writer = stack.enter_context(socketserver.UnixStreamServer(str(socket), Writer))
        writer.requests = []
        threading.Thread(target=writer.serve_forever, daemon=True).start()
        stack.callback(writer.shutdown)
        origin = stack.enter_context(server(cli, env, root))

        def call(path, status, body=None, page=PAGE, token=None, method=None):
            headers = {"Content-Type": "application/json"}
            if page:
                headers["Origin"] = page
            if token:
                headers["Cookie"] = "canopy_secrets=" + token
            req = Request(origin + "/api/secrets" + path, headers=headers, method=method,
                          data=None if body is None else json.dumps(body).encode())
            writer.requests.clear()
            try:
                resp = HTTP.open(req, timeout=8)
            except HTTPError as e:
                resp = e
            with resp:
                raw = resp.read()
                assert resp.status == status, (path, resp.status, raw)
                assert resp.headers.get("Cache-Control") == "no-store", path
                results.append((resp.status, resp.headers.get("Set-Cookie"), raw, writer.requests.copy()))
                return json.loads(raw) if raw else None

        call("", 200)
        assert call("", 200, token=TOKEN)["session"] is True
        call("/audit", 200)
        for path, method in [("/logout", "GET"), ("", "PUT"), ("/audit", "POST"),
                             ("", "HEAD"), ("/", "GET"), ("/unknown/action", "POST")]:
            call(path, 404, method=method)
            assert not writer.requests
        call("/gate/begin", 403, {"kind": "login"}, page=None)
        assert not writer.requests
        call("/gate/begin", 403, {"kind": "login"}, page="https://other.example.test")
        call("/gate/begin", 400, {"kind": "unknown"})
        call("/gate/begin", 200, {"kind": "register", "code": "fixture"})
        assert call("/gate/finish", 200, {"kind": "login", "response": {"id": "fixture"}}) == {"ok": True}
        assert results[-1][1] == f"canopy_secrets={TOKEN}; Path=/api/secrets; HttpOnly; Secure; SameSite=Strict; Max-Age=3600"
        assert writer.requests[-1] == {"t": "info", "token": None}
        reveal = {"act": {"a": "reveal", "name": "fixture"}}
        call("/act", 401, reveal)
        assert "Max-Age=0" in results[-1][1]
        call("/act", 200, reveal, token=TOKEN)
        assert len(writer.requests) == 1
        call("/act", 400, {"act": {"a": "unknown"}})
        call("/act", 200, {"act": {"a": "edit", "name": "fixture", "description": "", "tags": []}}, token=TOKEN)
        grant = {"a": "mcp-allow", "server": "chat", "hash": "1" * 64,
                 "def": {"command": "sample", "args": [], "url": None, "env": ["KEY"], "headers": []},
                 "env": {"KEY": "fixture"}, "headers": {}, "homes": {"mini": "/mini"}}
        call("/act", 409, {"act": grant}, token=TOKEN)
        assert not writer.requests
        ignore.write_text("mcp-env/\n")
        call("/act", 200, {"act": grant}, token=TOKEN)
        proposal = {"from": "mac", "source": "/tmp/sample", "key": "A", "sealed": "", "merges": None}
        call("/proposals", 200, {"items": [proposal]}, page="https://other.example.test")
        call("/proposals", 400, {"items": [proposal] * 201})
        call("/logout", 200, {}, token=TOKEN)
        call("/logout", 200, {})
        assert not writer.requests
        socket.unlink()
        call("/gate/begin", 503, {"kind": "login"})
        call("", 200)
        call("/audit", 503)
    return results


def main():
    subprocess.run(["cargo", "build", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-cli"], check=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        base = Path(tmp).resolve()
        bun = exercise([shutil.which("bun"), str(ROOT / "bin/canopy.ts")], base, "bun")
        rust = exercise([str(ROOT / "rust/target/debug/canopy-rs")], base, "rust")
        for i, (a, b) in enumerate(zip(bun, rust, strict=True)):
            assert a == b, (i, a, b)
        print(f"{len(rust)} secrets relay comparisons matched")


if __name__ == "__main__":
    main()
