# Native apps for Mac, Windows, Linux, iOS and Android (FR-093)

Date: 2026-12-19. Status: design, second version, with Eric's four answers folded in the same day. Eric answered "continue" to the request for his approval that day, which Claude read as his yes. The plan for phase 1 is docs/superpowers/plans/2026-12-19-native-apps-phase-1.md. Nothing here is built. The spike behind the measurements below was throwaway and has been deleted.

## What Eric asked for

Eric asked for a "Full native client UI on Mac, Windows, Linux, Ios, Android". Offered two readings of "native", he picked this one, in the words it was put to him:

> A native app around the screens canopy has. Each platform gets an installed app with its own window, icon, tray or menu bar item, notifications, deep links and the sign-in token in the OS keychain. The screens inside stay the React UI, so a feature is written once.

Asked how to build it, he picked Tauri 2 on all five platforms, starting with a short spike on its two unknowns.

He has not said why he wants apps over the installed page FR-042 shipped. The first question put to him asked exactly that, and he answered by restating the request with the word "native". So the why in this doc is thin, and what follows is a reading, not his words: "full" means the whole of canopy in the app on each platform, with no cut-down companion that shows only asks and pushes.

Once the first version of this doc was written he was asked four questions, and he answered in one line: "1. Family or invited people add signing 2. Yes 3. ok 4. yes". The first answer is read here as: family and invited people install these apps as well as Eric, so signing, notarization, a download page and updates are in. That reading is not his words, and it is the one thing in this version he should check first. The other three confirm the picks put to him. A phone's push text may pass through Google and Apple readable. Linux stays on Tauri without live voice calls. iOS is built last, once there is a device and a paid Apple membership.

This design replaces one line of the FR-042 spec. That spec turned native apps down on cost, and the cost it weighed was two phone apps with their own screens. This is one shell around the page canopy already has.

## Where things stand

- canopy has one client, the React page each backend serves from `dist/web`. It installs as a PWA and gets web push since FR-042: the manifest, the worker in `ui/sw.ts`, the page side in `ui/src/pushclient.ts`, the VAPID sender in `rust/crates/canopy-core/src/push.rs` and `webpush.rs`, and the routes in `rust/crates/canopy-server/src/push.rs`.
- The page is 134 components and about 89,000 lines under `ui/src`, with 40,000 more of shared helpers under `src/core`. The server has 292 routes. The terminal is xterm.js 6.
- There are three backends. The Mac answers on `http://127.0.0.1:7850`, the mini and the De Soto box on tailnet addresses, and the Mac and the mini also on public names behind the beric-gate edge Worker.
- A page signs in to each backend with a caller token it keeps in `localStorage` under `canopy.token.<origin>` and sends as `X-Canopy-Token` (`ui/src/callerToken.ts`). Each backend's gate checks the request's `Origin` against `CANOPY_ORIGINS` and runs with `CANOPY_CALLERS=enforce`.
- The page uses Chromium-only calls in two places, `getScreenDetails` in `ui/src/screenprofiles.ts` and the local-network permission. Live voice calls use `RTCPeerConnection` in `ui/src/livecall.ts` and `ui/src/components/Voice.tsx`. `scripts/browser/check.sh` already runs on WebKit with `CANOPY_BROWSER_ENGINE=webkit`.
- The only device of Eric's on record that runs canopy away from a desk is the Fold, in Chrome. No iPhone or iPad is on record. The Mac's keychain holds an Apple Development identity and no Developer ID identity, so nothing on record says the Apple developer membership is paid.
- More than one person can already sign in to a backend. That is FR-074, under "People and teams" in `docs/architecture.md`. A person has a role, an invite is a one-use code in a link of the form `https://<backend>/?join=<code>`, and a team's folders are a wall for a member's or a viewer's calls. The link is built from whatever address the inviter's page or CLI uses for that backend, so one made on the Mac at its loopback address is of no use to anyone else. On 2026-12-19 the Mac and the mini each had one person, the owner.
- A push goes to every subscription a backend holds. `PushSubscription` in `rust/crates/canopy-core/src/push.rs` records no person, and `send_all` in `rust/crates/canopy-server/src/push.rs` loops over all of them. A member who turned push on would get the titles of items outside their team's folders, and of kinds the wall closes to their page altogether: the landing queue, PRs and asks. Every push also carries the backend's whole waiting count for the badge.
- The edge gate in front of the public names is beric-gate, in the homelab repo. A person who signs in there by Google or an emailed link gets a session of 30 days by default. "Continue from a trusted device" gives 12 hours. The gate lets in only the people on its own lists, which Eric keeps by hand, and it can hold a person to named hosts. A canopy invite adds nobody to those lists.
- The canopy repo is public on GitHub.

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

