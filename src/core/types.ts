import type { PairKind } from "./callers";
import type { TriggerEvent } from "./trigger";
import type { TriggerDigest } from "./digest";
import type { Capacity, CapacitySettings, CapacityWindow } from "./capacity";
import type { WorkItem } from "./work";
import type { QuickNote } from "./notes";
import type { PeopleInfo } from "./people";
import type { Collision } from "./touch";
import type { RunGroup } from "./group";
import type { PaneSizes } from "./panesizes";
import type { StandingManager } from "./standing";

export interface RepoFile {
  /** path relative to the repo root */
  path: string;
  /** original path for renames/copies */
  orig?: string;
  /** index (staged) state: M A D R C U or "." */
  index: string;
  /** worktree (unstaged) state: M D U or "." */
  worktree: string;
  untracked: boolean;
  conflicted: boolean;
  /** when the file on disk last changed, unix seconds; absent when it is
   *  gone (deleted) or could not be read */
  mtime?: number;
}

export interface LastCommit {
  hash: string;
  subject: string;
  /** unix seconds */
  at: number;
}

/** The identity a repo commits as: `user.name` / `user.email` as git resolves
 *  them from inside that repo, so per-folder includeIf overrides count. */
export interface GitUser {
  name: string;
  email: string;
}

/** The newest commit on any remote-tracking branch that the checkout does
 *  not have: work pushed from another machine, a cloud agent's branch, a PR
 *  branch nobody checked out here. Only as fresh as the last fetch. */
export interface RemoteTip {
  /** `origin/feature`: the remote-tracking ref without `refs/remotes/` */
  ref: string;
  hash: string;
  subject: string;
  /** committer date, unix seconds */
  at: number;
}

export interface RepoStatus {
  branch: string;
  upstream: string | null;
  ahead: number;
  behind: number;
  files: RepoFile[];
  lastCommit: LastCommit | null;
  /** null when neither user.name nor user.email is set anywhere */
  user: GitUser | null;
  /** absent when every remote-tracking branch is already in the checkout's
   *  history, or the repo has no remotes */
  tip?: RemoteTip;
  /** work this repo holds outside this checkout's own tree; read only on a
   *  main checkout (a linked worktree's card leaves it to the main one) and
   *  absent when there is none */
  elsewhere?: Elsewhere;
  /** the lines the tracked changes add and remove against HEAD, staged and
   *  not, a binary file counting toward neither; untracked files are not in
   *  it. Absent on a clean tree, an unborn HEAD, or a backend from before it */
  lines?: { added: number; deleted: number };
}

/** A linked worktree of the repo (`git worktree add`, Claude's agent
 *  worktrees under `.claude/worktrees/`). canopy's own pull request build
 *  worktrees are left out: they hold no work of yours. */
export interface WorktreeWip {
  /** absolute, on the repo's host */
  path: string;
  /** null when its HEAD is detached */
  branch: string | null;
  /** changed entries in its tree, including untracked files */
  files: number;
  /** commits on its branch that this checkout's HEAD lacks */
  unmerged: number;
  /** latest changed file's mtime or HEAD committer date, unix seconds;
   *  absent when neither can be read or from an older backend */
  at?: number;
}

/** A local branch with commits this checkout's HEAD lacks, checked out
 *  nowhere (a branch checked out in a worktree is told under that one). */
export interface BranchWip {
  name: string;
  /** commits on it that HEAD lacks; absent when the host's git is older
   *  than 2.41 and cannot count them in the same read */
  unmerged?: number;
  /** where it stands against its upstream (`origin/x`, without
   *  `refs/remotes/`): none set, set and `unpushed` commits short of it, or
   *  set to a branch the remote no longer has */
  push: { kind: "local" } | { kind: "upstream"; ref: string; unpushed: number } | { kind: "gone"; ref: string };
  /** committer date of its tip, unix seconds */
  at: number;
  subject: string;
}

export interface StashWip {
  count: number;
  /** the newest entry's message and date */
  subject: string;
  at: number;
}

/** How many unmerged branches a status reads; a card showing this many
 *  says "or more". */
export const BRANCH_WIP_CAP = 12;

export interface Elsewhere {
  /** the linked worktrees holding work: changed files or unmerged commits */
  worktrees: WorktreeWip[];
  /** newest first, at most BRANCH_WIP_CAP of them */
  branches: BranchWip[];
  stash?: StashWip;
}

/** What the changes section's drill shows for one worktree or branch of
 *  Elsewhere: the commits on its branch that this checkout's HEAD lacks,
 *  newest first, and for a worktree the entries in its tree. */
export interface ElsewhereDetail {
  commits: LogEntry[];
  /** commits past the ones listed */
  more: number;
  files: RepoFile[];
}

/** Open pull requests on the repo's GitHub page, counted for the repos the
 *  gh login can see; absent on any other repo. */
export interface PullCount {
  open: number;
  /** the pull request list on GitHub */
  url: string;
  /** GitHub has the repo archived (read-only) */
  archived?: true;
}

/** An open pull request the gh login authored, on any repo, as the sweep
 *  reads it (`AUTHORED_QUERY` in core/github). */
export interface AuthoredPr {
  /** `owner/name`, lowercased */
  slug: string;
  number: number;
  url: string;
  title: string;
  /** the head branch */
  branch: string;
  draft: boolean;
  /** GitHub's last activity on it, unix ms */
  updatedAt: number;
  /** set to merge on its own once checks pass */
  autoMerge: boolean;
  /** in a merge queue */
  queued: boolean;
  /** its repo is archived, so it cannot be closed */
  archived: boolean;
}

/** One PR as GitHub has it the moment before the sweep closes it. */
export interface PrNow {
  /** `OPEN`, `CLOSED` or `MERGED` */
  state: string;
  /** unix ms */
  updatedAt: number;
  draft: boolean;
  /** set to merge on its own once checks pass */
  autoMerge: boolean;
  /** in a merge queue */
  queued: boolean;
}

/* ---------- sources: the folders canopy scans ---------- */

/** Where a scanned source is: a folder on this machine, a folder on a host
 *  ssh can reach, or a self-hosted Forgejo the API lists repos from. A
 *  forgejo source has no folder — its repos are on the server, not here. */
export type SourcePlace =
  | { kind: "local"; path: string }
  | { kind: "ssh"; host: string; path: string }
  | { kind: "forgejo"; url: string; tokenFile?: string };

/** What the browser or the CLI sends to add one. */
export type SourceInput = SourcePlace & { label?: string };

/** A folder canopy scans for repos. Extra sources live in config; the launch
 *  root is the CLI argument and is never stored. */
export type Source = SourcePlace & {
  /** a slug of the label; repo ids under it read `<id>:<path>`. The launch
   *  root is LAUNCH_SOURCE and its repo ids stay bare. */
  id: string;
  label: string;
  /** the folder canopy was started on: always present, cannot be removed */
  launch: boolean;
};

/** A source with what its last scan found. */
export type SourceState = Source & {
  repos: number;
  scannedAt: number;
  /** why the last scan failed; the repos from before it stay in place */
  error?: string;
};

export const LAUNCH_SOURCE = "launch";

/** One folder as the add-a-folder browser shows it. */
export interface Listing {
  /** absolute, as the host resolves it */
  path: string;
  /** null at the filesystem root */
  parent: string | null;
  /** subfolders a to z, the hidden ones only when asked for; `repo` when
   *  one holds a .git */
  dirs: { name: string; repo: boolean }[];
}

/** A repo canopy knows only from a forge's API: there is no working copy
 *  here, so status, openers and runs do not apply to it. */
export interface ForgeRepo {
  kind: "forgejo";
  /** `owner/name` on the forge */
  slug: string;
  /** the ssh url to clone it from */
  clone: string;
  /** the branch the forge calls default */
  branch: string;
  /** last push, ms since epoch; 0 when the forge did not say */
  updated: number;
  private: boolean;
  /** a repo with no commits yet — there is nothing to clone */
  empty: boolean;
  /** the id of the local repo that already has this as a remote, when one
   *  in this scan does. Filled in after every scan, not by the fetch. */
  clonedAs?: string;
}

export interface Repo {
  /** stable id — path relative to the source root ("." for the root itself),
   *  prefixed `<source id>:` for every source but the launch root */
  id: string;
  name: string;
  /** absolute path, `ssh://<host><path>` for a repo on another host, or the
   *  forge's web address for a repo that only exists on a forge */
  path: string;
  /** top-level folder under the scan root ("" when the repo is the root);
   *  under an extra source, the source's label then that folder */
  group: string;
  /** the source this repo was found under */
  source: string;
  /** the ssh host the repo lives on; absent for this machine */
  host?: string;
  status: RepoStatus | null;
  /** the remote as a page you can open; absent when no remote maps to one */
  link?: string;
  /** one line from the repo's manifest or README. Read at scan time only —
   *  it is near-static, so a file event does not re-read it. */
  description?: string;
  /** every configured remote's url, read with the meta. What ties a repo to
   *  the same repo on a forge. */
  remotes?: string[];
  /** open pull requests on GitHub, when the repo has a GitHub remote the gh
   *  login can see; re-read on the remote refresh timer */
  pulls?: PullCount;
  /** set only on a repo that lives on a forge and nowhere here */
  forge?: ForgeRepo;
  peers?: PeerState;
  /** who archived the repo: the user in canopy, or its owner on GitHub,
   *  canopy's mark winning when both did. Still scanned, but off the board
   *  unless a browser asks to see archived repos. */
  archived?: "canopy" | "github";
  /** set on a repo the user starred in canopy */
  favorite?: true;
  /** set on a repo that counts as the harness (FR-044), not the agent
   *  harness (`Harness`) that runs in it */
  harness?: true;
  /** where a local checkout stands against the shared repo spec (core/spec.ts);
   *  absent on a remote or forge repo, whose files the scan does not read */
  spec?: SpecState;
  error?: string;
}

/** The two halves of the shared repo spec a repo can take: the SPEC.md
 *  standard, and the DESIGN.md visual system. */
export type SpecHalf = "doc" | "visual";

/** "in-sync" says the spec's text matches, not that the code follows it. */
export type SpecState = "in-sync" | "behind" | "drifted" | "not-adopted";

/** A repo with no working copy on any machine canopy can reach: git cannot
 *  be run against it, so status, diffs, openers and runs all refuse. */
export const isForge = (r: Pick<Repo, "forge">): boolean => r.forge !== undefined;

/** What this canopy backend can do for the clients on it, so the UI hides
 *  controls a headless or non-macOS backend cannot perform rather than
 *  showing them dead. A shared backend in a Linux container has `openers`
 *  false: the desktop openers and the launcher are macOS `open`/`osascript`
 *  and cannot run there. The in-browser core (shells, runs, git, search) is
 *  unaffected; it belongs to wherever the repo lives, which is the backend. */
export interface Backend {
  /** the backend host is a macOS desktop, so the desktop openers (kitty,
   *  Terminal, Finder, agent, herdr) and the launcher work; false in a
   *  container, where the UI hides them */
  openers: boolean;
  /** the ssh alias a client uses to reach this backend for VS Code
   *  Remote-SSH (from `CANOPY_SSH_HOST`), or null when unset */
  sshHost: string | null;
  /** the agent harnesses whose binary this backend finds, so the UI greys
   *  out one a machine lacks; absent from a backend older than harnesses,
   *  which only ever started claude */
  harnesses?: Harness[];
  /** the backend keeps the name a tab gives its shell (`TermInfo.label`),
   *  so a shell's having none means the name was taken off; absent from a
   *  backend older than that, whose shells never carry one */
  labels?: true;
  /** the backend takes files for a message to a run, and a chat's first
   *  message may be a `/command` (FR-092) */
  attach?: true;
}

/** A helper: `canopy helper` running on a client machine, dialled in to the
 *  backend over a websocket and registered with what it can open there. A
 *  browser picks the helper that is its own machine by name (`helper` in its
 *  settings); when the backend sees real client addresses, a browser adopts
 *  the one helper at its own address by itself. */
export interface HelperInfo {
  /** the machine's name, what the helper was started with; one helper per
   *  name, a newer one replacing an older */
  name: string;
  /** the helper's `process.platform`: darwin, linux */
  platform: string;
  /** the openers it runs there */
  openers: OpenerId[];
  /** the harnesses an intent may name for it to start; absent from a
   *  helper older than harnesses, which drops an intent's harness and
   *  would start claude with another harness's flags */
  harnesses?: Harness[];
  /** the iOS simulators and Android emulators it can start a preview in
   *  (FR-050); absent from a helper older than them */
  emulators?: Emulator[];
  /** it dialled in from the backend's own machine, by a loopback address
   *  and a loopback name, so a dev server's localhost is its localhost too */
  local?: boolean;
  /** unix ms of the registration */
  since: number;
  /** the address the backend saw the helper dial in from */
  address: string;
}

/** Which canopy this is: the package version and the commit it was built
 *  from. `commit` is null when neither git nor the build said (a tarball
 *  without `.git` and no CANOPY_COMMIT); `dirty` is a checkout with
 *  uncommitted changes to tracked files, which the commit alone does not
 *  describe. */
export interface BuildInfo {
  version: string;
  commit: string | null;
  /** the commit's committer date, ISO 8601 */
  committedAt: string | null;
  dirty: boolean;
}

/** `GET /api/about`: the server's build and where and since when it runs. */
export interface About extends BuildInfo {
  /** ms since the epoch */
  startedAt: number;
  bun: string;
  platform: string;
  arch: string;
  hostname: string;
  /** the scan root the server was started on */
  root: string;
  homepage: string | null;
  /** an isolated coordinator runner is set up (CANOPY_COORD_SOCKET) and
   *  has answered, so a coordinate run can start here (FR-010) */
  coordinator: boolean;
}

/** What the backend knows about one browser: the address it sees it at, and
 *  whether that is the backend's own machine with a desktop (a Mac running
 *  canopy), in which case the openers run there with no helper. */
export interface ClientInfo {
  address: string;
  local: boolean;
  /** the address is one many browsers arrive under (docker's proxy in
   *  front of a container hands the backend its own gateway for every
   *  client), so it says nothing about which machine the browser is on */
  shared: boolean;
  /** the backend's own simulators and emulators, when `local` (FR-050) */
  emulators?: Emulator[];
}

/** One browser on the backend, as presence shows it: a browser profile is
 *  one device (its id lives in localStorage, so two windows of one profile
 *  are one device with two streams), named by the user or by its user
 *  agent. Best effort: it comes off the event stream's open and close. */
export interface Device {
  /** the browser's own id, 16 hex digits it made and keeps */
  id: string;
  /** what the user calls it, or the browser's guess ("Mac, Chrome") */
  name: string;
  /** the browser's platform word: mac, android, windows, linux, ios, other */
  platform: string;
  /** the address the backend sees it at (a proxy's when `shared`) */
  address: string;
  /** unix ms of the oldest stream it has open now */
  since: number;
  /** how many event streams (windows, tabs) it has open */
  streams: number;
  /** the person whose browser it is, by id (FR-074); absent on a backend
   *  from before there were people, where it is the owner's */
  person?: string;
}

export const DEVICE_PLATFORMS = ["mac", "android", "windows", "linux", "ios", "other"] as const;
export type DevicePlatform = (typeof DEVICE_PLATFORMS)[number];

/** What one browser can have opened on its own machine, and who does it: the
 *  backend itself when the browser is on the backend host and that host has a
 *  desktop, the helper the browser picked, or nobody, in which case the UI
 *  shows no opener but the VS Code link. Derived in the browser from
 *  `ClientInfo`, the helper list and its own choice. */
export interface ClientCaps {
  openers: OpenerId[];
  via: "backend" | "helper" | null;
  helper: HelperInfo | null;
  /** the simulators and emulators that machine can show a preview in */
  emulators: Emulator[];
}

/* ---------- emulators: a preview on a simulated device (FR-050) ---------- */

export const EMULATOR_KINDS = ["ios", "android"] as const;
/** an iOS simulator (Xcode's simctl) or an Android emulator (an AVD) */
export type EmulatorKind = (typeof EMULATOR_KINDS)[number];

export const EMULATOR_FORMS = ["phone", "tablet", "other"] as const;
/** what the device is shaped like; "other" is a watch, a TV, glasses */
export type EmulatorForm = (typeof EMULATOR_FORMS)[number];

/** One device a machine can start and open a page in. */
export interface Emulator {
  kind: EmulatorKind;
  /** the simulator's UDID, or the AVD's name */
  id: string;
  /** what the user sees: "iPhone 17 · iOS 26.5", "Pixel 7 (privatelm)" */
  name: string;
  form: EmulatorForm;
  /** it is running now */
  running?: boolean;
}

/** `POST /api/repos/emulator`'s answer: the device and the address it was
 *  sent to, and a note when it was still starting as the answer went */
export interface EmulatorOpened {
  ok: true;
  url: string;
  note?: string;
}

export interface ScanResult {
  /** the launch root */
  root: string;
  /** every source, the launch root first, with its scan outcome */
  sources: SourceState[];
  repos: Repo[];
  scannedAt: number;
  /** what this backend can do for its clients */
  backend: Backend;
}

/** The palette's own token names; a workspace's identity color is one of
 *  them, so it follows the theme like every other color. */
export const WS_COLORS = ["moss", "lichen", "rust", "sky", "bark"] as const;
export type WsColor = (typeof WS_COLORS)[number];

export interface Workspace {
  name: string;
  /** absolute repo paths — stable across different scan roots */
  repos: string[];
  /** the member new code goes in: a workspace run's cwd. One of `repos`;
   *  absent means the first member */
  primary?: string;
  color?: WsColor;
}

export const isWsColor = (v: unknown): v is WsColor => typeof v === "string" && (WS_COLORS as readonly string[]).includes(v);

/** Where a workspace run works: the marked primary, else the first member. */
export const effectivePrimary = (ws: Workspace): string | null => ws.primary ?? ws.repos[0] ?? null;

export type PeerRole = "git" | "mirror";
export type PeerSync = "off" | "dry" | "on";

/** A machine this one pulls from. `alias` is an ssh_config alias; null is a
 *  folder on this machine (tests, and a peer mounted locally). `root` is the
 *  peer's workspace root: home-relative unless absolute. */
export interface Peer {
  name: string;
  alias: string | null;
  root: string;
  role: PeerRole;
  /** globs over repo ids; absent means every repo */
  repos?: string[];
}

export interface PeerSeen {
  name: string;
  ok: boolean;
  at: number;
  error?: string;
}

/** One branch where this repo and a peer disagree. */
export interface PeerBranch {
  branch: string;
  peer: string;
  ahead: number;
  behind: number;
}

/** One path a peer's WIP touches, as `git diff --name-status` names it
 *  against the WIP's parent. An untracked file shows as "A": the snapshot
 *  tree is built with `git add -A`, which erases that difference. */
export interface PeerWipPath {
  status: string;
  path: string;
}

export interface PeerWip {
  peer: string;
  branch: string;
  at: number;
  parent: string;
  hash: string;
  /** every path the WIP touches, however many `paths` lists */
  files: number;
  /** the first WIP_PATHS of them; absent from a backend older than this */
  paths?: PeerWipPath[];
}

export interface PeerState {
  moved: { branch: string; from: string; to: string; peer: string }[];
  diverged: PeerBranch[];
  wip: PeerWip[];
  ownWip?: { branch: string; at: number };
  peerOnly: { peer: string; branch: string }[];
  /** no git peer has this repo */
  onlyHere: boolean;
  /** what dry mode would have moved, instead of `moved` */
  would?: { branch: string; to: string; peer: string }[];
  /** origin tracking refs carried forward to a peer's view of them, so a
   *  branch the pass brought in is not counted as unpushed against an
   *  origin this machine never fetched; `ref` is the short name
   *  (`origin/main`). Present only when something moved. */
  upstreams?: { ref: string; from: string; to: string; peer: string }[];
  error?: string;
  at: number;
}

/** Another canopy server this page may connect to: its name (a peer name,
 *  so `|` can never appear in it) and where it answers. `public` is an
 *  https origin behind the edge gate; `tailnet` an origin on the tailnet. */
/** the Library sync's mode, as `peerSync`'s */
export type LibrarySyncMode = "off" | "dry" | "on";

export interface BackendEntry {
  name: string;
  public?: string;
  tailnet?: string;
}

/** What a screen layout profile sets: a few of the page's own settings and
 *  layout values, each optional, so a profile leaves alone what it does not
 *  name. Never a panel: which repos are open stays the window's. */
export interface ScreenLayout {
  /** the dock's panels side by side in columns, or one cell of tabs */
  arrange?: "columns" | "tabs";
  /** the dock takes the cards' room and scrolls sideways */
  carousel?: boolean;
  /** the repo tree beside the cards */
  sidebarOpen?: boolean;
  /** its width, CSS px */
  sidebarWidth?: number;
  /** the width the cards keep beside the dock, CSS px (FR-015) */
  cardsWidth?: number;
  /** every dock column's width, CSS px */
  columnWidth?: number;
  /** the panels' zoom, 0.5 to 2 */
  panelZoom?: number;
  /** the shells' font size in place, px */
  termFont?: number;
  /** how much a repo's panel shows */
  level?: "intermediate" | "advanced";
  /** the sections every panel leaves out */
  sectionsHidden?: string[];
  /** the event feed along the bottom */
  feedOpen?: boolean;
  /** the agents board's layout */
  agents?: BoardLayout;
  /** what the shell windows hold besides shells (FR-030), applied by hand */
  tabs?: TabTemplate;
  /** the sizes set at the page's pane seams, CSS px by pane (FR-063,
   *  panesizes.ts). They land as a whole: a pane this leaves out goes back
   *  to the stylesheet's size, so an empty record clears every one. */
  paneSizes?: PaneSizes;
}

