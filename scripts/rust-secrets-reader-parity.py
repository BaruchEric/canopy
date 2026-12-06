#!/usr/bin/env python3
"""Compare reader routes against the same signed scratch Git history."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

from rust_parity_http import ROOT, ask, git, server

SIGN = """
import {newIdentity,newSigningKey,signingKey,sealValue} from './src/core/secretcrypt';
import {emptyFile,serializeFile,signFile} from './src/core/secretfile';
const key=await newSigningKey(), mini=await newIdentity();
const file=emptyFile({mini:mini.recipient,breakglass:(await newIdentity()).recipient});
const root = process.env.FIX, stamp = '2026-12-01T12:00:00.000Z';
await Bun.write(root+'/pin', key.publicB64);
await Bun.write(root+'/fixture-identity',mini.identity,{mode:0o600});
file.secrets.sample={description:'fixture',tags:[],created:stamp,rotated:stamp,to:['mini'],allow:['sink:sample'],value:await sealValue('sample','original',stamp,[mini.recipient])};
file.sinks.sample={machine:'fixture',path:root+'/managed.env',format:'dotenv',keys:{ITEM:'sample'}};
await Bun.write(root+'/managed.env','ITEM=edited\\n');
for(const seq of [1,2]){
    file.seq=seq;
    await Bun.write(process.env.FIX+'/'+seq+'.json',serializeFile(await signFile(file,await signingKey(key.privateB64),'mini')));
}
"""


def history(base, env):
    work = base / "git"
    work.mkdir()
    git(work, env, "init", "-q", "-b", "main")
    git(work, env, "config", "user.email", "fixture@example.test")
    git(work, env, "config", "user.name", "fixture")
    subprocess.run([shutil.which("bun"), "-e", SIGN], env={**env, "FIX": str(base)}, cwd=ROOT, check=True)
    for label in ["1", "2", "bad"]:
        target = work / "secrets.json"
        if label == "bad":
            doc = json.loads((base / "2.json").read_text())
            doc["seq"] = 3
            target.write_text(json.dumps(doc))
        else:
            shutil.copyfile(base / (label + ".json"), target)
        git(work, env, "add", "secrets.json")
        git(work, env, "commit", "-qm", label)
        git(work, env, "tag", "step-" + label)
    return work


def exercise(base, env, work, binary, side):
    config, tree = base / side, base / "tree"
    config.mkdir()
    tree.mkdir(exist_ok=True)
    (config / "config.json").write_text('{"self":"fixture"}')
    pin = (base / "pin").read_text()
    results = []
    def step(commit):
        git(work, env, "update-ref", "refs/heads/main", "step-" + commit)
    step("1")
    with server(binary, {**env, "CANOPY_CONFIG_DIR":str(config)}, tree) as origin:
        api = "/api/secrets"
        def record(method, path, payload=None, status=200):
            data = ask(origin, method, api + path, payload, status)
            results.append(data)
            return data
        elsewhere = {"error": "gated actions live on https://fixture.example/?view=secrets"}
        for method, path in [("GET", "/lock"), ("PUT", ""), ("DELETE", "/audit"),
                             ("GET", "/"), ("POST", "/unknown/action")]:
            assert record(method, path, status=404) == elsewhere
        assert not record("POST", "/pull", {})["ok"]
        for body, expected in [
            ({"match": ["😀" * 129]}, "match is a list of up to 32 texts"),
            ({"match": ["x"] * 33, "offset": -1}, "match is a list of up to 32 texts"),
            ({"offset": 1.25}, "offset is a whole number, 0 or more"),
            ({"offset": 2**53}, "offset is a whole number, 0 or more"),
        ]:
            assert record("POST", "/scan", body, 400) == {"error": expected}
        for body in [{"match": None, "offset": None}, {"match": ["😀" * 128], "offset": 2**53 - 1}]:
            assert record("POST", "/scan", body, 409) == {"error": "no verified secrets.json here yet, so no mini key to seal to"}
        assert record("POST", "/unlock", {"passphrase":"example"}, 403)["error"]
        assert record("POST", "/key", {"passphrase":"short"}, 409)["error"]
        (config / "secrets-config.json").write_text(json.dumps({"pin":pin,"remote":str(work)}))
        record("POST", "/take", {}, 400)
        record("POST", "/take", {"id":"missing","key":"A"}, 400)
        first = record("POST", "/pull", {})
        assert first["ok"] and first["sinksAt"] == first["head"] and first["head"], first
        assert record("GET", "") == first
        proposal = record("POST", "/take", {"id":"sample","key":"ITEM"})
        assert proposal["merges"] == "sample" and proposal["from"] == "fixture"
        # Verify randomized ciphertext independently before comparing its metadata.
        verify = """
        import {openProposal} from './src/core/secretcrypt';
        const p=JSON.parse(await Bun.stdin.text());
        const identity=await Bun.file(process.env.FIX+'/fixture-identity').text();
        if(await openProposal(p.sealed,identity,p)!=='edited') process.exit(1);
        """
        subprocess.run([shutil.which("bun"),"-e",verify],env={**env,"FIX":str(base)},cwd=ROOT,input=json.dumps(proposal),text=True,check=True)
        proposal["sealed"] = "<verified fixture ciphertext>"
        step("2")
        second = record("POST", "/pull", {})
        assert second["head"] != first["head"] and second["sinksAt"] == second["head"]
        step("bad")
        refused = record("POST", "/pull", {})
        assert "not signed" in refused["refused"] and refused["head"] == second["head"]
        step("1")
        refused = record("POST", "/pull", {})
        assert "not a fast-forward" in refused["refused"] and refused["head"] == second["head"]
        record("POST", "/lock", {})
    return results


def compare():
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        base = Path(tmp).resolve()
        home = base / "home"
        home.mkdir()
        env = dict(HOME=str(home), CODEX_HOME=str(home / ".codex"), PATH="/usr/bin:/bin",
                   SHELL="/bin/sh", NODE_ENV="test", CANOPY_ORIGINS="", CANOPY_TMUX="0",
                   CANOPY_TAILCHAN_URL="off", CANOPY_NO_DESKTOP="1", CANOPY_AGENT_SCAN="0",
                   CANOPY_SECRETS_ORIGIN="https://fixture.example",
                   CANOPY_LOOPBACK_AUTH="1", CANOPY_PREVIEW_PORTS="0", GIT_ALLOW_PROTOCOL="file")
        work = history(base, env)
        bun = exercise(base, env, work, [shutil.which("bun"), str(ROOT / "bin/canopy.ts")], "bun")
        rust = exercise(base, env, work, [str(ROOT / "rust/target/debug/canopy-rs")], "rust")
        assert bun == rust, [(i,a,b) for i,(a,b) in enumerate(zip(bun,rust,strict=True)) if a != b]
        print(f"{len(rust)} secrets reader comparisons matched")


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml"), "-p", "canopy-cli"], check=True)
    compare()