Not tested: iOS and Windows on any device, the Mac's microphone in a bundled app, the tray item by eye on any platform, deep links, the keychain, any gate sign-in inside a web view, the secret store's passkeys inside a web view, a push to an app the user force-stopped, and the Linux window's own `new Notification` call, which returned without error but was not seen on the bus. Signing, notarization, installers, the updater and an install on anyone else's device were outside the spike too.

## Goals

- An installed app named canopy on the Mac, Windows, Linux, iOS and Android, each showing every screen the page has, from the backend the app points at.
- On desktops: its own window and icon, a tray or menu bar item with the count of things waiting on the person signed in, system notifications while the window is closed, "open in its own window" as real windows, links that open the app at a view, and the caller token in the OS keychain.
- On phones and tablets: an icon, the page full screen, native push for the same events FR-042 pushes today, and a tap on a notification opening the item.
- A person Eric invites installs the app from a release page with the platform's ordinary install prompts and no developer tools, signs in with their invite once Eric has let them through the edge gate, and gets later versions without Eric touching their device.
- A feature added to the page shows up in all five apps with no app release.

## Non-goals

- Screens drawn without a web view. Eric turned that reading down.
- A copy of the page inside the app, or offline use. The app shows one small screen of its own when it cannot reach a backend.
- A public listing in the App Store, Play Store or Microsoft Store. TestFlight and ad hoc builds for invited people are not a listing.
- Running a canopy backend inside the app. The app is a client.
- New ways to hand out rights. Who may do what stays with the roles, teams and invites canopy already has.
- Telemetry or crash reports. The app talks to the backends in its list, to the push service on phones, and to GitHub when it looks for an update.
- Retiring the PWA or the browser page. Both stay.

## Anti-goals

These would make it a failure even if it runs.

- A second place where features have to be written. If a screen needs an app-only branch outside the one module named below, the design has gone wrong. Reworking shared page code so the browser and the app take one path is allowed, as long as the browser behaves as before and `scripts/browser/check.sh` stays green.
- The shell giving a web page more than it needs. No command may run a program, read a file by path, or hand a token to a page from another origin.
- An app that falls out of step with a backend after an ordinary deploy.
- A caller token, or anything else secret, in a push, a deep link, a log or the app's command line. FR-042's rule holds: a push carries an item's key and a title.
- A person learning through the app, its tray count or a push what their role and their team's folders keep from them in the page.
- A signing key, a notarization credential or the updater's private key in the repo, which is public, or in a build log.

## Constraints

- The page and the server change together several times a day on three backends. The app cannot carry a build of the page.
- Each backend takes pages only from the origins in `CANOPY_ORIGINS`, as exact origins. The app's window must keep the backend's origin.
- The gates in CLAUDE.md run `cargo test --workspace` in the mini's containers, which have no GTK or WebKit headers. The shell must stay out of the `rust/` workspace so those gates still pass there.
- The page must stay one build that runs in a browser and in the app. It imports nothing from Tauri.
- Windows builds need a Windows machine. Eric's is the GPD's second boot. iOS builds need the Mac and a device.
- The paid Apple Developer Program, 99 dollars a year, stands behind four things: signing a Mac app for someone else's Mac, notarizing it, push on iOS, and installs on other people's iPhones.
- Release builds are made on Eric's own machines. The repo is public, so no key, certificate or service account may enter it.
- Runs never use an API key, and the app changes nothing about how runs start.

## Approaches

Three ways were put to Eric, with two calls stated above them that he did not reject. The calls are listed under "My calls".

