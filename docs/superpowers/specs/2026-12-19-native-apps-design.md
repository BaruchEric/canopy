# Native apps for Mac, Windows, Linux, iOS and Android (FR-093)

Date: 2026-12-19. Status: design, waiting on Eric's approval. Nothing here is built. The spike behind the measurements below was throwaway and has been deleted.

## What Eric asked for

Eric asked for a "Full native client UI on Mac, Windows, Linux, Ios, Android". Offered two readings of "native", he picked this one, in the words it was put to him:

> A native app around the screens canopy has. Each platform gets an installed app with its own window, icon, tray or menu bar item, notifications, deep links and the sign-in token in the OS keychain. The screens inside stay the React UI, so a feature is written once.

Asked how to build it, he picked Tauri 2 on all five platforms, starting with a short spike on its two unknowns.

He has not said why he wants apps over the installed page FR-042 shipped. The first question put to him asked exactly that, and he answered by restating the request with the word "native". So the why in this doc is thin, and what follows is a reading, not his words: "full" means the whole of canopy in the app on each platform, with no cut-down companion that shows only asks and pushes.

This design replaces one line of the FR-042 spec. That spec turned native apps down on cost, and the cost it weighed was two phone apps with their own screens. This is one shell around the page canopy already has.

## Where things stand

- canopy has one client, the React page each backend serves from `dist/web`. It installs as a PWA and gets web push since FR-042: the manifest, the worker in `ui/sw.ts`, the page side in `ui/src/pushclient.ts`, the VAPID sender in `rust/crates/canopy-core/src/push.rs` and `webpush.rs`, and the routes in `rust/crates/canopy-server/src/push.rs`.
- The page is 134 components and about 89,000 lines under `ui/src`, with 40,000 more of shared helpers under `src/core`. The server has 292 routes. The terminal is xterm.js 6.
- There are three backends. The Mac answers on `http://127.0.0.1:7850`, the mini and the De Soto box on tailnet addresses, and the Mac and the mini also on public names behind the beric-gate edge Worker.
- A page signs in to each backend with a caller token it keeps in `localStorage` under `canopy.token.<origin>` and sends as `X-Canopy-Token` (`ui/src/callerToken.ts`). Each backend's gate checks the request's `Origin` against `CANOPY_ORIGINS` and runs with `CANOPY_CALLERS=enforce`.
- The page uses Chromium-only calls in two places, `getScreenDetails` in `ui/src/screenprofiles.ts` and the local-network permission. Live voice calls use `RTCPeerConnection` in `ui/src/livecall.ts` and `ui/src/components/Voice.tsx`. `scripts/browser/check.sh` already runs on WebKit with `CANOPY_BROWSER_ENGINE=webkit`.
- The only real device on record is the Fold, in Chrome. The vault lists no iPhone or iPad. The Mac's keychain holds one Apple signing identity, and nothing on record says whether the Apple developer membership is paid.

## What the spike measured (2026-12-19)

One Tauri 2 shell (CLI 2.13.1), about 100 lines of Rust, that opens a window on a backend's own URL and carries no copy of the page. It was built and run on three machines.

| Platform | Engine | What ran | Result |
|---|---|---|---|
| Mac | WKWebView | the page from `http://127.0.0.1:7850` | The page loaded to canopy's sign-in screen. A command sent from the served page reached the Rust side. The tray item registered. No script errors. |
| Linux, the mini under Omarchy | WebKitGTK 2.54.1 | the page from the mini's tailnet https name | Built on the mini in 81 seconds. The window opened under Hyprland and the page loaded. In a headless X display the page signed in through its own pair flow, the board drew, a shell at a test repo took typed keys and ran a command, and a native notification sent by the page through the shell reached the desktop's notification bus. |
| Android, the Fold on Android 17 | System WebView 159 | `https://canopy.beric.ca` | A debug APK built on the Mac installed over adb. The page reached the edge gate's sign-in. `tauri-plugin-notifications` 0.4.6 with its `push-notifications` feature returned an FCM token from its Rust call at startup. One FCM message started the app's process from cold and the phone posted the notification. |

What the engines lack, as the page saw them:

