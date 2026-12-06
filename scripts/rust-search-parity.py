#!/usr/bin/env python3
"""Compare multi-repo and single-repo search over tracked scratch files."""
import shutil
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import urlencode

from rust_parity_http import ROOT, ask, git, server, until


def exercise(cli, base):
    root, config, home = (base / name for name in ("tree", "config", "home"))
    for directory in (root, config, home):
        directory.mkdir(parents=True)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH="/usr/bin:/bin",
               SHELL="/bin/sh", NODE_ENV="test", CANOPY_TAILCHAN_URL="off", CANOPY_TMUX="0",
               CANOPY_LOOPBACK_AUTH="1", CANOPY_NO_DESKTOP="1", CANOPY_PREVIEW_PORTS="0",
               GIT_ALLOW_PROTOCOL="file")
    for name in ("alpha", "beta"):
        repo = root / name
        repo.mkdir()
        git(repo, env, "init", "-q", "-b", "main")
        (repo / "a: b.txt").write_text("    NEEDLE " + name + "\nline two match-rf\n")
        (repo / "ignored").write_text("needle only in the untracked file")
        (repo / "long").write_text("😀" + "x" * 77 + "unicode-needle" + "z" * 300)
        (repo / "list").write_text("capped result\n" * 501)
        git(repo, env, "add", "--", "a: b.txt", "long", "list")

    with server(cli, env, root) as origin:
        until(lambda: {"alpha", "beta"} <= {r["id"] for r in ask(origin, "GET", "/api/tree")["repos"]},
              "both scratch repos")
        def one(repo, query, status=200):
            return ask(origin, "GET", "/api/repos/grep?" + urlencode({"id": repo, "q": query}),
                       status=status, content_type="application/json;charset=utf-8")
        def many(body, status=200):
            return ask(origin, "POST", "/api/grep", body, status, content_type="application/json;charset=utf-8")
        rows = [one("alpha", " needle "), one("beta", "-rf"), one("alpha", "untracked"),
                one("alpha", "capped"), one("alpha", "unicode-needle"),
                one("unknown", "", 404), one("alpha", "\u3000 ", 400),
                one("beta", "a\nb", 400), one("beta", "😀" * 101, 400),
                many({"q": "needle", "ids": ["beta", "alpha", "beta"]}),
                many({"q": "needle", "ids": []}), many({"q": "needle", "ids": ["missing"]}, 404),
                many({"q": "needle", "ids": ["alpha", 12]}, 400), many({"ids": False}, 400)]
        assert rows[0]["hits"][0] == {"file": "a: b.txt", "line": 1, "col": 1, "text": "NEEDLE alpha"}
        assert rows[1]["hits"][0]["col"] == 15
        assert rows[2] == {"hits": [], "truncated": False}
        assert len(rows[3]["hits"]) == 500 and rows[3]["truncated"]
        assert rows[4]["hits"][0]["text"].startswith("…\ude00")
        assert [r["repo"] for r in rows[9]] == ["beta", "alpha", "beta"]
        git(root / "beta", env, "config", "grep.patternType", "broken")
        error = one("beta", "needle", 500)
        mixed = many({"q": "needle", "ids": ["alpha", "beta"]})
        assert "broken" in error["error"] and mixed[0]["hits"] == rows[0]["hits"]
        assert mixed[1] == {"repo": "beta", "hits": [], "truncated": False, **error}
        rows.extend([error, mixed])
        for method, route in [("POST", "/api/repos/grep?id=alpha"), ("GET", "/api/grep"),
                              ("POST", "/api/repos/grep?id=absent")]:
            rows.append(ask(origin, method, route, status=404, content_type="application/json;charset=utf-8"))
        return rows


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
                    "-p", "canopy-cli"], check=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        base = Path(tmp)
        bun = exercise([shutil.which("bun"), str(ROOT / "bin/canopy.ts")], base / "bun")
        rust = exercise([str(ROOT / "rust/target/debug/canopy-rs")], base / "rust")
        assert bun == rust, [i for i, (a,b) in enumerate(zip(bun, rust, strict=True)) if a != b]
        print(f"{len(rust)} search responses matched")
