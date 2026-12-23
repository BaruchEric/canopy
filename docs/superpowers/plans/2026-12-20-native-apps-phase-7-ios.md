# FR-093 · The iOS app

Started 2026-12-20, ahead of its turn, on a simulator. [Scope](../specs/2026-12-19-native-apps-design.md), phase 7.

Eric said on 2026-12-20 to use emulators for the moment. Until he says otherwise, no step here touches a real iPhone or iPad: every simctl call names a simulator of canopy's own, `canopy-check`, `canopy-check-27` or `canopy-check-duo`, by its UDID, and nothing calls `devicectl`. The pass on a real device stays an open box below.

## The simulator

- `canopy-check` is an iPhone 16 on iOS 26.5, made from a runtime already on the Mac. `bash app/scripts/ios-simulator.sh start` makes it when it is missing and boots it with no window, `stop` shuts it down, `udid` prints its UDID, and `simctl <subcommand> [args]` runs `xcrun simctl` on it.
- `canopy-check-27` is an iPhone 16 on iOS 27.0. `CANOPY_IOS_SIMULATOR=iphone27` in front of the script or a check picks it.
- `canopy-check-duo` is an iPhone Duo on iOS 27.1. `CANOPY_IOS_SIMULATOR=duo` in front of the script or a check picks it. It is a second device because iOS 27.1 runs on the iPhone Duo and on no other (`restrictedToDeviceTypes` in the runtime's profile), so the iPhone 16 cannot move to it. Run one check at a time.
- `bash app/scripts/ios-simulator.sh build` builds the debug app with `bunx tauri ios build --debug --target aarch64-sim --no-sign`. The Tauri CLI needs the simulator runtime of Xcode's own SDK version, which is iOS 27.1 for Xcode 27.1. Until that was installed on 2026-12-23, the script ran cargo and xcodebuild by hand. A new Xcode needs its own runtime: `xcodebuild -downloadPlatform iOS`, about 8 GB.
- The iOS project is `app/src-tauri/gen/apple`, made by `cd app && bunx tauri ios init --ci --skip-targets-install` and not checked in, since nothing in it is edited by hand. init needs `xcodegen` (`brew install xcodegen`) and the Rust target `aarch64-apple-ios-sim`.
- `approve-links` marks `canopy://` as approved for the app in the simulator's own plist, so `simctl openurl` hands a link over without the system asking "Open in canopy?".
- The simulator shares the Mac's network, so the app reaches a server on the Mac at its loopback address and at the Mac's tailnet name.

## Built and checked on the simulator, 2026-12-20

- [x] The shell builds for iOS from the same crate, with the one-window code a phone shares with Android (`cfg(mobile)`). The app's own pages are at `tauri://localhost`.
- [x] An http backend reaches the shell over Tauri's own protocol, as on the Mac.
- [x] An https backend reaches it through the frame answers of `frame.m`, which `build.rs` now compiles for iOS too. `main` gets the handlers in the turn of the main thread that builds it, also when it starts on the setup screen.
- [x] A phone's shell keeps no tokens and offers a page `hello` and `show_backends`. Tauri's grant holds a page to those on its own protocol, and `bridge::framed` holds a frame to them: `token_set` through `canopyCall` is refused in words.
- [x] The swipe from the screen's edge goes back, since an iPhone has no back key (`phone.m`). The check stands in for it with `history.back()`.
- [x] The page stops at the status bar and at the home indicator with no inset code, and the strips beyond it take the page's `theme-color`, light or dark (`phone.m`).
- [x] `canopy://open` links, to a running app and to one that is not, and a refused link.
- [x] `python3 app/scripts/check-ios-simulator.py` drives all of it: 39 of 39 on 2026-12-20.

## Built and checked on the simulator, 2026-12-21

- [x] Notifications through the Mac's own `notes.m`, for http and https backends, while iOS still runs the page. A background task (`phone.m`) makes that about 30 seconds after the person leaves, where it was about 5.
- [x] A tap on a notice opens its item: with the page still there, with another backend's page in the window, and after the app was stopped.
- [x] The waiting count on the app's icon. It goes through the notification centre, because the call Tauri makes takes every notice out of the list when the count is 0.
- [x] canopy's own icon in place of Tauri's. The notification list on the simulator still showed the old one from its cache.
- [x] `ios-simulator.sh touch` presses the system's prompt, notices and home button for the check.
- [x] Removing a backend clears what its page kept, its sign-in included, and leaves another backend on the same host signed in.
- [x] `python3 app/scripts/check-ios-simulator.py`: 57 of 57 on 2026-12-21.

## Checked on the simulator, 2026-12-22

- [x] The sign-in at the edge gate (docs/architecture.md, "Signing in at a gate"): `python3 app/scripts/check-gate-sign-in.py --simulator`, 27 of 27. It includes a real link from the system with the app off the screen, and the session after a stop and a start.
- [x] A file the page saves: the system's sheet asks where to put it (docs/architecture.md, "Native apps"). Until then WebKit dropped it, because the shell had no handler. `check-ios-simulator.py` saves one and cancels one, from an http and from an https page: 67 of 67.

## Built and checked on the simulator, 2026-12-23

- [x] The simulator build goes through the Tauri CLI, now that the iOS 27.1 runtime is installed (Eric said yes that day). Built twice from a project made fresh with `tauri ios init`. The first, built with the bare CLI command, came out with no `canopy://` scheme, because cargo had the deep-link plugin's output cached; `ios-simulator.sh build` cleans that output and then reads the scheme from the built app. `check-ios-simulator.py` 67 of 67 and `check-gate-sign-in.py --simulator` 27 of 27, on iOS 26.5.

- [x] A pass on iOS 27.1, on the iPhone Duo's smaller screen (466 by 678 points, where the clock and the network sit in a strip at the right and the page gets 382 by 644): `check-ios-simulator.py` 67 of 67 and `check-gate-sign-in.py --simulator` 27 of 27. The app needed no change. The touch test did: the home button does nothing on that simulator, its notice list opens as a count that a pull up unfolds, and its home screen calls no icon hittable. Both checks pass again on the iPhone 16.

- [x] A pass on iOS 27.0, on an iPhone 16 (Eric said yes to that runtime): `check-ios-simulator.py` 67 of 67 and `check-gate-sign-in.py --simulator` 27 of 27. The first run, minutes after the simulator was made, got 56, all from one slow answer (the open box on it is below).

## Open

- [ ] iOS can be slow to say whether notifications are allowed. The app waits 2 seconds and then answers denied, and the page takes that as refused. On 2026-12-23 a simulator on its first boot took over a minute and a half. Not seen on a device that had been up for a while.
- [ ] The iPhone Duo unfolded (669 by 951 points), and a fold while the app runs. simctl and the UI test have no way to unfold it that was found on 2026-12-23.
- [ ] Push with the app closed, through APNs. It needs the Apple Developer Program membership that phase 2 also waits for.
- [ ] Signing, a provisioning profile and a build for a real device.
- [ ] The token in the Keychain instead of the web view's storage, if the first version's rule changes.
- [ ] An address outside the backend, the keyboard over the message box, the microphone, the file picker and a paste of a picture. None is checked on the simulator yet.
- [ ] An iPad's screen, and the app in Split View.
- [ ] The real swipe, by a person. A swipe drawn by a UI test does not go back in the simulator's own Safari either, so the check cannot show it (2026-12-21).
- [ ] A pass on a real iPhone, when Eric says so.
