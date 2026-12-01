# The Rust port

canopy's backend and CLI are moving from Bun and TypeScript to Rust, on Eric's ask of 2026-11-27 ("migrate canopy to Rust"). The React page in `ui/` stays TypeScript: it already runs in the browser, and it imports its types and pure helpers from `src/core/`, which keep working while the server underneath changes.

This page is the ledger. It says what is in Rust, how it was checked, the rules a later session keeps, and every TypeScript module with its status, so the next session starts from here.

## Where it stands

The port runs beside the TypeScript. Bun still runs everything that ships: the Mac's launchd server, the mini's and De Soto's compose stacks, and the `canopy` CLI on every machine. Nothing switches until a cutover Eric says yes to.

`rust/` is a Cargo workspace of four crates:

| Crate | What it is | From |
|---|---|---|
| `canopy-core` | exec, ssh locators, the seed guard, config (read and written byte for byte), remotes, card meta, the shared spec, git reads and writes, the stale-copy judge, the scan, the tree's lines, the build version, peer sync, the secret store's crypto and signed file, the desktop openers, the stage runner wire and client (`stagewire`, `stageclient`, `holdQuiet`, `seedGitThrough`), the runner with its three drivers (Claude Code, codex, Antigravity), the flow and trigger engines, the landing queue's model and git, health and capacity, and the pure halves the ported verbs and routes read (backends, agent routing, harnesses, kept shells, launchers, notes, screen layouts, workflows, fr, clips, costs and more) | `src/core/` |
| `canopy-auth` | caller tokens, rights, the callers book, the request gate, the auth routes, the origin gate, CORS | `src/core/callers.ts`, `src/server/callers.ts`, `src/core/library.ts`, `src/core/cors.ts` |
| `canopy-cli` | the binary `canopy-rs` | `src/cli/` |
| `canopy-server` | the binary `canopy-server`: the page, the tree and its stream, every first-load read, quick notes with their reminders, shells on tmux, the people and devices, live runs (in the checkout, on a branch, or in a seed through the stage runner) on all three harnesses, flows, the stage runner client (`stages.rs`), the trigger engine, the landing queue, best-of-N groups, the PR watch (with pre-merge scenarios), the work ledger, the live collisions, the stall watch, health and capacity | `src/server/index.ts` and its feature modules |

Of 315 modules (106,675 lines of TypeScript under `src/core`, `src/server`, `src/cli`, `src/stage`, `src/egress` and `src/secrets`), the ledger records 188 ported, 50 in part and 77 not started. The table at the end lists each.

## What runs in Rust today