/** A split of a card's shell section: a leaf names one of the card's
 *  sections or "shell", the card's first shell; a split lays two side by
 *  side (`row`) or stacked (`col`), the first taking `at`. The same shape
 *  as the page's split groups (ui/src/splitpanes.ts), by name, not by id. */
export type TabTree = { pane: string } | { dir: "row" | "col"; at: number; a: TabTree; b: TabTree };

/** A screen's tab template (FR-030): no repo in it, so it lands on any
 *  card. Applied, every open card's shell section takes `panel` as tabs,
 *  split as `split` says, and the strip takes the popups in `strip`. A
 *  field left out leaves that part as it is; an empty list clears it. */
export interface TabTemplate {
  /** the sections every open card shows as tabs beside its shells */
  panel?: string[];
  /** how they split with the card's first shell */
  split?: TabTree;
  /** the popups sitting as tabs in the strip */
  strip?: string[];
}

/** The agents board's layouts (ui/src/board.ts): a rail of rows beside one
 *  agent in focus, a wall of equal tiles, a spotlight sized by need, a
 *  dashboard, a board by state and lanes on the day's clock. Here so a
 *  screen layout profile can name one. */
export const BOARD_LAYOUTS = ["rail", "wall", "spotlight", "dashboard", "triage", "lanes"] as const;
export type BoardLayout = (typeof BOARD_LAYOUTS)[number];

/** `GET /api/terms/screen`: what a shell's pane shows now, colours kept as
 *  escape codes, one line per row; null text on a plain pty, which has no
 *  pane to read */
export interface TermScreen {
  text: string | null;
}

/** A screen layout profile: a screen it is for, by name and size, and the
 *  layout it gives that screen. The built-in ones are the recommended
 *  presets, one per common size, which can be edited and reset but not
 *  deleted; the user's own can be anything. Kept on the home backend
 *  (`/api/layouts`). */
export interface ScreenProfile {
  id: string;
  name: string;
  /** the device it is for, in the user's words: "MacBook Pro 16" */
  device: string;
  /** the model the device names itself, where it does (a monitor through
   *  Chrome's screen details, a phone through its browser's hints) */
  model?: string;
  /** the screen's physical pixels, CSS px times the device pixel ratio */
  width: number;
  height: number;
  /** the device pixel ratio it was measured at */
  dpr?: number;
  layout: ScreenLayout;
  /** a recommended preset rather than one the user made */
  builtin?: true;
  /** a preset the user changed, which a reset puts back */
  edited?: true;
}

export interface CanopyConfig {
  port: number;
  maxDepth: number;
  /** dir names never descended into */
  ignore: string[];
  workspaces: Workspace[];
  recentRoots: string[];
  /** extra folders scanned alongside the launch root, in display order */
  sources: StoredSource[];
  /** the claude-history CLI; null looks on PATH, then in ~/dev/dev-tools */
  historyBin: string | null;
  /** which agent a repo starts, whole or per role, keyed by the repo's
   *  absolute path (or ssh locator) like workspaces are; an entry written
   *  before roles existed is plain `AgentSettings` on disk and reads as
   *  `{ all: entry }`. A repo with no entry follows the role and default
   *  routes (core/route). */
  agents: Record<string, RepoAgent>;
  /** named agent settings a route can point at; `default` is the backend
   *  default, and the builtin `DEFAULT_AGENT` when unset */
  profiles: Record<string, AgentSettings>;
  /** the route per role: a profile or settings of its own */
  agentRoles: Partial<Record<AgentRole, AgentPick>>;
  agentWorkflows?: Record<string, AgentPick>;
  agentTasks?: Record<string, AgentPick>;
  /** how a repo's builds are made and run, keyed like agents */
  launchers: Record<string, LaunchSettings>;
  /** per-machine task overrides by repo path (core/tasks) */
  tasks: Record<string, TaskPatch[]>;
  /** per-machine health checks by repo path, over the repo's own
   *  `.canopy/health.json` (core/repohealth) */
  health: Record<string, RepoCheckDef[]>;
  /** per-machine warm worktree count by repo path (core/warm); the repo's gates file is the default, never acted on */
  warm: Record<string, number>;
  /** the capacity governor's thresholds and observed dollar figure (FR-036) */
  capacity: CapacitySettings;
  /** the repos archived in canopy, by path like agents */
  archived: string[];
  /** the repos starred in canopy, by path like agents */
  favorites: string[];
  /** the repos that count as the harness, by path like favorites; null until
   *  the first start seeds it from canopy's own package name */
  harness: string[] | null;
  /** whether the server fetches the user's own local repos in the background
   *  (every REMOTE_REFRESH), so behind counts and remote tips stay current */
  fetch: boolean;
  /** Whether a shell's history is written to disk so it can be restored
   *  after the machine goes down. Off by default and deliberately: what a
   *  shell printed is whatever it printed, secrets included, and this keeps
   *  it in a file that outlives the process. */
  keepShells: boolean;
  /** whether canopy posts its runs, flows and fleets to tailchan: an end to
   *  its channel, a prompt or a gate waiting on you as a DM (which pings) */
  tailchanNotify: boolean;
  /** this machine's name among its peers; null until set */
  self: string | null;
  /** the machines this one pulls from (see docs/superpowers/specs/2026-09-23-peer-sync-design.md) */
  peers: Peer[];
  /** whether the peer pass runs: off, dry (report only) or on */
  peerSync: PeerSync;
  /** whether this backend pulls the others' Library entries: off, dry
   *  (report only) or on (docs/superpowers/specs/2026-10-24-library-sync-design.md) */
  librarySync: LibrarySyncMode;
  /** ignored files copied from a peer when a repo lacks them (names or simple globs) */
  seed: string[];
  /** the canopy backends a page served from here may connect to, in the
   *  order a client falls back through (see the multi-backend spec) */
  backends: BackendEntry[];
  /** GitHub owners, besides the gh login, whose repos the incubator may
   *  extend (amendment 6, ruling 17); none by default */
  extendOwners: string[];
  /** the ranger, canopy's always-on agent on this backend; off by default */
  ranger: RangerSettings;
  /** the sweep: what went idle and is offered for closing; its schedule is off by default */
  sweep: SweepSettings;
  /** whether canopy keeps this machine from idle sleep: never, always, or
   *  while an agent here works (core/awake); off by default */
  awake: AwakeMode;
  /** web push (FR-042): the `mailto:` the push services are given as this
   *  backend's contact on every push */
  push: PushSettings;
}

export interface PushSettings {
  subject: string;
}

export const PUSH_SUBJECT = "mailto:canopy@localhost";

/** a `mailto:` or https URL, as RFC 8292 wants the subject */
export function normalizePush(v: unknown): PushSettings {
  const subject = v !== null && typeof v === "object" && "subject" in v && typeof v.subject === "string" ? v.subject.trim() : "";
  return { subject: /^(mailto:\S+@\S+|https:\/\/\S+)$/.test(subject) ? subject : PUSH_SUBJECT };
}

/** When canopy holds the machine awake: never, always, or while an agent on
 *  this machine is working. */
export type AwakeMode = "off" | "always" | "working";
export const AWAKE_MODES: readonly AwakeMode[] = ["off", "always", "working"];

/** `GET /api/awake` and the `awake` event: the mode, whether a hold is in
 *  place right now, and whether this backend can hold one at all. */
export interface AwakeInfo {
  mode: AwakeMode;
  /** a caffeinate or systemd-inhibit child is alive */
  holding: boolean;
  /** this machine can hold itself awake: a Mac or Linux host with the
   *  binary, not a container */
  available: boolean;
  /** why it cannot, or why the last hold ended; null when all is well */
  why: string | null;
  /** agents working on this machine, as last counted */
  working: number;
}

/** Where keep awake stands in a few words, for the CLI and Settings:
 *  "holding the machine awake", "not holding, 0 agents working",
 *  "unavailable: running in a container, …". */
export function awakeWords(info: AwakeInfo): string {
  if (!info.available) return `unavailable: ${info.why ?? "this machine cannot hold itself awake"}`;
  const agents = `${info.working} agent${info.working === 1 ? "" : "s"} working`;
  const hold = info.holding ? "holding the machine awake" : info.mode === "working" ? `not holding, ${agents}` : "not holding";
  return `${hold}${info.why ? ` (${info.why})` : ""}`;
}

/* ---------- the launcher: release builds and pull requests, run here ---------- */

/** How canopy builds and runs a repo: its released builds, a pull request's
 *  checkout, or the checkout itself. Blank fields fall back to what a file's
 *  name says (asset, launch) or leave the step out (build, run). */
export interface LaunchSettings {
  /** a glob the release asset for this machine matches, `*-macos-arm64.dmg`;
   *  blank picks by the platform words in the names */
  asset: string;
  /** shell line run in a checkout before it can be launched; blank skips it */
  build: string;
  /** shell line that launches a checkout, run from its root; blank means the
   *  checkout cannot be launched */
  run: string;
  /** shell line that launches an installed release, `{file}` being the app or
   *  binary the download unpacked; blank opens it the way its kind says */
  launch: string;
}

export const DEFAULT_LAUNCH: LaunchSettings = { asset: "", build: "", run: "", launch: "" };

export interface ReleaseAsset {
  name: string;
  size: number;
  /** the public download address */
  url: string;
  /** the API address, which a private repo's download asks with a token */
  apiUrl: string;
}

/** One release as the forge lists it, with the asset canopy would install. */
export interface Release {
  tag: string;
  name: string;
  prerelease: boolean;
  /** unix ms; 0 for a draft */
  publishedAt: number;
  url: string;
  assets: ReleaseAsset[];
  /** the asset name that fits this machine, when one does */
  pick: string | null;
}

/** An open pull request, enough to check it out and say what it is. */
export interface Pull {
  number: number;
  title: string;
  author: string;
  /** the head branch */
  branch: string;
  draft: boolean;
  /** unix ms */
  updatedAt: number;
  url: string;
}

export type BuildKind = "release" | "pr" | "local";

/** Something the launcher can run: an installed release, a pull request's
 *  built checkout, or the repo's own checkout. Keys read `release:<tag>`,
 *  `pr:<number>` and `local`. */
export interface Build {
  key: string;
  kind: BuildKind;
  label: string;
  /** the folder it lives in: the unpacked release, the worktree, or the repo */
  dir: string;
  /** what a launch runs, one line; null when nothing in the folder can run */
  what: string | null;
  /** unix ms when it was installed or last built; 0 for the local checkout */
  at: number;
  launches: number;
  /** unix ms of the last launch */
  lastLaunch: number | null;
  /** a process canopy started from it is still going */
  running: boolean;
  /** the commit a pull request's checkout was built at */
  head?: string;
}

export type JobKind = "install" | "build";
export type JobStatus = "working" | "done" | "failed" | "stopped";

/** A download or a build in progress, with the tail of its output. */
export interface Job {
  id: string;
  repoId: string;
  kind: JobKind;
  /** the build key it produces */
  build: string;
  title: string;
  status: JobStatus;
  startedAt: number;
  endedAt?: number;
  /** the last JOB_TAIL lines the process printed */
  lines: string[];
  /** bytes so far and in total for a download; total 0 when unknown */
  progress?: { done: number; total: number };
  error?: string;
}

/** how many lines of output a job keeps */
export const JOB_TAIL = 400;

export const isJobActive = (j: Job): boolean => j.status === "working";

/* ---------- agent settings: which harness starts, and how, for a repo ---------- */

/** The agent harnesses canopy starts: Claude Code, Codex and Antigravity. What differs
 *  between them (flags, resume, sessions) is a table in core/harness. */
export const HARNESSES = ["claude", "codex", "antigravity"] as const;
export type Harness = (typeof HARNESSES)[number];

export const isHarness = (v: unknown): v is Harness => typeof v === "string" && (HARNESSES as readonly string[]).includes(v);

/** who may go first when the plan's window runs low (FR-036); plan 2 puts
 *  one on every start, this plan only defines it */
export const PRIORITIES = ["interactive", "normal", "low"] as const;
export type Priority = (typeof PRIORITIES)[number];

/** Model aliases the claude CLI takes; "default" leaves the choice to it.
 *  Codex takes any model name (core/harness has the rule). */
export const AGENT_MODELS = ["default", "fable", "opus", "sonnet", "haiku"] as const;
export type AgentModel = (typeof AGENT_MODELS)[number];

/** Every effort some harness takes; which harness takes which is in
 *  core/harness ("ultra" is codex's alone). */
export const AGENT_EFFORTS = ["default", "low", "medium", "high", "xhigh", "max", "ultra"] as const;
export type AgentEffort = (typeof AGENT_EFFORTS)[number];

/** Applied wherever canopy starts an agent for the repo: a shell's agent,
 *  the agent opener, a herdr workspace, and the runs and chats in the
 *  browser. An entry saved before harnesses has no `harness` and reads as
 *  claude. */
export interface AgentSettings {
  harness: Harness;
  /** claude: one of AGENT_MODELS; codex: "default" or a model name */
  model: string;
  effort: AgentEffort;
  /** a configured provider id for Codex; absent or "default" uses the CLI config */
  provider?: string;
  /** skip every permission prompt (claude's --dangerously-skip-permissions,
   *  bypassPermissions mode for a run; codex's
   *  --dangerously-bypass-approvals-and-sandbox). On by default: canopy is a
   *  cockpit for one's own repos, and a prompt nobody is watching just stalls. */
  yolo: boolean;
  /** anything else for the command line, split like a shell would */
  extra: string;
  /** a run on these settings holds canopy's tools (FR-038): a `run` token and
   *  the `canopy` MCP server. Absent is off, and no start turns it on for you */
  canopyTools?: boolean;
}

export const DEFAULT_AGENT: AgentSettings = {
  harness: "claude",
  model: "default",
  effort: "default",
  yolo: true,
  extra: "",
};

/** The kinds of work canopy starts an agent for: an interactive shell (the
 *  panel's own, a new agent shell, resume, the agent and herdr openers, the
 *  guided panel's asks), a chat and a job (the runner's two modes), a
 *  workflow step, a commit-message suggestion, and a coordinator, whose
 *  model and effort are kept apart from the runs it proposes. */
export const AGENT_ROLES = ["shell", "chat", "job", "flow", "suggest", "coordinate"] as const;
export type AgentRole = (typeof AGENT_ROLES)[number];

export const isAgentRole = (v: unknown): v is AgentRole => typeof v === "string" && (AGENT_ROLES as readonly string[]).includes(v);

/** What a route points at: a named profile, or settings of its own. */
export type AgentPick = { profile: string } | AgentSettings;

/** One repo's override: a pick for every role, and picks per role that
 *  beat it. */
export interface RepoAgent {
  all?: AgentPick;
  roles?: Partial<Record<AgentRole, AgentPick>>;
  workflows?: Record<string, AgentPick>;
  tasks?: Record<string, AgentPick>;
  /** FR-040: the chat's collision say is off for this repo; absent means on */
  collisionSay?: false;
}

/** A named workflow or agent task. Shell commands in the Tasks panel do
 *  not start agents and therefore do not use these routes. */
export type AgentScope = { kind: "workflow" | "task"; name: string };

/** A one-off choice at launch that beats every route: a profile by name, or
 *  a harness ("new codex shell"), which takes the route's own settings when
 *  they are that harness's and the first profile of that harness otherwise. */
export type LaunchPick = { profile: string } | { harness: Harness };

/** `GET /api/agents` and the `agents` event: the backend's whole routing. */
export interface AgentRoutes {
  /** every profile, `default` always among them */
  profiles: Record<string, AgentSettings>;
  roles: Partial<Record<AgentRole, AgentPick>>;
  /** the repo overrides by path */
  repos: Record<string, RepoAgent>;
  workflows?: Record<string, AgentPick>;
  tasks?: Record<string, AgentPick>;
}

/** Where resolved settings came from, first layer that answered winning. */
export const AGENT_LAYERS = ["explicit", "repo-workflow", "workflow", "repo-task", "task", "repo-role", "repo", "role", "default", "builtin"] as const;
export type AgentLayer = (typeof AGENT_LAYERS)[number];

/** A layer that named something but was passed over, and why: a profile
 *  that is gone, or a harness the role cannot run yet. */
export interface AgentSkip {
  from: AgentLayer;
  profile?: string;
  why: string;
}

export interface ResolvedAgent {
  settings: AgentSettings;
  from: AgentLayer;
  /** the profile the settings came from, when a profile pick answered */
  profile?: string;
  /** the layers above `from` that were passed over */
  skipped?: AgentSkip[];
}

/** `GET /api/agents/resolve?id=`: each role's resolved settings for one
 *  repo, and the harnesses the backend has. */
export interface AgentTable {
  roles: Record<AgentRole, ResolvedAgent>;
  harnesses: Harness[];
}

/** A source as config holds it: everything but the launch flag. */
export type StoredSource = SourcePlace & { id: string; label: string };

/** Whether a push has anywhere to land. "unknown" means we could not tell and
 *  the UI stays quiet — a hint on every repo is worse than no hint. */
export type PushAccess = "ok" | "denied" | "unknown";

export interface LogEntry {
  hash: string;
  subject: string;
  author: string;
  when: string;
  /** on no remote yet: past the upstream, or on no remote-tracking branch at
   *  all when the branch has no upstream; the commits a push would send */
  unpushed?: true;
}

/** One path a commit touched, with the line counts git's numstat gives it. */
export interface CommitFile {
  path: string;
  /** the old path of a rename or copy */
  orig?: string;
  /** git's status letter: M A D R C T U, or X for anything it cannot name */
  status: string;
  /** null for a binary file, where lines mean nothing */
  added: number | null;
  deleted: number | null;
}

/** What the history drill shows for one commit. */
export interface CommitDetail {
  /** full 40-character hash */
  hash: string;
  short: string;
  subject: string;
  /** the message after the subject, trimmed; empty when there is none */
  body: string;
  author: string;
  email: string;
  /** committer time, unix seconds */
  at: number;
  parents: string[];
  files: CommitFile[];
}

/* ---------- openers: where a repo opens ---------- */

/** Apps a repo opens in. `agent` is the repo's agent itself (the shell
 *  role's harness): an interactive session in a terminal window at the repo,
 *  kitty when it is installed and Terminal otherwise. `herdr` is the same
 *  session inside a herdr workspace (herdr.dev, the terminal workspace
 *  manager for coding agents). Both start it with the repo's agent settings. */
export const OPENER_IDS = ["kitty", "terminal", "code", "finder", "agent", "herdr"] as const;
export type OpenerId = (typeof OPENER_IDS)[number];

/** The openers that start an agent rather than a plain app. */
export const AGENT_OPENERS: readonly OpenerId[] = ["agent", "herdr"];

/* ---------- runs: a job handed to Claude Code for one repo ---------- */

export const RUN_ACTIONS = ["ask", "chat", "propose", "coordinate"] as const;
export type RunAction = (typeof RUN_ACTIONS)[number] | "compare";

export const isRunAction = (v: unknown): v is RunAction => typeof v === "string" && (v === "compare" || RUN_ACTIONS.some((action) => action === v));

/** One card a coordinator proposed (FR-010): a branch run's worth of work in
 *  one repo, or, with action `project`, a new project made in the incubator.
 *  It waits as `proposed` until the user presses start these, then `queued`
 *  until a slot frees, `running` as its child run (a project card, as its
 *  sprout), and settles `done` or `failed`; `dropped` when the coordinator
 *  ended first. */
export interface CoordTask {
  /** `t1`, `t2`, ... in the order the coordinator proposed them */
  id: string;
  title: string;
  /** a repo id this backend knows, a local one; a project card's is the
   *  goal anchor `~goal`, since it works in no repo */
  repo: string;
  /** the whole of what the child is told: it sees nothing else; a project
   *  card's title and note are the idea the incubator is given */
  note: string;
  /** `project` makes a new project in this backend's incubator in place of
   *  a run (FR-067 plan 3) */
  action: "propose" | "ask" | "project";
  state: "proposed" | "queued" | "running" | "done" | "failed" | "dropped";
  /** the child run's id, once it started */
  run?: string;
  /** the child's work item, once it started (FR-037) */
  work?: string;
  /** 2 or 3 starts a best-of-N group in place of one child (FR-033); absent is one */
  times?: number;
  /** names of the goal's files the card's worker needs; a goal from the top only (FR-067) */
  files?: string[];
  /** a branch of the card's own repo whose kept worktree the card runs in, in place; never qualified (FR-067) */
  tree?: string;
  /** the kept tree's own repo id (`trees:<repo key>/<slug>`), set when the card's run starts */
  treeRepo?: string;
  /** the group this card started, in place of `run` */
  group?: string;
  /** how it settled, in a word or two: "landed", "sent back", or a start's
   *  error; while it waits for capacity, the governor's words */
  outcome?: string;
  /** its child hit the plan's usage limit (FR-036): 0 while the card waits
   *  for the reset, 1 once the child resumed on its branch; a second limit
   *  fails the card */
  limited?: 0 | 1;
  /** what the card starts with: a kit.json loadout and Eric's overrides of it */
  equip?: CardEquip;
  /** a workflow to run in place of a single run; the card starts one flow */
  workflow?: string;
  /** Eric picked the repo's own workflow of that name */
  workflowRepo?: true;
  /** ids of cards of the same coordinator this one waits for, until each has landed */
  after?: string[];
  /** the child flow's id, in place of `run` */
  flow?: string;
  /** the child's branch (`RunBranch.origin`), once it started */
  branch?: string;
  /** a project card's sprout in the incubator (`sp_` and 12 hex), once it
   *  started; it holds this in place of `run` */
  sprout?: string;
}

