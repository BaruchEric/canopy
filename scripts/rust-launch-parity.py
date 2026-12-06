#!/usr/bin/env python3
"""Compare native launcher jobs with Bun using scratch checkouts and a local forge."""
import contextlib
import difflib
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from rust_parity_http import ROOT, ask, events, git, run, server, until


@contextlib.contextmanager
def assets():
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.path != "/tool":
                self.send_response(404, "Not Found")
                self.end_headers()
                return
            body = b"#!/bin/sh\necho release-started\n"
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        running = Thread(target=http.serve_forever, daemon=True)
        running.start()
        try:
            yield f"http://127.0.0.1:{http.server_port}"
        finally:
            http.shutdown()
            running.join()


def exercise(root, side, cli, bun, origin_assets):
    home, cfg, tools = root/"home", root/"config", root/"bin"
    repo, remote = root/"root/web", root/"forge.git"
    for folder in [home, cfg, tools, repo]:
        folder.mkdir(parents=True)
    (tools/"bun").symlink_to(bun)
    env = dict(HOME=str(home), PATH=f"{tools}:/usr/bin:/bin", SHELL="/bin/sh",
               GIT_CONFIG_NOSYSTEM="1", GIT_ALLOW_PROTOCOL="file", GIT_TERMINAL_PROMPT="0",
               TZ="UTC", LANG="C", NO_COLOR="1", CANOPY_CONFIG_DIR=str(cfg),
               CANOPY_TS_CLI=str(root/"missing-fallback.ts"), CANOPY_TMUX="0",
               CANOPY_LOOPBACK_AUTH="1", CANOPY_PREVIEW_PORTS="0", CANOPY_AGENT_SCAN="0",
               CANOPY_TAILCHAN_URL="off")
    gh = tools/"gh"
    gh.write_text('#!/bin/sh\ncase "$1 $2" in\n  "api repos/fixture/web/releases/tags/v1") cat "$RELEASE_FIXTURE";;\n  *) exit 1;;\nesac\n')
    gh.chmod(0o755)
    release_file = root/"release.json"
    env["RELEASE_FIXTURE"] = str(release_file)
    def metadata(name, url):
        release_file.write_text(json.dumps({"tag_name":"v1", "assets":[
            {"name":name, "size":32, "browser_download_url":origin_assets + url}
        ]}))
    metadata("fixture-tool","/tool")
    git(repo, env, "init", "-q")
    (repo/"readme").write_text("launcher fixture\n")
    git(repo, env, "add", "readme")
    env.update(GIT_AUTHOR_DATE="2024-01-01T00:00:00Z", GIT_COMMITTER_DATE="2024-01-01T00:00:00Z")
    git(repo, env, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-qm", "fixture")
    head = git(repo, env, "rev-parse", "HEAD")
    git(repo, env, "init", "--bare", "-q", str(remote))
    git(repo, env, "config", f"url.{remote.as_uri()}.insteadOf", "https://github.com/fixture/web.git")
    git(repo, env, "remote", "add", "origin", "https://github.com/fixture/web.git")
    git(repo, env, "push", "origin", "HEAD:refs/pull/7/head")

    results = {}
    def command(name, args, expected=0):
        result = run([*cli, "launch", str(repo), *args], env, ROOT, check=False)
        assert result.returncode == expected, (side, name, result.stderr, result.stdout)
        results[name] = [result.stdout, result.stderr, result.returncode]

    state = cfg/"builds/fixture/web/state.json"
    command("missing build line", ["--here"], 1)
    command("local build", ["--here", "--build", "echo built; echo ok > built.txt"])
    assert (repo/"built.txt").read_text() == "ok\n"
    command("failing build", ["--here", "--build", "echo failure >&2; exit 3"], 1)
    command("bad PR", ["--pr", "oops"], 1)
    command("PR build", ["--pr", "7", "--build", "echo built; echo ok > built.txt"])
    assert (state.parent/"pr/7/built.txt").read_text() == "ok\n"
    assert json.loads(state.read_text())["builds"]["pr:7"]["head"] == head
    results["build file bytes"] = state.read_text()
    command("remove PR", ["--rm", "pr:7"])
    assert not (state.parent/"pr/7").exists()
    command("keep checkout", ["--rm", "local"], 1)
    command("run after build", ["--here", "--run", "echo started > launched.txt"])
    until(lambda: (repo/"launched.txt").is_file(), "CLI launch")
    assert (repo/"launched.txt").read_text() == "started\n"
    assert json.loads(state.read_text())["launches"]["local"]["count"] == 1

    command("install and launch release", ["v1", "--asset", "fixture-*"])
    release_dir = state.parent/"release/v1"
    assert (release_dir/"fixture-tool").stat().st_mode & 0o111
    command("launch installed release", ["v1"])
    assert json.loads(state.read_text())["launches"]["release:v1"]["count"] == 2
    command("reject invalid release tag", ["../absent"], 1)
    results["installed state bytes"] = state.read_text()

    with server(cli,env,repo.parent) as origin, events(origin) as frames:
        def api(action, body, status=200):
            return ask(origin,"POST",f"/api/repos/{action}?id=web",body,status)
        if sys.platform == "darwin":
            result = api("launcher", {"build":"echo building; sleep 4", "run":"sleep 60"})
            assert result[str(repo)]["build"].startswith("echo building")
            results["bad PR body"] = api("build",{"pr":"7"},400)
            job = api("build", {}, 201)
            assert re.fullmatch(r"[0-9a-f]{8}", job["id"])
            assert job["repoId"] == "web" and job["status"] == "working"
            results["build started"] = job
            results["busy build"] = api("build",{},409)
            def output():
                return next((j for j in ask(origin,"GET","/api/jobs")
                             if j["id"] == job["id"] and "building" in j["lines"]), None)
            until(output, "streamed job output")
            stopped = ask(origin,"POST","/api/jobs/stop",{"id":job["id"]})
            assert stopped["status"] == "stopped"
            results["stopped"] = stopped
            results["dismissed"] = ask(origin,"DELETE","/api/jobs?id="+job["id"])
            assert ask(origin,"GET","/api/jobs") == []
            launched = api("launch",{"build":"local"})
            assert launched["running"] is True and launched["launches"] == 2
            results["HTTP launch"] = launched
            results["busy launch"] = api("launch",{"build":"local"},409)
            results["halt"] = api("halt",{"build":"local"})
            assert results["halt"] == {"ok":True,"stopped":True}
            def ended():
                rows = ask(origin,"GET","/api/repos/builds?id=web")
                return rows and rows[0]["running"] is False
            until(ended, "launched process exit")
            def install(name, path, final):
                metadata(name,path)
                job = api("install", {"tag":"v1","asset":name},201)
                def ended_job():
                    jobs = ask(origin, "GET", "/api/jobs")
                    return next((j for j in jobs if j["id"]==job["id"] and j["status"]!="working"), None)
                done = until(ended_job,"release install")
                assert done["status"] == final, done
                results["install " + final] = done
                ask(origin, "DELETE", "/api/jobs?id=" + job["id"])
            before = state.read_bytes()
            install("fixture-missing","/missing","failed")
            assert state.read_bytes() == before and (release_dir/"fixture-tool").is_file()
            install("fixture-new","/tool","done")
            assert (release_dir/"fixture-new").is_file() and not (release_dir/"fixture-tool").exists()
            assert [p.name for p in release_dir.parent.iterdir()] == ["v1"]
            results["uninstall"] = api("uninstall", {"build":"release:v1"})
            assert not release_dir.exists()
            def saw_events():
                changes = [ev.get("what") for ev in frames if ev.get("type")=="builds"]
                statuses = [ev["job"]["status"] for ev in frames if ev.get("type")=="job"]
                return (all(kind in changes for kind in ["launched","exited","installed","removed"]) and
                        all(status in statuses for status in ["working","stopped","failed","done"]) and
                        any(ev.get("type")=="job-gone" for ev in frames))
            until(saw_events, "job, dismissal and build-change events")
        else:
            results["headless build"] = api("build",{},400)
        results["final state bytes"] = state.read_text()
    text = json.dumps(results, indent=2).replace(str(root), "<scratch>")
    text = re.sub(r"(?<!\d)\d{13}(?!\d)", "<clock>", text)
    return re.sub(r'("id": ")[0-9a-f]{8}(")', r'\1<job>\2', text)


def main():
    bun = shutil.which("bun")
    if not bun:
        raise SystemExit("bun is required")
    subprocess.run(["cargo","build","-q","--manifest-path",str(ROOT/"rust/Cargo.toml"),"-p","canopy-cli"],check=True)
    with tempfile.TemporaryDirectory(prefix="canopy-launch-parity-") as scratch, assets() as forge:
        root = Path(scratch).resolve()
        expected = exercise(root/"bun","bun",[bun,str(ROOT/"bin/canopy.ts")],bun,forge)
        actual = exercise(root/"rust","rust",[str(ROOT/"rust/target/debug/canopy-rs")],bun,forge)
        if expected != actual:
            raise SystemExit("\n".join(difflib.unified_diff(expected.splitlines(), actual.splitlines(), "Bun", "Rust")))
    print("Matched builds, release installation and rollback, removal, launch counts, job controls, and persisted state on " + sys.platform)


if __name__ == "__main__":
    main()
