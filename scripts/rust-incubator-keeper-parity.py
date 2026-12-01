"""The driver of scripts/rust-incubator-keeper-parity.sh, which says what it
is for and starts it: python3 <this> <scratch dir> <repo> <bun> <canopy-server> <PATH>.

It starts a Bun server and a canopy-server, each on a root, a config dir and
a stage runner of its own, sends both the same requests step by step, and
after each step compares the answers, the frames each sent on /api/events
and the state files, once ids, clocks, ports, pids and scratch paths are
named alike. A step that differs ends the run: every later step stands on
it. Each difference left on purpose is marked KNOWN below.
"""

import difflib, hashlib, http.client, json, os, re, shutil, socket, subprocess, sys, time

S, here, bun, server, SAFE_PATH = sys.argv[1:6]
T0 = int(time.time() * 1000)
# a closed local port: whatever asks a proxy for a way out is refused here
DEAD = "http://127.0.0.1:9"
# The frames compared. Left out: `run` and `run-gone` (a run's frames follow
# its process, tick by tick, and rust-run-parity.sh and rust-flow-parity.sh
# compare them; here they only name the run ids), `repo` (one per status
# read, and a watcher's reads come when the file system says so), `health`,
# `capacity`, `work`, `kept`, `trees`, `prs`, `landing` and the other hubs'
# frames, which the incubator does not send and whose own scripts compare.
KINDS = ["incubator", "incubator-gone", "stages", "flow", "flow-gone", "advice", "scan"]


def note_pid(pid):
    with open(f"{S}/pids", "a") as f:
        f.write(f"{pid}\n")


def free_port():
    while True:
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        if port != 7850:
            return port


class Side:
    def __init__(self, name):
        self.name = name
        self.root = f"{S}/{name}/root"
        self.cfg = f"{S}/{name}/cfg"
        self.sock = f"{S}/{name}.sock"
        self.port = 0
        self.proc = None
        self.runner = None
        self.stream = None
        self.round = 0
        self.events = ""
        self.read = 0
        self.frames = []  # (kind, raw) in the order heard
        self.mark = 0
        self.names = {}  # sp1 -> sp_..., for a step's paths
        self.sprouts = []
        self.flows = []
        self.runs = []
        self.pids = []
        self.ports = []
        self.answers = []
        self.second = None
        self.second_port = 0
        self.listed = None  # the repo ids of the last scan frame compared

    def env(self, extra):
        env = {
            "PATH": SAFE_PATH,
            "HOME": f"{S}/home",
            "SHELL": "/bin/sh",
            "LANG": "C.UTF-8",
            "CANOPY_CONFIG_DIR": self.cfg,
            "CANOPY_LOOPBACK_AUTH": "1",
            "CANOPY_PREVIEW_PORTS": "0",
            "CANOPY_NO_DESKTOP": "1",
            "CANOPY_AGENT_SCAN": "0",
            "CANOPY_TAILCHAN_URL": "off",
            "CANOPY_TMUX": "0",
            "CANOPY_RUN_NAMES": "0",
            "GIT_ALLOW_PROTOCOL": "file",
            "HTTP_PROXY": DEAD,
            "HTTPS_PROXY": DEAD,
            "http_proxy": DEAD,
            "https_proxy": DEAD,
            "ALL_PROXY": DEAD,
            "NO_PROXY": "127.0.0.1,localhost",
            "no_proxy": "127.0.0.1,localhost",
        }
        # the shell's own zone, when it names one; nothing here sets another
        if "TZ" in os.environ:
            env["TZ"] = os.environ["TZ"]
        env.update(extra)
        return env

    def command(self, port, root):
        if self.name == "bun":
            return [bun, f"{here}/bin/canopy.ts", "ui", "--no-open", "--port", str(port), root]
        return [server, "--host", "127.0.0.1", "--port", str(port), "--web", f"{here}/dist/web", root]


sides = [Side("bun"), Side("rs")]
steps_ok = 0
nstep = 0
problems = []


def start_runner(side):
    os.makedirs(f"{side.root}/_incubator", exist_ok=True)
    env = {"PATH": SAFE_PATH, "HOME": f"{S}/home", "GIT_ALLOW_PROTOCOL": "file"}
    if "TZ" in os.environ:
        env["TZ"] = os.environ["TZ"]
    log = open(f"{S}/{side.name}-runner.log", "a")
    side.runner = subprocess.Popen([bun, f"{S}/runner-harness.ts", side.sock, f"{side.root}/_incubator"], env=env, stdout=log, stderr=log)
    note_pid(side.runner.pid)
    for _ in range(200):
        if os.path.exists(side.sock):
            return
        time.sleep(0.05)
    sys.exit(f"FAIL: the stage runner socket {side.sock} did not appear")


def stop_runner(side):
    if side.runner:
        side.runner.terminate()
        side.runner.wait()
        side.runner = None


def ask(port, method, path, body=None, headers=None, timeout=120):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        conn.request(method, path, body=body, headers=headers or {})
        res = conn.getresponse()
        return res.status, res.read().decode("utf-8", "replace")
    finally:
        conn.close()


def get(side, path):
    try:
        code, text = ask(side.port, "GET", path.format(**side.names), timeout=20)
        return json.loads(text) if code == 200 else None
    except Exception:
        return None


def start_server(side, extra):
    side.port = free_port()
    side.ports.append(side.port)
    log = open(f"{S}/{side.name}.log", "a")
    side.proc = subprocess.Popen(side.command(side.port, side.root), env=side.env(extra), stdout=log, stderr=log)
    note_pid(side.proc.pid)
    side.pids.append(side.proc.pid)
    for _ in range(600):
        try:
            if ask(side.port, "GET", "/api/about", timeout=2)[0] == 200:
                break
        except Exception:
            pass
        if side.proc.poll() is not None:
            sys.exit(f"FAIL: the {side.name} server ended at its start; its log is {S}/{side.name}.log")
        time.sleep(0.05)
    else:
        sys.exit(f"FAIL: the {side.name} server did not start; its log is {S}/{side.name}.log")
    side.round += 1
    side.events = f"{S}/{side.name}/events.{side.round}"
    side.read = 0
    out = open(side.events, "wb")
    side.stream = subprocess.Popen(["curl", "-sN", f"http://127.0.0.1:{side.port}/api/events"], stdout=out, stderr=subprocess.DEVNULL)
    note_pid(side.stream.pid)