1. **Tauri 2 on all five. Eric picked this.** One Rust shell. Small apps. Each platform draws the page with its own engine, which is Safari's on the Mac and iOS, Chromium on Windows and Android, and WebKitGTK on Linux. Its two unknowns were WebKitGTK on Omarchy and push on the phones, which Tauri leaves to community plugins. The spike answered both: Linux works without live voice calls, and the push arrived.
2. **Electron on the desktops, Capacitor on the phones.** Chromium on four of five, and old first-party native parts. Two shell projects in TypeScript that share nothing with the Rust, a desktop app near 200 MB, and Capacitor's own advice is against loading a remote site in production.
3. **Tauri on the desktops, Capacitor on the phones.** Rust where the tray lives and mature push on the phones, at the price of two projects.

Dropped before the list: an Android TWA plus browser installs, which add no tray or native windows, and a Flutter or React Native shell around a web view, which adds a language and gains nothing.

The rule Eric was given with option 1: if Linux or the phones failed the spike, that platform alone would move to its row in option 2. Android passed. Linux passed with one loss, live voice calls. Eric was asked and kept Linux on Tauri.

## Design

### The shell

One Tauri 2 project in a new top-level folder, `app/`, with its own Cargo workspace. It is not a member of `rust/`. It builds five targets from one source tree. Its name is canopy and its identifier is `ca.beric.canopy`.

The shell keeps a short list of backend addresses in its own config file and opens its main window on the first one that answers. A released app ships with the list empty, so the file anyone can download names none of Eric's machines. On first run it shows a small screen of its own that takes a backend address or a pasted invite link. On a Mac it offers `http://127.0.0.1:7850` when that answers. The app takes https addresses, and plain http only for loopback and tailnet addresses.

An entry in the list is one address, and the app treats each address as a backend of its own, as a browser does: its own sign-in, its own token and its own push registration. So a device lists one address for each backend. A phone that leaves the tailnet lists the public name and uses it everywhere. A machine that never leaves lists the tailnet or loopback address.

The app carries three screens of its own: that first one, "cannot reach this backend" with retry, and "sign in to reach this backend" for the edge gate, described below.

The main window may load the backends in the app's list and the edge gate's redeem address, described below. Any other address opens in the system browser. That rule is for a window's own page. The phase 1 plan found that the web view reports a frame's load the same way as the window's and gives only the address, and canopy's page frames previews from other ports and hosts, so the shell does not limit frames. A frame from another origin still gets no commands, because Tauri checks each call against the calling frame's address. The shell grants its commands to the origins in the app's list and to nothing else. The spike granted them to every `beric.ca` host, which let the gate's sign-in page call them, and the real app must not.

### The bridge

The page reaches the shell through one new module, `ui/src/appshell.ts`. It looks for the object Tauri puts on `window`, and every caller asks it "is this here" before using it. In a browser it answers no and the page behaves as it does today. The page takes no dependency on `@tauri-apps/api`.

The shell's commands, all narrow:

- show a system notification with a title, a body and an item key;
- set the count on the tray item, the dock icon or the app icon;
- read and write the caller token for the origin of the page that asks;
- open a URL of the same backend in a new native window;
- register for push and return the device token, on phones;
- start the edge gate's sign-in for a backend, described below;
- report the shell's version and platform.

Each command is feature-detected by name, so an older app keeps working against a newer page and the reverse.

### Tray, count and notifications on desktops

Closing the main window hides it. The page keeps running in the hidden window, so its event stream, its count of what waits on the person signed in and its existing notification code in `ui/src/store.ts` keep working with no window on screen. The page calls the bridge when its count changes, and the tray item shows it. Clicking a notification shows the window on that item, as the page's click handler does today.

On the Mac and Linux Tauri's plugin supplies the `Notification` object the page already calls. Whether that call reaches the desktop is unproven on all three desktops. The bridge's own notification command is proven on Linux, so where the page's call does not arrive, `appshell.ts` sends the notification through the bridge.

Quit is a tray menu item. The tray menu also shows the window and switches backend.

One cost comes with the hidden window. A backend holds each push for 90 seconds while any device has an event stream open, and drops it if the item is dealt with in that time. That is `present()` in `rust/crates/canopy-server/src/push.rs`. An app in the tray keeps its stream open all day, as a browser tab left open does today, so a person's phone push arrives up to 90 seconds late while their desktop app runs. This design keeps the hold and narrows it to that person's own devices, as "Push on phones" says. The better signal is one only an app can give, how long the machine has sat idle, and sending it to the backend is a later step.

