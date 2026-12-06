#!/usr/bin/env python3
"""Exercise a real task pane on a new private tmux socket for each backend."""
import hashlib
import json
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from rust_parity_http import ROOT, ask, git, server, until


def exercise(cli, repo, base, tmux):
    config, home, bins = [base / name for name in ('config','home','bin')]
    for folder in (config, home, bins):
        folder.mkdir(parents=True)
    socket = config / 'tmux.sock'
    wrapper = bins / 'tmux'
    wrapper.write_text('#!/bin/sh\ncase " $* " in\n'
                       '  *" -S ' + str(socket) + ' "*) exec ' + shlex.quote(tmux) + ' "$@" ;;\n'
                       '  *) exit 1 ;;\nesac\n')
    wrapper.chmod(0o755)
    # Captured listener and cwd records keep the Darwin comparison independent of host processes.
    (bins / 'lsof').write_text(
        '#!/bin/sh\ncase "$*" in\n'
        '  *-iTCP*) printf "p101\\ncbun\\nn127.0.0.1:47553\\np102\\ncpostgres\\nn127.0.0.1:47554\\n" ;;\n'
        '  *cwd*) printf "p101\\nn%s\\n" ' + shlex.quote(str(repo)) + ' ;;\n'
        'esac\n')
    (bins / 'lsof').chmod(0o755)
    env = dict(HOME=str(home), CANOPY_CONFIG_DIR=str(config), PATH=f'{bins}:/usr/bin:/bin',
               GIT_ALLOW_PROTOCOL='file', NODE_ENV='test', SHELL='/bin/sh', CANOPY_AGENT_SCAN='0',
               CANOPY_NO_DESKTOP='1', CANOPY_LOOPBACK_AUTH='1', CANOPY_TAILCHAN_URL='off',
               CANOPY_PREVIEW_PORTS='0', CANOPY_TREE_PORTS='48131-48135')
    records = []
    def normalized(value):
        if isinstance(value, dict):
            clean = {}
            for key, val in value.items():
                if key in ('startedAt','exitedAt'):
                    assert isinstance(val,(int,float)) and val > 0
                    clean[key] = '<clock>'
                else:
                    clean[key] = normalized(val)
            return clean
        if isinstance(value, list):
            return [normalized(v) for v in value]
        return value
    try:
        with server(cli, env, repo.parent, startup_timeout=60) as origin:
            until(lambda: any(r['id']=='app' for r in ask(origin,'GET','/api/tree')['repos']), 'app')
            if sys.platform == 'darwin':
                ports = ask(origin, 'GET', '/api/ports')
                assert ports == {'ports':[{'port':47553,'command':'bun','repo':'app'}],'slots':[]}, ports
                records.append(ports)
            def act(status=200, **fields):
                value = ask(origin,'POST','/api/repos/tasks?id=app',fields,status=status,
                            content_type='application/json')
                records.append(normalized(value))
                return value
            def stored(term):
                value = json.loads((config / 'tasks/state.json').read_text())[term]
                records.append(normalized(value))
                return value
            act(400,action='unknown')
            act(400,action='start')
            act(404,action='start',name='missing')
            act(404,action='start',name='serve',worktree='not-held')
            first = act(action='start',name='serve')['tasks'][0]
            assert first['status'] == 'running' and first['live']
            term = first['termId']
            assert stored(term)['want'] == 'running'
            marker = repo / 'starts'
            until(lambda: marker.exists() and len(marker.read_text().splitlines()) == 1,'first task')
            act(409,action='start',name='serve')
            again = act(action='restart',name='serve')['tasks'][0]
            assert again['termId'] == term and again['status'] == 'running'
            until(lambda: len(marker.read_text().splitlines()) == 2, 'restarted task')
            configured = ask(origin,'POST','/api/repos/health?id=app',
                             {'name':'worker','kind':'task','task':'serve'})
            assert configured['checks'][0]['source'] == 'canopy'
            healed = ask(origin,'POST','/api/health/heal?id=repo:app:worker')
            assert healed['button'] and healed['state']=='ok', healed
            records.append({key:healed[key] for key in ('id','state','heal','scope','fails','button','why')})
            until(lambda: len(marker.read_text().splitlines()) == 3,'health heal restarted the same task')
            stopped = act(action='stop',name='serve')['tasks'][0]
            assert stopped['status'] == 'stopped'
            assert stored(term)['want'] == 'stopped'
            records.append(marker.read_text())
            assert records[-1] == 'ready\nready\nready\n'
        # A dropped server leaves a running intent on disk. The first command
        # exits with status 7. Keep-running retries it once, then a clean exit
        # stays down. The machine override grants keep only to this fixture.
        recovery_marker = repo / 'attempts'
        recovery_marker.unlink(missing_ok=True)
        cmd = 'echo attempt >> attempts; test "$(wc -l < attempts)" -gt 1 || exit 7'
        (config / 'config.json').write_text(json.dumps({'tasks':{str(repo):[
            {'name':'recovery','cmd':cmd,'keep':True}]}}))
        task_id = hashlib.sha256((str(repo)+'\0recovery').encode()).hexdigest()[:32]
        (config / 'tasks/state.json').write_text(json.dumps({task_id:{
            'repoId':'app', 'path':str(repo), 'name':'recovery', 'want':'running'}}))
        with server(cli, env, repo.parent, startup_timeout=60) as origin:
            def recovered():
                tasks = ask(origin, 'GET','/api/repos/tasks?id=app')['tasks']
                return next((t for t in tasks if t['name']=='recovery' and
                             t['status']=='exited' and t.get('exitCode')==0), None)
            task = until(recovered, 'recovered task, one retry and clean exit', timeout=40)
            assert task['restarts'] == 1
            records.append(normalized(task))
            durable = stored(task_id)
            assert durable['want']=='running' and durable['exitCode']==0 and durable['fails']==1
            records.append(recovery_marker.read_text())
            assert records[-1] == 'attempt\nattempt\n'
    finally:
        if socket.exists():
            subprocess.run([tmux, '-S', str(socket), 'kill-server'], env=env,
                           capture_output=True, timeout=8)
        (repo / 'starts').unlink(missing_ok=True)
        (repo / 'attempts').unlink(missing_ok=True)
    return records


def compare(bun, rust):
    tmux = shutil.which('tmux')
    assert tmux, 'tmux is required for the native task session comparison'
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        base = Path(tmp).resolve()
        repo = base / 'tree/app'
        (repo / '.canopy').mkdir(parents=True)
        git(repo, dict(HOME=str(base), PATH='/usr/bin:/bin'), 'init','-q','-b','main')
        (repo / '.canopy/tasks.json').write_text(json.dumps([
            dict(name='serve',cmd='echo ready >> starts; exec sleep 60')]))
        left = exercise(bun, repo, base/'bun', tmux)
        right = exercise(rust, repo, base/'rust', tmux)
        for i, (a,b) in enumerate(zip(left,right,strict=True)):
            assert a == b, (i,a,b)
        print(f'{len(left)} task action responses, records and process results matched')


if __name__ == '__main__':
    subprocess.run(['cargo','build','--locked','--manifest-path',str(ROOT/'rust/Cargo.toml'),
                    '-p','canopy-cli'],check=True)
    compare([shutil.which('bun'),str(ROOT/'bin/canopy.ts')],[str(ROOT/'rust/target/debug/canopy-rs')])