def stop_server(side):
    # the stream first: what a server says on its way down reaches a stream
    # or not as the race goes
    if side.stream:
        side.stream.terminate()
        side.stream.wait()
        side.stream = None
    if side.proc:
        side.proc.terminate()
        try:
            side.proc.wait(timeout=20)
        except subprocess.TimeoutExpired:
            problems.append(f"the {side.name} server did not stop on SIGTERM")
            side.proc.kill()
            side.proc.wait()
        side.proc = None


def hear(side):
    """the frames that came since the last look, whole lines only"""
    new = 0
    with open(side.events, "rb") as f:
        f.seek(side.read)
        data = f.read()
    end = data.rfind(b"\n")
    if end < 0:
        return 0
    side.read += end + 1
    for line in data[: end + 1].decode("utf-8", "replace").split("\n"):
        if not line.startswith("data: "):
            continue
        raw = line[6:]
        try:
            kind = json.loads(raw).get("type", "")
        except Exception:
            kind = "?"
        side.frames.append((kind, raw))
        if kind in KINDS:
            new += 1
    return new


def settle(quiet=0.6, most=20.0):
    """both streams quiet: no compared frame on either for `quiet` seconds"""
    end = time.time() + most
    last = time.time()
    while time.time() < end:
        if sum(hear(s) for s in sides) > 0:
            last = time.time()
        elif time.time() - last >= quiet:
            return
        time.sleep(0.05)
    problems.append("the event streams never went quiet")


def until(what, pred, secs=40):
    """polls each server until `pred` holds on it"""
    for side in sides:
        end = time.time() + secs
        while True:
            try:
                if pred(side):
                    break
            except Exception:
                pass
            if time.time() > end:
                problems.append(f"{side.name}: gave up waiting for {what}")
                break
            time.sleep(0.05)


def clear_of_the_minute():
    """Each server stamps an input and a set of answers with the local minute
    they came in (localStamp in src/core/sprout.ts), and the two servers get
    the same write a few milliseconds apart. The stamps are compared as
    written, zone and all, so no write is sent in the last second and a half
    of a minute: one that turned between the two requests would make the
    same behaviour read as two."""
    left = 60 - time.time() % 60
    if left < 1.5:
        time.sleep(left + 0.05)


def wanted(side, label, code, expect):
    """the status a request is here to draw, by the Bun server's answer: a
    step whose refusal turned into a yes on both would still compare equal"""
    if expect is not None and side is sides[0] and code != expect:
        problems.append(f"the Bun server answered {label!r} with {code}, where this step is here for its {expect}")


def call(label, method, path, body=None, headers=None, raw=None, form=None, compare=True, second=False, expect=None):
    """one request to each server (or to each one's second server); the
    answers are the step's to compare"""
    out = []
    if method != "GET":
        clear_of_the_minute()
    for side in sides:
        p = path.format(**side.names)
        port = side.second_port if second else side.port
        h = dict(headers or {})
        data = None
        if form is not None:
            data, h["Content-Type"] = multipart(form)
        elif raw is not None:
            data = raw if isinstance(raw, bytes) else raw.encode()
        elif body is not None:
            # a body that names a project is made for each side
            data = json.dumps(body(side) if callable(body) else body).encode()
            h.setdefault("Content-Type", "application/json")
        try:
            code, text = ask(port, method, p, data, h)
        except Exception as e:
            code, text = 0, f"no answer: {e}"
        if compare:
            side.answers.append((label, code, text, p == "/api/flows" and side.round > 1))
        wanted(side, label, code, expect)
        # for a look after a failed run that kept its scratch dir
        with open(f"{S}/{side.name}/answers.log", "a") as f:
            f.write(f"{nstep} {label}: {method} {p} -> {code} {text[:2000]}\n")
        try:
            out.append((code, json.loads(text)))
        except Exception:
            out.append((code, None))
    return out


BOUNDARY = "----canopyKeeperParity7MA4YWxkTrZu0gW"


def multipart(fields):
    """a form as a browser writes it: (name, text) or (name, (filename, type, bytes))"""
    out = b""
    for name, v in fields:
        out += f"--{BOUNDARY}\r\n".encode()
        if isinstance(v, tuple):
            filename, ctype, data = v
            out += f'Content-Disposition: form-data; name="{name}"; filename="{filename}"\r\n'.encode()
            if ctype is not None:
                out += f"Content-Type: {ctype}\r\n".encode()
            out += b"\r\n" + data + b"\r\n"
        else:
            out += f'Content-Disposition: form-data; name="{name}"\r\n\r\n'.encode() + v.encode() + b"\r\n"
    out += f"--{BOUNDARY}--\r\n".encode()
    return out, f"multipart/form-data; boundary={BOUNDARY}"


