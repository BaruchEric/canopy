# Native apps, phase 1: the shell, the bridge and the Mac app (FR-093) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status:** built and reviewed 2026-12-19, task by task, then as a whole branch, and merged into main 2026-12-20. The pass on the Mac ran on 2026-12-20. See Task 12 for results. Where this plan's text and the code differ, the code and `docs/architecture.md`, "Native apps", say what was built.

**Goal:** An app named canopy that Eric builds and runs on his Mac: one Tauri 2 shell that opens a window on a canopy backend, with a menu bar item and count, system notifications, popouts as real windows, `canopy://` links, and the caller token in the Keychain.

**Architecture:** A Tauri 2 project in `app/` with its own Cargo workspace loads the page straight from a backend's address and carries no copy of it. The page reaches the shell through one module, `ui/src/appshell.ts`, which finds the object Tauri puts on `window`, asks the shell `hello` once per page load, and answers "not in an app" in a browser. The shell grants its few commands only to the origins in its own backend list, and Tauri checks each call against the address of the frame that made it.

**Tech Stack:** Rust with Tauri 2 (2.13 line), `tauri-plugin-single-instance`, `tauri-plugin-deep-link`, `tauri-plugin-opener`, `tauri-plugin-notifications` 0.4 without its `notify-rust` feature, the `keyring` crate 3.x; TypeScript strict, React 19, Zustand, bun:test, Playwright headless check.

**Spec:** docs/superpowers/specs/2026-12-19-native-apps-design.md, second version. This plan covers phase 1 of its seven. Signing for other people, the updater, the edge gate handoff, push that follows the person and invite links from the public origin are later phases and are not built here.

## Global Constraints

- The app's name is `canopy` and its identifier is `ca.beric.canopy`.
- `app/` is its own Cargo workspace. It is not a member of `rust/`, and nothing under `rust/` changes in this plan, so `cd rust && cargo test --workspace` still passes in a container with no GTK or WebKit headers.
- The page imports nothing from Tauri and takes no dependency on `@tauri-apps/api`. Every use of the shell goes through `ui/src/appshell.ts`. No other page file reads `window.__TAURI__`.
- In a browser the page behaves as it does today. `bash scripts/browser/check.sh` stays green after every task that touches `ui/` or `lib/`.
- The app takes https addresses, and plain http only for loopback and tailnet addresses. A device lists one address for each backend. The app does not detect two addresses of one backend.
- The shell grants commands to the origins in its backend list and to nothing else. No command runs a program, reads a file by path, or hands a token to a page from another origin. Every command checks its caller with `bridge::caller` before it does anything.
- A window's main frame shows listed backends and the app's own screens. The shell does not limit frames inside the page, because the page frames previews from other ports and hosts. A frame from another origin gets no commands: Tauri 2.13 checks a call against the calling frame's address (`tauri/src/webview/mod.rs`, the `request.url` in `on_message`).
- Tokens are kept under the page's existing keys, `canopy.token.<backend origin>`. No token appears in a log, a `canopy://` link, an event's name or the app's command line.
- The repo is public. No signing identity, certificate, key, account name or tailnet address goes into a tracked file. The install script reads the identity from the environment or the keychain at run time.
- Checks run against the Mac's own backend at `http://127.0.0.1:7850`. Where a check needs a token the page must hold, or a tailnet http address, it uses the mini at its tailnet address, which the Mac's `~/.config/canopy` holds. Neither is behind the edge gate. A backend behind the gate is out of scope until phase 3.
- Pin the 2.x line. crates.io also carries 3.0.0-alpha releases of Tauri and its plugins, which this plan does not use.
- Gates: `bun run typecheck && bun run lint && bun run test && bun run build` after any change under `ui/`, `src/`, `lib/` or `scripts/`. `cd app/src-tauri && cargo test && cargo clippy --all-targets -- -D warnings` after any change under `app/`. Use bun and bunx, never npm or npx. No backticks in commit messages. End each commit message with the running session's own Claude-Session line.
- Work on a branch `fr-093-phase-1` in a worktree, merged into `main` when the last task passes. Page changes ship by the repo's rule after the merge: push, `bun run build`, then `bun run redeploy` with no `--force`.

## Review Focus

1. A page reloaded after signing in must still be signed in. The page asks the shell for its tokens on every load, never from a script fixed when the window was made. Pinned in Task 5.
2. A page or frame from an origin that is not in the backend list gets no tokens and no commands, even inside one of the app's windows. Pinned in Task 4.
3. The Keychain says no: Eric clicks Deny, or the keychain is locked. The page must come up signed out and stay usable for the session. Pinned in Tasks 4 and 5.
4. A backend list file that is corrupt or hand-edited with a bad address must leave the app on its setup screen, not crash it. Pinned in Task 2.
5. A `canopy://` link that names a backend the app does not list, or carries an invite code, must do nothing. A link opened while the app is closed or hidden must show one window, not start a second app. Pinned in Task 11.

## File map

```
app/package.json                      the Tauri CLI, pinned, and its scripts
app/scripts/install-mac.sh            build, sign for this Mac, copy to /Applications
app/ui/setup.html, setup.js, setup.css   the one screen the app carries
app/src-tauri/Cargo.toml              its own [workspace]
app/src-tauri/commands.in             the command names, included by build.rs and by the crate
app/src-tauri/build.rs                turns those names into permissions
app/src-tauri/tauri.conf.json, Info.plist, icons/, capabilities/setup.json
app/src-tauri/src/main.rs, lib.rs     entry and wiring
app/src-tauri/src/addr.rs             address rules, pure
app/src-tauri/src/config.rs           the backend list file
app/src-tauri/src/tokens.rs           key rules, the vault trait, Keychain and memory vaults
app/src-tauri/src/bridge.rs           the commands the page calls
app/src-tauri/src/screens.rs          the commands the setup screen calls
app/src-tauri/src/windows.rs          main and popout windows, navigation and new-window rules
app/src-tauri/src/tray.rs             the menu bar item, its menu and its count
app/src-tauri/src/link.rs             canopy:// links, pure
ui/src/appshell.ts, appshell.test.ts  the page's one door to the shell
```

Changed page files: `ui/src/callerToken.ts`, `ui/src/main.tsx`, `ui/src/App.tsx`, `ui/src/store.ts`, `ui/src/title.ts`, `ui/src/components/NotifyRow.tsx`, `ui/src/components/Library.tsx`, `ui/src/styles.css`, `lib/devhub/bridge.js`, `scripts/browser/check.ts`.

---

### Task 1: The shell's crate and its address rules

