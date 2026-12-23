#!/usr/bin/env python3
"""Checks the AppImage itself, the file people get.

    bash app/scripts/linux-box.sh appimage

builds it and then runs this in the same container, once under an X server and once under a
Wayland one with no X server behind it. A release build has none of the hooks check-linux.py
drives a debug build with, so the app's one backend is a stand-in here: a page of this script's
own that calls the shell and posts what it got. The check covers what packing can break: the
web view, the keyring, the tray library, the sound plugins, notices, links, and the browser an
outside link opens in, which must not get the AppImage's own libraries.
"""

from __future__ import annotations

import http.server
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("check_linux", HERE / "check-linux.py")
assert spec and spec.loader
linux = importlib.util.module_from_spec(spec)
spec.loader.exec_module(linux)
check, failed = linux.check, linux.failed

PAGE = """<!doctype html><meta charset=utf-8><title>stand-in</title>
<body style="background:#1a7f5a;color:#fff;font:40px sans-serif"><p>the stand-in's page</p><script>
(async()=>{const tell=(k,v)=>fetch('/told',{method:'POST',body:JSON.stringify([k,v])});
const t=async(k,f)=>{try{await tell(k,{ok:true,v:await f()})}catch(e){await tell(k,{ok:false,e:String(e&&e.message||e)})}};
const call=(c,a)=>window.__TAURI__.core.invoke(c,a);const key='canopy.token.'+location.origin;
await tell('at',location.search);
if(location.search.includes('view=linked'))return;
await t('hello',async()=>{const v=await call('hello');return {platform:v.platform,vault:v.vault,kept:Object.keys(v.tokens).length}});
await t('kept',async()=>{await call('token_set',{key,value:'check-'+'value',from:'p'});const v=await call('hello');return v.tokens[key]==='check-'+'value'});
await t('count',()=>call('set_count',{count:2}));
await t('notify',()=>call('notify',{title:'from the page',body:'b',key:'k',path:'/?view=linked'}));
await t('save',()=>{const a=document.createElement('a');a.href=URL.createObjectURL(new Blob(['x'.repeat(10)]));a.download='from-appimage.txt';document.body.append(a);a.click()});
await t('hear',async()=>{const s=await navigator.mediaDevices.getUserMedia({audio:true});const c=new AudioContext();
 await Promise.race([new Promise(go=>addEventListener('keydown',()=>c.resume().then(go),{once:true})),new Promise(go=>setTimeout(go,6000))]);
 const n=c.createAnalyser();c.createMediaStreamSource(s).connect(n);const d=new Float32Array(n.fftSize);let top=0;
 for(let i=0;i<20&&top<0.05&&c.state==='running';i++){await new Promise(go=>setTimeout(go,100));n.getFloatTimeDomainData(d);top=Math.max(top,...d.map(Math.abs))}
 return {track:s.getAudioTracks()[0].readyState,top}});
await t('open',()=>{location.href='https://outside.example/a?b=1'})})()
</script>"""