def declared(label, path, length, expect=None):
    """a POST whose head declares `length` bytes and sends none of them: the
    answer has to come from the head alone"""
    for side in sides:
        text, code = "", 0
        try:
            s = socket.create_connection(("127.0.0.1", side.port), timeout=20)
            s.sendall((f"POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{side.port}\r\nContent-Type: multipart/form-data; boundary={BOUNDARY}\r\n" f"Content-Length: {length}\r\nConnection: close\r\n\r\n").encode())
            data = b""
            while True:
                try:
                    chunk = s.recv(65536)
                except Exception:
                    break
                if not chunk:
                    break
                data += chunk
                head, sep, rest = data.partition(b"\r\n\r\n")
                m = re.search(rb"content-length: *(\d+)", head, re.I)
                if sep and m and len(rest) >= int(m.group(1)):
                    break
            s.close()
            head, _, rest = data.partition(b"\r\n\r\n")
            code = int(head.split(b" ")[1]) if head.startswith(b"HTTP/") else 0
            text = rest.decode("utf-8", "replace")
        except Exception as e:
            text = f"no answer: {e}"
        side.answers.append((label, code, text, False))
        wanted(side, label, code, expect)
        with open(f"{S}/{side.name}/answers.log", "a") as f:
            f.write(f"{nstep} {label}: POST {path} with content-length {length} -> {code} {text[:2000]}\n")


# ---------- naming alike ----------

HEX = "0-9a-f"


def learn(side):
    """the ids a step's frames brought, in the order they first came"""
    for kind, raw in side.frames[side.mark :]:
        if kind not in ("flow", "run", "incubator"):
            continue
        try:
            m = json.loads(raw)
        except Exception:
            continue
        if kind == "incubator":
            ident = m.get("sprout", {}).get("id")
            if ident and ident not in side.sprouts:
                side.sprouts.append(ident)
                side.names[f"sp{len(side.sprouts)}"] = ident
        if kind == "flow":
            ident = m.get("flow", {}).get("id")
            if ident and ident not in side.flows:
                side.flows.append(ident)
            for st in m.get("flow", {}).get("steps", []):
                rid = st.get("runId")
                if rid and rid not in side.runs:
                    side.runs.append(rid)
        if kind == "run":
            ident = m.get("run", {}).get("id")
            if ident and ident not in side.runs:
                side.runs.append(ident)