/** the actions a card's run takes: every card's but a project card's, which starts no run */
export type RunCardAction = Exclude<CoordTask["action"], "project">;

/** What a card starts with (FR-065): a kit.json loadout and Eric's overrides of it.
 *  A card with no loadout takes the repo's, the machine's or kit.json's
 *  default when it starts (FR-069); `none` takes none. */
export interface CardEquip {
  loadout?: string;
  model?: string;
  effort?: AgentEffort;
  skills?: string[];
  mcp?: string[];
  /** a kit provider of the loadout's harness, or `default` for the harness's own login (FR-069) */
  provider?: string;
}

export type RunStatus =
  /** the process is starting or Claude is working */
  | "working"
  /** a permission or a question is waiting for the user */
  | "waiting"
  /** a chat between turns: Claude has answered and waits for the next message */
  | "idle"
  | "done"
  | "failed"
  /** the harness reported the plan's usage limit: the work is sound and
   *  waits for the reset (FR-036); `error` is the limit text */
  | "limited"
  | "stopped";

export interface RunTool {
  /** tool name as Claude Code reports it: Bash, Edit, Read, ... */
  name: string;
  /** one line for the timeline: the command, the file, or the tool name */
  title: string;
  status: "running" | "ok" | "error";
  /** tool output, truncated */
  output?: string;
  /** the files the call touches, as paths from the run's folder (its
   *  worktree or checkout); one outside it is kept absolute. A path ending
   *  in `/` is a folder moved or removed whole. Set for Edit, Write,
   *  MultiEdit, NotebookEdit and what a Bash line writes (`writtenPaths`);
   *  reading is not touching (FR-040) */
  paths?: string[];
  /** a Bash line canopy could not read (opaque or vague): it may have written anything */
  touchesUnknown?: true;
}

/** One line of the agent's own checklist (Claude's TaskCreate or TodoWrite). */
export interface RunTodo {
  /** the agent's id: "3" from "Task #3 created", or the index for TodoWrite */
  id: string;
  subject: string;
  status: "pending" | "in_progress" | "completed";
  /** the present-tense form the agent gave, shown while in progress */
  active?: string;
}

export interface RunStep {
  id: string;
  /** unix ms */
  at: number;
  /** Claude's words (text), a tool call, a one-line remark from canopy, or a
   *  message the user sent in a chat */
  kind: "text" | "tool" | "note" | "user";
  text?: string;
  tool?: RunTool;
  /** the step id of the Agent call this ran under, for a subagent's steps */
  parent?: string;
}

export interface RunQuestionOption {
  label: string;
  description: string;
}

export interface RunQuestion {
  question: string;
  /** chip label, a few characters */
  header: string;
  options: RunQuestionOption[];
  multiSelect: boolean;
}

/** A flow's step by name: which workflow, which of its steps. */
export interface FlowStepName {
  workflow: string;
  step: string;
  /** where the workflow's file came from; a remembered rule for a step or a
   *  workflow names it, so a repo's own same-named file never inherits one */
  source: WorkflowSource;
}

/** A permission a run asks for, before canopy numbers it. */
export interface PermissionAsk {
  kind: "permission";
  tool: string;
  /** what Claude wants to do, as one line */
  title: string;
  /** the full command or input, for the details view */
  detail: string;
  /** the agent's own words for it: Claude's Bash `description`, Codex's reason */
  description?: string;
  /** a shell prompt's command, unwrapped from Codex's `/bin/sh -lc` */
  command?: string;
  /** where a command runs, when the request names a folder (Codex) */
  cwd?: string;
  /** the files a file tool touches */
  paths?: string[];
  /** why no remembered rule may answer this one and none is offered: a
   *  sandbox escalation, an older Codex approval, an incubator stage's run */
  noRule?: string;
}

export type RunPrompt =
  | (PermissionAsk & { id: string })
  | { id: string; kind: "question"; questions: RunQuestion[] }
  /** a plan the agent wants approved before it builds (Claude's
   *  ExitPlanMode); `auto` says whether "run on its own" may be offered */
  | { id: string; kind: "proposal"; plan: string; auto: boolean };

/** Where the latest proposal stands: waiting on the user, approved (asking
 *  before commands, or running on its own), sent back with a note, or turned
 *  down. Kept on the run rather than read off the timeline, whose oldest
 *  steps fall off on a long build. */
export type ProposalState = "waiting" | "approved" | "approved-auto" | "sent back" | "turned down";

/** Where a remembered rule applies: one workflow's step wherever it runs, a
 *  whole workflow, or one repo (every run in it, a flow's included). */
export type RememberScope =
  | { kind: "step"; workflow: string; step: string; source: SharedWorkflowSource }
  | { kind: "workflow"; workflow: string; source: SharedWorkflowSource }
  | { kind: "repo"; path: string };

/** a workflow file canopy or the user wrote, never a repo's own: only
 *  these can hold a remembered rule for a step or a whole workflow */
export type SharedWorkflowSource = Exclude<WorkflowSource, "repo">;

/** An allow that also remembers: the rule, and which of the run's scopes it
 *  is kept for; the server works the scope out from the run itself. */
export interface RememberAsk {
  rule: string;
  scope: RememberScope["kind"];
}

/** A rule canopy keeps in its config dir and answers matching run
 *  permissions with, so they stop asking (`core/remember.ts`). */
export interface RememberedRule {
  id: string;
  /** one of Claude's rules: `Bash(git status:*)`, `Bash(ls)`, `Bash`, `WebFetch` */
  rule: string;
  scope: RememberScope;
  /** unix ms */
  at: number;
  /** the device that remembered it, when it said */
  by?: string;
  /** the prompt's title it was remembered from */
  from?: string;
  /** kept by a write that carried an answer key the broker took, so it may
   *  also answer agents in a terminal (`core/sessionrules.ts`); a rule kept
   *  without one answers canopy's own runs alone, since any shell on this
   *  machine can reach the loopback API that keeps it */
  keyed?: true;
}

/** The user's reply to a RunPrompt. Answers map question text to the chosen
 *  label(s); "allow-all" allows every later permission in the same run; an
 *  allow with `remember` also keeps a rule for later runs. */
export type RunAnswer =
  | { kind: "allow"; remember?: RememberAsk }
  | { kind: "allow-all" }
  /** a proposal approved; `auto` runs it without asking */
  | { kind: "approve"; auto: boolean }
  /** `message`, when given, is what the agent is told in place of the
   *  harness driver's own words */
  | { kind: "deny"; message?: string }
  | { kind: "answers"; answers: Record<string, string> };

/** Token counts for a run, where the harness reports them. Codex reports
 *  thread usage; Claude reports cumulative modelUsage when available. */
export interface RunTokens {
  /** total input tokens, including cache reads and cache creation */
  input: number;
  /** the part of `input` served from the prompt cache */
  cachedInput: number;
  output: number;
  /** the part of `output` spent reasoning */
  reasoning: number;
  total: number;
}

export interface RunResult {
  /** the agent's closing message */
  text: string;
  /** what the run cost, where the harness reports one (Claude Code) */
  costUsd?: number;
  durationMs: number;
  turns: number;
  /** cumulative tokens spent, where the harness reports them */
  tokens?: RunTokens;
  /** the model the harness said it runs, where it said one */
  model?: string;
  /** the provider that served this run, where the harness reports one */
  provider?: string;
}

/** A run that spans a workspace: it works in the primary and may read and
 *  change the other local members. */
export interface WorkspaceScope {
  workspace: string;
  /** absolute path, the run's cwd */
  primary: string;
  /** the other local members, absolute paths, passed with --add-dir */
  others: string[];
  /** those members' repo ids, in `others`' order: the run works in each
   *  one's checkout too, so it is counted there and each side is told of
   *  the other (FR-073). Unset on a scope from before that. */
  otherIds?: string[];
  /** members left out, in words: "ssh://mini/x (on mini)" */
  skipped: string[];
}

export interface Run {
  /** A persisted snapshot, shown read-only after its live run is gone. */
  kept?: true;
  /** a coordinator Eric held: none of its cards starts until he resumes it */
  held?: true;
  /** what the run's loadout resolved to at its start (FR-065) */
  equip?: RunEquip;
  /** folders canopy added beside its cwd (`--add-dir`): a goal's files
   *  folder, for its coordinator and a card that lists them (FR-067) */
  addDirs?: string[];
  id: string;
  repoId: string;
  /** the best-of-N group, set before the first run event */
  group?: string;
  /** who may go first when the plan's window runs low (FR-036): set by
   *  canopy at every start, never by the agent; absent reads as interactive */
  priority?: Priority;
  /** a built-in action's name, or the workflow's name for a flow's step */
  action: string;
  /** the words the chip and the sheet use, copied from the spec at start */
  verb: string;
  progress: string;
  expectsChange: boolean;
  /** a chat keeps its process between turns and takes messages */
  chat: boolean;
  /** the agent doing the work: Claude Code or Codex */
  harness: Harness;
  /** the normalized agent settings resolved when this run started; kept so
   *  later cost rows and history do not depend on today's routing rules */
  agentSettings?: Pick<AgentSettings, "harness" | "model" | "effort" | "provider">;
  /** Claude's session id or Codex's thread id, once the harness said it:
   *  what makes the run resumable in a shell later */
  session?: string;
  /** what the user typed into the note box, if anything */
  note: string;
  /** A few words that tell this run from the others on its repo (FR-073):
   *  cut from its first message at the start, replaced by the model's once
   *  that answers, or typed by hand. Absent on a run with nothing said yet,
   *  a coordinator, an incubator stage and a flow's step. */
  name?: string;
  /** where `name` came from; a name set by hand is never replaced */
  nameBy?: RunNameBy;
  /** the device it was started from, when the request said */
  by?: string;
  /** the person who started it, by id (FR-074): set for a start a person's
   *  page, CLI or shell asked for, absent for a trigger's, a flow's later
   *  step's or the ranger's */
  who?: string;
  /** a flow's step run: its workflow and step, a remembered rule's scope */
  flowStep?: FlowStepName;
  /** the workspace this run spans, when it was started from one */
  workspace?: string;
  /** the other repos a workspace run works in, by id: it is counted in
   *  each one's checkout beside the runs and workflows there (FR-073) */
  alsoIn?: string[];
  status: RunStatus;
  /** unix ms */
  startedAt: number;
  endedAt?: number;
  steps: RunStep[];
  /** the prompt the run is blocked on, when status is "waiting" */
  prompt: RunPrompt | null;
  /** the plan the agent proposed last (propose runs) */
  proposal?: string;
  /** how `proposal` was settled; a new proposal starts it at "waiting" */
  proposalState?: ProposalState;
  /** the agent's checklist as it last stood */
  todos?: RunTodo[];
  result?: RunResult;
  /** why a failed run failed */
  error?: string;
  /** the last usage limit the harness reported on this run, as it said it;
   *  a job ends `limited` on it, a chat stays idle and carries it (FR-036).
   *  `resetsAt` and `window` are the CLI's own, from the `rate_limit_event`
   *  that refused the turn, when it sent one. */
  limited?: { at: number; text: string; resetsAt?: number; window?: CapacityWindow };
  /** a stage run that failed because the stage runner went away under it,
   *  as a hello confirmed; a flow parks on this, never on the error's words,
   *  which carry the stage's own stderr. Also set when the runner refused
   *  the run's process for its fence, which a flow waits out the same way */
  away?: boolean;
  /** with `away`, the stage runner's own words for a fence refusal (never
   *  the stage's output); the flow's park says them */
  awayWhy?: string;
  /** whether git status differed after the run from before it; set when
   *  the run ends, for actions that are supposed to change something */
  outcome?: "changed" | "unchanged";
  /** a branch run's own branch and worktree (the landing queue) */
  branch?: RunBranch;
  /** the run that started this one: a coordinator, for its card's child, or
   *  a run holding canopy's tools (FR-038); `depth` tells them apart */
  parent?: string;
  /** how many runs up its chain goes; absent is 0, as a page's, a trigger's
   *  or a coordinator card's start is (FR-038) */
  depth?: number;
  /** it holds canopy's tools: a `run` token and the `canopy` MCP server */
  canopyTools?: true;
  /** no one answers it (`ActionSpec.unattended`), so it never starts a child */
  unattended?: true;
  /** a coordinator's cards, in the order it proposed them */
  tasks?: CoordTask[];
  /** the number a coordinator's next plan gives its first card, set with
   *  its first cards: a removed card's number is never given again, so it
   *  may be past the last card on the board */
  nextCard?: number;
  /** the stall watchdog's marks (FR-035, `core/stall.ts`): when canopy told
   *  the quiet run to wrap up, and when it stopped the run for going quiet
   *  again */
  stall?: RunStall;
  /** the run this one was forked from, and at which step (FR-043 plan 3) */
  forkOf?: RunFork;
  /** the run this chat is a side question of (FR-077): asked beside it
   *  while it worked, on a fork of its session, with no word of it in the
   *  parent's timeline */
  sideOf?: RunSide;
}

/** Where a run's name came from: `words`, cut from its first message;
 *  `model`, a small model's answer; `hand`, a person's or the caller's. */
export type RunNameBy = "words" | "model" | "hand";

/** When the stall watchdog spoke to a run and when it stopped it, unix ms. */
export interface RunStall {
  warned: number;
  stopped?: number;
}

/** How a fork got the original run's context (FR-043 plan 3): `cut`, Claude
 *  resumed a copy of the original's transcript cut after the step; `whole`,
 *  the whole session was resumed (Codex's thread forked, or a Claude
 *  transcript canopy could not cut) and the first message says where the
 *  cut is; `brief`, a fresh run started from a fenced brief of the steps
 *  to the cut (another harness, or no session left to resume). */
export type ForkHow = "cut" | "whole" | "brief";

/** Where a run was forked from. */
export interface RunFork {
  /** the run it was forked from */
  run: string;
  /** the id of the step it was forked at, the last one the fork knows of;
   *  absent for a fork from the run's end */
  step?: string;
  /** that step's number in the original's timeline, from 1; the count of
   *  its steps for a fork from the end */
  at: number;
  how: ForkHow;
}

/** The run a side question was asked beside (FR-077). */
export interface RunSide {
  /** the parent run's id */
  run: string;
  /** what the parent went by when the question was asked, kept so the side
   *  thread still says where it started once the parent is gone */
  title: string;
}

/** One finished run in the local transcript index. */
export interface KeptRunHead {
  id: string;
  repo: string;
  action: string;
  verb: string;
  harness: Harness;
  status: "done" | "failed" | "stopped" | "limited";
  started: number;
  ended: number;
  cost: number | null;
  session?: string;
  /** Branch identity retained while its landing record or PR is live. */
  origin?: string;
  /** the run's name, when it had one (FR-073) */
  name?: string;
}

/** A finished run's story for the replay bar (FR-043 plan 2), from
 *  `GET /api/runs/<id>/replay`: its steps in order, each at the time it
 *  came, with the prompts the harness asked placed among them. */
export interface RunReplay {
  /** `record`: the run's own steps at their own times, with the prompts its
   *  wire shows the harness asking placed among them. `wire`: every step
   *  folded back out of the wire, for a record a restart left empty or whose
   *  oldest steps were trimmed; canopy's own notes are not in a wire, and a
   *  step's time is the nearest canopy line before it. */
  source: "record" | "wire";
  steps: RunStep[];
  /** the ids of the steps that are a prompt the harness asked */
  asks: string[];
  /** the wire stops short: it reached its size limit and was cut */
  cut: boolean;
}

/** Where a branch run's work stands: still going, commits and a clean
 *  worktree (`ready`, the one state the queue takes), changes left
 *  uncommitted, nothing at all, or cut off by a canopy restart. */
export type RunBranchState = "working" | "ready" | "uncommitted" | "nothing" | "stopped";

export interface RunBranch {
  /** `run/<work id>-<slug>` */
  name: string;
  /** the default branch it was cut from and lands on */
  target: string;
  /** the commit it was cut from */
  base: string;
  /** its worktree, under the config dir */
  dir: string;
  state: RunBranchState;
  /** the branch's own id, in its name and its worktree's folder: every run
   *  on the branch (the first, and each "fix it") carries it, and the
   *  landing record is kept under it */
  origin: string;
  /** the work item this branch serves (FR-037), in its name too; every run on the branch carries it */
  work?: string;
  /** the best-of-N group this run belongs to; members of a group share intended edits (FR-033) */
  group?: string;
  /** the pre-flight said to open a PR when it settles ready, instead of
   *  landing here (FR-011) */
  openPr?: true;
  /** a step of a flow on this branch: the landing queue keeps its record
   *  but sorts nothing until the flow ends and hands the branch over */
  held?: true;
}

/** One check on a PR's head, as canopy reads it: still going, passed,
 *  failed, or skipped (neutral and skipped conclusions). */
export type PrCheckState = "pending" | "pass" | "fail" | "skip";

export interface PrCheck {
  name: string;
  state: PrCheckState;
  /** where GitHub shows it */
  url?: string;
  /** a GitHub Actions run's id, for its failed log */
  actionsRun?: string;
}

/** A PR as one `gh pr view` read it (FR-011). */
export interface PrState {
  number: number;
  url: string;
  status: "open" | "merged" | "closed";
  draft: boolean;
  additions: number;
  deletions: number;
  files: number;
  /** the commit the checks ran on */
  head: string;
  /** GitHub's `mergeable`: MERGEABLE, CONFLICTING or UNKNOWN */
  mergeable: string;
  /** GitHub's `mergeStateStatus`: CLEAN, BLOCKED, BEHIND, DIRTY, ... */
  mergeState: string;
  review: "approved" | "changes" | "none";
  checks: PrCheck[];
}

/** A review comment on a PR's diff. */
export interface PrComment {
  id: number;
  author: string;
  body: string;
  path?: string;
  line?: number;
  url: string;
}

/** A PR a branch run opened and canopy watches (FR-011), kept under
 *  `<configDir>/prs/<id>.json`. */
export interface PrWatch {
  /** the branch's id (`RunBranch.origin`), as in the landing records */
  id: string;
  /** the branch's work item (FR-037) */
  work?: string;
  /** the latest run on the branch */
  runId: string;
  repoId: string;
  repoPath: string;
  branch: string;
  target: string;
  dir: string;
  note: string;
  /** `owner/name` on GitHub */
  slug: string;
  /** the remote the branch was pushed to */
  remote: string;
  number: number;
  url: string;
  autoFix: boolean;
  autoMerge: boolean;
  /** the last read; absent until the first poll */
  state?: PrState;
  /** the commit canopy pushed last */
  pushed: string;
  /** fix attempts per check (`check:<name>`) or comment (`comment:<id>`) */
  attempts: Record<string, number>;
  /** the fix run going now and what it works on */
  fixing?: { run: string; key: string };
  /** the rebase onto the target going now, from the head canopy pushed;
   *  present only while the hub rebases */
  rebasing?: { from: string };
  /** the highest comment id canopy has looked at */
  seenComment: number;
  /** comments from people without write access: shown, never acted on */
  untrusted?: PrComment[];
  /** why auto-fix stopped for this PR */
  gaveUp?: string;
  /** the governor holds the next fix, or the last one stopped at the plan's
   *  usage limit: the words, while it waits for capacity (FR-036) */
  waiting?: string;
  /** the key whose fix run last ended `limited`; a second in a row stops
   *  auto-fix with the text */
  limited?: string;
  /** the head GitHub took into its merge queue or its own auto-merge: not
   *  merged yet, and not asked again */
  queued?: string;
  /** a head whose files the repo's review rules hold for Eric's approval,
   *  which auto-merge leaves for him; `why` names the files. `by:
   *  "scenarios"` when the holdout scenarios held it instead (FR-032), and
   *  `why` names the scenario, never its text */
  approve?: { head: string; why: string; by?: "scenarios" };
  /** the holdout scenarios' latest pass before a merge (FR-032), on the
   *  head it names, kept so a read every 30 s never runs them twice on one
   *  head */
  scenarios?: ScenarioRun;
  /** the head the holdout scenarios run on now and since when (unix ms),
   *  which auto-merge waits for; present only while a pass goes */
  checking?: { head: string; since: number };
  /** the last poll's or merge's error */
  error?: string;
  /** when the sweep closed the PR, unix ms: the watch is read once a day,
   *  keeps its branch and the landing record's `pr`, drops this on a
   *  reopen and goes after 30 days */
  swept?: number;
  /** closed on GitHub, and who closed it could not be read to tell
   *  whether the sweep did, since when (unix ms): the landing record keeps
   *  `pr`, and it is read again once a day until it can be told, or 30
   *  days have gone */
  closeUnread?: number;
  /** unix ms */
  openedAt: number;
  updatedAt: number;
  polledAt?: number;
}

/** A queue entry's state. `conflict`, `red` and `moved` are sent back: the
 *  entry has left the queue and waits for "fix it". `waiting` holds its
 *  place until what it names clears. */
/** judge is held until Eric explicitly chooses land anyway. */
export type LandState = "queued" | "rebasing" | "setup" | "gate" | "scenarios" | "landing" | "landed" | "waiting" | "judge" | "conflict" | "red" | "moved";