- `PushManager` is missing in all three, so web push does not work inside any of the apps. Phones need native push.
- `window.open` returned nothing on the Mac and on Linux. "Open in its own window" needs the shell's help.
- WebKitGTK has no `RTCPeerConnection`. Live voice calls cannot work in the Linux app. `getUserMedia`, `getDisplayMedia` and `MediaRecorder` are present there.
- The Android WebView has no `Notification` object. The Mac and Linux windows have one, supplied by Tauri's notification plugin, already reading "granted".
- The Android WebView's user agent carries `wv`. The edge gate's sign-in offers Google through a popup, an emailed link, and "continue from a trusted device" for a phone on the tailnet. Google refuses sign-in from embedded web views, and an emailed link opens in the phone's browser, where its cookie is of no use to the app.
- On the Mac an unbundled debug binary had no `getUserMedia`. A bundled app with a microphone usage line in its `Info.plist` is expected to have it, and that is unproven.

What the backends needed to serve the window and sign it in: nothing. The page's origin stays the backend's own, so the gate and `CANOPY_ORIGINS` took the window as they take a browser tab. On the Mac and Linux, Tauri's commands worked from canopy's own page with the headers canopy-server sends today. On Android they were only tried from the gate's sign-in page, where they also worked.

Not tested: iOS and Windows on any device, the Mac's microphone in a bundled app, the tray item by eye on any platform, deep links, the keychain, any gate sign-in inside a web view, the secret store's passkeys inside a web view, a push to an app the user force-stopped, and the Linux window's own `new Notification` call, which returned without error but was not seen on the bus.

## Goals

- An installed app named canopy on the Mac, Windows, Linux, iOS and Android, each showing every screen the page has, from the backend the app points at.
- On desktops: its own window and icon, a tray or menu bar item with the count of things waiting on Eric, system notifications while the window is closed, "open in its own window" as real windows, links that open the app at a view, and the caller token in the OS keychain.
- On phones and tablets: an icon, the page full screen, native push for the same events FR-042 pushes today, and a tap on a notification opening the item.
- A feature added to the page shows up in all five apps with no app release.

## Non-goals

- Screens drawn without a web view. Eric turned that reading down.
- A copy of the page inside the app, or offline use. The app shows one small screen of its own when it cannot reach a backend.
- A public listing in the App Store, Play Store or Microsoft Store.
- Running a canopy backend inside the app. The app is a client.
- An auto-updater in the first version. The shell changes rarely because the screens are served.
- Retiring the PWA or the browser page. Both stay.

## Anti-goals

These would make it a failure even if it runs.

- A second place where features have to be written. If a screen needs an app-only branch outside the one module named below, the design has gone wrong. Reworking shared page code so the browser and the app take one path is allowed, as long as the browser behaves as before and `scripts/browser/check.sh` stays green.
- The shell giving a web page more than it needs. No command may run a program, read a file by path, or hand a token to a page from another origin.
- An app that falls out of step with a backend after an ordinary deploy.
- A caller token, or anything else secret, in a push, a deep link, a log or the app's command line. FR-042's rule holds: a push carries an item's key and a title.

## Constraints

- The page and the server change together several times a day on three backends. The app cannot carry a build of the page.
- Each backend takes pages only from the origins in `CANOPY_ORIGINS`, as exact origins. The app's window must keep the backend's origin.
- The gates in CLAUDE.md run `cargo test --workspace` in the mini's containers, which have no GTK or WebKit headers. The shell must stay out of the `rust/` workspace so those gates still pass there.
- The page must stay one build that runs in a browser and in the app. It imports nothing from Tauri.
- Windows builds need a Windows machine. Eric's is the GPD's second boot. iOS builds need the Mac, a device, and for push and for installs that last, the paid Apple Developer Program.
- Runs never use an API key, and the app changes nothing about how runs start.

## Approaches

Three ways were put to Eric, with two calls stated above them that he did not reject. The calls are listed under "My calls".

1. **Tauri 2 on all five. Eric picked this.** One Rust shell. Small apps. Each platform draws the page with its own engine, which is Safari's on the Mac and iOS, Chromium on Windows and Android, and WebKitGTK on Linux. Its two unknowns were WebKitGTK on Omarchy and push on the phones, which Tauri leaves to community plugins. The spike answered both: Linux works without live voice calls, and the push arrived.
2. **Electron on the desktops, Capacitor on the phones.** Chromium on four of five, and old first-party native parts. Two shell projects in TypeScript that share nothing with the Rust, a desktop app near 200 MB, and Capacitor's own advice is against loading a remote site in production.
3. **Tauri on the desktops, Capacitor on the phones.** Rust where the tray lives and mature push on the phones, at the price of two projects.

