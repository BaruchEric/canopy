#!/usr/bin/env python3
"""Compare the task log endpoint with a scratch checkout, tmux stand-in and rotated log."""
import hashlib
import shutil
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import urlencode

from rust_parity_http import ROOT, ask, git, server, until


def exercise(cli, base):
    root, home, config, bin_dir = [base / n for n in ('tree', 'home', 'config', 'bin')]
    repo, logs = root / 'app', config / 'tasks/logs'
    for directory in (home, repo, logs, bin_dir):
        directory.mkdir(parents=True)
    tmux = bin_dir / 'tmux'
    tmux.write_text('#!/bin/sh\necho "no server running" >&2\nexit 1\n')
    tmux.chmod(0o755)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH=f'{bin_dir}:/usr/bin:/bin',
               NODE_ENV='test', SHELL='/bin/sh', CANOPY_AGENT_SCAN='0', CANOPY_TAILCHAN_URL='off',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_NO_DESKTOP='1', CANOPY_PREVIEW_PORTS='0')
    git(repo, env, 'init', '-q', '-b', 'main')
    key = hashlib.sha256((str(repo) + '\0build').encode()).hexdigest()[:32]
    (logs / f'{key}.log.1').write_text('initial\n--- started 101 · command ---\nfirst match\n')
    (logs / f'{key}.log').write_bytes(b'20%\r100%\n\x1b[32mFINAL Match\x1b[0m\n')
    with server(cli, env, root) as origin:
        until(lambda: any(r['id'] == 'app' for r in ask(origin, 'GET', '/api/tree')['repos']), 'app checkout')
        def read(status=200, **params):
            return ask(origin, 'GET', '/api/repos/tasks/log?' + urlencode({'id':'app','name':'build',**params}),
                       status=status, content_type='application/json')
        rows = [read(), read(q='\ufeffMATCH\ufeff'), read(before='4.5', limit='1.5'),
                read(limit='0.5'), read(before='1'), read(name='another'),
                read(400, name='bad name'), read(404, worktree='unlisted'), read(404, id='absent')]
        assert [l['text'] for l in rows[0]['lines']] == ['initial', '--- started 101 · command ---',
                'first match', '100%', 'FINAL Match']
        assert [l['n'] for l in rows[1]['lines']] == [3, 5]
        assert rows[2] == {'lines':[{'n':4,'text':'100%','at':101}], 'more':True}
        assert rows[3] == {**rows[0], 'more':True}
        return rows


if __name__ == '__main__':
    subprocess.run(['cargo','build','--locked','--manifest-path',str(ROOT / 'rust/Cargo.toml'),'-p','canopy-cli'], check=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base = Path(tmp).resolve()
        bun = exercise([shutil.which('bun'),str(ROOT/'bin/canopy.ts')],base/'bun')
        rust = exercise([str(ROOT/'rust/target/debug/canopy-rs')],base/'rust')
        for i, (left,right) in enumerate(zip(bun,rust,strict=True)):
            assert left == right, (i,left,right)
        print(f'{len(rust)} task log responses matched')