export interface LandEntry {
  /** the branch's id (`RunBranch.origin`) */
  id: string;
  repoId: string;
  /** the main checkout */
  repoPath: string;
  branch: string;
  /** the branch it lands on */
  target: string;
  /** the run's worktree */
  dir: string;
  /** the run's note, to name the entry in a list */
  note: string;
  state: LandState;
  /** the gate running, or the one that went red */
  gate?: string;
  /** why it waits or came back, in words; a red gate's output tail */
  reason?: string;
  /** the files a conflict or a busy main checkout named */
  files?: string[];
  /** how many times main moved under it in this turn */
  tries: number;
  /** unix ms; the queue's order */
  queuedAt: number;
  updatedAt: number;
  landedAt?: number;
  /** the commit main fast-forwarded to */
  head?: string;
  /** landed with no gates to run, which the entry says */
  noGates?: true;
  /** the "fix it" run working on it now */
  fixing?: string;
  /** the "fix it" run stopped at the plan's usage limit: the words while the
   *  fix waits to start again after the reset (FR-036) */
  waiting?: string;
  /** fix runs on this entry that ended `limited` in a row; the second stops
   *  the retries */
  limitedFixes?: number;
  /** joined the queue on its own: its sort said `auto` (FR-013) */
  auto?: true;
  /** the sensitive files' patch id Eric approved when he landed it */
  approved?: string;
  /** Eric's land anyway: leave judge scenarios out of this pass. */
  skipJudge?: true;
  /** Latest sanitized scenario pass, retained in the bounded landed history after its run record is removed. */
  scenarios?: ScenarioRun;
  /** set at enqueue when the branch's files meet a working run's set (FR-040):
   *  that run's name and the shared paths. A word, never a hold */
  overlap?: { with: string; paths: string[] };
}

/** What one file in a branch run's diff is, for the review rules (FR-013):
 *  prose, comments alone, whitespace alone, or anything else. */
export type ReviewClass = "docs" | "comments" | "format" | "logic";

/** What a sort says a branch run needs: nothing (it joins the queue on its
 *  own), Eric's "land", or his approval of its sensitive files. */
export type ReviewVerdict = "auto" | "land" | "approve";

export interface ReviewFile {
  path: string;
  /** the path it had before a rename or copy */
  from?: string;
  cls: ReviewClass;
  /** why it is logic when that is not just its content: "deleted",
   *  "a directive: @ts-ignore", "over 512 KB" */
  why?: string;
  /** why it is sensitive; absent when it is not */
  sensitive?: string;
}

/** A branch run's diff sorted against its target's rules at one moment. */
export interface RunReview {
  verdict: ReviewVerdict;
  files: ReviewFile[];
  /** why the verdict is what it is beyond the files: "no gates to run",
   *  "no review rules", a broken rules file's error */
  why?: string;
  /** the patch id of the sensitive files' diff, which an approval names */
  sensitiveId?: string;
  /** the commit the diff starts at (the merge base) and the branch's head */
  base: string;
  head: string;
  /** unix ms */
  at: number;
}

/** A line about the queue that asks nothing: a run that landed on its own,
 *  one held back from doing so, or two pieces of work editing one file.
 *  Kept outside the inbox's count. */
export interface LandNotice {
  id: string;
  /** the branch's id */
  entry: string;
  repoId: string;
  branch: string;
  note: string;
  kind: "landed" | "held" | "collision";
  /** why it was held; a collision's line */
  why?: string;
  /** the commit main fast-forwarded to */
  head?: string;
  /** unix ms */
  at: number;
}

/** One scenario's outcome. */
export interface ScenarioResult {
  name: string;
  kind: "command" | "judge";
  ok: boolean;
  /** a judge scenario's P(yes) */
  p?: number;
  /** the output's last TAIL_CHARS */
  tail?: string;
  /** The judge's reason for an unsatisfied scenario. */
  why?: string;
  /** A missing judge counts zero and holds the entry. */
  unjudged?: string;
}
/** what the set said about one head of a branch, written on its record */
export interface ScenarioRun {
  /** the branch head they ran against */
  head: string;
  at: number;
  total: number;
  passed: number;
  /** the mean satisfaction, 0 to 1 */
  score: number;
  results: ScenarioResult[];
  /** Judge scenarios explicitly skipped by land anyway. */
  skipped?: string[];
}

/** A repo's holdout set as anyone with read may see it (`GET
 *  /api/scenarios/names`, the `scenarios` event): names and kinds, and a
 *  file that does not parse by its file name alone. Never a file's text. */
export interface ScenarioNames {
  names: { name: string; kind: "command" | "judge" }[];
  errors: { file: string }[];
}

/** A best-of-N member's read-only gate pass, before anyone lands it. */
export interface LandingDry {
  head: string;
  gates: { ok: boolean; red?: string; tail?: string };
  scenarios?: ScenarioRun;
  minimum: number;
}

/** A branch run as the landing records keep it, across restarts. */
export interface LandingRun {
  /** the branch's id (`RunBranch.origin`) */
  id: string;
  /** the branch's work item (FR-037); a record from before the ledger has none */
  work?: string;
  /** the best-of-N group this branch belongs to (FR-033) */
  group?: string;
  /** the latest run on the branch: the origin or its last "fix it" */
  runId: string;
  repoId: string;
  repoPath: string;
  branch: string;
  target: string;
  base: string;
  dir: string;
  note: string;
  verb: string;
  harness: Harness;
  /** the latest run's session, which "fix it" resumes */
  session?: string;
  state: RunBranchState;
  startedAt: number;
  endedAt?: number;
  /** its diff's latest sort, once it settled ready (FR-013) */
  review?: RunReview;
  /** the set's latest pass over this branch; a rebase runs it again */
  scenarios?: ScenarioRun;
  /** the last observed live run or branch overlap, retained until the branch leaves landing */
  overlap?: { with: string; paths: string[] };
  /** a best-of-N dry pass, which never rebases or lands the branch */
  dry?: LandingDry;
  /** a stopped run only: whether its work is whole as the hub last looked,
   *  so "land" applies. Never saved: the worktree can change after. */
  whole?: RunWhole;
  /** the PR it opened: it lands there, never through the queue (FR-011) */
  pr?: number;
  /** it opens a PR on its own once it settles ready */
  openPr?: true;
  /** how many of the branch's runs the stall watchdog stopped (FR-035):
   *  the first is resumed once, a second is left for Eric */
  stalls?: number;
  /** its run held canopy's tools, so a fix gets a fresh token (FR-038) */
  canopyTools?: true;
  /** the loadout its run started with, so a fix starts with the same one */
  equip?: RunEquip;
  /** the folders its run was given beside its worktree, so a fix keeps them (FR-067) */
  addDirs?: string[];
  /** the run that started it, a run's (with its depth) or a coordinator's
   *  (with none): a fix keeps them, so a run's child stays one and a
   *  coordinator's card follows the fix */
  parent?: string;
  depth?: number;
}

/** Whether a run a restart stopped may land as its worktree is now: clean,
 *  nothing untracked that is not ignored, and commits its target lacks. */
export type RunWhole = { ok: true } | { ok: false; why: string };

/** A run worktree on disk that no record names. */
export interface LandingOrphan {
  dir: string;
  /** the main checkout it belongs to; null when git no longer knows it */
  repoPath: string | null;
  branch: string | null;
  /** clean and with commits its target has not: "queue anyway" applies */
  queueable: boolean;
}

export interface LandingInfo {
  runs: LandingRun[];
  /** queued, working, waiting, sent back, and the last few landed */
  entries: LandEntry[];
  orphans: LandingOrphan[];
  /** landed on its own and held back, newest first; an older backend has none */
  notices?: LandNotice[];
  /** the live collisions on this backend (FR-040); an older backend has none */
  collisions?: Collision[];
  /** best-of-N group records on this backend (FR-033) */
  groups?: RunGroup[];
}

/** A lockfile as a warm tree saw it; a change means setup runs again. */
export interface LockfileStamp {
  name: string;
  size: number;
  mtime: number;
}

export interface WarmTreeInfo {
  dir: string;
  /** the slot: warm-1, warm-2 */
  name: string;
  /** the commit it was cut at */
  base: string;
  madeAt: number;
  /** bytes, from du at the refill */
  size: number;
  lockfile: LockfileStamp | null;
}

export interface WorktreeRepoInfo {
  repoId: string;
  repoPath: string;
  /** warm trees this machine keeps (the config's layer) */
  want: number;
  /** what the repo's gates file says, when it says */
  fileWarm?: number;
  /** the live run worktrees, from the landing records */
  runs: { dir: string; id: string; runId: string; branch: string; state: RunBranchState; task?: { name: string; status: TaskStatus; port?: number } }[];
  warm: WarmTreeInfo[];
  /** the slot being cut now */
  refilling: string | null;
  /** slots whose last refill failed */
  fails: { name: string; why: string; at: number; fails: number }[];
  orphans: string[];
}

export interface WorktreesInfo {
  root: string;
  /** bytes free on the root's volume */
  free: number;
  repos: WorktreeRepoInfo[];
}

/** A worktree kept by hand on a branch of its own (FR-051): made from a
 *  card or `canopy worktrees add`, kept until removed, with the repo's setup
 *  run and its build caches cloned in. `preparing` while that runs. */
/** `merging` while the tree's branch is being merged into its base in the
 *  background (FR-051): committed, squashed, rebased, checked, fast-
 *  forwarded, then removed */
export type BranchTreeState = "preparing" | "ready" | "failed" | "merging";

export interface BranchTree {
  /** the folder's name under the repo's trees folder, from the branch */
  slug: string;
  /** absolute, on this backend */
  dir: string;
  branch: string;
  /** the ref the branch was made from, which ahead and behind count against */
  base: string;
  /** the port its shells get as PORT; null when the range had none free */
  port: number | null;
  madeAt: number;
  /** whether the main checkout's ignored entries were cloned in */
  caches: boolean;
  state: BranchTreeState;
  /** the last lines of what failed, for a failed tree */
  why?: string;
  /** why the last merge or sync stopped short ("merge stopped: …" or
   *  "sync stopped: …": a conflict, a gate, the base's checkout holding
   *  changes); gone once one goes through */
  stopped?: string;
  /** whether the tree follows its base by itself: rebased onto it, with
   *  uncommitted work stashed and put back, whenever the base moves */
  sync: boolean;
  /** the base's commit the last sync, by hand or by itself, was tried at */
  syncedTo?: string;
  /** what is at work in the tree ("bun test") that its following waits on:
   *  the base moved, and the rebase is put off until the tree is quiet */
  waiting?: string;
  /** HEAD, short */
  head: string;
  /** commits the branch has that its base lacks, and the reverse */
  ahead: number;
  behind: number;
  /** changed entries in its tree, untracked files included */
  files: number;
  /** the last commit's time, unix ms; absent on an unborn branch */
  at?: number;
  /** live canopy shells sitting in it */
  shells: number;
}

export interface BranchTreeRepo {
  repoId: string;
  repoPath: string;
  trees: BranchTree[];
}

/** `GET /api/trees` and the `trees` event: every kept worktree on the backend. */
export interface BranchTreesInfo {
  root: string;
  /** the port range trees draw from, as configured */
  ports: string;
  repos: BranchTreeRepo[];
}

/** The parts of a status a run is expected to move: the working tree and
 *  the branch's position. Equal fingerprints before and after a commit or
 *  push mean the run did nothing the card can show. */
export function statusFingerprint(st: RepoStatus | null): string {
  if (!st) return "";
  const files = st.files
    .map((f) => `${f.path}:${f.index}${f.worktree}${f.untracked ? "?" : ""}`)
    .sort();
  return JSON.stringify({
    files,
    ahead: st.ahead,
    behind: st.behind,
    head: st.lastCommit?.hash ?? "",
  });
}

/** A run with a live agent process: working, waiting on a prompt, or a chat
 *  between turns. A repo's checkout takes several at once (FR-073), and each
 *  branch run has a worktree of its own. */
export const isRunActive = (r: Pick<Run, "status">): boolean =>
  r.status === "working" || r.status === "waiting" || r.status === "idle";

/** A page or CLI asking to be let in, as an admin sees it to approve: the
 *  code is the one the asker shows, so the two can be matched by eye. */
export interface PendingPair {
  id: string;
  label: string;
  /** the address it asked from */
  addr: string;
  code: string;
  at: number;
  /** what it asks to sign in as, and so what one approval grants */
  kind: PairKind;
}

export type ServerEvent =
  | { type: "repo"; repo: Repo }
  | { type: "scan"; result: ScanResult }
  | { type: "workspaces"; workspaces: Workspace[] }
  | { type: "agents"; agents: AgentRoutes }
  | { type: "run"; run: Run }
  | { type: "run-gone"; id: string }
  | { type: "flow"; flow: Flow }
  | { type: "flow-gone"; id: string }
  | { type: "fleet"; fleet: Fleet }
  | { type: "fleet-gone"; id: string }
  /** a sprout, whole, whenever it changes; home backend only */
  | { type: "incubator"; sprout: Sprout }
  | { type: "incubator-gone"; id: string }
  /** the retro advice on offer, whole, whenever it changes; home backend only */
  | { type: "advice"; advice: AdviceOffer[] }
  /** the landing queue and branch runs, whole, whenever they change */
  | { type: "landing"; landing: LandingInfo }
  /** every repo's run and warm worktrees, whole, whenever one changes */
  | { type: "worktrees"; worktrees: WorktreesInfo }
  /** the worktrees kept by hand (FR-051), whole, after any of them changes */
  | { type: "trees"; trees: BranchTreesInfo }
  /** the PRs branch runs opened, whole, whenever one changes (FR-011) */
  | { type: "prs"; prs: PrWatch[] }
  /** a repo's holdout set after canopy added or removed a file (FR-032):
   *  names and kinds only, since every stream hears every event */
  | ({ type: "scenarios"; repoId: string } & ScenarioNames)
  /** every work item, whole, whenever one changes (FR-037) */
  | { type: "work"; items: WorkItem[] }
  /** every note the backend keeps, whole, whenever one changes or a reminder is delivered (FR-020) */
  | { type: "notes"; notes: QuickNote[] }
  /** the ids of clips kept or changed and of clips dropped, whenever the
   *  clipboard changes (FR-054). Ids only: every stream hears an event, and
   *  reading a clip's text takes the operate right (GET /api/clips?ids=) */
  | { type: "clips"; put: string[]; gone: string[] }
  /** a person's quick replies were changed at `at` (FR-096). It names the
   *  person and holds no reply, and only that person's own streams hear it:
   *  a page whose list is older reads the backend's copy (GET /api/quick-replies) */
  | { type: "quick-replies"; person: string; at: number }
  /** every trigger event kept, whole, whenever one changes */
  | { type: "triggers"; events: TriggerEvent[]; digest?: TriggerDigest }
  /** the pair requests still waiting, whole, whenever one comes, is answered or is claimed */
  | { type: "auth"; pending: PendingPair[] }
  /** where the incubator's stages run, whenever that changes; home backend only */
  | { type: "stages"; stages: IncubatorStages }
  | { type: "job"; job: Job }
  | { type: "job-gone"; id: string }
  /** a repo's builds changed outside a job: launched, exited, removed, or a
   *  job just installed or built one; the panel re-reads the list */
  | { type: "builds"; repoId: string; what: BuildChange; build: string }
  | { type: "launchers"; launchers: Record<string, LaunchSettings> }
  /** the remembered rules, whole, whenever one is added or forgotten */
  | { type: "remembered"; rules: RememberedRule[] }
  /** sent to the browsers on one address only: what their machine can open
   *  changed, a helper came or went */
  | { type: "helpers"; helpers: HelperInfo[] }
  /** the shells the server holds, whenever one starts, ends, or a socket
   *  joins or leaves; the whole list each time, no tmux reconcile behind it */
  | { type: "terms"; terms: TermInfo[] }
  /** the browsers on the event stream, whenever one comes or goes */
  | { type: "devices"; devices: Device[] }
  /** everyone on this backend with what they have on and where, and the
   *  teams, whole, whenever the roster or anyone's place changes (FR-074) */
  | ({ type: "people" } & PeopleInfo)
  /** the shells left behind by a backend that went down, whenever the list
   *  changes: one is kept, restored or forgotten */
  | { type: "kept"; kept: KeptShell[] }
  | { type: "peers"; seen: PeerSeen[] }
  /** a repo's tasks, whenever one starts, stops, dies, is edited or a viewer comes or goes */
  | { type: "tasks"; repoId: string; tasks: TaskInfo[]; trees?: TaskInfo[] }
  /** a tailchan message the UI's handle heard, or one the UI just sent */
  | { type: "chan"; message: ChanMessage }
  /** agent cards the broker changed, whole, and the ids of any it dropped
   *  (swept after a week); the home backend's alone, like `chan` */
  | { type: "registry"; cards: AgentCard[]; gone?: string[] }
  /** asks the broker changed, whole, the ids that left canopy's list (closed
   *  long enough ago), and the human's presence when it moved; the home
   *  backend's alone, like `registry` */
  | { type: "asks"; asks: Ask[]; gone?: string[]; presence?: Presence }
  /** the ranger, whole, whenever anything about it changes (canopy-server's `ranger.rs`) */
  | { type: "ranger"; ranger: RangerInfo }
  /** the sweep's plan, settings or log changed. Only that: every stream
   *  hears every event, read-only ones too, and the sweep's routes need
   *  admin, so a page with the right reads `GET /api/sweep` for the rest */
  | { type: "sweep" }
  /** every health check, whole, when any of them changed (canopy-server's `health.rs`) */
  | { type: "health"; checks: HealthCheck[] }
  /** each backend's usage windows, the reported hit and held starts */
  | { type: "capacity"; capacity: CapacityInfo }
  | { type: "kit"; kit: KitInfo }
  /** every standing manager on the backend, whole, after any of them changes (FR-089) */
  | { type: "managers"; managers: StandingManager[] }
  | { type: "secrets"; info: SecretsInfo }
  /** keep awake, whole, whenever its mode or hold changes (core/awake) */
  | { type: "awake"; awake: AwakeInfo }
  /** what this backend read in its own agents' transcripts since it last
   *  said (core/agentstatus): pulses that changed, whole, and the card ids
   *  it no longer reads. Every backend's, merged on the page by card id. */
  | { type: "pulse"; pulses: AgentPulse[]; gone?: string[] };

export type BuildChange = "installed" | "built" | "launched" | "exited" | "removed";

/* ---------- the archive: what claude-history holds for each repo ---------- */

/** One repo's slice of the claude-history index. Totals are all-time; the day
 *  arrays cover the overview's `days` (oldest first) and feed the rings. */
export interface RepoHistory {
  /** claude-history project id, the key its CLI takes */
  project: string;
  sessions: number;
  /** API-equivalent list price of every token, not a bill */
  costUsd: number;
  tokens: number;
  /** commits made while a session was running */
  commits: number;
  first: string | null;
  last: string | null;
  /** spend per local day */
  days: number[];
  /** sessions started per local day */
  daySessions: number[];
}

/** The archive as the grove sees it, or the one-line reason it cannot. */
export type HistoryOverview =
  | {
      available: true;
      /** local dates (YYYY-MM-DD) the day arrays cover, oldest first */
      days: string[];
      /** the heaviest single day across every repo, so all rings share a scale */
      maxDay: number;
      /** by repo id; repos with no project in the archive are absent */
      repos: Record<string, RepoHistory>;
      fetchedAt: number;
    }
  | {
      available: false;
      /** why the claude-history CLI or its index cannot be reached */
      reason: string;
      fetchedAt: number;
    };

/** The repo's slice, when the archive is reachable and knows the repo. */
export const historyFor = (
  o: HistoryOverview | null,
  repoId: string,
): RepoHistory | undefined => (o?.available ? o.repos[repoId] : undefined);

export const HISTORY_WINDOWS = ["30d", "90d", "all"] as const;
export type HistoryWindow = (typeof HISTORY_WINDOWS)[number];

/* The rows below are claude-history's own `--json` shapes, passed through
   untouched (hence the snake_case): its README treats them as an API. */

/** one row of `claude-history sessions --json` */
export interface HistorySession {
  id: string;
  /** "mac", a remote name, or "cloud" */
  host: string;
  started_at: string | null;
  ended_at: string | null;
  title: string | null;
  first_prompt: string | null;
  turns: number;
  tool_calls: number;
  /** tokens and cost include the session's subagent runs */
  tokens: number;
  cost: number;
  subs: number;
  commits: number;
  /** 0 once Claude Code has deleted the transcript; the mirror keeps it */
  source_present: number;
}

export interface HistoryTurn {
  idx: number;
  started_at: string | null;
  ended_at: string | null;
  /** "prompt" or "command" (a slash command) */
  prompt_kind: string;
  prompt: string;
  reply: string;
  assistant_messages: number;
  tool_calls: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  thinking_tokens: number;
  cost_usd: number | null;
  /** JSON array of model ids */
  models: string;
}

export interface HistoryTool {
  turn_idx: number | null;
  name: string;
  /** JSON of the tool input, truncated by claude-history */
  input: string;
  result: string | null;
  is_error: number;
  duration_ms: number | null;
}

export interface HistorySubagent {
  agent_type: string | null;
  agent_description: string | null;
  turns: number;
  tool_calls: number;
  cost_usd: number | null;
}

export interface HistoryCommit {
  hash: string;
  ts: string;
  subject: string;
}

