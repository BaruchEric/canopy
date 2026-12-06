#!/usr/bin/env python3
"""Compare the directory picker locally and through a scratch SSH stand-in."""
import shutil
import subprocess
import tempfile
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request

from rust_parity_http import HTTP, ROOT, ask, server


def seed(base):
    home = base / 'home'
    picker = home / 'picker'
    for name in ('Alpha', '.hidden', 'βeta', 'two words'):
        (picker / name).mkdir(parents=True)
    (picker / 'Alpha/.git').mkdir()
    (picker / 'two words/.git').write_text('gitdir: fixture\n')
    (picker / 'alias').symlink_to('Alpha')
    (picker / 'broken link').symlink_to('missing')
    (picker / 'file').touch()
    (base / 'bin').mkdir()
    for binary in ('codex', 'claude', 'agy', 'gh'):
        stub = base / 'bin' / binary
        stub.write_text('#!/bin/sh\nexit 1\n')
        stub.chmod(0o755)
    ssh = base / 'bin/ssh'
    ssh.write_text('''#!/bin/sh
while [ "$#" -gt 0 ] && [ "$1" != -- ]; do shift; done
case "$2" in
  local-fixture) exec /bin/sh -c "$3" ;;
  protocol-fixture) printf '%s\\n' /home/me/dev rxray 'd😀name' 'd é' 'd 🍏' 'd ' ;;
  unavailable-fixture) echo 'fixture offline' >&2; exit 255 ;;
  *) exit 1 ;;
esac
''')
    ssh.chmod(0o755)
    (base / 'tree').mkdir()


def exercise(cli, base, side):
    config = base / side
    config.mkdir()
    env = dict(HOME=str(base / 'home'), CANOPY_CONFIG_DIR=str(config),
               PATH=f"{base / 'bin'}:/usr/bin:/bin", SHELL='/bin/sh', NODE_ENV='test',
               CANOPY_TAILCHAN_URL='off', CANOPY_TMUX='0', CANOPY_LOOPBACK_AUTH='1',
               CANOPY_NO_DESKTOP='1', CANOPY_PREVIEW_PORTS='0')
    with server(cli, env, base / 'tree') as origin:
        def listing(status=200, **params):
            return ask(origin, 'GET', '/api/browse?' + urlencode(params), status=status,
                       content_type='application/json;charset=utf-8')
        path = '~/picker'
        rows = [listing(path=path), listing(path=path, hidden='1'),
                listing(path=path, hidden='yes', host=''), listing(path=path + '/two words'),
                listing(400, path=path + '/file'), listing(400, path=path + '/missing'),
                listing(path=path, host='local-fixture'), listing(path=path, hidden='1', host='local-fixture'),
                listing(502, path=path, host='unavailable-fixture'), listing(400, path=path, host='invalid alias')]
        assert rows[0] == rows[2]
        assert {d['name'] for d in rows[0]['dirs'] if d['repo']} == {'Alpha', 'alias', 'two words'}
        assert rows[0]['dirs'] == rows[6]['dirs'] and rows[1]['dirs'] == rows[7]['dirs']
        assert rows[8] == {'error': 'ssh unavailable-fixture: fixture offline'}
        protocol = listing(path=path, host='protocol-fixture')
        assert [(d['name'], d['repo']) for d in protocol['dirs']] == [
            ('🍏', False), ('é', False), ('ray', True), ('\ude00name', False), ('\ue000', False)]
        rows.append(protocol)
        for method in ('HEAD', 'POST'):
            try:
                response = HTTP.open(Request(origin + '/api/browse', method=method), timeout=8)
            except HTTPError as error:
                response = error
            with response:
                rows.append((response.status, response.headers['content-type'], response.read()))
        return rows


if __name__ == '__main__':
    subprocess.run(['cargo', 'build', '--locked', '--manifest-path', str(ROOT / 'rust/Cargo.toml'),
                    '-p', 'canopy-cli'], check=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base = Path(tmp).resolve()
        seed(base)
        bun = exercise([shutil.which('bun'), str(ROOT / 'bin/canopy.ts')], base, 'bun')
        rust = exercise([str(ROOT / 'rust/target/debug/canopy-rs')], base, 'rust')
        for i, (left, right) in enumerate(zip(bun, rust, strict=True)):
            assert left == right, (i, left, right)
        print(f'{len(rust)} directory picker responses matched')
