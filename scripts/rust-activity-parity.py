#!/usr/bin/env python3
"""Compare background Git fetches and remote tips with two disposable local remotes."""
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from rust_parity_http import ROOT, ask, git, server, until


def exercise(cli, base):
    root, config, home, bins, peer = [base / p for p in ('root', 'config', 'home', 'bin', 'peer')]
    for folder in (root, config, home, bins, peer):
        folder.mkdir(parents=True)
    (bins / 'gh').write_text('#!/bin/sh\nexit 1\n')
    (bins / 'gh').chmod(0o755)
    env = dict(PATH=f'{bins}:/usr/bin:/bin', HOME=str(home), CANOPY_CONFIG_DIR=str(config),
               GIT_ALLOW_PROTOCOL='file', GIT_TERMINAL_PROMPT='0', NODE_ENV='test',
               GIT_AUTHOR_NAME='Fixture', GIT_AUTHOR_EMAIL='fixture@example.test',
               GIT_COMMITTER_NAME='Fixture', GIT_COMMITTER_EMAIL='fixture@example.test',
               SHELL='/bin/sh', CANOPY_TMUX='0', CANOPY_TAILCHAN_URL='off',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_NO_DESKTOP='1', CANOPY_PREVIEW_PORTS='0')
    env['CANOPY_PEERS_JSON'] = json.dumps({'self':'here', 'peerSync':'off',
                                          'peers':[{'name':'mirror', 'root':str(peer), 'alias':None}]})
    origin = base / 'origin'
    origin.mkdir()
    git(origin, env, 'init', '-b', 'main')
    git(origin, env, 'commit', '--allow-empty', '-m', 'base')
    git(root, env, 'clone', str(origin), 'app')
    git(peer, env, 'clone', str(origin), 'app')
    mirrored = peer / 'app'
    repo = root / 'app'
    git(mirrored, env, 'commit', '--allow-empty', '-m', 'excluded mirror tip')
    git(repo, env, 'remote', 'add', 'mirror', str(mirrored))
    git(repo, env, 'fetch', 'mirror')
    mirror_ref = git(repo, env, 'rev-parse', 'mirror/main')
    git(mirrored, env, 'commit', '--allow-empty', '-m', 'must remain unfetched')
    git(origin, env, 'commit', '--allow-empty', '-m', 'updated origin')
    with server(cli, env, root) as url:
        def tip():
            cards = ask(url, 'GET', '/api/tree')['repos']
            return next(r['status'].get('tip') for r in cards if r['id'] == 'app')
        until(lambda: tip() and tip()['subject'] == 'updated origin', 'the owned origin tip', timeout=45)
        assert tip()['ref'] == 'origin/main'
        assert git(repo, env, 'rev-parse', 'origin/main') == git(origin, env, 'rev-parse', 'HEAD')
        assert git(repo, env, 'rev-parse', 'mirror/main') == mirror_ref
        ask(url, 'POST', '/api/rescan')
        assert tip()['ref'] == 'origin/main' and tip()['subject'] == 'updated origin'
        assert git(repo, env, 'log', '-1', '--format=%s') == 'base'
        return tip()['ref'], tip()['subject']


if __name__ == '__main__':
    subprocess.run(['cargo', 'build', '--locked', '--manifest-path', str(ROOT / 'rust/Cargo.toml'),
                    '-p', 'canopy-cli'], check=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base = Path(tmp).resolve()
        bun = exercise([shutil.which('bun'), str(ROOT / 'bin/canopy.ts')], base / 'bun')
        rust = exercise([str(ROOT / 'rust/target/debug/canopy-rs')], base / 'rust')
        assert bun == rust
        print('Background fetch, peer exclusion and rescan tips matched')
