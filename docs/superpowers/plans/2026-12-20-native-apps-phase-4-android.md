# FR-093 · The Android app

Started 2026-12-20, ahead of phases 2 and 3, on an emulator. [Scope](../specs/2026-12-19-native-apps-design.md), phase 4.

Eric said on 2026-12-20 to use emulators for the moment. No check here touches a real phone: every adb call in a script names `emulator-5584`, canopy's own emulator, and the check stops when the device does not say it is one. On 2026-12-21 Eric cleared one exception: installing the signed app on their Fold and trying it there by hand. The design ends each phase with a pass on a real device, which stays an open box below. No APK goes to a person before phase 3, as the design says.

## The emulator

- AVD `canopy-check`: a Pixel 8 profile, 1080 by 2400 at 420 dpi, on the system image `android-36.1/google_apis/arm64-v8a` (Android 16, SDK 36, WebView 134), with no Play Store. It was made from images already on the Mac. On another machine, make one of that name with `avdmanager create avd -n canopy-check -k "system-images;android-36.1;google_apis;arm64-v8a" -d pixel_8`.
- `bash app/scripts/android-emulator.sh start` boots it with no window on console port 5584, `stop` shuts it down, `adb <args>` runs adb on it, and `env` prints the `ANDROID_HOME`, `NDK_HOME` and `JAVA_HOME` a build needs (NDK 26.1, JDK 17).
- The emulator reaches a server on the Mac at the same loopback address through `adb -s emulator-5584 reverse tcp:<port> tcp:<port>`, so the app's rule for plain http (loopback and tailnet only) holds as it is.

## Built and checked on the emulator, 2026-12-20

- [x] The shell builds for Android: `cd app && bunx tauri android build --debug --target aarch64 --apk --ci`, after `eval "$(bash app/scripts/android-emulator.sh env)"` and `rustup target add aarch64-linux-android`. The Android project is `app/src-tauri/gen/android`, checked in.
- [x] One window, `main`, shows the setup screen or a backend's page in turn. No popouts, no menu bar item, no hide-on-close (`cfg(desktop)`).
- [x] The setup screen runs from `http://tauri.localhost`, with its commands granted to that page alone (`capabilities/setup-mobile.json`). Its controls are finger-sized on a touch screen.
- [x] A phone's shell keeps no tokens. `hello` says `vault: "page"`, the page keeps its sign-in in the web view's storage, and the shell offers a backend's page two commands, `hello` and `show_backends`.
- [x] The page's Settings, on the device tab, has a "canopy app" row with a "backends" button, the phone's way to the backends screen.
- [x] The back key: from the backends screen to the page, from a second backend to the first, and never to a setup screen under a backend's page.
- [x] The web view stays clear of the status bar, the navigation bar and the keyboard.
- [x] `canopy://open` links, to a running app and to one that is not, and a refused link.
- [x] The app refuses to run on a web view without `WEB_MESSAGE_LISTENER`. wry falls back there to a JavaScript interface that names the main frame as the sender of every frame's message, so a frame from another origin inside the page could call `show_backends`. `MainActivity` tests the feature before the Rust side starts, and `old.rs` then runs an app with no commands whose one window says to update Android System WebView. A debug build takes the file `old-webview` in its cache folder as an old web view, so the check reaches the refusal.
- [x] An address outside the backend goes to the system browser, and the backend's page comes back still signed in.
- [x] The "installed page" row of Settings says there is nothing to install inside the app, on the Mac and iOS too.
- [x] `python3 app/scripts/check-android-emulator.py` drives all of it: 49 of 49 on 2026-12-20.

## Built and checked on the emulator, 2026-12-21

- [x] Notifications while Android still runs the page, which was 60 to 65 seconds after the home key on the emulator. The shell shows them (`NotesPlugin.kt`), asks for the permission when the person turns the switch on, and drops one that arrives with the app in front.
- [x] A tap on a notice opens its item: with the page still there, with another backend's page in the window, and after Android ended the app.
- [x] The count on the launcher's icon is the launcher's own, made from the notices. Android gives an app no public call for a number, so the shell offers no `set_count`.
- [x] A link that started the app once is not followed again when Android ends the app and starts it later. The first slice did follow it.
- [x] canopy's own icon in place of Tauri's.
- [x] Removing a backend clears what its page kept, its sign-in included, and leaves another backend on the same host signed in.
- [x] The release build reaches a backend over plain http. Android cannot list the tailnet's address range, so the build allows http and the shell's own rules limit it.
- [x] `python3 app/scripts/check-android-emulator.py`: 76 of 76, and `python3 app/scripts/check-android-release.py`: 9 of 9, on 2026-12-21.
- [x] Push with the app closed, through FCM beside the web push of FR-042, in the Firebase project `canopy-beric` (architecture.md, "Native apps"). A build without `google-services.json` is the same app with no push.
- [x] `python3 app/scripts/check-android-push.py`, through the real Firebase: 35 of 35, and the release check with push in it: 13 of 13, on 2026-12-21.