def mask(side, text):
    """ids by their order, the clocks this run made, working milliseconds,
    commit ids, ports, pids and the side's own paths"""
    text = text.replace(side.root, "<root>").replace(side.cfg, "<cfg>").replace(S, "<S>")
    for n, i in enumerate(side.sprouts, 1):
        text = text.replace(i, f"<sp{n}>")
    for n, i in enumerate(side.flows, 1):
        text = re.sub(rf"(?<![{HEX}]){i}(?![{HEX}])", f"<flow{n}>", text)
    for n, i in enumerate(side.runs, 1):
        text = re.sub(rf"(?<![{HEX}]){i}(?![{HEX}])", f"<run{n}>", text)
    text = re.sub(rf"(?<![{HEX}])[{HEX}]{{40}}(?![{HEX}])", "<sha>", text)

    def clock(m):
        return "<ms>" if T0 - 60_000 <= float(m.group(0)) <= T0 + 7_200_000 else m.group(0)

    text = re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text)
    text = re.sub(r'("workMs": ?)[0-9.]+', r"\1<n>", text)
    # a seed's commits are made at the second each server made them, and a
    # commit's id follows its time: the short id and the time of a card's
    # last commit
    text = re.sub(rf'("hash": ?")[{HEX}]{{7,}}"', r'\1<sha>"', text)
    text = re.sub(r'("(?:at|mtime)": ?)(1[0-9]{9})(?![0-9])', lambda m: m.group(1) + ("<s>" if T0 // 1000 - 60 <= int(m.group(2)) <= T0 // 1000 + 7200 else m.group(2)), text)
    text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z", "<iso>", text)
    for p in side.ports:
        text = re.sub(rf"(?<![0-9]){p}(?![0-9])", "<port>", text)
    for p in side.pids:
        text = re.sub(rf"\bpid {p}\b", "pid <pid>", text)
    return text


def pretty(text):
    """a JSON text one key a line, in the order it was written, for a diff"""
    out = []
    for line in text.split("\n"):
        try:
            # a masked clock is no JSON number
            quoted = re.sub(r'(?<=[:,\[ ])<(ms|n|s)>', r'"<\1>"', line)
            out.append(json.dumps(json.loads(quoted), indent=1, ensure_ascii=False))
        except Exception:
            out.append(line)
    return "\n".join(out)


def git(seed, *args):
    env = {"PATH": "/usr/bin:/bin", "HOME": f"{S}/home", "GIT_OPTIONAL_LOCKS": "0", "GIT_CONFIG_NOSYSTEM": "1"}
    r = subprocess.run(["git", "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "-C", seed, *args], env=env, capture_output=True)
    return r.stdout.decode("utf-8", "replace") + r.stderr.decode("utf-8", "replace")


def file_text(path):
    data = open(path, "rb").read()
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        return f"{len(data)} bytes, sha256 {hashlib.sha256(data).hexdigest()}\n"


def tree(side, base, label, skip=(), shown=lambda text: text):
    """every file under `base`, by its masked name"""
    parts = []
    for dirpath, _, files in os.walk(base):
        for name in files:
            path = os.path.join(dirpath, name)
            rel = os.path.relpath(path, base)
            if rel in skip:
                parts.append((mask(side, rel), "(there)\n"))
                continue
            try:
                parts.append((mask(side, rel), mask(side, shown(file_text(path)))))
            except FileNotFoundError:
                pass
    return "".join(f"== {label}/{rel}\n{text}\n" for rel, text in sorted(parts))


def flow_record(text):
    # KNOWN: a flow record's `before` is not compared. It is the fingerprint
    # of the seed's card as the server last read it when the flow started
    # (statusFingerprint(repo.status) in src/core/flow.ts), not of the seed.
    # The Bun server reads a card again when its watcher says the folder
    # changed, a moment after each commit; canopy-server has no watcher and
    # reads it when a run ends and on its 30 second rescan. So a stage that
    # starts right after canopy's own commit is recorded with the card from
    # one commit back on the Bun server and from further back on
    # canopy-server.
    return re.sub(r'("before": ?)"(?:[^"\\]|\\.)*"', r'\1"<before>"', text)


def state(side):
    out = tree(side, f"{side.cfg}/incubator", "incubator")
    # the lock names the server's pid and a token of its own
    out += tree(side, f"{side.cfg}/flows", "flows", skip=("owner.lock",), shown=flow_record)
    seeds = f"{side.root}/_incubator"
    shared = []
    for dirpath, _, files in os.walk(f"{seeds}/.shared"):
        for name in files:
            shared.append(mask(side, os.path.relpath(os.path.join(dirpath, name), seeds)))
    out += "== shared\n" + "".join(f"{p}\n" for p in sorted(shared))
    for slug in sorted(os.listdir(seeds)) if os.path.isdir(seeds) else []:
        seed = f"{seeds}/{slug}"
        if slug.startswith(".") or not os.path.isdir(f"{seed}/.git"):
            continue
        tracked = git(seed, "ls-files")
        out += f"== seed {slug} tracked\n{tracked}"
        for rel in tracked.split("\n"):
            if rel and os.path.isfile(f"{seed}/{rel}"):
                out += f"== seed {slug} file {rel}\n{mask(side, file_text(f'{seed}/{rel}'))}\n"
        out += f"== seed {slug} log\n{git(seed, 'log', '--format=%an|%s')}"
        out += f"== seed {slug} status\n{git(seed, 'status', '--porcelain')}"
    return out


def differ(what, a, b):
    if a == b:
        return False
    lines = list(difflib.unified_diff(pretty(a).split("\n"), pretty(b).split("\n"), "bun", "canopy-server", lineterm="", n=2))
    print(f"  {what} differ:")
    for line in lines[:60]:
        print(f"    {line}")
    if len(lines) > 60:
        print(f"    ... {len(lines) - 60} more lines")
    return True


def as_started(side, text):
    """A list of flows in the order they started. A server lists its flows in
    the order it came to hold them, and after a restart that is the order of
    their records' file names (loadFlowRecords in src/core/flowstore.ts sorts
    them), which are the flows' ids, and an id is random. So from the first
    restart on, the Bun server's own order changes from run to run, and both
    lists are put in the order the flows started before they are compared."""
    try:
        flows = json.loads(text)
        flows.sort(key=lambda f: side.flows.index(f["id"]) if f.get("id") in side.flows else len(side.flows))
        return json.dumps(flows, separators=(",", ":"), ensure_ascii=False)
    except Exception:
        return text


def heard(side, kind):
    """a step's frames of one kind, in the order heard, named alike"""
    raws = [raw for k, raw in side.frames[side.mark :] if k == kind]
    if kind != "scan":
        return [mask(side, raw) for raw in raws]
    # KNOWN: a scan frame is compared with its keys sorted, as
    # rust-server-parity.sh compares /api/tree: the launch source's `label`
    # comes before its `path` from the Bun server (launchSource in
    # src/core/scan.ts) and after it from canopy-server (Source in
    # canopy-core's types.rs).
    # KNOWN: and only a scan frame that lists other repos than the scan
    # before it is compared: the last one of a step that lists them. The Bun
    # server watches its root and rescans a moment after a folder appears in
    # it (scheduleRescan in src/server/index.ts), so a new seed is listed
    # twice, by the incubator's rescan and by the watcher's, in the order the
    # file system's events fix, and a later change inside a seed goes out as
    # a `repo` frame. canopy-server has no watcher: it rescans every 30
    # seconds, and so says the whole list again whenever its clock says so.
    # Neither the watcher nor the clock is the incubator's doing; the scan a
    # new seed is listed by is.
    # KNOWN: and each card in it is compared without its `status` and its
    # `lines`, for the reason a flow record's `before` is not compared: they
    # are the card as the server last read it. A stage that commits while the
    # watcher's rescan is under way shows the Bun server's card mid-commit.
    groups = []
    for raw in raws:
        frame = json.loads(raw)
        for card in frame.get("result", {}).get("repos", []):
            card.pop("status", None)
            card.pop("lines", None)
        ids = sorted(r.get("id", "") for r in frame.get("result", {}).get("repos", []))
        if ids != side.listed:
            side.listed = ids
            groups.append(frame)
        elif groups:
            groups[-1] = frame
    return [mask(side, json.dumps(g, sort_keys=True, separators=(",", ":"), ensure_ascii=False)) for g in groups]


def step(name, work, frames=True):
    """one numbered step: `work` drives both servers, then the answers, the
    frames and the state files of the two are compared"""
    global nstep, steps_ok
    nstep += 1
    problems.clear()
    for side in sides:
        hear(side)
        side.answers = []
        side.mark = len(side.frames)
    work()
    settle()
    bad = False
    told = []
    for side in sides:
        learn(side)
    b, r = sides
    if len(b.answers) != len(r.answers):
        bad = True
        print(f"  the servers were asked a different number of things: {len(b.answers)} and {len(r.answers)}")
    for (label, bc, bt, taken_back), (_, rc, rt, _) in zip(b.answers, r.answers):
        if taken_back:
            bt, rt = as_started(b, bt), as_started(r, rt)
        if differ(f"the answers to {label}", f"status {bc}\n{mask(b, bt)}", f"status {rc}\n{mask(r, rt)}"):
            bad = True
    told.append(f"{len(b.answers)} answers")
    if frames:
        n = 0
        for kind in KINDS:
            fb, fr = heard(b, kind), heard(r, kind)
            n += len(fb)
            if differ(f"the {kind} frames", "\n".join(fb), "\n".join(fr)):
                bad = True
        told.append(f"{n} frames")
    if differ("the state files", state(b), state(r)):
        bad = True
    for p in problems:
        bad = True
        print(f"  {p}")
    if bad:
        # every later step stands on this one, so the run ends here
        print(f"FAIL {nstep} {name}")
        print(f"incubator keeper steps same: {steps_ok} of {nstep}, stopped at the first that differs")
        sys.stdout.flush()
        sys.exit(1)
    else:
        steps_ok += 1
        print(f"ok {nstep} {name} ({', '.join(told)}, state files)")
    sys.stdout.flush()


# ---------- what the stand-in claude writes ----------


def plan(files):
    """the files the stand-in claude writes into the seed it runs in next"""
    shutil.rmtree(f"{S}/plan", ignore_errors=True)
    os.makedirs(f"{S}/plan/.canopy")
    for rel, text in files.items():
        with open(f"{S}/plan/.canopy/{rel}", "w") as f:
            f.write(text)


def hold(on):
    if on:
        open(f"{S}/hold", "w").close()
    elif os.path.exists(f"{S}/hold"):
        os.remove(f"{S}/hold")


def sprout(side, name):
    d = get(side, f"/api/incubator/one?id={{{name}}}")
    return d["sprout"] if d else {}


def flow_of(side, name):
    """the sprout's current stage flow"""
    s = sprout(side, name)
    fid = (s.get("flows") or [{}])[-1].get("flowId")
    return next((f for f in get(side, "/api/flows") or [] if f["id"] == fid), None)


def run_held(side, name):
    """the stage's run is started and waits in the stand-in, before its first word"""
    f = flow_of(side, name)
    if not f or f["status"] != "working":
        return False
    rid = f["steps"][f["current"]].get("runId")
    runs = get(side, "/api/runs") or []
    return any(r["id"] == rid and r["status"] == "working" for r in runs)


# ---------- the scratch roots and config dirs ----------

IMPROVEMENTS = {
    "entries": {
        "read-the-readme": {"key": "read-the-readme", "lesson": "Read the README before the code", "file": "scout", "from": [{"id": "sp_a", "title": "A", "at": 100}, {"id": "sp_b", "title": "B", "at": 200}]},
        "ask-less": {"key": "ask-less", "lesson": "Ask fewer questions", "from": [{"id": "sp_a", "title": "A", "at": 300}]},
        "old-news": {"key": "old-news", "lesson": "not yet", "from": [{"id": "sp_a", "title": "A", "at": 100}], "decided": {"accept": False, "at": 200, "count": 1}},
    }
}


def make_side(side):
    app = f"{side.root}/app"
    os.makedirs(app)
    os.makedirs(f"{side.cfg}/incubator")
    # the scratch repo is made with no one's own git config
    own = {**os.environ, "HOME": f"{S}/home", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}
    subprocess.run(["git", "init", "-q", "-b", "main", app], check=True, env=own)
    subprocess.run(["git", "-C", app, "commit", "-q", "--allow-empty", "-m", "first"], check=True, env=own)
    # never fetched: an extend pick's check reads the url, and the stand-in gh answers for it
    subprocess.run(["git", "-C", app, "remote", "add", "origin", "https://github.com/scratch/app.git"], check=True, env=own)
    with open(f"{side.cfg}/config.json", "w") as f:
        f.write('{"self":"scratch"}\n')
    with open(f"{side.cfg}/incubator/improvements.json", "w") as f:
        f.write(json.dumps(IMPROVEMENTS, indent=1) + "\n")


def ready(side, runner=True):
    st = get(side, "/api/incubator/stages")
    if not st or st.get("notKeeping") is not None:
        return False
    if runner and not st.get("isolated"):
        return False
    t = get(side, "/api/tree") or {}
    return any(r["id"] == "app" and r.get("status") for r in t.get("repos", []))


def start_all(extra, runner=True):
    for side in sides:
        if runner and not side.runner:
            start_runner(side)
        e = dict(extra)
        if runner:
            e["CANOPY_STAGE_SOCKET"] = side.sock
        start_server(side, e)
    until("the servers to keep their incubators", lambda s: ready(s, runner), 60)
    settle(1.0)
    for p in problems:
        sys.exit(f"FAIL: {p}")


def stop_all():
    for side in sides:
        stop_server(side)


# ---------- the steps ----------

for side in sides:
    make_side(side)
start_all({})


def before_any():
    call("stages", "GET", "/api/incubator/stages")
    call("list", "GET", "/api/incubator")
    call("advice", "GET", "/api/incubator/advice")
    call("one unknown", "GET", "/api/incubator/one?id=sp_ffffffffffff", expect=404)
    call("one malformed", "GET", "/api/incubator/one?id=nope", expect=404)
    call("one with no id", "GET", "/api/incubator/one", expect=404)


step("before any project", before_any)

PNG = b"\x89PNG\r\n\x1a\n" + b"\x00" * 16


def intake_refusals():
    call("a JSON body", "POST", "/api/incubator", body={"text": "x"}, expect=415)
    call("an empty form", "POST", "/api/incubator", form=[("text", " ")], expect=400)
    call("a form with no fields", "POST", "/api/incubator", form=[], expect=400)
    call("a form that is not one", "POST", "/api/incubator", raw="not a form", headers={"Content-Type": f"multipart/form-data; boundary={BOUNDARY}"}, expect=400)
    call("51 links", "POST", "/api/incubator", form=[("url" if i % 2 else "urls[]", f"https://example.com/{i}") for i in range(51)], expect=400)
    call("51 files", "POST", "/api/incubator", form=[("file" if i % 2 else "files[]", (f"n{i}.txt", "text/plain", b"x")) for i in range(51)], expect=400)
    call("a zip", "POST", "/api/incubator", form=[("file", ("a.zip", "application/zip", b"PK\x03\x04"))], expect=415)
    call("an empty file", "POST", "/api/incubator", form=[("file", ("empty.md", "text/markdown", b""))], expect=400)
    call("not a web link", "POST", "/api/incubator", form=[("url", "ftp://example.com/x")], expect=400)
    call("a repo canopy cannot clone", "POST", "/api/incubator", form=[("text", "x"), ("repo", "not a url")], expect=400)
    call("a file over 25 MB", "POST", "/api/incubator", form=[("file", ("big.png", "image/png", PNG + b"\x00" * (25 * 1024 * 1024)))], expect=413)
    declared("a declared length over the cap", "/api/incubator", 101 * 1024 * 1024 + 1, expect=413)
    call("the list after", "GET", "/api/incubator")


step("intake refusals", intake_refusals)


def created():
    hold(True)
    plan({})
    got = call(
        "create",
        "POST",
        "/api/incubator",
        form=[
            ("text", "A coin counter for the laundromat\n\nIt counts quarters by weight."),
            ("url", "https://example.com/coins"),
            ("file", ("notes.md", "text/markdown", b"# Notes\n\nThe scale reads grams.\n")),
        ],
        expect=201,
    )
    for side, (code, s) in zip(sides, got):
        if code == 201 and s:
            side.sprouts.append(s["id"])
            side.names["sp1"] = s["id"]
    until("clarify's run to start", lambda s: run_held(s, "sp1"))
    call("list", "GET", "/api/incubator")
    call("one", "GET", "/api/incubator/one?id={sp1}")
    call("stages", "GET", "/api/incubator/stages")


step("a project created", created)

QUESTIONS = [
    {"question": "How are the coins counted?", "header": "Counting", "options": [{"label": "By weight", "description": "a scale under the tray"}, "By eye"]},
    {"question": "Who empties the machine?"},
]
CLARIFY = {"intent.md": "# Intent\n\nCount the quarters a laundromat takes in a day.\n", "questions.json": json.dumps(QUESTIONS, indent=1) + "\n"}


def parked(name):
    return lambda s: sprout(s, name).get("status") == "parked"


def asks(name):
    return lambda s: len(sprout(s, name).get("questions") or []) > 0


def looks(name):
    """what a step shows of one project: its record, the flows and the list"""
    call("one", "GET", f"/api/incubator/one?id={{{name}}}")
    call("flows", "GET", "/api/flows")
    call("list", "GET", "/api/incubator")


def clarify_runs():
    plan(CLARIFY)
    hold(False)
    until("the project to ask its questions", asks("sp1"))
    looks("sp1")


step("clarify runs on the stand-in claude", clarify_runs)

REFUSED = {"kind": "new", "host": "vercel", "why": "Nothing out there counts by weight."}
PASSED = {"kind": "extend", "host": "vercel", "target": "app", "why": "The app already has the tray screen."}
RESEARCH = "# Research\n\nThree counters were looked at; none weighs the tray.\n"


def scout_files(pick):
    return {"research.md": RESEARCH, "pick.json": json.dumps(pick, indent=1) + "\n", "eval.md": "# Eval\n\nThe pick holds.\n"}


def post(label, path, name=None, **kw):
    """a write to one project, or to the id given"""
    ident = f"{{{name}}}" if name in ("sp1", "sp2", "sp3") else name
    call(label, "POST", path if name is None else f"{path}?id={ident}", **kw)


JSON = {"Content-Type": "application/json"}
ANSWERS = {"How are the coins counted?": "By weight", "Who empties the machine?": "The owner, each night."}


def answers():
    post("a body that is not an object", "/api/incubator/answer", "sp1", raw="[1]", headers=JSON, expect=400)
    post("a body that is not JSON", "/api/incubator/answer", "sp1", raw="{", headers=JSON, expect=400)
    post("answers that are not strings", "/api/incubator/answer", "sp1", body={"answers": {"How are the coins counted?": 1}}, expect=400)
    post("answers that are a list", "/api/incubator/answer", "sp1", body={"answers": ["By weight"]}, expect=400)
    post("no answers", "/api/incubator/answer", "sp1", body={}, expect=400)
    post("an unknown id", "/api/incubator/answer", "sp_ffffffffffff", body={"answers": {}}, expect=404)
    post("a malformed id", "/api/incubator/answer", "nope", body={"answers": {}}, expect=404)
    post("no id", "/api/incubator/answer", body={"answers": {}}, expect=404)
    hold(True)
    plan(scout_files(REFUSED))
    post("the answers", "/api/incubator/answer", "sp1", body={"answers": ANSWERS}, expect=200)
    until("scout's run to start", lambda s: run_held(s, "sp1"))
    post("a project with no open questions", "/api/incubator/answer", "sp1", body={"answers": {"How are the coins counted?": "By eye"}}, expect=409)
    looks("sp1")


step("answers and their refusals", answers)


def pick_refused():
    hold(False)
    until("scout to park on the pick its check refuses", parked("sp1"))
    looks("sp1")


step("a pick the incubator refuses", pick_refused)


def pick_passed():
    post("a choice that is neither", "/api/incubator/resume", "sp1", body={"choice": "again"}, expect=400)
    post("no choice", "/api/incubator/resume", "sp1", body={}, expect=400)
    post("a body that is not an object", "/api/incubator/resume", "sp1", raw="7", headers=JSON, expect=400)
    post("an unknown id", "/api/incubator/resume", "sp_ffffffffffff", body={"choice": "retry"}, expect=404)
    plan(scout_files(PASSED))
    post("retry", "/api/incubator/resume", "sp1", body={"choice": "retry"}, expect=200)
    until("scout to wait on its judge", lambda s: parked("sp1")(s) and "Eval" in (sprout(s, "sp1").get("parked") or ""))
    looks("sp1")


step("a pick the incubator passes, after a retry", pick_passed)

def create(name, form, label="create"):
    got = call(label, "POST", "/api/incubator", form=form, expect=201)
    for side, (code, s) in zip(sides, got):
        if code == 201 and s:
            side.sprouts.append(s["id"])
            side.names[name] = s["id"]
        else:
            # so the step's other requests can be written, and fail there
            side.names.setdefault(name, "sp_000000000000")


def retro_of(side, name):
    return sprout(side, name).get("retro") or {}


def retro_held(side, name):
    """the retro's run is started and waits in the stand-in"""
    r = retro_of(side, name)
    f = next((f for f in get(side, "/api/flows") or [] if f["id"] == r.get("flowId")), None)
    if r.get("state") != "running" or not f or f["status"] != "working":
        return False
    rid = f["steps"][f["current"]].get("runId")
    return any(x["id"] == rid and x["status"] == "working" for x in get(side, "/api/runs") or [])


def parked_again(name):
    """parked anew: at another moment than the park it has now"""
    was = {s.name: sprout(s, name).get("parkedAt") for s in sides}
    return lambda s: parked(name)(s) and sprout(s, name).get("parkedAt") != was[s.name]


def second_project():
    hold(False)
    plan(CLARIFY)
    create("sp2", [("text", "A tip jar for buskers\n\nIt sits on the pavement and takes coins.")])
    until("the second project to ask its questions", asks("sp2"))
    looks("sp2")


step("a second project, to its questions", second_project)


def more_input():
    post("a repo, given late", "/api/incubator/input", "sp2", form=[("text", "x"), ("repo", "https://github.com/scratch/app")], expect=400)
    post("an empty form", "/api/incubator/input", "sp2", form=[("text", "  ")], expect=400)
    post("a JSON body", "/api/incubator/input", "sp2", body={"text": "x"}, expect=415)
    post("an unknown id", "/api/incubator/input", "sp_ffffffffffff", form=[("text", "x")], expect=404)
    hold(True)
    post("more text and a file", "/api/incubator/input", "sp2", form=[("text", "It should also take cards."), ("file", ("sketch.txt", "text/plain", b"a jar with a slot\n"))], expect=200)
    until("clarify's run to start again", lambda s: run_held(s, "sp2"))
    looks("sp2")


step("more input, and a repo refused", more_input)


def clarify_again():
    hold(False)
    until("the second project to ask again", asks("sp2"))
    looks("sp2")


step("clarify again, on the new input", clarify_again)


def skipped():
    hold(True)
    plan(scout_files(REFUSED))
    post("skip", "/api/incubator/answer", "sp2", body={"skip": True}, expect=200)
    until("scout's run to start", lambda s: run_held(s, "sp2"))
    post("a resume of a project that is not parked", "/api/incubator/resume", "sp2", body={"choice": "retry"}, expect=409)
    looks("sp2")


step("the questions skipped", skipped)


def carried_on():
    hold(False)
    until("scout to park on its pick", parked("sp2"))
    post("continue", "/api/incubator/resume", "sp2", body={"choice": "continue"}, expect=200)
    until("scout to wait on its judge", lambda s: parked("sp2")(s) and "Eval" in (sprout(s, "sp2").get("parked") or ""))
    looks("sp2")


step("a refused pick carried on past its check", carried_on)

RETRO = {
    "retro.md": "# Retro\n\nThe pick came before the research was read.\n",
    "advice.json": json.dumps([{"key": "read-the-readme", "lesson": "Read the README before the code", "file": "scout"}, {"key": "weigh-first", "lesson": "Weigh the tray before counting"}], indent=1) + "\n",
}


def stopped():
    hold(True)
    plan(RETRO)
    post("an unknown id", "/api/incubator/stop", "sp_ffffffffffff", expect=404)
    post("stop", "/api/incubator/stop", "sp2", expect=200)
    until("the retro's run to start", lambda s: retro_held(s, "sp2"))
    post("a resume, once stopped", "/api/incubator/resume", "sp2", body={"choice": "continue"}, expect=409)
    post("more input, once stopped", "/api/incubator/input", "sp2", form=[("text", "one more thing")], expect=409)
    post("an answer, once stopped", "/api/incubator/answer", "sp2", body={"skip": True}, expect=409)
    looks("sp2")


step("a project stopped, and its retro started", stopped)


def folded(side):
    with open(f"{side.cfg}/incubator/improvements.json") as f:
        return "weigh-first" in f.read()


def retro_runs():
    hold(False)
    until("the retro to end and its advice to be folded in", lambda s: retro_of(s, "sp2").get("state") in ("done", "failed") and folded(s))
    post("stop again", "/api/incubator/stop", "sp2")
    looks("sp2")
    call("advice", "GET", "/api/incubator/advice")


step("the retro runs, and its advice is folded in", retro_runs)


def advice():
    call("a body that is not JSON", "POST", "/api/incubator/advice", raw="{", headers=JSON, expect=400)
    call("no accept", "POST", "/api/incubator/advice", body={"key": "read-the-readme"}, expect=400)
    call("a key that is no text", "POST", "/api/incubator/advice", body={"key": 7, "accept": False}, expect=400)
    call("an unknown key", "POST", "/api/incubator/advice", body={"key": "never-said", "accept": False}, expect=404)
    call("a key answered already", "POST", "/api/incubator/advice", body={"key": "old-news", "accept": False}, expect=404)
    call("a method it does not take", "DELETE", "/api/incubator/advice")
    call("no, to one on offer", "POST", "/api/incubator/advice", body={"key": "weigh-first", "accept": False}, expect=200)
    call("the offers after", "GET", "/api/incubator/advice")
    call("accept without a canopy checkout", "POST", "/api/incubator/advice", body={"key": "read-the-readme", "accept": True}, expect=409)
    call("the refused key stays on offer", "GET", "/api/incubator/advice")
    for side in sides:
        os.makedirs(f"{side.cfg}/workflows", exist_ok=True)
        shutil.copyfile(f"{here}/lib/workflows/scout.md", f"{side.cfg}/workflows/scout.md")
    try:
        replies = call("accept the user workflow", "POST", "/api/incubator/advice",
                       body={"key": "read-the-readme", "accept": True}, expect=200)
        for side, (_, reply) in zip(sides, replies):
            expected = {"kind": "file", "path": f"{side.cfg}/workflows/scout.md", "opened": False}
            if reply.get("accepted") != expected:
                problems.append(f"{side.name} did not return its user workflow: {reply}")
    finally:
        for side in sides:
            os.remove(f"{side.cfg}/workflows/scout.md")


step("advice: the offers, a no, and the refusals", advice)


def hand_off():
    post("no head", "/api/incubator/handoff", "sp1", body={"approve": True}, expect=400)
    post("an approve that is no yes or no", "/api/incubator/handoff", "sp1", body={"approve": "yes", "head": "abc"}, expect=400)
    post("a reason that is no text", "/api/incubator/handoff", "sp1", body={"approve": False, "head": "abc", "reason": 7}, expect=400)
    post("a body that is not JSON", "/api/incubator/handoff", "sp1", raw="{", headers=JSON, expect=400)
    post("no hand-off waiting", "/api/incubator/handoff", "sp1", body={"approve": True, "head": "abc"}, expect=409)
    post("a no, with none waiting", "/api/incubator/handoff", "sp1", body={"approve": False, "head": "abc", "reason": "not yet"}, expect=409)
    post("an unknown id", "/api/incubator/handoff", "sp_ffffffffffff", body={"approve": False, "head": "abc"}, expect=404)


step("a hand-off answered with none waiting", hand_off)


def dismissed():
    call("a project that is not stopped", "DELETE", "/api/incubator?id={sp1}", expect=409)
    call("an unknown id", "DELETE", "/api/incubator?id=sp_ffffffffffff", expect=404)
    call("no id", "DELETE", "/api/incubator", expect=404)
    call("the stopped project", "DELETE", "/api/incubator?id={sp2}", expect=200)
    call("it again", "DELETE", "/api/incubator?id={sp2}", expect=404)
    call("one, once gone", "GET", "/api/incubator/one?id={sp2}", expect=404)
    call("list", "GET", "/api/incubator")
    call("flows", "GET", "/api/flows")


step("a project dismissed", dismissed)


def after_start():
    call("flows", "GET", "/api/flows")
    call("fleets", "GET", "/api/fleets")
    call("list", "GET", "/api/incubator")
    call("one", "GET", "/api/incubator/one?id={sp1}")
    call("stages", "GET", "/api/incubator/stages")
    call("advice", "GET", "/api/incubator/advice")


def restarted():
    stop_all()
    start_all({})
    after_start()


# No frames here or at the starts below: what a server says while it starts
# reaches a stream or not as the stream connects.
step("both servers restarted on their records", restarted, frames=False)


def after_restart():
    again = parked_again("sp1")
    post("retry", "/api/incubator/resume", "sp1", body={"choice": "retry"}, expect=200)
    until("scout to wait on its judge again", again)
    looks("sp1")


step("a retry after the restart", after_restart)


def start_second(side):
    side.second_port = free_port()
    side.ports.append(side.second_port)
    log = open(f"{S}/{side.name}-second.log", "a")
    side.second = subprocess.Popen(side.command(side.second_port, side.root), env=side.env({}), stdout=log, stderr=log)
    note_pid(side.second.pid)
    end = time.time() + 60
    while time.time() < end:
        try:
            code, text = ask(side.second_port, "GET", "/api/incubator/stages", timeout=2)
            if code == 200 and "keeps it" in (json.loads(text).get("notKeeping") or ""):
                return
        except Exception:
            pass
        time.sleep(0.05)
    problems.append(f"{side.name}: the second server never said who keeps the incubator")


def second_server():
    for side in sides:
        start_second(side)
    call("stages", "GET", "/api/incubator/stages", second=True)
    call("list", "GET", "/api/incubator", second=True)
    call("one", "GET", "/api/incubator/one?id={sp1}", second=True)
    call("one unknown", "GET", "/api/incubator/one?id=sp_ffffffffffff", second=True, expect=404)
    call("advice", "GET", "/api/incubator/advice", second=True)
    call("a new project", "POST", "/api/incubator", form=[("text", "A bell for the door")], second=True, expect=503)
    call("a resume", "POST", "/api/incubator/resume?id={sp1}", body={"choice": "retry"}, second=True, expect=503)
    call("a stop", "POST", "/api/incubator/stop?id={sp1}", second=True, expect=503)
    call("more input", "POST", "/api/incubator/input?id={sp1}", form=[("text", "x")], second=True, expect=503)
    call("a dismissal", "DELETE", "/api/incubator?id={sp1}", second=True, expect=503)
    call("a no to advice", "POST", "/api/incubator/advice", body={"key": "read-the-readme", "accept": False}, second=True, expect=503)
    for side in sides:
        side.second.terminate()
        side.second.wait()
        side.second = None
    call("the keeper's list after", "GET", "/api/incubator")


step("a second server on the same config dir", second_server)


def stages_off():
    stop_all()
    for side in sides:
        stop_runner(side)
    start_all({}, runner=False)
    call("stages", "GET", "/api/incubator/stages")
    call("a new project, with nowhere to run its stages", "POST", "/api/incubator", form=[("text", "A bell for the door")], expect=409)
    call("list", "GET", "/api/incubator")


step("stages off: a new project is refused", stages_off, frames=False)


def queue_held():
    stop_all()
    start_all({"CANOPY_INCUBATOR_AUTOSTART": "0"}, runner=False)
    call("stages", "GET", "/api/incubator/stages")
    call("list", "GET", "/api/incubator")


step("stages off, restarted with the queue held", queue_held, frames=False)


def taken_queued():
    create("sp3", [("text", "A bell for the door\n\nIt rings when a customer comes in.")])
    # the seed is made whether or not the queue is held; only the first stage waits
    until("the project's seed to be made", lambda s: sprout(s, "sp3").get("prepared") is True and sprout(s, "sp3").get("status") == "queued")
    looks("sp3")


step("a project taken with the queue held stays queued", taken_queued)

stop_all()
for side in sides:
    stop_runner(side)

print(f"incubator keeper steps same: {steps_ok} of {nstep}")
