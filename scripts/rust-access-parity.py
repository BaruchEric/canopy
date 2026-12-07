#!/usr/bin/env python3
"""Compare Git push-access responses with scratch remotes and a local gh stand-in,
then repository health checks that fail, against loopback servers that misbehave."""
import json
import re
import shutil
import socket
import struct
import subprocess
import tempfile
import threading
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request

from rust_parity_http import HTTP, ROOT, ask, git, server, until


def exercise(cli, base):
    root, config, home, bin_dir = [base / n for n in ('tree','config','home','bin')]
    for directory in (root, config, home, bin_dir):
        directory.mkdir(parents=True)
    gh = bin_dir / 'gh'
    gh.write_text('''#!/bin/sh
case "$*" in
  'api user --jq .login') echo Fixture ;;
  'api repos/team/tool --jq .permissions.push') echo true ;;
  'api repos/other/tool --jq .permissions.push') echo false ;;
  'api graphql --paginate --slurp -f query='*'repositories(first: 100'*)
    cat "$CANOPY_FIXTURE_PULLS" ;;
  *) exit 1 ;;
esac
''')
    gh.chmod(0o755)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH=f'{bin_dir}:/usr/bin:/bin',
               GIT_ALLOW_PROTOCOL='file', GIT_TERMINAL_PROMPT='0', NODE_ENV='test', SHELL='/bin/sh',
               CANOPY_TMUX='0', CANOPY_TAILCHAN_URL='off', CANOPY_NO_DESKTOP='1',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_PREVIEW_PORTS='0', CANOPY_AGENT_SCAN='0')
    pages = base / 'pulls.json'
    pages.write_text(json.dumps([{'data':{'viewer':{'repositories':{'nodes':[
        {'nameWithOwner':'Team/Tool','url':'https://github.com/Team/Tool','pullRequests':{'totalCount':2}},
        {'nameWithOwner':'Fixture/Tool','url':'https://github.com/Fixture/Tool','isArchived':True,
         'pullRequests':{'totalCount':0}}
    ]}}}}]))
    env['CANOPY_FIXTURE_PULLS'] = str(pages)
    (config / 'config.json').write_text(json.dumps({'fetch':False}))
    cases = {'mine':(['fixture'],'ok'), 'team':(['team'],'ok'), 'denied':(['other'],'denied'),
             'unresolved':(['missing'],'unknown'), 'mixed':(['other','team'],'ok'), 'empty':([],'unknown')}
    for name, (owners, _) in cases.items():
        repo=root / name
        repo.mkdir()
        git(repo, env, 'init', '-q', '-b', 'main')
        if name in ('mine','denied'):
            (repo / '.canopy').mkdir()
            (repo / '.canopy/health.json').write_text(json.dumps({'checks':[
                {'name':'fixture','kind':'command','run':'true'}
            ]}))
        for index, owner in enumerate(owners):
            git(repo, env, 'remote','add',f'r{index}',f'https://github.com/{owner}/tool')
    result=[]
    with server(cli, env, root) as origin:
        until(lambda: set(cases) <= {r['id'] for r in ask(origin,'GET','/api/tree')['repos']}, 'fixture repos')
        for name, (_, expected) in cases.items():
            value=ask(origin,'GET','/api/repos/access?id='+name,content_type='application/json;charset=utf-8')
            assert value == {'access':expected}, (name,value)
            result.append(value)
        result.append(ask(origin,'GET','/api/repos/access?id=absent',status=404))
        def health(method, name, data=None, status=200, suffix=''):
            value = ask(origin, method, '/api/repos/health?id='+name+suffix, data, status=status,
                        content_type='application/json')
            result.append(value)
            return value
        for name in ('mine','denied'):
            # A valid config edit triggers a health sync on both servers.
            added = health('POST', name, {'name':'dev','kind':'task','task':'dev'})
            checks = {c['name']:c for c in added['checks']}
            assert checks['dev']['source'] == 'canopy'
            assert checks['fixture'].get('blocked') == (None if name == 'mine' else 'not run: not your repo')
            assert health('GET', name) == added
            edited = health('POST', name, {'name':'dev','kind':'task','task':'build'})
            assert edited['checks'][-1]['task'] == 'build'
            cfg = json.loads((config / 'config.json').read_text())
            assert cfg['health'][str(root/name)] == [{'name':'dev','kind':'task','task':'build'}]
            after = health('DELETE', name, suffix='&name=dev')
            assert len(after['checks']) == 1
            assert str(root/name) not in json.loads((config / 'config.json').read_text())['health']
        health('POST','mine',{'name':'bad','kind':'port'},400)
        health('GET','absent',status=404)
        for invalid in ('{"checks": [1,]}', '"bad\\x"', '{"checks":'):
            (root/'mine/.canopy/health.json').write_text(invalid)
            changed = health('POST','mine',{'name':'dev','kind':'task','task':'dev'})
            assert len(changed['errors']) == 1 and 'is not JSON:' in changed['errors'][0], changed
            assert [c['name'] for c in changed['checks']] == ['dev']
        health('DELETE','mine',suffix='&name=dev')
        def pull_cards():
            cards = ask(origin, 'GET', '/api/tree')['repos']
            return {r['id']:(r.get('pulls'), r.get('archived')) for r in cards}
        until(lambda: pull_cards()['mine'][1] == 'github', 'first GitHub count refresh', timeout=45)
        cards = pull_cards()
        assert cards['mine'] == ({'open':0,'url':'https://github.com/Fixture/Tool/pulls','archived':True}, 'github')
        assert cards['team'] == cards['mixed'] == ({'open':2,'url':'https://github.com/Team/Tool/pulls'}, None)
        assert cards['denied'] == cards['empty'] == (None, None)
        result.append(cards)
        ask(origin, 'POST', '/api/rescan')
        assert pull_cards() == cards
        result.append(pull_cards())
    return result