### Windows of their own

"Open in its own window" calls `window.open` in `ui/src/routes.ts` and uses the window it gets back: it watches `closed`, and a chat's window is opened blank, written into through `win.document` and navigated later. The shell answers a page's request for a new window by creating a native window, when the URL is blank or belongs to the same backend. The aim is a real window object back in the page on every engine. Where an engine cannot give one, the popout helpers in `routes.ts` are reworked for every client so that they open a URL and track the window by name, and the bridge's "open in a new window" command carries that in the app.

Phones have one window. The page already works at phone widths without popouts.

### Sign-in and tokens

The page's own sign-in does not change. In the spike the Linux window asked to pair, showed its code, and was let in by an approval from a signed-in CLI.

A person Eric invited signs in as they would in a browser. They paste the invite link into the first-run screen and the app adds the link's origin to its list. The app keeps the link to itself, passes the edge gate first where there is one, and only then loads the link in its web view, so the code never passes through the system browser. The page trades the code in `?join=` for a token of its own, as `ui/src/store.ts` does today. Someone who already has the app pastes a later invite into the sign-in chip's box, which takes one today. An invite code never rides in a `canopy://` link.

One thing must change for that to work for someone outside Eric's machines. An invite link is built today from whatever address the inviter's page or CLI uses, which on the Mac is the loopback address. The People view and `canopy people invite` will build it from the backend's public origin when it has one, which the backend already knows as `CANOPY_PUBLIC_ORIGIN`, and will say so when it has none. A backend with no public name can be joined only from the tailnet. The app refuses an invite link that names a loopback address.

A canopy invite does not open the edge gate. The gate lets in only the people on its own lists, and anyone on them reaches every gated beric.ca site unless the gate holds them to named hosts. This design leaves that as it is. Before an invite can work off the tailnet, Eric lets the person through the gate and holds them to canopy's hosts. Having canopy's invite do that step would be a new way to hand out rights, which the non-goals rule out.

On desktops the token moves out of the web view's storage into the OS keychain: the Keychain on the Mac, Credential Manager on Windows, the Secret Service on Linux. The keychain replaces `localStorage` for tokens there. It is not a second copy. `readToken` and `writeToken` in `ui/src/callerToken.ts` take the store as a parameter, and every caller in the page uses the default, so the default is the switch: in the app it is a store backed by the bridge. Reads in that file are synchronous, so the shell hands the page its tokens before the page's scripts run, and writes go back through the bridge. A page gets only the tokens its own origin stored, which is the isolation `localStorage` gives today.

Two readers do not go through that file and need work. The Library frame reads the token straight from `localStorage` in `lib/devhub/bridge.js`. It will ask its parent page for the token, for every client, so the browser and the app take one path. The phase 1 plan does that with a direct call on the parent, which a same-origin frame may make, where this design first said a message. And a sign-in in one window reaches the others through the browser's `storage` event in `ui/src/store.ts`, which a keychain write never fires. In the app the shell tells every window when a token changes, and `appshell.ts` hands that to the same handler.

On phones the token stays in the web view's storage in the first version. That storage is private to the app.

The secret store's passkey is bound to `https://canopy.beric.ca`, the default of `CANOPY_SECRETS_ORIGIN` in `rust/crates/canopy-secrets/src/config.rs`. Passkeys inside a web view need association files on that host and, on Apple's platforms, an entitlement. The first version sends that one step to the system browser on the public name. It is the one screen the apps do not show themselves.

### Push on phones

Web push cannot reach a web view, so phones get native push, and it sits beside VAPID in the code that exists.