Dropped before the list: an Android TWA plus browser installs, which add no tray or native windows, and a Flutter or React Native shell around a web view, which adds a language and gains nothing.

The rule Eric was given with option 1: if Linux or the phones failed the spike, that platform alone would move to its row in option 2. Android passed. Linux passed with one loss, live voice calls. This design keeps Linux on Tauri, and the third question for Eric below asks him to confirm that.

## Design

### The shell

One Tauri 2 project in a new top-level folder, `app/`, with its own Cargo workspace. It is not a member of `rust/`. It builds five targets from one source tree. Its name is canopy and its identifier is `ca.beric.canopy`.

The shell keeps a short list of backend URLs in its own config file and opens its main window on the first one that answers. On first run it shows a small screen of its own that asks for a URL. On the Mac it offers `http://127.0.0.1:7850` when that answers. That screen and a "cannot reach this backend" screen with retry are the only screens the app carries.

The main window may load the backends in the app's list and the edge gate's sign-in host. Any other address opens in the system browser. The shell grants its commands to the origins in the app's list and to nothing else. The spike granted them to every `beric.ca` host, which let the gate's sign-in page call them, and the real app must not.

### The bridge

The page reaches the shell through one new module, `ui/src/appshell.ts`. It looks for the object Tauri puts on `window`, and every caller asks it "is this here" before using it. In a browser it answers no and the page behaves as it does today. The page takes no dependency on `@tauri-apps/api`.

The shell's commands, all narrow:

- show a system notification with a title, a body and an item key;
- set the count on the tray item, the dock icon or the app icon;
- read and write the caller token for the origin of the page that asks;
- open a URL of the same backend in a new native window;
- register for push and return the device token, on phones;
- report the shell's version and platform.

Each command is feature-detected by name, so an older app keeps working against a newer page and the reverse.

### Tray, count and notifications on desktops

Closing the main window hides it. The page keeps running in the hidden window, so its event stream, its count of what waits on Eric and its existing notification code in `ui/src/store.ts` keep working with no window on screen. The page calls the bridge when its count changes, and the tray item shows it. Clicking a notification shows the window on that item, as the page's click handler does today.

On the Mac and Linux Tauri's plugin supplies the `Notification` object the page already calls. Whether that call reaches the desktop is unproven on all three desktops. The bridge's own notification command is proven on Linux, so where the page's call does not arrive, `appshell.ts` sends the notification through the bridge.

Quit is a tray menu item. The tray menu also shows the window and switches backend.

One cost comes with the hidden window. A backend holds each push for 90 seconds while any device has an event stream open, and drops it if the item is dealt with in that time. That is `present()` in `rust/crates/canopy-server/src/push.rs`. An app in the tray keeps its stream open all day, as a browser tab left open does today, so a phone's push arrives up to 90 seconds late while a desktop app runs. The first version leaves that rule alone. The better signal is one only an app can give, how long the machine has sat idle, and sending it to the backend is a later step.

### Windows of their own

"Open in its own window" calls `window.open` in `ui/src/routes.ts` and uses the window it gets back: it watches `closed`, and a chat's window is opened blank, written into through `win.document` and navigated later. The shell answers a page's request for a new window by creating a native window, when the URL is blank or belongs to the same backend. The aim is a real window object back in the page on every engine. Where an engine cannot give one, the popout helpers in `routes.ts` are reworked for every client so that they open a URL and track the window by name, and the bridge's "open in a new window" command carries that in the app.

Phones have one window. The page already works at phone widths without popouts.

### Sign-in and tokens

The page's own sign-in does not change. In the spike the Linux window asked to pair, showed its code, and was let in by an approval from a signed-in CLI.

On desktops the token moves out of the web view's storage into the OS keychain: the Keychain on the Mac, Credential Manager on Windows, the Secret Service on Linux. `readToken` and `writeToken` in `ui/src/callerToken.ts` already take the store as a parameter, so in the app they get a store backed by the bridge. Reads in that file are synchronous, so the shell hands the page its tokens before the page's scripts run, and writes go back through the bridge. A page gets only the tokens its own origin stored, which is the isolation `localStorage` gives today.

