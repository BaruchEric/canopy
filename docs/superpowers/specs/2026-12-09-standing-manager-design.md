# A standing manager per project (FR-089)

Date: 2026-12-09. Source: the Orca bots video Eric sent that day (Alex Finn, 03:04 to 09:00) and orca.dev/docs/bots.

## What Orca has that canopy lacks

Orca's bot is one named agent per project. It keeps a `MEMORY.md`, a list of items and the workers it started, and it outlives any single task. Asked "whats the status of the project right now", it answers from three repos and the open PR in 32 seconds.

canopy's manager (FR-010, FR-065, FR-067) is one goal's chat. Its token already reads every repo's git status, every live run, the kept trees and the landing queue, so it is not blind. What it lacks:

- a life past its goal: the next goal starts from nothing;
- a memory Eric can read, edit and undo: `~/.claude/manager.md` is one file for every manager on a backend, and no route serves it;
- PRs: `GET /api/prs` is outside its lane, and canopy's PR watch holds only PRs canopy's own branch runs opened;
- a short answer about one project: it has to fold `/api/tree`, `/api/runs`, `/api/trees` and `/api/landing` itself, for every repo on the backend.

## What this adds

A **standing manager** is a named record on one backend: a name, a set of that backend's repos, a memory file, the memory lines a manager proposed, and a list of the goals run under it. It is not a process. Each goal is still a fresh `coordinate` run in the fenced runner. A goal started under a standing manager gets the memory and the earlier goals in its brief, may read a status digest of the manager's repos, and may propose memory lines.