## Built with phase 3, 2026-12-22

- [x] The sign-in at the edge gate through the browser's sheet (docs/architecture.md, "Signing in at a gate"). `check-gate-sign-in.py --emulator`: 29 of 29.
- [x] The Firebase API key in the APK works only for `ca.beric.canopy` signed with the release key or the Mac's debug key (docs/deploy.md). Push was checked with both, and Google refuses the key to any other.
- [x] The back key leaves the app from a setup screen that stands in for a refused page. It used to load that page again, which brought the screen back.
- [x] The web view's cookies are written when the app leaves the screen. Ended right after a sign-in, the app had lost the session.

## Version 0.3.0, 2026-12-22

Eric said yes to publishing it the same day. All of it is checked on the emulator (`check-android-media.py`, 24 of 24, and `check-android-release.py`, 17 of 17).

- [x] The microphone for voice. The manifest did not name the permissions, so the web view refused every page without asking anyone.
- [x] The file picker and a pasted picture. Both worked already and now have a check.
- [x] A photo field opens the camera app. It opened the photo picker, because Android hides the camera app from an app that does not say it looks for one.
- [x] A file the page saves lands in Downloads. The web view did nothing with it.
- [x] The bars follow the page's own theme setting.

## Open

- [x] Push that follows the person, built 2026-12-21 (docs/architecture.md, "Push follows the person"). Push check on the emulator: 35 of 35.
- [x] Invite links from the public origin (design, phase 4), 2026-12-22, for the People view and `canopy people add | invite` (docs/architecture.md, "People and teams"). Someone off the tailnet can use one in a browser once the edge gate lets them in. The app signs in there too since phase 3, built the same day.
- [x] A signed release: `release-android.sh`, with a signing key kept off the repository and backed up sealed, 2026-12-21. The signed APK passes `check-android-release.py --apk`, 14 of 14, push included. Published 2026-12-22, after phase 3, as version 0.2.0: the GitHub release `app-v0.2.0`.
- [x] Sign-ins kept out of Android's backup and phone-to-phone transfer, 2026-12-21. Until then the manifest left backup on, which takes the web view's storage.
- [x] Google's developer verification, 2026-12-22: `ca.beric.canopy` and the release certificate are registered under a free limited distribution account. It covers 50 phones, each let in by its owner. `docs/deploy.md`, "A signed Android release", has how to add one and what happens to a phone that is not on the list.
- [ ] Let the phones in, Eric's Fold first. Google has announced the check for downloaded APKs worldwide in 2027, with no month.
- [ ] The token in the Android keystore instead of the web view's storage, if the first version's rule changes.
- [ ] An address outside the backend without the reload. wry has no new-window hook on Android, so the address starts to load in `main` before the shell hands it to the system browser and puts the page back. Android asks the app before such a load (`shouldOverrideUrlLoading`), but wry passes only the address on, not whether it is for the whole page or for a frame in it. Refusing there could break a preview's frame, so it needs a change in wry first.
- [ ] Android destroying the activity while the process lives, and a second window after it.
- [x] A release with the five above in it: `app-v0.3.0`. It asks for the microphone, which 0.2.0 did not.
- [x] A pass on Eric's Fold (SM-F971U1, Android 17), 2026-12-21, by hand with the signed APK: it signs in to the mini over Tailscale, the board and Settings fit the cover screen, push subscribes once Android's prompt is allowed, two test pushes arrived with the app's process gone (one read about two seconds after the send), and a tap on the notice starts the app. The inner screen shows the wide layout and the app keeps its process across both switches. The inner screen was switched on with `cmd device_state state 3` while the phone was folded, not by opening it.
- [x] On the Fold's inner screen the top bar showed one "sign in" button per backend with no name on it, so two looked the same. Fixed 2026-12-22: two or more keep their backend's name at every width. Checked in headless Chromium from 390 to 1400 px, not on the Fold.
- [x] The app no longer crashes when it is opened within a second or two of the back key closing it, 2026-12-23. The crash came in 2 of 3 runs of `check-gate-sign-in.py --emulator`, which now opens the app again four times over. 0.3.0 and older have it.
- [x] iOS on the simulator has its own plan: [phase 7](2026-12-20-native-apps-phase-7-ios.md).
