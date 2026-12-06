#!/usr/bin/env python3
"""Compare Git push-access responses with scratch remotes and a local gh stand-in."""
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from rust_parity_http import ROOT, ask, git, server, until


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


if __name__ == '__main__':
    subprocess.run(['cargo','build','--locked','--manifest-path',str(ROOT/'rust/Cargo.toml'),'-p','canopy-cli'],check=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base=Path(tmp).resolve()
        bun=exercise([shutil.which('bun'),str(ROOT/'bin/canopy.ts')],base/'bun')
        rust=exercise([str(ROOT/'rust/target/debug/canopy-rs')],base/'rust')
        assert bun == rust
        print(f'{len(rust)} access, repository health and pull-count checks matched')
