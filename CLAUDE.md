# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

canopy is a workbench for building software with Claude across many repos and machines. A Bun server finds every git repo under the folders it is given, streams their state to a React SPA, keeps shells alive on tmux, and drives the user's own `claude` (or `codex`, or Google Antigravity's `agy`) binary for jobs, chats and workflows. A CLI (`canopy`) does everything the UI does. SPEC.md is the one-page summary of stack, state and decisions; read it first.

## Commands

```bash
bun install
bun run typecheck          # tsc for the server (tsconfig.json), the SPA (ui/tsconfig.json) and its service worker (ui/tsconfig.sw.json)
bun run lint               # oxlint over src, ui/src, ui/sw.ts, bin and scripts
bun run test               # every *.test.ts under src and ui/src, 20 s a test (a bare `bun test` gives every file after the first Bun's 5 s)
bun test src/core/git.test.ts          # one file
bun test src/core/git.test.ts -t "name"  # one test by name
bun run build              # vite builds of ui/ and its service worker into dist/web
cd rust && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings   # the Rust port
bash scripts/rust-parity.sh [folder]   # canopy-rs against the TypeScript CLI, byte for byte
python3 scripts/rust-launch-parity.py  # launcher CLI, server jobs, install rollback and event frames against scratch assets
bash scripts/rust-server-parity.sh     # canopy-server's first-load routes, quick notes, health and capacity against a scratch Bun server
bash scripts/rust-incubator-reader-parity.sh  # incubator reads and write refusals while another server holds the flows lock
bash scripts/rust-stage-parity.sh        # stage runner integration (/api/incubator/stages, canopy:stages/stage-login health, seed git, stage runs & flows) against startStageRunner
python3 scripts/rust-stage-runner-parity.py  # Bun and Rust stage binaries on a scratch Unix socket
python3 scripts/rust-stage-linux-check.py /path/to/linux/canopy-stage-runner  # child identity, socket access and settings in a disposable container
sh scripts/rust-secrets-copy-check.sh canopy_secrets-data canopy-secrets:latest <rust image>  # on a compose host: the Bun and Rust secrets services on two copies of the real store, offline, compared by path
python3 scripts/rust-ranger-parity.py   # ranger startup, restart, adoption, frames, overlapping restarts and registry events on a private tmux stand-in
bash scripts/rust-trigger-parity.sh    # the trigger engine's writes (hooks, fires, polls, stop, dismiss) on both servers, step by step
bash scripts/rust-shell-parity.sh      # a shell on tmux through each server, step by step (needs tmux)
python3 scripts/rust-move-parity.py    # moves a shell between scratch peers on Bun and Rust (needs tmux)
CANOPY_RUST_MOVE_IT=1 bun test src/server/move.test.ts  # the same 35 HTTP cases against the built Rust server
bash scripts/rust-run-parity.sh        # runs on the stand-in claude, codex and agy through each server: answers, frames, run logs
bash scripts/rust-landing-parity.sh    # the landing queue on scratch repos, then branch runs that land, go red and collide
bash scripts/rust-pr-parity.sh         # PR watch lifecycle (open, poll, set, rebase, screen, auto-merge, close, restart) using scratch git and a stand-in gh
bash scripts/rust-groups-parity.sh     # best-of-N groups (validation, auto-land, 2-reviewer disagreement, pick, land-all, red gates, drop with keep, restart, CLI) on the stand-in claude
bash scripts/rust-flow-parity.sh       # flows on the stand-in claude through each server, a restart that brings one back included
bash scripts/rust-coordinator-parity.sh  # the coordinator on the stand-in claude through each server: goals, cards and their children, a restart, canopy-rs's verbs
bash scripts/rust-incubator-keeper-parity.sh  # the incubator's keeper through each server's stage runner, step by step: projects, stages, answers, picks, a restart
```