**Files:**
- Create: `app/package.json`, `app/src-tauri/Cargo.toml`, `app/src-tauri/build.rs`, `app/src-tauri/tauri.conf.json`, `app/src-tauri/src/main.rs`, `app/src-tauri/src/lib.rs`, `app/src-tauri/src/addr.rs`, `app/src-tauri/icons/` (made with `bunx tauri icon` from the largest PNG under `ui/public/icons`)
- Modify: `.gitignore` (add `app/src-tauri/target/`, `app/src-tauri/gen/`, `app/node_modules/`)

**Interfaces:**
- Produces, in `addr.rs`:
  - `pub enum AddrError { Empty, NotUrl, Scheme, PlainHttp, InviteOnLoopback }` with `pub fn words(&self) -> &'static str`
  - `pub struct Entered { pub origin: String, pub invite: Option<String> }`, where `origin` has no trailing slash and `invite` is the whole link when the input carried `?join=`
  - `pub fn parse_entered(input: &str) -> Result<Entered, AddrError>`
  - `pub fn is_loopback(host: &str) -> bool`, `pub fn is_tailnet(host: &str) -> bool`, `pub fn origin_of(url: &url::Url) -> String`, `pub fn remote_pattern(origin: &str) -> String`

- [ ] **Step 1: Scaffold.** `tauri.conf.json` has `productName` `canopy`, `identifier` `ca.beric.canopy`, `version` `0.1.0`, `app.withGlobalTauri` true, `app.windows` empty, `build.frontendDist` `../ui`, `bundle.targets` `["app"]`. `Cargo.toml` has package name `canopy-app`, an empty `[workspace]` table, `tauri = { version = "2", features = ["tray-icon"] }`, `tauri-build = "2"`, `url = "2"`, `serde`, `serde_json`. `app/package.json` pins `@tauri-apps/cli` at `^2.13` as a dev dependency with scripts `dev` (`tauri dev`) and `build` (`tauri build`). Commit `Cargo.lock` and `app/bun.lock`.

- [ ] **Step 2: Write the failing tests** in `addr.rs`:

```rust
#[test] fn takes_https_and_bare_hosts() {
    assert_eq!(parse_entered("canopy.example").unwrap().origin, "https://canopy.example");
    assert_eq!(parse_entered(" https://canopy.example/some/path?view=x ").unwrap().origin, "https://canopy.example");
}
#[test] fn plain_http_only_for_loopback_and_tailnet() {
    for ok in ["http://127.0.0.1:7850", "http://localhost:7850/", "http://[::1]:7850", "http://100.64.0.1:7850", "http://box.tail1234.ts.net:7849"] {
        assert!(parse_entered(ok).is_ok(), "{ok}");
    }
    assert_eq!(parse_entered("http://localhost:7850/").unwrap().origin, "http://localhost:7850");
    for no in ["http://192.168.1.10:7850", "http://example.com", "http://100.63.255.255", "http://100.128.0.0"] {
        assert!(matches!(parse_entered(no), Err(AddrError::PlainHttp)), "{no}");
    }
}
#[test] fn other_schemes_and_junk() {
    assert!(matches!(parse_entered(""), Err(AddrError::Empty)));
    assert!(matches!(parse_entered("ftp://x"), Err(AddrError::Scheme)));
    assert!(matches!(parse_entered("canopy://open"), Err(AddrError::Scheme)));
    assert!(matches!(parse_entered("https://"), Err(AddrError::NotUrl)));
}
#[test] fn invite_links() {
    let e = parse_entered("https://canopy.example/?join=cnv_abc").unwrap();
    assert_eq!(e.origin, "https://canopy.example");
    assert_eq!(e.invite.as_deref(), Some("https://canopy.example/?join=cnv_abc"));
    assert!(matches!(parse_entered("http://127.0.0.1:7850/?join=cnv_abc"), Err(AddrError::InviteOnLoopback)));
}
#[test] fn patterns() { assert_eq!(remote_pattern("https://canopy.example"), "https://canopy.example/*"); }
```

- [ ] **Step 3: Run** `cd app/src-tauri && cargo test addr` and see the tests fail to compile.
- [ ] **Step 4: Implement `addr.rs`.** Tailnet means a host inside `100.64.0.0/10` or one that ends in `.ts.net`. The words, exact:
  - `Empty`: "Type a backend's address or paste an invite link."
  - `NotUrl`: "That is not an address canopy can open."
  - `Scheme`: "canopy opens https addresses, and http only on this machine or the tailnet."
  - `PlainHttp`: "Plain http is only allowed for this machine and tailnet addresses. Use the https address."
  - `InviteOnLoopback`: "This invite names the inviter's own machine. Ask for a link that uses the backend's public address."
- [ ] **Step 5: Run** `cargo test && cargo clippy --all-targets -- -D warnings` in `app/src-tauri`: all pass. `git status --short rust/` prints nothing.
- [ ] **Step 6: Commit** with message `The app shell's crate and its address rules (FR-093)`.

### Task 2: The backend list file

**Files:**
- Create: `app/src-tauri/src/config.rs`

**Interfaces:**
- Consumes: `addr::parse_entered`.
- Produces: `pub struct Config { pub backends: Vec<String> }` with `pub fn load(path: &Path) -> Config`, `pub fn save(&self, path: &Path) -> std::io::Result<()>`, `pub fn add(&mut self, origin: &str) -> bool` (false when already listed), `pub fn remove(&mut self, origin: &str) -> bool`, `pub fn lists(&self, origin: &str) -> bool`. The file is `config.json` in Tauri's `app_config_dir()`, shaped `{"backends":["http://127.0.0.1:7850"]}`.

- [ ] **Step 1: Write the failing tests** in `config.rs`, each on a fresh temp dir:

```rust
#[test] fn missing_or_corrupt_file_is_an_empty_list() {
    assert!(Config::load(&dir.join("none.json")).backends.is_empty());
    std::fs::write(&p, "{not json").unwrap();
    assert!(Config::load(&p).backends.is_empty());
}
#[test] fn bad_and_repeated_entries_are_dropped() {
    std::fs::write(&p, r#"{"backends":["http://127.0.0.1:7850","http://192.168.1.10:7850","nonsense://x","http://127.0.0.1:7850/",42]}"#).unwrap();
    assert_eq!(Config::load(&p).backends, vec!["http://127.0.0.1:7850"]);
}
#[test] fn save_round_trips_and_is_private() {
    let mut c = Config::default();
    assert!(c.add("https://canopy.example"));
    assert!(!c.add("https://canopy.example"));
    c.save(&p).unwrap();
    assert_eq!(Config::load(&p).backends, c.backends);
    #[cfg(unix)] assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
}
```

