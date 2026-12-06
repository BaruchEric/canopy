#!/usr/bin/env python3
"""Compare task definitions, saved status and the top bar on a local fixture."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from http.client import HTTPConnection
from urllib.parse import urlsplit

from rust_parity_http import ROOT, ask, events, git, server, until


def edit_definitions(origin, repo, config):
    file = repo / '.canopy/tasks.json'
    rows = []
    def post(status, body):
        response = ask(origin, 'POST', '/api/repos/tasks/def?id=app', body, status=status,
                       content_type='application/json')
        rows.append(response)
        return response

    post(400, {})
    post(400, dict(name='dev', target='other'))
    post(400, dict(name='dev', target='repo', **{'def': []}))
    post(400, dict(name='dev', target='repo', **{'def': {'cwd':'../outside'}}))
    edit = dict(name='serve', target='repo')
    # The malformed file from the read fixture must survive a refused edit.
    post(409, {**edit, 'def': {'cmd':'true'}})
    assert file.read_text() == 'bad json'
    file.write_text(json.dumps([{'name':'serve','cmd':'true','env':{'EXAMPLE':'fixture'}}]))
    file.chmod(0o640)
    with events(origin) as frames:
        added = post(200, {**edit, 'def': {'cmd':'echo edited','cwd':'.'}})
        frame = until(lambda: next((f for f in frames if f.get('type') == 'tasks'
                      and any(t.get('cmd') == 'echo edited' for t in f.get('tasks', []))), None),
                      'edited task event')
        assert frame == {'type':'tasks','repoId':'app','tasks':added['tasks'],'trees':[]}
        rows.append(frame)
    rows.append(file.read_text())
    assert json.loads(rows[-1]) == [{'name':'serve','cmd':'echo edited','env':{'EXAMPLE':'fixture'}}]
    assert file.stat().st_mode & 0o777 == 0o640
    override = {**edit, 'target':'canopy'}
    changed = post(200, {**override, 'def':{'cmd':'echo local'}})
    assert next(t for t in changed['tasks'] if t['name'] == 'serve')['source'] == 'canopy'
    def saved_override():
        cfg = json.loads((config / 'config.json').read_text())
        return cfg.get('tasks', {}).get(str(repo), [])
    assert saved_override() == [{'name':'serve','cmd':'echo local'}]
    rows.append(saved_override())
    reset = post(200, {**override, 'def':{'cmd':'echo edited'}})
    assert next(t for t in reset['tasks'] if t['name'] == 'serve')['source'] == 'repo'
    assert saved_override() == []
    rows.append(saved_override())
    post(200, {**override, 'def':None})
    removed = post(200, {**edit, 'def':None})
    assert all(t['name'] != 'serve' for t in removed['tasks'])
    outside = repo.parent.parent / 'outside-tasks'
    outside.write_text('[]')
    file.unlink()
    file.symlink_to(outside)
    post(409, {**edit, 'def':{'cmd':'true'}})
    assert outside.read_text() == '[]'
    file.unlink()
    file.parent.rmdir()
    dir_outside = repo.parent.parent / 'outside-canopy'
    dir_outside.mkdir(exist_ok=True)
    file.parent.symlink_to(dir_outside)
    post(409, {**edit, 'def':{'cmd':'true'}})
    assert not (dir_outside / 'tasks.json').exists()
    file.parent.unlink()
    file.parent.mkdir()
    return rows


def exercise(cli, base, root, tmux=True):
    repo = root / 'app'
    config = base / 'config'
    home = base / 'home'
    bins = base / 'bin'
    for path in (config / 'tasks', home, bins):
        path.mkdir(parents=True)
    standin = bins / 'tmux'
    standin.write_text('#!/bin/sh\necho "no server running" >&2\nexit 1\n')
    standin.chmod(0o755)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH=f'{bins}:/usr/bin:/bin',
               NODE_ENV='test', SHELL='/bin/sh', CANOPY_AGENT_SCAN='0', CANOPY_TAILCHAN_URL='off',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_NO_DESKTOP='1', CANOPY_PREVIEW_PORTS='0')
    if not tmux:
        env['CANOPY_TMUX'] = '0'
    term = hashlib.sha256((str(repo) + '\0dev').encode()).hexdigest()[:32]
    (config / 'tasks/state.json').write_text(json.dumps({
        term: dict(repoId='app', path=str(repo), name='dev', want='stopped', startedAt=100,
                   exitedAt=101, exitCode=0)
    }))
    definitions = repo / '.canopy/tasks.json'
    definitions.write_text(json.dumps([dict(name='dev', cmd='true'), dict(name='compile', cmd='true'),
                                      dict(name='compile', cmd='false')]))
    with server(cli, env, root) as origin:
        until(lambda: any(r['id'] == 'app' for r in ask(origin, 'GET', '/api/tree')['repos']), 'app repo')
        def get(path, status=200):
            return ask(origin, 'GET', path, status=status, content_type='application/json')
        def head(path, status):
            connection = HTTPConnection('127.0.0.1', urlsplit(origin).port, timeout=8)
            try:
                connection.request('HEAD', path)
                response = connection.getresponse()
                assert response.status == status and response.read() == b''
                assert response.headers['Content-Type'] == 'application/json'
                return response.status
            finally:
                connection.close()
        detail = '/api/repos/tasks?id=app'
        if not tmux:
            return [get('/api/tasks', 503), get(detail, 503), get('/api/repos/tasks?id=absent', 503),
                    head(detail, 503)]
        first = get(detail)
        by_name = {task['name']: task for task in first['tasks']}
        assert by_name['dev']['status'] == 'stopped' and by_name['dev']['exitedAt'] == 101
        assert by_name['compile']['source'] == 'repo' and first['errors'] == ['compile: named twice']
        overview = get('/api/tasks')
        assert overview == [by_name['dev']]
        unknown = get('/api/repos/tasks?id=absent', 404)
        missing = get('/api/repos/tasks', 404)
        definitions.write_text('bad json')
        changed = get(detail)
        assert changed['errors'] == ['.canopy/tasks.json is not JSON']
        assert all(task['name'] != 'compile' for task in changed['tasks'])
        owned = []
        for method, route in [('GET','terms/agent'),('GET','terms/transcript'),('DELETE','terms')]:
            reply = ask(origin, method, f'/api/{route}?term={term}', status=400)
            assert 'that is a task' in reply['error']
            owned.append(reply)
        return [first, overview, unknown, missing, changed, head(detail, 404), head('/api/tasks', 404),
                *owned, *edit_definitions(origin, repo, config)]


def compare(bun, rust):
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base = Path(tmp).resolve()
        root = base / 'tree'
        repo = root / 'app'
        (repo / '.canopy').mkdir(parents=True)
        git(repo, dict(HOME=str(base), PATH='/usr/bin:/bin'), 'init', '-q', '-b', 'main')
        (repo / 'package.json').write_text(json.dumps({'scripts': {'dev':'true','test':'true'}}))
        count = 0
        for tmux in (True, False):
            left = exercise(bun, base / f'bun-{tmux}', root, tmux)
            right = exercise(rust, base / f'rust-{tmux}', root, tmux)
            for i, (expected, got) in enumerate(zip(left, right, strict=True)):
                assert expected == got, (tmux, i, expected, got)
            count += len(left)
        print(f'{count} task responses, events and file snapshots matched')


if __name__ == '__main__':
    subprocess.run(['cargo', 'build', '--locked', '--manifest-path', str(ROOT / 'rust/Cargo.toml'),
                    '-p', 'canopy-cli'], check=True)
    compare([shutil.which('bun'), str(ROOT / 'bin/canopy.ts')], [str(ROOT / 'rust/target/debug/canopy-rs')])
