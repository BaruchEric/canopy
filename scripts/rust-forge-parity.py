#!/usr/bin/env python3
"""Compare source administration and Forgejo scans against a local paged HTTP server."""
import json
import shutil
import subprocess
import tempfile
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from rust_parity_http import ROOT, ask, git, server


@contextmanager
def fixture_forge():
    state = dict(mode='ok', requests=[])
    class Forge(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            url = urlsplit(self.path)
            query = parse_qs(url.query)
            page = int(query['page'][0])
            state['requests'].append((url.path, query['limit'][0], page))
            status = 200
            if self.headers.get('Authorization') != 'token fixture-token' or state['mode'] == 'denied':
                status, body = 403, {}
            elif state['mode'] == 'offline':
                status, body = 503, {}
            elif state['mode'] == 'junk':
                body = {'items': []}
            else:
                body = [dict(name=f'app{i}', full_name=f'team/app{i}',
                             html_url=f'https://forge.invalid/team/app{i}',
                             ssh_url=f'git@forge.invalid:team/app{i}.git',
                             updated_at='2026-08-30T18:26:48-07:00',
                             private=True, default_branch='trunk') for i in (range(50) if page == 1 else [50])]
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    with ThreadingHTTPServer(('127.0.0.1', 0), Forge) as forge:
        thread = Thread(target=forge.serve_forever, daemon=True)
        thread.start()
        try:
            yield f'http://127.0.0.1:{forge.server_port}', state
        finally:
            forge.shutdown()
            thread.join()


def exercise(cli, base, api, fake):
    base = base.resolve()
    root, config, home, bins = [base / p for p in ('root', 'config', 'home', 'bin')]
    for folder in (root, config, home, bins):
        folder.mkdir(parents=True)
    fake.update(mode='ok', requests=[])
    (bins / 'gh').write_text('#!/bin/sh\nexit 1\n')
    (bins / 'gh').chmod(0o755)
    ssh = bins / 'ssh'
    ssh.write_text('''#!/bin/sh
while [ "$#" -gt 0 ] && [ "$1" != -- ]; do shift; done
case "$2" in
  mounted) exec /bin/sh -c "$3" ;;
  *) echo "fixture offline" >&2; exit 255 ;;
esac
''')
    ssh.chmod(0o755)
    (home / 'fixture.token').write_text('\ufeff fixture-token\n')
    (config / 'config.json').write_text('{"fetch": false}')
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH=f'{bins}:/usr/bin:/bin',
               GIT_ALLOW_PROTOCOL='file', GIT_TERMINAL_PROMPT='0', NODE_ENV='test',
               SHELL='/bin/sh', CANOPY_TMUX='0', CANOPY_TAILCHAN_URL='off',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_NO_DESKTOP='1', CANOPY_PREVIEW_PORTS='0')
    checkout = root / 'checkout'
    checkout.mkdir()
    git(checkout, env, 'init', '-q', '-b', 'main')
    git(checkout, env, 'remote', 'add', 'origin', 'git@forge.invalid:team/app1.git')
    result = []
    with server(cli, env, root) as origin:
        def request(method, path, body=None, status=200):
            return ask(origin, method, '/api/sources' + path, body, status=status,
                       content_type='application/json;charset=utf-8')
        for data in (None, [], {'kind':'else'}, {'kind':'ssh','host':'bad name'},
                     {'kind':'local'}, {'kind':'forgejo'}, {'kind':'forgejo','url':'ssh://wrong'}):
            result.append(request('POST', '', data, 500 if data is None else 400))
        for malformed in ('{', 'nope', ' ', '["ok",]', '😀'):
            diagnostic = request('POST', '', malformed.encode(), 500)
            assert diagnostic['error'].startswith('JSON Parse error: '), diagnostic
            result.append(diagnostic)
        for data in (b'{"kind":"local","ignored":1e999}', b'[1e999]', b'1e999'):
            result.append(request('POST', '', data, 400))
        result.append(request('POST', '', {'kind':'local', 'path':str(checkout)}, 409))
        data = dict(kind='forgejo', url=api + '/API/v1/', label='Fixture Forge')
        result.append(request('POST', '', data, 400))
        data['tokenFile'] = '~/absent'
        result.append(request('POST', '', data, 400))
        data['tokenFile'] = '~/fixture.token'
        fake['mode'] = 'junk'
        result.append(request('POST', '', data, 502))
        fake['mode'] = 'ok'
        fake['requests'].clear()
        board = request('POST', '', data, 201)
        fid = 'fixture-forge'
        assert [s['id'] for s in board['sources']] == ['launch', 'trees', fid]
        assert fake['requests'] == [('/api/v1/user/repos','50',i) for i in (1,2,1,2)]
        stored = json.loads((config/'config.json').read_text())['sources'][0]
        assert stored['url'] == api and stored['tokenFile'] == '~/fixture.token'
        forge_cards = [r for r in board['repos'] if r['source'] == fid]
        assert len(forge_cards) == 51
        linked = next(r for r in forge_cards if r['name'] == 'app1')
        assert linked['status'] is None and linked['forge']['clonedAs'] == 'checkout'
        assert linked['forge']['updated'] == 1788139608000
        assert next(r['link'] for r in board['repos'] if r['id'] == 'checkout') == linked['path']
        result.append(forge_cards)
        result.append(request('POST', '', data, 409))
        # Operations on an unrelated source preserve the forge's scan and never dial it.
        fake['requests'].clear()
        local = base / 'extra'
        local.mkdir()
        (local/'demo').mkdir()
        git(local/'demo', env, 'init', '-q', '-b', 'main')
        more = request('POST','', {'kind':'local','path':str(local),'label':'Extra Local'},201)
        assert next(s for s in board['sources'] if s['id']==fid) == next(s for s in more['sources'] if s['id']==fid)
        result.append([r['id'] for r in more['repos'] if r['source']=='extra-local'])
        assert result[-1] == ['extra-local:demo']
        assert request('POST','',{'kind':'local','path':str(local/'demo')},409) == {'error':'already covered by Extra Local'}
        ssh = request('POST','',{'kind':'ssh','host':'mounted','path':str(local),'label':'Remote'},201)
        result.append([(r['id'],r['host']) for r in ssh['repos'] if r['source']=='remote'])
        assert result[-1] == [('remote:demo','mounted')]
        result.append(request('POST','',{'kind':'ssh','host':'unreachable'},502))
        request('POST','/rescan?id=extra-local')
        request('DELETE','?id=remote')
        request('DELETE','?id=extra-local')
        assert fake['requests'] == []
        source = next(s for s in board['sources'] if s['id'] == fid)
        for mode in ('denied','offline','junk'):
            fake['mode'] = mode
            updated = request('POST', '/rescan?id='+fid)
            failed = next(s for s in updated['sources'] if s['id'] == fid)
            assert (failed['repos'],failed['scannedAt']) == (51,source['scannedAt'])
            assert [r for r in updated['repos'] if r['source']==fid] == forge_cards
            result.append(failed['error'])
        fake['mode'] = 'ok'
        git(checkout, env, 'remote', 'remove', 'origin')
        refreshed = ask(origin,'POST','/api/rescan')
        result.append(next(r['forge'] for r in refreshed['repos'] if r['id'] == linked['id']))
        assert 'clonedAs' not in result[-1]
        for id_, status in [('missing',404),('launch',400),('trees',400)]:
            result.append(request('DELETE','?id='+id_,status=status))
        result.append(request('POST','/rescan?id=missing', status=404))
        removed = request('DELETE','?id='+fid)
        result.append([s['id'] for s in removed['sources']])
        assert result[-1] == ['launch','trees']
        assert [r['id'] for r in removed['repos']] == ['checkout']
    return result


if __name__ == '__main__':
    subprocess.run(['cargo','build','--locked','--manifest-path',str(ROOT/'rust/Cargo.toml'),'-p','canopy-cli'],check=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp, fixture_forge() as (api, fake):
        base = Path(tmp).resolve()
        bun = exercise([shutil.which('bun'),str(ROOT/'bin/canopy.ts')],base/'bun',api,fake)
        rust = exercise([str(ROOT/'rust/target/debug/canopy-rs')],base/'rust',api,fake)
        for left, right in zip(bun, rust, strict=True):
            assert left == right, (left, right)
        print(f'{len(rust)} source and forge comparisons matched')