class StandIn(http.server.BaseHTTPRequestHandler):
    told: list[list] = []

    def do_GET(self) -> None:
        body = PAGE.encode() if self.path.startswith("/?") or self.path == "/" else b"{}"
        self.send_response(200)
        self.send_header("Content-Type", "text/html" if body[:1] == b"<" else "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        StandIn.told.append(json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0))))
        self.send_response(204)
        self.end_headers()

    def log_message(self, format: str, *args: object) -> None:
        pass


def told(key: str, timeout: float = 20):
    end = time.time() + timeout
    while time.time() < end:
        for name, value in StandIn.told:
            if name == key:
                return value
        time.sleep(0.1)
    return None


def main() -> int:
    image, kind = Path(sys.argv[1]).resolve(), sys.argv[2]
    work = Path(tempfile.mkdtemp(prefix=f"canopy-appimage-{kind}-"))
    desk = linux.Desktop(work)
    parts: list = []
    app = None
    out = open(work / "app.out", "w+")
    try:
        if kind == "wayland":
            os.environ.pop("DISPLAY")
            os.environ.pop("GDK_BACKEND")
            desk.start("weston", "--backend=headless-backend.so", "--socket=check-wl", "--width=1440", "--height=960", "--idle-time=0")
            end = time.time() + 10
            while time.time() < end and not (Path(os.environ["XDG_RUNTIME_DIR"]) / "check-wl").exists():
                time.sleep(0.1)
            os.environ["WAYLAND_DISPLAY"] = "check-wl"
        tray, notes = linux.Part("tray"), linux.Part("notices")
        parts += [tray, notes]
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"http://127.0.0.1:{server.server_address[1]}"
        home = Path(os.environ["HOME"])
        config = home / ".config/ca.beric.canopy"
        config.mkdir(parents=True)
        (config / "config.json").write_text(json.dumps({"backends": [origin]}))
        # The browser: it writes down what it was asked to open and what it was given.
        browser = work / "browser"
        browser.write_text(f'#!/bin/sh\necho "$1" > {work}/opened.new\nenv > {work}/opened.env\nmv {work}/opened.new {work}/opened\n')
        browser.chmod(0o755)
        os.environ["BROWSER"] = str(browser)
        app = subprocess.Popen([str(image)], stdout=out, stderr=subprocess.STDOUT, cwd=home)

        hello = told("hello", 40)
        check(bool(hello) and hello["ok"] and hello["v"]["vault"] == "ok", "the AppImage opens its backend, and hello is answered", hello)
        check((told("kept") or {}).get("v") is True, "the keyring keeps a sign-in", told("kept", 1))
        check(tray.line(r"^ITEM ", 0, 10) is not None, "its icon is in the tray")
        time.sleep(0.5)
        rows = tray.menu()
        check(rows[:1] == ["Show canopy (2 waiting)"], "with the count in the menu", rows)
        note = notes.notice("from the page")
        check(note is not None, "a notice shows", told("notify", 1))
        saved = notes.notice("Saved from-appimage.txt")
        check(saved is not None and (home / "Downloads/from-appimage.txt").exists(), "a file lands in Downloads", told("save", 1))
        if kind == "x11":
            # A page may start sound only after a press on it, and only X lets this script press.
            time.sleep(0.5)
            linux.keys("F9")
        mic = (told("hear", 15) or {}).get("v") or {}
        check(mic.get("track") == "live" and (kind != "x11" or mic["top"] > 0.05), "the page hears the microphone" if kind == "x11" else "the page gets the microphone", mic)
        end = time.time() + 15
        while time.time() < end and not (work / "opened").exists():
            time.sleep(0.1)
        there = (work / "opened").exists()
        check(there and (work / "opened").read_text().strip() == "https://outside.example/a?b=1", "an outside link opens in the browser", told("open", 1))
        env = (work / "opened.env").read_text() if there else ""
        inside = sorted({line.split("=", 1)[0] for line in env.splitlines() if "squashfs" in line or "appimage_extracted" in line or "/.mount_" in line})
        check(there and not inside, "and the browser gets none of the AppImage's own paths", inside)
        if kind == "x11":
            picture = work / "screen.png"
            green, end = "0", time.time() + 10
            while float(green or 0) < 0.3 and time.time() < end:
                subprocess.run(["import", "-window", "root", str(picture)], check=False, capture_output=True)
                green = subprocess.run(["convert", str(picture), "-fuzz", "3%", "-fill", "black", "+opaque", "#1a7f5a", "-fill", "white", "-opaque", "#1a7f5a", "-format", "%[fx:mean]", "info:"], capture_output=True, text=True, check=False).stdout
            if os.environ.get("CANOPY_CHECK_SHOTS"):
                shutil.copy(picture, Path(os.environ["CANOPY_CHECK_SHOTS"]) / "appimage.png")
            check(float(green or 0) > 0.3, "the page is on the screen", green)
        handler = home / ".local/share/applications/canopy-app-handler.desktop"
        check(handler.exists() and f"\nExec={image} %u\n" in handler.read_text(), "the AppImage takes canopy:// links under its own path")
        StandIn.told.clear()
        subprocess.run(["xdg-open", linux.link_of(origin, "/?view=linked")], capture_output=True, timeout=30, check=False)
        check(told("at", 15) == "?view=linked", "and a link reaches the app that runs", StandIn.told)
        tray.order("pick Quit canopy")
        try:
            code = app.wait(10)
        except subprocess.TimeoutExpired:
            code = None
        check(code == 0, "quit ends it", code)
    finally:
        if app and app.poll() is None:
            app.kill()
        for part in parts:
            part.stop()
        desk.stop()
        if failed:
            out.seek(0)
            print("the app's output:\n" + out.read()[-3000:])
    print(f"{'NOT GOOD' if failed else 'GOOD'}: the AppImage under {kind}", flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