- `canopy-rs` answers `canopy [dir]`, `canopy tree`, `canopy status`, `canopy version`, `canopy suggest <repo>`, `canopy commit <repo> [-m msg | --ai] [--all] [--push]`, `canopy push <repo> [--drop-stale]` and `canopy pull <repo>` itself. Verbs outside the port go to `bun bin/canopy.ts` with the same arguments and exit code, and so does any of these with a flag the port does not read yet: `--backend` on tree or status or in front of the repo (after it, commit, push and pull take it and run here, as index.ts does), or a flag the verb does not take. So `canopy-rs` can stand in for `canopy` now. `CANOPY_TS_CLI` points it at another entry.
- It also answers the backend verbs `canopy note` (add, list, done, delete), `canopy awake`, `canopy issues`, `canopy pr` (open and rebase), `canopy prs`, `canopy scenarios` (list, add, run), `canopy sweep`, `canopy kit` (status, apply), `canopy loadouts` (list, resolve, adopt, restore), `canopy groups` (list, pick), `canopy work` (list, show, note, close, export), `canopy land` (one run, `--all`, `--approve`, `--skip-judge`, followup), `canopy queue` and `canopy collisions` over HTTP (`api.rs`, `ask.rs`): the backend's address from `--backend`, else `$CANOPY_API`, else `127.0.0.1:7850`; the caller token from `--token`, the backend's token file or `$CANOPY_TOKEN`, with the flag and the variable kept to the backend the command was pointed at; each of a backend's addresses tried in turn, no redirect followed, an 8-second timeout. The client is reqwest on rustls with ring. A backend that does not answer is worded as Bun's fetch words it ("ECONNREFUSED: Unable to connect. ...", "getaddrinfo ENOTFOUND host", "The operation timed out.", the TLS handshake on a plain port), so a "did not answer" line reads the same from either CLI. A verb that asks every backend the home one lists (`kit`, `groups`, `work list`, `queue`, `collisions`) asks each in turn and prints a line for each one that does not answer, as the TypeScript does. These verbs write to `out.rs` and main prints it before the failure line, the order the TypeScript's own end leaves them in.
- On the same client it answers the map section's verbs, `canopy floorplan`, `canopy archify`, `canopy diagnosis` and `canopy understand` (their listings, `--json`, stops, refusals and a page saved to a path; a make, revise, analysis or plugin prepare goes to the server as the TypeScript sends it), and `canopy capacity`, `canopy costs`, `canopy plugins`, `canopy people`, `canopy clip` and `canopy clips` (text, a file's bytes up and down, pins), `canopy worktrees` (with `shell-init`), `canopy workflow` (list, show, `--dot`, check), `canopy health` (list, show, heal, watch, checks, add, rm, lint, init) and `canopy fr` (list, reserve, check, on the repo's own git and its origin). Every verb sends through the one `ask::Client`: a clip's bytes and health watch's event stream use its `request` builder, and a page that needs a minute uses `ask_text_within`.
- It also answers `canopy run` (a start, a group, pickup) and `canopy runs` (the kept transcripts: list, show, export, prune, fork; the live runs: ls, name, stop, say, interrupt, side, model; `runs child`), `canopy auth` (login with a pair code, join with an invite, status, logout, the token file written as the TypeScript writes it), `canopy tenant`, `canopy coordinator`, `canopy mcp` (an MCP server on stdio), `canopy secrets` (every subcommand; `recover` opens the store with the break-glass identity and seals it again under new keys, age and ed25519 written as the TypeScript writes them), `canopy new`, `canopy incubator`, `canopy ranger`, `canopy library` (the Library's Python adapter, and `library sync`), `canopy helper` (its refusals, `--pair`, and the long-running loop, which runs the desktop openers through a `Desk` trait a test replaces with a recorder), `canopy push test|ls`, and `canopy peers` (status, init, sync, take, track, seed and the gate a peer's ssh key runs). `delegate()` now replaces the canopy-rs process with bun, so a signal reaches the TypeScript and its exit code is the command's.
- canopy-core writes config.json as the TypeScript's `saveConfig` does (key order, two-space indent, trailing newline, file mode, a temp file renamed over it), so `canopy source add|rm`, `canopy tenant register|unregister` and `tenant add`'s registry write on a Mac run here, and so does `canopy spec` (status, sync, check, and drift over HTTP). A config.json that JavaScript reads and serde_json cannot (a lone surrogate escape, a number like 1e400, nesting past 128) is never moved aside: any verb that reads one goes to the TypeScript CLI. Still delegated: `ui`, `open`, `launch` and `ws`.
- `--token` is read for every verb but `source`, as index.ts reads it, and every verb's `--help` or `-h` (but `library`'s), `canopy help` and `canopy help <verb>` print from `help.ts`. canopy-rs reads `src/core/help.ts` when it is built (`include_str!`), so the two CLIs cannot print different help.
- The write half of `git.ts` runs in Rust (`gitwrite.rs`): a commit's detail and diff, stage and unstage, commit, push with its rebase of a rejected push and FR-048's stale-copy offer (`stalecopy.rs`), pull, and the stale `index.lock` sweep. Nothing calls the diff, stage or commit-detail functions outside the tests until the server's routes are ported.
- `canopy-server` serves the built page (`dist/web`, with the page as the fallback for client routes), `GET /api/tree` (the launch root, the config's extra folders and the kept worktrees' folder, each its own source, with the harnesses this backend can start), `/api/about`, `/api/sources` and the `/api/events` stream (`: hello`, a `scan` frame after each rescan, a named `ping` after 25 quiet seconds). Every request passes the same gate as the Bun server's `route()`: the preflight, the caller token or the loopback bypass, the coordinator's lane, the rights gate in `CANOPY_CALLERS` mode, the origin gate, then the auth routes.
- Team folder permissions apply after the caller's role check. Scoped clients get the same filtered tree from a read and a rescan, and each stream filters events to its caller's folders. On a scope change or token revocation the stream closes at its next frame or heartbeat so the browser reconnects.
- It answers the reads the page makes on its first load (`routes.rs`): backends, workspaces, launchers, agent routing, kept shells, the client's address, people, quick notes, screen layouts and, while peer sync is off, peers, each read from the config dir as the Bun server reads it. A stream opened with `?client=<id>&name=&platform=` puts its browser on `GET /api/devices` while it is open, with the person the gate found, and 300 ms after the last open or close every stream hears a `devices` frame and a `people` frame; `POST /api/people/at` records which repos a browser has open (`presence.rs`). The live lists of work this port does not run yet (jobs, helpers, agent pulses, an evaluator's verdict) answer what a Bun server that runs nothing answers. Where that empty answer would not be true, the route answers 501 instead: `/api/verdict` with a gateway key set (`AI_GATEWAY_API_KEY`), and `/api/agents/pulse` with a broker's address. Jobs and helpers start empty on the Bun server too: a launch fills the one, a desktop helper's websocket the other. The Bun server deletes expired kept-shell records as it lists them; this port leaves them on disk and only leaves them out.
- The other first-load reads answer where their answer is surely the Bun server's own, and 501 otherwise (`settings_reads.rs`, `work_reads.rs`): `/api/clips`; `/api/secrets` for a reader that pulls nothing; `/api/ranger` without tmux; `/api/kit` while kit.json is missing; `/api/worktrees` while nothing is held; `/api/trees` where the keeper's start would change no record. `/api/landing`, `/api/work`, `/api/health`, `/api/capacity` and `/api/triggers` are their hubs' own, below. Each module's header says which way each route goes and why.
- The history overview runs the archive CLI for the 30- or 90-day window, caches the result by scan and window, and supports explicit refresh. Screen layout profiles can be created, edited, copied, reset and deleted. Scenario routes list, add, remove and run sets against a checkout or a branch run. A configured external judge still requires the Bun backend.
- The core library writes monthly cost journals, calculates prices and incremental run usage, builds cost sheets by service, repo and run, and resolves loadout defaults and equipment plans. The incubator storage and note modules cover ordered record saves, raw inputs, run answers, dismissal, project markdown and daily notes.
- Quick notes are canopy-server's own (`notes.rs`): add, edit, done and delete, written to `notes.json` byte for byte as the TypeScript writes it, one write at a time, each broadcast as a `notes` frame; and on the trigger engine's 30-second tick, while this server holds the flows lock, a reminder that has come due is marked and broadcast once.
- canopy-server takes the flows lock (`flows/owner.lock`, `flowslock.rs`) once its port is bound, as index.ts does, and lets go of it on SIGINT or SIGTERM. Holding it, it takes back the work ledger, the landing records, the flows and the trigger events in index.ts's order. The routes that read the lock count the one this server took as no lock, since a Bun server in its place would have taken it too.
- The incubator reader (`incubator.rs`) and stage runner integration (`stages.rs`, `stagewire.rs`, `stageclient.rs`): serves this launch root's projects newest first, individual project details with their inputs index, and advice. A server without the flows lock reads each request from disk and refuses writes with 503, naming the holder when known. `/api/incubator/stages` reports live stage runner state (`mode`, `isolated`, `unfenced`, `login`, `notKeeping`) across `CANOPY_STAGE_SOCKET`, `CANOPY_INCUBATOR_UNISOLATED=1` and off modes, watches the runner's `hello` ticks, broadcasts `stages` SSE frames on change, routes seed git through `seedGitThrough` and seed busy checks through `setSeedBusy` + `holdQuiet`, and reports `canopy:stages` and `canopy:stage-login` health checks. A keeper serves advice and the empty incubator; full sprout creation, stage orchestration and project writes are still pending.
- Runs (`runs.rs`, `branches.rs`): `POST /api/repos/run` starts a run in the repo's checkout, in an incubator seed (through the stage runner or unisolated, refusing branch/canopyTools/loadout with 400 and stages-off/runner-away with 503), or on a branch of its own (a worktree under the config dir, a work item minted for it, the gates' setup line run first) — or a best-of-N branch group (`times` 2 or 3, with per-member profiles, rollback on failure, auto-land, PR and 1- or 2-reviewer options) — on Claude Code, codex (`codexrun.rs`, the app-server's JSON-RPC) or Antigravity (`antigravity.rs`, ACP to `agy acp`). The live and kept lists, a run's record and export, prune, answer, stop, say, interrupt, name, model, side and child are ported, with the `run` and `run-gone` frames and each run's transcript under `<config>/runs`. The replay route reconstructs saved Claude, Codex and Antigravity wires and redacts them with the current secrets. A run's change reaches the capacity hub at once, then, on one ordered task, the flows, the landing queue, best-of-N groups (`groups.rs`), the live collisions (`collisions.rs`), the PR watch (`prs.rs`), the trigger engine, the work ledger (`work.rs`) and the repos' checks. The stall watchdog (`stalls.rs`) runs every minute and resumes a stalled branch run once. A start answers 501 for a coordinator, a loadout, canopy's tools for the run or remembered rules on file, and on a branch for a dev task, the warm pool, a gates file that is not JSON or a note that opens with a GitHub issue. An allow that remembers a rule and `fork` answer 501; prune and export also answer 501 while landing or PR records sit there that this server does not keep.
- Flows (`flows.rs`): the engine runs on the server's runner (`flowrun.rs`) with the flow and fleet routes, the workflow list, the `flow` and `fleet` frames, seed shell checks through the stage runner (with `holdQuiet` and `resumeStageParks` when a fenced hello lands), and records written only under the flows lock. The built-in checks `@questions`, `@advice` and `@pick-check` read bounded plain files in the backend. A start answers 501 for a pick in a project the keeper owns, a verdict or judge gate while a gateway key is set (Jev's client is in canopy-core, and nothing in canopy-server calls it yet), or a modes file that is not JSON. An incubator seed's or a coordinator card's flow record stays on disk untouched across restarts, and `GET /api/flows` answers 501 while one is there.
- The trigger engine (`triggers.rs`, `triggerwork.rs`): hooks, polls, the schedule clock, the events, the queue for a branch slot and the daily line. A fire makes every check the Bun server makes, then cuts the branch for a run or a flow; resume picks a stopped flow up or starts a fix run. `GET /api/triggers` answers 501 while an event waits on a part this port lacks (the warm pool, a gates file that is not JSON), while the landing hub has stopped answering, or while triggers.json or a rule's modes file is not JSON. The outside services stay unwired: a poll that would list a repo's issues, a Linear agent session's hook and the Linear install's code trade answer 501 or fail with "not in the Rust port yet", and the ranger's DM is not sent.
- The PR watch (`prs.rs`, `prscenarios.rs`): opens a ready branch on GitHub from the sheet or when its run settles, adopts live and finished watches under the flows lock (stripping stale `rebasing`/`checking` marks), polls open and swept watches on the 5-second loop, runs auto-fix (failed checks, conflict rebases and trusted review comments, wired to the capacity governor's holds, wake and release), runs manual and automatic rebases with lease pushes, screens review rules and runs holdout scenarios off the serial queue before auto-merge, cleans up merged branches and worktrees (forgetting the landing record and closing the work item), handles `set`, `rebase`, `close`, `sweepClose`, `closeAuthored` and `readState`, reports `canopy:prs` health, and feeds live PR state into the work ledger, run export and run retention.
- Best-of-N groups (`group.rs`, `group_records.rs`, `groups.rs`): full `GroupHub` lifecycle under the flows lock. Starts fan-out groups (`POST /api/repos/run` with `times` 2 or 3, per-member profiles, slot reservation, durable pre-cut group file, atomic rollback of trees/branches/landing records/work items on failure), scores members serially per repo (`dryGates` + `git diff --shortstat`), runs one or two compare reviewers in the checkout (reversed prompt for the second, safe flow routing with `yolo: false`, deferred when checkout is full), handles manual pick/re-review/drop (with 24h `keptUntil` retention and periodic sweep), dispatches picked winners durably (`_dispatch` journal on disk, stripped from public responses and SSE frames) to auto-land or open a PR, gates bulk `land-all` (`canBulkLand`), feeds member profiles back to branch fixes, adopts in-flight and terminal groups across restarts, and blocks team-scoped callers. Only a group file holding JSON serde cannot read declines keeping the landing queue (501).
- The landing queue (`landing.rs`, `scenarios.rs`): the records, one loop per repo (rebase, gates, scenarios, fast-forward), the sort that lets a change land on its own, "fix it" and follow-up runs, land, land-all, seen, drop (which forgets any PR watch on the branch) and orphan, and the `landing` frame. It keeps the records only where no other keeper would move them: no flows lock another canopy holds, no coordinator card's flow on a branch, no push subscription, and no JSON serde cannot hold. Otherwise, and once it meets something it cannot word as Bun does (a gates, scenarios or review file that is not JSON, a judge scenario with a gateway key, a trigger event that waits), every landing route answers 501.
- Health and capacity (`selfcheck.rs`, `health.rs`, `repohealth.rs`, `capacity.rs`): canopy's own checks (`canopy:prs`, `canopy:stages` and `canopy:stage-login` included), the repos' checks with their probes and heals, the health history file, the capacity readers, `capacity.json`, the governor and the held starts of the flows, the landing queue, the PR watch and the trigger engine. `/api/health` answers 501 where a check would say what canopy-server cannot know (a broker, the ranger where tmux runs, a coordinator, the Library's sync, a browser subscribed to push, a repo with a remote or seed mirror, peer sync, a source on another host or forge, held worktrees, a PR watch this server does not keep, a task check, a trigger poll that could not run). A valid config write through `/api/repos/health` or `POST /api/capacity` answers 501, and so does capacity while a PR or landing record this server does not keep is on disk, or while the cost ledger's estimate is asked for.
- Shells run on tmux (`terms.rs`, `pty.rs`): `GET /api/terms` lists tmux's sessions, `/api/terms/kept` subtracts them, and `/api/term` is the websocket the page opens, with the Bun server's URL, frames and close codes, a tmux client of the socket's own on a pty. `DELETE /api/terms`, `text`, `screen`, `watched`, `agent`, `transcript`, `label`, `place` and `keys` are ported. The page can upload an image to a local shell with `POST /api/terms/paste` and save a local preview image with `POST /api/repos/clip`. The repo’s `mentions` and `resumable` reads list prompt commands and skills, and local Claude and Codex conversations. Restore, say, moves, a shell on a plain pty and a shell in a kept worktree answer 501.
- Routes whose answer the Bun server decides by what the machine has (`gated.rs`) say what it says when the machine has none of it: the tasks without tmux, tailchan, its registry, asks, presence and guards without a broker's address, voice without its keys. Where the machine has one, the feature is not here yet, and the route answers 501.
- Every other API route, and any method other than the one a ported path answers, gets 501 with "not in the Rust port yet". The coordinator, the incubator keeper's stage orchestration, joining with an invite, people's roster changes, tenants, the Library and most feature routes' writes are not here yet.
- `canopy-server` refuses to start without `CANOPY_CONFIG_DIR`, and defaults to port 7870, clear of the Bun server's preview ports (7860 to 7869). The Bun server owns `~/.config/canopy` and port 7850 until the cutover; two servers writing `callers.json` would corrupt it.

## How it was checked

- `cd rust && cargo test --workspace -- --test-threads=4` passes 4,065 tests on macOS, with one ignored. Most are the TypeScript tests ported case by case: `exec.test.ts`, `host.test.ts`, `seedgit.test.ts`, `git.test.ts` (both halves, against real repos, the eight diverged-branch rebase cases and the seven amend cases included), `stalecopy.test.ts`, `scan.test.ts`, `meta.test.ts`, `spec.test.ts`, `treelines.test.ts`, `access.test.ts` (remotes), the callers tests, `api.test.ts`, `notes.test.ts`, `issues.test.ts`, `pr.test.ts`, the CLI's `scenarios`, `sweep`, `kit`, `loadouts`, `groups`, `work`, `land`, `floorplan`, `archify`, `diagnosis`, `understand`, `capacity`, `costs`, `plugins`, `people`, `clips`, `worktrees`, `fr`, `workflow` and `health` tests (each TS test has a Rust test named after it, the ones that share state run as named steps in the TS's order), and core's `workflow.test.ts`, `flowgraph.test.ts` and `fr.test.ts` with the clip functions of `clips.test.ts`. The fifth batch added the tests of the store's config write (with `config-shapes.json`, what the TypeScript's `saveConfig` wrote for ten shapes), `peersync`, `peers`, `secretcrypt` (with files the TypeScript wrote), `secretfile`, `helper`, `helperd`, the openers, `herdr`, `emulators`, `driver`, `claudedrive`, `codexrun`, `antigravity`, `acpfold`, `codexrpc`, `codextrust`, the runner's seven test files (in part), `runlog`, `flow.test.ts`'s 173 cases (and 14 recorded scenarios whose record files match the TypeScript engine's byte for byte), `flowstore`, `flow-runner`, `verdict`, `check`, `gatescheck`, `trigger`, the server's `triggers`, `schedules`, `stalls` and `flows`, `cron`'s `nextFire`, `digest`, core and server `landing`, `landing-run`, `review`, `scenario`, `worktree`, `touch`, `work`, `workstore`, `collisions`, core and server `health` and `capacity`, `healthstore`, `repohealth`, `capacity-heard`, core and server `prscenarios` and `prs` (open, work ledger, watch/restart, auto-fix, rebase, auto-merge, holdout scenarios, close and sweep close), and core and server `group`, `groups` and `group-start` (fan-out starts, validation, rollback, per-member profiles, serial dry-pass scoring, 1- and 2-reviewer runs, durable `_dispatch` journals, auto-land and PR dispatch, loser cleanup, `canBulkLand`, preflight invalidation, caller gate and restart adoption). canopy-server's own tests drive its routes over a real socket: the first-load reads, the 501s, a page's stream on the devices list and gone when it closes, the run routes, PR export and prune retention, and two servers on one config dir, where the second leaves the first one's flows and records alone. `land.test.ts` builds its entries with the queue's own `enqueue` and `advance`, which are not ported, so the Rust test writes the JSON those calls leave. The verbs' tests hand in a fake backend (`ask::tests::Fake`) as the TS tests hand in their own `ask`; `ask.rs`'s own tests run a raw HTTP server on a free port and check each way of not answering against the words Bun printed for it. No test makes a request to 127.0.0.1:7850.
- `canopy-auth`'s parity tests read fixtures the TypeScript wrote (`rust/crates/canopy-auth/scripts/gen-fixtures.ts`): what every route needs for 5,796 paths by 7 methods, 68,400 origin cases, and a `callers.json` the TS minted. The Rust reads that book, checks its 9 tokens and writes it back byte for byte; `scripts/check-rust.ts` checks the other direction.
- `bash scripts/rust-parity.sh [folder]` runs the TypeScript CLI and `canopy-rs` on the same folder against a scratch config dir and diffs tree, status, the bare form, version and a missing folder. On `~/dev` (175 lines of tree) every one came out byte-identical, with the last column (how long ago the newest commit was) masked because a scan of that size lets it tick over between the two runs. The script runs with `NO_COLOR`; under a real terminal (Python's `pty.spawn`) the colored tree of `~/dev/dev-tools` was byte-identical too, color codes and all.
- The same script then builds two identical sets of scratch repos (a bare origin, clones, a repo with no remote, a detached checkout), with names, dates and the global git config pinned so both sides make the same hashes, and runs each git step through both CLIs, stdout, stderr and exit code apart: commit's usage, no message, nothing staged, a missing repo, `--all` and `--push` (which rebases onto a newer upstream first); push fast-forward, usage, a missing repo, no remote and detached; pull usage, fast-forward and a held `index.lock`; and the atlas case, a push refused over an upstream amend and then `--drop-stale`. All 16 came out byte-identical. `CANOPY_PARITY_KEEP=1` keeps the scratch dir to read.
- The script diffs `canopy <verb> --help` and `canopy help <verb>` for all 62 words of `COMMANDS`, plus `canopy help` and `canopy --help`: 126 checks, all byte-identical.
- For the backend verbs it clears `CANOPY_API`, `CANOPY_TOKEN` and `CANOPY_BACKEND`, starts a scratch Bun server on a free port with its own config dir, and runs 32 steps through both CLIs: notes added (one with a reminder, one on a repo that does not exist, one read under `TZ=Asia/Tokyo`), listed, done, listed with `--all` and deleted; the usages; a note that does not exist; a `--backend` that is not an origin; a bogus `--token`; keep awake's status; issues and prs, with a repo and without; pr and pr rebase on a run that does not exist; and each verb pointed at a port nothing listens on. A note's id, which each side mints, is masked. All 32 came out byte-identical. Only calls that change nothing outside that scratch server run: no keep-awake mode, no real run.
- Before that server starts, the script seeds its config dir and HOME: a scratch repo with one commit, kit.json with a store target, two loadouts and defaults, two work items (one closed, so the work hub never moves it), a finished best-of-N group and a ready run whose repo does not exist, with a sensitive file waiting for approval. Then 56 more steps run through both CLIs: scenarios listed, added (by the TypeScript CLI, once) and run (the scenario runs `true` in the scratch repo); sweep with nothing to close, with `--yes`, and with a bad `--kind`; kit status and a dry-run apply; loadouts listed, as JSON, resolved in the repo and in one that does not exist; groups listed and a pick of a group that does not exist; work listed with filters, shown, exported and noted; the queue and collisions with and without a repo; `land` on the seeded run, which the scratch server refuses with "its diff could not be sorted" since its repo does not exist; and every verb's usages and a port nothing listens on. All 56 came out byte-identical. Nothing starts a run, a gate, a landing, a coordinator or an incubator stage.
- A third batch of steps covers the verbs ported since: the map section's listings, `--json`, stops, refusals and pages saved to each side's own copy (compared with `cmp`), capacity under two zones, costs over each window, the plugins listing against a stand-in plugin CLI, people's roster changes, clips (a file's raw bytes compared with `cmp`), worktrees with three kept trees, workflow listings, drawings and checks of scratch files, health listings, refusals, lint and init, and fr reserving on a scratch repo with its own bare origin. Steps that change the scratch server answer the same when run twice, work on an object of each side's own, or run after the TypeScript CLI cleared the way. In all the script runs 518 steps, every one byte-identical. No step starts a run, a flow, a heal, an analysis, a plugin install or a marketplace change.
- A fourth batch of steps covers run and runs (a run log seeded in its own format: kept transcripts listed, shown, exported and pruned, every refusal; no step starts a run, and every start names a repo the server does not scan), library on a scratch workspace with each side's adapter state compared file by file, library sync, helper's refusals and one full pair approved on the scratch server, push and source, coordinator (refused for want of a coordinator), mcp over a piped stdio session, tenants kept in scratch folders, auth against a second scratch server that enforces who calls (sign-in, an invite traded for a member's token, sign-out), secrets with a key made, replaced, unlocked and forgotten under a scratch passphrase in the scratch config dir, the incubator with four seeded projects none of which starts, new, and the ranger left off. That made 832 steps.
- A fifth batch covers the verbs ported in batch 5. 75 config-writer steps run `source add|rm` and `tenant register|unregister` on a config dir per side seeded with one shape each (none, empty, sources, tenants, peers, every field with junk, a JSON array, a string, a number, corrupt, a file serde_json cannot hold, a locked file, a folder not made yet), and compare every file left behind by mode and bytes. 32 spec steps run sync, check and status on scratch repos and diff the trees written, and 12 `spec drift` steps ask the scratch server, a dead port and a stand-in backend that sends converge events. 28 `secrets recover` steps recover scratch stores made with keys for the step, check 19 refusals, and have each side's recovery read by the other side's code; one helper-loop step runs each CLI's loop against the scratch server with stand-in `kitty`, `code` and `xdg-open` scripts that log their words and open nothing. 54 peers steps run on two scratch peers, a name nothing answers to and a mirror peer, with ssh a stand-in that runs that side's own CLI as the peer's gate, and compare every repo's HEAD, refs, config, status and files. In all the script now runs 1,009 steps, every one byte-identical.
- `bash scripts/rust-server-parity.sh` starts a scratch Bun server and a scratch canopy-server side by side on free ports, each with a copy of one seeded config dir and the same scan root, opens a page's stream on each and says which repos that browser has open, waits for both to deliver a seeded reminder on their first trigger tick (and compares the two `notes.json` files and the notes frames), then asks both for the 50 routes and queries the page reads on its first load and diffs the JSON with keys sorted and clocks masked: 49 matched on the Mac. The secrets route returned 501 on that host. It compares the trigger events and daily line each server's start and first tick wrote, makes the same note writes on both and compares each answer, the files and the frames, runs canopy-rs's `note` verb against each server, and compares the empty PR list, request validation and missing branch or watch responses. It also compares the public group list, the landing response, the terminal group actions and the unchanged group file. All 77 steps matched. `scripts/rust-health-parity.sh`, which it sources, seeds repo checks, canopy's layer, `capacity.json`, a statusline cache and stand-ins for codex, agy and docker, then compares the heal and repo-check routes, the capacity routes, both servers' `capacity.json` and `health-history.json`, the last health and capacity frames and canopy-rs's `health` and `capacity` verbs: 52 of 52 the same, and no heal runs. It exits 1 when anything canopy-server answers says something else.
- `bash scripts/rust-incubator-reader-parity.sh` compares 20 HTTP responses byte for byte with both servers reading the same fixtures through a symlinked launch root. It checks stable ordering, project detail after a record replacement, write refusals and the lock holder named by each server.
- `bash scripts/rust-stage-parity.sh` drives both servers side by side against the real TypeScript `startStageRunner` (`src/stage/runner.ts`) and stand-in `claude` (`fake-claude.ts`): `/api/incubator/stages` and `/api/health` (`canopy:stages`, `canopy:stage-login`) across fenced/token, unfenced/expired, runner-down, unisolated and off modes; seed git through `seedGitThrough` (`/api/tree`); seed run refusals (`branch`, `canopyTools`, `loadout`); a live stage run with permission prompt and stdin answer; a live stage workflow with a shell check running inside `startStageRunner` followed by all three built-in checks; and the 503 refusal when stages are off. 14 of 14 the same.
- `bash scripts/rust-shell-parity.sh` gives each server tmux on a socket of its own, opens one shell on each over the `/api/term` websocket as the page does, and drives both through the same steps (output, resize, screen, watched, agent and transcript lookup, a rename and a place, the socket leaving, the shell's end). The same fixture compares repo mentions and resumable lists, image uploads and their bytes, permissions and errors, and the four routes as a team-scoped caller. All 45 checks matched.
- `bash scripts/rust-trigger-parity.sh` sends the same trigger requests to both servers and compares each answer, the two `triggers/events.json` files and the frames: rules created, edited and deleted in triggers.json by hand, every service's hooks, fires, polls, stop, resume, retry and dismiss with their refusals, and the Linear install up to the code trade. A second pair runs on a config dir whose flows lock a live process holds. A third pair has the stand-in claude on its PATH and fires through the engine's start: a fire refused for a workflow that asks, one whose step's profile this backend lacks, and the fires that cut a branch for a run, a flow or a schedule, two of them opening a PR once ready. 100 of 100 the same.
- `bash scripts/rust-landing-parity.sh` seeds two repos (ten branch records, two orphan worktrees, notices, a holdout set with a judge scenario) with git dates pinned in the servers too, so a rebase on either side makes the same commit. It lands with and without approval, puts two branches on one line, turns a gate red, and runs drops, seen, land-all, orphans and the judge hold, then branch runs on the stand-in claude in a third repo: one that lands on its own, one sent back red and its fix, a follow-up and a resume, two checkout runs that collide, and a dismissal. After each step it compares the answer, the record files byte for byte, each copy's commits, branches and worktrees and the `landing` frames: 66 of 66 the same.
- `bash scripts/rust-pr-parity.sh` compares 33 PR-watch checks using local bare remotes, a stand-in ssh transport and a stand-in `gh`. It covers authentication, rejected pushes, failed creation, simultaneous draft opens by branch and run ID, the repo's auto-merge default, the work item, the landing mark and initial watch file, live polling, `set` (`autoFix`/`autoMerge`), `rebase` with lease push and moved refusal, review-rule screening on a sensitive file, auto-merge with branch/worktree cleanup and work-item close, `close`, capacity and run prune with a live PR watch, and restart adoption stripping stale `rebasing` markers.
- `bash scripts/rust-groups-parity.sh` drives best-of-N groups end to end on both servers using scratch repos and the stand-in claude (`FAKE_CLAUDE_MODE=compare`): validation refusals, a 2-member auto-land group with per-member profiles (scoring, comparison, auto-land, loser cleanup), a 2-reviewer group whose reviewers disagree, bulk `land-all` gating before and after a manual pick, a red-gate group (`needs-you` without a reviewer) dropped with a kept member (`keptUntil`), server restart adoption, and `canopy-rs groups` CLI output. It compares every HTTP response, `/api/groups`, `/api/landing`, the group files on disk (`_dispatch` and `keptUntil` included), and git commits/branches: 39 of 39 the same.
- `bash scripts/rust-run-parity.sh` gives each server three repos (one on claude, one routed to codex, one to Antigravity) and runs on the stand-ins: on claude a job whose prompt is answered, a chat, an interrupt, a stop while a prompt waits, naming, a CLI that dies, the usage limit, a plan approved, a side question with another model, every route's refusals, a dismiss, the lists, an export and canopy-rs's `runs` verbs; on codex and agy the same kinds of turns with their own wire, a refused thread, a signed-out agy and a newer codex; last, `canopy run` starting a branch run on each server. It compares every answer, the run frames, each run log (run.json, the wire, index.json) and each stand-in's argv and stdin: 197 of 197 the same, with no 501.
- `bash scripts/rust-flow-parity.sh` runs flows on one repo with committed workflows and a modes file that makes one step manual: a passing and a failing check, a held step and its go, a stop mid-turn, the pickup of a seeded stopped flow on its branch, a gated stop and its dismiss, and a flow left mid-turn when both servers stop, which comes back and finishes after they start again. It compares every answer, the flow and run frames, the flow records, each run log and what the stand-in claude was told: 51 of 51 the same, with the one start whose modes file is not JSON answering 501 and listed apart.
- When health, capacity and triggers still answered 501, the built page, served by each server from the parity script's seeded config dir, was loaded at 1400 and 390 px in headless Chromium (`scripts/browser`), with no page error on either. Every first-load request answered the same status but `/api/health`, `/api/capacity` and `/api/triggers`, which canopy-server then answered 501. What the two pages showed differed by those alone (the Bun page's health dot and count, which also push its notes chip into the "more" menu) and by clock words, since the second page loaded a minute later. A shell opened on canopy-server from the page at 1400 px and on a 390 px phone took typing on both, followed a resize, and closed on both screens.
- Under `script` (a real terminal), a push to a local server that answers 401 failed at once in both CLIs with the same bytes, Bun's red error included: git found no terminal to ask for a username on. The Rust exec had put a timed command in a process group of its own, which kept the terminal, so git would have stopped on a prompt it could not read until the 15-minute timeout. It now calls `setsid` as Bun's `detached: true` does.
- `canopy-server` was run on a scratch port and config dir against the real `dist/web`: the page and its assets load, `/api/tree` returns the scan, a cross-site Origin gets `{"error":"Foreign origin"}`, the stream says `: hello`, and with `CANOPY_CALLERS=log` it prints the TS's own "callers: would refuse" lines. It wrote nothing to its config dir.

No speed claim yet. Timings taken on 2026-11-27 ran on a machine at a load average near 90, and a single run of either CLI on `~/dev` varied from 7 to 40 seconds.

## Rules for the rest of the port

- One copy of each helper. A JavaScript rule goes in canopy-core's `js.rs`, `pathx.rs`, `jsjson.rs` (JSON.parse and JSON.stringify for records passed through) or `fserr.rs` (a file error in Bun's words), or canopy-cli's `jsdate.rs` (`toLocaleString`; `toISOString` is `js.rs`'s `iso_string`), and a time as typed in canopy-core's `cron.rs`, the palette and red errors in canopy-cli's `render.rs`, a request to a backend through `ask::Client` (`request` for one that is not a JSON answer), and the roles in canopy-core's `people.rs`. A verb that needs a helper another verb owns moves it to one of these instead of copying it.
- State files round-trip byte for byte. A Rust module that writes a file the TypeScript also writes (config, callers, runs, notes, anything under `~/.config/canopy/` or a repo's `.canopy/`) must write what the TS would write, key order and trailing newline included, and read what the TS wrote. `serde_json` has `preserve_order` on for this.
- JavaScript's rules where output is compared: `pathx.rs` has Node's `path` functions, UTF-16 lengths for padding, JavaScript's sort order (`locale_cmp`, with ICU's order for ASCII punctuation), JavaScript's whitespace for `trim` and `\s` (`JS_S`), and a field that is absent in TS JSON is `skip_serializing_if` in Rust while a `null` one is a plain `Option`. `js.rs` has what a template's `${x}` prints for a JSON value (`undefined`, `null`, `[object Object]`), `String(n)`, `Number(s)`, `Math.round`, `toFixed` (an exact tie rounds away from zero), `Object.keys()` order, `JSON.stringify` of a number and of a whole value, a cut in UTF-16 units as `slice` cuts (`slice_units`, half of a pair printed as U+FFFD), and the truthiness and `??` reads of a field, which differ for `0` and `""`. `jsdate.rs` prints `toLocaleString()` as Bun does, always en-US ("12/1/2026, 9:00:00 AM") in the zone `TZ` names, whatever `LANG` says. With `TZ` unset, Rust takes the zone from `/etc/localtime`'s data and Bun from its name; in canopy's containers on the mini `Etc/UTC` holds Los Angeles's rules, so run the parity scripts with the shell's `TZ` kept.
- canopy-rs builds from one file outside `rust/`: `src/core/help.ts`, read with `include_str!`. The page imports that file too, so it stays where it is after the cutover; a test fails if `HELP_TEXT` ever interpolates.
- No Rust test makes a request to `127.0.0.1:7850`, the live server's address. A verb's test hands in a fake backend; a test of the client runs its own server on a free port.
- A run in a test or a parity step uses only the stand-ins in `src/core/testdata/` (`fake-claude.ts`, `fake-codex-app-server.ts`, `fake-agy-acp.ts`), behind scripts on a scratch PATH that leaves out the real `claude`, `codex` and `agy`, with a scratch HOME and CODEX_HOME. Each parity script that starts a run checks with `which -a` that only the stand-ins are found before either server starts.
- Test against a scratch `CANOPY_CONFIG_DIR` and a port other than 7850, never the live server's state.
- Port a module with its tests. A behaviour the TypeScript tests check is a Rust test too.
- Tests run on macOS and Linux, so a test that shells out uses flags both BSD and GNU tools take.
- Blocking file work in async code goes through `spawn_blocking`; the scan's eight-at-a-time workers share one task.
- `unsafe_code` is denied workspace-wide; `rustix` covers signals. The one exception is `new_session` in `exec.rs`, a `pre_exec` hook that calls `setsid(2)`, because `CommandExt::setsid` is still unstable (rust#105376) and a timed command must lose the terminal as Bun's detached child does.
- Do not touch the Dockerfile, the compose files or the launchd agent for the port. The cutover changes them, once, with Eric's yes.

## What comes next

In about this order, each its own task:

1. The incubator keeper and coordinator. Seed runs and workflow shell checks use the stage runner. The keeper still needs project creation, deployment and source validation for a keeper-owned pick, stage orchestration and recovery of seed flow records after restart. The coordinator still needs its own runner wiring.
2. The rest of a run's start: applying loadouts, canopy's tools for a run (`server/runtools.ts`), consulting remembered rules in the runner, wiring transcript cuts and handoff briefs into the fork route, and Jev's verdict and judge gates.
3. The rest of shells: restore, say, moves, a plain pty, shells in kept worktrees, and the keep pass.
4. The Library, people's roster changes and invites, and tenants, on the server.
5. The outside services the trigger engine reaches through `TriggerOutside`: gh, Forgejo, Sentry, Linear and the ranger's DM.
6. The separate processes: `src/stage`, `src/egress`, `src/secrets`.
7. The local CLI verbs `ui`, `open`, `launch` and `ws`.
8. The cutover: the launchd agent, the compose images and `canopy` on PATH switch to the Rust binaries, with the TS kept one release for a rollback. Eric said yes on 2026-11-27. It runs once canopy-server does what the Bun server does for runs, shells, flows and the landing queue, not when the first load stops answering 501: a server that renders the board but cannot start a run or open a shell would take canopy away on every screen, and the restart would end live runs and lock the secrets key. Runs on all three harnesses, flows, the landing queue, best-of-N groups and the PR watch now run in canopy-server; what is still short is the coordinator and the incubator's stages, the rest of a run's start, and the rest of shells (steps 1 to 3). Swapping only the CLI on PATH ahead of the server is not part of that yes.

The 2026-11-30 cutover check found 18 saved seed flows and one equipped branch flow on the mini, all terminal. On a scratch server with those record types, the Rust flow list, fleet list and landing queue all returned HTTP 501. Verify restoration against these records before switching the shared backends.

## Every module

Status is `ported` when the module's behaviour and tests are in Rust, `partial` when some of it is (the notes say what), and `not started` otherwise. Line counts are the TypeScript file's.

### src/core

| Module | Lines | Status | Rust | Notes |
|---|---:|---|---|---|
| `access.ts` | 122 | partial | core `meta.rs` | listRemotes only |
| `acpfold.ts` | 379 | ported | core `acpfold.rs` | text steps grow through `FoldOut::text_set`; kept-wire replay uses the same reducer |
| `actions.ts` | 576 | ported | core `actions.rs` | every prompt byte for byte, checked against 144 the TypeScript wrote (`actions/prompts.json`); `checkWhen` and `busyWith`; a cut through a surrogate pair prints U+FFFD |
| `activity.ts` | 811 | ported | core `activity.rs` | transcript discovery, incremental reads and activity summaries |
| `agent.ts` | 66 | partial | core `agent.rs` | `normalizeAgent` and `sameAgent`; no `describeAgent` or `withHarness` |
| `agentscan.ts` | 361 | ported | core `agentscan.rs`, `procs.rs` | the process table's agents, `ps` and `/proc` parsing, the under-test and container marks, an agent's tree, and the working, idle and unknown states between scans; the stat line and boot time cases are tested in `procs.rs` |
| `agentstatus.ts` | 152 | ported | core `agentstatus.rs` | a card's finer state with its pulse and asks, the few-word line, background work, long calls, stalls and `samePulse` |
| `antigravity.ts` | 614 | ported | core `antigravity.rs` | a prompt the runner's stop answered waits for `stop()`; the `drained` option waits after each line until canopy-server's hook task has caught up (through `codexrpc.rs`) |
| `applied.ts` | 33 | ported | core `applied.rs` | last-applied rotation stamps per sink and key |
| `archify.ts` | 327 | partial | core `archify.rs` | the types, `isArchifyPick`, `isPlainName`, `archifyLine`, `checksWord`, `typeWord` |
| `archifyvendor.ts` | 50 | not started |  |  |
| `archive.ts` | 23 | not started |  |  |
| `awake.ts` | 191 | not started |  |  |
| `backendid.ts` | 28 | ported | core `backendid.rs` |  |
| `backends.ts` | 50 | ported | core `backends.rs` | the config's list and this backend's name |
| `branchtrees.ts` | 464 | partial | core `branchtrees.rs` | `parseTreesRecord`, `listTreeDirs` (given the repo's folder), `treeStatus`, `TREES_RECORD`, `TREE_PORTS_DEFAULT`; making, merging, syncing, slugs and ports wait on the server |
| `browse.ts` | 88 | not started |  |  |
| `build.ts` | 50 | ported | core `version.rs` |  |
| `builtincheck.ts` | 81 | ported | core `builtincheck.rs` | all three built-ins, the keeper callback for a pick, file errors and unknown names. Payloads outside serde_json's range (such as escaped lone surrogates) return a parse error |
| `callers.ts` | 314 | ported | auth `rights.rs` | checked against 5796 paths x 7 methods the TS answered |
| `canopymcp.ts` | 402 | ported | cli `canopymcp.rs` | in the CLI crate for canopy-auth's `allows`; a fold reads a missing list as empty where Bun throws |
| `capacity.ts` | 679 | ported | core `capacity.rs` | the `_in` forms take the backend's zone; a hit read back from `capacity.json` is kept as written; `CapacityHeld` and `CAPACITY_HELD_ERROR`; core `store.rs` writes the config's capacity through this `normalizeCapacity`; `stands_until` is `hitStands`'s test on a bare `resetsAt`, for the CLI |
| `cards.ts` | 67 | ported | core `cards.rs` |  |
| `chan.ts` | 319 | not started |  |  |
| `check.ts` | 145 | ported | core `check.rs` | `runCheck` (local, over ssh, with a stage's env, and through `StageClient` via `run_check_stage`), `checkGates`, `gatesCheck`, `gateTools`, `runGate`, `runScenario`, `ledLine`, `capped` |
| `claudedrive.ts` | 794 | ported | core `claudedrive.rs` | filters built-in mentions from the init frame’s slash commands; stderr awaited up to 1 s at exit; a reply's waiter acts before the next wire line; the `drained` option waits after each line until canopy-server's hook task has caught up |
| `claudefold.ts` | 276 | ported | core `claudefold.rs` | the `FoldOut` trait, which the codex and agy folds share |
| `cli.ts` | 14 | not started |  |  |
| `client.ts` | 57 | partial | auth `origin.rs` | isLoopback and isLoopbackHost only |
| `clips.ts` | 504 | partial | core `clips.rs` | `CLIP_FILE_MAX`, the secret checks, `textHead`, the UTF-8 read, `sniffType`, `sizeWord`, `clipKey`, the order, the kinds, `clipLine`, `agoWord`, `isClipId`, `sourceOf`, `clipLabel`, `parseDevice`, `parseFile`, `fileName`, `mediaType`, `parseClip`, `parseClips`, `pruneClips`; not `putClip`, `takeClip`, `applyClips`, `mintClipId`, `clipText` or the swatches |
| `codexfold.ts` | 368 | ported | core `codexfold.rs` | its cases live in codexrun.test.ts |
| `codexrpc.ts` | 363 | ported | core `codexrpc.rs` | the JSON-RPC client both drivers use; a chunk's answers reach their waiters after its last line; `RpcOptions::drained` is awaited after each line, before the next is dispatched |
| `codexrun.ts` | 1100 | ported | core `codexrun.rs` | the real-codex test left out; the `drained` option waits after each line until canopy-server's hook task has caught up (through `codexrpc.rs`) |
| `codextrust.ts` | 80 | ported | core `codextrust.rs` |  |
| `compose.ts` | 92 | not started |  |  |
| `coordinator.ts` | 1104 | ported | core `coordinator.rs` | plan validation, card edits, scheduling and settlement. The server coordinator still needs its runner wiring |
| `cors.ts` | 33 | ported | auth `cors.rs` |  |
| `costledger.ts` | 172 | ported | core `costledger.rs` | monthly JSONL journal, price loading/enrichment, session totals and ordered RunCosts tracking; server ingestion remains TypeScript |
| `costs.ts` | 238 | ported | core `costs.rs` | price parsing, model and wildcard lookup, estimates, cumulative run deltas, group-aware ledger row parsing, and six-hour sane time bounds; server ingestion and costsheet reporting remain separate |
| `costsheet.ts` | 273 | ported | core `costsheet.rs` | cost lines by service, repo and run, archive `sessionLines`, `windowStart`; the four-argument sheet API still derefs to the legacy totals shape so the current CLI output stays unchanged |
| `cron.ts` | 246 | ported | core `cron.rs` | `parseCron`, `expandCron`, `isCron`, `CRON_MAX`, `parseWhen` (an ISO date read as Bun's Date reads it, a clock change by its compatible rule), `leadingWhen`, and `nextFire` with the clock-change rules, and `lastClock` for the ranger’s daily fresh start |
| `deploy.ts` | 190 | ported | core `deploy.rs` | deploy validation, Vercel commands and smoke checks |
| `diagnosis.ts` | 312 | partial | core `diagnosis.rs` | the folder and page names, the languages, `diagnosisLine`, `changesLine`, `othersLine`, `languageWord`, `diagnosisFailure` |
| `digest.ts` | 111 | ported | core `digest.rs` |  |
| `driver.ts` | 722 | ported | core `driver.rs` | the `RunDriver` trait with `DriverCaps`; `RunCtx` behind one mutex; prompts parked synchronously |
| `emulatord.ts` | 236 | ported | core `emulatord.rs` | through the `Desk` (`desk.rs`); there is no TS test file, so its Rust tests run on the `Recorder` |
| `emulators.ts` | 246 | ported | core `emulators.rs` | `numeric_cmp` stands in for ICU's numeric collation; a name cut at 80 UTF-16 units through a pair keeps U+FFFD where JavaScript keeps half the pair |
| `envnames.ts` | 83 | ported | core `term.rs` | `takeTriggerSecrets` is `trigger_secrets`, which leaves the process env alone (shells drop the prefix in server `terms.rs`) |
| `evidence.ts` | 37 | ported | core `evidence.rs` |  |
| `exec.ts` | 287 | ported | core `exec.rs` | exec, onHost, git, binary gitToFile, the seed guard's hook (`SeedGitHook`); a timed command gets a session of its own, as Bun's detached child does |
| `explain.ts` | 1296 | ported | core `explain.rs` |  |
| `export.ts` | 110 | ported | core `export.rs` |  |
| `favorite.ts` | 32 | not started |  |  |
| `filekind.ts` | 62 | not started |  |  |
| `finder.ts` | 161 | not started |  |  |
| `firebase.ts` | 131 | ported | core `firebase.rs` | config validation, CLI arguments and Firebase output parsing |
| `floorplan.ts` | 221 | partial | core `floorplan.rs` | `floorplanLine` only |
| `floorplanvendor.ts` | 165 | not started |  |  |
| `flow.ts` | 1959 | ported | core `flow.rs`, `flowrun.rs` | the whole engine, on the real runner through `FlowRunner` (`flowrun.rs`); 14 recorded scenarios leave the records the TypeScript engine leaves; the stage-runner release case of `flow-runner.test.ts` is ported too |
| `flowgraph.ts` | 119 | ported | core `flowgraph.rs` |  |
| `flowmodes.ts` | 58 | ported | core `flowmodes.rs` | a file that is not JSON is named without JavaScriptCore's words (`MODES_NOT_JSON`) |
| `flowstore.ts` | 250 | ported | core `flowstore.rs`, `flowslock.rs` | records checked byte for byte against `testdata/flows`; the lock (`lockFlows`, `FlowsLock`, `releaseLock`, `bootedAt`) in `flowslock.rs`, with `held_here` and `held_elsewhere` |
| `forge.ts` | 224 | not started |  |  |
| `forgejoissues.ts` | 85 | partial | server `triggers.rs` | `openedComment`, `fixedComment` and `landedComment`, private to the trigger hub; the calls to Forgejo are not ported |
| `forkcut.ts` | 164 | ported | core `forkcut.rs` | transcript cuts, duplicate-step matching, Claude transcript discovery and private cut placement; the HTTP fork route remains outside this port |
| `fr.ts` | 126 | ported | core `fr.rs` |  |
| `gatename.ts` | 4 | not started |  |  |
| `gates.ts` | 132 | ported | core `gates.rs` | a file that is not JSON is flagged, since JavaScriptCore's words are not copied |
| `git.ts` | 1309 | ported | core `git.rs`, `gitwrite.rs` | the read half in `git.rs`; commit detail, diff, stage, commit, push, pull and the lock sweep in `gitwrite.rs`, with `GitError` in place of the TS error classes |
| `github.ts` | 122 | not started |  |  |
| `going.ts` | 55 | not started |  |  |
| `group.ts` | 238 | ported | core `group.rs` | member profiles, settling, winner selection, reviewer agreement, compare parsing and prompts, file spread and state words |
| `guards.ts` | 121 | not started |  |  |
| `handoff.ts` | 93 | ported | core `handoff.rs`, cli `transcripts.rs` | step selection, step summary, changed-file detection, fenced handoff brief and `forkLine`; TS fixture parity in core tests, with the CLI reusing the JSON wrapper |
| `harness.ts` | 284 | ported | core `harness.rs` | the table, models, efforts, the cross-harness checks and every argv builder (`splitArgs`, `agentArgs`, `agentArgv`, `resumeArgv`, `continueArgv`, `resumeKindArgv`, `withProviderFile`, `tomlString`) |
| `harnessshare.ts` | 201 | partial | core `harnessshare.rs` | no `barWidths`, `cardsOf`, `harnessSlot` or `weekKey` |
| `health.ts` | 130 | ported | core `health.rs` | the model and its types |
| `help.ts` | 283 | ported | cli `help.rs` | `HELP_TEXT` is read from this file at build time; `asksHelp` sits in `main.rs` |
| `helper.ts` | 231 | ported | core `helper.rs` | intents and registrations as JSON in the TypeScript's key order |
| `helperd.ts` | 267 | ported | core `helperd.rs`, cli `helperd.rs` | `helperUrl`, `helperName`, `localOpeners` and `runIntent` in core over the `Desk`; `runHelper` (the ticket, the websocket, the ping deadline, the retry) in the CLI |
| `herdr.ts` | 248 | ported | core `herdr.rs` | `open_herdr` through the `Desk` |
| `history.ts` | 248 | ported | core `history.rs`, server `settings_reads.rs` | `locateHistory`, `RING_DAYS`, the projects/activity overview, local-day windows and failure fallback; session listing/detail/search and the Obsidian/plain note opener, with the existing server overview cache |
| `historymerge.ts` | 32 | ported | core `historymerge.rs` |  |
| `host.ts` | 110 | ported | core `host.rs` |  |
| `improvements.ts` | 94 | ported | core `improvements.rs` | reads and serialized updates of the incubator’s advice files |
| `incubator.ts` | 1865 | not started |  |  |
| `issue.ts` | 243 | not started |  |  |
| `jev.ts` | 114 | ported | core `jev.rs` | the gateway key read, the question sets sent, retries, timeouts and the error words; nothing in canopy-server calls it yet |
| `keep.ts` | 262 | ported | core `keep.rs` | records, retention/lost lookup, agent and argv detection, history clipping/counting, compact kept/replay files, banners, replay command quoting, continue/resume lines and card session lookup; server keep/sweep wiring remains a separate integration pass |
| `kit.ts` | 714 | ported | core `kit.rs` | manifest parsing and skill, MCP and tool planning |
| `kitapply.ts` | 142 | not started |  |  |
| `kitfake.ts` | 42 | ported | core `kitfake.rs` | stand-in Claude CLI for kit tests |
| `kitmcp.ts` | 404 | not started |  |  |
| `kitscan.ts` | 359 | not started |  |  |
| `landing.ts` | 386 | ported | core `landing.rs` | every export; ties in the queue's order follow `locale_cmp` (ICU's order for ASCII); a tail cut through a surrogate pair keeps U+FFFD |
| `launch.ts` | 292 | partial | core `launch.rs` | `normalizeLaunch` and `isDefaultLaunch`; no release assets, builds or the launch |
| `launcher.ts` | 838 | not started |  |  |
| `leftovers.ts` | 127 | ported | core `leftovers.rs` | which making folders, shared copies, mirrors and dismissed records are old enough to go, and which a listed sprout still holds |
| `library.ts` | 252 | partial | core `library.rs`, cli `library.rs`, auth `origin.rs` | `libraryArgs`, `libraryStateDir`, `libraryCommand` and the origin gate; not the `Library` worker or `libraryCall` |
| `libsync.ts` | 432 | partial | core `store.rs` | `LIBRARY_SYNC_MODES` only |
| `loadout.ts` | 482 | ported | `canopy-core::loadout` | parsing, defaults, cards, per-run equipment, skill overrides and provider settings; live run application remains pending |
| `mentions.ts` | 310 | ported | core `mentions.rs` | command, skill and plugin scans, cached per repo, served by `GET /api/repos/mentions` |
| `meta.ts` | 261 | ported | core `meta.rs` |  |
| `move.ts` | 243 | ported | core `session_move.rs` | `movePath`, `rewriteTranscript`, `placeTranscript`, `transcriptConflict`, `endAgent` and `moveFileList`; `QUIT` is `quit_command`; the move routes still answer 501 |
| `notes.ts` | 133 | ported | core `notes.rs` | the record, `openNotes`, `sortNotes`, `dueWord`, `noteText` (a cut through a surrogate pair ends in U+FFFD), `mintNoteId`, `isDue`, `remindDue` and the file read back; a lone-surrogate escape reads as U+FFFD rather than making the file look empty |
| `offer.ts` | 35 | ported | core `offer.rs` | permission rules the prompt can offer to remember |
| `openers.ts` | 737 | partial | core `openers.rs`, `term.rs`, `types.rs`, server `harnesses.rs` | everything `runIntent` reaches, run through the `Desk`; `findBinary`, `LoginHarnesses`, `harnessesFrom`, `backendCaps`, `sshSessionArgs` for a shell and `isOpenerId`; not the login-shell probe, `availableHarnesses`, `hostOpeners`, `hasBinary` or `missingHarness` |
| `panesizes.ts` | 129 | partial | core `screenlayouts.rs` | the panes table and `parsePaneSizes` |
| `passkeeper.ts` | 93 | not started |  |  |
| `paste.ts` | 63 | ported | core `paste.rs` | image names, shell quoting, file storage and expiry for shell pastes and preview pictures |
| `peers.ts` | 219 | ported | core `peers.rs` | `Peer` is a struct whose `alias: None` is a local peer; JavaScript's `i` flag and `.` are kept in the missing and unreachable words and the globs |
| `peersync.ts` | 1494 | ported | core `peersync.rs` | every pass, the gate's checks, take, track, seed, clone and reset; `syncRepo` and `syncAll` hand back a shared future; the `GIT_*` variables are left out of each command (`exec::forget_env_prefix`) rather than deleted from the process |
| `people.ts` | 486 | ported | core `people.rs` | role words, roster validation and storage, team folders, invites and activity labels |
| `pickscript.ts` | 236 | ported | core `pickscript.rs` | `PICK_SCRIPT` and its constants, checked byte for byte against the TypeScript source; its other cases sit in `preview.test.ts`, which waits on `preview.ts` |
| `pluginfake.ts` | 177 | not started |  |  |
| `plugins.ts` | 426 | ported | core `plugins.rs` | catalog and settings parsing, operation planning, CLI arguments and result handling |
| `pluginscan.ts` | 289 | not started |  |  |
| `ports.ts` | 277 | not started |  |  |
| `pr.ts` | 250 | ported | core `pr.rs` | `gh` responses, merge and rebase decisions, polling, fix prompts and the PR body |
| `presence.ts` | 95 | ported | server `presence.rs` | `parseStream` and `devicesOf` |
| `preview.ts` | 480 | not started |  |  |
| `previewPublic.ts` | 34 | not started |  |  |
| `procs.ts` | 184 | ported | core `procs.rs` | pid, ppid, comm, state, CPU and start time from a stat line, the boot time, a cmdline's words, a Mac's `ps` lines, the walk and `processTree` |
| `providers.ts` | 212 | ported | core `providers.rs` | provider settings, environment resolution and per-machine plans |
| `prscenarios.ts` | 57 | ported | core `prscenarios.rs` | `PASS_FAILED`, `scenarioHold`, `holdPass`, `settlePass`, `failPass` |
| `push.ts` | 351 | not started |  |  |
| `ranger.ts` | 365 | ported | core `ranger.rs` | settings normalization and patching, sanitized argv, hello and brief construction, freshness/quiet/trust rules, wake input/read-back/rendering and cron timing; live server start/delivery remains in the server row |
| `redact.ts` | 121 | ported | core `redact.rs` |  |
| `remember.ts` | 265 | ported | core `remember.rs` | rule matching, scopes, on-disk path containment and `remembered.json` persistence; runner and session integration remains pending |
| `remote.ts` | 75 | ported | core `remote.rs` |  |
| `repohealth.ts` | 203 | ported | core `repohealth.rs` | `mergeChecks` and `blockedWhy`; bad JSON is worded by serde, so a route that would show it answers 501 |
| `retro.ts` | 374 | ported | core `retro.rs` | retro records, decisions, advice parsing and folding |
| `review.ts` | 356 | ported | core `review.rs`, `glob.rs` | whether a JS or TS change is only comments or format is asked of Bun's transpiler (`bun -e`); JSON-parse words are serde's and flagged |
| `route.ts` | 406 | partial | core `route.rs` | profiles, roles and repo overrides read back, `GET /api/agents`'s shape, and the resolver a start reads (`resolveAgent`, `resolveClaude`, `roleTakes`, `roleRefusal`, `claudeOnlyTask`) |
| `runerror.ts` | 55 | ported | core `runerror.rs` |  |
| `runlog.ts` | 536 | ported | core `runlog.rs` | gzip by flate2 (the same text, other bytes) |
| `runname.ts` | 134 | ported | core `runname.rs` |  |
| `runnamer.ts` | 83 | ported | core `runnamer.rs` |  |
| `runner.ts` | 1267 | partial | core `runner.rs` | live runs on Claude Code, codex and Antigravity (`defaultDriver`, `startArgv`), in the checkout, on a branch, or through the stage/coordinator runner (`stage_exec`, `coord_exec`, `track`, `live_in`, `live_any`, `stage_alive_in`, `when_quiet`, `hold_quiet`); no `rememberScope` |
| `runtools.ts` | 48 | ported | core `runtools.rs` |  |
| `scan.ts` | 393 | partial | core `scan.rs` | local and ssh sources; forgejo sources are not |
| `scenario.ts` | 159 | ported | core `scenario.rs` | settings that are not JSON are worded by serde and flagged |
| `scope.ts` | 353 | ported | core `scope.rs` | folder rules, route classification and filtering of responses and events |
| `screenlayouts.ts` | 332 | partial | core `screenlayouts.rs` | the presets, the recommended layouts and the profile checks; matching a profile to a screen is the page's |
| `search.ts` | 86 | not started |  |  |
| `secretcrypt.ts` | 123 | ported | core `secretcrypt.rs` | age read by the `age` crate and written from ring and scrypt in age-encryption 0.3.1's layout (the crate's writer adds a grease stanza); ed25519 through ring in WebCrypto's PKCS#8 v1 and raw forms; no post-quantum or tag recipients |
| `secretfile.ts` | 348 | partial | core `secretfile.rs` | the checks, types, `canonical`, `serializeFile`, `emptyFile`, `signFile`, `verifyFile`, `parseSecretFile`, `usedBy`, `recipientsFor`, `recipientKeys`, `fileProblems`; not `formatOf`, the MCP sink ids, `stackFor`, `impactOf`, the reach words or `metaOf` |
| `secretimport.ts` | 183 | not started |  |  |
| `secretlocal.ts` | 473 | partial | server `settings_reads.rs` | the `localPaths` names, the pin and remote check, and `info()` of a reader with nothing pinned |
| `secretmcp.ts` | 68 | not started |  |  |
| `secretsclient.ts` | 36 | not started |  |  |
| `secretwire.samples.ts` | 42 | not started |  |  |
| `secretwire.ts` | 300 | partial | core `secretwire.rs` | the proposal, pending and passphrase limits, `proposedWords`, `skippedWords` |
| `seed.ts` | 380 | ported | core `seed.rs` | `makeSeed` (a fresh repo or a clone built aside, its settings, `.canopy` and hooks stripped, no token left behind), `commitSeed`, `removeSeed`, `readSeed` and `writeSeed` with their link and path refusals |
| `seedgit.ts` | 237 | ported | core `seedgit.rs` | the stage runner's side of the hook waits on src/stage |
| `seedmirror.ts` | 173 | ported | core `seedmirror.rs` | every export; bundle HEAD parsing and bundling through the seed-git seam, held/empty/refusal handling, per-seed serialized mirror sync, detached HEADs, ref pruning and temporary-bundle cleanup; checked with scratch git repositories |
| `seedsource.ts` | 282 | ported | core `seedsource.rs` | `extendTarget`, `upstreamLicense` and the rebuild for extend and renovate, with each rerun after a cut swap |
| `sessionrules.ts` | 62 | ported | core `sessionrules.rs` | which kept rule answers a session's call, by repo, key and the project's edge |
| `sessions.ts` | 390 | ported | core `sessions.rs` | Claude and Codex session discovery, lookup and resume command construction. `GET /api/repos/resumable` lists both harnesses by modification time |
| `shellname.ts` | 12 | ported | core `shellname.rs` |  |
| `shellwords.ts` | 359 | ported | core `shellwords.rs` |  |
| `shipper.ts` | 682 | ported | core `shipper.rs` | ship plans, deployment checks and state transitions with injected external operations |
| `sidequestion.ts` | 75 | ported | core `sidequestion.rs` |  |
| `sinks.ts` | 412 | not started |  |  |
| `sinkssh.ts` | 129 | not started |  |  |
| `sinksync.ts` | 138 | not started |  |  |
| `spec.ts` | 192 | ported | core `spec.rs` | load, plan, sync and state |
| `sprout.ts` | 918 | partial | core `sprout.rs` | `STAGE_WORKFLOWS`, `oneLine`, `urlWithoutSecret`, `githubRepo`, `repoPage`, `handOffText`, SHIP and HAND_OFF, `isOwnStep`, `sproutEnded`, `lastDone`, `nextWorkflow`, `parsePick`, `pickRefusal`, `phaseRefusal`, `isSeedId`, `handOffFlag`, `textWithoutSecrets`, `isSproutId`, `parseSproutRecord`, `inputsIndex`, `parseQuestions` |
| `sproutnote.ts` | 204 | ported | core `sproutnote.rs` | every export: project markdown, daily note paths/heads/lines and capped queue, note naming and legacy markers; `ymd`/`ymd_in` share the date helpers |
| `sproutstore.ts` | 177 | ported | core `sprout/records.rs` | `SproutFiles` persistence, raw inputs, run answers, dismissal, ordered saves and root-filtered listing; record and answer files match the TypeScript JSON bytes and private modes |
| `stageclient.ts` | 497 | ported | core `stageclient.rs` | `StageClient` (`spawn`, `exec`, `git`, `gitToFile`, `hello`, `busy`, `watch`, `fenceNow`, `fenceRefusal`, `claudeNow`, `probeNow`, `harnessesNow`), `seedGitThrough` and `holdQuiet` |
| `stageshare.ts` | 142 | ported | core `stageshare.rs` | the workspace snapshot, a sprout's inputs and record under the share, unshare, and userinfo taken out of every url |
| `stagetoken.ts` | 172 | ported | core `stagetoken.rs` | the token found in a stream and masked on the screen, `stage-token`'s words, the hosts and folders, and the save |
| `stagewire.ts` | 391 | ported | core `stagewire.rs` | every frame, parser, encoder, refusal, `childEnv`, `gitEnv`, `loginEnv`, `passEnvNames`, `proxyEnv`, login/probe words and base64 chunking |
| `stalecopy.ts` | 186 | ported | core `stalecopy.rs` |  |
| `stall.ts` | 95 | ported | core `stall.rs` |  |
| `steer.ts` | 68 | ported | core `steer.rs`, `tmux.rs` | a pane's choice, Codex's agent list and the words' checks; the steer buffer and `typedAsEmpty` cases are tested in `tmux.rs` |
| `store.ts` | 698 | partial | core `store.rs`, `warm.rs`, `history.rs`, `ranger.rs` | the whole `normalize`, `loadConfig`, `loadConfigReadOnly`, `saveConfig`, `withConfig`, `slugify`, `uniqueId`, `defaultLabel`, `addSource`, `removeSource` and `providersDir`, checked byte for byte against what the TypeScript's `saveConfig` wrote (`config-shapes.json`); a config serde_json cannot hold goes to the TypeScript CLI and is never moved aside; not the other setters, `agentFor`, `launchFor` or `tasksFor` |
| `suggest.ts` | 190 | ported | core `suggest.rs` | heuristic fallback, Claude and Codex invocation parity, provider settings, scratch seeding and non-zero/empty-output fallback |
| `sweep.ts` | 265 | ported | core `sweep.rs` | the kinds, `mayClose`, `DEFAULT_SWEEP`, `RUNS_KEEP`, `normalizeSweep`, settings patching, comments and the pure planner; actual closes remain in `server/sweep.ts` |
| `sweepstore.ts` | 182 | partial | core `sweepstore.rs` | `parseEquip` and `AGENT_EFFORTS` |
| `tailchan.ts` | 427 | partial | core `term.rs` | `shellHandle` only |
| `taskrun.ts` | 165 | not started |  | tmux tasks; a run's start does not need it |
| `tasks.ts` | 515 | partial | core `tasks.rs` | names, patches, `tasks.json`, detection; no env filling, layer merge, backoff, status, logs or sweep |
| `tenant.ts` | 212 | ported | core `tenant.rs` |  |
| `term.ts` | 245 | partial | core `term.rs`, server `pty.rs` | everything pure, and `spawnOnPty` for tmux clients; no plain-pty `startTerm` |
| `tmux.ts` | 816 | ported | core `tmux.rs`, server `terms.rs`, `pty.rs` | every argv, parser and call: shells, tasks, the ranger's session, steer buffers, `typedAsEmpty` and `parseActivity`; `attachTmuxTerm` is canopy-server's own, in `pty.rs` |
| `todos.ts` | 42 | ported | core `todos.rs` |  |
| `touch.ts` | 269 | ported | core `touch.rs` | the touched sets, `overlap`, `collide`, `pairId`, `flipped` and the words |
| `transcribe.ts` | 100 | not started |  |  |
| `treelines.ts` | 166 | ported | core `treelines.rs` | the tree, spec and drift listings; the drift sort uses `pathx::locale_cmp` |
| `treewords.ts` | 82 | partial | core `treewords.rs` | `treeWords` only |
| `treework.ts` | 267 | not started |  |  |
| `trigger.ts` | 1282 | ported | core `trigger.rs`, `specdrift.rs` | events are the JSON records, built key for key; a cut at 300, 2000 or 6000 UTF-16 units through a pair keeps U+FFFD where JavaScript keeps half the pair; a triggers.json that is not JSON is named without JavaScriptCore's words (`TRIGGERS_NOT_JSON`); the drift reports (`SPEC_CONVERGE`, `driftOf`, `driftReports`, `fixWord`, `driftStale`, `driftWords`) in `specdrift.rs` |
| `types.ts` | 4875 | partial | core `types.rs`, `runtypes.rs` | the scan's types, `AwakeInfo`, `AWAKE_MODES`, `awakeWords`, `OPENER_IDS`, `PUSH_SUBJECT`, `normalizePush`, `statusFingerprint`, `isFlowActive`; the run types and `isRunActive` in `runtypes.rs`; `RUN_ACTIONS` sits in cli `run.rs`; the rest as they are needed |
| `understand.ts` | 284 | partial | core `understand.rs` | `understandLine`, `isWait`, `PREPARING_WORDS` |
| `understandvendor.ts` | 53 | not started |  |  |
| `vault.ts` | 177 | not started |  |  |
| `verdict.ts` | 201 | ported | core `verdict.rs` | the three question sets with their exact keys, the thresholds, `decide`, `decideJudge`, `decideScenario`, the three states and the evidence clip |
| `version.ts` | 50 | ported | core `version.rs` |  |
| `voice.ts` | 102 | not started |  |  |
| `voicelive.ts` | 120 | not started |  |  |
| `voicewire.ts` | 227 | not started |  |  |
| `warm.ts` | 233 | partial | core `warm.rs` | `WARM_MAX`, `WARM_RECORD`, `isWarmName`, `worktreesProbe`, `WARM_FAILS`, `WORKTREE_DISK_MIN`, and whether a record surely holds nothing (not the full `parseWarmRecord`) |
| `webpush.ts` | 206 | not started |  |  |
| `wirereplay.ts` | 409 | ported | core `wirereplay.rs`, server `runs.rs` | saved-wire replay for Claude, Codex and ACP, prompt placement, current-secret redaction and 404/409/503 errors; the HTTP fork route still returns 501 |
| `work.ts` | 257 | partial | core `work.rs` | `WORK_STATES`, `isWorkId`, `workIdOf`, `fromWord`, `noteStamp`, `stateOf` with `WorkFacts`, `mintId`, `branchSlug`, `workBranchName`, `titleOf`, `addNote`, `handoffOf`, `exportMarkdown`; not `trailerOf` |
| `workflow.ts` | 373 | ported | core `workflow.rs` | the whole parser, with `readOnlyTools`, `readOnlyStep`, `chained` and `unattendedRefusal` |
| `workflows.ts` | 71 | ported | core `workflows.rs` | `readFlowModes` reads the modes file at HEAD; a read error such as EISDIR is worded differently |
| `workstore.ts` | 116 | ported | core `workstore.rs` | read and write; a folder that will not list is an error, as the TS throws |
| `worktree.ts` | 367 | ported | core `worktree.rs` | every function; `workflows.rs` reads its modes file through this `showAtHead` |

### src/server

| Module | Lines | Status | Rust | Notes |
|---|---:|---|---|---|
| `actor.ts` | 25 | ported | server `actor.rs` | request attribution in the Rust server |
| `answers.ts` | 40 | ported | core `runtypes.rs` | `parse_answer` |
| `archify.ts` | 220 | not started |  |  |
| `asks.ts` | 362 | not started |  |  |
| `body.ts` | 33 | ported | server `body.rs` | bounded request-body reads used by the auth routes |
| `branchtrees.ts` | 719 | partial | server `work_reads.rs` | GET `/api/trees` where adopt and the follow pass would change no record and tmux is off; the POSTs answer 501 |
| `callers.ts` | 885 | ported | auth `book.rs`, `gate.rs`, `auth.rs` | reads and writes the same callers.json, both ways |
| `capacity.ts` | 717 | partial | server `capacity.rs` | the readers, `capacity.json`, the governor's `may`, the routes and the frame; held starts, wake and release over the flows, the landing queue and the trigger engine; the runner's `onRun`, `onHeard` and `touch`; a valid `POST /api/capacity` answers 501 (no config write is wired), the cost ledger is not read, and the statusline file is looked at every second instead of watched |
| `clips.ts` | 436 | partial | server `settings_reads.rs` | `GET /api/clips` with `?ids=` |
| `collisions.ts` | 359 | ported | server `collisions.rs` | `onRepo` hears a run's fresh status only |
| `coordinator.ts` | 1394 | not started |  |  |
| `diagnosis.ts` | 232 | not started |  |  |
| `floorplan.ts` | 212 | not started |  |  |
| `forgejo.ts` | 72 | not started |  | the trigger engine's calls answer that Forgejo is not in the Rust port yet |
| `goalfiles.ts` | 263 | ported | server `goalfiles.rs` | file storage, reads and pruning. Coordinator HTTP wiring is pending |
| `groups.ts` | 1180 | ported | server `groups.rs`, `group_records.rs` | full `GroupHub`: creation, member fan-out (`branches::start_group`), serial dry-pass scoring with `git diff --shortstat`, 1- and 2-reviewer runs, durable winner dispatch (`_dispatch` journal), auto-land/PR triggers, loser cleanup with 24h `keptUntil` sweep, `canBulkLand`, restart adoption and HTTP routes |
| `health.ts` | 345 | ported | server `health.rs`, `selfcheck.rs` | a heal the port cannot run keeps its button and answers 501; `/api/health` answers 501 where a check would say what canopy-server cannot know (`selfcheck.rs` lists when) |
| `healthstore.ts` | 122 | ported | server `healthstore.rs` | byte for byte |
| `incubator.ts` | 271 | partial | server `incubator.rs`, `stages.rs` | the read-only list, detail, advice and write refusals; live `/api/incubator/stages` across runner, unisolated and off modes; a keeper's empty list and advice |
| `index.ts` | 9346 | partial | server `app.rs`, `gate.rs`, `routes.rs`, `gated.rs`, `tree.rs`, `presence.rs`, `settings_reads.rs`, `work_reads.rs`, `notes.rs`, `terms.rs`, `runs.rs`, `branches.rs`, `flows.rs`, `stages.rs`, `selfcheck.rs`, `capacity.rs` | the page, tree, about, sources and the event stream with its devices; every first-load read (each where its answer is the Bun server's, else 501); quick notes; shells on tmux (list, kept, the `/api/term` websocket, delete, text, screen, watched, agent, transcript, label, place, keys, paste), preview image uploads and the repo mentions and resumable lists; the run routes and frames (including seed runs through the stage runner); branch runs and the runner's hooks (`startBranchRun`, `cutBranch`, `startBranchFix`, `startFixRun`, `startFollowup`, `startChildRun`, `branchBusy`, `withBranchStart`, `needCapacity`, `heldStarts`, `wakeForCapacity`, `releaseHeld`); the flows hub's routes (including seed flows and stage checks), adopt and stop; the stage runner client (`stages.rs`, `seedGitThrough`, `setSeedBusy`, `stages` SSE frame, `canopy:stages` and `canopy:stage-login` health checks, `resumeStageParks`); the flows lock, taken after the bind and let go on SIGINT or SIGTERM; canopy's own health checks; the tmux, broker and voice gates |
| `kit.ts` | 734 | partial | server `settings_reads.rs` | `kitPath`, and `GET /api/kit` when kit.json is missing |
| `landing.ts` | 1382 | partial | server `landing.rs`, `scenarios.rs` | records byte for byte, kept once the flows lock is taken where `not_kept_why` finds nothing in the way; the runner's parts wired (fix, follow-up, `runActive`, side questions, collisions, work lines, limited words); automatic PR opens, failure notices, open-branch holds and drop forwarding to `prs.forget_branch` |
| `layouts.ts` | 169 | ported | server `layouts.rs` | reads and writes, reset, validation, byte-compatible persistence and `layouts` change frames |
| `libsync.ts` | 496 | not started |  |  |
| `linear.ts` | 182 | not started |  | its calls are `TriggerOutside` methods, which answer that Linear is not in the Rust port yet |
| `notes.ts` | 266 | ported | server `notes.rs` | every route, its refusal words, the temp-file write, the notes frame; reminders ride the trigger tick while the flows lock is held; a 500 is worded as Bun's by core `fserr.rs` |
| `peers.ts` | 173 | not started |  | `GET /api/peers` while peer sync is off is in `routes.rs`; the sync route is not ported |
| `people.ts` | 609 | partial | server `people.rs` | `GET /api/people` and `POST /api/people/at`; no roster changes |
| `providers.ts` | 191 | not started |  |  |
| `prs.ts` | 1082 | ported | server `prs.rs` | adoption, live polling loop, open, set, rebase, auto-fix (checks, conflicts, trusted comments, capacity holds/wake/release), review screening, holdout scenarios, auto-merge, close, sweepClose, closeAuthored, readState, `canopy:prs` health, work ledger and run retention |
| `prscenarios.ts` | 119 | ported | server `prscenarios.rs` | off-queue pre-merge holdout scenario pass (`PrScenarios::gate`, `idle`) |
| `pulse.ts` | 107 | not started |  |  |
| `push.ts` | 389 | not started |  |  |
| `ranger.ts` | 937 | partial | core `ranger.rs`, server `settings_reads.rs` | `rangerTermId`, `parseRecord`, `telegramInUserSettings`, `GET /api/ranger` without tmux |
| `registry.ts` | 233 | partial | server `gated.rs` | the answer with no broker |
| `repohealth.ts` | 391 | partial | server `repohealth.rs` | the probes, heals and sync with the scan; `onRun` from the runner's hooks; a task's status and restart, the GitHub "own" check and the config writes are parameters with nothing wired; a saved health file is picked up after the 30-second rescan, not by a watcher |
| `runtools.ts` | 85 | not started |  | canopy's tools for a run answer 501 |
| `scenarios.ts` | 324 | ported | server `scenarios.rs` | set/settings reads, `copySet`, `runScenarioSet` and `/api/scenarios` list/names/add/remove/run routes; an active gateway judge is explicitly 501 because nothing here calls Jev yet |
| `scope.ts` | 145 | ported | server `scope.rs`, `scope_refs.rs`, `gate.rs`, `app.rs` | Roster roles and team folders gate requests, live and saved IDs, socket upgrades, list responses and event frames. |
| `secrets.ts` | 332 | partial | server `settings_reads.rs` | `GET /api/secrets` for a reader that pulls nothing (no socket, no pin with a remote, no key on a Mac) |
| `stacks.ts` | 85 | not started |  |  |
| `stalls.ts` | 151 | ported | server `stalls.rs` | a branch run's resume goes through `branches.rs`'s `start_branch_fix` |
| `sweep.ts` | 624 | not started |  |  |
| `tailchan.ts` | 258 | partial | server `gated.rs` | the answer with no broker address |
| `tasks.ts` | 1024 | partial | server `gated.rs` | the answer with no tmux |
| `triggers.ts` | 1388 | partial | server `triggers.rs`, `triggerwork.rs`, `notes.rs` | hooks, polls, the schedule clock, the events, the queue and the daily line; runs and flows start, resume and stop through `TriggerWork` on the runner, the flows hub and branch runs; the outside services (gh, Forgejo, Sentry, Linear, the ranger's DM) sit behind `TriggerOutside` and are not wired; one health check per rule's polls |
| `understand.ts` | 441 | not started |  |  |
| `warm.ts` | 559 | partial | core `warm.rs`, server `settings_reads.rs` | `freeBytes`, and `GET /api/worktrees` while nothing is held |
| `work.ts` | 301 | ported | server `work.rs` | the ledger, its routes and frame, written only under the flows lock; PR opens, fixes, closes, merges and polled PR states wired into item facts |

### src/cli

| Module | Lines | Status | Rust | Notes |
|---|---:|---|---|---|
| `api.ts` | 71 | ported | cli `api.rs` | `apiBase`, `tokenFile`, `callerToken` and `helperTokenFile`, read from one `Caller` |
| `archify.ts` | 112 | ported | cli `archify.rs` |  |
| `auth.ts` | 195 | ported | cli `auth.rs`, `pair.rs` | `pairFlow`, `saveToken`, `readHelperToken`, `pairLabel` and `hostname` in `pair.rs`, shared with helper; `statusWords` lives here |
| `awake.ts` | 25 | ported | cli `awake.rs` |  |
| `capacity.ts` | 165 | ported | cli `capacity.rs` | `resetWord` and `hitStands`'s test (`stands_until`) come from core `capacity.rs` |
| `clips.ts` | 254 | ported | cli `clips.rs` | a file's bytes go through `ask::Client::request`; Bun's MIME table by extension copied |
| `coordinator.ts` | 174 | ported | cli `coordinator.rs` | a new goal's multipart form is built by hand |
| `costs.ts` | 174 | ported | cli `costs.rs` | the reads per target go out together; the first failure back is the one reported |
| `diagnosis.ts` | 117 | ported | cli `diagnosis.rs` |  |
| `drift.ts` | 57 | ported | cli `drift.rs` | asks `/api/backends` even with `--backend`, as the TypeScript does |
| `floorplan.ts` | 93 | ported | cli `floorplan.rs` |  |
| `fr.ts` | 294 | ported | cli `fr.rs` | every sub-command |
| `groups.ts` | 141 | ported | cli `groups.rs` |  |
| `health.ts` | 523 | ported | cli `health.rs`, `ask.rs` | list, show, heal, watch, checks, add, rm, lint, init; `ask`, `targetsOf` and the error classes in `ask.rs` |
| `incubator.ts` | 307 | ported | cli `incubator.rs` | new and every subcommand, pick-check included; forms go multipart through `Ask::fetch` |
| `index.ts` | 946 | partial | cli `main.rs`, `ranger.rs`, `helper.rs`, `helperd.rs`, `library.rs`, `sources.rs`, `spec.rs`, `peers.rs` | tree, status, version, commit, commit `--ai`, push, pull, note, awake, issues, pr, prs, scenarios, sweep, kit, loadouts, groups, work, land, queue, collisions, floorplan, archify, diagnosis, understand, capacity, costs, plugins, people, clip, clips, worktrees, fr, workflow, health, run, runs, auth, tenant, coordinator, mcp, secrets, new, incubator, ranger, library, helper (its loop included), push test and ls, source (the listing, add and rm), spec (status, sync, check, drift), peers, suggest, help and `--token` run in Rust; `ui`, `open`, `launch` and `ws` go to the TS CLI, and so does any verb that reads a config.json serde_json cannot hold |
| `issues.ts` | 65 | ported | cli `issues.rs` |  |
| `kit.ts` | 95 | ported | cli `kit.rs` |  |
| `land.ts` | 164 | ported | cli `land.rs` | land, queue and collisions |
| `libsync.ts` | 63 | ported | cli `libsync.rs` |  |
| `loadouts.ts` | 117 | ported | cli `loadouts.rs` |  |
| `mcp.ts` | 83 | ported | cli `mcp.rs` | the shells bundle (bin/canopy-mcp.ts) stays Bun's |
| `newargs.ts` | 102 | ported | cli `newargs.rs` |  |
| `notes.ts` | 74 | ported | cli `notes.rs` | the reminder's time printed by `jsdate.rs` |
| `peersroot.ts` | 19 | ported | cli `peers.rs` | `peersRoot` |
| `people.ts` | 243 | ported | cli `people.rs` |  |
| `plugins.ts` | 165 | ported | cli `plugins.rs` | holds `isPluginAgent` and `opText` from core plugins.ts |
| `pr.ts` | 87 | ported | cli `prs.rs` |  |
| `push.ts` | 69 | ported | cli `webpush.rs` |  |
| `render.ts` | 29 | ported | cli `render.rs` | the palette, `useColor` and Bun's red `console.error`, one copy for every verb |
| `run-transcripts.ts` | 270 | ported | cli `transcripts.rs` | every form; holds `forkLine`; `RUN_ID`, `runSubject` and `nameFailure` come from core `runlog.rs` and `runname.rs`, and `toISOString` from core `js.rs`; a failed `--out` is worded as Node words it |
| `run.ts` | 305 | ported | cli `run.rs` | every form: start, group, pickup, `runs child`; the one copy of `selectedTarget`, `repoId`, `folderOf` and `isPathArgument`; holds `RUN_ACTIONS`; `parsePriority` comes from core `capacity.rs` |
| `scenarios.ts` | 82 | ported | cli `scenarios.rs` |  |
| `secrets.ts` | 494 | ported | cli `secrets.rs` | every subcommand: list, status, unlock (a hidden line in raw mode through rustix termios, or piped), forget, key, propose, pin and recover (core `secretcrypt.rs` and `secretfile.rs`) |
| `sweep.ts` | 90 | ported | cli `sweep.rs` |  |
| `tenant.ts` | 419 | ported | cli `tenant.rs` | the registry write goes through core's `with_config_at`; no TypeScript call is left |
| `understand.ts` | 123 | ported | cli `understand.rs` |  |
| `work.ts` | 122 | ported | cli `work.rs` | `work note` reads the branch through `exec.rs` |
| `workflow.ts` | 186 | ported | cli `workflow.rs` | list, show, `--dot`, check |
| `worktrees.ts` | 358 | ported | cli `worktrees.rs` |  |

### src/stage

| Module | Lines | Status | Rust | Notes |
|---|---:|---|---|---|
| `fencecheck.ts` | 80 | not started |  |  |
| `logincheck.ts` | 203 | not started |  |  |
| `main.ts` | 105 | not started |  |  |
| `runner.ts` | 860 | not started |  |  |
| `settingscheck.ts` | 123 | not started |  |  |

### src/egress

| Module | Lines | Status | Rust | Notes |
|---|---:|---|---|---|
| `allow.ts` | 84 | not started |  |  |
| `main.ts` | 41 | not started |  |  |
| `proxy.ts` | 216 | not started |  |  |

### src/secrets

| Module | Lines | Status | Rust | Notes |
|---|---:|---|---|---|
| `audit.ts` | 42 | not started |  |  |
| `gate.ts` | 232 | not started |  |  |
| `main.ts` | 189 | not started |  |  |
| `pending.ts` | 64 | not started |  |  |
| `service.ts` | 733 | not started |  |  |
| `stacks.ts` | 80 | not started |  |  |
| `store.ts` | 220 | not started |  |  |
