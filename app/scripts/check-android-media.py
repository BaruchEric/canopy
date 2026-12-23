#!/usr/bin/env python3
"""Checks what the Android app does with the phone's microphone, camera and files, on canopy's
own emulator and on nothing else. About a minute and a half. check-android-emulator.py is the main check,
and its header says what to build first. Never run two checks on the emulator at once.

    python3 app/scripts/check-android-media.py [--keep]

It signs the debug app in to one scratch server and then acts as a person does, by touch: the
microphone refused and then allowed, with a recording that holds sound data; a file picked in
Android's own picker, and the picker left without one; a photo taken in the emulator's camera
app; a picture pasted from the clipboard; a file saved with the page's own download button, one
that goes over in several parts, and a name that is taken; and the system's bars in the colors
of the page through each theme and on the backends screen.
"""

from __future__ import annotations

import importlib.util
import json
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("check_android_emulator", HERE / "check-android-emulator.py")
assert _spec and _spec.loader
emu = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(emu)
mac, adb, shell, check, until_true = emu.mac, emu.adb, emu.shell, emu.check, emu.until_true

DOWNLOADS = "/sdcard/Download"
PICKED = "canopy-check-pick.txt"
SAVED = "canopy-check-parts.bin"
RECORD = (
    "(async()=>{const s=await navigator.mediaDevices.getUserMedia({audio:true});"
    "const r=new MediaRecorder(s);let n=0;r.ondataavailable=e=>{n+=e.data.size};r.start();"
    "await new Promise(y=>setTimeout(y,1000));await new Promise(y=>{r.onstop=y;r.stop()});"
    "const t=s.getAudioTracks()[0];const was=t.readyState;t.stop();return {track:was,bytes:n}})()"
)
# Buttons and tabs a person can see, by the words on them.
SEEN = "[...document.querySelectorAll('button,[role=tab],[role=radio],[role=treeitem]')].filter(b=>b.offsetParent)"


def press(phone, words: str, timeout: float = 10) -> bool:
    """Presses the first button on the page whose words start with these, once it is there."""
    found = f"{SEEN}.find(b=>(b.getAttribute('aria-label')||b.textContent).trim().startsWith({json.dumps(words)}))"
    if not phone.until("main", found, timeout):
        return False
    phone.ask(f"eval main {found}?.click()")
    return True


def tap_desc(words: str, timeout: float = 10) -> bool:
    """Taps what a screen reader calls this, for a button with a picture and no text."""
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        dump = adb("exec-out", "uiautomator", "dump", "/dev/tty").stdout
        found = re.search(rf'content-desc="{re.escape(words)}"[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"', dump)
        if found:
            left, top, right, bottom = map(int, found.groups())
            shell(f"input tap {(left + right) // 2} {(top + bottom) // 2}")
            return True
        time.sleep(0.4)
    return False


def touch(phone, make: str) -> None:
    """Puts one element over the middle of the page and taps it. The page's own click() is no
    person's press, and a web view opens no picker for it. `make` makes `el`."""
    phone.value(
        "main",
        f"(()=>{{document.getElementById('touch-probe')?.remove();{make}el.id='touch-probe';"
        "el.style.cssText='position:fixed;left:5%;top:25%;width:90%;height:35%;z-index:99999';document.body.append(el);return 'true'})()",
    )
    time.sleep(0.4)
    size = re.search(r"(\d+)x(\d+)", shell("wm size"))
    assert size
    shell(f"input tap {int(size.group(1)) // 2} {int(size.group(2)) * 45 // 100}")


def field(phone, more: str = "") -> None:
    touch(
        phone,
        "const el=document.createElement('input');el.type='file';window.__got=null;window.__left=0;"
        "el.oncancel=()=>{window.__left++};"
        "el.onchange=async()=>{window.__got=await Promise.all([...el.files].map(async f=>({name:f.name,size:f.size,type:f.type,read:(await f.arrayBuffer()).byteLength})))};" + more,
    )


def got(phone):
    phone.until("main", "window.__got", 10)
    return phone.value("main", "JSON.stringify(window.__got)")