- The Android app uses Firebase's own messaging library behind a small Kotlin plugin of the shell's (built 2026-12-21). The spike proved `tauri-plugin-notifications`, which the shell dropped for notices already. It needs a Firebase project and that project's `google-services.json` at build time.
- The page's `pushclient.ts` gets one more branch. In the app on a phone it asks the bridge for the device token and posts it to `/api/push/subscribe` as a new kind of subscription.
- canopy-core's push code gets an FCM sender next to the web push one. The same snapshot, transitions, guard and payload functions in `push.rs` decide what to send and when. Only the last hop differs.
- The app registers where the page registers today, with its home backend only, and a backend pushes for its own items. So a backend needs the Firebase service account only when a phone calls it home, which today is the mini. The file sits under `push/` in that backend's config dir with mode 600. A backend without the file sends no FCM and says so in its push health check.
- Web push encrypts its payload, so the push service relays text it cannot read. A plain FCM message shows Google its title and body. Eric was asked whether that is acceptable and said yes. So a phone's push carries the same title and body web push carries, which FR-042's rule already keeps free of commands, paths and tokens.
- A device that keeps both the app and the installed page with push on gets each push twice, because the two have separate storage and so separate client ids. The first version does not merge them. The device tab's switch turns the browser's push off, and the app says so when it turns its own on.
- Push follows the person (built 2026-12-21). A subscription records the person and the session that made it, for web push and FCM alike. A backend sends an item's push only to the devices of people whose page can show that item. Owners, admins and people behind no folder wall get every push, as today. A member or a viewer behind a wall gets a push only for the kinds of item the wall lets their page show, which today are runs and flows, and only in repos under their teams' folders. The landing queue, PRs and asks stay closed to them in a push as they are in the page. The count a push carries for the badge is that person's own, where today it is the backend's whole waiting list. The 90-second hold counts only that person's own devices.
- A subscription goes when its session ends: a sign-out, a revoke, or the person turned off or removed. A second person who signs in on the same device registers again and takes the entry over. Today's subscriptions carry no person, and a page does not register again on load, so this is new code: on load the page posts its subscription again when the backend's entry for it names no person or another one. Until it does, a record with no person counts as the owner's.
- A tap on a notification opens the app at the item's URL.
- iOS uses the same plugin over APNs, or FCM's relay to APNs. The iOS phase decides which.

### Links that open the app

The app registers the `canopy://` scheme. A link names a backend and a view, and the app opens that view when the backend is in its list. A link never carries a caller token or an invite code. The one secret a `canopy://` address ever carries is the edge gate's sign-in code, described below, which is good once, for about a minute, and only together with a secret the app keeps. Nothing in canopy writes `canopy://` links today. In the first version the things that open the app at a view are a tap on a notification and the scheme called from a command line, which is also how it gets tested. Having the ranger's messages or the CLI write these links is a later step, and so is making the https links Eric already gets open the app.

### Passing the edge gate from inside an app

A device on the tailnet uses a tailnet address and never meets the edge gate. Everyone else reaches a backend by its public name, where beric-gate asks for a sign-in before the page loads. That covers most of the people these apps are now for, and Eric's own phone, which lists the public name so that it works with Tailscale off.

The gate's sign-in page cannot do its job inside a web view. Google refuses embedded web views. An emailed link opens in the system browser, where its cookie is of no use to the app. "Continue from a trusted device" needs the tailnet, and its session lasts 12 hours. The first version of this doc leaned on that last path and was wrong about how long it lasts.

So the gate gets a sign-in handoff, the usual way an installed app signs in through the system browser. It is work in the homelab repo, in `services/beric-gate`, with a small side in the app:

1. The gate turns the app's window away. The shell sees the window being sent to the gate's sign-in, does not show that page, and shows the app's own "sign in to reach this backend" screen.
2. The screen's one button opens the gate's sign-in in the system browser with a fresh random challenge. On phones that is the in-app browser sheet, which shares the browser's cookies. On desktops it is the default browser.
3. The person signs in there the way they do today. Someone whose browser already holds the gate's own session passes straight through.
4. The gate sends the browser to a `canopy://` address carrying a code. The code is good once, for about a minute, and only together with the secret behind the challenge, which never left the app.
5. The app's web view loads the gate's redeem address with the code and the secret. The gate sets its session in the web view and sends the window on to the backend.

The page already knows when the gate turns one of its calls away. `ui/src/api.ts` reads the gate's answer, and the backend's chip offers a sign-in link that opens a new tab. In the app that link calls the bridge and starts the same handoff. That covers a session that runs out while the page is open, and a second backend that sits behind the gate.

