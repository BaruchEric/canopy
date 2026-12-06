#!/usr/bin/env python3
"""Exercise both map routes with a local checkout, the vendored scripts and a stand-in Claude."""
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
import shlex
import shutil
import subprocess
import tempfile
from pathlib import Path
from urllib.request import Request
from rust_parity_http import HTTP, ROOT, ask, git, server, until

SCRIPTS = ROOT / 'lib/floorplan/skills/floorplan/scripts'
ENDPOINT = '/api/repos/floorplan?id=shop'


def exercise(cli, base):
    repo = base / 'tree/shop'
    home, config, binaries = (base / n for n in ('home', 'config', 'bin'))
    for path in (repo, home, config, binaries):
        path.mkdir(parents=True)
    node = shutil.which('node')
    (binaries / 'node').symlink_to(node)
    fake = binaries / 'claude'
    fake.write_text('#!/bin/sh\n[ -n "$CANOPY_RUN" ] || exit 1\nexec ' +
                    shlex.join([shutil.which('bun'), str(ROOT / 'src/core/testdata/fake-claude.ts')]) + ' "$@"\n')
    fake.chmod(0o755)
    env = dict(HOME=str(home), PATH=f'{binaries}:/usr/bin:/bin', SHELL='/bin/sh',
               CANOPY_CONFIG_DIR=str(config), CANOPY_TAILCHAN_URL='off', CANOPY_TMUX='0',
               NODE_ENV='test', CANOPY_LOOPBACK_AUTH='1', CANOPY_NO_DESKTOP='1',
               CANOPY_PREVIEW_PORTS='0', GIT_ALLOW_PROTOCOL='file', FLOORPLAN_UNATTENDED='1',
               FAKE_CLAUDE_MODE='hang',
               FAKE_CLAUDE_LOG=str(base / 'driver.log'))
    git(repo, env, 'init', '-q', '-b', 'main')
    (repo / 'index.js').write_text('export function shop() { return "shop" }\n')
    git(repo, env, 'add', '.')
    git(repo, env, '-c', 'user.name=t', '-c', 'user.email=t@example.test', 'commit', '-qm', 'fixture')
    rows = []
    with server(cli, env, repo.parent, startup_timeout=45) as origin:
        until(lambda: any(r['id'] == 'shop' for r in ask(origin, 'GET', '/api/tree')['repos']), 'shop')
        def call(method, data=None, status=200):
            return ask(origin, method, ENDPOINT, data, status,
                       content_type='application/json;charset=utf-8')

        empty = call('GET')
        assert empty['state'] == 'none' and empty['server'] is None and empty['run'] is None
        rows += [empty, call('POST', {'act':'open'}, 400), call('POST', {'act':'stop'}),
                 call('POST', {'act':'unknown'}, 400), call('POST', {'act':'make','note':3}, 400),
                 call('PUT', status=405)]
        run = call('POST', {'act':'make','developers':True,'note':'Describe the shop'}, 201)
        try:
            assert run['action'] == 'floorplan'
            rows.append(run['action'])
            assert call('GET')['run'] == run['id']
            rows.append(call('POST', {'act':'make'}, 409))
            def prompt_seen():
                log = base / 'driver.log'
                if not log.exists():
                    return False
                text = log.read_text()
                return 'first-run workflow' in text and 'developers' in text and 'Describe the shop' in text
            until(prompt_seen, 'first map prompt at stand-in Claude', timeout=30)
            rows.append('first-run developer prompt')
        finally:
            ask(origin, 'POST', '/api/runs/stop', {'id':run['id']})

        def script(name):
            subprocess.run([node, SCRIPTS / name, repo], cwd=repo, env=env,
                           check=True, capture_output=True, timeout=60)
        script('scan.mjs')
        folder = repo / 'floorplan'
        (folder / 'architecture.json').write_text(json.dumps({
            'project': {'name':'Shop','summary':'Handles orders.'},
            'nodes':[{'id':'shop','label':'Shop','kind':'service','summary':'Answers orders.','paths':['index.js']}]}))
        script('build.mjs')
        built = call('GET')
        assert built['state'] == 'map' and built['builtAt'] and built['run'] is None
        rows.append({**built, 'builtAt':'<build time>'})
        update = call('POST', {'act':'make','note':'Refresh the existing map'}, 201)
        try:
            def update_seen():
                text = (base / 'driver.log').read_text()
                return "update this repository's floorplan" in text and 'Refresh the existing map' in text
            until(update_seen, 'refresh workflow at stand-in Claude', timeout=30)
            rows.append('refresh prompt')
        finally:
            ask(origin, 'POST', '/api/runs/stop', {'id':update['id']})
        # A responding pid can belong to a different checkout. A mere open
        # port must not turn that listener into this checkout's map server.
        class OtherMap(BaseHTTPRequestHandler):
            def do_GET(self):
                assert self.headers['x-floorplan-token'] == 'fixture-token'
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps({'root':'/different-map','pid':os.getpid()}).encode())
            def log_message(self, *_):
                pass
        state_file = folder / '.cache/server.json'
        state_file.parent.mkdir(exist_ok=True)
        with ThreadingHTTPServer(('127.0.0.1', 0), OtherMap) as other:
            thread = Thread(target=other.serve_forever, daemon=True)
            thread.start()
            try:
                state_file.write_text(json.dumps({'pid':os.getpid(),'port':other.server_port,
                                                  'hash':'fixture','token':'fixture-token'}))
                assert call('GET')['server'] is None
                rows.append('different map ignored')
            finally:
                state_file.unlink(missing_ok=True)
                other.shutdown()
                thread.join()
        for name in ('serve.mjs', 'page-safety.mjs'):
            path = folder / name
            content = path.read_bytes()
            path.write_bytes(content + b'\n// fixture\n')
            rows.append(call('POST', {'act':'open'}, 400))
            path.write_bytes(content)
        try:
            opened = call('POST', {'act':'open'})
            assert 4378 <= opened['port'] <= 65535
            assert call('POST', {'act':'open'}) == opened
            assert call('GET')['server'] == opened
            with HTTP.open(Request(f"http://127.0.0.1:{opened['port']}/"), timeout=5) as page:
                assert b'window.FLOORPLAN_SERVER' in page.read()
            rows.append('opened, served and reused the same map')
        finally:
            stopped = call('POST', {'act':'stop'})
        assert stopped == {'stopped':True} and call('GET')['server'] is None
        rows += [stopped, call('POST', {'act':'stop'})]
    return rows


if __name__ == '__main__':
    subprocess.run(['cargo', 'build', '--locked', '--manifest-path', str(ROOT / 'rust/Cargo.toml'),
                    '-p', 'canopy-cli'], check=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base = Path(tmp).resolve()
        reference = exercise([shutil.which('bun'), str(ROOT / 'bin/canopy.ts')], base / 'bun')
        native = exercise([str(ROOT / 'rust/target/debug/canopy-rs')], base / 'rust')
        for i, (x, y) in enumerate(zip(reference, native, strict=True)):
            assert x == y, (i, x, y)
        print(f'{len(native)} Floorplan checks matched')