def bars() -> dict[str, object]:
    """The color behind the status bar and behind the navigation bar, and whether the status
    bar's icons are light, off a picture of the screen."""
    raw = subprocess.run([emu.adb_path(), "-s", emu.SERIAL, "exec-out", "screencap"], capture_output=True, timeout=60, check=False).stdout
    width, height = struct.unpack("<II", raw[:8])
    at = len(raw) - width * height * 4

    def pixel(x: int, y: int) -> tuple[int, ...]:
        start = at + (y * width + x) * 4
        return tuple(raw[start : start + 3])

    top, foot = pixel(width // 2, 8), pixel(20, height - 5)
    row = [sum(pixel(x, y)) for y in range(20, 100, 4) for x in range(0, width, 3)]
    return {"top": top, "foot": foot, "light icons": max(row) - sum(top) > sum(top) - min(row)}


def bars_are(color: tuple[int, int, int], light_icons: bool) -> bool:
    return until_true(lambda: bars() == {"top": color, "foot": color, "light icons": light_icons}, 8)


LIGHT, DARK = (0xFA, 0xFB, 0xF8), (0x12, 0x1A, 0x14)


def index() -> None:
    """Has the media store read Downloads again. A file put there or taken away over adb is
    news to it only then, and its picker lists what the store knows."""
    shell(f"content call --uri content://media --method scan_file --arg {DOWNLOADS}")


def clean() -> None:
    shell(f"rm -f {DOWNLOADS}/canopy-check-* {DOWNLOADS}/README.md '{DOWNLOADS}/README (1).md'")
    index()


def main() -> int:
    keep = "--keep" in sys.argv[1:]
    emu.preflight()
    work = Path(tempfile.mkdtemp(prefix="canopy-android-media-"))
    port = mac.free_port()
    a = f"http://127.0.0.1:{port}"
    phone = server = None
    try:
        server = mac.Server(work, "a", [a], port)
        code = server.code()
        adb("reverse", f"tcp:{port}", f"tcp:{port}")
        installed = adb("install", "-r", str(emu.APK), timeout=300)
        if "Success" not in installed.stdout:
            raise SystemExit(f"the APK did not install on {emu.SERIAL}:\n{installed.stdout}{installed.stderr}")
        adb("shell", "pm", "clear", emu.PACKAGE)
        shell("cmd uimode night no")
        clean()
        shell(f"echo 'hello from the check' > {DOWNLOADS}/{PICKED}")
        index()
        phone = emu.Phone()
        phone.start()
        phone.setup("first-run")
        emu.connect(phone, a.removeprefix("http://"))
        check(mac.on(phone, a) and mac.sign_in(phone, "main", code), "the app is signed in to a backend")

        # The microphone. Android's prompt comes with the first press.
        phone.ask(f"eval main {RECORD}.then(v=>window.__rec=v,e=>window.__rec=e.name)")
        check(phone.tap("Don’t allow"), "a page that asks for the microphone raises Android's prompt", phone.screen())
        phone.until("main", "window.__rec", 10)
        said = phone.value("main", "JSON.stringify(window.__rec)")
        check(said == "NotAllowedError", "a refusal reaches the page as one", said)
        phone.ask(f"eval main (window.__rec=null,{RECORD}.then(v=>window.__rec=v,e=>window.__rec=e.name))")
        check(phone.tap("While using the app"), "the next press asks again", phone.screen())
        phone.until("main", "window.__rec", 10)
        said = phone.value("main", "JSON.stringify(window.__rec)")
        check(isinstance(said, dict) and said["track"] == "live" and said["bytes"] > 500, "and once it is allowed the page records", said)

        # The file picker.
        field(phone, "el.multiple=true;")
        check(until_true(lambda: "documentsui" in emu.front(), 10), "a file field opens Android's picker", emu.front())
        phone.key(4)
        check(phone.until("main", "window.__left===1", 10), "leaving it tells the page that nothing was picked")
        field(phone, "el.multiple=true;")
        if not check(phone.tap(PICKED, still=True), "it opens again after that, and lists a file in Downloads", phone.screen()):
            phone.key(4)
        files = got(phone)
        check(files == [{"name": PICKED, "size": 21, "type": "text/plain", "read": 21}], "the page gets the picked file by its name, and can read it", files)

        # The camera.
        field(phone, "el.accept='image/*';el.capture='environment';")
        check(until_true(lambda: "camera2" in emu.front(), 10), "a photo field opens the camera app, not the picker", emu.front())
        shot = tap_desc("Shutter") and tap_desc("Done", 15)
        files = got(phone) if shot else None
        check(bool(files) and files[0]["type"] == "image/jpeg" and files[0]["read"] > 1000, "and the photo taken there reaches the page", files or phone.screen())

        # A picture from the clipboard.
        touch(
            phone,
            "const el=document.createElement('button');window.__put=null;el.onclick=async()=>{const k=document.createElement('canvas');k.width=k.height=8;"
            "const b=await new Promise(r=>k.toBlob(r));window.__put=await navigator.clipboard.write([new ClipboardItem({'image/png':b})]).then(()=>'ok',String)};",
        )
        check(phone.until("main", "window.__put==='ok'", 10), "the page puts a picture on the clipboard", phone.value("main", "JSON.stringify(window.__put)"))
        touch(phone, "const el=document.createElement('textarea');window.__paste=null;el.onpaste=e=>{window.__paste=[...e.clipboardData.files].map(f=>[f.type,f.size>0])};")
        phone.until("main", "document.activeElement?.id==='touch-probe'", 5)
        phone.key(279)
        phone.until("main", "window.__paste", 10)
        pasted = phone.value("main", "JSON.stringify(window.__paste)")
        check(pasted == [["image/png", True]], "a pasted picture reaches the page as a file", pasted)
        phone.key(4)  # puts the keyboard away
        phone.ask("eval main document.getElementById('touch-probe')?.remove()")

        # Saving a file, with the page's own button and in parts.
        shell("input tap 600 580")
        pressed = all(press(phone, words) for words in ("show more", "files", "≡README.md", "download"))
        there = until_true(lambda: shell(f"cat {DOWNLOADS}/README.md 2>/dev/null").strip() == "# repo", 10)
        check(pressed and there, "the download button of a repo's file puts it in Downloads", {"pressed": pressed, "there": shell(f"ls {DOWNLOADS}").split()})
        press(phone, "download")
        check(until_true(lambda: "README (1).md" in shell(f"ls {DOWNLOADS}"), 10), "a second one gets a number and leaves the first alone", shell(f"ls {DOWNLOADS}").split("\n"))
        save = f"{emu.INVOKE}('save_part',"
        wrote = phone.call(
            "main",
            f"(async()=>{{const part=btoa('0123456789'.repeat(150000));let id=null;for(let n=0;n<4;n++)id=await {save}{{id,name:'{SAVED}',part,last:n===3}});return typeof id}})()",
        )
        size = shell(f"stat -c %s {DOWNLOADS}/{SAVED}").strip()
        check(wrote == {"ok": True, "v": "string"} and size == "6000000", "a file that goes over in four parts arrives whole", {"wrote": wrote, "size": size})
        bad = phone.call("main", f"{save}{{id:'none',name:'canopy-check-none',part:'',last:true}})")
        check(bad.get("ok") is False and "canopy-check-none" not in shell(f"ls {DOWNLOADS}"), "a part of a file nobody began is refused", bad)

        # The system's bars.
        press(phone, "Settings")
        press(phone, "look")
        check(bars_are(LIGHT, False), "on a light system the bars are the page's light color with dark icons", bars())
        press(phone, "dark")
        check(bars_are(DARK, True), "a page set to dark takes the bars with it", bars())
        phone.call("main", f"{emu.INVOKE}('show_backends')")
        phone.setup("manage")
        check(bars_are(LIGHT, False), "the backends screen follows the system", bars())
        shell("cmd uimode night yes")
        check(bars_are(DARK, True), "also when the system goes dark while it is up", bars())
        phone.key(4)
        mac.on(phone, a)
        phone.until("main", "document.querySelector('.app')", 30)
        press(phone, "Settings")
        press(phone, "look")
        press(phone, "light")
        check(bars_are(LIGHT, False), "a page set to light keeps light bars on a dark system", bars())
        press(phone, "system")
        check(bars_are(DARK, True), "and one that follows the system goes dark with it", bars())

        check("panicked" not in phone.output(), "no panic")
    finally:
        shell("cmd uimode night no")
        clean()
        if phone is not None:
            if mac.failed:
                phone.shot(work / "last.png")
            phone.force_stop()
            phone.stop()
        adb("reverse", "--remove", f"tcp:{port}")
        if server is not None:
            server.stop()
        if mac.failed or keep:
            print(f"kept {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)
    print(f"{'FAIL' if mac.failed else 'PASS'} {len(mac.passed)} of {len(mac.passed) + len(mac.failed)} checks passed", flush=True)
    return 1 if mac.failed else 0


if __name__ == "__main__":
    sys.exit(main())