def listener(serve):
    """A socket on a free loopback port whose connections `serve` handles."""
    sock = socket.socket()
    sock.bind(('127.0.0.1', 0))
    sock.listen(16)
    def run():
        while True:
            try:
                conn, _ = sock.accept()
            except OSError:
                return
            threading.Thread(target=serve, args=(conn,), daemon=True).start()
    threading.Thread(target=run, daemon=True).start()
    return sock.getsockname()[1]


def held(conn):
    time.sleep(30)
    conn.close()


def reset(conn):
    # read the request, then close with no linger: the peer gets an RST. An RST
    # before the request is read is no case here: Bun's fetch says "Unable to
    # connect" or "closed unexpectedly" by which its event loop saw first.
    try:
        conn.recv(4096)
    except OSError:
        pass
    conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack('ii', 1, 0))
    conn.close()


def fin(conn):
    try:
        conn.recv(4096)
        conn.shutdown(socket.SHUT_WR)
        time.sleep(0.2)
    except OSError:
        pass
    conn.close()


def garbage(conn):
    try:
        conn.recv(4096)
        conn.sendall(b'garbage nonsense\r\n\r\n')
    except OSError:
        pass
    conn.close()


def plain(conn):
    try:
        head = conn.recv(4096)
        status = b'500 Internal Server Error' if head.startswith(b'GET /500') else b'200 OK'
        conn.sendall(b'HTTP/1.1 ' + status + b'\r\ncontent-length: 1\r\nconnection: close\r\n\r\nx')
    except OSError:
        pass
    conn.close()


def free_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def raw(origin, method, path, data=None):
    """The status, the content type and the body's text, for numbers json.loads would hide."""
    request = Request(origin + path, method=method, data=None if data is None else data.encode(),
                      headers={'Content-Type': 'application/json'})
    try:
        response = HTTP.open(request, timeout=8)
    except HTTPError as err:
        response = err
    with response:
        return response.status, response.headers.get('Content-Type'), response.read().decode()


TIMES = ('at', 'since', 'lastOk')


def steady(check):
    """A health check without its clock: when it changed and how long it took."""
    out = {k: v for k, v in check.items() if k not in TIMES and k != 'history'}
    out['history'] = [(h['state'], h.get('why')) for h in check.get('history', [])]
    if isinstance(out.get('detail'), str):
        out['detail'] = re.sub(r'\d+ms', '<n>ms', out['detail'])
    return out