On phones the token stays in the web view's storage in the first version. That storage is private to the app.

The secret store's passkey is bound to `https://canopy.beric.ca`, the default of `CANOPY_SECRETS_ORIGIN` in `rust/crates/canopy-secrets/src/config.rs`. Passkeys inside a web view need association files on that host and, on Apple's platforms, an entitlement. The first version sends that one step to the system browser on the public name. It is the one screen the apps do not show themselves.

### Push on phones

Web push cannot reach a web view, so phones get native push, and it sits beside VAPID in the code that exists.

- The Android app uses `tauri-plugin-notifications` with its `push-notifications` feature, the plugin the spike proved. It needs a Firebase project and that project's `google-services.json` at build time.
- The page's `pushclient.ts` gets one more branch. In the app on a phone it asks the bridge for the device token and posts it to `/api/push/subscribe` as a new kind of subscription.
- canopy-core's push code gets an FCM sender next to the web push one. The same snapshot, transitions, guard and payload functions in `push.rs` decide what to send and when. Only the last hop differs.
- The app registers where the page registers today, with its home backend only, and a backend pushes for its own items. So a backend needs the Firebase service account only when a phone calls it home, which today is the mini. The file sits under `push/` in that backend's config dir with mode 600. A backend without the file sends no FCM and says so in its push health check.
- Web push encrypts its payload, so the push service relays text it cannot read. A plain FCM message shows Google its title and body. The second question for Eric below is whether that is acceptable. This design's pick is to send the same title and body, which FR-042's rule already keeps free of commands, paths and tokens. The other choice is a push with only the item's key and fixed words such as "canopy needs you", and the app shows the detail once opened.
- A device that keeps both the app and the installed page with push on gets each push twice, because the two have separate storage and so separate client ids. The first version does not merge them. The device tab's switch turns the browser's push off, and the app says so when it turns its own on.
- A tap on a notification opens the app at the item's URL.
- iOS uses the same plugin over APNs, or FCM's relay to APNs. The iOS phase decides which.

### Links that open the app

The app registers the `canopy://` scheme. A link names a backend and a view, and the app opens that view when the backend is in its list. A link never carries a token. Nothing in canopy writes such links today. In the first version the things that open the app at a view are a tap on a notification and the scheme called from a command line, which is also how it gets tested. Having the ranger's messages or the CLI write these links is a later step, and so is making the https links Eric already gets open the app.

### Reaching a backend from a phone off the tailnet

A phone with Tailscale on uses a tailnet address and never meets the edge gate. Off the tailnet the public name puts the gate's sign-in in front of the page, and of its three ways in, only "continue from a trusted device" can work inside a web view. So the first version signs a phone in to the gate with Tailscale on, once, and uses the gate's cookie after that. This is untested. If the cookie is too short-lived or the path fails, the fix is a sign-in handoff in beric-gate, where the phone's browser signs in and returns a one-use code to the app. That is work in the homelab repo and is not part of this design's first version.

### Build, install and update

- Mac: a script builds the app on the Mac and copies it to `/Applications`. A locally built app needs no notarization on the machine that built it.
- Linux: a script builds on the box and installs the binary with a desktop entry. The GPD under Omarchy is the Linux machine a person sits at. The mini has no one at its screen.
- Windows: built on the GPD's Windows boot and installed there. It is unsigned, so Windows shows its warning once.
- Android: an APK signed with one keystore kept outside the repo, installed over adb on the Fold and the tablet.
- iOS: a developer build to a device, or TestFlight. Both wait on a device and the paid program.
- The app shows its version through the bridge. The page shows one line when the shell is older than a minimum the page names. Updating is running the install script again.

### Phases

One plan per phase. Each phase ends with a pass on the real device: sign in, the board, a shell with typed input, a run's chat, a notification, a file picked and dropped, dictation by microphone, and on desktops the tray count and a popout.

1. The shared shell, the bridge module, and the Mac app.
2. The Android app, then native push with the FCM sender.
3. The Linux app on the GPD.
4. The Windows app on the GPD.
5. The iOS app.

Before each WebKit phase, `scripts/browser/check.sh` must pass with `CANOPY_BROWSER_ENGINE=webkit`.

## Decisions Eric made

