# app/

`app/` is the Mac app (FR-093, phase 1), the Linux app (phase 5, `linux.rs`, which only `linux-box.sh test` compiles) and the start of the Android app (phase 4) and the iOS app (phase 7), both checked on an emulator only: Eric said on 2026-12-20 to use emulators for now, so every check script names `emulator-5584`, every simctl call names one of canopy's own simulators (`canopy-check`, or `canopy-check-27` and `canopy-check-duo` with `CANOPY_IOS_SIMULATOR=iphone27` and `duo`), and no script touches a real phone. On 2026-12-21 Eric cleared one exception, installing the signed app on their Fold and trying it there by hand with `adb -s <its serial>`. The app is a Tauri 2 shell whose Rust is a Cargo workspace of its own in `app/src-tauri`, not a member of `rust/`. It opens a window on a listed backend's address and carries no copy of the page. The page reaches the shell only through `ui/src/appshell.ts`, and `docs/architecture.md`, "Native apps", has the rest.

## Commands

Run them from the repo root.

```bash
cd app/src-tauri && cargo fmt --check && cargo test && cargo clippy --all-targets -- -D warnings   # the Mac app's shell, a Cargo workspace of its own
bash app/scripts/install-mac.sh   # builds, signs and installs /Applications/canopy.app; --debug for a debug build
bash app/scripts/check-frame-answers.sh   # the Mac app's reply handlers for https pages, against real web views with no network
python3 app/scripts/check-https-bridge.py   # the same bridge in a debug app with real TLS; its header says what to build first
python3 app/scripts/check-gate-sign-in.py   # the app's sign-in at a gate, against a stand-in one; --emulator for the Android app, --simulator for iOS
bash app/scripts/android-emulator.sh start   # canopy's own Android emulator, headless (stop, adb <args>, env); never a real phone
python3 app/scripts/check-android-emulator.py   # the Android app on that emulator; its header says what to build first
python3 app/scripts/check-android-media.py   # its microphone, camera, files, clipboard and system bars there, about a minute and a half
python3 app/scripts/check-android-release.py   # the release build there, by touch (--apk FILE for a signed one); never beside another check or a build
bash app/scripts/release-android.sh   # builds the Android app and signs it with canopy's own key (docs/deploy.md, "A signed Android release"); publishes nothing
python3 app/scripts/check-android-push.py   # push to the Android app there, through the real Firebase; needs the key, about three minutes
bash app/scripts/ios-simulator.sh start   # canopy's own iOS simulator, headless (build, stop, udid, touch "<words>", simctl <args>); CANOPY_IOS_SIMULATOR=iphone27 picks an iPhone 16 on iOS 27.0 and duo the iPhone Duo on 27.1, here and in the checks; never a real iPhone
bash app/scripts/linux-box.sh build   # the Linux app in a container on the mini (then test, check; appimage builds and checks the release file); never the mini's own desktop
python3 app/scripts/check-ios-simulator.py   # the iOS app on that simulator, after ios-simulator.sh build; never two checks at once
python3 app/scripts/check-late-notes.py   # the same app when iOS is slow to say whether it may notify, about a minute and a half; run it after a change to notes.m, notes.rs or settleNotes in appshell.ts
```