- The backend and CLI run on the Rust port in `rust/` since 2026-12-06 (docs/rust-port.md has the ledger and its rules). The Mac's launchd server, the compose backends' canopy service and `canopy` on the Mac's PATH all start through `scripts/canopy-runtime`, which runs `rust/target/release/canopy-rs` unless `CANOPY_RUNTIME=bun`. The TypeScript server stays one release as that rollback; canopy-rs runs every verb itself and hands `bin/canopy.ts` only a config.json serde cannot hold. So a backend change goes into the Rust, with its tests; mirror it into the TypeScript while the rollback stands, or say in docs/rust-port.md what the rollback lacks. A red cargo test is the session's to fix. The stage runner, coordinator runner, secrets service and egress proxy containers run their Rust binaries through `docker/sidecar`, which runs their Bun bundles under the same `CANOPY_RUNTIME=bun`, and runs' MCP server is `canopy-rs mcp`. The tests cover:
  - git, the tree and the gate: the git parsers, the push and pull messages, the scan walk, the tree's lines, the callers gate;
  - the CLI: the COMMANDS list and the words of `note`, `awake`, `issues`, `pr`, `scenarios`, `sweep`, `kit`, `loadouts`, `groups`, `work`, `land`, `floorplan`, `archify`, `diagnosis`, `understand`, `capacity`, `costs`, `plugins`, `people`, `clip`, `worktrees`, `fr`, `workflow`, `health`, `run`, `runs`, `auth`, `tenant` (register included), `coordinator`, `mcp`, `secrets` (recover included), `new`, `incubator`, `ranger`, `library`, `helper` and its loop, `push`, `source` (add and rm included), `peers`, `spec` and its drift;
  - files read back or written: config.json as `saveConfig` writes it, the workflow parser, notes, clips, cron lines, ranger records, gates files, work items, kept trees, screen layouts, flow records, trigger events, landing records, run logs, `capacity.json` and the health history;
  - the server: a first-load route's answer, a shell's routes or websocket frames, runs and their routes, a run's loadout, tools and remembered rules, a fork, the claude, codex and agy drivers' wire, flows, triggers, the landing queue, best-of-N groups, the PR watch, the coordinator, the incubator, health, capacity and the work ledger.

  canopy-rs reads `src/core/help.ts` and `lib/ranger.md` when it builds, so a help change reaches both CLIs. `canopy-rs ui` serves the shared config and port 7850. The standalone `canopy-server` is the parity tool: it needs `CANOPY_CONFIG_DIR` and never takes port 7850.