- The reading: a native app around the screens canopy already has.
- The way: Tauri 2 on all five platforms, starting with the spike.

## My calls

Eric has seen the first two and did not reject them. He has not seen the rest.

1. The app loads its screens from the backend and carries no copy. A carried copy falls out of step after any deploy, and the gate only takes pages from listed origins.
2. No public store listing, because stores turn away apps that only show a remote site. Installs are direct.
3. The shell is its own Cargo workspace in `app/`, so the container gates need no GTK.
4. A hidden window keeps the page running for the tray count and notifications. When option 1 was put to Eric it said the Rust side would hold the event stream by linking canopy-core. The hidden window is smaller and puts no token in a second place. A Rust-side stream stays open as a later step if an engine throttles hidden pages too hard.
5. The token goes to the OS keychain on desktops and stays in app-private storage on phones in the first version.
6. The page talks to the shell through one module and detects each command by name.
7. Linux stays on Tauri and has no live voice calls. The app says so where the call button is.
8. Phase order: Mac, Android, Linux, Windows, iOS. The Mac is where Eric sits and the Fold is where push matters.
9. Push uses a new Firebase project made for canopy, not ripe's or the gate's. Which Google account owns it is asked at the Android phase.
10. Off the tailnet, a phone signs in to the gate by the trusted-device path, which means Tailscale on once. The handoff in beric-gate waits until that proves not good enough.
11. No auto-updater in the first version.
12. The first version is for Eric's own devices. Nothing is signed or packaged for other people.
13. An app in the tray counts as Eric being present, as an open tab does today, so phone pushes wait up to 90 seconds while a desktop app runs.
14. A phone's push text goes through FCM readable, with the same title and body web push carries.
15. The app registers for push with its home backend only, as the page does, and only that backend needs the Firebase service account.
16. A device with both the app and the installed page gets pushes twice until Eric turns one off.
17. The secret store's passkey step opens in the system browser.
18. `canopy://` is registered and tested from a command line. Nothing writes those links yet.
19. The popout code in `ui/src/routes.ts` may be reworked for every client if an engine cannot hand the page a real window.

## Questions only Eric can answer

1. **Who installs these.** Call 12 assumes only Eric. Family or invited people change the work in every phase: signing, notarization, a download page and updates.
2. **Push text through Google and Apple.** Call 14 sends a phone's push with its title and body readable by the push service, where web push hides them. The other choice is a push that says only "canopy needs you".
3. **Linux without live voice calls.** WebKitGTK has no WebRTC, so the Linux app cannot place them. By the rule he was given, he can keep Tauri on Linux, which is call 7, or move Linux alone to Electron, which adds a second shell project.
4. **iOS.** No iPhone or iPad is on record, and push needs the paid Apple Developer Program at 99 dollars a year. The design builds iOS last and only once there is a device and a membership. Is that right, or is iOS out?

## Left to the builder

- The exact Tauri and plugin versions, pinned, and the API names for new-window requests, runtime capabilities, deep links, the single-instance guard and the keychain. The spike used the CLI at 2.13.1 and did not exercise those.
- The app config file's place and format, and the look of the two screens the app carries.
- The tray menu's items beyond show, switch backend and quit.
- The subscription record's shape for the new kind, and the FCM sender's token cache.
- How the app is checked without a person. On Linux and Windows `tauri-driver` exists. The spike drove the Mac, Linux and Android apps through a debug-only script channel and a report printed by the page, and that method worked on all three.
- Whether the Mac and iOS need entries for local network access, and which usage lines the bundles need.

## Risks not yet tested

- Hidden pages may have their timers slowed by WKWebView or by macOS App Nap. The event stream should still deliver, and call 4 names the fallback.
- A page-requested native window that gives the page a usable handle, on three engines.
- Microphone access in a bundled Mac app, and in the Android WebView past the permission prompt.
- The secret store's passkeys inside any web view.
- Service workers in WKWebView on iOS, which Apple limits to domains the app lists ahead of time. The page must run without its worker there.
- The gate's trusted-device sign-in inside a web view, and how long its cookie lasts.
- `tauri-plugin-notifications` is a community plugin with one maintainer. If it stalls, `tauri-plugin-remote-push` and `tauri-plugin-mobile-push` exist, and the bridge hides the choice from the page.