/** `claude-history show --json` */
export interface HistorySessionDetail {
  session: {
    id: string;
    project_id: string;
    host: string;
    cwd: string | null;
    started_at: string | null;
    ended_at: string | null;
    title: string | null;
    first_prompt: string | null;
    /** JSON object of model id → API messages */
    models: string;
    turns: number;
    messages: number;
    tool_calls: number;
    input_tokens: number;
    output_tokens: number;
    cache_read_tokens: number;
    cache_write_tokens: number;
    thinking_tokens: number;
    cost_usd: number | null;
    git_branch: string | null;
    version: string | null;
    source_present: number;
    /** the vault note `claude-history export` writes for this session */
    note_path?: string;
  };
  turns: HistoryTurn[];
  tools: HistoryTool[];
  subagents: HistorySubagent[];
  commits: HistoryCommit[];
}

/** one hit of `claude-history search --json` */
export interface HistoryHit {
  session_id: string;
  turn_idx: number;
  /** "user" or "assistant" */
  role: string;
  /** matches wrapped in [square brackets] */
  snippet: string;
  project_id: string;
  started_at: string | null;
  title: string | null;
}

/** one line `git grep` matched in a repo */
export interface GrepHit {
  /** path relative to the repo root */
  file: string;
  /** 1-based line */
  line: number;
  /** 1-based column of the first match on the line, in the clipped text */
  col: number;
  /** the line, clipped around the match when it is long */
  text: string;
}

/** what one repo answered a search with */
export interface GrepResult {
  hits: GrepHit[];
  /** the repo had more than the cap and the list stops short */
  truncated: boolean;
}

/** every file in a repo's working tree that git does not ignore, for the
 *  files section, as paths from the repo's root */
export interface RepoFiles {
  files: string[];
  /** the repo held more than the cap and the list stops short */
  truncated: boolean;
}

/** one entry of a folder straight off the disk, ignored ones included, for
 *  the files section's "show ignored" view; `.git` stays out */
export interface DirEntry {
  name: string;
  dir: boolean;
}

/** One word a prompt box offers after `/` (Claude Code's slash commands
 *  and skills, the ones the CLI takes headless too) or `$` (Codex's
 *  skills): what the agent would list itself, read off the same folders. */
export interface Mention {
  /** what gets typed after the sigil: "commit", "superpowers:brainstorming" */
  name: string;
  kind: "command" | "skill" | "builtin";
  harness: Harness;
  /** where it came from: "user", "project", "plugin:<name>" or "builtin",
   *  a command's subfolder after a colon ("user:frontend") */
  from: string;
  description: string;
  /** what its SKILL.md calls it, when that differs from the folder's name */
  alias?: string;
  /** a plugin's skill or command: the plugin's `name@marketplace` key, what
   *  `enabledPlugins` turns it on and off by */
  plugin?: string;
}

/** one repo's row in a search across many */
export interface GrepRepoResult extends GrepResult {
  /** the repo id */
  repo: string;
  /** why this repo could not be searched; the hits are empty then */
  error?: string;
}

export const dirtyCount = (r: Repo): number => r.status?.files.length ?? 0;
export const isDirty = (r: Repo): boolean =>
  dirtyCount(r) > 0 || (r.status?.ahead ?? 0) > 0;

/* ---------- workflows: markdown files that drive Claude step by step ---------- */

export const WORKFLOW_WHENS = ["dirty", "unpushed", "dirty-or-unpushed", "any"] as const;
export type WorkflowWhen = (typeof WORKFLOW_WHENS)[number];

export const GATE_KINDS = ["continue", "ask", "verdict", "judge"] as const;
export type GateKind = (typeof GATE_KINDS)[number];

export const STEP_WHENS = ["always", "verdict done", "verdict partial", "verdict blocked", "judge meets", "judge partly", "judge misses", "check pass", "check fail", "changed", "unchanged", "skipped"] as const;
export type StepWhen = (typeof STEP_WHENS)[number];
export const STEP_MODES = ["auto", "manual"] as const;
export type StepMode = (typeof STEP_MODES)[number];

/** where a workflow file came from; later sources win by name */
export type WorkflowSource = "bundled" | "user" | "repo";

export interface WorkflowStep {
  name: string;
  /** permission rules for this step's run, named sets already expanded */
  tools: string[];
  turns: number;
  /** a shell command run in the repo after the step; exit 0 passes */
  check: string | null;
  gate: GateKind;
  /** the step's prompt; empty for a check-only step */
  body: string;
  /** the agent profile the step's run starts with, from its own `agent:`
   *  line or the workflow's; absent follows the repo's flow route */
  agent?: string;
  /** how many times a check or gate that says no sends the flow back before
   *  it fails or parks as it would without retries; 0 is never */
  retries: number;
  /** the step a retry goes back to: this step's own name or an earlier one's */
  back: string;
  /** how long the step's check may run, in minutes, when it is not canopy's
   *  own 10 (`check-minutes:`): a check that runs every gate of a real
   *  project needs longer */
  checkMinutes?: number;
  /** repo-relative files a judge gate reads beside the summary */
  evidence: string[];
  /** the steps this one waits for, by heading; defaults to the step above */
  after: string[];
  /** conditions on the steps it waits for; absent defaults to `always` */
  when: StepWhen[];
  /** manual parks the flow before this step until a continue */
  mode: StepMode;
  /** set when the repo's `.canopy/workflows.json` decided the mode */
  modeFrom?: "repo";
}

/** What a workflow may spend before it parks: agent step runs and hours of
 *  working time. */
export interface FlowBudget {
  runs: number;
  hours: number;
}

export interface Workflow {
  /** `[a-z0-9-]+`, unique across the three sources */
  name: string;
  label: string;
  verb: string;
  blurb: string;
  when: WorkflowWhen;
  expectsChange: boolean;
  notePlaceholder: string;
  noteRequired: boolean;
  /** false keeps the workflow out of the menus and the fleet picker: the
   *  incubator's own stages; absent means listed */
  listed?: false;
  /** Set by canopy, never read from a file: no one answers this workflow's
   *  runs, so every prompt is denied at once with this message (the
   *  incubator's retro). */
  unattended?: string;
  /** Trigger workflows use the job route below their named workflow route. */
  agentRole?: "job";
  steps: WorkflowStep[];
  /** null when the workflow sets none */
  budget: FlowBudget | null;
  source: WorkflowSource;
  /** absolute path of the file */
  file: string;
}

/** A step as the graph picture and `canopy workflow show` read it. */
export type GraphStep = Pick<WorkflowStep, "name" | "after" | "when" | "mode" | "modeFrom" | "gate" | "check" | "retries" | "back">;

/** What `GET /api/repos/workflows` adds to each workflow it lists (FR-034):
 *  the steps with the repo's `.canopy/workflows.json` laid over their modes,
 *  as HEAD holds the file, and what the file says about this workflow. */
export interface WorkflowGraph {
  steps: GraphStep[];
  /** the repo's word on this workflow's steps, by step name: the
   *  workflow's own entry over `*`, only for steps it has */
  modes: Record<string, StepMode>;
  /** entries under this workflow's name that name no step of it */
  warnings: string[];
  /** the file is at HEAD and cannot be read; a start is refused until it is
   *  fixed, and `steps` carry the workflow file's own modes */
  error?: string;
}

/** what the menu lists: a workflow, or a file that failed to parse */
export type WorkflowEntry =
  | { ok: true; workflow: Workflow; graph?: WorkflowGraph }
  | { ok: false; name: string; source: WorkflowSource; file: string; error: string };

/* ---------- the verdict gate: Jev reads a step's summary ---------- */

export type VerdictOutcome = "done" | "partial" | "blocked";

/** the answers as the evaluator returns them, one per question */
export interface VerdictAnswers {
  outcome: { choice: VerdictOutcome; probabilities?: Record<string, number> };
  needsYou: { probability: number };
  offScope: { probability: number };
}

export interface Verdict {
  answers: VerdictAnswers;
  /** whether the flow may go on without the user */
  go: boolean;
  /** why it may not, one line; null when go */
  reason: string | null;
}

export type JudgeFit = "meets" | "partly" | "misses";

export type ScenarioSatisfied = "yes" | "partly" | "no";

/** The judge's answers about one holdout scenario. */
export interface ScenarioAnswers {
  satisfied: { choice: ScenarioSatisfied; probabilities?: Record<string, number> };
  evidence: { probability: number };
}

export interface ScenarioJudgment {
  answers: ScenarioAnswers;
  /** P(yes), carried to the branch's satisfaction score. */
  p: number;
  ok: boolean;
  reason: string | null;
}

export interface JudgeAnswers {
  fit: { choice: JudgeFit; probabilities?: Record<string, number> };
  evidence: { probability: number };
  rules: { probability: number };
}

/** A judge gate's decision: go on, park, or turn the work down. */
export interface Judgment {
  answers: JudgeAnswers;
  go: boolean;
  /** the judge is sure the work misses; a retry would not help */
  rejected: boolean;
  /** why it may not go, one line; null when go */
  reason: string | null;
}

/** One file a judge step reads; text null when missing or outside the repo. */
export interface EvidenceFile {
  path: string;
  text: string | null;
}

/* ---------- the incubator: new projects from an idea, a link or a repo ---------- */

/** One question a stage's run asked, as the user answered it */
export interface RunAnswerItem {
  /** the question as the agent asked it */
  question: string;
  /** the options' labels, as the agent wrote them */
  offered: string[];
  /** the offered labels the user picked */
  picked: string[];
  /** what the user wrote in their own words; canopy's store and the judge alone see it */
  text: string;
  answered: boolean;
}

/** One answer given inside a stage's run, as canopy keeps it in its own
 *  store, outside the seed and outside what any stage reads (amendment 6,
 *  rulings 20 and 21) */
export interface RunAnswerRecord {
  /** the stage and step that asked */
  where: string;
  at: number;
  items: RunAnswerItem[];
}

/** A rebuild at its swap: what the seed is being rebuilt as, and the HEAD
 *  the rebuilt seed has */
export interface PendingRework {
  work: SproutWork;
  head: string;
}

export interface HandOffCommit {
  sha: string;
  /** one line, clipped: the agent wrote it */
  subject: string;
}

export interface HandOffFile {
  /** with any control character escaped */
  path: string;
  /** null for a binary file */
  added: number | null;
  removed: number | null;
}

/** What an extend's hand-off would push, shown to the user before it does. */
export interface HandOffReview {
  /** the commit that would become the branch's tip */
  head: string;
  base: string;
  /** the target's https remote, as canopy resolved it for this review */
  remote: string;
  /** `new/<slug>` */
  branch: string;
  commits: HandOffCommit[];
  /** commits past the ones listed */
  moreCommits: number;
  files: HandOffFile[];
  moreFiles: number;
  /** changes to look at first: CI, deploy config, package scripts, each as `path: why` */
  flagged: string[];
  at: number;
  /** the user's yes, for this head and remote alone */
  approved?: true;
}

/** where a sprout may deploy; anything else is refused in code */
export const HOSTS = ["vercel", "vercel+firebase", "vercel+convex", "mini"] as const;
export type HostId = (typeof HOSTS)[number];
export type PickKind = "new" | "renovate" | "extend";

/** what scout chose, read from `.canopy/pick.json` by `parsePick` */
export interface SproutPick {
  kind: PickKind;
  /** renovate: the upstream's https url (no secret); extend: the repo it extends */
  target?: string;
  host: HostId;
  /** renovate: the upstream's SPDX license id */
  license?: string;
  /** one line */
  why: string;
}

export const SPROUT_STATUSES = [
  "queued",
  "clarifying",
  "researching",
  "building",
  "testing",
  "accepting",
  "deploying",
  /** an extend's branch waits for the user's yes before canopy pushes it */
  "approving",
  "live",
  "parked",
  "rejected",
  "handed-off",
  "stopped",
] as const;
export type SproutStatus = (typeof SPROUT_STATUSES)[number];

export type InputKind = "text" | "audio" | "image" | "url" | "file" | "transcript" | "answers";
export type InputVia = "sheet" | "cli" | "answer" | "coordinator";

/** One thing the user gave a sprout. The raw file stays under the sprout's
 *  inputs/ folder on the backend; only this entry and its summary go further. */
export interface InputEntry {
  /** 1-based, in the order the inputs arrived; never reused */
  n: number;
  kind: InputKind;
  /** the file under inputs/, "003-voice.webm" */
  name: string;
  /** what the user called it: a file's own name, the link, "text" */
  label: string;
  /** MIME type, parameters dropped */
  type: string;
  at: number;
  via: InputVia;
  bytes: number;
  /** one line; "" until clarify writes one (text, transcripts and answers carry their own) */
  summary: string;
  /** transcribed, or summarized by clarify */
  processed: boolean;
  /** a transcript's audio input */
  from?: number;
  /** why it was not processed: "not transcribed: …" */
  note?: string;
}

export interface SproutFlow {
  workflow: string;
  flowId: string;
  /** how the flow ended, once it has */
  outcome?: string;
  /** what the retro reads of it, copied when it ended: Flows keeps only
   *  its last finished flows, so a sprout's early ones are gone by then */
  digest?: FlowDigest;
}

/** One step of a flow as the retro reads it: text clipped, no run's output. */
export interface StepDigest {
  name: string;
  status: StepStatus;
  /** retries it used */
  tries: number;
  reason?: string;
  check?: { exit: number; output: string };
  judgment?: { fit: JudgeFit; evidence: number; rules: number; go: boolean; rejected: boolean; reason: string | null };
  verdict?: { outcome: VerdictOutcome; go: boolean; reason: string | null };
  /** the agent's closing summary */
  summary?: string;
}

/** One flow as the retro reads it (`flowDigest` in core/retro.ts). */
export interface FlowDigest {
  status: FlowStatus;
  startedAt: number;
  endedAt?: number;
  error?: string;
  spent?: { runs: number; workMs: number };
  budget?: FlowBudget;
  steps: StepDigest[];
  rewinds: FlowRewind[];
}

/** a park, kept so the retro reads every one, not only the last */
export interface SproutPark {
  at: number;
  reason: string;
  /** what stands behind the reason, for the sheet: a run's raw error when
   *  the reason says it plainly, or the end of a failed check's output
   *  (`parkDetail` in runerror.ts: capped, a url's userinfo and canopy's
   *  tokens taken out) */
  detail?: string;
}

/** A line canopy owes a day's note in the vault (sproutnote.ts). */
export interface DailyNoteLine {
  path: string;
  line: string;
  /** what starts the note when canopy is the first to write that day */
  head: string;
}

/** A sprout's vault writes still owed after one failed, tried again on the
 *  incubator's tick, and the last daily line taken, so one equal to it is
 *  not written twice. */
export interface SproutVault {
  /** the note's last write failed: the tick writes it again whole */
  noteOwed?: true;
  /** daily lines not written yet, oldest first, at most `DAILY_OWED_MAX` */
  owed?: DailyNoteLine[];
  last?: { path: string; line: string };
}

/** what a retro looks back on: the end the sprout reached, or a park left a day */
export type RetroFor = "end" | "park";
export type RetroState = "due" | "running" | "done" | "failed";

/** The sprout's latest retro. Its flow is kept here, never in `flows`,
 *  which the chain reads as the stage in progress. */
export interface SproutRetro {
  for: RetroFor;
  state: RetroState;
  /** when it came due */
  at: number;
  /** when it ended, done or failed */
  endedAt?: number;
  flowId?: string;
  /** how many of the sprout's flows there were when it came due */
  flowsSeen: number;
  /** how many times it started; a third cut short fails it */
  tries: number;
  /** the lessons it left, once done */
  advice?: { key: string; lesson: string }[];
  /** why it failed */
  reason?: string;
}

/** One piece of a retro's advice, read from `.canopy/advice.json` by
 *  `parseAdvice` as untrusted: proposed, never applied. */
export interface Advice {
  /** a stable slug, so the same lesson counts across sprouts */
  key: string;
  /** one sentence */
  lesson: string;
  /** the workflow it would change, by name */
  file?: string;
  /** the proposed change, a unified diff or prose */
  edit?: string;
}

/** A key on the improvements list (`incubator/improvements.json`). */
export interface AdviceEntry extends Advice {
  /** the sprouts that gave it, one each: its count is how many */
  from: { id: string; title: string; at: number }[];
  /** the user's last answer, and the count it was given at: the key is
   *  offered again once three more sprouts give it */
  decided?: { accept: boolean; at: number; count: number };
}

export interface Improvements {
  entries: Record<string, AdviceEntry>;
}

/** A key the inbox offers (`GET /api/incubator/advice`, the `advice` event). */
export interface AdviceOffer extends Advice {
  count: number;
  /** the newest projects that gave it, at most five */
  titles: string[];
  lastAt: number;
}

/** What accepting a piece of advice did. */
export type AdviceAccepted =
  /** a chat on the repo that owns the file, opened idle: `draft` (the
   *  lesson and its edit) goes in its message box for the user to read and
   *  send, and nothing runs before they do */
  | { kind: "chat"; runId: string; repoId: string; run?: Run; draft: string }
  /** a workflow in the config dir: opened on the backend's desktop, or named for the user to open */
  | { kind: "file"; path: string; opened: boolean; edit?: string };

/** One project in the incubator. */
export interface Sprout {
  /** "sp_" + 12 hex */
  id: string;
  /** the seed's folder name, fixed at intake */
  slug: string;
  title: string;
  status: SproutStatus;
  /** the seed's repo id, `_incubator/<slug>` */
  repoId: string;
  seedPath: string;
  /** a repo url the intake clones into the seed */
  repo?: string;
  /** the seed is made and the inputs intake processes are processed */
  prepared: boolean;
  inputs: InputEntry[];
  /** clarify ran and canopy read what it wrote */
  clarified: boolean;
  /** an input arrived after clarify, so clarify runs again before the next stage */
  reclarify: boolean;
  /** the open clarify batch, when it waits on the user */
  questions?: RunQuestion[];
  questionsAt?: number;
  flows: SproutFlow[];
  spent: { runs: number; workMs: number };
  /** why it is parked, one line */
  parked?: string;
  /** when the current park began */
  parkedAt?: number;
  /** the last parks, oldest first, at most `PARKS_KEPT` */
  parks?: SproutPark[];
  /** the latest retro, due, running or ended */
  retro?: SproutRetro;
  /** scout's pick, once canopy has read and allowed it */
  pick?: SproutPick;
  /** the private GitHub repo canopy made for it, "owner/name" */
  privateRepo?: string;
  /** the Vercel project canopy deploys it as, chosen once */
  vercelProject?: string;
  /** A name the ship asked GitHub (`repo`, "owner/name") or Vercel
   *  (`project`) for, on record before the asking and dropped once the
   *  answer is (`privateRepo`, `vercelProject`). A name still here on a
   *  later try is one whose answer never reached the record: the server
   *  stopped, or the command timed out, between the two. That try takes up
   *  what was made under the name and makes nothing under the next one. */
  shipAsked?: { repo?: string; project?: string };
  /** the seed's HEAD once canopy committed the build's notes after accept:
   *  the commit the ship sends, which parks if the seed moved since */
  builtHead?: string;
  /** the production url once live */
  url?: string;
  /** what canopy rebuilt the seed from for a renovate or extend pick, once it has */
  work?: SproutWork;
  /** a rebuild about to swap the seed, saved before the swap so a restart
   *  can tell a seed already rebuilt (amendment 6, ruling 22) */
  rework?: PendingRework;
  /** an extend's branch on GitHub, once handed off */
  branch?: string;
  /** what the hand-off would push, waiting for the user's yes (amendment 6, ruling 19) */
  handOff?: HandOffReview;
  /** what canopy made on Firebase for a `vercel+firebase` pick, each part once it exists */
  firebase?: SproutFirebase;
  /** the vault note's revision, for the next replace */
  noteRev?: string;
  /** the vault writes a failed one left owed, and the last daily line */
  vault?: SproutVault;
  /** the note is at the slug with the sprout's id (`noteElsewhere`): another
   *  project's note held the slug's own path */
  noteMoved?: boolean;
  createdAt: number;
  updatedAt: number;
}

/** The source a renovate or extend seed was rebuilt from (amendment 6,
 *  ruling 2). Set once, so a resume or a restart never rebuilds it. */
export type SproutWork = RenovateWork | ExtendWork;

interface WorkBase {
  /** the url it was cloned from, with no userinfo */
  from: string;
  /** the commit the work starts from: the upstream's or the target's default branch */
  base: string;
  at: number;
}

export interface RenovateWork extends WorkBase {
  kind: "renovate";
}

export interface ExtendWork extends WorkBase {
  kind: "extend";
  /** the target's repo id in the scan */
  target: string;
  /** where the branch is pushed, `https://github.com/<owner>/<name>.git` */
  remote: string;
  /** `new/<slug>` */
  branch: string;
}

/** What canopy made on Firebase for a sprout (amendment 6, ruling 10).
 *  Each mark is set as its part comes to exist, so a resume makes nothing twice. */
export interface SproutFirebase {
  /** the id canopy chose, on record before the project is asked for */
  project: string;
  /** the project is made and the login can reach it */
  created?: boolean;
  /** the default Firestore database exists */
  database?: boolean;
  /** the web app's id, once made */
  app?: string;
  /** its SDK config was written to the Vercel project's env */
  env?: boolean;
}

/** what the sheet shows beyond the record: the seed's own words */
export interface SproutDetail {
  sprout: Sprout;
  brief: string | null;
  intent: string | null;
  inputsIndex: string;
  research: string | null;
  /** the seed's `.canopy/retro.md`, once a retro wrote one */
  retro: string | null;
}

