"""Local CLI server fixtures shared by the Rust parity comparisons."""
import contextlib
import json
from http.client import HTTPConnection
from threading import Thread
from urllib.parse import urlsplit
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

ROOT = Path(__file__).resolve().parents[1]
HTTP = build_opener(ProxyHandler({}))


def run(argv, env, cwd, check=True):
    return subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True,
                          timeout=60, check=check)


def git(cwd, env, *args):
    return run(["git", *args], env, cwd).stdout.strip()


def ask(origin, method, path, data=None, status=200, *, content_type=None):
    body = data if isinstance(data, bytes) or data is None else json.dumps(data).encode()
    request = Request(origin + path, method=method, data=body,
                      headers={"Content-Type": "application/json"})
    try:
        response = HTTP.open(request, timeout=8)
    except HTTPError as err:
        response = err
    with response:
        body = response.read()
        assert response.status == status, (method, path, response.status, body)
        if content_type is not None:
            assert response.headers.get("Content-Type") == content_type, (method, path, response.headers)
        return json.loads(body)


def until(check, description, *, timeout=15):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        result = check()
        if result:
            return result
        time.sleep(.05)
    raise AssertionError(f"timed out waiting for {description}")


@contextlib.contextmanager
def server(cli, env, root, *, startup_timeout=15):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    assert port != 7850
    origin = f"http://127.0.0.1:{port}"
    with tempfile.TemporaryFile(mode="w+") as log:
        process = subprocess.Popen([*cli, "ui", str(root), "--port", str(port), "--no-open"],
                                   env=env, cwd=ROOT, stdout=log, stderr=log)
        try:
            def ready():
                if process.poll() is not None:
                    log.seek(0)
                    raise RuntimeError(log.read())
                try:
                    return ask(origin, "GET", "/api/about")
                except OSError:
                    return None
            try:
                until(ready, "server startup", timeout=startup_timeout)
            except AssertionError as err:
                log.seek(0)
                raise AssertionError(f"{err}\n{log.read()[-2000:]}") from err
            yield origin
        finally:
            process.terminate()
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


@contextlib.contextmanager
def events(origin):
    port = urlsplit(origin).port
    connection = HTTPConnection("127.0.0.1",port,timeout=20)
    connection.request("GET","/api/events")
    response = connection.getresponse()
    assert response.status == 200
    frames = []
    def listen():
        try:
            for line in response:
                if line.startswith(b"data: "):
                    frames.append(json.loads(line[6:]))
        except (OSError, ValueError):
            pass
    listener = Thread(target=listen,daemon=True)
    listener.start()
    try:
        yield frames
    finally:
        if connection.sock:
            connection.sock.shutdown(socket.SHUT_RDWR)
        listener.join(2)
        response.close()
        connection.close()
