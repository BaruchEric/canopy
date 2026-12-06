#!/usr/bin/env python3
"""Compare stored diagram lists, pages and headers using a disposable checkout."""
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request

from rust_parity_http import HTTP, ROOT, ask, git, server, until


def exercise(cli, base):
    root, home, config = [base / n for n in ('tree', 'home', 'config')]
    repo = root / 'shop'
    for directory in (repo, home, config):
        directory.mkdir(parents=True)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH='/usr/bin:/bin', SHELL='/bin/sh',
               NODE_ENV='test', CANOPY_TAILCHAN_URL='off', CANOPY_TMUX='0', GIT_ALLOW_PROTOCOL='file',
               CANOPY_LOOPBACK_AUTH='1', CANOPY_NO_DESKTOP='1', CANOPY_PREVIEW_PORTS='0')
    git(repo, env, 'init', '-q', '-b', 'main')
    with server(cli, env, root) as origin:
        until(lambda: any(r['id']=='shop' for r in ask(origin,'GET','/api/tree')['repos']), 'shop checkout')
        endpoint='/api/repos/archify?id=shop'
        def get(diagram=None, status=200):
            extra='' if diagram is None else '&' + urlencode({'diagram':diagram})
            return ask(origin,'GET',endpoint+extra,status=status,content_type='application/json;charset=utf-8')
        def post(body, status=200):
            return ask(origin,'POST',endpoint,body,status=status,content_type='application/json;charset=utf-8')
        rows=[get()]
        assert rows[0] == {'diagrams':[], 'run':None}
        archify=repo/'.archify'
        for folder in ('architecture-older','diagram-new','empty'):
            (archify/folder).mkdir(parents=True)
        page=archify/'architecture-older/old.html'
        page.write_text('<title>Inputs &amp; workers</title>\n')
        git(repo,env,'add','--','.archify/architecture-older/old.html')
        other=archify/'diagram-new'
        rendered=other/'flow.html'
        rendered.write_text('<title>  A &#x2192; B  </title>\n')
        (other/'extra.html').write_text('alternate page')
        (other/'review-1').mkdir()
        (other/'review-1/flow.finalize-summary.json').write_text(json.dumps({'command':'finalize','type':'sequence','status':'pass','artifact':{'path':'build/flow.html'}}))
        for file, stamp in [(page,1700000000),(rendered,1700000100),(other/'extra.html',1700000200)]:
            os.utime(file,(stamp,stamp))
        result=get(); rows.append(result)
        assert [d['id'] for d in result['diagrams']] == ['diagram-new','architecture-older']
        newest, oldest=result['diagrams']
        assert (newest['title'],newest['file'],newest['checks'],newest['type']) == ('A → B','flow.html','pass','sequence')
        assert oldest['tracked'] and oldest['type']=='architecture' and oldest['title']=='Inputs & workers'
        with HTTP.open(origin+endpoint+'&diagram=diagram-new') as r:
            headers={k:r.headers[k] for k in ('content-type','content-length','content-disposition','cache-control','x-content-type-options','content-security-policy')}
            assert headers['content-type']=='text/plain; charset=utf-8' and headers['content-security-policy']=="sandbox; default-src 'none'"
            data=r.read(); assert data==rendered.read_bytes()
            rows.append((data,headers))
        rows.extend([get('empty',400),get('missing',400),get('two words',400)])
        try:
            HTTP.open(Request(origin+endpoint,method='HEAD'))
        except HTTPError as error:
            with error:
                assert error.code==405
                rows.append((error.code,error.headers['content-type'],error.read()))
        else:
            raise AssertionError('HEAD unexpectedly succeeded')
        removable=archify/'diagram-remove'
        removable.mkdir(parents=True)
        (removable/'remove.html').write_text('<title>remove me</title>\n')
        rows.append(post({'act':'remove','diagram':'diagram-remove'}))
        assert not removable.exists()
        rows.append(get())
        rows.append(post({'act':'remove','diagram':'architecture-older'},400))
        rows.append(post({'act':'remove'},400))
        return rows


if __name__=='__main__':
    subprocess.run(['cargo','build','--locked','--manifest-path',str(ROOT/'rust/Cargo.toml'),'-p','canopy-cli'],check=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base=Path(tmp).resolve()
        bun=exercise([shutil.which('bun'),str(ROOT/'bin/canopy.ts')],base/'bun')
        rust=exercise([str(ROOT/'rust/target/debug/canopy-rs')],base/'rust')
        for i,(x,y) in enumerate(zip(bun,rust,strict=True)):
            assert x==y,(i,x,y)
        print(f'{len(rust)} diagram responses matched')