/** Where the incubator's stages run (`GET /api/incubator/stages`, and the
 *  `stages` event whenever either changes). `isolated` is true while the
 *  stage runner answers and says its fence holds, so a stage runs in the
 *  stages container with no token of canopy's and no way to the tailnet; `waiting` is why queued sprouts wait for their next
 *  stage, or null when none does. `mode` is which env set it up:
 *  `runner` through CANOPY_STAGE_SOCKET (answering or not), `unisolated`
 *  under CANOPY_INCUBATOR_UNISOLATED=1 (stages run here, with canopy's
 *  tokens), `off` when neither is set and no stage starts. */
export type StagesMode = "runner" | "unisolated" | "off";

export interface IncubatorStages {
  isolated: boolean;
  mode: StagesMode;
  waiting: string | null;
  /** the runner answers but its fence is not confirmed: why, in its words
   *  (no probe target, a probe still out, or one that got through); stages
   *  wait as they do for a runner away. Absent from a backend older than
   *  the fence. */
  unfenced?: string | null;
  /** the runner answers behind its fence, but the stages' claude login is
   *  dead (lapsed, or never made) and a stage runs claude: why, with what
   *  to do. Stages wait and start on their own once a hello says the login
   *  is back. Null for a good login; absent from a backend older than the
   *  check. */
  login?: string | null;
  /** This canopy does not keep the incubator (another on the same config
   *  folder holds the flows lock, or it is still taking its projects back),
   *  so it takes no project and the fields above are its own view, not the
   *  keeper's: why, naming the keeper's pid when it knows it, in the words
   *  a write here is refused with. Null on the canopy that keeps it; absent
   *  from a backend older than the field. */
  notKeeping?: string | null;
}

/* ---------- flows: one workflow running on one repo ---------- */

export type FlowStatus = "working" | "waiting" | "gated" | "done" | "failed" | "stopped";
export type StepStatus = "pending" | "running" | "checking" | "gated" | "held" | "passed" | "failed" | "skipped";
export type FlowChoice = "continue" | "retry" | "stop";

export interface FlowStep {
  name: string;
  status: StepStatus;
  /** the agent profile the step names, when it names one */
  profile?: string;
  /** the step's Run, once it has one */
  runId?: string;
  check?: { command: string; exit: number; output: string };
  verdict?: Verdict;
  judgment?: Judgment;
  /** Claude's closing summary, the last text of the run */
  summary?: string;
  /** why a gate parked or a step failed, for the sheet */
  reason?: string;
  /** the runs mid-turn in the checkout that the step's check waits for, by
   *  name (FR-073): it runs once their turns end, or at the wait's limit */
  waits?: string[];
  /** the step's run's session and the harness that named it, kept so a
   *  restart can resume a Claude session instead of starting over */
  session?: string;
  harness?: Harness;
  /** whether the step's run moved the tree's fingerprint */
  changed?: boolean;
  /** the step's runs that ended `limited` in a row (FR-036): the step waits
   *  for the reset after the first and fails on the second */
  limited?: number;
}

/** A check or gate that said no and sent the flow back. */
export interface FlowRewind {
  /** the step that said no */
  from: string;
  /** the step the flow went back to */
  to: string;
  reason: string;
  at: number;
}

export interface Flow {
  id: string;
  repoId: string;
  workflow: string;
  verb: string;
  fleetId?: string;
  /** the person who started it, by id (FR-074); each step's run carries it */
  who?: string;
  note: string;
  status: FlowStatus;
  steps: FlowStep[];
  /** index of the step the sheet follows: the newest started, or the one parked or held */
  current: number;
  startedAt: number;
  endedAt?: number;
  /** why a failed flow failed */
  error?: string;
  /** set when the flow ends, for workflows that expect change */
  outcome?: "changed" | "unchanged";
  /** why the current step is running again, carried into its next prompt */
  retryReason?: string;
  /** retries used, by step name */
  tries?: Record<string, number>;
  /** every rewind, oldest first */
  rewinds?: FlowRewind[];
  /** the workflow's budget, copied at start for the sheet */
  budget?: FlowBudget;
  /** agent step runs started and working time so far */
  spent?: { runs: number; workMs: number };
  /** set while the flow is parked because its budget is spent, the stage
   *  runner was not answering, the governor held its step or the step's
   *  run ended `limited` (FR-036), or a seed's step's run ended in an error
   *  (`failed`); continuing runs the step again, and a capacity park goes
   *  on by itself once the governor says go */
  parkedFor?: "budget" | "stage" | "capacity" | "failed";
  /** set while the flow waits at a gate that said no to the work (a failed
   *  check, a verdict's or a judge's no) on a step that names an earlier
   *  one as its `back`: the step a retry goes back to. Absent, a retry
   *  runs the gated step alone. */
  backTo?: string;
  /** who started the flow, for the governor (FR-036): its first agent step
   *  starts at this, the steps after it at `laterPriority`; absent is
   *  interactive */
  priority?: Priority;
  /** with `parkedFor` "stage": it was the step's check, not its run, that
   *  found the stage runner away, so continuing runs the check alone */
  stageCheck?: boolean;
  /** steps granted past the budget by continuing a budget park */
  grace?: number;
  /** set between a restore and the rerun of the step the restart cut short */
  restarted?: boolean;
  /** the id the client minted for the start, so a start sent again finds this flow */
  request?: string;
  /** a flow on a branch of its own: every step runs in the branch's worktree,
   *  and the landing queue takes the branch once the flow is done. Its state
   *  stays working until the flow ends and the worktree is read. */
  branch?: RunBranch;
  /** the loadout a coordinator's card started it with (FR-065): every step's
   *  run gets the flow's own settings file and servers, and this as its equip */
  equip?: RunEquip;
}

/** A flow with a live step: running, waiting on a prompt, or parked at a gate. */
export const isFlowActive = (f: Pick<Flow, "status">): boolean =>
  f.status === "working" || f.status === "waiting" || f.status === "gated";

/* ---------- fleets: one workflow over many repos ---------- */

export interface FleetRepo {
  repoId: string;
  /** the flow, once started */
  flowId?: string;
  /** why this repo was passed over, when it was */
  skipped?: string;
}

export interface Fleet {
  id: string;
  workflow: string;
  verb: string;
  note: string;
  repos: FleetRepo[];
  status: "working" | "done" | "stopped";
  /** stop was asked and its flows are still winding down */
  stopping?: boolean;
  startedAt: number;
  endedAt?: number;
  /** the id the client minted for the start, so a start sent again finds this fleet */
  request?: string;
}

/* ---------- shells: the ptys the server keeps for browser terminals ---------- */

/** the websocket close code for a socket that asked to rejoin a shell the
 *  server no longer holds (it exited, or the server restarted) */
export const TERM_GONE = 4404;

/** The two places a shell can live inside a window. */
export type ShellPlace = "panel" | "strip";

/** What a move would carry from a shell, for the confirm sheet and the target's check. */
/** One uncommitted path in a move's plan, as the target will get it: the
 *  snapshot holds the working copy, so a deletion moves as a deletion and a
 *  rename names the path it had. */
export interface MoveFile {
  path: string;
  change: "added" | "modified" | "deleted" | "renamed";
  /** the path a rename had */
  from?: string;
}

export interface MovePlan {
  session: string;
  harness: Harness;
  /** the source repo's path, which the target rewrites `cwd` from */
  path: string;
  branch: string;
  head: string;
  /** the transcript's name as the target files it (codex: under sessions/) */
  name: string;
  transcriptBytes: number;
  prompt: string | null;
  /** ms, the transcript's last write */
  at: number;
  /** uncommitted paths, at most 200 */
  files: MoveFile[];
  changed: number;
  /** gitignored entries that stay behind */
  ignored: number;
}

/** The source after its agent stopped: what the target loads. */
export interface MoveOut {
  session: string;
  harness: Harness;
  path: string;
  branch: string;
  head: string;
  name: string;
  /** the snapshot commit, null for a clean tree */
  wip: string | null;
  /** the id the page named this move by (32 hex digits), which the source's
   *  later calls must name again; the target never sees it */
  move: string;
}

/** The target's answer before anything stops. */
export interface MoveCheck {
  ok: boolean;
  reason?: string;
  /** the target repo's path */
  path: string;
  /** a copy of the session is already here (an earlier move the other way) */
  existing: boolean;
}

/** One pty the server holds, as `GET /api/terms` lists it: a browser that
 *  comes back reattaches to the ones it knows and adopts the rest. */
export interface TermInfo {
  /** the browser-made id the socket named it by */
  id: string;
  repoId: string;
  /** the repo's locator, where the shell landed */
  path: string;
  /** where the browser that opened it kept it */
  place: ShellPlace;
  /** whether a socket is on it right now */
  attached: boolean;
  /** the names of the devices with a socket on it, one each */
  viewers: string[];
  startedAt: number;
  /** when this shell was restored from what a lost one left behind; absent
   *  for a shell that has been running all along */
  restoredAt?: number;
  /** the tailchan handle the shell runs under, for one started while the
   *  backend knew a broker */
  handle?: string;
  /** the task this session runs, for a task's session; never set on a shell */
  task?: string;
  /** the ranger's own session (canopy-server's `ranger.rs`): never a shell or a task,
   *  joined only with `attach=1` and passed over by every shell list */
  ranger?: true;
  /** the name a tab gave the shell by hand, kept with the shell so every
   *  device's tab says it and a hidden shell keeps it */
  label?: string;
  /** the person who opened it, by id (FR-074); whoever joins it later, the
   *  shell's token stays its opener's */
  who?: string;
}

/** the longest name a shell takes by hand */
export const LABEL_MAX = 40;

/** A hand-given shell name as kept: one line with no control characters,
 *  trimmed, at most `LABEL_MAX` characters; undefined when nothing is left,
 *  which puts the repo's name back. */
export function cleanLabel(raw: string): string | undefined {
  // eslint-disable-next-line no-control-regex
  const one = raw.replace(/[\s\x00-\x1f\x7f]+/g, " ").trim().slice(0, LABEL_MAX).trim();
  return one || undefined;
}

/* ---------- tasks: a repo's named processes (core/tasks, server/tasks) ---------- */

/** which layer last said something about a task */
export type TaskSource = "detected" | "repo" | "canopy";

/** `stopped` is a task stopped by hand with its exit on record; `exited` is a clean exit 0 */
export type TaskStatus = "idle" | "running" | "exited" | "stopped" | "failed" | "backoff" | "gave-up";

export interface TaskFlags {
  /** the task the preview pairs with; one per repo */
  dev?: boolean;
  /** restarted when it fails and after the backend comes back */
  keep?: boolean;
  /** started when the repo's panel opens */
  withPanel?: boolean;
  /** left out of the list (a detected task you do not want) */
  hidden?: boolean;
  /** a compose stack: a project of its own in a worktree. Read off a cmd that starts with docker compose when unset */
  compose?: boolean;
}

/** a whole task, as detection or a merge produces it */
export interface TaskDef extends TaskFlags {
  name: string;
  /** one shell line, run from the repo root or `cwd` */
  cmd: string;
  /** relative to the repo root, never outside it */
  cwd?: string;
  /** added to the command's environment; `${PORT}`, `${PORT_2}` and up and
   *  `${WORKTREE}` are filled at each start (`fillEnv`) */
  env?: Record<string, string>;
}

/** what one layer says about a task: a repo file or canopy's config may set
 *  only some fields of a task another layer defined */
export interface TaskPatch extends TaskFlags {
  name: string;
  cmd?: string;
  cwd?: string;
  env?: Record<string, string>;
}

/** the worktree a task runs in, in place of the repo's main checkout */
export interface TaskTree {
  /** the branch's id: a run worktree's folder name */
  id: string;
  dir: string;
  branch: string;
}

/** one task as the browser reads it: its merged definition and what it is doing */
export interface TaskInfo extends TaskDef {
  repoId: string;
  source: TaskSource;
  /** auto flags a repo file asked for that were not applied, since the repo is not the user's */
  suggested?: { keep?: true; withPanel?: true };
  /** the tmux session's id, 32 hex digits; the shell socket joins it */
  termId: string;
  status: TaskStatus;
  /** a session is there to join (running, or a dead pane not yet reaped) */
  live: boolean;
  startedAt?: number;
  exitedAt?: number;
  exitCode?: number | null;
  /** when a keep task is due to be started again */
  retryAt?: number;
  /** restarts by keep running since the last manual start */
  restarts: number;
  viewers: string[];
  /** a task still running whose definition or repo is gone */
  gone?: "definition" | "repo";
  /** the worktree it runs in; such a task is listed in `trees`, never `tasks` */
  tree?: TaskTree;
  /** the ports it holds, `${PORT}` first */
  ports?: number[];
  /** the port to preview: its first held one, else what was read back from what listens */
  port?: number;
}

export interface TasksResult {
  tasks: TaskInfo[];
  /** the tasks running in this repo's worktrees, apart from `tasks` since a
   *  branch's `dev` shares its name with the checkout's */
  trees?: TaskInfo[];
  /** what was wrong with `.canopy/tasks.json` or the merge */
  errors: string[];
}

export type TaskAction = "start" | "stop" | "restart";

/** what `tasks/state.json` keeps per task, by termId */
export interface TaskRecord {
  repoId: string;
  path: string;
  name: string;
  want: "running" | "stopped";
  startedAt?: number;
  exitedAt?: number;
  exitCode?: number | null;
  /** failures in a row under keep running, so a backoff survives a canopy restart */
  fails?: number;
  /** keep running gave up on it; only a start by hand clears this */
  gaveUp?: boolean;
  /** it runs in this worktree; `path` stays the repo's main checkout */
  tree?: TaskTree;
  /** the ports it holds, read back into the allotter at a restart */
  ports?: number[];
  /** a compose stack of canopy's in its folder, which `down` ends; the name is worked out from the folder, never kept */
  stack?: true;
}

export interface TaskLogLine {
  /** the line's number across the old and current log, from 1 */
  n: number;
  text: string;
  /** when the run this line belongs to started, ms; null before any marker */
  at: number | null;
  /** a start marker line */
  mark?: true;
}

export interface TaskLogPage {
  lines: TaskLogLine[];
  /** earlier lines match too */
  more: boolean;
}

/** One agent conversation started at a repo on the backend, which a shell on
 *  any device can pick back up: `claude --resume` or `codex resume`. */
export interface AgentSession {
  /** which harness it belongs to */
  harness: Harness;
  /** the harness's session id, a uuid */
  id: string;
  /** when its file was last written, ms */
  at: number;
  /** the file's size in bytes, a rough sense of how long it ran */
  size: number;
  /** the first thing typed into it, clipped */
  prompt: string | null;
  /** the summary Claude Code wrote for it, when it wrote one */
  summary: string | null;
  /** the branch it started on */
  branch: string | null;
}

/** the agent canopy can tell was running in a shell */
export type AgentKind = Harness;

/** What a shell left on disk for after the machine it ran on goes down.
 *  Written only while `keepShells` is on, one record per shell, with its
 *  history capped and old records dropped. A record whose session is still
 *  live is not offered: this is what is left of the ones that are not. */
export interface KeptShell {
  id: string;
  repoId: string;
  /** the repo's locator, where the shell was */
  path: string;
  place: ShellPlace;
  startedAt: number;
  /** when its history was last captured */
  savedAt: number;
  /** lines of history kept */
  lines: number;
  /** what was running in it when it was last looked at, when canopy could tell */
  agent: AgentKind | null;
  /** the name its tab gave it by hand, which a restore puts back */
  label?: string;
  /** the agent's conversation, off the registry card that named this shell,
   *  so a restore resumes that one rather than the folder's newest */
  session?: string;
  /** ended by the sweep rather than lost, which keeps it longer (`SWEPT_DAYS`) */
  swept?: true;
}

/** A port something listens on at the backend's loopback, as the preview
 *  section offers it: the process behind it and the repo its working folder
 *  lies in, when the backend can see that process. */
export interface ListeningPort {
  port: number;
  /** the process's name (`node`, `bun`, `vite`), when it could be read */
  command?: string;
  /** the id of the repo the process runs in, when its cwd is inside one */
  repo?: string;
  /** the branch's worktree it runs in, apart from `repo` so a repo's preview
   *  never falls on a branch by itself; `name` reads `dev · run/<branch>` */
  tree?: { repo: string; name: string };
}

/** `GET /api/ports`: what listens, and whether previews can be served at all */
export interface PortsResult {
  ports: ListeningPort[];
  /** the preview ports canopy proxies through; empty when previews are off */
  slots: number[];
  /** `CANOPY_PREVIEW_PUBLIC`: each slot's public https name, `{slot}` for
   *  its number, for a page on canopy's public address */
  public?: string;
  /** `CANOPY_PREVIEW_HOST`: the tailnet IP another machine's plain http
   *  page frames this backend's slots at */
  host?: string;
}

/** `POST /api/preview`: the preview port a backend port is proxied on */
export interface PreviewSlot {
  slot: number;
  port: number;
}

/* ---------- tailchan: the tailnet message broker ---------- */

/** One message as the broker sends it. `handle` is the sender's declared
 *  name, `node` the tailnet machine it came from, `ts` unix ms. */
export interface ChanMessage {
  id: number;
  channel: string;
  handle: string;
  node: string;
  /** text, json, clip, object or event */
  kind: string;
  body: string;
  meta: Record<string, unknown>;
  ts: number;
}

/** A handle seen in the last day, `live` while it has a stream open. */
export interface ChanWho {
  handle: string;
  node: string;
  last_seen: number;
  live: boolean;
}

/** A channel the UI's handle can see; a DM is `dm.<a>+<b>`. */
export interface ChanChannel {
  name: string;
  topic: string;
  private: boolean;
  members: string[];
  count: number;
  last_ts: number | null;
  expires_at: number | null;
  subscribed: boolean;
}

/** What GET /api/tailchan answers: off, with why, or the broker's view. */
export type TailchanInfo =
  | { ready: false; reason: string }
  | {
      ready: true;
      /** the handle the UI speaks as */
      as: string;
      /** canopy's own handle and channel for what it posts */
      bot: string;
      channel: string;
      /** whether canopy posts its runs, flows and fleets */
      notify: boolean;
      who: ChanWho[];
      channels: ChanChannel[];
    };

/* ---------- the agent registry: every agent on the tailnet, as the broker keeps it ---------- */

export const AGENT_STATES = ["working", "idle", "waiting", "ended", "lost"] as const;
export type AgentState = (typeof AGENT_STATES)[number];

/** the states an agent is still running in */
export const LIVE_AGENT_STATES: readonly AgentState[] = ["working", "idle", "waiting"];

export const isLiveAgent = (c: Pick<AgentCard, "state">): boolean => LIVE_AGENT_STATES.includes(c.state);

/** Where an agent card came from: a canopy shell or run (its hook saw
 *  `CANOPY_TERM` or `CANOPY_RUN`), a hooked agent anywhere else, or a
 *  backend's process scan (no hooks, so no session, handle or state). */
export type AgentOrigin = "canopy-shell" | "canopy-run" | "elsewhere" | "scan";

/**
 * One agent as tailchan's broker keeps it, field for field (the broker's
 * `AgentCard` in homelab/services/tailchan/server.ts). `node` is the
 * tailnet machine that wrote it, from WhoIs; the rest is what its hook or a
 * scan said. `repo` is the remote as a web url, the key cards join repo
 * cards on. A scan card has an empty `handle`, since nothing reads a DM for
 * it. Times are unix ms.
 */
export interface AgentCard {
  /** `${harness}:${session}` from a hook, `scan:${node}:${c|h}:${pid}` from a scan */
  id: string;
  /** what a DM goes to; "" on a scan card */
  handle: string;
  node: string;
  harness: Harness | "other";
  session: string | null;
  origin: AgentOrigin;
  cwd: string;
  repo: string | null;
  branch: string | null;
  model: string | null;
  /** the permission mode as the harness reports it */
  mode: string | null;
  state: AgentState;
  /** one line: what it waits on */
  waiting: string | null;
  caps: string[];
  offers: string[];
  /** page the human when this agent starts waiting while they are away */
  notifyIdle: boolean;
  where: {
    os: string;
    container: boolean;
    pid: number | null;
    /** TERM_PROGRAM: kitty, vscode, … */
    term: string | null;
    canopy: { backend: string; term?: string; run?: string } | null;
  };
  transcript: string | null;
  startedAt: number;
  seenAt: number;
  endedAt: number | null;
}

/** `GET /api/registry` (a 503 without a broker): every card the broker
 *  holds, live and the week's ended and lost ones */
export interface RegistryInfo {
  ready: true;
  cards: AgentCard[];
}

/** One thing an agent did, as its transcript tells it: a prompt typed to
 *  it, a reply, a tool it called, or a tool call that came back failed. */
export interface ActivityEvent {
  /** unix ms, null for a record with no time */
  at: number | null;
  kind: "prompt" | "reply" | "tool" | "error";
  /** the tool, for a call or its failure */
  tool?: string;
  /** one line, clipped */
  text: string;
}

/**
 * `GET /api/agents/activity`: what one session's transcript on the
 * backend's own machine says its agent did (`core/activity.ts`). Claude
 * Code's and Codex's files both read into this; a field a harness does not
 * write stays null or zero.
 */