- All four gates (typecheck, lint, test, build) pass before work counts as done. The build matters: the server serves `dist/web`, so a stale build shows a stale UI. In a fresh worktree, build before test: three route tests (origin, callers-route, scope-route) read `dist/web/index.html` and fail with a 500 when it is missing.
- Dev: `bun run dev` (API on :7850, restarts on change) plus `bun run dev:web` (Vite on :7851, proxying `/api` and `/library` to :7850).
- Production locally: `bun install && bun run build`, `cd rust && cargo build --release -p canopy-cli`, and `ln -s "$PWD/scripts/canopy-runtime" ~/.local/bin/canopy`, then `canopy ui ~/dev`. On the Mac a launchd agent keeps a server on :7850 through `scripts/mac-server.sh`, which brings the release binary up to the checkout before it starts.
- Browser check where there is no Chrome (canopy's own containers): `bash scripts/browser/setup.sh` installs a headless Chromium under `/tmp/canopy-browser` without root, and `bash scripts/browser/check.sh` drives the built page from a scratch server, building it first when `dist/web` is missing or older than the source: the first load, every view, a phone (the top bar's first row, a panel's section tabs, field sizes), the runs pill's menu, the prompt rail of a chat of twelve messages (its ticks, a tick's card, a click, the keys from an empty message box and not from a draft, and a phone's bar at the timeline's foot), a side question asked from a run's box (its line, the ask, the thread beside the run at 1400 px and over it on a phone, and the column back after a reload at both), the level (a new browser on intermediate before and after a reload; at intermediate the quiet top bar in one row with its menu, a pick from it, the chip's own key and the focus after Escape, a turn's commands folded in a run's timeline and a fold still open after the sheet closes and opens, and the start box with its chips, its branch menu and more options, opening on a new worktree where the checkout is in use, and the full pre-flight's fewer options back to the box; at advanced the bar's two rows, every step and the pre-flight's dialog; the board grouped by state at both; and the bar's rows on a phone at each), a second backend that is down (the backend chip's rust count on a phone, its names at 1400 px, and the quiet bar's menu naming both), the manager view (a goal kept in the run log opens as ended; a live goal with five cards at 1440, 900 and 390 px, with its equip sheet on a phone, a card's files chip cut inside its lane, a tree card's lane and a project card's lane whose open project opens the sheet over the goal; the overview with one goal and a project; the new box at 1440 and 390 px on a goal, its `@` menu and a file's chip, then on a project with the words and chip kept and, at 1440, start project sending the form; the command line's `new`; and the top bar's + new), a right-click's "open in its own window" (a repo's panel out to its window and back, "waiting on you" in a window of its list and back when that closes, a repo's row opened from that list, a window that offers none of itself, the view's own window, and a phone's copy), the same row on what stands for a thing (a chat's chip on a card, an agent's row in "waiting on you", the board's tile, a chat's row in a window with no dock, and a phone's long press on a chip), a shell (its screen's menu with nothing selected, copy of a word, a paste, Shift and the menu key opening none, its window and a phone's sheet; and its row in the shells list opened in a window), and the two load failures. `bash scripts/browser/people.sh` drives people, roles, teams and invites the same way on a scratch server that enforces who calls and signs no loopback page in: the first code, a member joining from an invite link on a phone, a viewer typing theirs, a pair approved as someone else, off, on, remove and sign out. `CANOPY_BROWSER_ENGINE=webkit` runs check.sh on Playwright's WebKit, Safari's engine, after `bunx playwright install webkit`. `scripts/browser/run.sh <script.ts>` runs any other Playwright script there. On a Mac, setup.sh does not run (it needs apt); make a folder with `playwright@1.65.0` installed by bun, an empty `fonts.conf`, `launch.ts` copied in and `browsers` linked to `~/Library/Caches/ms-playwright`, then run `run.sh` with `CANOPY_BROWSER_DIR` set to it. `launch.ts` takes the newest headless shell there for the Mac's platform.
- The shared backend on the mini (docker compose) deploys committed `main` with `bun run redeploy` (`status`, `log`, `--pull`, `--shells`, `--restart`, `--force`). From the Mac, `bun run redeploy desoto` does the same for the De Soto backend, which pulls from GitHub, so push first, and `all` does both. See `docs/deploy.md` and the `redeploy` skill.
- A change the backend or the page serves ships with its deploy, so Eric never has to ask for it. After the push, run `bun run build` so the Mac's server on :7850 serves the new page (`bun run redeploy mac`, from the Mac or the mini, pulls, builds the page and the Rust binary, and restarts it when its code changed), then `bun run redeploy` for the mini (`all` when De Soto should get it too). Never pass `--force` unasked: without it the redeploy stops with exit 4 while a run, flow or landing is live (retry when they finish, and say so), and with it they are cut off. Restarting the Mac's launchd server locks the secrets key until Eric unlocks it, unless its passphrase is kept in the login Keychain (`canopy secrets status` says so, docs/deploy.md), so restart it only when server code changed, and name the unlock under Blocked by me when the status says the key is locked. A run or chat canopy started on the Mac (`CANOPY_RUN` is set and `CANOPY_BACKEND` is `mac`) is a child of that server, so the restart ends it mid-turn: from one, leave the restart to a shell session or name it under Blocked by me.
- A backend's stage runner signs in to claude with a year-long token: `bun run stage-token [mini | desoto | here] [stages | coord | all]` mints one and saves it on the host. It needs a real terminal and a person to click "Authorize" in the browser. The health checks "stages' claude login" and "coordinator's claude login" say when one is due.

## Architecture

Four entry points share one core:

- `src/core/` holds the logic and the types, with no HTTP. Most files are pure and tested. Files that need Bun (pty, spawn, fs) usually say so in their header comment.
- `src/server/index.ts` is the Bun.serve app: REST, an SSE stream at `/api/events`, websockets for shells, and the static SPA. Every request goes through `route()`, which checks the caller token, the origin and auth before any handler runs. The other files in `src/server/` are feature modules the index wires in.
- `src/cli/index.ts` (entry `bin/canopy.ts`) is the CLI. Most commands are HTTP calls to a running backend (`--backend`, else `$CANOPY_API`, else `127.0.0.1:7850`) carrying an `X-Canopy-Token` header (`src/cli/api.ts`). `canopy ui` starts the server itself.
- `ui/` is the React 19 SPA: one Zustand store in `ui/src/store.ts`, components in `ui/src/components/`, pure helpers beside the store with their own tests.
- `src/stage/`, `src/egress/` and `src/secrets/` are separate processes bundled into their own containers (the incubator's stage runner, the coordinator's egress proxy, the secret store service).

How the main pieces fit:

- **Repos and git.** A repo's locator is an absolute path or `ssh://<host><path>`. `core/exec.ts` runs a command locally or over ssh by locator, so git code never knows where a repo lives. git is shelled out to and its porcelain v2 output parsed in `core/git.ts`. The server holds one `SourceRuntime` per scanned folder, watches local sources with `fs.watch`, polls ssh and Forgejo sources, and broadcasts each changed repo over SSE.
- **Runs.** `core/runner.ts` owns live runs. A repo's checkout takes several at once (`CHECKOUT_RUNS_PER_REPO`, `checkoutRefusal`), each under a name (`core/runname.ts`, `core/runnamer.ts`); a branch run works in a worktree of its own. A `RunDriver` (`core/driver.ts`) owns one run's process and wire: `claudedrive.ts` speaks Claude Code's stream-json over stdio, `codexrun.ts` speaks Codex's app-server JSON-RPC, and `antigravity.ts` speaks the Agent Client Protocol to `agy acp` (its fold is `acpfold.ts`). Permission requests and questions park the run as a prompt the browser answers. A flow (`core/flow.ts`) runs a workflow file (`core/workflow.ts`, markdown with one `##` per step) as a chain of ordinary runs with checks and gates between steps.
- **Shells.** `core/term.ts` bridges a pty to a websocket. Shells are tmux sessions on canopy's own tmux server (`tmux.sock` in the config dir), so they outlive a reload and a server restart. In compose, that tmux server lives in the separate `shells` container so a redeploy leaves it running.
- **Several backends, one page.** A page talks to every backend in the registry, not only the one that served it. IDs the UI holds are prefixed with the backend name (`ui/src/backends.ts`). Peers keep each machine's clones in step over git, pull-only and fast-forward only (`core/peers.ts`, `core/peersync.ts`).
- **State.** There is no database. Config and every feature's state are files under `~/.config/canopy/` (or `$CANOPY_CONFIG_DIR`), per-repo settings are checked-in files under a repo's `.canopy/`, and live runs sit in server memory. SPEC.md "Data and state" lists every file.

## Conventions

- Strict TypeScript with `noUncheckedIndexedAccess` and `verbatimModuleSyntax` in both tsconfigs. Imports are relative; there is no path alias.
- The UI imports server types and pure helpers straight from `src/core/` (`types.ts`, `peers.ts` and others). A file the UI imports must stay browser-safe: no Bun or node imports.
- Styling is one stylesheet, `ui/src/styles.css`, with `light-dark()` tokens. No CSS framework, and the theme setting only flips `color-scheme`.
- oxlint enforces `react/rules-of-hooks` as an error, so a hook after an early return fails lint.
- Runs never use the Agent SDK or an API key. They spawn the user's installed `claude` so the user's Max login, settings and CLAUDE.md files apply (SPEC.md, 2026-08-24).
- The suite runs on macOS and on Linux (inside the mini's containers), so a test that shells out must use flags both BSD and GNU tools accept. `bun test` preloads `src/test-env.ts`, which clears the `CANOPY_*` variables a canopy shell inherits so tests never reach a live server, and points `TMPDIR` at a root of the run's own (`/tmp/canopy-tests-<pid>-<id>.noindex`) that it removes after the last file, so a test need not remove its own temp folders. Bun pins JS dates to UTC under test, so tests that care about local days pass explicit dates.

## Docs

- `docs/architecture.md` has one section per feature area and runs to about 400 KB. Don't read it whole: `grep -n '^## ' docs/architecture.md` lists the sections, then read the one for the code you are changing. Update that section when a change makes it wrong.
- README.md covers CLI usage and features. FEATURES.md is the feature-request list. Take a new entry's number with `canopy fr reserve -m "title"` before you write it into code, a comment or the list, and never count up from the file: a session in another worktree counts from its own copy and gets the same number. `docs/superpowers/specs/` and `plans/` hold the dated design docs behind larger features.
- Update SPEC.md in the same commit as a change that makes it wrong.

<!-- spec:begin v1.0.0 -->
This repo follows the shared repo spec, version 1.0.0.
- Read SPEC.md before changing how the project is built, run or stored, and keep it true when you do.
- Read DESIGN.md (when the repo has one) before adding or changing any UI.
- DESIGN.md applies to UI you add or change in this task. Do not restyle existing screens unless the task asks for it.
- Text between the spec:begin and spec:end markers is generated by canopy. Do not edit it by hand.
<!-- spec:end -->