That session lasts as long as any member's, 30 days by default, so a person repeats this about once a month. The handoff is built in the gate service itself, not in the edge Worker in front of it. The edge runs in one of three modes, and in each a request the Worker does not decide falls through to the gate's own check. So the gate's own session works in every mode, and it is the one that lasts 30 days. The gate already issues a one-use ticket that lives 60 seconds for its trusted-device path, in `src/device-tickets.ts`, and the handoff's code follows that pattern. The sign-in address differs by mode, so the shell does not hard-code one. It goes by where the gate sends the window and by the address in the gate's unauthorized answer. If the homelab's ingress work ever drops the gate's check behind the edge, the handoff has to move to the edge first.

Built 2026-12-22. The gate's half and its plan are in the homelab's beric-gate (`docs/plans/2026-12-22-canopy-app-sign-in.md` there), and the app's half is `app/src-tauri/src/gate.rs` (docs/architecture.md, "Native apps"). What the build settled or changed:

- The gate's sign-in address says where the handoff starts, in a `handoff` parameter that it adds for canopy's hosts only.
- Someone whose browser already holds a session does not pass straight through. The gate shows one button first. Without it, any page could start a sign-in for an app and have the browser hand over a code unasked.
- "Continue from a trusted device" works for the app too, and the app's session then ends when that one would, within 12 hours.

### Releases: signing, the download page and updates

Eric's first answer puts other people's machines in scope. Every platform's phase now ends with a build someone else can install, and the app must be able to move to a newer shell without Eric touching the device.

- A release script in `app/` builds, signs and uploads one platform at a time to a GitHub release, on the machine that can build it: the Mac for the Mac, Android and iOS, the GPD's Omarchy side for Linux, and its Windows boot for Windows. There is no CI in the first version. Signing keys, the notarization credential and the updater's private key live outside the repo on those machines, and the script reads them from there.
- Mac: a universal app signed with a Developer ID certificate and notarized, in a disk image. Both need the paid Apple Developer Program. Until Eric has it, the Mac app runs only on the Mac that built it.
- Windows: an installer built on the GPD's Windows boot, which fetches the WebView2 runtime where a machine lacks it. A signed installer needs a paid certificate or signing service. Unsigned, Windows warns the person on each install. The Windows phase prices the choices and brings the cost to Eric before anything is bought.
- Linux: an AppImage, the Linux format Tauri's updater can replace in place.
- Android: an APK signed with a release key of canopy's own. The key must never change, because Android refuses an update signed by another. Installing the APK means allowing installs from the browser once. Google has announced identity checks on the developers of apps installed outside its store, and the Android phase checks what applies in the United States by then.
- iOS: ad hoc builds to registered devices, or TestFlight with the invited people as internal testers. Neither goes through App Review. Both need the paid program and a device.
- Downloads are GitHub Releases on the canopy repo, which is already public. Each release carries the installs and the updater's manifest, and the README links to the latest one. A host under beric.ca would sit behind the edge gate, which takes every request to that domain, and the updater could not fetch its manifest there without a change to the edge. The files hold no page, no backend address and no token.
- Desktop apps update themselves with Tauri's updater plugin. On start and from the tray menu the app reads the manifest. On the person's OK it downloads the new build, checks its signature against the public key built into the app, and restarts. On Android the app shows a line when the manifest names a newer version and links to the release page. On iOS a new build arrives through TestFlight or a new ad hoc install.
- The app reports its version through the bridge. The page shows one line when the shell is older than a minimum the page names, with the update action above.
- On his own machines Eric can still build and run from source with no signing at all.

### Phases

One plan per phase. Each platform phase ends with a pass on the real device: sign in, the board, a shell with typed input, a run's chat, a notification, a file picked and dropped, dictation by microphone, and on desktops the tray count and a popout. From phase 2 on it also ends with an install from the release page on a device that has never held a developer build.

1. The shared shell, the bridge module with the keychain store, and the Mac app, built and run on Eric's Mac.
2. Releases: the release script, GitHub Releases as the download page, the updater, and the Mac app signed and notarized. This phase waits on the Apple membership.
3. The sign-in handoff in beric-gate, with the app's side of it proven on the Mac.
4. The Android app, native push with the FCM sender, push that follows the person, invite links built from the public origin, and the signed APK.
5. The Linux app on the GPD, as an AppImage.
6. The Windows app on the GPD.
7. The iOS app.