- [ ] **Step 2: Run** `cargo test config`: fails.
- [ ] **Step 3: Implement.** `save` writes a temp file beside the target with mode 600 and renames it over.
- [ ] **Step 4: Run** the app gates: pass.
- [ ] **Step 5: Commit** with message `The app's backend list file (FR-093)`.

### Task 3: A window on a backend, the setup screen, and who may call the shell

**Files:**
- Create: `app/src-tauri/commands.in`, `app/src-tauri/src/windows.rs`, `app/src-tauri/src/screens.rs`, `app/src-tauri/capabilities/setup.json`, `app/ui/setup.html`, `app/ui/setup.js`, `app/ui/setup.css`
- Modify: `app/src-tauri/src/lib.rs`, `app/src-tauri/build.rs`, `app/src-tauri/Cargo.toml` (add `tauri-plugin-single-instance = "2"`, `tauri-plugin-opener = "2"`)

**Interfaces:**
- Consumes: `Config`, `addr::*`.
- Produces:
  - `commands.in`, a Rust fragment both `build.rs` and `lib.rs` pull in with `include!`: `pub const SCREEN_COMMANDS: &[&str]`, `pub const BRIDGE_COMMANDS: &[&str]` (empty until Task 4) and `pub const DEBUG_COMMANDS: &[&str] = &["report"]`. `build.rs` passes all three to `tauri_build::AppManifest::commands`, which makes one `allow-<name>` permission per command. A build script cannot import the crate, which is why the names live in a file of their own.
  - `windows.rs`:
    - `pub fn answers(origin: &str) -> bool`, a TCP connect to the origin's host and port with a 3 second limit.
    - `pub fn open_main(app: &AppHandle, url: &str) -> tauri::Result<WebviewWindow>`, label `main`.
    - `pub fn open_setup(app: &AppHandle, why: &str) -> tauri::Result<WebviewWindow>`, label `setup`, where `why` is `first-run`, `unreachable`, `refused` or `manage`.
    - `pub fn grant(app: &AppHandle, origin: &str)`, which adds a runtime capability for `remote_pattern(origin)` on windows `main` and `pop-*` with one `allow-<name>` permission per `BRIDGE_COMMANDS` entry, `core:event:allow-listen` and `core:event:allow-unlisten`, and in a debug build one per `DEBUG_COMMANDS` entry.
    - `pub enum Nav { Allow, Refuse }` and `pub fn nav_rule(url: &Url) -> Nav`: `Allow` for http, https, `about:`, `blob:`, `data:` and the app's own page scheme, `Refuse` for every other scheme.
    - `pub fn main_frame_ok(cfg: &Config, url: &Url) -> bool`: a listed origin, the app's own pages, or `about:blank`.
    - `pub enum Leave { Bounce, Refused }` and `pub fn on_leave(settled: bool) -> Leave`: `Bounce` when a listed page finished loading in this window since the last leave, else `Refused`.
  - `screens.rs`, commands for the `setup` window only: `backend_add(input: String) -> Result<(), String>` (the `AddrError` words on failure; on success it saves, grants, and opens `main` on the invite link when there is one, else on the origin), `backend_list() -> Vec<BackendRow>` with `BackendRow { origin: String, answers: bool }`, `backend_remove(origin: String)`, `backend_open(origin: String) -> Result<(), String>`, `offer_local() -> bool` (true on macOS when `http://127.0.0.1:7850` answers and is not listed).
  - A debug-only check channel, compiled only under `cfg(debug_assertions)`: when `CANOPY_APP_EVAL_FILE` names a file, the shell evaluates it in `main` after each page load, and a `report(text: String)` command prints `APP-REPORT <text>` to stdout. Later tasks use it to check the app without a person. Release builds contain neither.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn the_main_frame_stays_on_listed_origins_and_the_apps_own_pages() {
    let cfg = Config { backends: vec!["http://127.0.0.1:7850".into()] };
    assert!(main_frame_ok(&cfg, &"http://127.0.0.1:7850/?view=shells".parse().unwrap()));
    assert!(main_frame_ok(&cfg, &"tauri://localhost/setup.html?why=manage".parse().unwrap()));
    assert!(!main_frame_ok(&cfg, &"http://127.0.0.1:7851/".parse().unwrap()));
    assert!(!main_frame_ok(&cfg, &"https://example.com/".parse().unwrap()));
}
#[test] fn only_web_schemes_navigate() {
    for ok in ["https://example.com/", "http://127.0.0.1:7861/app", "about:srcdoc", "blob:http://127.0.0.1:7850/1b2c"] {
        assert!(matches!(nav_rule(&ok.parse().unwrap()), Nav::Allow), "{ok}");
    }
    for no in ["file:///etc/hosts", "javascript:alert(1)", "canopy://open", "smb://box/share"] {
        assert!(matches!(nav_rule(&no.parse().unwrap()), Nav::Refuse), "{no}");
    }
}
#[test] fn leaving_before_any_listed_page_loaded_is_a_refusal() {
    assert!(matches!(on_leave(true), Leave::Bounce));
    assert!(matches!(on_leave(false), Leave::Refused));
}
#[test] fn a_closed_port_does_not_answer() { assert!(!answers("http://127.0.0.1:1")); }
```

- [ ] **Step 2: Run** `cargo test windows`: fails.
- [ ] **Step 3: Implement.**
  - Startup: the single-instance plugin first, then load the list, `grant` each origin, and open `main` on the first origin that `answers`. With an empty list open `setup` with `first-run`. With a list where none answers open `setup` with `unreachable`.
  - Every backend window is built with `WebviewUrl::External`, `on_navigation` returning `nav_rule`, a document-title handler that sets the window title, and an `on_page_load` handler. wry calls `on_navigation` for frames as well as the window and passes only the address, so the main frame's rule is applied when a page load starts: if the address fails `main_frame_ok`, `Bounce` hands it to the opener plugin and sends the window back to its last listed address, and `Refused` opens `setup` with `refused`.
  - `capabilities/setup.json` grants the `SCREEN_COMMANDS` permissions to window `setup`, local pages only. A remote capability never includes them.
  - The setup screen is one page that reads `?why=`. It always shows a field labelled "Backend address or invite link", a Connect button, the error words under the field, and the backend list with Open and Remove. `first-run` adds the heading "Connect canopy to a backend" and, when `offer_local()` is true, a button "Use this Mac's canopy". `unreachable` adds "canopy cannot reach any of its backends." and Retry. `refused` adds "That backend sent canopy to a sign-in page it cannot open yet. Use its tailnet or local address for now." Plain HTML, the system font, `color-scheme: light dark`.
- [ ] **Step 4: Run** the app gates: pass.
- [ ] **Step 5: Check it by running.** `cd app && bun install && bunx tauri dev` with an empty config dir shows the setup screen. Add `http://127.0.0.1:7850`: the window shows canopy's page. With `CANOPY_APP_EVAL_FILE` pointing at a file that calls `window.__TAURI__.core.invoke("report", { text: location.origin + " " + document.title })`, stdout shows `APP-REPORT http://127.0.0.1:7850 canopy`. Then three more through the eval file: adding an `<iframe src="https://example.com">` leaves the window on canopy and the frame draws; `location.href = "https://example.com"` opens the system browser and the window returns to canopy; a repo's preview frame on another port draws. Start the app a second time: no second window opens.
- [ ] **Step 6: Commit** with message `The app opens a window on a listed backend (FR-093)`.

