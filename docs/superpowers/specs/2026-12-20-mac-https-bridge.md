# FR-093 · Delivering the Mac app's hello to an HTTPS page

Proposed 2026-12-20. The [native apps design](2026-12-19-native-apps-design.md) defines the shell. This change concerns the one response that contains credentials. The installed app still uses browser storage on HTTPS.

## Why the reply needs its own path

WebKit blocks the page's fetch to the insecure ipc scheme from HTTPS. Tauri can fall back to postMessage, but the opener and a popout share the configuration and the answer can be evaluated in the opener. An origin check at request time alone cannot determine which document will receive that answer. Keep the current refusal in `bridge::hello`. Never route a token through window evaluation, an event, a URL or a callback number chosen by the page.

## Proposed change

1. On macOS attach one [WKScriptMessageHandlerWithReply](https://developer.apple.com/documentation/webkit/wkscriptmessagehandlerwithreply) named `canopyHello` to the backend user content controller in the page world. Install before navigating to the first backend, using a blank initial page if needed. Popouts inherit that controller. Track backend web views by native identity with weak references. Remove the handler when the controller retires. The setup screen never gets this handler.
2. Accept only the literal string `hello` from a registered backend web view's main frame. Derive the scheme, host and port from [the sending frame's security origin](https://developer.apple.com/documentation/webkit/wkframeinfo/securityorigin). Require HTTPS, normalize default ports and bracket IPv6 consistently with `addr::origin_of`. Reject opaque origins, unknown windows, subframes and any origin lacking a successful grant or a current entry in the backend list. Never take an origin or a vault key from the request body or the window's current URL.
3. Read notification state and the existing origin-scoped vault off the main thread. Under the vault lock, recheck membership before reading. Use `hello_for` and its existing response shape. Back on the main thread, reject removal or window destruction during the read. Resolve the original WebKit reply block exactly once, with a dictionary or a generic error. If the document goes away, discard its reply. Never retry through a different window or expose the response in logs.
4. In `ui/src/appshell.ts`, use this handler for the initial and subsequent HTTPS hello when Tauri and the handler exist. HTTP keeps the custom protocol. Other commands retain their Tauri scopes. Test the non-secret postMessage acknowledgements in popouts before enabling the feature. If they hang, move those calls to frame-bound replies too, with the same command validation. No new Tauri event grants.
5. Keep ordinary browsers and old builds working. A new handler's refusal or unavailable vault must never silently move credentials to browser storage. Show an explicit retry or sign-in state. Leave an existing browser session alone. Require a fresh pairing for a new Keychain entry and offer to clear old page credentials only after successful sign-in. Never import unverified storage into Keychain.

## Evidence and release checks

Run `swift app/scripts/check-https-reply.swift` on macOS. The fixture uses a nonpersistent WKWebView with an HTTPS base URL, a nondefault port and a policy blocking network connections. It verified an asynchronous top-frame response and rejected a same-origin child and an unrelated command on 2026-12-20. It uses synthetic data and exercises neither TLS nor Tauri.

Before enabling the path, run against two trusted HTTPS test backends with distinct sentinel values in a test vault. Verify cold start, reload, simultaneous main and popout calls, token refresh after a write, removal while a read is pending, closed windows and navigation between the two origins during an outstanding reply. Check a foreign frame, a sandboxed frame, default and explicit ports, IPv6, an unlisted host, a blocked vault and a page without the handler. Assert no cross-origin delivery and no sentinel in logs, localStorage or events. Repeat HTTP, browser, notifications and Keychain restart checks. The edge sign-in handoff and iOS remain separate device work.