The word "project" is taken three times over in canopy (an incubator sprout, the Library's `?project=`, the project bench), so the record is called a standing manager everywhere, and "manager" for short where the page has room for one word.

## What stays as it is

- The 2026-10-16 fence. A goal under a standing manager runs in the same container with the same token kind and no checkout.
- The manager never starts, lands or merges anything. "start these" stays Eric's.
- The manager never writes its memory. It proposes a line, and Eric keeps or drops it. A child's result reaches the manager's chat as text, and some of that text comes from outside (an issue, a PR comment). A line written straight into memory would reach every later goal unseen.
- Repo content stays behind a hand's token (2026-11-09). The status digest holds only what canopy composes from its own records: names, branch names, counts and states. No file content, no diff, no PR comment, no trigger title, no ask detail, no run step.
- One session per goal. There is no always-on chat.

## Records and files

Per backend, under the config dir. Folders are 0700, files 0600, and every write goes to a temp file beside the target and is renamed into place. Any server may write them (as with notes); an in-process lock orders the writes.

```
managers/<id>/manager.json           the record
managers/<id>/memory.md              the memory, plain text Eric may also edit by hand
managers/<id>/memory.versions.json   earlier texts, oldest first, at most 30
managers/.removed/<id>-<ms>/         a removed manager's folder, kept
```

`manager.json`:

```json
{
  "id": "m-k3f9a2bq",
  "name": "canopy",
  "repos": ["dev-tools/canopy", "dev-tools/tailchan"],
  "createdAt": 1796850000000,
  "updatedAt": 1796850000000,
  "goals": [{ "run": "r-abc", "goal": "first line of the goal", "startedAt": 1796850000000, "endedAt": 1796853600000, "cards": { "done": 4, "failed": 1 } }],
  "proposed": [{ "id": "p3", "text": "Eric wants PRs under 400 lines", "at": 1796851000000, "run": "r-abc" }],
  "nextProposal": 4
}
```

`memory.versions.json` is a list of `{ "n": 7, "at": ms, "by": "eric", "text": "...", "from": 5 }`. `n` counts up from 1 and is never reused. `by` is the caller's name when the callers book knows one, else its kind (`page`, `cli`); `manager` for a kept proposal; `file` for a hand edit. `from` is set on an undo or a restore and names the version whose text was brought back. The newest version's text equals `memory.md`. When a read finds `memory.md` differs from the newest version, it records the file's text as a new version by `file` first, so a hand edit is never lost and can be undone.

Limits (the Rust `standing::LIMITS` and the TypeScript `STANDING_LIMITS` hold the same numbers):

| what | limit |
|---|---|
| managers on a backend | 30 |
| name | 1 to 60 characters, trimmed, unique on the backend without regard to case |
| repos | 1 to 20, each known to the backend, local, not a seed |
| memory | 16000 characters |
| a proposed line | 1 to 400 characters, one line |
| proposed lines waiting | 10 |
| versions kept | 30, oldest dropped |
| goals kept | 50, oldest dropped |
| a goal's line | its first line, cut to 160 characters |

Ids are `m-` and eight base32 characters, minted the way `work.rs` mints `w-` ids.

## What the server sends

Field names are camelCase. The same shapes live in `src/core/standing.ts` for the page and in canopy-core for the server.

```ts
interface MemoryProposal { id: string; text: string; at: number; run: string }
interface ManagerGoal { run: string; goal: string; startedAt: number; endedAt?: number; cards?: Record<string, number> }
interface StandingManager {
  id: string; name: string; repos: string[];
  createdAt: number; updatedAt: number;
  memory: { chars: number; lines: number; version: number; updatedAt: number | null };
  proposed: MemoryProposal[];   // oldest first
  goals: ManagerGoal[];         // newest first
}
interface MemoryVersion { n: number; at: number; by: string; chars: number; first: string; from?: number }
interface ManagerMemory { id: string; text: string; version: number; versions: MemoryVersion[]; path: string }
interface ManagerStatus { text: string; at: number; manager?: { id: string; name: string } }
```

`memory.version` is 0 and `updatedAt` is null while the memory has never been written. `lines` counts lines that are not blank. `first` is a version's first line that is not blank, cut to 120 characters. `versions` is newest first and carries no text. A goal with no `endedAt` is live.

## Routes a person calls

All under `/api/managers`. Errors answer `{ "error": "words" }`.

| method and path | body or query | right | answers |
|---|---|---|---|
| GET `/api/managers` | | read | `{ managers: StandingManager[] }`, by name |
| POST `/api/managers` | `{ name, repos }` | operate | 201 `{ manager }` |
| PATCH `/api/managers` | `{ id, name?, repos? }` | operate | `{ manager }` |
| DELETE `/api/managers?id=` | | operate | `{ ok: true }`; 409 while one of its goals is live |
| GET `/api/managers/status?id=` | | read | `ManagerStatus` |
| GET `/api/managers/memory?id=` | `&version=n` for an earlier text | operate | `ManagerMemory` (with `version=n`, `text` is that version's and `version` is `n`) |
| PUT `/api/managers/memory` | `{ id, text, base }` | operate | `ManagerMemory`; 409 when `base` is not the newest version |
| POST `/api/managers/memory/undo` | `{ id }` | operate | `ManagerMemory`; 409 when there is no earlier version |
| POST `/api/managers/memory/restore` | `{ id, version }` | operate | `ManagerMemory` |
| POST `/api/managers/proposed` | `{ id, proposal, keep }` | operate | `{ manager }` |

- The list is a plain read, like the tree and the runs list. It holds names, repo ids, goal first lines (Eric's own words) and counts.
- The memory text takes a hand's token, read and write, as everything Eric keeps for himself does.
- Saving a text equal to the newest version changes nothing and answers the memory as it stands.
- Undo brings back the text of the version before the newest one, as a new version with `from` set. A second undo brings back what the first one replaced. Nothing is ever dropped but the oldest versions past 30.
- Keeping a proposal appends `- <text>` as a new line at the end of the memory (a new version by `manager`) and removes the proposal. Keeping one that would take the memory past its limit answers 409 "the memory is full: cut it down first". Dropping removes the proposal.
- Removing a manager moves its folder under `managers/.removed/`. Nothing is deleted.
- After every change the server sends `{ "type": "managers", "managers": [...] }` on the event stream, the whole list.

## Routes a manager's token calls

Two new lines in the coordinator's lane, in both tables (`canopy-auth/src/rights.rs` and `src/core/callers.ts`), in the scope tables beside `POST /api/coordinator/plan`, and in every test and fixture that pins the lane.

**GET `/api/coordinator/status`** (read). Answers `ManagerStatus` for the caller's own run:

- a goal under a standing manager: the manager's repos;
- a coordinator at a repo: that repo;
- a goal from the top with no manager: every repo with a live run, a kept tree, a watched PR that is open, or a landing entry that has not landed, 20 at most, by id.

**POST `/api/coordinator/remember`** `{ "text": "..." }` (plan). Proposes one memory line for the standing manager of the caller's own run.

- 201 `{ "ok": true, "proposal": { id, text, at } }`.
- 200 `{ "ok": true, "known": true }` when the line is already waiting or already a line of the memory (compared trimmed, without the leading `- `, without regard to case).
- 409 "this goal has no standing manager, so there is nothing to remember into" when the run has none.
- 409 "Eric has 10 of your memory lines to look at; wait until he keeps or drops some" at the cap.
- 400 for an empty text, a text over 400 characters, or more than one line.
- A coordinator's token proposes for its own run only, as with its plan.

When Eric keeps or drops a line while that manager's goal is live, canopy tells the goal's chat through the coordinator's note queue: `canopy: Eric kept your memory line: "<text>"` or `canopy: Eric dropped your memory line: "<text>"`.

## Goals under a standing manager

`POST /api/coordinator/new` takes one more form field, `manager`, an id.

- An unknown id answers 400 "no such standing manager".
- A manager with a live goal answers 409 "<name> already has a goal going: <run id>". One goal at a time per manager keeps one chat to tell about a kept line.
- With no `repos` in the form, the goal names the manager's repos.
- The server adds the goal to the manager's `goals` when the run starts, with the first line of the goal.
- When the run ends (`CoordServer::run_ended`), the server stamps `endedAt` and counts the run's cards by state into `cards`. A card still running at that moment counts under its state then.
- At startup every goal with no `endedAt` gets one: a coordinator never survives a restart.
- A coordinator started from a repo's card (`POST /api/repos/run`) has no standing manager.

The brief gains a block after Eric's standing rules, only for a goal under a standing manager:

```
## You are the standing manager "canopy"

You stay with these repos across goals: dev-tools/canopy, dev-tools/tailchan. Each goal is a fresh conversation, so what follows is all you carry over.

### What you remember

<the memory text, or "Nothing yet.">

### Earlier goals

- 2026-12-08: fix the scan under test (4 done, 1 failed)
- 2026-12-06: ...
```

The earlier goals are the newest five that have ended, with the server's local date. With none, the heading is followed by "None yet."

## The status digest

Plain text canopy composes, the same for a person and for a manager's token. It folds what these reads already answer: the scan (`/api/tree`), the live runs, the kept trees (`/api/trees`), the PR watch (`/api/prs`) and the landing queue (`/api/landing`). A source that answers 503 on this server is left out and the digest says so in one line.

```
canopy: 2 repos, 2026-12-09 14:05

dev-tools/canopy  main, 2 ahead, 3 changed
  runs: fix-scan working on run/fix-scan; chat idle
  trees: fr-089 ready, 4 ahead; scan-under-test ready, 1 shell
  PRs: #412 open, checks failing, changes asked; 3 open on the forge
  landing: run/fix-scan at the gate
  elsewhere: 2 worktrees, 5 branches, 1 stash
dev-tools/tailchan  main
  nothing live
```

- A repo's first line is what `canopy status` prints for it: branch, ahead, behind, changed, or its error.
- `runs` lists live runs whose `repoId` or `alsoIn` names the repo: the run's name (its verb when it has none), its status, and its branch when it has one. Runs the manager did not start are listed the same as its own.
- `trees` lists kept trees with their state, ahead and behind, and how many shells sit in them.
- `PRs` lists the PRs canopy watches (number, open or merged or closed, checks, review) and then the forge's own count of open PRs from `Repo.pulls`, which covers PRs canopy did not open. canopy holds no titles for those and fetches none.
- `landing` lists entries that have not landed, with their state.
- `elsewhere` is the scan's count of other worktrees, branches and stashes.
- Each list shows eight entries and then "+N more". The whole text is cut at 12000 characters.
- A repo with nothing on any of these lines gets "nothing live".

## The command line

A new verb, `canopy manager`, sent to a backend like `canopy coordinator` (`--backend`, `--on`, `--json`). A manager is named by id or by name.

```
canopy manager [--json]                         the standing managers: id, name, repos, goals, memory lines, proposed lines
canopy manager add <name> --repo <id>...        make one
canopy manager edit <manager> [--name N] [--repo <id>...]
canopy manager rm <manager>
canopy manager status <manager>                 the status digest
canopy manager memory <manager>                 print the memory
canopy manager memory <manager> set <file|->    replace it from a file or stdin
canopy manager memory <manager> add <line>      append one line
canopy manager memory <manager> undo
canopy manager memory <manager> versions
canopy manager memory <manager> restore <n>
canopy manager proposed <manager>               the lines the manager wants kept
canopy manager keep <manager> <proposal>
canopy manager drop <manager> <proposal>
canopy coordinator new ... --manager <manager>  start the goal under a standing manager
```

## The page

On the manager view's overview (`?view=manager`), a "standing managers" section sits between the new box and the goals. Standing managers are offered on backends that can run a coordinator.

- A row per manager: its name, its repos, how many goals it has run and when the last one was, how many lines it remembers, and how many proposed lines wait.
- A row's actions: status (the digest opens under the row, with its time and a refresh), memory (opens the memory sheet), new goal (opens the new box with this manager picked), earlier goals (a list under the row), edit, and remove on a second press.
- A row whose goal is live links to it.
- "add a manager" opens a short form: a name and the repos, picked from the backend's repos.

The memory sheet holds the text in a box Eric can edit, its count against the limit, save, undo, the earlier versions with a look and a restore on each, the proposed lines with keep and drop, and the file's path. Leaving it with unsaved words asks first. A save refused because the memory changed since it was opened says so and offers to load the newer text.

The new box's goal side gains a "manager" pick when the backend has standing managers. The goal view names the standing manager in its head, keeps a memory button there whether or not the goal is going, and lists each proposed line under "needs you" with keep and drop.

Everything works at 390 px: no control under 44 px tall, no typed-in field under 16 px, no sideways scroll.

## Build order

| batch | task | where |
|---|---|---|
| 1 | canopy-core: types, limits, the file store, memory versions, proposals, goal records, the brief block, the status digest | branch `fr-089` |
| 1 | shared TypeScript: `src/core/standing.ts`, the lane and rights rows in `callers.ts`, the scope rows in `scope.ts` | branch `fr-089` |
| 2 | canopy-server and canopy-auth: the hub, the routes, the lane, goal start and end, the event frame | tree `fr-089-server` |
| 2 | canopy-cli: `canopy manager`, `coordinator new --manager`, the help text | tree `fr-089-cli` |
| 2 | the page: api, store, the overview section, the memory sheet, the new box, the goal view | tree `fr-089-ui` |
| 3 | the brief (`lib/coordinator.md`), the browser check, and the docs | branch `fr-089` |
