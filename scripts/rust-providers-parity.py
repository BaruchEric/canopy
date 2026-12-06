#!/usr/bin/env python3
"""Compare kit provider adoption and restoration in scratch config directories."""
import json
from pathlib import Path
import shutil
from stat import S_IMODE
import subprocess
import tempfile

from rust_parity_http import ROOT, ask, events, server, until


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


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-cli"], check=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        base = Path(tmp)
        bun = exercise([shutil.which("bun"), str(ROOT / "bin/canopy.ts")], base / "bun", scan_at_start=True)
        rust = exercise([str(ROOT / "rust/target/debug/canopy-rs")], base / "rust", scan_at_start=False)
        assert bun == rust, [(i,a,b) for i,(a,b) in enumerate(zip(bun,rust,strict=True)) if a != b]
        print(f"{len(rust)} provider responses, events and filesystem snapshots matched")