export interface AgentActivity {
  harness: Harness;
  session: string;
  /** the transcript's size and its last write, unix ms */
  bytes: number;
  writtenAt: number;
  /** the harness's own name for the session (Claude Code's ai-title, its
   *  agent name or a summary line), else null */
  title: string | null;
  firstPrompt: string | null;
  lastPrompt: string | null;
  lastReply: string | null;
  firstAt: number | null;
  lastAt: number | null;
  /** the time between records that came less than `ACTIVE_GAP` apart: how
   *  long it was busy, rather than how long it was open */
  activeMs: number;
  /** prompts typed to it, not tool results or the harness's own messages */
  prompts: number;
  toolCalls: number;
  toolErrors: number;
  /** tools by how often it called them, most first */
  tools: { name: string; count: number }[];
  /** files a tool wrote or edited, the latest first, at most a few dozen */
  files: string[];
  /** how many different files that was in all */
  filesTouched: number;
  tokens: { input: number; output: number; cacheRead: number; cacheWrite: number };
  models: string[];
  /** what the harness counted itself, when it wrote it down (Claude Code's
   *  cost-state record); canopy keeps no price list */
  costUsd: number | null;
  linesAdded: number | null;
  linesRemoved: number | null;
  /** subagent transcripts beside the session's (Claude Code's Task runs) */
  subagents: number;
  /** the newest events, oldest first */
  events: ActivityEvent[];
  /** what it started in the background that has not reported back yet,
   *  oldest first: Claude Code's background shells, monitors and agents */
  background: BackgroundTask[];
  /** the tool call it is in, the oldest when several run at once; null
   *  between calls */
  tool: { name: string; at: number | null } | null;
}

/** One piece of background work a session started: a shell (Bash with
 *  `run_in_background`), a monitor, or a subagent sent off on its own. It
 *  is open until the harness's task notification says it completed,
 *  failed or was stopped. */
export interface BackgroundTask {
  /** the harness's task id, the one its notification names */
  id: string;
  kind: "shell" | "monitor" | "agent";
  /** when it started, unix ms */
  at: number | null;
  /** when a monitor gives up on its own, unix ms; null for anything that
   *  runs until it ends or is stopped */
  until: number | null;
}

/**
 * What a backend reads in the transcript of one of its own live agents,
 * every few seconds (canopy-server's `pulse.rs`): the background work still open,
 * a tool call that has run a minute or more, and whether the agent has
 * stalled. Its own backend sends it; the page lays it over the card.
 */
export interface AgentPulse {
  /** the registry card's id */
  id: string;
  /** background work open now, by kind */
  shells: number;
  monitors: number;
  agents: number;
  /** a tool call in progress for at least `TOOL_SHOWN` (a long build, a
   *  subagent), its name and since when; null otherwise */
  tool: { name: string; at: number } | null;
  /** since when a card that says working has written nothing to its
   *  transcript while in no tool call, once that is `STALL_MS` or more;
   *  null while it is not stalled */
  stalledSince: number | null;
}

/** One agent process a backend's scan found, as `POST /v1/agents/scan`
 *  takes it: the repo (as a web url) and branch when its folder is in a
 *  scanned repo. */
export interface ScanProc {
  pid: number;
  harness: Harness;
  cwd: string;
  startedAt: number;
  repo?: string;
  branch?: string;
  /** what its CPU says it is doing, from the second scan that sees it */
  state?: "working" | "idle";
}

/** The scan's whole post: every agent in this pid namespace, which the
 *  broker makes this node's scan cards there. */
export interface ScanBody {
  /** whether the scan ran in a container, the pid namespace it names */
  container: boolean;
  procs: ScanProc[];
  /** darwin or linux */
  os?: string;
}

/* ---------- asks: a prompt waiting on the human, as the broker keeps it ---------- */

/** a tool permission, a question, or a guard a yolo agent hit */
export type AskKind = "permission" | "question" | "guard";

export const ASK_STATES = ["open", "answered", "expired", "withdrawn", "local"] as const;
/** `local` is an ask the broker routed to the terminal at once (a watched
 *  shell); `withdrawn` one the hook took back (`why`: the terminal answered,
 *  or the session ended); `expired` one that fell back to the terminal */
export type AskState = (typeof ASK_STATES)[number];

/** how the human answered: allow or deny, with a deny's message, a
 *  question's answers by question text, and "allow always" */
export interface AskAnswer {
  behavior: "allow" | "deny";
  message?: string;
  answers?: Record<string, string>;
  always?: boolean;
}

/**
 * One ask, field for field as tailchan's broker keeps it (`Ask` in
 * homelab/services/tailchan/server.ts). `agent` is the asking agent's card
 * id, `node` its machine (WhoIs), `detail` the tool's input as JSON text.
 * Times are unix ms; `waitUntil` is when an open ask falls back to the
 * terminal. `answeredBy` is `<by>@<token name>`, `why` says why a withdrawn
 * ask went (`terminal` or `ended`).
 */
export interface Ask {
  id: string;
  agent: string;
  handle: string;
  node: string;
  kind: AskKind;
  tool: string | null;
  title: string;
  detail: string;
  questions?: RunQuestion[];
  route: "remote" | "local";
  waitUntil: number;
  /** the agent shows the same prompt at its terminal while the ask waits
   *  (Claude's dialog beside its hook): the first answer wins */
  mirrored?: true;
  state: AskState;
  answer?: AskAnswer;
  answeredBy?: string;
  why?: string;
  createdAt: number;
  answeredAt?: number;
}

/** The human's presence as the broker keeps it: `here` decays to `away`
 *  without a beat, and a pinned away holds until it is cleared. `by` is the
 *  answer token's name that last set it. */
export interface Presence {
  state: "here" | "away";
  at: number;
  pinned: boolean;
  by?: string;
}

/** `GET /api/asks` (a 503 without a broker): the open asks and the ones
 *  that closed in the last minutes, whether this backend can pass an answer
 *  on (its broker answers; whether this page can send one is whether it
 *  holds an answer key), and the human's presence when the broker said */
export interface AsksInfo {
  ready: true;
  canAnswer: boolean;
  asks: Ask[];
  presence: Presence | null;
}

/** `GET /api/guards`: the broker's guard rules, in Claude's rule syntax,
 *  and whether this backend can pass a change on (a page changes them with
 *  its answer key) */
export interface GuardsInfo {
  rules: string[];
  canEdit: boolean;
}

/* ---------- the ranger: canopy's always-on agent (core/ranger, server/ranger) ---------- */

/** When canopy starts the ranger on a fresh conversation by itself (a fresh
 *  one by hand is always there): daily at a local `HH:MM`, and once the
 *  transcript passes `maxMb`. Null turns either off. */
export interface RangerFresh {
  daily: string | null;
  maxMb: number | null;
}

/** The ranger's settings in canopy's config (`ranger`). */
export interface RangerSettings {
  on: boolean;
  /** the profile it runs; null follows the shell route and the default profile */
  profile: string | null;
  /** its tailchan handle; null is `ranger` */
  handle: string | null;
  /** whether it owns the Telegram bot through the channels plugin */
  telegram: boolean;
  fresh: RangerFresh;
  /** where its session runs: a folder of its own under canopy's config
   *  (`own`), with the scan root added through `--add-dir`, or the scan root
   *  itself (`root`). Claude's trust in a folder covers every folder under
   *  it, so `root` means trusting every project there. */
  home: RangerHome;
}

export type RangerHome = "own" | "root";

/**
 * What the ranger is doing, as the hub sees it:
 * - `off`: turned off;
 * - `starting`: a start is under way;
 * - `trust`: stopped at Claude's trust dialog, waiting for someone to accept the folder;
 * - `running`: its session is up;
 * - `backoff`: it died and waits to be started again;
 * - `gave-up`: it died too often in a row;
 * - `handle-taken`: a live agent on another backend has its handle;
 * - `no-tmux`: this backend has no tmux;
 * - `no-claude`: Claude Code is not installed here;
 * - `error`: it cannot start for the reason in `why`.
 */
export type RangerState = "off" | "starting" | "trust" | "running" | "backoff" | "gave-up" | "handle-taken" | "no-tmux" | "no-claude" | "error";

/** Who set a wake: Eric (a cron, from Settings or the CLI), the ranger itself,
 *  or a run holding canopy's tools (FR-038), named by `from`. */
export type RangerWakeBy = "eric" | "ranger" | "run";

/**
 * Something that wakes the ranger: a prompt canopy DMs it, once at a time
 * (`at`), on a five-field cron line in the backend's local time (`cron`), or
 * when a run ends (`run`). Exactly one of the three is set.
 */
export interface RangerWake {
  /** 8 hex */
  id: string;
  by: RangerWakeBy;
  /** the run that asked, when `by` is `run` */
  from?: string;
  prompt: string;
  at?: number;
  cron?: string;
  run?: string;
  /** unix ms */
  created: number;
  /** when it next fires, for a time or a cron; absent for a run */
  next?: number;
}

/* ---------- the sweep: idle shells, chats, runs and agents offered for closing ---------- */

export const SWEEP_KINDS = ["shell", "chat", "run", "transcript", "pr", "outside"] as const;
export type SweepKind = (typeof SWEEP_KINDS)[number];

/** The sweep's settings as stored: whether the schedule is on, its cron
 *  line, how long each kind sits idle before it is offered (ms), the
 *  kinds the schedule closes without asking, and whether this backend
 *  sweeps PRs at all. */
export interface SweepSettings {
  on: boolean;
  cron: string;
  spans: Record<SweepKind, number>;
  auto: SweepKind[];
  /** this backend plans the login's authored PRs (with its flows lock);
   *  meant to be on for one backend only, since the list is login-wide */
  prs: boolean;
}

/** One thing the sweep offers to close. `key` is `${kind}:${id}`. */
export interface SweepItem {
  key: string;
  kind: SweepKind;
  id: string;
  repoId: string | null;
  /** where it lives, in words for the row */
  where: string;
  title: string;
  /** unix ms */
  idleSince: number;
  /** why it is offered, e.g. "no input or output for 30h" */
  why: string;
  /** false for items that are listed only */
  closable: boolean;
  /** whether the sheet starts with it ticked; the sheet's default only,
   *  never what decides a close (a PR starts unticked and the ask may
   *  still close it) */
  checked: boolean;
  /** only a tick in the sheet closes it: a shell running a program in the
   *  foreground. Never in the ask, never closed by the schedule or by an
   *  answer to the ask */
  handOnly: boolean;
  /** whether the schedule closes it without asking */
  auto: boolean;
}

/** How closing one item went. */
export interface SweepOutcome {
  key: string;
  result: "closed" | "in use now" | "gone" | "failed";
  why?: string;
}

/** A chat the sweep stopped, kept so it can be resumed. */
export interface SweptChat {
  runId: string;
  repoId: string;
  harness: Harness;
  session: string;
  title: string;
  /** unix ms */
  sweptAt: number;
  /** the loadout the chat started with, so its restart has the same one */
  equip?: RunEquip;
  /** the name the chat went by, which its restart keeps (FR-073) */
  name?: string;
}

export interface SweepLogEntry {
  /** unix ms */
  at: number;
  by: "eric" | "schedule";
  outcomes: SweepOutcome[];
  items: SweepItem[];
}

/** `GET /api/sweep`; the `sweep` event says when to read it again. */
export interface SweepInfo {
  items: SweepItem[];
  settings: SweepSettings;
  lastRun: SweepLogEntry | null;
  swept: { shells: KeptShell[]; chats: SweptChat[] };
  /** the scheduled fire's pending question: what it held back */
  ask: SweepItem[] | null;
  /** why GitHub did not list the PRs (gh's last line), on a backend that
   *  sweeps PRs: no PR rows then means "not known", not "none idle" */
  prsDown?: string;
}

/** `GET /api/ranger` and the `ranger` event. */
export interface RangerInfo {
  on: boolean;
  state: RangerState;
  /** why it is in that state, in words the UI shows as they are */
  why?: string;
  /** its session's id on canopy's tmux, what `/api/term?attach=1` joins */
  term: string;
  handle: string;
  /** this backend's name */
  backend: string;
  /** the scan root, every project it sees */
  root: string;
  /** the folder its session runs in: its own, or the scan root */
  home: string;
  /** the Claude conversation it is on */
  session: string | null;
  /** that conversation's transcript, once it has one */
  transcript: string | null;
  transcriptBytes?: number;
  /** when the current conversation began */
  sessionAt?: number;
  /** when the current process started */
  startedAt?: number;
  /** when the next start is due, while backing off */
  retryAt?: number;
  /** deaths in a row */
  fails: number;
  /** starts after a death, this canopy process */
  restarts: number;
  lastExit?: { at: number; code: number | null };
  /** `owned` while it holds the Telegram bot alone, `contested` while user
   *  settings still give the plugin to every other session too */
  telegram: "off" | "owned" | "contested";
  settings: RangerSettings;
  wakes: RangerWake[];
  /** the devices with a socket on its session */
  viewers: string[];
  /** whether this backend knows a broker, which a wake needs to be delivered */
  broker: boolean;
}

/**
 * Health (docs/superpowers/specs/2026-10-12-health-design.md): one thing that
 * can be well or not, a piece of canopy or a check a repo declared.
 *
 * - `ok`: the last probe passed;
 * - `down`: it failed and nothing here is about to heal it;
 * - `healing`: a heal is scheduled or running, or the piece is restarting
 *   itself;
 * - `gave-up`: heals kept failing, so canopy stopped trying until a manual
 *   heal or a pass;
 * - `off`: not set up on this backend, never counted bad;
 * - `unknown`: nothing has answered yet.
 */
export type HealthState = "ok" | "down" | "healing" | "gave-up" | "off" | "unknown";

/** What fixes a check: canopy on its own with backoff (`auto`), only the
 *  button (`button`), the piece itself (`self`, health only reports), or
 *  nothing here (`none`). */
export type HealMode = "auto" | "button" | "self" | "none";

export type HealthScope = { kind: "canopy" } | { kind: "repo"; repoId: string };

/** a state change, kept in a check's history */
export interface HealthEvent {
  at: number;
  state: HealthState;
  why: string | null;
}

export interface HealthCheck {
  /** "canopy:tailchan", "canopy:watch:<source>", "repo:<repoId>:<name>" */
  id: string;
  label: string;
  scope: HealthScope;
  state: HealthState;
  /** the last failure in words the UI shows as they are; null when well */
  why: string | null;
  /** when the state last changed */
  since: number;
  /** when it last came well or stopped being well */
  lastOk: number | null;
  heal: HealMode;
  /** heals in a row that did not bring it back */
  fails: number;
  /** when the next auto heal runs */
  nextHeal: number | null;
  /** what the last probe saw: "200 in 42ms" */
  detail?: string;
  /** whether the button can heal it here */
  button: boolean;
  /** state changes, oldest first, at most HISTORY_MAX */
  history: HealthEvent[];
}

/** `GET /api/health` */
export interface HealthInfo {
  checks: HealthCheck[];
}

/** A start a pump holds for capacity, as the chip lists it. `id` names the
 *  owner's record: `trigger:<event>`, `flow:<flow>`, `card:<coordinator>:<card>`,
 *  `pr:<branch>` or `fix:<branch>`; `POST /api/capacity/release` starts it
 *  once as interactive. */
export interface HeldStart {
  id: string;
  what: string;
  repoId: string;
  priority: Priority;
  why: string;
  since: number;
}

/** `GET /api/capacity` and the `capacity` event */
export interface CapacityInfo {
  capacity: Capacity[];
  held: HeldStart[];
  settings: CapacitySettings;
}

/** What a repo's health check looks at (core/repohealth). */
export type RepoCheckKind = "http" | "port" | "task" | "compose" | "command";

/** How far canopy may go on its own to heal a repo's check. */
export type RepoHealMode = "auto" | "button" | "none";

interface RepoCheckBase {
  /** unique in the repo, a task name's shape */
  name: string;
  /** a command that heals it, run in the repo; instead of the kind's own heal */
  fix?: string;
  heal?: RepoHealMode;
  /** a task of the repo's: the check runs only while it does, and is off otherwise */
  while?: string;
  /** seconds between probes, at least 5; 30 when unset */
  every?: number;
}

/** A check a repo declares in `.canopy/health.json`, or canopy's config
 *  over it, one variant per kind. */
export type RepoCheckDef =
  | (RepoCheckBase & { kind: "http"; url: string; expect?: number })
  | (RepoCheckBase & { kind: "port"; port: number; host?: string })
  | (RepoCheckBase & { kind: "task"; task: string })
  | (RepoCheckBase & { kind: "compose"; service: string; file?: string })
  | (RepoCheckBase & { kind: "command"; run: string });

/** A repo's check as the layers merge it: which layer said it last, and why
 *  canopy will not run it here when it will not. */
export type MergedCheck = RepoCheckDef & { source: "repo" | "canopy"; blocked?: string };

/** `GET /api/repos/health` */
export interface RepoHealthInfo {
  checks: MergedCheck[];
  /** what was wrong with `.canopy/health.json` or the merge */
  errors: string[];
}

/** The kit (docs/superpowers/specs/2026-10-14-kit-design.md): one set of
 *  skills for every agent on every machine. */
export type KitMode = "store" | "link" | "copy";

export interface KitMachine {
  name: string;
  /** the canopy backend that owns this machine (`selfName`) */
  backend: string | null;
  /** an ssh host, for a machine no backend runs on */
  ssh: string | null;
  /** the backend that reaches an ssh machine */
  via: string | null;
  /** an ssh machine's dev root; a backend's own is its scan root */
  dev: string | null;
  /** dotclaude is committed on this machine, so a change to the shared
   *  settings.json (a plugin enabled, disabled, installed or removed) is
   *  made here and reaches the others by pull */
  commits?: boolean;
}

export interface KitTarget {
  agent: string;
  /** `~/…` or absolute */
  skills: string;
  mode: KitMode;
  /** null: every machine */
  machines: string[] | null;
  /** where this agent keeps its MCP servers; null: the kit writes none for it */
  mcp: KitMcpTarget | null;
}

export interface KitRule {
  /** `*` for all */
  agents: string[];
  machines: string[];
}

export interface KitManifest {
  machines: KitMachine[];
  targets: KitTarget[];
  default: KitRule;
  only: Record<string, Partial<KitRule> & { source?: string }>;
  exclude: string[];
  /** the MCP servers, in manifest order */
  mcp: KitMcpServer[];
  /** the tools each machine should have (phase 3), in manifest order */
  tools: KitTool[];
  /** the agents whose plugins the kit lists and manages, on the machines
   *  their target names (FR-064); empty: no plugin scan */
  plugins?: PluginAgent[];
}

/** the operating systems an install line can be for: `darwin`, or an
 *  /etc/os-release `ID` (or one of its `ID_LIKE` words) */
export type KitToolOs = "darwin" | "arch" | "debian";

export interface KitTool {
  name: string;
  /** a shell line: exit 0 is there, 127 is missing, anything else a failed check */
  check: string;
  install: Partial<Record<KitToolOs, string>>;
}

/** one tool's check as a machine ran it */
export interface KitToolSeen {
  name: string;
  /** the check's exit code; null when it ran past its 10 s */
  code: number | null;
  /** the first line of its stderr */
  err: string;
}

export type KitMcpFormat = "claude-json" | "codex-toml";

export interface KitMcpTarget {
  /** `~/.claude.json` for claude; `~/.codex/config.toml` for codex */
  file: string;
  format: KitMcpFormat;
}

/** a value in a server's env or headers, as kit.json writes it */
export type KitMcpValue = { literal: string } | { env: string } | { secret: string };

export type KitMcpOption = string | number | boolean;

export interface KitMcpServer {
  name: string;
  command: string | null;
  args: string[];
  url: string | null;
  env: Record<string, KitMcpValue>;
  headers: Record<string, KitMcpValue>;
  /** null: every agent with an mcp target */
  agents: string[] | null;
  /** null: every machine */
  machines: string[] | null;
  /** agent to fields written into that agent's entry as they are (a leading ~/ expands); only on servers without secrets */
  options: Record<string, Record<string, KitMcpOption>>;
}

export type KitEntryKind = "dir" | "link" | "file";

export interface KitEntry {
  name: string;
  kind: KitEntryKind;
  /** a link's text, as readlink prints it */
  link: string | null;
}

export interface KitSeenTarget {
  agent: string;
  /** the dir, with `~` expanded on that machine */
  dir: string;
  exists: boolean;
  parentExists: boolean;
  entries: KitEntry[];
  /** name → link text canopy placed */
  placed: Record<string, string>;
  /** name → where adopt moved the hand-made entry (phase 3); absent before any adopt */
  adoptedFrom?: Record<string, string>;
}

export interface KitStoreState {
  /** skill names git tracks under skills/ */
  tracked: string[];
  branch: string | null;
  ahead: number;
  behind: number;
  /** changed or untracked paths */
  dirty: number;
  fetchFailed: boolean;
}

export interface KitSeen {
  machine: string;
  at: number;
  /** why the machine could not be read; null when it was */
  away: string | null;
  home: string;
  store: KitStoreState | null;
  /** one per target that applies to this machine, the store's first */
  targets: KitSeenTarget[];
  /** source skill name → whether its path exists there */
  sources: Record<string, boolean>;
  /** `darwin`, or `ID` from /etc/os-release, when the tools scan ran (phase 3) */
  os?: string;
  /** /etc/os-release `ID_LIKE`, split */
  osLike?: string[];
  /** the tools scan ran inside a container: the mini's canopy, whose image is
   *  the shells' own, so its checks hold for the agents there */
  container?: boolean;
  /** each tool's check, when the manifest lists tools */
  tools?: KitToolSeen[];
  /** why the tools scan failed */
  toolsError?: string | null;
}