def probe_failures(cli, base, ports):
    """Repository checks that fail every way a probe or a heal can: a refusal,
    a timeout, a name that does not resolve, a reset, a close, an answer that is
    not HTTP, TLS to a plain port, a URL fetch cannot parse, a missing command
    and a missing docker, fixes that fail, and an ssh locator whose host does
    not answer. Then the numbers JavaScript writes its own way."""
    root, config, home, bin_dir = [base / n for n in ('tree', 'config', 'home', 'bin')]
    for directory in (root, config, home, bin_dir):
        directory.mkdir(parents=True)
    (bin_dir / 'gh').write_text("#!/bin/sh\n[ \"$*\" = 'api user --jq .login' ] && echo Fixture || exit 1\n")
    # host flaky answers the scan's commands and refuses the health file's read;
    # any other host refuses everything, as ssh does with no server there
    (bin_dir / 'ssh').write_text('''#!/bin/sh
while [ "$#" -gt 0 ] && [ "$1" != -- ]; do shift; done
case "$2:$3" in
  flaky:*health.json*) echo "ssh: connect to host flaky port 22: Connection refused" >&2; exit 255 ;;
  flaky:*) exec /bin/sh -c "$3" ;;
  *) echo "ssh: connect to host $2 port 22: Connection refused" >&2; exit 255 ;;
esac
''')
    for tool in ('gh', 'ssh'):
        (bin_dir / tool).chmod(0o755)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH=f'{bin_dir}:/usr/bin:/bin',
               GIT_ALLOW_PROTOCOL='file', GIT_TERMINAL_PROMPT='0', NODE_ENV='test', SHELL='/bin/sh',
               CANOPY_TMUX='0', CANOPY_TAILCHAN_URL='off', CANOPY_NO_DESKTOP='1',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_PREVIEW_PORTS='0', CANOPY_AGENT_SCAN='0')
    dead = ports['dead']
    far = base / 'far'
    (far / 'demo').mkdir(parents=True)
    git(far / 'demo', env, 'init', '-q', '-b', 'main')
    (config / 'config.json').write_text(json.dumps({'fetch': False, 'sources': [
        {'id': 'remote', 'kind': 'ssh', 'host': 'flaky', 'path': str(far), 'label': 'Remote'}],
        'health': {f'ssh://flaky{far}/demo': [
            {'name': 'loop', 'kind': 'http', 'url': f'http://127.0.0.1:{dead}/'},
            {'name': 'farport', 'kind': 'port', 'host': 'nohost.invalid', 'port': 22},
            {'name': 'farcmd', 'kind': 'command', 'run': 'true'}]}}))
    repo = root / 'probes'
    repo.mkdir()
    git(repo, env, 'init', '-q', '-b', 'main')
    git(repo, env, 'remote', 'add', 'origin', 'https://github.com/fixture/tool')
    url = lambda name, path='/': f'http://127.0.0.1:{ports[name]}{path}'
    checks = [
        {'name': 'refused', 'kind': 'http', 'url': f'http://127.0.0.1:{dead}/'},
        {'name': 'refusedport', 'kind': 'port', 'port': dead},
        {'name': 'localdead', 'kind': 'http', 'url': f'http://localhost:{dead}/'},
        {'name': 'localport', 'kind': 'port', 'host': 'localhost', 'port': dead},
        {'name': 'v6port', 'kind': 'port', 'host': '::1', 'port': dead},
        {'name': 'bracket', 'kind': 'port', 'host': '[::1]', 'port': dead},
        {'name': 'slow', 'kind': 'http', 'url': url('held')},
        {'name': 'nohost', 'kind': 'http', 'url': 'http://nohost.invalid/'},
        {'name': 'nohostport', 'kind': 'port', 'host': 'nohost.invalid', 'port': 80},
        {'name': 'reset', 'kind': 'http', 'url': url('reset')},
        {'name': 'fin', 'kind': 'http', 'url': url('fin')},
        {'name': 'garbage', 'kind': 'http', 'url': url('garbage')},
        {'name': 'junkpath', 'kind': 'http', 'url': url('garbage', '/a/../b?x=1#frag')},
        {'name': 'tlsplain', 'kind': 'http', 'url': f'https://127.0.0.1:{ports["plain"]}/'},
        {'name': 'answered', 'kind': 'http', 'url': url('plain', '/500')},
        {'name': 'badport', 'kind': 'http', 'url': 'http://127.0.0.1:99999/'},
        {'name': 'badurl', 'kind': 'http', 'url': 'http://[zz/'},
        {'name': 'emptyhost', 'kind': 'http', 'url': 'http://:80/'},
        {'name': 'nocmd', 'kind': 'command', 'run': 'no-such-command-xyz'},
        {'name': 'fixer', 'kind': 'port', 'port': dead, 'fix': 'echo nope >&2; exit 4'},
        {'name': 'quiet', 'kind': 'port', 'port': dead, 'fix': 'exit 5'},
        {'name': 'task', 'kind': 'task', 'task': 'dev'},
        {'name': 'during', 'kind': 'http', 'url': f'http://127.0.0.1:{dead}/', 'while': 'dev'},
        # past a JavaScript timer's range: Bun polls it every millisecond
        {'name': 'huge', 'kind': 'port', 'port': dead, 'every': 1e20},
    ]
    heals = ['fixer', 'quiet', 'task', 'refused']
    # a machine with docker on PATH answers otherwise; the missing one is the case
    if not shutil.which('docker', path='/usr/bin:/bin'):
        checks.append({'name': 'nodocker', 'kind': 'compose', 'service': 'db', 'every': 1.5})
        heals.append('nodocker')
    (repo / '.canopy').mkdir()
    (repo / '.canopy/health.json').write_text(json.dumps({'checks': checks}))
    result = []
    with server(cli, env, root) as origin:
        until(lambda: {'probes', 'remote:demo'} <= {r['id'] for r in ask(origin, 'GET', '/api/tree')['repos']},
              'probe repos', timeout=30)
        def settled():
            found = [c for c in ask(origin, 'GET', '/api/health')['checks'] if c['id'].startswith('repo:')]
            return found if len(found) == len(checks) + 3 and all(c['state'] != 'unknown' for c in found) else None
        until(settled, 'every repo check probed', timeout=40)
        for name in ('probes', 'remote:demo'):
            result.append(ask(origin, 'GET', '/api/repos/health?id=' + name, content_type='application/json'))
        for name in heals:
            status, kind, body = raw(origin, 'POST', '/api/health/heal?id=repo:probes:' + name)
            value = json.loads(body)
            result.append((name, status, kind, steady(value) if status == 200 else value))
        def after_heals():
            found = {c['id']: c for c in ask(origin, 'GET', '/api/health')['checks'] if c['id'].startswith('repo:')}
            return found if all(found['repo:probes:' + n]['state'] != 'healing' for n in heals) else None
        result.append(sorted((steady(c) for c in until(after_heals, 'heals done').values()),
                             key=lambda c: c['id']))
        # numbers as JSON.stringify writes them, in the answer and in config.json
        for check in ({'name': 'big', 'kind': 'port', 'port': dead, 'every': 1e20},
                      {'name': 'whole', 'kind': 'port', 'port': 80.0, 'every': 12.4}):
            status, kind, body = raw(origin, 'POST', '/api/repos/health?id=probes', json.dumps(check))
            assert status == 200, (check, status, body)
            result.append((kind, re.findall(r'"every":[^,}]+|"port":[^,}]+', body)))
        assert '"every":100000000000000000000' in body, body
        result.append((config / 'config.json').read_text().replace(str(base), '<base>'))
        for name in (1.0, 1e21, {'a': 2.0}):
            result.append(raw(origin, 'POST', '/api/repos/health?id=probes', json.dumps({'name': name})))
        for name in ('big', 'whole'):
            ask(origin, 'DELETE', '/api/repos/health?id=probes&name=' + name)
    return result


if __name__ == '__main__':
    subprocess.run(['cargo','build','--locked','--manifest-path',str(ROOT/'rust/Cargo.toml'),'-p','canopy-cli'],check=True)
    ports = {'held': listener(held), 'reset': listener(reset), 'fin': listener(fin),
             'garbage': listener(garbage), 'plain': listener(plain), 'dead': free_port()}
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base=Path(tmp).resolve()
        bun=exercise([shutil.which('bun'),str(ROOT/'bin/canopy.ts')],base/'bun')
        rust=exercise([str(ROOT/'rust/target/debug/canopy-rs')],base/'rust')
        assert bun == rust
        print(f'{len(rust)} access, repository health and pull-count checks matched')
        bun=probe_failures([shutil.which('bun'),str(ROOT/'bin/canopy.ts')],base/'bun-probes',ports)
        rust=probe_failures([str(ROOT/'rust/target/debug/canopy-rs')],base/'rust-probes',ports)
        for b, r in zip(bun, rust):
            assert b == r, (b, r)
        assert len(bun) == len(rust)
        checks = sum(len(r) if isinstance(r, list) and r and isinstance(r[0], dict) else 1 for r in rust)
        print(f'{checks} probe, heal and JSON-number checks matched')
