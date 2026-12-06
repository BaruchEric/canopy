#!/usr/bin/env python3
"""Compare registry HTTP reads and streamed changes against a loopback broker."""
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Queue
import shutil
import subprocess
import tempfile
from threading import Event, Thread
from urllib.parse import parse_qs, urlsplit

from rust_parity_http import ROOT, ask, events, server, until


class Broker(ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.rows = [{"id": "one", "node": "registry-fixture", "state": "idle", "startedAt": 1, "seenAt": 100},
                     {"id": "ended", "node": "mini", "state": "ended", "seenAt": 50}]
        self.fail = True
        self.frames = Queue()
        self.connected = Event()
        self.cursors = []
        self.reads = 0


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        path = urlsplit(self.path)
        query = parse_qs(path.query)
        broker = self.server
        if path.path == "/v1/stream" and query.get("channels") == ["agents"]:
            assert self.headers["x-tailchan-as"] == "registry-fixture"
            broker.cursors.append(query.get("since"))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(b"event: ready\ndata: {}\n\n")
            self.wfile.flush()
            broker.connected.set()
            while (frame := broker.frames.get()) is not None:
                self.wfile.write(frame)
                self.wfile.flush()
            return
        if path.path == "/v1/agents":
            assert query == {"state": ["all"]}
            assert self.headers["x-tailchan-as"] == "registry-fixture"
            broker.reads += 1
            self.send_response(503 if broker.fail else 200)
            body = {"error": "fixture offline"} if broker.fail else broker.rows
        else:
            self.send_response(404)
            body = {}
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(body).encode())


def exercise(base, cli):
    home, config, tree = (base / name for name in ("home", "config", "tree"))
    for folder in (home, config, tree):
        folder.mkdir(parents=True)
    (config / "config.json").write_text('{"self":"registry-fixture"}')
    results = []
    with Broker() as broker:
        worker = Thread(target=broker.serve_forever, daemon=True)
        worker.start()
        env = dict(HOME=str(home), PATH="/usr/bin:/bin", SHELL="/bin/sh", NODE_ENV="test",
                   CANOPY_CONFIG_DIR=str(config), CANOPY_TMUX="0", CANOPY_NO_DESKTOP="1",
                   CANOPY_TAILCHAN_URL=f"http://127.0.0.1:{broker.server_port}",
                   CANOPY_TAILCHAN_BOT="registry-fixture", CANOPY_AGENT_SCAN="0",
                   CANOPY_LOOPBACK_AUTH="1", CANOPY_PREVIEW_PORTS="0", GIT_ALLOW_PROTOCOL="file")
        try:
            with server(cli, env, tree) as origin, events(origin) as stream:
                route = "/api/registry"
                read = lambda: ask(origin, "GET", route)
                assert broker.connected.wait(8)
                info = ask(origin, "GET", "/api/awake")
                assert (info["mode"], info["working"], info["holding"]) == ("off", 0, False)
                results.append(info)
                results.append(ask(origin, "POST", "/api/awake", {"mode": "always"}))
                assert results[-1]["mode"] == "always" and not results[-1]["holding"]
                assert json.loads((config / "config.json").read_text())["awake"] == "always"
                results.append(ask(origin, "POST", "/api/awake", {"mode": "invalid"}, 400))
                results.append(ask(origin, "GET", route, status=502))
                assert results[-1] == {"error": "tailchan: fixture offline"}
                broker.fail = False
                results.append(read())
                assert [x["id"] for x in results[-1]["cards"]] == ["one", "ended"]
                count = broker.reads
                assert read() == results[-1] and broker.reads == count
                results.append(ask(origin, "GET", "/api/agents/pulse"))
                results.append(ask(origin, "POST", route, {}, 404))

                def emit(seq, card):
                    msg = dict(id=seq, channel="agents", handle="tailchan", node="tailchan",
                               ts=1, kind="event", meta={},
                               body=json.dumps({"type": "agent", "card": card}))
                    broker.frames.put(("event: message\ndata: " + json.dumps(msg) + "\n\n").encode())

                def changed(state, beat):
                    info = read()
                    card = info["cards"][0]
                    return info if (card["state"], card["seenAt"]) == (state, beat) else None

                newer = dict(broker.rows[0], state="working", seenAt=300)
                emit(17, newer)
                results.append(until(lambda: changed("working", 300), "working card"))
                def awake_working():
                    info = ask(origin, "GET", "/api/awake")
                    return info if info["working"] == 1 else None
                results.append(until(awake_working, "local working count"))
                emit(18, dict(newer, state="ended", seenAt=200))
                emit(19, dict(newer, seenAt=400))
                results.append(until(lambda: changed("working", 400), "heartbeat"))
                broker.rows = [dict(newer, seenAt=400)]
                broker.frames.put(None)
                until(lambda: len(read()["cards"]) == 1, "reconnect and sweep")
                assert broker.cursors == [None, ["19"]], broker.cursors
                results.append(read())
                until(lambda: any(f.get("gone") == ["ended"] for f in stream if f.get("type") == "registry"), "sweep event")
                frames = [f for f in stream if f.get("type") == "registry"]
                assert [len(f["cards"]) for f in frames] == [2, 1, 0], frames
                results.extend(frames)
        finally:
            broker.frames.put(None)
            broker.shutdown()
            worker.join()
    return results


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-cli"], check=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        base = Path(tmp)
        bun = exercise(base / "bun", [shutil.which("bun"), str(ROOT / "bin/canopy.ts")])
        rust = exercise(base / "rust", [str(ROOT / "rust/target/debug/canopy-rs")])
        assert bun == rust, [(i, x, y) for i, (x, y) in enumerate(zip(bun, rust, strict=True)) if x != y]
        print(f"{len(rust)} registry HTTP responses and events matched, including reconnect with cursor and sweep")
