#!/usr/bin/env python3
"""Compare the peer routes on scratch checkouts with a locally mounted peer."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

from rust_parity_http import ROOT, ask, git, server, until


def exercise(base, cli):
    local = base / "root/app"
    peer = base / "other/app"
    config = base / "config"
    home = base / "home"
    for folder in (local, peer.parent, config, home):
        folder.mkdir(parents=True)
    peers = [{"name": "mini", "alias": None, "root": str(peer.parent), "role": "git"}]
    settings = {"self": "mac", "peerSync": "on", "seed": ["local.seed"], "peers": peers}
    env = dict(
        HOME=str(home), CODEX_HOME=str(home / ".codex"), PATH="/usr/bin:/bin",
        SHELL="/bin/sh", NODE_ENV="test", CANOPY_PEERS_JSON=json.dumps(settings),
        CANOPY_CONFIG_DIR=str(config), CANOPY_TMUX="0", CANOPY_TAILCHAN_URL="off",
        CANOPY_NO_DESKTOP="1", CANOPY_AGENT_SCAN="0", CANOPY_LOOPBACK_AUTH="1",
        CANOPY_PREVIEW_PORTS="0", GIT_ALLOW_PROTOCOL="file", GIT_TERMINAL_PROMPT="0",
        GIT_AUTHOR_NAME="fixture", GIT_AUTHOR_EMAIL="f@example.test",
        GIT_COMMITTER_NAME="fixture", GIT_COMMITTER_EMAIL="f@example.test",
        GIT_AUTHOR_DATE="2026-01-01T12:00:00Z", GIT_COMMITTER_DATE="2026-01-01T12:00:00Z",
    )
    git(local, env, "init", "-q", "-b", "main")
    git(local, env, "commit", "-q", "--allow-empty", "-m", "one")
    git(peer.parent, env, "clone", "-q", str(local), "app")
    outcomes = []
    with server(cli, env, local.parent) as origin:
        def action(data, repo="app", status=200):
            return ask(origin, "POST", "/api/repos/peer?id=" + repo, data, status)

        def card():
            tree = ask(origin, "GET", "/api/tree")
            return next(repo for repo in tree["repos"] if repo["id"] == "app")

        info = ask(origin, "GET", "/api/peers")
        assert (info["self"], info["sync"], info["peers"], info["root"]) == (
            "mac", "on", peers, str(local.parent))
        outcomes.append("configured peers")
        def last_seen():
            seen = ask(origin, "GET", "/api/peers")["seen"]
            return next((entry["at"] for entry in seen
                         if entry["name"] == "mini" and entry["ok"]), 0)

        startup_seen = until(last_seen, "scheduled startup pass to reach the local peer")
        assert ask(origin, "POST", "/api/peers/sync", {}, 202) == {}
        until(lambda: last_seen() > startup_seen, "manual peer pass to finish")
        outcomes.append("manual pass completed")

        git(peer, env, "commit", "-q", "--allow-empty", "-m", "two")
        moved = action({"action": "sync"})["peers"]["moved"]
        assert moved[0]["branch"] == "main"
        assert git(local, env, "rev-parse", "HEAD") == git(peer, env, "rev-parse", "HEAD")
        outcomes.append(moved)
        before = card()["peers"]
        ask(origin, "POST", "/api/rescan", {})
        assert card()["peers"] == before
        outcomes.append("rescan retained peer state")

        for data, repo, status in [
            (None, "app", 400), ({}, "app", 400), ({"action": None}, "app", 400),
            ({"action": {}}, "app", 400), ({"action": ["sync"]}, "app", 400),
            ({"action": "dance"}, "app", 400), ({"action": "take", "branch": "main"}, "app", 400),
            ({"action": "track", "peer": "mini"}, "app", 400),
            ({"action": "take", "branch": "main", "peer": "missing"}, "app", 404),
            ({"action": "sync"}, "other", 404),
            ({"action": "take", "peer": "mini", "branch": "main"}, "app", 409),
        ]:
            outcomes.append(action(data, repo, status))

        git(peer, env, "switch", "-qc", "topic")
        (peer / "draft.txt").write_text("work from mini")
        git(peer, env, "add", "draft.txt")
        git(peer, env, "commit", "-qm", "work in progress")
        git(peer, env, "update-ref", "refs/wip/main", "HEAD")
        git(peer, env, "switch", "-q", "main")
        action({"action": "sync"})
        action({"action": "track", "peer": "mini", "branch": "topic"})
        assert git(local, env, "rev-parse", "topic") == git(peer, env, "rev-parse", "topic")
        outcomes.append("tracked advertised branch")
        take = action({"action": "take", "peer": "mini", "branch": "main"})["take"]
        assert take["how"] == "files" and (local / "draft.txt").read_text() == "work from mini"
        outcomes.append(take)
        for checkout in (peer, local):
            with (checkout / ".git/info/exclude").open("a") as rules:
                rules.write("\nlocal.seed\n")
        (peer / "local.seed").write_bytes(b"local peer fixture")
        action({"action": "seed"})
        assert (local / "local.seed").read_bytes() == b"local peer fixture"
        outcomes.append("copied ignored seed file")
    return outcomes


def main():
    bun = shutil.which("bun")
    if not bun:
        raise SystemExit("bun is required")
    subprocess.run(["cargo", "build", "-q", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-cli"], check=True)
    with tempfile.TemporaryDirectory() as scratch:
        base = Path(scratch).resolve()
        expected = exercise(base / "bun", [bun, str(ROOT / "bin/canopy.ts")])
        actual = exercise(base / "rust", [str(ROOT / "rust/target/debug/canopy-rs")])
        assert expected == actual, (expected, actual)
        print(f"peer checks matched: {len(actual)} of {len(expected)}")


if __name__ == "__main__":
    main()
