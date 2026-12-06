#!/usr/bin/env python3
"""Check malformed requests and repository settings against the Bun server."""
import shutil
import subprocess
import tempfile
from pathlib import Path

from rust_parity_http import ROOT, ask, git, server


def exercise(cli, base):
    root, config, home, bins = [base / n for n in ('tree', 'config', 'home', 'bin')]
    repo = root / 'app'
    settings = repo / '.canopy'
    for folder in (settings, config / 'worktrees', home, bins):
        folder.mkdir(parents=True)
    for command in ('codex', 'claude', 'agy', 'gh'):
        stub = bins / command
        stub.write_text('#!/bin/sh\nexit 1\n')
        stub.chmod(0o755)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH=f'{bins}:/usr/bin:/bin',
               NODE_ENV='test', CANOPY_TAILCHAN_URL='off', CANOPY_TMUX='0', SHELL='/bin/sh',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_NO_DESKTOP='1', CANOPY_PREVIEW_PORTS='0',
               GIT_ALLOW_PROTOCOL='file', GIT_TERMINAL_PROMPT='0')
    (config / 'config.json').write_text('{"fetch":false}')
    (config / 'triggers.json').write_text('[1,]')
    (settings / 'workflows.json').write_text('{"modes":')
    (settings / 'gates.json').write_text('{')
    git(repo, env, 'init', '-q', '-b', 'main')
    git(repo, env, 'add', '.canopy')
    git(repo, env, '-c', 'user.name=fixture', '-c', 'user.email=test@invalid', 'commit', '-qm', 'settings')
    with server(cli, env, root) as origin:
        rows = [ask(origin, 'POST', '/api/fleet', body, status=500)
                for body in (None, b'{', b'[1,]', '😀'.encode())]
        assert rows[0]['error'] == 'Unexpected end of JSON input'
        rows.append(ask(origin, 'GET', '/api/worktrees', status=500))
        assert rows[-1]['error'] == ".canopy/gates.json is not JSON: JSON Parse error: Expected '}'"
        problems = ask(origin, 'GET', '/api/triggers')['problems']
        assert problems == ['triggers.json is not JSON: JSON Parse error: Unexpected comma at the end of array expression']
        rows.append(problems)
        entries = ask(origin, 'GET', '/api/repos/workflows?id=app')
        errors = {e['graph']['error'] for e in entries if e.get('ok')}
        assert len(errors) == 1 and next(iter(errors)).startswith('.canopy/workflows.json is not JSON:')
        rows.append(sorted(errors))
        return rows


if __name__ == '__main__':
    subprocess.run(['cargo','build','--locked','--manifest-path',str(ROOT/'rust/Cargo.toml'),'-p','canopy-cli'],check=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base = Path(tmp).resolve()
        bun = exercise([shutil.which('bun'), str(ROOT/'bin/canopy.ts')], base/'bun')
        rust = exercise([str(ROOT/'rust/target/debug/canopy-rs')], base/'rust')
        assert bun == rust, (bun, rust)
        print(f'{len(rust)} malformed request and settings checks matched')
