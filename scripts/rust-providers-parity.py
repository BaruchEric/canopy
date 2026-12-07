#!/usr/bin/env python3
"""Compare kit provider adoption and restoration in scratch config directories,
then a providers folder that misbehaves: unreadable, read-only, links, folders
where files go, a record that is not JSON or cannot be written, and the kit
frames a sync, an adoption and a restore send."""
import json
import os
from pathlib import Path
import re
import shutil
from stat import S_IMODE, S_ISDIR, S_ISLNK
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request

from rust_parity_http import HTTP, ROOT, ask, events, server, until


def exercise(cli, base, *, scan_at_start):
    config, root, home = (base / name for name in ("config", "tree", "home"))
    providers = config / "providers"
    for directory in (providers, root, home):
        directory.mkdir(parents=True)
    kit = base / "kit.json"
    kit.write_text(json.dumps({
        "version": 1,
        "machines": {"here": {"backend": "fixture"}, "far": {"backend": "elsewhere"}},
        "targets": [{"agent": "claude", "mode": "store", "skills": str(home / ".claude/skills")}],
        "skills": {},
        "providers": {
            "sample": {"settings": {"env": {"ANTHROPIC_MODEL": "kit-model"}}},
            "managed": {"settings": {"env": {"ANTHROPIC_MODEL": "managed-model"}}},
            "far": {"machines": ["far"], "settings": {"env": {"ANTHROPIC_MODEL": "far-model"}}},
        }
    }))
    (config / "config.json").write_text('{"self":"fixture"}')
    original = b'{"env":{"ANTHROPIC_MODEL":"hand-model"}}\n'
    hand = providers / "sample.json"
    hand.write_bytes(original)
    hand.chmod(0o640)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), CANOPY_KIT=str(kit),
               KIT_CONTAINER="0", PATH="/usr/bin:/bin", SHELL="/bin/sh", NODE_ENV="test",
               CANOPY_TAILCHAN_URL="off", CANOPY_TMUX="0", GIT_ALLOW_PROTOCOL="file",
               CANOPY_LOOPBACK_AUTH="1", CANOPY_NO_DESKTOP="1", CANOPY_PREVIEW_PORTS="0")

    results = []
    def snapshot():
        results.append({str(p.relative_to(providers)): (S_IMODE(p.stat().st_mode), p.read_bytes())
                        for p in providers.rglob("*") if p.is_file()})

    def act(origin, name, body, status=200):
        data = ask(origin, "POST", "/api/kit/providers/" + name, body, status, content_type="application/json")
        results.append(data)
        return data

    def listed(origin):
        view = ask(origin, "GET", "/api/loadouts")
        return view if any(p["id"] == "sample" for p in view.get("providers", [])) else None

    with server(cli, env, root) as origin:
        # Bun test mode disables the startup scan. Rust reads the loadouts on startup.
        if scan_at_start:
            ask(origin, "POST", "/api/kit/scan", {})
        results.append(until(lambda: listed(origin), "provider scan"))
        snapshot()
        act(origin, "adopt", {}, 400)
        act(origin, "adopt", {"id": "absent"}, 404)
        act(origin, "adopt", {"id": "far"}, 409)
        act(origin, "restore", {"id": "not an id"}, 400)
        act(origin, "adopt", {"id": "sample"})
        assert (providers / ".canopy-kit-adopted/sample.json").read_bytes() == original
        assert json.loads(hand.read_bytes())["env"]["ANTHROPIC_MODEL"] == "kit-model"
        assert S_IMODE(hand.stat().st_mode) == 0o600
        snapshot()
        act(origin, "adopt", {"id": "sample"}, 409)
    with server(cli, env, root) as origin:
        if scan_at_start:
            ask(origin, "POST", "/api/kit/scan", {})
        results.append(until(lambda: listed(origin), "provider scan after restart"))
        act(origin, "restore", {"id": "sample"})
        assert hand.read_bytes() == original and S_IMODE(hand.stat().st_mode) == 0o640
        snapshot()
        act(origin, "restore", {"id": "sample"}, 409)
    # This backend has no local kit machine and handles no remote machines.
    (config / "config.json").write_text('{"self":"independent"}')
    with server(cli, env, root) as origin:
        if scan_at_start:
            ask(origin, "POST", "/api/kit/scan", {})
        until(lambda: listed(origin), "standalone provider scan")
        with events(origin) as frames:
            for action in ("adopt", "restore"):
                snapshot_view = act(origin, action, {"id": "sample"})
                expected = {"ok": True, "error": None, "machines": [], "cells": [], "loadouts": snapshot_view}
                frame = until(lambda: next((f for f in frames if f.get("type") == "kit" and f.get("kit") == expected), None), "complete kit event after " + action)
                results.append(frame)
    return results


