#!/usr/bin/env python3
"""Compare voice routes, outbound provider payloads and cost rows on loopback."""
import contextlib
import json
from email import policy
from email.parser import BytesParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import shutil
import subprocess
import tempfile
from threading import Thread

from rust_parity_http import ROOT, ask, server, until


@contextlib.contextmanager
def providers():
    requests = []
    answers = []

    class Provider(BaseHTTPRequestHandler):
        def do_POST(self):
            body = self.rfile.read(int(self.headers['Content-Length']))
            content = self.headers['Content-Type']
            if content.startswith('multipart/form-data'):
                mail = BytesParser(policy=policy.default).parsebytes(
                    f'Content-Type: {content}\r\n\r\n'.encode() + body)
                payload = [(p.get_param('name', header='content-disposition'),
                            p.get_filename(), p.get_payload(decode=True)) for p in mail.iter_parts()]
            else:
                payload = json.loads(body)
            requests.append((self.path, self.headers.get('Authorization'),
                             self.headers.get('xi-api-key'), payload))
            status, data = answers.pop(0)
            content = data if isinstance(data, bytes) else json.dumps(data).encode()
            self.send_response(status)
            self.send_header('Content-Length', str(len(content)))
            self.end_headers()
            self.wfile.write(content)

        def log_message(self, *_):
            pass

    with ThreadingHTTPServer(('127.0.0.1', 0), Provider) as srv:
        thread = Thread(target=srv.serve_forever, daemon=True)
        thread.start()
        try:
            yield f'http://127.0.0.1:{srv.server_port}', requests, answers
        finally:
            srv.shutdown()
            thread.join()


def exercise(cli, base, upstream, requests, answers):
    root, home, config, bins = [base / n for n in ('tree', 'home', 'config', 'bin')]
    for directory in (root, home, config, bins):
        directory.mkdir(parents=True)
    for tool in ('gh', 'codex', 'claude', 'agy'):
        stub = bins / tool
        stub.write_text('#!/bin/sh\nexit 1\n')
        stub.chmod(0o755)
    env = dict(HOME=str(home), PATH=f'{bins}:/usr/bin:/bin', CANOPY_CONFIG_DIR=str(config),
               SHELL='/bin/sh', CANOPY_TMUX='0', CANOPY_TAILCHAN_URL='off',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_NO_DESKTOP='1', CANOPY_PREVIEW_PORTS='0',
               CANOPY_VOICE_KEY=' fixture-eleven ', CANOPY_VOICE_API=upstream+'//',
               CANOPY_VOICE_MODEL='unknown', CANOPY_LIVE_KEY='fixture-live',
               CANOPY_LIVE_API=upstream, CANOPY_TRANSCRIBE_URL=upstream,
               CANOPY_TRANSCRIBE_KEY='fixture-speech', GIT_ALLOW_PROTOCOL='file')
    rows = []
    requests.clear()
    with server(cli, dict(env, NODE_ENV='test'), root) as origin:
        for path in ('', '/session', '/live', '/dictate'):
            rows.append(ask(origin, 'POST' if path else 'GET', '/api/voice'+path,
                            status=503 if path else 200))
    with server(cli, dict(env, NODE_ENV='production'), root) as origin:
        def voice(path, data=None, status=200):
            result = ask(origin, 'POST' if path else 'GET', '/api/voice'+path, data,
                         status, content_type='application/json;charset=utf-8')
            rows.append(result)
            return result

        assert voice('') == dict(model='eleven_realtime_v1_mini', live='gpt-live-1', dictate=True)
        answers.append((200, {'value':'temporary', 'expires_at':1900000000}))
        assert voice('/session')['secret'] == 'temporary'
        for code, data in [(401, b' credentials '), (200, b'not JSON'), (200, {})]:
            answers.append((code, data))
            voice('/session', status=502)
        ctx = dict(kind='chat', view='git', repo=dict(id='r', name='Shop', path='/repo'),
                   chat=dict(id='c', verb='x'*199+'😀', status='live', note='quoted "data"',
                             messages=[None]+[dict(who='user',text='😀'+'x'*1499)]*6))
        answers.append((200, {'session':{'id':'live'}, 'transport':{'sdp':' v=0 answer '}}))
        assert voice('/live', dict(sdp=' v=0 offer ', context=ctx))['id'] == 'live'
        for code, data in [(403, {'error':{'message':'unavailable'}}), (502, b' down '),
                           (200, b'no JSON'), (200, {'session':{'id':'id'},'transport':{'sdp':' '}})]:
            answers.append((code, data))
            voice('/live', {'sdp':'offer'}, 502)
        voice('/live', {'sdp':' '}, 400)
        voice('/live', b'{', 400)
        voice('/live', {'sdp':'offer','context':None},400)
        voice('/live', b'x'*65537,413)
        voice('/dictate', b'', 400)
        answers.append((200, {'text':'fixture words', 'duration':99}))
        assert voice('/dictate?seconds=4.56',b'fixture audio') == {'text':'fixture words'}
        voice('/ended', dict(engine='bad'),400)
        voice('/ended', dict(engine='live', seconds=0),400)
        voice('/ended', dict(engine='live', seconds=10, context=ctx))
        voice('/ended', dict(engine='eleven', seconds=3, context=False))

        def ledger():
            entries = [json.loads(line) for p in sorted((config/'costs').glob('*.jsonl'))
                       for line in p.read_text().splitlines()]
            return entries if len(entries) == 3 else None
        entries = until(ledger, 'three recorded costs')
        for entry in entries:
            entry.pop('at')
        assert [r['seconds'] for r in entries] == [4.6,10,3]
        assert entries[1]['repo']=='/repo' and entries[1]['run']=='c'
    assert not answers and len(requests)==10
    assert requests[0][2]=='fixture-eleven' and requests[4][1]=='Bearer fixture-live'
    assert requests[-1][1]=='Bearer fixture-speech'
    assert requests[-1][-1][0] == ('file','dictation.webm',b'fixture audio')
    return rows + list(requests) + entries


def compare(bun, native):
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp, providers() as mock:
        base=Path(tmp).resolve()
        a=exercise(bun,base/'bun',*mock)
        b=exercise(native,base/'rust',*mock)
        for i,(left,right) in enumerate(zip(a,b,strict=True)):
            assert left==right, (i,left,right)
        print(f'{len(b)} voice responses, provider requests and cost rows matched')


if __name__=='__main__':
    subprocess.run(['cargo','build','--locked','--manifest-path',str(ROOT/'rust/Cargo.toml'),'-p','canopy-cli'],check=True)
    compare([shutil.which('bun'),str(ROOT/'bin/canopy.ts')],[str(ROOT/'rust/target/debug/canopy-rs')])