export type KitAction =
  | { kind: "mkdir"; agent: string }
  | { kind: "link"; agent: string; name: string; link: string }
  | { kind: "relink"; agent: string; name: string; link: string }
  | { kind: "remove"; agent: string; name: string }
  | { kind: "pull" }
  /** an MCP server written as the kit defines it (phase 2); the entry stays in KitHub */
  | { kind: "mcp-set"; agent: string; name: string }
  | { kind: "mcp-remove"; agent: string; name: string }
  /** a hand-made entry replaced by the kit's, the old one kept for put back */
  | { kind: "mcp-adopt"; agent: string; name: string }
  | { kind: "mcp-restore"; agent: string; name: string }
  /** a hand-made skill moved aside for the kit's link (phase 3); never in a plan */
  | { kind: "skill-adopt"; agent: string; name: string; link: string }
  | { kind: "skill-restore"; agent: string; name: string };

export type KitMcpAction = Extract<KitAction, { kind: "mcp-set" | "mcp-remove" | "mcp-adopt" | "mcp-restore" }>;

export type KitCellState =
  | "ok" | "missing" | "drift" | "foreign" | "local" | "off" | "no-source" | "noagent" | "away"
  /** MCP servers (phase 2) */
  | "not-allowed" | "stale-allowance" | "no-sink" | "adoptable" | "unsupported" | "unresolved"
  /** tools (phase 3) */
  | "check-failed" | "no-install";

export interface KitCell {
  machine: string;
  agent: string;
  skill: string;
  state: KitCellState;
  why: string;
  /** an MCP server's or a tool's cell; absent for a skill (and from a backend before phase 2). A tool's cell is the machine's, so its agent is "" */
  kind?: "mcp" | "tool";
  /** canopy keeps the hand-made entry adopt replaced here: put back restores it */
  restore?: boolean;
  /** a tool's install line for this machine's os, as kit.json writes it */
  install?: string;
  /** that line uses sudo, so it is shown to copy and never run */
  sudo?: boolean;
  /** the machine checks its tools in a container, where an install lands in
   *  canopy's container alone and is gone at the next recreate: the line is
   *  shown, and the tool belongs in the image */
  container?: boolean;
}

export interface KitMachineView {
  machine: string;
  seen: KitSeen;
  plan: KitAction[];
  /** the home ~ stands for in what the kit writes there (phase 2); the mcp-allow act's homes come from here */
  home?: string;
}

export interface KitInfo {
  ok: boolean;
  error: string | null;
  machines: KitMachineView[];
  cells: KitCell[];
  /** the servers with secrets, for the allow sheet (phase 2) */
  mcp?: KitMcpView[];
  /** each machine's agent plugins, when kit.json lists `plugins` (FR-064) */
  plugins?: PluginMachineSeen[];
  /** kit.json's loadouts as this backend parsed them (FR-065) */
  loadouts?: LoadoutsInfo;
}

/** A named set of what a run starts with, from kit.json's `loadouts` (FR-065). */
export interface Loadout {
  name: string;
  /** one line on what it is for, at most 200 characters */
  note: string;
  harness: Harness;
  model: string;
  effort: AgentEffort;
  /** skill keys kept on: a user skill's folder, `<plugin>:<folder>` */
  skills: string[];
  /** server names from the kit's `mcp` block */
  mcp: string[];
  canopyTools: boolean;
  /** a provider from kit.json's `providers` block, of the loadout's harness
   *  (FR-069); absent keeps the route's when the harness is the route's */
  provider?: string;
}

/** The name that says "no loadout" outright, so a start takes none even where
 *  a default would give one (FR-069). No loadout may take it. */
export const NO_LOADOUT = "none";

/** A card's provider override that means the harness's own login: no
 *  provider file and no `model_provider`, whatever the loadout or the
 *  route name (FR-069). The provider ids kit.json takes never include it. */
export const DEFAULT_PROVIDER = "default";

/** kit.json's `defaults` (FR-069): the loadout a start takes when it names
 *  none, by repo, then machine, then everywhere. Each value is a loadout's
 *  name or `none`. */
export interface LoadoutDefaults {
  loadout: string | null;
  /** kit machine name to loadout */
  machines: Record<string, string>;
  /** a repo's path under the scan root (`dev-tools/canopy`), or a glob of
   *  such paths (`dev-tools/*`), to loadout */
  repos: Record<string, string>;
}

/** Where an inherited loadout came from (FR-069). */
export type LoadoutFrom = "repo" | "machine" | "default";

/** The loadout a start takes when it names none, and why (FR-069). */
export interface LoadoutDefault {
  /** null: no default reaches this start, or the one that does is `none` */
  name: string | null;
  from: LoadoutFrom | null;
  /** the repo pattern or machine name that matched */
  key?: string;
  /** defaults passed over, each with its reason (a loadout kit.json does not
   *  hold, a harness the start cannot run) */
  skipped?: string[];
}

/** A provider's state on one backend (FR-069): `ok` the kit's file is in
 *  place; `hand` the machine keeps its own file; `drift` the kit wrote the
 *  file and someone changed it since; `missing` declared without settings and
 *  no file here; `unresolved` an `${env:…}` the backend's env does not set;
 *  `refused` a value from the env on a backend whose config the shells read;
 *  `declared` a Codex provider, which lives in codex's own config; `off` not
 *  for this machine. */
export type ProviderState = "ok" | "hand" | "drift" | "missing" | "unresolved" | "refused" | "declared" | "off";

/** kit.json's `providers` block, parsed (FR-069). Server-side only: its
 *  settings may name env variables, and are never sent to a page. */
export interface KitProvider {
  id: string;
  note: string;
  harness: Harness;
  /** kit machine names; null: every backend */
  machines: string[] | null;
  /** a Claude provider's settings file, `${env:NAME}` strings unresolved;
   *  null: declared only, each machine keeps its own file */
  settings: Record<string, unknown> | null;
}

/** A provider as a page sees it: names, never values (FR-069). */
export interface ProviderView {
  id: string;
  note: string;
  harness: Harness;
  machines: string[] | null;
  /** whether kit.json carries its settings, or each machine keeps its own */
  central: boolean;
  /** the env variables its settings read */
  envNames: string[];
  /** the top-level keys of its settings, and the keys of its `env` block */
  keys: string[];
  /** this backend's state */
  state: ProviderState;
  /** why, for every state but `ok` and `off` */
  why?: string;
  /** a hand file was moved aside for the kit's; put back restores it */
  adopted?: boolean;
}

/** kit.json's loadouts as this backend parsed them (FR-065). */
export interface LoadoutsInfo {
  /** `loadoutBase.skills`: on in every loadout; `name:*` covers a plugin's */
  base: string[];
  loadouts: Loadout[];
  /** one line per problem, naming the loadout and the field; a loadout with one is left out */
  errors: string[];
  /** every server in the kit's `mcp` block (canopy's own left out), sorted, by name only.
   *  `here` is false when a run on this backend would refuse the server. */
  servers: { name: string; here: boolean }[];
  /** kit.json's `defaults` (FR-069); absent when it has none or the backend predates them */
  defaults?: LoadoutDefaults;
  /** kit.json's `providers` with this backend's state of each (FR-069) */
  providers?: ProviderView[];
  /** the kit machine this backend is, which `defaults.machines` keys on */
  machine?: string | null;
}

/** What a loadout resolved to at a run's start, kept on the run (FR-065). */
export interface RunEquip {
  loadout: string;
  model: string;
  effort: AgentEffort;
  skills: string[];
  mcp: string[];
  /** the loadout's provider (FR-069); absent when it names none */
  provider?: string;
  /** where an inherited loadout came from, with the key that matched
   *  (FR-069); absent when the start named it */
  from?: { from: LoadoutFrom; key?: string };
  /** how many of the machine's skills the run started without: the user
   *  skills turned off and the skills of the plugins turned off, counting
   *  any the person's own settings already turn off */
  off: number;
  /** the plugins turned off whole (by name), since a plugin's skills cannot
   *  be turned off one by one; absent when none */
  pluginsOff?: string[];
}

/* ---------- agent plugins (docs/superpowers/specs/2026-11-11-kit-plugins-design.md) ---------- */

/** an agent whose plugins the kit manages through the agent's own CLI */
export type PluginAgent = "claude" | "codex";

/** one installed plugin as its agent's CLI lists it on one machine */
export interface PluginSeen {
  /** `name@marketplace` */
  id: string;
  version: string | null;
  enabled: boolean;
  /** claude's scope (user, project, local, managed); null for codex */
  scope: string | null;
  /** the MCP servers it brings: name → what runs, a command line or a url, as the plugin writes it */
  servers: Record<string, string>;
  errors: string[];
  notes: string[];
  /** codex: it comes with the ChatGPT account (the list's source is
   *  remote), and config.toml holds no switch for it */
  account?: boolean;
}

export interface PluginMarketSeen {
  name: string;
  /** owner/repo, a git or https url, or a path; "" when the CLI names none */
  source: string;
}

export interface PluginAgentSeen {
  agent: PluginAgent;
  /** the CLI's absolute path there; null: not found */
  path: string | null;
  /** why the list could not be read; null when it was */
  error: string | null;
  plugins: PluginSeen[];
  markets: PluginMarketSeen[];
  /** claude: settings.json's enabledPlugins. A plugin true here and not
   *  installed reads wanted: on a machine sharing dotclaude's settings,
   *  another machine enabled it. Empty for codex. */
  declared: Record<string, boolean>;
  /** claude: settings.json's extraKnownMarketplaces, name → source */
  declaredMarkets: Record<string, string>;
}

export interface PluginMachineSeen {
  machine: string;
  at: number;
  /** why the plugin scan failed there */
  away: string | null;
  /** ~/.claude/settings.json is dotclaude's checked-out file here, so the
   *  enabled plugins it lists are every such machine's */
  shared: boolean;
  /** settings.json holds changes git has not committed */
  settingsDirty: boolean;
  /** dotclaude commits here that its upstream does not have yet (a push
   *  that failed after a commit); absent where it was not read */
  unpushed?: number;
  /** kit.json names this machine as the one dotclaude is committed on */
  commits: boolean;
  agents: PluginAgentSeen[];
}

export type PluginOp = "install" | "uninstall" | "update" | "enable" | "disable" | "market-add" | "market-remove" | "market-update";

export interface PluginOpRequest {
  machine: string;
  agent: PluginAgent;
  op: PluginOp;
  /** a plugin's `name@marketplace`, for the plugin ops */
  id?: string;
  /** market-add's source */
  source?: string;
  /** market-remove's and market-update's marketplace */
  name?: string;
  /** the sha256 of a marketplace-declared command a person was shown */
  accept?: string;
}

/** what an op came to, in the CLI's own words. `confirm`: the marketplace
 *  declares a command the CLI runs only once a person has seen it, so the
 *  page shows it and sends the op again with accept = its sha256. */
export type PluginOutcome =
  | { outcome: "ok"; message: string }
  | { outcome: "failed"; message: string }
  | { outcome: "confirm"; message: string; command: string; sha256: string };

export type PluginOpResult = { machine: string; agent: PluginAgent; op: PluginOp } & PluginOutcome;

/** What dotclaude's settings.json holds that HEAD does not, by name only:
 *  a value can be a secret (`env`), so none is ever shown. */
export interface SettingsChange {
  /** plugins enabledPlugins turns on that HEAD did not */
  on: string[];
  /** plugins it turns off that HEAD turned on or did not name */
  off: string[];
  /** plugins HEAD named and it does not */
  dropped: string[];
  marketsAdded: string[];
  marketsRemoved: string[];
  /** marketplaces whose source changed */
  marketsChanged: string[];
  /** the other top-level keys that differ */
  other: string[];
}

/** what a commit of settings.json would hold, for a person to read first */
export interface PluginCommitPreview {
  machine: string;
  /** `git hash-object settings.json`: the commit runs only on these bytes */
  sha: string;
  branch: string;
  change: SettingsChange;
  /** the commit message canopy writes */
  message: string;
}

/** a commit of settings.json: pushed; committed but not pushed (git's words why); or not made */
export type PluginCommitResult =
  | { machine: string; outcome: "pushed"; commit: string; message: string }
  | { machine: string; outcome: "committed"; commit: string; message: string }
  | { machine: string; outcome: "failed"; message: string };

export interface PluginCatalogEntry {
  id: string;
  name: string;
  marketplace: string;
  description: string;
  version: string | null;
  /** claude's install count; null where the CLI gives none */
  installs: number | null;
  installed: boolean;
}

export interface PluginCatalog {
  machine: string;
  agent: PluginAgent;
  /** how many entries matched, before the limit */
  total: number;
  entries: PluginCatalogEntry[];
}

export interface KitApplyResult {
  machine: string;
  done: KitAction[];
  failed: { action: KitAction; why: string }[];
}

/** a tool's install line as it ran, and its output's last lines */
export interface KitInstallResult {
  machine: string;
  tool: string;
  code: number;
  output: string;
}

/** an MCP entry as an agent's file holds it, or as the kit would write it */
export type KitMcpEntry = Record<string, unknown>;

/** an agent's MCP file as the scan read it. Raw: it stays in KitHub and
 *  never reaches KitInfo, a route or an event. */
export interface KitMcpFileSeen {
  agent: string;
  /** with ~ expanded on that machine */
  path: string;
  /** "<mtime> <size> <cksum crc>" (kitmcp STAT_FN) for the in-place write's check; "" when the file is missing */
  stamp: string;
  exists: boolean;
  text: string;
  /** server name to entry; null when the file does not parse */
  entries: Record<string, KitMcpEntry> | null;
  /** canopy's words for why it did not parse, never the parser's */
  error: string | null;
}

/** ~/.claude/.canopy-kit-mcp.json: what canopy wrote, and what adopt replaced */
export interface KitMcpOwned {
  /** agent to the server names canopy wrote there */
  placed: Record<string, string[]>;
  /** agent to name to the hand-made entry adopt replaced */
  adoptedFrom: Record<string, Record<string, KitMcpEntry>>;
}

export interface KitMcpSeen {
  /** the claude binary the scan found, absolute; null when none */
  claude: string | null;
  /** dotclaude's git ignores mcp-env/ on this machine */
  ignored: boolean;
  /** ~/.claude/bin/canopy-mcp-env is there and runs */
  wrapper: boolean;
  owned: KitMcpOwned;
  /** the ownership file is there but cannot be read or does not parse: no MCP write here, since its save would drop what it records */
  ownedError?: string | null;
  /** dotclaude's git ignores the ownership file, which adopt fills with hand-made entries */
  ownedIgnored?: boolean;
  files: KitMcpFileSeen[];
}

/** what MCP planning needs beyond the scan */
export interface KitMcpCtx {
  mcp: KitMcpSeen;
  /** server name to its definition hash */
  hashes: Record<string, string>;
  /** the store's metadata as this backend sees it; null when it has none */
  secrets: SecretsInfo | null;
  /** the home ~ stands for in what the kit writes: the host's, on the mini */
  home: string;
  /** where ${env:NAME} resolves */
  env: Record<string, string | undefined>;
}

/** one server with secrets as the allow sheet shows it: names and the hash, never a value */
export interface KitMcpView {
  name: string;
  def: KitMcpDef;
  hash: string;
  /** env name to secret name */
  env: Record<string, string>;
  /** header name to secret name */
  headers: Record<string, string>;
  /** the machines it is placed on, each of which an allowance covers */
  machines: string[];
}

/** what adopt would change, masked */
export interface KitMcpPreview {
  state: KitCellState;
  why: string;
  have: KitMcpEntry | null;
  want: KitMcpEntry | null;
}

/** The part of an MCP server the definition hash covers (phase 2 spec,
 *  "The definition hash"): names only, as the manifest writes them. */
export interface KitMcpDef {
  command: string | null;
  args: string[];
  url: string | null;
  /** sorted env names */
  env: string[];
  /** sorted header names */
  headers: string[];
}

/* ---------- the secret store (docs/superpowers/specs/2026-10-14-secrets-design.md) ---------- */

export type SecretSinkFormat = "dotenv" | "json";

/** One secret without its value: what every backend may show. */
export interface SecretMeta {
  name: string;
  description: string;
  tags: string[];
  /** ISO stamps, UTC */
  created: string;
  rotated: string;
  /** the machines the value is sealed to */
  to: string[];
  /** `sink:<id>` and (phase 2) `mcp:<server>#<sha256>` entries */
  allow: string[];
  /** the sinks that map a key to it */
  usedBy: string[];
  /** every sink, MCP server and stack a change to it reaches (phase 2); absent from a backend before it */
  impact?: SecretImpact;
}

/** A secret's reach (phase 2 spec, "Rotation's reach"): what a rotation
 *  writes, and what still uses it when a delete is refused. */
export interface SecretImpact {
  /** each sink that maps it, with the file keys that do */
  sinks: { id: string; machine: string; path: string; keys: string[] }[];
  /** each MCP server it is allowed for, with the machines holding that server's env sink */
  servers: { server: string; hash: string; machines: string[] }[];
  /** the distinct compose projects those sinks restart (phase 3: set on
   *  the sink, or found from its folder by the writer) */
  stacks: string[];
}

/** One sink key as its owner sees it. `waiting`: the owner's key is locked
 *  or the value changed and is not written yet. */
export type SecretKeyState = "same" | "drift" | "missing" | "waiting" | "unknown";

/** A running compose project under /opt/stacks on the mini, as the
 *  canopy-restart key lists it (phase 3) */
export interface SecretStack {
  name: string;
  /** the config files it was started with, in order */
  files: string[];
}

/** one container after a restart */
export interface SecretContainer {
  service: string;
  state: string;
  health: string;
}

export interface SecretRestartResult {
  project: string;
  code: number;
  containers: SecretContainer[];
}

export interface SecretSinkInfo {
  id: string;
  machine: string;
  path: string;
  format: SecretSinkFormat;
  /** file key (dotenv name or dotted JSON path) to secret name */
  keys: Record<string, string>;
  /** per key, filled only by the backend that owns the sink */
  state: Record<string, SecretKeyState>;
  error: string | null;
  /** the compose project set on the sink, or "none"; absent when unset */
  restart?: string;
  /** the project a write restarts, set or found from the folder (writer only; phase 3) */
  stack?: string | null;
  /** the file is this backend's own settings (compose names it): canopy
   *  reads it only when its containers start and the store cannot restart
   *  canopy, so a write reaches canopy at the next `bun run redeploy
   *  --restart`. Writer only; absent elsewhere and from an older writer. */
  backendEnv?: true;
}

/** A value found in a source file, sealed to the mini alone, on its way to
 *  an approval on the mini's page. `sealed` is empty for a source canopy
 *  can only list (a sops file): the approval then carries the value. */
export interface SecretProposalIn {
  from: string;
  source: string;
  key: string;
  sealed: string;
  /** the secret this would update, when it is a "take this value" */
  merges: string | null;
  /** its file has lines the reader could not read (a notes file kept by
   *  hand). On a reader such a file can still be a sink: its canopy writes
   *  around those lines. On the writer it never becomes one. */
  partial?: boolean;
}

export interface SecretProposalInfo {
  id: string;
  from: string;
  source: string;
  key: string;
  /** the name canopy suggests for it */
  suggested: string;
  merges: string | null;
  /** another pending proposal or a secret that holds the same value */
  same: string | null;
  namesOnly: boolean;
  /** its file can become a sink: dotenv or json, and, when it is the writer's own file, inside its sink roots with every line readable */
  sinkable: boolean;
  /** its file is a dotenv file with lines canopy could not read: a sink of it on a reader leaves them as they are, and on the writer there is none; absent from a writer older than the field */
  partial?: boolean;
  /** epoch ms */
  expires: number;
}

export interface SecretPasskeyInfo {
  id: string;
  label: string;
  created: string;
  lastUsed: string | null;
}

export interface SecretAuditEntry {
  at: string;
  action: string;
  name: string | null;
  ok: boolean;
  /** the passkey label that held the session */
  by: string | null;
  detail: string | null;
}

export interface SecretsInfo {
  ok: boolean;
  error: string | null;
  backend: string;
  /** the mini through its service, or a pulled and verified copy */
  role: "writer" | "reader";
  /** the commit this backend reads, short */
  head: string | null;
  /** the commit this backend's last finished sink pass read; a reader's `head` moves before its pass runs. Absent from a backend before it. */
  sinksAt?: string | null;
  /** why the newest commit was refused, when one was */
  refused: string | null;
  /** this machine's age key: open, waiting for its passphrase, or none here */
  lock: "open" | "locked" | "none";
  /** this machine's age recipient while its key is open (reader only); public, so it can be set as a machine key at any time */
  recipient: string | null;
  /** the open key is not the one the store seals to for this machine: a new
   *  key the gate page has not been told of, so nothing opens with it yet
   *  (reader only) */
  keyUnlisted?: true;
  /** this machine's passphrase waits in its keychain, so canopy opens the
   *  key itself at its next start (reader only) */
  kept?: true;
  secrets: SecretMeta[];
  sinks: SecretSinkInfo[];
  proposals: SecretProposalInfo[];
  passkeys: SecretPasskeyInfo[];
  /** the request came with an open passkey session (writer only) */
  session: boolean;
  /** no passkey yet: the service printed a first-passkey code to its log */
  firstPasskey: boolean;
  /** the page where gated actions live */
  gate: string;
  /** commits Forgejo has not taken yet (writer only) */
  unpushed: number;
  /** the compose projects the restart key lists (writer only; phase 3) */
  stacks?: SecretStack[];
  /** why there is no list: the key is not installed, or the host did not answer */
  stacksError?: string | null;
}