### Task 4: The handshake and the token vault

**Files:**
- Create: `app/src-tauri/src/tokens.rs`, `app/src-tauri/src/bridge.rs`
- Modify: `app/src-tauri/commands.in`, `app/src-tauri/src/lib.rs`, `app/src-tauri/src/screens.rs`, `app/src-tauri/Cargo.toml` (add `keyring = { version = "3", features = ["apple-native", "windows-native", "sync-secret-service"] }`)

**Interfaces:**
- Produces, in `tokens.rs`:
  - `pub const TOKEN_PREFIX: &str = "canopy.token.";`
  - `pub fn key_ok(key: &str) -> bool` (the prefix, then an http or https origin, at most 300 characters); `pub fn value_ok(v: &str) -> bool` (1 to 512 printable ASCII characters with no space)
  - `pub trait Vault: Send + Sync { fn read(&self, page: &str) -> Result<BTreeMap<String, String>, VaultError>; fn write(&self, page: &str, all: &BTreeMap<String, String>) -> Result<(), VaultError>; }` A `write` of an empty map deletes the page's entry.
  - `pub struct Keychain;` (one entry per page origin: service `ca.beric.canopy`, account the page's origin, secret a JSON object of key to token) and `pub struct MemVault;`
  - `pub fn vault_from_env() -> Box<dyn Vault>`: `CANOPY_APP_VAULT=memory` gives `MemVault`, anything else `Keychain`. Unsigned debug runs use `memory`, because macOS asks for the keychain again after every rebuild of an unsigned binary.
  - `pub fn put(v: &dyn Vault, page: &str, key: &str, value: Option<&str>) -> Result<(), VaultError>`
- Produces, in `bridge.rs`:
  - `pub const APP_VERSION: u32 = 1;`
  - `BRIDGE_COMMANDS` in `commands.in` becomes `["hello", "token_set", "token_remove", "set_count", "notify", "notify_ask", "show_window"]`. Later tasks fill in the last four. This task ships them returning `Ok(())`.
  - `pub fn caller(cfg: &Config, webview_url: &Url) -> Result<String, String>`, the caller's origin, or `Err("not a listed backend")`. Tauri has already matched the calling frame's address against the capability, so this second check covers a backend removed since the app started.
  - `pub fn hello_for(v: &dyn Vault, page: &str, notes: &str) -> Hello`, and the `hello` command built on it, which answers `{ "version": 1, "platform": "macos", "commands": [...], "tokens": {...}, "vault": "ok" | "unavailable", "notes": "granted" | "default" | "denied" }`. In this task `notes` is always `"denied"`.
  - `token_set(key, value)` and `token_remove(key)` change the caller's own entry, then emit the event `token-changed` with `{ "key": key }` to every other window whose page has the same origin.
  - `backend_remove` in `screens.rs` now also clears that origin's vault entry.

- [ ] **Step 1: Write the failing tests.**

```rust
// tokens.rs
#[test] fn keys_and_values() {
    assert!(key_ok("canopy.token.http://127.0.0.1:7850"));
    assert!(key_ok("canopy.token.https://canopy.example"));
    assert!(!key_ok("canopy.token.")); assert!(!key_ok("other.key")); assert!(!key_ok("canopy.token.not an origin"));
    assert!(value_ok("abc123")); assert!(!value_ok("")); assert!(!value_ok("a b")); assert!(!value_ok(&"x".repeat(513)));
}
#[test] fn each_page_origin_has_its_own_tokens() {
    let v = MemVault::default();
    put(&v, "http://127.0.0.1:7850", "canopy.token.http://127.0.0.1:7850", Some("t1")).unwrap();
    put(&v, "https://canopy.example", "canopy.token.https://canopy.example", Some("t2")).unwrap();
    assert_eq!(v.read("http://127.0.0.1:7850").unwrap().len(), 1);
    put(&v, "http://127.0.0.1:7850", "canopy.token.http://127.0.0.1:7850", None).unwrap();
    assert!(v.read("http://127.0.0.1:7850").unwrap().is_empty());
    assert_eq!(v.read("https://canopy.example").unwrap()["canopy.token.https://canopy.example"], "t2");
}
#[test] fn bad_keys_and_values_are_refused() {
    let v = MemVault::default();
    assert!(put(&v, "http://127.0.0.1:7850", "other.key", Some("t")).is_err());
    assert!(put(&v, "http://127.0.0.1:7850", "canopy.token.http://127.0.0.1:7850", Some("")).is_err());
}
// bridge.rs
#[test] fn an_unlisted_origin_is_nobody() {
    let cfg = Config { backends: vec!["http://127.0.0.1:7850".into()] };
    assert_eq!(caller(&cfg, &"http://127.0.0.1:7850/?view=x".parse().unwrap()).unwrap(), "http://127.0.0.1:7850");
    assert!(caller(&cfg, &"http://127.0.0.1:7861/".parse().unwrap()).is_err());
    assert!(caller(&cfg, &"https://auth.example/login".parse().unwrap()).is_err());
    assert!(caller(&cfg, &"tauri://localhost/setup.html".parse().unwrap()).is_err());
}
#[test] fn a_vault_that_fails_reads_as_unavailable() {
    struct Broken; // read and write both return Err
    let h = hello_for(&Broken, "http://127.0.0.1:7850", "denied");
    assert!(h.tokens.is_empty());
    assert_eq!(h.vault, "unavailable");
}
#[test] fn the_command_list_matches_what_hello_reports() {
    assert_eq!(hello_for(&MemVault::default(), "http://127.0.0.1:7850", "denied").commands, BRIDGE_COMMANDS);
}
```

- [ ] **Step 2: Run** `cargo test tokens bridge`: fails.
- [ ] **Step 3: Implement.** Never log a token or a key's value. A `token_set` with a bad key or value returns an error and writes nothing.
- [ ] **Step 4: Run** the app gates: pass.
- [ ] **Step 5: Check the frame rule by running.** In `tauri dev`, the eval file adds an `<iframe>` on another origin whose page calls `window.__TAURI__.core.invoke("hello")` and posts the result to its parent. The parent reports a rejection, not tokens. If the frame gets an answer, stop and report it: every command then needs the calling frame's address, and that changes this task.
- [ ] **Step 6: Commit** with message `The shell's handshake and token vault (FR-093)`.

### Task 5: The page's door to the shell, and tokens through it

**Files:**
- Create: `ui/src/appshell.ts`, `ui/src/appshell.test.ts`
- Modify: `ui/src/callerToken.ts` (`local()`), `ui/src/main.tsx`, `ui/src/App.tsx`, `ui/src/styles.css`, `scripts/browser/check.ts`
- Test: `ui/src/appshell.test.ts`, `ui/src/callerToken.test.ts`

**Interfaces:**
- Produces, in `appshell.ts`:

```ts
export type AppPlatform = "macos" | "windows" | "linux" | "android" | "ios";
export const APP_MIN = 1;
/** resolves at once in a browser, after the shell's hello in the app; never rejects */
export function appReady(): Promise<void>;
export function inApp(): boolean;                 // true only after hello answered
export function has(command: string): boolean;    // the shell named this command in hello
export function appInfo(): { version: number; platform: AppPlatform } | null;
export function appTooOld(): boolean;             // in the app and version < APP_MIN
/** the page's token store in the app, null in a browser */
export function tokenStore(): Pick<Storage, "getItem" | "setItem" | "removeItem"> | null;
export function onTokenChanged(cb: (key: string | null) => void): void;
```

- The module reads `(globalThis as { __TAURI__?: ... }).__TAURI__` and uses only `core.invoke`, `core.addPluginListener` and `event.listen` from it. It imports nothing.
- `scripts/browser/check.ts` gains a helper `fakeShell(page, hello)`, an init script that defines a stand-in `window.__TAURI__` whose `invoke` answers `hello` with the given object and records every call in `window.__shellCalls`. Tasks 6 and 7 reuse it.

- [ ] **Step 1: Write the failing tests** in `appshell.test.ts`. Each test sets or deletes `globalThis.__TAURI__` and loads a fresh copy of the module.

```ts
test("in a browser nothing is there", async () => {
  await appReady();
  expect(inApp()).toBe(false); expect(tokenStore()).toBeNull(); expect(has("notify")).toBe(false); expect(appTooOld()).toBe(false);
});
test("hello seeds the store before the page reads a token", async () => {
  fake({ hello: { version: 1, platform: "macos", commands: ["hello", "token_set", "token_remove"], tokens: { "canopy.token.http://a": "t1" }, vault: "ok", notes: "default" } });
  await appReady();
  expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t1");
  expect(calls.filter((c) => c.cmd === "hello").length).toBe(1);
});
test("a write is kept at once and sent to the shell", async () => {
  tokenStore()!.setItem("canopy.token.http://a", "t2");
  expect(tokenStore()!.getItem("canopy.token.http://a")).toBe("t2");
  expect(calls.at(-1)).toEqual({ cmd: "token_set", args: { key: "canopy.token.http://a", value: "t2" } });
  tokenStore()!.removeItem("canopy.token.http://a");
  expect(calls.at(-1)).toEqual({ cmd: "token_remove", args: { key: "canopy.token.http://a" } });
});
test("a shell that refuses a write does not throw, and the session keeps the token", async () => { /* token_set rejects; getItem still answers t2 */ });
test("a hello that fails means not in an app", async () => { /* invoke rejects; inApp() false, tokenStore() null */ });
test("an older shell is told so", async () => { /* hello version 0: appTooOld() true */ });
test("another window's change reaches the callback and the store", async () => { /* fire token-changed {key}; hello is asked again; onTokenChanged cb gets the key */ });
```

  In `callerToken.test.ts`: with the app's store in place, `readToken(origin)` and `writeToken(origin, t)` with no store argument go through it, and `localStorage` is not touched.

  In `scripts/browser/check.ts`, a new section "the page inside an app shell": load the page with `fakeShell` answering version 0 and the token `t-fake` for the page's origin. It expects an `/api/` request to the page's origin carrying `X-Canopy-Token: t-fake`, no `canopy.token.` key in `localStorage`, and the line "This canopy app is older than this page expects. Update the app." on screen. A second load with version 1 shows no such line.

- [ ] **Step 2: Run** `bun test ui/src/appshell.test.ts ui/src/callerToken.test.ts` and `bash scripts/browser/check.sh`: the new tests and the new section fail.
- [ ] **Step 3: Implement.** `local()` in `callerToken.ts` returns `tokenStore() ?? localStorage`. `main.tsx` moves its body into a function and runs it from `void appReady().then(start)`, so no token is read before hello answers. Every `readToken` call in `ui/src` sits inside a function today, so nothing reads a token while modules load. Keep it that way. On `token-changed` the module asks `hello` again, replaces its map, then calls the callbacks. `App.tsx` renders one `<p className="app-note">` above the top bar when `appTooOld()`, styled in `ui/src/styles.css` with the existing `light-dark()` tokens.
- [ ] **Step 4: Run** the four repo gates and `bash scripts/browser/check.sh`: pass.
- [ ] **Step 5: Check it in the app** with `CANOPY_APP_VAULT=memory bunx tauri dev`. Add the mini at its tailnet address and sign in by the pair flow, approved from Eric's signed-in page or the Mac's CLI. Press Cmd-R: the page is still signed in. The eval file reports `localStorage.getItem("canopy.token." + location.origin)` as `null`. The Mac's own loopback page may hold no token at all when its server runs with `CANOPY_LOOPBACK_AUTH`, which is why this check uses the mini.
- [ ] **Step 6: Commit** with message `The page reaches the app shell through one module (FR-093)`.

### Task 6: A sign-in follows to the app's other windows, and the Library frame asks its parent

**Files:**
- Modify: `ui/src/store.ts` (beside the `storage` listener after `tokenChanged`), `ui/src/components/Library.tsx`, `lib/devhub/bridge.js`, `scripts/browser/check.ts`

**Interfaces:**
- Consumes: `onTokenChanged`, `readToken`, `fakeShell`.
- Produces: `window.canopyTokenFor: (origin: string) => string | null`, set by `Library.tsx` when it mounts and declared in a `declare global` block there.

- [ ] **Step 1: Write the failing check.** In the app shell section of `scripts/browser/check.ts`, with `fakeShell` holding `t-fake` and `localStorage` empty: open the Library view and send one POST under `/library/` from inside its frame, through the frame's own `fetch`. The request carries `X-Canopy-Token: t-fake`. If the scratch server serves no library page, load `bridge.js` into a same-origin frame the way the server does. `grep -rn 'bridge.js' rust/crates/canopy-server/src` shows how.
- [ ] **Step 2: Run** `bash scripts/browser/check.sh`: the new check fails, because the frame reads `localStorage` and finds nothing.
- [ ] **Step 3: Implement.** `store.ts` adds `onTokenChanged(tokenChanged)` next to the `storage` listener. `bridge.js` reads the token with `window.parent.canopyTokenFor(location.origin)` inside a try, and falls back to `localStorage` only when the parent has no such function, which is the frame opened on its own. The spec says "by message". A same-origin frame can call its parent directly, which keeps the fetch wrap synchronous.
- [ ] **Step 4: Run** the four repo gates and `bash scripts/browser/check.sh`: pass.
- [ ] **Step 5: Commit** with message `Sign-in sync and the Library frame work without localStorage (FR-093)`.

### Task 7: The menu bar item, its count, and a window that hides

**Files:**
- Create: `app/src-tauri/src/tray.rs`, `app/src-tauri/icons/tray.png` (a monochrome template image)
- Modify: `app/src-tauri/src/bridge.rs` (`set_count`, `show_window`), `app/src-tauri/src/windows.rs`, `app/src-tauri/src/lib.rs`, `ui/src/appshell.ts`, `ui/src/title.ts`, `scripts/browser/check.ts`
- Test: `app/src-tauri/src/tray.rs`, `ui/src/appshell.test.ts`

**Interfaces:**
- Produces: `tray.rs`: `pub fn count_title(n: u32) -> Option<String>` (`None` for 0, `"99+"` above 99), `pub fn build(app: &AppHandle) -> tauri::Result<()>`, `pub fn set_count(app: &AppHandle, n: u32)`. `appshell.ts`: `export function setCount(n: number): void` and `export function showWindow(): void`, both no-ops in a browser or when the shell lacks the command.

- [ ] **Step 1: Write the failing tests.** Rust: `count_title(0) == None`, `count_title(3) == Some("3")`, `count_title(100) == Some("99+")`. TypeScript: `setCount(3)` invokes `set_count` with `{ count: 3 }`, the same count twice invokes once, a negative or fractional count is sent as a whole number of at least 0, and in a browser nothing is invoked. In the app shell section of `check.ts`: `window.__shellCalls` holds a `set_count` call after the page loads.
- [ ] **Step 2: Run** the test commands: fail.
- [ ] **Step 3: Implement.**
  - The tray item uses the template icon and shows the count as its title. The dock icon's badge shows the same count. The menu has "Show canopy", one row per listed backend with a check on the one in the window, "Backends…", which opens `setup` with `manage`, and "Quit canopy". Picking a backend sends `main` to that origin.
  - A close request on `main` hides the window. A click on the dock icon or "Show canopy" shows and focuses it. Quit ends the app.
  - `setTitleCount` in `ui/src/title.ts` also calls `setCount(n)`.
- [ ] **Step 4: Run** the app gates, the four repo gates and `bash scripts/browser/check.sh`: pass.
- [ ] **Step 5: Check the hidden window keeps the page running.** Start the app, close the window, wait 10 minutes, then park a run on a question. The tray count rises within a few seconds. If it does not, stop and report it: the spec's call 4 names a stream kept on the Rust side as the fallback, and that is a change of plan for Eric to see.
- [ ] **Step 6: Commit** with message `A menu bar item with the waiting count, and the window hides on close (FR-093)`.

### Task 8: The app as a bundle installed on this Mac

**Files:**
- Create: `app/scripts/install-mac.sh`, `app/src-tauri/Info.plist`

**Interfaces:**
- Produces: `bash app/scripts/install-mac.sh [--debug]` leaves `/Applications/canopy.app`. Tasks 9, 11 and 12 use it, because notifications and link schemes work only in an installed bundle.

- [ ] **Step 1: Write `Info.plist`.** `NSMicrophoneUsageDescription`: "canopy uses the microphone for dictation and for voice calls you start." `NSLocalNetworkUsageDescription`: "canopy connects to canopy backends on your network and tailnet." `NSAppTransportSecurity` with `NSAllowsLocalNetworking` true and an exception for `ts.net` with `NSIncludesSubdomains` and `NSExceptionAllowsInsecureHTTPLoads` true, so the plain http addresses Task 1 allows load in a bundle.
- [ ] **Step 2: Write the script.** It runs `bun install` and `bunx tauri build --bundles app` in `app/`, with `--debug` passed through. It signs the bundle with `codesign` and no hardened runtime, using `$CANOPY_APP_SIGN_IDENTITY`, or else the hash of the first "Apple Development" identity `security find-identity -v -p codesigning` lists, or else ad hoc. It quits a running canopy app and copies the bundle to `/Applications/canopy.app`. It prints which of the three kinds it signed with and never prints or stores the identity's name. Phase 2 adds the hardened runtime and its entitlements.
- [ ] **Step 3: Run** `bash app/scripts/install-mac.sh --debug`: it exits 0 and `/Applications/canopy.app` opens on the Mac backend.
- [ ] **Step 4: Check the Keychain.** In the installed app, sign in to the mini at its tailnet address. The first write may show a system dialog, and "Always Allow" is Eric's click. Quit and reopen: still signed in there. `security find-generic-password -s ca.beric.canopy -a <that origin>` exits 0. Do not pass `-w` or `-g`, which print the secret. This also proves a tailnet http address loads in a bundle.
- [ ] **Step 5: Check a denial.** Run the installed binary with `CANOPY_APP_VAULT` unset from a second, ad hoc signed copy so macOS asks again, and click Deny. The page comes up signed out, signing in works for the session, and the eval file reports `vault` as `unavailable`. This click is Eric's. If he is not at the Mac, leave this step open and say so in the report.
- [ ] **Step 6: Commit** with message `A script builds, signs and installs the Mac app (FR-093)`.

### Task 9: System notifications and a click that opens the item

**Files:**
- Modify: `app/src-tauri/Cargo.toml` (add `tauri-plugin-notifications = { version = "0.4", default-features = false }`), `app/src-tauri/src/lib.rs`, `app/src-tauri/src/bridge.rs` (`notify`, `notify_ask`, and `notes` in `hello`), `app/src-tauri/src/windows.rs` (`grant`), `ui/src/appshell.ts`, `ui/src/store.ts` (`showNote` and the guard before it), `ui/src/components/NotifyRow.tsx`
- Test: `ui/src/appshell.test.ts`

**Interfaces:**
- Produces, in `appshell.ts`:

```ts
/** the shell's notification permission in the app, null in a browser */
export function noteState(): "granted" | "default" | "denied" | null;
export function askNotes(): Promise<"granted" | "default" | "denied">;
/** true when the shell took the notification */
export function showAppNote(n: { title: string; body: string; key: string }): boolean;
export function onNoteClick(cb: (key: string) => void): void;
```

- The shell's `notify(title, body, key)` shows one notification through the plugin's native macOS path with `key` as extra data named `key`, title cut to 120 characters and body to 400.
- The plugin's native path refuses to start outside a `.app` bundle: its `init` returns an error. So `lib.rs` registers the plugin only when `pub fn in_bundle() -> bool` is true, and outside a bundle `hello` keeps `notes` at `"denied"` and `notify` does nothing. `tauri dev` keeps working.
- The page hears a click through the plugin's own listener: `appshell.ts` calls `core.invoke("plugin:notifications|set_click_listener_active", { active: true })` once, then `core.addPluginListener("notifications", "notificationClicked", cb)`. The payload is `{ id: number, data?: Record<string, string> }` and the key is `data.key`. `grant` adds `notifications:allow-register-listener`, `notifications:allow-remove-listener` and `notifications:allow-set-click-listener-active` for the backend origins, and no other permission of the plugin.

- [ ] **Step 1: Write the failing tests.** `showAppNote` invokes `notify` with exactly `{ title, body, key }` and returns true. It returns false in a browser and when `noteState()` is not `granted`. `askNotes()` invokes `notify_ask` and updates `noteState()`. A fired `notificationClicked` with `data.key` calls the `onNoteClick` callback with that key, and one with no key calls nothing.
- [ ] **Step 2: Run** `bun test ui/src/appshell.test.ts`: fails.
- [ ] **Step 3: Implement.** In `store.ts` pull the body of `shown.onclick` into `function openNote(n: Notice): void`, which calls `showWindow()` before `window.focus()`. `showNote` first tries `showAppNote`, keeping the notice in a map of the last 50 by key, and `onNoteClick` looks the key up and calls `openNote`. The guard before `showNote` reads `noteState() ?? Notification.permission`, keeping the existing case where there is no `Notification`. `NotifyRow.tsx` reads and asks through the same pair.
- [ ] **Step 4: Run** the app gates, the four repo gates and `bash scripts/browser/check.sh`: pass.
- [ ] **Step 5: Check it in the installed app.** Allowing notifications in the system dialog is Eric's click. With the window hidden, park a run on a question: a banner appears, and a click on it shows the window on that repo. Log one click's payload in the debug build and confirm the key is at `data.key` before trusting the reader. Also report `document.hidden` through the eval file with the window hidden. If it reads false there, the shell emits `window-hidden` and `window-shown`, `appshell.ts` exposes `appHidden(): boolean | null`, and the guard uses `appHidden() ?? document.hidden`.
- [ ] **Step 6: Commit** with message `System notifications from the app, with a click that opens the item (FR-093)`.

### Task 10: Popouts as native windows

**Files:**
- Modify: `app/src-tauri/src/windows.rs`
- Test: `app/src-tauri/src/windows.rs`

**Interfaces:**
- Produces: `pub enum Opened { Native, Browser, Refused }` and `pub fn new_window_rule(opener_origin: &str, url: &Url) -> Opened`: `Native` for `about:blank` and for an address on the opener's own origin, `Browser` for any other http or https address, `Refused` for everything else.

- [ ] **Step 1: Write the failing test.**

```rust
#[test] fn what_a_page_may_open() {
    let from = "http://127.0.0.1:7850";
    assert!(matches!(new_window_rule(from, &"about:blank".parse().unwrap()), Opened::Native));
    assert!(matches!(new_window_rule(from, &"http://127.0.0.1:7850/?repo=x&view=shell".parse().unwrap()), Opened::Native));
    assert!(matches!(new_window_rule(from, &"https://github.com/x/y".parse().unwrap()), Opened::Browser));
    assert!(matches!(new_window_rule(from, &"file:///etc/hosts".parse().unwrap()), Opened::Refused));
    assert!(matches!(new_window_rule(from, &"canopy://open".parse().unwrap()), Opened::Refused));
}
```

- [ ] **Step 2: Run** `cargo test windows`: fails.
- [ ] **Step 3: Implement.** Every backend window gets an `on_new_window` handler. For `Native` it builds a window labelled `pop-<n>` with `.window_features(features)`, the same navigation, title, page-load and new-window handlers as `main`, and answers `NewWindowResponse::Create { window }`. For `Browser` it hands the address to the opener plugin and answers `Deny`. A popout closes for real when closed. Only `main` hides.
- [ ] **Step 4: Run** the app gates: pass.
- [ ] **Step 5: Check the handle the page gets back,** in the app, through the eval file: (a) `window.open("", "canopy:test", "popup,width=600,height=400")` is not null; (b) writing `win.document.body.textContent = "x"` shows in the new window; (c) `win.location.replace("/?view=shells")` loads that view; (d) after the new window is closed by hand, `win.closed` is true; (e) a second `window.open(url, "canopy:test")` reuses the window. Then by hand: "open in its own window" on a repo, a shell and a chat that has yet to start.
- [ ] **Step 6: If any of (a) to (d) fails, stop and report which.** The spec's fallback reworks the popout helpers in `ui/src/routes.ts` for every client, and its shape depends on which check failed, so it gets its own short plan. If only (e) fails, keep going and note it in the commit: a second ask opens a second window.
- [ ] **Step 7: Commit** with message `Popouts open as native windows in the app (FR-093)`.

### Task 11: Links that open the app

**Files:**
- Create: `app/src-tauri/src/link.rs`
- Modify: `app/src-tauri/Cargo.toml` (add `tauri-plugin-deep-link = "2"`, and the `deep-link` feature on the single-instance plugin), `app/src-tauri/tauri.conf.json` (`plugins.deep-link.desktop.schemes: ["canopy"]`), `app/src-tauri/src/lib.rs`

**Interfaces:**
- Produces: `pub struct Target { pub origin: String, pub path: String }`, `pub enum LinkError { Scheme, Action, UnknownBackend, BadPath, Secret }`, `pub fn parse(link: &str, listed: &[String]) -> Result<Target, LinkError>`. The one form in this phase is `canopy://open?backend=<origin, URL-encoded>&path=<path and query, URL-encoded>`.

- [ ] **Step 1: Write the failing tests.**

```rust
let listed = vec!["http://127.0.0.1:7850".to_string()];
#[test] fn a_view_on_a_listed_backend() {
    let t = parse("canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%3Fview%3Dshells", &listed).unwrap();
    assert_eq!((t.origin.as_str(), t.path.as_str()), ("http://127.0.0.1:7850", "/?view=shells"));
    assert_eq!(parse("canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850", &listed).unwrap().path, "/");
}
#[test] fn everything_else_does_nothing() {
    assert!(matches!(parse("https://x/open", &listed), Err(LinkError::Scheme)));
    assert!(matches!(parse("canopy://run?cmd=ls", &listed), Err(LinkError::Action)));
    assert!(matches!(parse("canopy://open?backend=https%3A%2F%2Fevil.example", &listed), Err(LinkError::UnknownBackend)));
    assert!(matches!(parse("canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%2Fevil.example", &listed), Err(LinkError::BadPath)));
    assert!(matches!(parse("canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=https%3A%2F%2Fevil.example", &listed), Err(LinkError::BadPath)));
    assert!(matches!(parse("canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%3Fjoin%3Dcnv_abc", &listed), Err(LinkError::Secret)));
    assert!(matches!(parse("canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%3Ftoken%3Dabc", &listed), Err(LinkError::Secret)));
}
```

- [ ] **Step 2: Run** `cargo test link`: fails.
- [ ] **Step 3: Implement.** `Secret` is a path whose query has a key named `join`, `token` or `code`. A good link sends `main` to `origin + path`, then shows and focuses it. A link that arrives while the app is closed is handled after startup. A link handed to a second launch reaches the first through the single-instance plugin. A refused link is dropped with one log line that names the error and never the link.
- [ ] **Step 4: Run** the app gates: pass.
- [ ] **Step 5: Check from a command line** against the app installed with `install-mac.sh --debug`: `open 'canopy://open?backend=http%3A%2F%2F127.0.0.1%3A7850&path=%2F%3Fview%3Dshells'` shows the shells view with the app open, with it hidden, and with it quit, and one canopy app is running afterwards each time. The same link with `backend=https%3A%2F%2Fexample.com` changes nothing.
- [ ] **Step 6: Commit** with message `canopy links open the app at a view (FR-093)`.

### Task 12: Docs, the WebKit check, and the pass on the Mac

**Mac release evidence, 2026-12-20.** The installed 0.1.0 connected to loopback and drew the board. Both Mac and mini sessions survived a quit and cold launch. A deep link opened the requested solo repository. The first terminal exited during setup. A fresh shell printed `CANOPY-RELEASE-PASS`. A new Codex chat returned `CANOPY-CHAT-OK`. The file picker attached a disposable text file, removed before sending. Dictation reached Listening and stopped. Repository, shell and chat windows each opened and closed, with the chat response visible in its window.

**The rest of the pass, later on 2026-12-20.** A text file dragged from a Finder window onto the goal box showed there as a chip with its name, on the build with Tauri's drag handler off. macOS listed canopy under Notifications with "Allow notifications" off, because the permission alert of the first pass went unanswered. Eric turned it on in System Settings, and the page read the new answer when its window next got focus. With the main window closed the menu bar item showed 3. A test run in `playground/canopy-trigger-test` ended and the app posted a notification with the key `done:` and the run's id. macOS delivered it as a banner, which the Mac's Focus mode muted, so it went straight to Notification Center. A click on it there showed window `main` on the repo's panel. One second after the click a shell running Antigravity started in that panel. That is the guided panel's own shell and not a fault. The first account here blamed a stale tab and said no call in the page opens a shell because a panel opened, which was wrong: a subscriber in `ui/src/store.ts` opens a shell for any panel that opens without one (`needsPanelShell`), and at the intermediate level that shell starts the repo's agent (`panelShellStart`). The click on the notification opened the panel, so the panel got its shell.

The dock icon had no badge at any count. The app asked for alerts and sound only, and macOS draws the badge of an app it lists under Notifications only while that app's "Badge application icon" switch is on, a switch that exists only for an app that asked for the badge. `notes.m` now asks for it and adds it to a permission granted earlier. On this Mac the added switch came up off, and the badge read 4 as soon as it was turned on.

**The two banner checks, 17:21 and 17:22 on 2026-12-20.** With Do Not Disturb off for two minutes, a test run that ended raised a banner on screen, "Done · canopy-trigger-test / ask" with the canopy icon, once with the canopy app in front and its main window closed and once with another app in front. Do Not Disturb went back on afterwards.

**The https backend, the same evening.** The bridge for https pages was built and checked on two https backends and one http backend (`python3 app/scripts/check-https-bridge.py`, 58 checks). The [bridge design](../specs/2026-12-20-mac-https-bridge.md) has the results.

**Not checked.** Deny on the Keychain dialog. The app's alert setting stays on after the pass.

**Files:**
- Modify: `CLAUDE.md` (Commands: the app gates and `bash app/scripts/install-mac.sh`; the browser check's list gains the page inside a stand-in app shell; Architecture: one bullet for `app/`), `SPEC.md` (the stack and layout lines; the file must stay within its 120 lines, so trim as you add), `README.md` (a short "The Mac app" section), `docs/architecture.md` (a new `## Native apps` section: the shell's files, the bridge's commands and events, the vault, the address, navigation and link rules, what phase 1 leaves out), `FEATURES.md` (FR-093: phase 1 built, with the date), `docs/superpowers/plans/README.md` (this plan's Status), this plan's Status line

- [ ] **Step 1: Write the docs.** Each names real files and commands from the tasks above. `docs/architecture.md` lists the commands in `BRIDGE_COMMANDS` and the events `token-changed` and `notificationClicked`.
- [ ] **Step 2: Run** `CANOPY_BROWSER_ENGINE=webkit bash scripts/browser/check.sh` after `bunx playwright install webkit`: pass. The app draws the page with WebKit, so this is the engine that counts.
- [ ] **Step 3: Run** every gate once more on the merged tree: the four repo gates, the app gates, and `cd rust && cargo test --workspace` to show the backend is untouched.
- [ ] **Step 4: The pass on the Mac,** with `/Applications/canopy.app` from `install-mac.sh` without `--debug` and the Keychain vault. Drive each step by automation where the machine allows it, and screenshot each result:
  1. The app opens on `http://127.0.0.1:7850` and the board draws. It stays signed in to the mini across a quit.
  2. A shell opens and takes typed input. A run's chat takes a message.
  3. A file is picked through the chat's `+`, and one is dropped on it.
  4. Dictation by microphone starts after the system's microphone dialog.
  5. With the window closed, a parked run raises the tray count and a notification. A click on it opens the item.
  6. A repo's panel, a shell and a chat each open in a window of their own and close cleanly.
  7. A `canopy://open` link shows a view.

  Three steps are Eric's own clicks and cannot be automated: allowing notifications, allowing the microphone, and "Always Allow" on the Keychain dialog if it appears.
- [ ] **Step 5: Merge** the branch into `main`, remove the worktree and the branch, push, run `bun run build`, then `bun run redeploy` with no `--force`. The page change is the only part the backends serve.
- [ ] **Step 6: Commit** the docs with message `Docs for the Mac app, phase 1 of FR-093`.