Phase 3 is in the homelab repo and gets its plan there. No app goes to a person who is off the tailnet before phase 3 is done.

Before each WebKit phase, `scripts/browser/check.sh` must pass with `CANOPY_BROWSER_ENGINE=webkit`.

## Decisions Eric made

- The reading: a native app around the screens canopy already has.
- The way: Tauri 2 on all five platforms, starting with the spike.
- Who installs these: family and invited people as well as Eric, with signing, notarization, a download page and updates. His words were "Family or invited people add signing", and the rest of this line is how this doc reads them.
- A phone's push text may pass through Google and Apple readable. His word was "Yes".
- Linux stays on Tauri and has no live voice calls. His word was "ok".
- iOS is built last, once there is a device and a paid Apple membership. His word was "yes".

## My calls

Eric saw calls 1 and 2 with the approaches and did not reject them. He was told of calls 3, 4, 5, 11, 13 and 17 when the first version was handed over. Calls 20 to 35 follow from his first answer and from a second reviewer's reading of it, and he has not seen them.

1. The app loads its screens from the backend and carries no copy. A carried copy falls out of step after any deploy, and the gate only takes pages from listed origins.
2. No public store listing, because stores turn away apps that only show a remote site. Installs are direct. TestFlight and ad hoc builds are not a listing.
3. The shell is its own Cargo workspace in `app/`, so the container gates need no GTK.
4. A hidden window keeps the page running for the tray count and notifications. When option 1 was put to Eric it said the Rust side would hold the event stream by linking canopy-core. The hidden window is smaller and puts no token in a second place. A Rust-side stream stays open as a later step if an engine throttles hidden pages too hard.
5. The token goes to the OS keychain on desktops and stays in app-private storage on phones in the first version.
6. The page talks to the shell through one module and detects each command by name.
7. Linux stays on Tauri and has no live voice calls. The app says so where the call button is. Eric has since confirmed this.
8. Platform order: Mac, Android, Linux, Windows, iOS. The Mac is where Eric sits and Android is where push matters. Call 28 adds the two phases his first answer brought in.
9. Push uses a new Firebase project made for canopy, not ripe's or the gate's. Which Google account owns it is asked at the Android phase.
10. Withdrawn. It had a phone pass the gate by the trusted-device path with Tailscale on once. That session lasts 12 hours, and invited people are not on the tailnet. Call 22 replaces it.
11. Reversed by Eric's first answer. It said no auto-updater. Call 24 replaces it.
12. Reversed by Eric's first answer. It said the first version was for Eric's own devices.
13. An app in the tray counts as its person being present, as an open tab does today, so that person's phone pushes wait up to 90 seconds while their desktop app runs.
14. A phone's push text goes through FCM readable, with the same title and body web push carries. Eric has since confirmed this.
15. The app registers for push with its home backend only, as the page does, and only that backend needs the Firebase service account.
16. A device with both the app and the installed page gets pushes twice until its owner turns one off.
17. The secret store's passkey step opens in the system browser.
18. `canopy://` is registered and tested from a command line. Nothing writes those links yet.
19. The popout code in `ui/src/routes.ts` may be reworked for every client if an engine cannot hand the page a real window.
20. A released app ships with an empty backend list. It takes https addresses, and plain http only for loopback and tailnet addresses. A device lists one address for each backend.
21. An invited person signs in by pasting their invite link into the app. There is no new kind of invite, and no invite code in a `canopy://` link.
22. People off the tailnet pass the edge gate by a sign-in handoff through the system browser, built in beric-gate. It is a phase of this project now.
23. Push follows the person: who gets an item's push, and whose open device holds it back. This changes web push as well and closes a gap that is in the code today.
24. Desktop apps update themselves with Tauri's updater. Android shows a line and a link. iOS updates through TestFlight or a new ad hoc install.
25. The downloads and the update manifest are GitHub Releases on the public canopy repo. A page under beric.ca would sit behind the edge gate, which stops the updater from fetching.
26. Release builds come from a script on Eric's machines, with the keys kept outside the repo. No CI yet.
27. Mac releases use Developer ID and notarization. Windows signing is priced at its phase. Android uses canopy's own key. Linux ships an AppImage. iOS goes by ad hoc builds or TestFlight internal testing.
28. Seven phases. Releases come second so every later platform lands on a download page that works, and the gate handoff comes third because a phone off the tailnet cannot sign in without it.
29. The app sends no telemetry and no crash reports.
30. The keychain replaces `localStorage` for tokens on desktops. The Library frame and the sign-in sync between windows are reworked to match.
31. Invite links are built from the backend's public origin when it has one. That also fixes links made on the Mac for people who join in a browser.
32. Letting a person through the edge gate stays a step Eric does by hand, held to canopy's hosts. canopy's invite does not do it.
33. The gate handoff is built in the gate service and sets the gate's own session, which every edge mode accepts today.
34. A person behind a folder wall gets pushes only for runs and flows in their repos, with a badge count of their own.
35. A push subscription belongs to a session and goes with it.