def raw(origin, method, path, data=None):
    """Status, content type and body text: Bun answers a failure that is no
    ProviderError with its HTML error page, which json.loads cannot read."""
    request = Request(origin + path, method=method, data=None if data is None else json.dumps(data).encode(),
                      headers={"Content-Type": "application/json"})
    try:
        response = HTTP.open(request, timeout=20)
    except HTTPError as err:
        response = err
    with response:
        return response.status, response.headers.get("Content-Type"), response.read().decode()


def failures(cli, base):
    config, root, home = (base / name for name in ("config", "tree", "home"))
    providers = config / "providers"
    for directory in (providers, root, home):
        directory.mkdir(parents=True)
    kit = base / "kit.json"
    model = lambda name: {"settings": {"env": {"ANTHROPIC_MODEL": name}}}
    def write_kit(extra=(), drop=()):
        block = {"sample": model("kit-model"), "managed": model("managed-model"),
                 # declared without settings, and no file for it here
                 "bare": {},
                 "linked": model("linked-model"), "dangling": model("dangling-model"),
                 "dirlike": model("dir-model"), "locked": model("locked-model"), "notjson": model("nj-model")}
        block.update(extra)
        for name in drop:
            del block[name]
        kit.write_text(json.dumps({
            "version": 1,
            "machines": {"here": {"backend": "fixture"}, "far": {"backend": "elsewhere"}},
            "targets": [{"agent": "claude", "mode": "store", "skills": str(home / ".claude/skills")}],
            "skills": {}, "providers": block}))
    write_kit()
    (config / "config.json").write_text('{"self":"fixture"}')
    (providers / "sample.json").write_bytes(b'{"env":{"ANTHROPIC_MODEL":"hand-model"}}\n')
    (base / "elsewhere.json").write_text('{"env":{"ANTHROPIC_MODEL":"linked-hand"}}\n')
    os.symlink(base / "elsewhere.json", providers / "linked.json")
    os.symlink(base / "gone.json", providers / "dangling.json")
    (providers / "dirlike.json").mkdir()
    (providers / "dirlike.json/inner").write_text("x")
    (providers / "locked.json").write_text('{"locked":true}\n')
    (providers / "locked.json").chmod(0)
    (providers / "notjson.json").write_text("not json at all")
    record = providers / ".canopy-kit.json"
    record.write_text("{not json")
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), CANOPY_KIT=str(kit),
               KIT_CONTAINER="0", PATH="/usr/bin:/bin", SHELL="/bin/sh", NODE_ENV="test",
               CANOPY_TAILCHAN_URL="off", CANOPY_TMUX="0", GIT_ALLOW_PROTOCOL="file",
               CANOPY_LOOPBACK_AUTH="1", CANOPY_NO_DESKTOP="1", CANOPY_PREVIEW_PORTS="0")
    results = []
    def mask(text):
        text = re.sub(r"\.tmp-\d+-[a-z0-9]+", ".tmp-<pid>-<r>", text.replace(str(base), "<base>"))
        return re.sub(r'"at": ?\d+', '"at":<t>', text)
    def snapshot():
        found = {}
        for directory, dirs, files in os.walk(providers):
            for name in dirs + files:
                path = Path(directory) / name
                st = path.lstat()
                key = str(path.relative_to(providers))
                if S_ISLNK(st.st_mode):
                    found[key] = ("link", mask(os.readlink(path)))
                elif S_ISDIR(st.st_mode):
                    found[key] = ("dir", S_IMODE(st.st_mode))
                else:
                    found[key] = ("file", S_IMODE(st.st_mode), mask(path.read_text()))
        results.append(found)
    def get(path):
        status, kind, body = raw(origin, "GET", path)
        results.append((path, status, kind, mask(body)))
    def post(path, data, *, html_500=False):
        status, kind, body = raw(origin, "POST", path, data)
        # Bun's HTML error page for a failure that is no ProviderError; this
        # port answers the same status with the reason as JSON
        results.append((path, data, status) if html_500 and status == 500 else (path, data, status, kind, mask(body)))
    def scan():
        status, _, _ = raw(origin, "POST", "/api/kit/scan", {})
        results.append(("scan", status))
        get("/api/loadouts")
    def moved_record():
        os.replace(record, base / "record.json")
        record.mkdir()
    def record_back():
        record.rmdir()
        os.replace(base / "record.json", record)
    with server(cli, env, root) as origin:
        # Bun test mode scans on demand only; Rust scans at its start too, so
        # its frames are counted once the kit reads the providers
        scan()
        until(lambda: "loadouts" in ask(origin, "GET", "/api/kit"), "a kit with loadouts")
        time.sleep(0.3)
        get("/api/kit")
        snapshot()
        with events(origin) as frames:
            # a provider to write while the record is a folder: the sync fails
            # and the views fall back to the last
            moved_record()
            write_kit({"fresh": model("fresh-model")})
            scan()
            snapshot()
            record_back()
            # a read-only folder: managed's remove and fresh's write fail
            write_kit({"fresh": model("fresh-model")}, drop=("managed",))
            providers.chmod(0o500)
            try:
                scan()
            finally:
                providers.chmod(0o700)
            snapshot()
            # a folder that cannot be listed or read
            providers.chmod(0)
            try:
                scan()
            finally:
                providers.chmod(0o700)
            snapshot()
            write_kit()
            scan()
            for action, name in (("adopt", "sample"), ("adopt", "linked")):
                post("/api/kit/providers/" + action, {"id": name})
            get("/api/kit")
            snapshot()
            for name in ("sample", "linked"):
                post("/api/kit/providers/restore", {"id": name})
            get("/api/kit")
            snapshot()
            # the providers folder itself a link: to a real folder, then to
            # nothing
            real = base / "real-providers"
            os.replace(providers, real)
            os.symlink(real, providers)
            try:
                scan()
                post("/api/kit/providers/adopt", {"id": "sample"})
                snapshot()
                post("/api/kit/providers/restore", {"id": "sample"})
                snapshot()
                providers.unlink()
                os.symlink(base / "nowhere", providers)
                scan()
                post("/api/kit/providers/adopt", {"id": "sample"}, html_500=True)
                results.append(("dangling", os.path.lexists(base / "nowhere"), os.path.islink(providers)))
            finally:
                if os.path.islink(providers):
                    providers.unlink()
                if os.path.isdir(base / "nowhere") and not os.path.islink(base / "nowhere"):
                    shutil.rmtree(base / "nowhere")
                os.replace(real, providers)
            scan()
            snapshot()
            # an adopt whose record cannot be written moves the files and
            # keeps the views; the restore then finds no record of it
            moved_record()
            try:
                post("/api/kit/providers/adopt", {"id": "sample"}, html_500=True)
                snapshot()
                post("/api/kit/providers/restore", {"id": "sample"})
                get("/api/loadouts")
            finally:
                record_back()
            time.sleep(0.5)
            # every kit frame whole, and the order of every frame's type
            kinds = []
            for frame in list(frames):
                kinds.append(frame.get("type"))
                if frame.get("type") == "kit":
                    results.append(("kit frame", mask(json.dumps(frame["kit"], sort_keys=True))))
            results.append(("frame types", kinds))
    return results


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-cli"], check=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        base = Path(tmp)
        bun = exercise([shutil.which("bun"), str(ROOT / "bin/canopy.ts")], base / "bun", scan_at_start=True)
        rust = exercise([str(ROOT / "rust/target/debug/canopy-rs")], base / "rust", scan_at_start=False)
        assert bun == rust, [(i,a,b) for i,(a,b) in enumerate(zip(bun,rust,strict=True)) if a != b]
        print(f"{len(rust)} provider responses, events and filesystem snapshots matched")
        bun = failures([shutil.which("bun"), str(ROOT / "bin/canopy.ts")], base / "bun-failures")
        rust = failures([str(ROOT / "rust/target/debug/canopy-rs")], base / "rust-failures")
        assert len(bun) == len(rust), (len(bun), len(rust), bun[len(rust):], rust[len(bun):])
        for index, (b, r) in enumerate(zip(bun, rust)):
            assert b == r, (index, b, r)
        frames = sum(1 for r in rust if isinstance(r, tuple) and r[0] == "kit frame")
        print(f"{len(rust)} provider failure responses, snapshots and kit frames matched ({frames} frames in order)")
