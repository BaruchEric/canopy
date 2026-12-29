# FR-093 · The Linux app

Started 2026-12-23. [Scope](../specs/2026-12-19-native-apps-design.md), phase 5: the Linux app on the GPD, as an AppImage.

The GPD was off the network that day, so the app was built and checked on the mini, in a container with a desktop of its own. Nothing ran on the mini's own desktop, keyring or canopy checkout. The pass on the GPD stays an open box below.

## The box

- `bash app/scripts/linux-box.sh build` copies this checkout to the mini (`CANOPY_LINUX_HOST` names another machine, or `here`), builds the image from `app/linux/Dockerfile` and, in it, the debug app and the scratch server.
- `test` runs cargo fmt, test and clippy there. A Mac never compiles `linux.rs`, so a change to the shell needs this run beside the Mac's.
- `check` runs `check-linux.py`, and the sign-in at a gate beside it. `appimage` builds the release AppImage with `release-linux.sh`, runs `check-linux-appimage.py` on that file and copies it to `app/linux/out`.
- The image is Debian 12, the oldest system whose WebKitGTK still gets updates, because an AppImage needs its build machine's glibc or a newer one. Ubuntu 24.04 and Debian 13 were tried for the recording below. Ubuntu's is as broken, and Debian 13 would drop every system older than glibc 2.41.

## Built and checked in the box, 2026-12-23

- [x] The shell builds for Linux from the same crate. `linux.rs` has what only Linux needs (docs/architecture.md, "Native apps").
- [x] A page's only way to the shell is Tauri's protocol. A frame from another origin gets no answer there and no microphone, and a page that is leaving for another backend never reads that backend's sign-in.
- [x] The sign-in is in the Secret Service, comes back after a restart, and is in neither the page's storage nor the app's output. With no keyring the page says so.
- [x] Popouts, blank ones too, and the ones their page closes.
- [x] Notices, a newer one in an older one's place, and a click that brings the window back on the notice's item.
- [x] The tray icon, its menu with the count, and a closed window: with a tray the app runs on, with none it ends.
- [x] `canopy://` links through `xdg-open`, to the app that runs, and the sign-in at a gate, against the stand-in gate.
- [x] Files saved to Downloads, dictation from the press on a field's mic to the words in the field (with a stand-in speech model), and the zoom keys.
- [x] Every check passed on that day's last code: 83 on the debug app in about a minute, and 13 under X11 and 12 under Wayland on the AppImage itself (167 MB). The Mac app's two checks passed again on the same code, 62 and 27. The AppImage passed once more under X11 mounted through FUSE, as a person starts it; the script starts it unpacked. Under Wayland the check covers what the page can do and never looks at the picture.

## What the check found

- wry named a call by the window's address, which is the next page's during a navigation. The message handler it came through is gone.
- Tauri gives up its protocol for good after one failed call, and a navigation makes calls fail. Such a call is sent again now.
- `xdg-open` cannot read the desktop file the deep-link plugin writes. The app writes its own.
- Every window picked a name of its own for a download, so a file came out as `name (2).txt`.
- A popout stayed on the screen after its page closed it.
- WebKitGTK's `MediaRecorder` gives an empty clip in 2.50 and 2.52, so dictation would have heard nothing. The page records a WAV itself in the Linux app (`ui/src/wavrecorder.ts`).
- The AppImage handed its own library folders to the browser it opened. It starts the browser without them now.

## Open

- [ ] **The GPD.** Start the AppImage under Omarchy on it: the window on Wayland with its graphics chip, the bar's tray icon, a notice from its own bar, a sign-in in its keyring after a reboot, dictation with its microphone, and a sign-in at the gate, which comes back through a `canopy://` link from its browser.
- [x] **A release.** Published on 2026-12-29 as `app-v0.4.0`, the latest release, with the APK beside it. Eric said yes on 2026-12-23 to publishing it after the pass on the GPD, and on 2026-12-28 to publishing it before that pass, since the published Android 0.3.0 still crashed when opened again after the back key. The AppImage passed 13 under X11 and 12 under Wayland in the container, and the signed APK 17 of 17 on the emulator, again on the day it went out and against that day's page. The files anyone can download hash to the values in the release notes, which also say the Linux app has not been tried on a laptop's own desktop. The GPD box above stays open.
- [ ] **Updates.** The AppImage does not update itself. Tauri's updater comes with phase 2's signing keys.
- [ ] **arm64.** The AppImage is for x86-64.
- Live voice calls stay out: WebKitGTK has no WebRTC, and the page says so.