## Eric's answers (2026-12-19)

The four questions the first version asked, with his line: "1. Family or invited people add signing 2. Yes 3. ok 4. yes".

1. **Who installs these.** Family and invited people as well as Eric. The releases section, the gate handoff and "push follows the person" are what that answer added.
2. **Push text through Google and Apple.** Yes. A push carries its title and body.
3. **Linux without live voice calls.** Linux stays on Tauri.
4. **iOS.** Last, once there is a device and a membership.

## Still Eric's, when its phase arrives

- The Apple Developer Program, 99 dollars a year, before phase 2 can sign a Mac app for anyone else. It is the same membership iOS needs.
- A Windows signing certificate or service, if he wants the Windows warning gone. Phase 6 brings the price.
- Settled on 2026-12-21: the Firebase project for push is `canopy-beric`, under the Google account Eric named.
- An iPhone or iPad to build for, at phase 7.
- Letting each invited person through the edge gate, held to canopy's hosts, before their invite can work off the tailnet.

## Left to the builder

- The exact Tauri and plugin versions, pinned, and the API names for new-window requests, runtime capabilities, deep links, the single-instance guard and the keychain. The spike used the CLI at 2.13.1 and did not exercise those.
- The app config file's place and format, and the look of the two screens the app carries.
- The tray menu's items beyond show, switch backend and quit.
- The subscription record's shape for the new kind, and the FCM sender's token cache.
- How the app is checked without a person. On Linux and Windows `tauri-driver` exists. The spike drove the Mac, Linux and Android apps through a debug-only script channel and a report printed by the page, and that method worked on all three.
- Whether the Mac and iOS need entries for local network access, and which usage lines the bundles need.
- The layout of a release and of the manifest, and where on each machine the keys live.
- How the gate tells an app that it offers the handoff, the redeem route's shape, and the code's exact life.
- The oldest version of each operating system the apps support.
- How a push's item is traced to a repo for the folder rule, and what a push that names no repo does for a person behind a wall. The safe default is that they do not get it.

## Risks not yet tested

- Hidden pages may have their timers slowed by WKWebView or by macOS App Nap. The event stream should still deliver, and call 4 names the fallback.
- A page-requested native window that gives the page a usable handle, on three engines.
- Microphone access in a bundled Mac app, and in the Android WebView past the permission prompt.
- The secret store's passkeys inside any web view.
- Service workers in WKWebView on iOS, which Apple limits to domains the app lists ahead of time. The page must run without its worker there.
- The gate handoff on five platforms: the browser sheet returning to a custom scheme, and a session set by a redirect inside each web view, which keeps its own cookie store.
- Signing and notarizing a Tauri app that loads a remote page, the updater from manifest to restart, and each installer on a machine that has never held a developer tool.
- The install prompts an invited person meets on Windows and Android, and Google's coming checks on apps installed outside its store.
- Apple may judge a TestFlight build that only shows a remote site too thin for outside testers. Internal testing and ad hoc builds skip that review, which is why the design names them.
- `tauri-plugin-notifications` is a community plugin with one maintainer. If it stalls, `tauri-plugin-remote-push` and `tauri-plugin-mobile-push` exist, and the bridge hides the choice from the page.
