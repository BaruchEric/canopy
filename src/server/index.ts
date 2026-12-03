import { shellFile } from "./shellfile";
import { parseAnswer } from "./answers";
import { ACTIONS, branchLine, branchPrompt, busyWith, splitMembers, type ActionSpec } from "../core/actions";
import { FLOORPLAN_ACTION, floorplanSpec, isUpdate } from "../core/floorplan";
import { FLOORPLAN_PLUGIN, FLOORPLAN_SKILL, FloorplanError, floorplanEnv, floorplanInfo, openFloorplan, readFloorplanStatus, realRoot, stopFloorplan } from "./floorplan";
import { ARCHIFY_ACTION, archifyFolder, archifySpec, isArchifyPick, type ArchifyStart } from "../core/archify";
import { ARCHIFY_PLUGIN, ARCHIFY_SKILL, ArchifyError, archifyEnv, diagramPage, hasOrigin, keepOutOfGit, listDiagrams, removeDiagram } from "./archify";
import { DIAGNOSIS_LANGUAGES, DIAGNOSIS_PAGE, isDiagnosisPick } from "../core/diagnosis";
import { DiagnosisError, diagnosisInfo, diagnosisPage, removeDiagnosis, startDiagnosis } from "./diagnosis";
import { UNDERSTAND_ACTION, graphRun, understandSpec, type UnderstandWait } from "../core/understand";
import * as understand from "./understand";
import { PREFLIGHT_HEADERS, corsHeaders, parseOrigins } from "../core/cors";
import { coordApiHost, Library, libraryCall, libraryOriginAllowed, libraryStateDir, openBind, returnLeg, tailnetHost } from "../core/library";
import { LibrarySync } from "./libsync";
import { Awake, ownCard, workingCount } from "../core/awake";
import { closeIssue, commentIssue, fetchIssue, listLabelledIssues, resolveIssueNote, trustedComments, type GhRun } from "../core/issue";
import { handoffFence, titleOf, workBranchName, type WorkStart } from "../core/work";
import { PreviewProxy, parsePortRange, previewHostOk, previewable, savedSlots, type SlotPair } from "../core/preview";
import { parsePreviewHost, parsePreviewPublic } from "../core/previewPublic";
import { listeningPorts, mayServeHttp, repoOfCwd, treeOfPort, type TreeFolder } from "../core/ports";
import { mkdirSync, existsSync, watch, type FSWatcher } from "node:fs";
import { chmod, lstat, mkdir, readFile, realpath, rename, rm, stat, writeFile } from "node:fs/promises";
import { arch, homedir, hostname } from "node:os";
import { CANOPY_DIR, readBuild, readPkg } from "../core/build";
import { AdviceFiles } from "../core/improvements";
import { adviceMessage } from "../core/retro";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import {
  commit,
  fetchRepo,
  getCommit,
  getDiff,
  getLog,
  getStatus,
  elsewhereDetail,
  isHash,
  pull,
  clearStaleLock,
  dropStaleCopies,
  DropRefused,
  push,
  StaleCopyError,
  stageFile,
  UnknownCommitError,
  type DiffTarget,
} from "../core/git";
import { isFullHash } from "../core/stalecopy";
import { accessFromUrls, githubLogin, listRemotes, ownRemotes, pushAccess } from "../core/access";
import { linkArchived } from "../core/archive";
import { cardsOf, HARNESS_SHARE_MAX, harnessSlot, harnessWeeks } from "../core/harnessshare";
import { linkFavorites, linkHarness } from "../core/favorite";
import { AUTHORED_QUERY, linkPulls, parseAuthoredPulls, parsePullCounts, PULLS_QUERY } from "../core/github";
import {
  HistoryError,
  RING_DAYS,
  historyOverview,
  historySearch,
  historySession,
  historySessions,
  locateHistory,
  openHistoryNote,
} from "../core/history";
import { browseLocal, browseRemote, expandHome, SshError } from "../core/browse";
import { builtinCheck, isBuiltinCheck } from "../core/builtincheck";
import { gatesCheck, gateTools, runCheck, runGate, runScenario } from "../core/check";
import { exec, git, onHost, setSeedGit } from "../core/exec";
import { fleetSkipReason, Flows, isRequestId, type StepExtras } from "../core/flow";
import { applyModes, FLOW_MODES_FILE } from "../core/flowmodes";
import { workflowGraph, type ModesRead } from "../core/flowgraph";
import { unattendedRefusal } from "../core/workflow";
import { INHERITED_ENV, SECRET_ENV, isKeystroke, isTermId, parseTermMessage, Scrollback, shellArgs, startTerm, termPlace, termSize, type TermSession, type TermSize } from "../core/term";
import { attachTmuxTerm, hasSession, history, killSession, listActivity, listSessions, noServer, newSession, paneInfo, paneScreen, paneText, sayTo, sendKeys, sendLine, LINE_END, serverUp, sessionName, setLabel, setPlace, snapshot, tmuxBase } from "../core/tmux";
import { choiceOnScreen, codexAgentListOnScreen, steerWords } from "../core/steer";
import { isPerson, needs } from "../core/callers";
import { cardAsks } from "../core/agentstatus";
import { cardSession, clip, continueLine, countLines, expiredShells, forgetKept, KEEP_EVERY, listKept, lostShells, readKeptHistory, replayCommand, replayFile, restoredBanner, resumeLine as resumeKeptLine, writeKept } from "../core/keep";
import { PASTE_MAX, pasteName, pasteText, savePaste } from "../core/paste";
import { apiBase, ForgeAuthError, linkForgeClones, listForgeRepos, readToken } from "../core/forge";
import { isSshHost, parseLocator, parseSshHosts, shellQuote, tildeQuote, toLocator, TOKEN_REF } from "../core/host";
import { readEvidence } from "../core/evidence";
import { FlowFiles, flowsDir, loadFlowRecords, lockFlows, type FlowsLock } from "../core/flowstore";
import { hasGatewayKey, jev, jevJudge, jevScenario } from "../core/jev";
import { isDefaultAgent, normalizeAgent } from "../core/agent";
import { HARNESS, takesEffort, takesModel, takesProvider, type AgentEnv } from "../core/harness";
import { paneAgent } from "../core/procs";
import { effectiveAgents, hasProfile, isAgentScopeName, isProfileName, launchPick, resolveAgent, normalizePick, normalizeRepoAgent, pickRefusal, repoAgentRefusal } from "../core/route";
import { selfName } from "../core/backends";
import { Incubator, IncubatorError, incubatorWorkflow, type IntakeFile, type NoteSink, type Transcriber } from "../core/incubator";
import { seedOps } from "../core/seed";
import { incubatorDir, SproutFiles } from "../core/sproutstore";
import { LEFTOVER_EVERY, sweepLeftovers } from "../core/leftovers";
import { hearer, transcribeConfig, transcriber } from "../core/transcribe";
import { voiceConfig, voiceMinter, type VoiceMinter } from "../core/voice";
import { liveConfig, liveOpener, type LiveOpener } from "../core/voicelive";
import { DICTATE_MAX, LIVE_OFFER_MAX, dictationName, parseVoiceContext, type Dictation, type VoiceContext, type VoiceInfo } from "../core/voicewire";
import { shipConfig, shipper, type Shipper } from "../core/shipper";
import { seedSource, type SeedSource } from "../core/seedsource";
import { vaultConfig, vaultNotes } from "../core/vault";
import { linkPeers, NO_PUSH, peerUrl } from "../core/peers";
import { currentBranch, fetchPeer, gitSshCommand, type FetchOutcome, hasWork, initRepo, isBusy, isDirty, isLinkedWorktree, PassSeen, resetBlocker, resetTree, snapshotWip, syncAll, syncRepo, takeWip, treeIs } from "../core/peersync";
import { endAgent, MOVE_MAX, MoveError, moveFileList, placeTranscript, rewriteTranscript, transcriptConflict, type PaneDriver } from "../core/move";
import { normalizeLaunch } from "../core/launch";
import { repoSpecState, syncRepo as syncSpec } from "../core/spec";
import { githubRemote, Launcher, LauncherError } from "../core/launcher";
import {
  agentLine,
  availableHarnesses,
  backendCaps,
  hostOpeners,
  isOpenerId,
  LoginHarnesses,
  missingHarness,
  openFile,
  openGroup,
  openIn,
  userShell,
} from "../core/openers";
import { emulatorIdOk, emulatorTarget } from "../core/emulators";
import { localEmulators, openInEmulator } from "../core/emulatord";
import { clientKey, EMULATOR_TIMEOUT, HELPER_PING, HELPER_TIMEOUT, helperRefusal, isLoopback, isLoopbackHost, parseDefaultGateway, parseHelperQuery, parseHelperReply, reachFrom, staleHelpers, type HelperAsk } from "../core/helper";
import { devicesOf, parseStream, type Stream } from "../core/presence";
import { fence } from "../core/pr";
import { mapPool, searchRepo } from "../core/search";
import { FinderError, listDir, listFiles, readRaw, RAW_MAX, safeRel } from "../core/finder";
import { listMentions } from "../core/mentions";
import { inContainer, ProviderSync } from "./providers";
import { cardLoadout, defaultLoadout, defaultsKey, LOADOUT_NAME, loadoutOfEquip, loadoutsView, mergeProviderSettings, planLoadoutStart, type LoadoutStartPlan } from "../core/loadout";
import { mimeOf } from "../core/filekind";
import { readActivity } from "../core/activity";
import { agentSessions, hasAgentSession, isSessionId, newestTranscript, resumeLine, transcriptFile } from "../core/sessions";
import { BUNDLED_DIR, findWorkflow, loadWorkflows, readFlowModes } from "../core/workflows";
import {
  launchSource,
  refreshRepo,
  repoRel,
  scanSource,
  type ScanOptions,
} from "../core/scan";
import {
  addSource,
  agentFor,
  agentRouteFor,
  claudeRouteFor,
  agentRoutes,
  configDir,
  launchFor,
  loadConfig,
  providerFile,
  warmFor,
  setWarm,
  rememberRoot,
  removeSource,
  removeWorkspace,
  setArchived,
  setFavorite,
  seedHarnessList,
  setHarness,
  setAwake,
  setKeepShells,
  setLaunch,
  setProfile,
  setRepoAgent,
  setRepoAll,
  setRole,
  setAgentScope,
  setWorkspaceLook,
  upsertWorkspace,
  setCapacitySettings,
  providersDir,
} from "../core/store";
import { RememberedRules, scopeOf } from "../core/remember";
import { repoHolding, sessionAsk, sessionRemember, sessionRule } from "../core/sessionrules";
import { BRANCH_RUNS_PER_REPO, BranchCapError, QUIET_WAIT, Runner, SteerError, UnknownRunError, type BranchStart, type StartExtras } from "../core/runner";
import { cleanName } from "../core/runname";
import { sideRefusal } from "../core/sidequestion";
import { makeNamer } from "../core/runnamer";
import { areKin, RUN_CHILD_ACTIONS } from "../core/runtools";
import { canopyMcpCommand, flowToolsId, mcpConfigPath, removeMcpConfig, removeRunSettings, runConfigLaunch, settingsPath, sweepMcpConfigs, toolsBrief, writeMcpConfig, writeRunSettings } from "./runtools";
import { NotWaitingError, type RunDriver } from "../core/driver";
import { ANSWERS_FILE, INPUT_FILE_MAX, INPUT_TOTAL_MAX, inputType, isSeedRepoId, SEED_AGENT_REFUSAL, SEEDS_DIR, STAGE_WORKFLOWS, withStoredAnswers } from "../core/sprout";
import { SeedMirrors } from "../core/seedmirror";
import { sweepCodexTrust } from "../core/codextrust";
import { seedBusy, seedBusyFor, seedHeld, seedRootsNow, setSeedBusy, setSeedRoots } from "../core/seedgit";
import { suggestMessage } from "../core/suggest";
import {
  HISTORY_WINDOWS,
  LAUNCH_SOURCE,
  effectivePrimary,
  isAgentRole,
  isHarness,
  isRunAction,
  isWsColor,
  type AgentLayer,
  type AgentSettings,
  type AgentTable,
  type BranchTreeState,
  type CanopyConfig,
  type Harness,
  type HeldStart,
  type KitMcpEntry,
  type Priority,
  type MoveCheck,
  type MoveOut,
  type MoveFile,
  type MovePlan,
  type ClientInfo,
  type Device,
  type FlowChoice,
  type Flow,
  type FlowStep,
  type RunEquip,
  type Ask,
  type HelperInfo,
  type GrepRepoResult,
  type HistoryOverview,
  type HistoryWindow,
  type KeptShell,
  type ListeningPort,
  type PortsResult,
  type PreviewSlot,
  type Peer,
  type PeerBranch,
  type PeerSeen,
  type PeerState,
  type PendingPair,
  type PullCount,
  type Repo,
  type SpecHalf,
  type RunAction,
  type Run,
  type SweptChat,
  type LandEntry,
  type LandingRun,
  type WorkspaceScope,
  type ScanResult,
  type ServerEvent,
  type ShellPlace,
  type Source,
  type SourceInput,
  type Workflow,
  type WorkflowEntry,
  type SourceState,
  type TermInfo,
  type Workspace,
  type WsColor,
  TERM_GONE,
  type TaskTree,
} from "../core/types";
import type { About, AdviceAccepted, AgentEffort, Emulator, EmulatorOpened, AdviceEntry, CoordTask, RunCardAction, IncubatorStages, Loadout, LoadoutDefault, LoadoutsInfo, RepoStatus, Sprout } from "../core/types";
import { AWAKE_MODES, EMULATOR_KINDS, cleanLabel, isFlowActive, isLiveAgent, isRunActive, LIVE_AGENT_STATES, NO_LOADOUT, statusFingerprint } from "../core/types";
import { holdQuiet, type QuietHold, seedGitThrough, StageClient } from "../core/stageclient";
import { COORD_LOGIN, loginRefusal, loginRefusedHint, loginWord, probeRefusal, probeWord, STAGE_AWAY, STAGES_LOGIN, type LoginSite } from "../core/stagewire";
import { DEFAULT_IGNORE } from "../core/scan";
import { ChanHub, PUT_MAX } from "./tailchan";
import { PULSE_EVERY, PulseHub } from "./pulse";
import { RegistryHub } from "./registry";
import { AskHub } from "./asks";
import { PushHub } from "./push";
import { BODY_MAX as INTAKE_BODY_MAX, IncubatorHub, canopyRepoOf } from "./incubator";
import { ScreenLayouts } from "./layouts";
import { SCAN_EVERY, type AgentProc } from "../core/agentscan";
import { TaskHub } from "./tasks";
import { RangerHub, realTmux, type RangerTimings, type RangerTmux } from "./ranger";
import { StallHub } from "./stalls";
import { SweepHub } from "./sweep";
import type { PlanInputs, ShellFacts } from "../core/sweep";
import { HealthHub, rangerResult, streamResult } from "./health";
import { HealthRecords } from "./healthstore";
import { antigravityUsageReader, CapacityHub, capacityFile, claudeRateLimitsFile, claudeStatusUsageReader, codexUsageReader } from "./capacity";
import { CapacityHeldError, holdWords, parsePriority } from "../core/capacity";
import { CollisionHub } from "./collisions";
import { KitHub, kitPath } from "./kit";
import { LandingHub } from "./landing";
import { WarmPool, type Take } from "./warm";
import { BranchTrees } from "./branchtrees";
import { isCanopyStack, realCompose } from "./stacks";
import { treesRoot, treesSource } from "../core/branchtrees";
import { isTreeCard, runsInTrees, TREES_SOURCE } from "../core/treewords";
import { treesAtWork } from "../core/treework";
import { GroupHub } from "./groups";
import { GROUP_MAX, memberProfiles, type RunGroup } from "../core/group";
import { Scenarios, scenariosRoot } from "./scenarios";
import { PrHub, type PrDeps } from "./prs";
import { TriggerError, TriggerHub, type StartOutcome } from "./triggers";
import { CoordinatorHub, type ChildResume, type RunStart } from "./coordinator";
import { dropGoalFiles, goalFileList, goalFilesDir, liveGoalIds, pruneGoalFiles, readGoalFiles, writeGoalFiles, type GoalFile } from "./goalfiles";
import { cardFilesLine, coordWorkflows, GOAL_LIMITS, goalAnchor, goalFileNames, goalRepoLine, goalTopLine, isGoalAnchor, isRunCard, treeBusyWords, treeMakingWords, treeStep, withStandingRules, type ChildBranch } from "../core/coordinator";
import { WorkHub } from "./work";
import { NotesHub } from "./notes";
import { PeopleHub } from "./people";
import { scopeCut, scopeRefusal, viewOf, type Scope, type ScopeDeps } from "./scope";
import { scopeEvent } from "../core/scope";
import { actor, asActor, type Actor } from "./actor";
import { activityWords, OWNER_ID } from "../core/people";
import { bodyUpTo } from "./body";
import { ClipsHub } from "./clips";
import { DiskRunLogger, closeOpen, dropKept, listKept as listKeptRuns, pruneKept, readKeptRun, readWire, runsDir, RUN_ID, type RunLogger } from "../core/runlog";
import { exportRun } from "../core/export";
import { redactLine } from "../core/redact";
import { redactReplay, replayWire } from "../core/wirereplay";
import { cutTranscript, placeCut, readTranscript, removeCut, transcriptPaths } from "../core/forkcut";
import { handoffBrief, stepWords } from "../core/handoff";
import type { ForkHow, RunFork, RunStep } from "../core/types";
import { sentBack } from "../core/landing";
import { PRIVATE_ENV, TRIGGER_ENV_PREFIX, takeTriggerSecrets } from "../core/envnames";
import { incomingFromIssueView, opensPr, triggerPlan, workflowPlan, type TriggerEvent, type TriggerRule } from "../core/trigger";
import { parseRemote } from "../core/remote";
import { forgejoClose, forgejoComment, forgejoListIssues, forgejoReadIssue } from "./forgejo";
import { authRoute, CallerBook, callerOf, CallerGate, callersMode, coordinatorRefusal, coordPort, loopbackAuthWanted, loopbackBypass, type Caller } from "./callers";
import { getPeers, PeerError, postPeersSync, postRepoPeer, queuePass, withPeering, type PeerDeps } from "./peers";
import { BRANCH_BUSY, PR_HELD, entryRefusal, fixPrompt, followupRefusal, landWord, pickupRefusal } from "../core/landing";
import { GATES_CHECK, readGates } from "../core/gates";
import { goingOf } from "../core/going";
import { addRunTree, defaultBranch, pushRemote, removeRunTree, repoAtPath, revOf, runTreeDir } from "../core/worktree";
import { RepoHealth } from "./repohealth";
import { createSecretsHub, type SecretsHub } from "./secrets";
import { HEALTH_FILE } from "../core/repohealth";
import type { ProbeResult } from "../core/health";
import type { TaskTimings } from "../core/tasks";
import { shellHandle } from "../core/tailchan";
import { loadChanConfig, type ChanConfig } from "../core/chan";
import type { ServerWebSocket } from "bun";
import { saneSeconds, type CostEntry, type CostReport } from "../core/costs";
import { RunCosts, appendCost, hostOf, loadPrices, readCosts, servedRows, sessionSeen, sinceDays } from "../core/costledger";

/** One scanned folder as the server runs it: the source, its watcher when
 *  it is local, and the guard against rescanning for the same new .git. */
interface SourceRuntime {
  src: SourceState;
  watcher: FSWatcher | null;
  /** .git locations already rescanned for; stops repos that the scan cannot
   *  reach (deeper than maxDepth) from triggering a rescan on every write */
  probed: Set<string>;
  /** a scan of this source in flight, so callers share it */
  scanning: Promise<void> | null;
  /** why its watcher could not start or stopped, for health */
  watchError: string | null;
}

interface ServerState {
  /** the launch root */
  root: string;
  /** the line start=agent types into a new shell, for the settings its
   *  route resolved to and what its commands are to see */
  agentLine: (repo: Repo, agent: AgentSettings, env: AgentEnv) => Promise<string>;
  /** the agent harnesses this backend offers, looked up on each call so one
   *  installed while canopy runs is seen at the next scan: on this
   *  process's PATH, or found by the user's login shell */
  harnesses: () => Harness[];
  /** whether a harness is known to be missing here, the login shell asked
   *  again first when its last answer said so; false while that shell has
   *  not answered, so a start is refused only on an answer */
  harnessMissing: (h: Harness) => Promise<boolean>;
  /** which canopy this is, read once at start */
  about: About;
  /** mints a voice conversation's client secret; null with no CANOPY_VOICE_KEY */
  voice: VoiceMinter | null;
  /** takes a page's WebRTC offer to GPT-Live; null with no CANOPY_LIVE_KEY */
  live: LiveOpener | null;
  /** the speech model a field's mic sends its clip to (CANOPY_TRANSCRIBE_URL's,
   *  the incubator's own); null with none */
  dictate: Transcriber | null;
  /** who and what the field's mic transcribes with, for the cost ledger */
  speech: { provider: string; model: string } | null;
  /** the cost ledger's run half: a row per reply that spent something */
  costs: RunCosts;
  /** appends one row to the cost ledger; a failed write is logged, never thrown */
  recordCost: (e: CostEntry) => void;
  /** why no coordinator may start here though its runner is set up: canopy
   *  not enforcing caller tokens, or the coordinator's own listener not up
   *  (`coordinatorRefusal`); null when one may */
  coordRefusal: () => string | null;
  /** every source, the launch root first */
  sources: SourceRuntime[];
  /** all sources' repos in one tree, rebuilt after any source scan */
  result: ScanResult;
  /** directory names the scan and the watcher both skip */
  ignore: string[];
  /** GitHub identity: undefined = not asked yet, null = gh gave none (asked
   *  again every activity pass, see `retryLogin`) */
  login?: string | null;
  /** push permission memo, keyed "owner/name" — see core/access */
  access: Map<string, boolean | null>;
  clients: Set<ReadableStreamDefaultController<Uint8Array>>;
  /** what each event stream said about its browser, for the streams that
   *  said anything; `devicesOf` folds them into the devices list */
  streams: Map<ReadableStreamDefaultController<Uint8Array>, Stream>;
  /** the caller each event stream was opened as, by id, for the streams a
   *  known caller holds: one dropped (a revoke, a shell ending) loses its
   *  streams as it loses its sockets */
  streamCallers: Map<ReadableStreamDefaultController<Uint8Array>, string>;
  /** the helpers dialled in, by name; a browser opens through the one it
   *  picked (or adopted by address, see `clientCaps` in core/client) */
  helpers: Map<string, Helper>;
  /** the address a browser has when docker's proxy is what delivered it:
   *  the container's default gateway, null off Linux */
  gateway: string | null;
  timers: Map<string, ReturnType<typeof setTimeout>>;
  /** Claude Code jobs, one live session per repo at most */
  runner: Runner;
  runlog: DiskRunLogger;
  /** Refuses shared transcript reads before owner recovery and current privacy are ready. */
  readyRunlog(): Promise<void>;
  /** the rules an allow said to remember, answering runs' permissions */
  remembered: RememberedRules;
  /** workflow runs, step by step, over the runner's jobs */
  flows: Flows;
  /** claude-history overviews, keyed by requested day count */
  history: Map<number, HistoryCache>;
  /** one overview per day count being built, shared by concurrent callers */
  historyPending: Map<number, Promise<HistoryCache>>;
  /** the shells behind browser terminals, by the id the browser gave each;
   *  a shell outlives its socket, and the server too when tmux holds it */
  terms: Map<string, LiveTerm>;
  /** the argv front for canopy's tmux server, or null for plain ptys (no
   *  tmux on PATH, or CANOPY_TMUX=0), which end with the server */
  tmux: string[] | null;
  /** installed releases, pull request builds and launched processes */
  launcher: Launcher;
  /** tailchan: the routes, the stream as the UI's handle, canopy's posts */
  chan: ChanHub;
  /** a repo's named processes on tmux (server/tasks) */
  tasks: TaskHub;
  /** the ranger, canopy's always-on agent: one claude session of its own on tmux (server/ranger) */
  ranger: RangerHub;
  /** what is broken here and what canopy is fixing (server/health) */
  health: HealthHub;
  /** the usage windows, remembered plan hits and settings (server/capacity) */
  capacity: CapacityHub;
  /** the kit: shared skills for every agent (server/kit) */
  kit: KitHub;
  /** branch runs and the landing queue (server/landing) */
  landing: LandingHub;
  warm: WarmPool;
  /** the worktrees kept by hand, one per branch (server/branchtrees) */
  trees: BranchTrees;
  groups: GroupHub;
  /** serial branch preflights/fanout for each repo */
  branchStarts: Map<string, Promise<void>>;
  /** branch origins a follow-up, a trigger event's resume, a landing
   *  "fix it" or a card's resume after the limit is starting a run on,
   *  from the check that let it through until the runner holds the run
   *  (`startingOn`) */
  branchStarting: Set<string>;
  /** live file overlaps; warnings only, never a hold */
  collisions: CollisionHub;
  /** the holdout scenario sets and a pass on demand (server/scenarios) */
  scenarios: Scenarios;
  /** the PRs branch runs opened and the watch on them (server/prs) */
  prs: PrHub;
  /** what went idle, offered for closing, and the close (server/sweep) */
  sweep: SweepHub;
  /** the Library's entries pulled from the other backends and merged (server/libsync) */
  librarySync: LibrarySync;
  /** outside events (Sentry, Linear) that start branch runs, and what became of each (server/triggers) */
  triggers: TriggerHub;
  /** the stall watchdog: wraps up, stops and resumes quiet jobs (server/stalls) */
  stalls: StallHub;
  /** a coordinator's cards, start these and the notes back into its chat (server/coordinator) */
  coordinator: CoordinatorHub;
  /** the branch runs' ledger: an item per branch and the lines on it (server/work) */
  work: WorkHub;
  /** quick notes and reminders, and the delivery of a reminder that came due (server/notes, FR-020) */
  notes: NotesHub;
  /** the clipboard: every copy the pages, shells and CLI send, kept to be taken again (server/clips, FR-054) */
  clips: ClipsHub;
  /** the tokens this backend knows and the pairing that hands them out (server/callers) */
  callers: CallerBook;
  /** the caller check at the top of route(), and what it refused */
  gate: CallerGate;
  /** who is on this backend, their roles and teams, where each is and who did what (server/people, FR-074) */
  people: PeopleHub;
  /** every open shell and helper socket that came with a caller, so a
   *  dropped caller's sockets close at once rather than outliving its token */
  callerSockets: Set<ServerWebSocket<Socket>>;
  /** the Secrets view: the relay to the secrets service on the mini, the verified copy elsewhere */
  secrets: SecretsHub;
  /** the checks repos declare, kept in the health hub (server/repohealth) */
  repoHealth: RepoHealth;
  /** a sync of the repos' checks waiting on a burst of rescans */
  repoHealthTimer?: ReturnType<typeof setTimeout>;
  /** open pull request counts by GitHub slug, from the last activity pass */
  pulls: Map<string, PullCount>;
  /** the paths of the repos archived in canopy, kept in step with the
   *  config so a rebuild, which cannot wait on a read, can mark them */
  archived: Set<string>;
  /** the paths of the repos starred in canopy, kept the same way */
  favorites: Set<string>;
  /** the paths of the repos marked as the harness, kept in step with config */
  harness: Set<string>;
  /** the names of each repo's own remotes, by path, settled once per repo:
   *  what the background fetch pulls and where a tip may come from */
  own: Map<string, string[]>;
  /** the peer list `own` was last filtered against, from the last
   *  whole-tree pass's own settings read; a change (a peer added, removed
   *  or renamed) clears `own` so a same-named remote is judged again.
   *  ownRemotesOf reads only this, never the disk, so a peer change is
   *  noticed the next time a pass runs rather than the next time a repo's
   *  own-remotes memo happens to miss (which, once every repo is warm,
   *  might be never). */
  peerNamesSeen: Peer[];
  /** peer sync outcomes by repo id, from the last whole-tree pass or a
   *  per-repo action; what `linkPeers` attaches to each repo as `.peers` */
  peerStates: Map<string, PeerState>;
  /** each peer's reachability from the last whole-tree pass */
  peerSeen: PeerSeen[];
  /** per repo id, the branch+peer pairs already reported diverged, so the
   *  notice fires once for each divergence */
  divergedSeen: Map<string, Set<string>>;
  /** repo paths whose peer remotes were set up (a non-dry initRepo) this
   *  process, so a restart or a dry-to-on flip sets them up again */
  inited: Set<string>;
  /** the current occupant of the peering queue (a whole-tree pass, or a
   *  route action), whichever is running or next in line; see withPeering
   *  in server/peers */
  peering: Promise<void> | null;
  /** shells a move has in hand, by term id, from the moment move/out
   *  takes one until the move finishes or is undone */
  moving: Map<string, MoveRecord>;
  /** movein calls under way, by the term id they start: a retry that
   *  arrives while the first still runs waits for it and answers the same */
  moveLoads: Map<string, { repoId: string; done: Promise<TermInfo> }>;
  /** the whole-tree pass currently pending (queued or running), if any: a
   *  second refreshPeers call while this is set joins it instead of
   *  queueing a duplicate pass behind it */
  pendingPass: Promise<void> | null;
  /** canopy's mirror of each seed, which the peer gate serves in its place
   *  (seedmirror.ts, amendment 4) */
  mirrors: SeedMirrors;
  /** whether seeds stay out of the peer pass, the peer routes, the
   *  background fetch and the clone of what a peer has: on an isolated
   *  backend, where canopy runs no git in a seed */
  seedsStayHome: boolean;
  /** an activity pass under way, so the timer never stacks a second one */
  activity: Promise<void> | null;
  /** the shells a machine going down left behind, the ones no live session
   *  answers for; what the browser is offered to restore */
  kept: KeptShell[];
  /** a snapshot pass under way, so the timer never stacks a second one */
  keeping: Promise<void> | null;
  /** the in-app browser's preview ports; null when previews are off */
  preview: PreviewProxy | null;
  /** the agent registry: this machine's scan posted to the broker, and the
   *  broker's cards followed for `/api/registry` */
  registry: RegistryHub;
  /** what this backend reads in its own live agents' transcripts:
   *  background work, a long tool call, a stall (server/pulse.ts) */
  pulse: PulseHub;
  /** keep awake: the hold on this machine's idle sleep (core/awake) */
  awake: Awake;
  /** asks for a human: the broker's open asks followed for the inbox,
   *  answers, presence and guards through the answer token */
  asks: AskHub;
  /** web push to Eric's browsers when no page is open (server/push, FR-042) */
  push: PushHub;
  /** new projects carried from an idea through clarify and on (core/incubator.ts) */
  incubator: IncubatorHub;
  /** re-read stage routes, then reconsider the login hold and queued projects */
  refreshStageRouting: () => Promise<void>;
  /** the screen layout profiles the pages keep here (`/api/layouts`) */
  layouts: ScreenLayouts;
  /** the name this backend goes by (`selfName`), read at start; what a
   *  shell's `CANOPY_BACKEND` says */
  backendName: string;
  /** where a shell on this machine reaches this server, `CANOPY_API`; null
   *  until the server listens */
  apiUrl: string | null;
}

/** One shell the server holds and the sockets on it. On a plain pty the
 *  one session is shared and its output kept for the next socket; on tmux
 *  the shell is a session there and every socket runs a client of its own
 *  (`TermSocket.client`), so `pty` is null. */
/** A move in hand on this machine: "stopping" while move/out waits on the
 *  agent (which may still run), "stopped" once the agent quit but before
 *  its work was saved (or after the save failed), "saved" once the
 *  snapshot is written and the target may load it. `move` is the id the
 *  page named the move by; every later call must name it again. */
type MoveRecord = { stage: "stopping"; move: string } | { stage: "stopped" | "saved"; move: string; out: MoveOut };

/** what the target's load is told: the source's answer less the move id,
 *  which only the source checks */
type MoveMeta = Omit<MoveOut, "move">;

interface LiveTerm {
  info: TermInfo;
  pty: { session: TermSession; scrollback: Scrollback } | null;
  sockets: Set<ServerWebSocket<TermSocket>>;
  /** set once DELETE has asked tmux to end it, so a client's exit is told apart from the shell's own */
  ending?: boolean;
  /** set once the sweep's end has written its record, so a client's exit,
   *  which forgets an ended shell's record, leaves this one */
  kept?: boolean;
  /** the sweep's end while it runs, true once it kept and ended the shell:
   *  a plain end that comes meanwhile waits for it, so the record it forgets
   *  is never written back after */
  keepEnd?: Promise<"ended" | "in use" | "unkept">;
  /** when a browser last typed into it (a keystroke frame, not a
   *  terminal's own reply), for `/api/terms/watched` */
  lastInput?: number;
}

/** how long after a keystroke a shell counts as watched: its agent's asks
 *  stay at the terminal someone is at */
export const WATCH_SPAN = 2 * 60_000;

/** what a terminal websocket carries from the upgrade to its handlers */
interface TermSocket {
  repo: Repo;
  /** where the shell lands: the repo's locator, or one of its kept
   *  worktrees' folders (FR-051) */
  path: string;
  /** the kept worktree the shell is in, for its environment; null at the checkout */
  tree: { slug: string; port: number | null } | null;
  /** the browser's name for the shell */
  id: string;
  place: ShellPlace;
  /** only rejoin a held shell; a name the server does not hold is gone */
  attach: boolean;
  /** type the agent's line in once, if this socket starts the shell: the
   *  settings the shell route resolved to, with the launch pick applied */
  start: AgentSettings | null;
  /** why a start cannot go ahead (its harness is not here), said by
   *  closing the socket before any shell starts */
  refused: string | null;
  /** the first message for the agent, its argument on that line; empty for none */
  prompt: string;
  /** the name the tab gave the shell by hand, kept on it if this socket
   *  starts it; empty for none */
  label: string;
  cols: number;
  rows: number;
  /** the device this socket belongs to, by its stream's id, for `viewers` */
  device: string | null;
  /** who opened it, by token or ticket; null when nothing is enforced and none came */
  caller: Caller | null;
  live?: LiveTerm;
  /** on tmux, this socket's own client on the session */
  client?: TermSession;
  /** what arrived while the shell was still starting, sent once it is up */
  pending?: (string | Uint8Array)[];
}

/** a helper on its websocket: what it registered and the intents it has
 *  not answered yet, by id */
interface Helper {
  info: HelperInfo;
  ws: ServerWebSocket<Socket>;
  pending: Map<number, { resolve: (note?: string) => void; reject: (e: Error) => void; timer: ReturnType<typeof setTimeout> }>;
  next: number;
  /** when this end last heard from the helper, a pong included */
  seen: number;
}

/** what a helper websocket carries: its registration (the address it
 *  dialled from is in it); `kind` tells the two socket kinds apart */
interface HelperSocket {
  kind: "helper";
  info: HelperInfo;
  /** who dialled in, by token or ticket; null when nothing is enforced and none came */
  caller: Caller | null;
}

type Socket = (TermSocket & { kind: "term" }) | HelperSocket;

/** what a headless backend answers when asked to run a desktop opener or the
 *  launcher: they are macOS GUI commands, so a container cannot do them, and
 *  the client's own machine is where such a thing belongs */
const NO_DESKTOP = "this canopy backend has no desktop; openers run on your own machine";

/** what the open routes answer when the browser named no attached helper and
 *  is not on a Mac that runs canopy */
const NO_HELPER = "no canopy helper is attached for this browser; run `canopy helper` on your machine and pick it in settings";
/** a shell's screen shows a choice, which typed words and an Enter would answer */
const CHOICE_WAITING = "its screen shows a choice waiting: answer that in its shell or the inbox, where an answer is a deliberate act";

/** What the backend knows about a browser at `key`: its address, whether
 *  it is on this machine (`here`, see `onThisMachine`) with a desktop of its
 *  own, and whether it is the address docker's proxy hands a container for
 *  every client. */
function clientInfo(state: ServerState, key: string, here: boolean): ClientInfo {
  const local = here && hostOpeners();
  // a test server lists nothing: simctl would run behind every test
  const emulators = local && process.env["NODE_ENV"] !== "test" ? hostEmulators() : null;
  return { address: key, local, shared: key === state.gateway, ...(emulators ? { emulators } : {}) };
}

/** This Mac's own simulators and emulators, for a browser on it (FR-050):
 *  the last listing, read again in the background once it is a minute old,
 *  since simctl can take seconds and /api/client answers at once. */
let hostDevices: { list: Emulator[]; at: number; reading: boolean } = { list: [], at: 0, reading: false };
function hostEmulators(now = Date.now()): Emulator[] {
  if (!hostDevices.reading && now - hostDevices.at > 60_000) {
    hostDevices = { ...hostDevices, reading: true };
    void localEmulators()
      .then((list) => (hostDevices = { list, at: Date.now(), reading: false }))
      .catch(() => (hostDevices = { ...hostDevices, at: Date.now(), reading: false }));
  }
  return hostDevices.list;
}

/** Whether a request comes from a browser on this machine: from loopback,
 *  for a loopback name. A tunnel or reverse proxy on this Mac connects from
 *  loopback too, but for a browser that asked for its public name from
 *  somewhere else, and an opener clicked there must not open here. */
const onThisMachine = (key: string, url: URL): boolean => isLoopback(key) && isLoopbackHost(url.hostname);

/** The container's default gateway on Linux, null elsewhere or when the
 *  route table cannot be read: a published-port connection through docker's
 *  userland proxy reaches the container from that address. */
async function defaultGateway(): Promise<string | null> {
  if (process.platform !== "linux") return null;
  try {
    return parseDefaultGateway(await readFile("/proc/net/route", "utf8"));
  } catch {
    return null;
  }
}

const helperList = (state: ServerState): HelperInfo[] => [...state.helpers.values()].map((h) => h.info);

/** the helper list to every stream, on any attach or detach */
function tellHelpers(state: ServerState): void {
  broadcast(state, { type: "helpers", helpers: helperList(state) });
}

/** one intent to the helper `name`, settled by its reply or the timeout;
 *  a success may carry the helper's note */
function askHelper(state: ServerState, name: string, intent: HelperAsk, timeout = HELPER_TIMEOUT): Promise<string | undefined> {
  const helper = state.helpers.get(name);
  if (!helper) return Promise.reject(new HttpError(400, NO_HELPER));
  const refused = helperRefusal(helper.info, intent);
  if (refused) return Promise.reject(new HttpError(400, refused));
  const id = helper.next++;
  return new Promise<string | undefined>((resolve, reject) => {
    const timer = setTimeout(() => {
      helper.pending.delete(id);
      reject(new HttpError(504, `the helper ${helper.info.name} did not answer in time`));
    }, timeout);
    helper.pending.set(id, { resolve, reject, timer });
    helper.ws.send(JSON.stringify({ id, ...intent }));
  });
}

/** a helper's reply lands on the intent it names */
function helperReplied(state: ServerState, name: string, text: string): void {
  const helper = state.helpers.get(name);
  const reply = parseHelperReply(text);
  if (!helper || !reply) return;
  const p = helper.pending.get(reply.id);
  if (!p) return;
  helper.pending.delete(reply.id);
  clearTimeout(p.timer);
  if ("ok" in reply) p.resolve(reply.note);
  else p.reject(new HttpError(502, `${helper.info.name}: ${reply.error}`));
}

/** the helper `name` goes: its waiting intents fail, every stream hears */
function dropHelper(state: ServerState, name: string, ws: ServerWebSocket<Socket>): void {
  const helper = state.helpers.get(name);
  if (!helper || helper.ws !== ws) return;
  state.helpers.delete(name);
  for (const p of helper.pending.values()) {
    clearTimeout(p.timer);
    p.reject(new HttpError(502, `the helper ${helper.info.name} went away`));
  }
  tellHelpers(state);
}

/** anything from a helper, a pong included, says its machine is still there */
function helperSeen(state: ServerState, name: string, ws: ServerWebSocket<Socket>): void {
  const helper = state.helpers.get(name);
  if (helper && helper.ws === ws) helper.seen = Date.now();
}

/** Ping every helper and drop the ones that have not answered inside the
 *  deadline. A client that dies with its machine sends no close frame, so
 *  without this its entry would sit in the list for good: the browser would
 *  keep offering a helper that is not there and every open through it would
 *  wait out `HELPER_TIMEOUT` before failing. */
function sweepHelpers(state: ServerState): void {
  const peers = [...state.helpers.values()].map((h) => ({ name: h.info.name, seen: h.seen }));
  for (const name of staleHelpers(peers, Date.now())) {
    const helper = state.helpers.get(name);
    if (!helper) continue;
    helper.ws.close(1001, "no answer from this helper");
    dropHelper(state, name, helper.ws);
  }
  for (const h of state.helpers.values()) if (h.ws.readyState === WebSocket.OPEN) h.ws.ping();
}

/** Where a click lands: on the helper the browser named (`helper` in the
 *  body, its pick or the one it adopted), on the backend's own desktop for
 *  a browser on a Mac that runs it, or nowhere (400 saying what is
 *  missing). A helper elsewhere reaches the backend's repos over ssh
 *  through `CANOPY_SSH_HOST`, so a local path is rewritten to that locator
 *  on the way; a helper on this machine takes the path as it is, and a
 *  repo already elsewhere keeps its own. */
type OpenVia = { via: "backend" } | { via: "helper"; name: string };

function openVia(state: ServerState, here: boolean, helper: unknown): OpenVia {
  if (typeof helper === "string" && helper !== "") {
    if (state.helpers.has(helper)) return { via: "helper", name: helper };
    throw new HttpError(400, `the helper ${helper} is not attached; ${NO_HELPER}`);
  }
  if (here && hostOpeners()) return { via: "backend" };
  // Attached helpers are not picked for a browser automatically when the
  // proxy hides its address, so name them: the fix is one pick in settings.
  const names = [...state.helpers.keys()];
  const missing = names.length > 0
    ? `this browser has not picked a helper; pick ${names.join(" or ")} under desktop openers in settings`
    : NO_HELPER;
  throw new HttpError(400, hostOpeners() ? missing : `${NO_DESKTOP}; ${missing}`);
}

/** the path the helper `name` is handed for a repo at `path` here */
function helperPath(state: ServerState, name: string, path: string): string {
  const r = reachFrom(path, process.env.CANOPY_SSH_HOST || null, state.helpers.get(name)?.info.local === true);
  if (typeof r === "string") return r;
  throw new HttpError(400, r.error);
}

/** what a socket's keystrokes and resizes go to */
const sessionOf = (ws: ServerWebSocket<TermSocket>): TermSession | undefined => ws.data.client ?? ws.data.live?.pty?.session;

/** one frame from the browser to the shell: keystrokes, or a resize */
function relay(session: TermSession, msg: string | Uint8Array) {
  if (typeof msg === "string") {
    const m = parseTermMessage(msg);
    if (m?.kind === "resize") session.resize(m.size);
    return;
  }
  session.write(msg);
}

/** Every shell, as the browser reads the list. On tmux the sessions there
 *  are the truth (another canopy on the same config dir may have made or
 *  ended one), so the map is brought in line with them first. */
async function listTerms(state: ServerState): Promise<TermInfo[]> {
  if (state.tmux) {
    const seen = new Set<string>();
    for (const s of await listSessions(state.tmux)) {
      seen.add(s.id);
      if (state.terms.has(s.id)) continue;
      state.terms.set(s.id, {
        info: { id: s.id, repoId: s.repoId, path: s.path, place: s.place, attached: false, viewers: [], startedAt: s.createdAt, ...(s.handle ? { handle: s.handle } : {}), ...(s.task ? { task: s.task } : {}), ...(s.label ? { label: s.label } : {}) },
        pty: null,
        sockets: new Set(),
      });
    }
    // deleting the current entry while iterating a Map is defined behaviour;
    // the ranger's session has no repo, so the list never names it, and the
    // ranger's hub is what holds and drops it
    for (const [id, t] of state.terms) {
      if (seen.has(id) || t.info.ranger) continue;
      state.terms.delete(id);
      dropTermToken(state, id);
      state.moving.delete(id);
    }
  }
  return [...state.terms.values()].filter((t) => !t.info.task && !t.info.ranger).map((t) => termInfo(state, t));
}

/** Ends a shell by id; false when there is none. On a pty the exit hook
 *  drops it; on tmux the session is killed and its clients follow.
 *
 *  With `keep` (the sweep's end) the shell's history is written out first,
 *  as a swept record, whatever `keepShells` says, and the record stays to be
 *  restored. Only a shell this server holds on tmux can be kept, and when
 *  the snapshot fails nothing is killed and the answer is false: ending it
 *  then would lose what it had. */
async function endTerm(state: ServerState, id: string, opts: { keep?: true } = {}): Promise<boolean> {
  const live = state.terms.get(id);
  if (!state.tmux) {
    if (opts.keep || !live?.pty) return false;
    live.pty.session.close();
    return true;
  }
  if (opts.keep) return (await sweepShell(state, id)) === "ended";
  const sweeping = live?.keepEnd;
  if (sweeping) {
    // The sweep is keeping it: wait that out rather than kill the shell
    // under its snapshot, or forget a record its write then puts back.
    // Once it has kept and ended the shell, this end forgets the record,
    // since the user asked for the shell gone; if it kept nothing, the
    // shell is still running and this end goes on as any other.
    if ((await sweeping) === "ended") {
      await forgetKept(id);
      await refreshKept(state);
      tellTerms(state);
      return true;
    }
    if (live.ending) return false;
  }
  if (!live && !(await hasSession(state.tmux, id))) return false;
  if (live) live.ending = true;
  await dropShell(state, state.tmux, id);
  // a snapshot pass that had this shell in hand may still be writing its
  // record; forgetting after it is done is what makes the forget stick
  await state.keeping;
  await forgetKept(id);
  tellTerms(state);
  return true;
}

/** How the sweep's end of a shell went: kept and ended; typed into while it
 *  was being kept, so left running; or not kept (none held, ending already,
 *  or the record could not be written), so left as it was. */
type SweepEnd = "ended" | "in use" | "unkept";

/** The sweep's end of a shell (`endTerm` with `keep`, and the hub's).
 *  `seen` is the last keystroke the hub's plan saw for it (0 for none): a
 *  keystroke after it, even one that landed while the facts were read or
 *  the plan made, is someone back at it. With no plan (`endTerm`), only a
 *  keystroke from this call on counts. */
async function sweepShell(state: ServerState, id: string, seen?: number): Promise<SweepEnd> {
  const live = state.terms.get(id);
  // ending already, under some other end that forgets the record
  if (!state.tmux || !live || live.ending) return "unkept";
  // a keystroke in the plan's own window: in use, and nothing to keep
  const typedAfter = seen ?? Date.now() - 1;
  if ((live.lastInput ?? 0) > typedAfter) return "in use";
  // ending from here on, so a pass that comes to it now leaves it alone
  live.ending = true;
  const ended = keepEnd(state, live, typedAfter);
  live.keepEnd = ended;
  return ended;
}

/** The sweep's end of a shell whose `ending` it has set: its history is
 *  written out as a swept record, then the session ends and the record goes
 *  on offer. A keystroke after `typedAfter` means someone is at it: the
 *  shell stays and the record goes, since a swept record would outlive it
 *  as an offer. When the record could not be written the shell stays too. */
async function keepEnd(state: ServerState, live: LiveTerm, typedAfter: number): Promise<SweepEnd> {
  const tmux = state.tmux;
  if (!tmux) return "unkept";
  // one pass already writing its plain record is waited out, so the swept
  // record is the one that lands
  await state.keeping;
  if (!(await keepOne(state, live, { swept: true }))) {
    live.ending = false;
    return "unkept";
  }
  // the hub's recheck saw it quiet, but the keep takes a while; a keystroke
  // in that time, or since the plan read it, is the user back at it
  if ((live.lastInput ?? 0) > typedAfter) {
    live.ending = false;
    await forgetKept(live.info.id);
    return "in use";
  }
  live.kept = true;
  await dropShell(state, tmux, live.info.id);
  // the record is the point: it goes on offer now, not at the next pass
  await refreshKept(state);
  tellTerms(state);
  return "ended";
}

/** Kills a shell's session and lets go of it here. */
async function dropShell(state: ServerState, tmux: string[], id: string): Promise<void> {
  await killSession(tmux, id);
  state.terms.delete(id);
  dropTermToken(state, id);
  // a move it was in the middle of is over: out sees it called off, and the
  // next shell under this name starts with no record to refuse it
  state.moving.delete(id);
}

/* ---------- the sweep's view of this backend (server/sweep) ---------- */

/**
 * What the sweep plans from: every shell held here with tmux's last output
 * for it, its last keystroke and the agent its registry card says runs in
 * it; the runs; the runs a landing record, an active flow or a running
 * coordinator still holds, or a watched PR is fixing on; and the
 * registry's cards. The hub adds the authored PRs. `shells` is null when
 * there is no tmux, or tmux did not answer or has no server: the shells
 * cannot be read then, and a shell that cannot be read is never idle.
 */
async function sweepFacts(state: ServerState, serverStart: number): Promise<Omit<PlanInputs, "prs">> {
  const cards = state.registry.list();
  let shells: ShellFacts[] | null = null;
  if (state.tmux) {
    const seen = await listActivity(state.tmux).catch(() => null);
    if (seen && seen.size > 0) {
      shells = [];
      for (const [id, t] of state.terms) {
        const lastOutput = seen.get(sessionName(id));
        // tmux does not hold it (ended, or a plain pty's): nothing to close
        if (t.ending || lastOutput === undefined) continue;
        // the newest live card naming this shell on this backend; an ended
        // card says nothing, and a lost one still counts, the safe side
        const card = cards.find((c) => c.where.canopy?.term === id && c.where.canopy.backend === state.backendName && (LIVE_AGENT_STATES.includes(c.state) || c.state === "lost"));
        shells.push({
          id,
          repoId: t.info.repoId,
          ...(t.info.label ? { label: t.info.label } : {}),
          ...(t.info.task || state.tasks.knows(id) ? { task: true } : {}),
          ...(t.info.ranger || state.ranger.knows(id) ? { ranger: true } : {}),
          ...(state.moving.has(id) ? { moving: true } : {}),
          startedAt: t.info.startedAt,
          lastOutput,
          ...(t.lastInput !== undefined ? { lastInput: t.lastInput } : {}),
          agent: card ? { state: card.state, session: card.session } : null,
        });
      }
      // No card names these (no broker, or the registry has not listed
      // yet), so whether an agent waits on a permission in one cannot be
      // read; one the pane shows an agent in counts as waiting, which keeps
      // it, the safe side. Any other pane's command goes to the planner,
      // which tells a shell at its prompt from a program running quietly.
      // A pane tmux will not describe is left out.
      const tmux = state.tmux;
      const probed = await Promise.all(
        shells.map(async (sh) => {
          if (sh.agent || sh.task || sh.ranger) return sh;
          const pane = await paneInfo(tmux, sh.id).catch(() => null);
          if (!pane) return null;
          return (await paneAgent(pane)) ? { ...sh, agent: { state: "waiting" as const, session: null } } : { ...sh, command: pane.command };
        }),
      );
      shells = probed.filter((sh): sh is ShellFacts => sh !== null);
    }
  }
  // the coordinator is never swept, and neither are the incubator's seeds
  const seeds = new Set(state.result.repos.filter((r) => isSeedPath(state.root, r.path)).map((r) => r.id));
  const all = state.runner.list();
  const runs = all.filter((r) => r.action !== "coordinate" && !seeds.has(r.repoId));
  const heldRuns = new Set(state.runner.pendingLogHolds());
  for (const run of all) if (isRunActive(run)) { heldRuns.add(run.id); if (run.branch) heldRuns.add(run.branch.origin); }
  for (const r of state.landing.info().runs) {
    heldRuns.add(r.id);
    heldRuns.add(r.runId);
  }
  for (const f of state.flows.list()) {
    if (!isFlowActive(f)) continue;
    for (const st of f.steps) if (st.runId) heldRuns.add(st.runId);
  }
  // a coordinator's children while it runs: its cards follow them
  const coordinating = new Set(all.filter((r) => r.action === "coordinate" && isRunActive(r)).map((r) => r.id));
  for (const r of all) if (r.parent && coordinating.has(r.parent)) heldRuns.add(r.id);
  // a watched PR's fix run is held; a watched PR canopy works on (a fix,
  // its own auto-merge, a run on the branch) is never offered
  for (const w of state.prs.info()) if (w.fixing) heldRuns.add(w.fixing.run);
  for (const run of all) if (heldRuns.has(run.id) && run.branch) heldRuns.add(run.branch.origin);
  const livePrs = new Set(state.prs.info().filter((w) => w.state === undefined || w.state.status === "open").map((w) => w.id));
  const fixing = state.prs.busy();
  const outside = cards.map((c) => ({ ...c, idleSince: state.registry.stateSince(c.id) ?? serverStart }));
  let kept: Awaited<ReturnType<typeof listKeptRuns>> = [];
  try { await state.readyRunlog(); kept = await listKeptRuns(runsDir()); } catch { /* shared or unsafe persisted transcripts stay unavailable */ }
  return { serverStart, shells, runs, heldRuns, livePrs, kept, outside, fixing, repos: state.result.repos };
}

/** Starts a chat on the session the sweep stopped one on, as a chat started
 *  from the page is started, and with the harness the record names. */
async function startSweptChat(state: ServerState, c: SweptChat): Promise<Run> {
  const repo = state.result.repos.find((r) => r.id === c.repoId);
  if (!repo) throw new HttpError(404, `${c.repoId} is not here any more`);
  const full = state.runner.checkoutRefusal(repo);
  if (full) throw new HttpError(409, full);
  const routed = agentFor(await loadConfig(), repo.path, "chat", { harness: c.harness });
  // it comes back under the name it went by (FR-073)
  const base: StartExtras = { resume: c.session, ...(c.name ? { name: c.name } : {}) };
  // a chat that started with a loadout restarts with it, rebuilt from its equip
  const equipped = c.equip ? await withLoadout(state, repo, loadoutOfEquip(c.equip, c.harness), routed, base, false) : null;
  const agent = equipped?.agent ?? routed;
  try {
    await needHarness(state, agent.harness, repo.path);
    return state.runner.start(repo, "chat", ACTIONS.chat, "", agent, undefined, undefined, undefined, { ...(equipped?.extras ?? base), ...byWhom() });
  } catch (err) {
    await equipped?.release();
    throw err;
  }
}

/* ---------- what a shell leaves behind (core/keep) ---------- */

/** Writes out what one shell has on its screen and in its history, with
 *  the conversation its registry card names; true once the record is on
 *  disk. Whatever `keepShells` says: a pass checks the switch, and the
 *  sweep's end keeps a shell with the switch off. `swept` marks the record
 *  as the sweep's, which is the one caller that has already set `ending`. */
async function keepOne(state: ServerState, live: LiveTerm, opts: { swept?: true } = {}): Promise<boolean> {
  const tmux = state.tmux;
  if (!tmux) return false;
  const { id, repoId, path, place, startedAt, label } = live.info;
  try {
    const [text, pane] = await Promise.all([snapshot(tmux, id), paneInfo(tmux, id)]);
    // tmux would not say: the session or its whole server is gone (the
    // shells container restarted under this server), and the record the
    // last good pass wrote is exactly what a restore wants, so it stays
    if (text === null || pane === null) return false;
    // ended while this pass was on it: the end forgets the record, and
    // writing it now would put it back on offer
    if ((live.ending && !opts.swept) || state.terms.get(id) !== live) return false;
    const history = clip(text);
    const agent = await paneAgent(pane);
    const session = cardSession(state.registry.list(), id, agent);
    const rec: KeptShell = {
      id,
      repoId,
      path,
      place,
      startedAt,
      savedAt: Date.now(),
      lines: countLines(history),
      agent,
      ...(label ? { label } : {}),
      ...(session ? { session } : {}),
      ...(opts.swept ? { swept: true as const } : {}),
    };
    await writeKept(rec, history);
    return true;
  } catch {
    // a shell that ended while the pass was running; the next one is right
    return false;
  }
}

/** Writes out what every shell the server holds has on its screen and in
 *  its history. Only while `keepShells` is on (`keepPass` checks): this is
 *  whatever the shell printed, and it lands in a file that outlives the
 *  process. */
async function snapshotShells(state: ServerState): Promise<void> {
  if (!state.tmux) return;
  for (const live of state.terms.values()) {
    if (live.info.task || live.info.ranger) continue;
    await keepOne(state, live);
  }
}

/** The records on disk, minus the ones past the retention window and the
 *  ones a live session answers for: what is left is offered to restore.
 *  Broadcast when the list changed. */
async function refreshKept(state: ServerState): Promise<KeptShell[]> {
  const all = await listKept();
  const gone = new Set(expiredShells(all, Date.now()));
  for (const id of gone) await forgetKept(id);
  const kept = lostShells(
    all.filter((k) => !gone.has(k.id)),
    state.terms.keys(),
  );
  const same = kept.length === state.kept.length && kept.every((k, i) => state.kept[i]?.id === k.id && state.kept[i]?.savedAt === k.savedAt);
  state.kept = kept;
  if (!same) broadcast(state, { type: "kept", kept });
  return kept;
}

/** one snapshot pass and the refresh behind it, never two at once */
function keepPass(state: ServerState): Promise<void> {
  if (state.keeping) return state.keeping;
  const pass = (async () => {
    const cfg = await loadConfig();
    if (cfg.keepShells) await snapshotShells(state);
    await refreshKept(state);
    passReport(state, "canopy:keep", cfg.keepShells ? { state: "ok" } : { state: "off" });
  })()
    .catch((err: unknown) => {
      passReport(state, "canopy:keep", { state: "down", why: err instanceof Error ? err.message : String(err) });
    })
    .finally(() => {
      state.keeping = null;
    });
  state.keeping = pass;
  return pass;
}

/** The name this backend goes by in a refusal: its peer name, else its
 *  host's, the same one the multi-backend registry uses. */
async function machineName(): Promise<string> {
  return selfName((await loadConfig()).self, hostname());
}

/** Why a start on a harness at `path` is refused, or null: a harness this
 *  backend lacks is refused before any shell starts, in words the UI shows
 *  as they are ("codex is not installed on mini"), not a shell that dies at
 *  once. A repo on another host runs its agent there, over ssh, so what is
 *  installed here says nothing about it. */
async function harnessRefusal(state: ServerState, h: Harness, path: string): Promise<string | null> {
  if (parseLocator(path).host !== null) return null;
  return (await state.harnessMissing(h)) ? missingHarness(h, await machineName()) : null;
}

async function needHarness(state: ServerState, h: Harness, path: string): Promise<void> {
  const why = await harnessRefusal(state, h, path);
  if (why) throw new HttpError(400, why);
}

/** The governor before a start cuts a branch or mints a work item (FR-036):
 *  a start at this priority that must wait throws `CapacityHeldError`, which
 *  a route answers 409 and a pump reads as "stay queued". The Runner checks
 *  again at the start itself. */
function needCapacity(state: ServerState, harness: Harness, priority: Priority): void {
  if (priority === "interactive") return;
  const decision = state.capacity.may(harness, priority);
  if (decision !== "go") throw new CapacityHeldError(decision);
}

const isCapacityHeld = (err: unknown): err is CapacityHeldError => err instanceof Error && err.name === "CapacityHeldError";

/** Every start a pump holds for capacity, from its owner's own record:
 *  trigger events, flows, coordinator cards, PR fixes and landing fixes. */
function heldStarts(state: ServerState): HeldStart[] {
  return [
    ...state.triggers.heldStarts(),
    ...state.flows.heldStarts(),
    ...state.coordinator.heldStarts(),
    ...state.prs.heldStarts(),
    ...state.landing.heldStarts(),
  ].sort((a, b) => a.since - b.since);
}

/** The readings changed: each pump looks again at what it holds, so a
 *  reset starts held and limited work without a timer of its own. Trigger
 *  runs and fixes are Claude Code's; a flow's step names its own harness. */
function wakeForCapacity(state: ServerState): void {
  const go = (harness: Harness, priority: Priority): boolean => state.capacity.may(harness, priority) === "go";
  state.flows.resumeCapacityParks(go);
  state.triggers.wake(() => go("claude", "low"));
  state.coordinator.wake(() => go("claude", "normal"));
  state.prs.wake();
  state.landing.wake(() => go("claude", "normal"));
}

/** "Start anyway" (`POST /api/capacity/release`): the held start its id
 *  names starts once as interactive, through its owner. */
async function releaseHeld(state: ServerState, id: string): Promise<void> {
  const at = id.indexOf(":");
  const kind = id.slice(0, at);
  const key = id.slice(at + 1);
  if (kind === "trigger") {
    await state.triggers.release(key);
    return;
  }
  if (kind === "flow") {
    state.flows.resume(key, "continue");
    return;
  }
  if (kind === "card") {
    const [coord = "", card = ""] = key.split(":");
    await state.coordinator.release(coord, card);
    return;
  }
  if (kind === "pr") {
    await state.prs.release(key);
    return;
  }
  if (kind === "fix") {
    await state.landing.fix(key);
    return;
  }
  throw new Error(`no held start ${id}`);
}

/** Starts a built-in action's run on a repo, after the checks every run
 *  route makes: the repo is a folder on this machine (not on another host,
 *  not a forge listing), no workflow has it and its checkout has room for
 *  one more run (FR-073), and its route's harness is installed here. A workspace run (`scope`) is Claude Code's
 *  alone for now, since its other folders go in as --add-dir. */
async function startRepoRun(
  state: ServerState,
  repo: Repo,
  action: RunAction,
  note: string,
  client: unknown,
  scope?: WorkspaceScope,
  branch?: boolean,
  /** open a PR when it settles ready instead of landing here (FR-011) */
  pr = false,
  /** who may go first when the window runs low (FR-036): a start from the
   *  page or the CLI is interactive unless it says otherwise */
  priority: Priority = "interactive",
  how: RunStartHow = {},
): Promise<Run> {
  // A coordinator runs only through its own start, in its sandbox with its
  // token; this path would spawn it here, unisolated.
  if (action === "compare") throw new HttpError(400, "compare runs only inside a group");
  if (action === "coordinate") throw new HttpError(400, "a coordinator starts through its own path, not as a plain run");
  // The runner spawns the agent here, at the repo's path; there is no
  // agent to spawn at a folder on another host.
  if (repo.host) throw new HttpError(400, `agent runs only work on this machine; ${repo.name} is on ${repo.host}`);
  // A forge repo is a listing with a web address for a path. The repo
  // route's own gate stops it first; a workspace whose primary was put
  // there by hand reaches here.
  if (repo.forge) throw new HttpError(400, `${repo.name} is on the forge; an agent runs in a folder on this machine`);
  // A propose run goes on a branch unless the sheet's toggle is off, every
  // other action only when it is on, and a workspace run or an incubator
  // seed never does (the landing queue's calls of 2026-10-15).
  const seed = isSeedPath(state.root, repo.path);
  let onBranch = branch ?? (action === "propose" && !scope && !seed);
  // the default gives way in a repo with no main or master to cut from yet;
  // a branch asked for outright says why it cannot have one
  if (onBranch && branch === undefined && !(await defaultBranch(repo.path))) onBranch = false;
  if (onBranch && scope) throw new HttpError(400, "a workspace run works in its folders, not on a branch");
  if (onBranch && seed) throw new HttpError(400, "an incubator seed's runs work in the seed, not on a branch");
  if (pr && !onBranch) throw new HttpError(400, "only a run on a branch of its own can open a PR");
  if (how.devTask && !onBranch) throw new HttpError(400, "only a run on a branch of its own has a worktree to start the dev task in");
  if (onBranch) {
    const going = Math.max(branchSlotsTaken(state, repo.id), state.runner.branchSlotsFor(repo.id));
    if (going >= BRANCH_RUNS_PER_REPO) throw new HttpError(409, `${repo.name} has ${going} branch runs going; wait for one to end`);
  } else {
    // Runs share the checkout up to the runner's cap, beside a workflow
    // going there too (FR-073): the run is told of it, and the workflow's
    // failed check says which runs were at work. A branch run shares
    // nothing with the checkout, so the cap does not stop one.
    const full = state.runner.checkoutRefusal(repo);
    if (full) throw new HttpError(409, full);
  }
  // A run only Claude Code can do (the map, a diagram, the graph, a
  // workspace run) passes a route to another harness over for the repo's
  // first Claude settings, else Claude's defaults; plan, then build's task
  // route does the same by itself (core/route `claudeOnlyTask`).
  const role = action === "chat" ? "chat" : "job";
  const claudeOnly = how.custom?.claudeOnly ?? (scope ? "workspace runs need Claude Code" : null);
  const route = claudeOnly
    ? claudeRouteFor(await loadConfig(), repo.path, role, claudeOnly, { kind: "task", name: action })
    : agentRouteFor(await loadConfig(), repo.path, role, undefined, { kind: "task", name: action });
  const routed = route.settings;
  const base: StartExtras = {
    ...(priority === "interactive" ? {} : { priority }),
    ...(how.parent ? { parent: how.parent, child: true as const } : {}),
    ...(how.name ? { name: how.name } : {}),
  };
  // a start that names no loadout takes the repo's, the machine's or
  // kit.json's default (FR-069) unless its route is narrower (FR-083);
  // `none` takes none, and a workspace run never inherits one
  const inherited = how.loadout === undefined && !scope
    ? await inheritedLoadout(state, repo, action === "propose" ? "plan, then build needs Claude Code" : null, route.from)
    : null;
  const pick = how.loadout === NO_LOADOUT ? undefined : how.loadout ?? inherited?.name ?? undefined;
  // the start's word beats the loadout's, and the loadout's the settings'; a
  // start that asks outright hears below why it cannot have them, and
  // settings that cannot apply here are passed over
  const refused = toolsRefusal(state, repo);
  const named = pick === undefined ? undefined : state.kit.loadouts().loadouts.find((l) => l.name === pick);
  const withTools = !refused && (how.tools ?? (pick === undefined ? routed.canopyTools === true : named?.canopyTools === true));
  // a loadout's harness, model and effort replace the route's, so every
  // check below hears the agent that will run (FR-065); its files are
  // written here, and go again when a check refuses the start
  const loaded = pick === undefined ? null : await withLoadout(state, repo, pick, routed, base, withTools, fromOf(inherited));
  const agent = loaded?.agent ?? routed;
  let tools = loaded ?? { extras: base, release: async () => {} };
  try {
    // Before the workspace and install checks, so a workspace propose on
    // Codex hears what is wrong with the action, not with the workspace.
    if (action === "propose" && agent.harness !== "claude") throw new HttpError(400, "plan, then build needs Claude Code");
    if (how.custom?.claudeOnly && agent.harness !== "claude") throw new HttpError(400, how.custom.claudeOnly);
    if (scope && agent.harness !== "claude") throw new HttpError(400, "workspace runs need Claude Code");
    await needHarness(state, agent.harness, repo.path);
    // the device it was started from, when the browser said and is on the stream
    const by = how.by ?? deviceNameOf(state, typeof client === "string" ? client : null) ?? undefined;
    // the person who asked, unless it is started in another's name (FR-074)
    const who = how.by ? {} : byWhom();
    needCapacity(state, agent.harness, priority);
    if (how.tools === true && refused) throw new HttpError(400, refused);
    if (!loaded && withTools) tools = await runTools(state, repo, base);
    if (onBranch) {
      const resolved = await issueNoteFor(repo, note);
      return await startBranchRun(state, repo, action, resolved.note, agent, by, pr, ACTIONS[action], { ...tools.extras, ...(how.devTask ? { devTask: true } : {}), ...who }, resolved.work);
    }
    if (how.custom) return state.runner.start(repo, how.custom.action, how.custom.spec, note, agent, by, scope, undefined, { ...tools.extras, ...how.custom.extras, ...who });
    return state.runner.start(repo, action, ACTIONS[action], note, agent, by, scope, undefined, { ...tools.extras, ...who });
  } catch (err) {
    await tools.release();
    throw err;
  }
}

/** A checkout's map (FR-070). GET reads it (status.mjs, its server, the run
 *  at it); POST `{act}` makes or updates it (`make`, a Claude run in the
 *  checkout with canopy's copy of Floorplan loaded), starts its server for
 *  a preview slot (`open`, answering the port) or stops that (`stop`). The
 *  map lives in the checkout, so a repo on another host, an incubator seed
 *  and a run's branch are refused, as a plain run is. */
async function floorplanRoute(state: ServerState, repo: Repo, method: string, req: Request): Promise<Response> {
  if (repo.host) throw new HttpError(400, `the map is drawn on the checkout's own machine; ${repo.name} is on ${repo.host}`);
  if (isSeedPath(state.root, repo.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
  const liveRun = (): string | null => state.runner.activeRunsFor(repo.id).find((r) => r.action === FLOORPLAN_ACTION)?.id ?? null;
  if (method === "GET") return json(await floorplanInfo(repo.path, liveRun()));
  if (method !== "POST") throw new HttpError(405, "GET or POST");
  const b = await objectBody(req);
  try {
    if (b.act === "open") return json(await openFloorplan(repo.path));
    if (b.act === "stop") return json({ stopped: await stopFloorplan(repo.path) });
    if (b.act !== "make") throw new HttpError(400, "act is make, open or stop");
    if (b.note !== undefined && typeof b.note !== "string") throw new HttpError(400, "note must be text");
    // other runs may share the checkout (FR-073); two at one map may not
    if (liveRun()) throw new HttpError(409, "a map run is going on this repo already");
    const root = realRoot(repo.path);
    const status = await readFloorplanStatus(root);
    const spec = floorplanSpec({ skillDir: FLOORPLAN_SKILL, root, update: isUpdate(status.state), developers: b.developers === true });
    const run = await startRepoRun(state, repo, "ask", b.note ?? "", b.client, undefined, false, false, "interactive", {
      loadout: NO_LOADOUT,
      tools: false,
      custom: { action: FLOORPLAN_ACTION, spec, extras: { pluginDirs: [FLOORPLAN_PLUGIN], env: floorplanEnv() }, claudeOnly: "the map is drawn by Claude Code" },
    });
    return json(run, 201);
  } catch (err) {
    if (err instanceof FloorplanError) throw new HttpError(400, err.message);
    throw err;
  }
}

/** A checkout's diagrams (FR-071). GET lists them with the run drawing
 *  one; GET `?diagram=<folder>` answers that diagram's page as text, for
 *  the page to frame in a sandboxed iframe. POST `{act}` draws a new one
 *  (`make`, with `type` and an optional `note`), revises one (`revise`,
 *  with `diagram` and the `note` that says what to change), each a Claude
 *  run in the checkout with canopy's copy of Archify loaded, or removes one
 *  (`remove`, with `diagram`). The diagrams live in the checkout, so a repo
 *  on another host and an incubator seed are refused, as for the map. */
async function archifyRoute(state: ServerState, repo: Repo, method: string, req: Request): Promise<Response> {
  if (repo.host) throw new HttpError(400, `diagrams are drawn on the checkout's own machine; ${repo.name} is on ${repo.host}`);
  if (isSeedPath(state.root, repo.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
  const liveRun = (): string | null => state.runner.activeRunsFor(repo.id).find((r) => r.action === ARCHIFY_ACTION)?.id ?? null;
  try {
    if (method === "GET") {
      const diagram = new URL(req.url).searchParams.get("diagram");
      if (diagram === null) return json({ diagrams: await listDiagrams(repo.path), run: liveRun() });
      const page = diagramPage(repo.path, diagram);
      return new Response(Bun.file(page.path), {
        headers: {
          // text, not a page: the browser frames it through srcdoc in a
          // sandbox, and this address must never run it at canopy's origin
          "content-type": "text/plain; charset=utf-8",
          "content-length": String(page.bytes),
          "content-disposition": `inline; filename*=UTF-8''${encodeURIComponent(page.file)}`,
          "cache-control": "no-store",
          "x-content-type-options": "nosniff",
          "content-security-policy": "sandbox; default-src 'none'",
        },
      });
    }
    if (method !== "POST") throw new HttpError(405, "GET or POST");
    const b = await objectBody(req);
    if (b.note !== undefined && typeof b.note !== "string") throw new HttpError(400, "note must be text");
    const note = typeof b.note === "string" ? b.note : "";
    if (b.act === "remove") {
      if (typeof b.diagram !== "string") throw new HttpError(400, "diagram names a folder under .archify");
      if (liveRun()) throw new HttpError(409, "a diagram run is going on this repo; remove it once the run ends");
      await removeDiagram(repo.path, b.diagram);
      return json({ removed: b.diagram });
    }
    if (b.act !== "make" && b.act !== "revise") throw new HttpError(400, "act is make, revise or remove");
    // other runs may share the checkout (FR-073); diagrams are drawn one at a time
    if (liveRun()) throw new HttpError(409, "a diagram run is going on this repo already");
    const root = realRoot(repo.path);
    const where = { skillDir: ARCHIFY_SKILL, root, origin: await hasOrigin(root) };
    let start: ArchifyStart;
    if (b.act === "revise") {
      if (typeof b.diagram !== "string") throw new HttpError(400, "diagram names a folder under .archify");
      if (!note.trim()) throw new HttpError(400, "say what to change in the note");
      start = { ...where, folder: b.diagram, revise: diagramPage(repo.path, b.diagram).file };
    } else {
      const type = b.type ?? "auto";
      if (!isArchifyPick(type)) throw new HttpError(400, "type is auto or one of Archify's diagram types");
      start = { ...where, folder: archifyFolder(type, note, repo.name, new Date()), type };
    }
    await keepOutOfGit(repo.path);
    const run = await startRepoRun(state, repo, "ask", note, b.client, undefined, false, false, "interactive", {
      loadout: NO_LOADOUT,
      tools: false,
      custom: { action: ARCHIFY_ACTION, spec: archifySpec(start), extras: { pluginDirs: [ARCHIFY_PLUGIN], env: archifyEnv() }, claudeOnly: "diagrams are drawn by Claude Code" },
    });
    return json(run, 201);
  } catch (err) {
    if (err instanceof ArchifyError) throw new HttpError(400, err.message);
    throw err;
  }
}

/** A checkout's Architecture Diagnosis (FR-075). GET reads it: the analysis
 *  on disk, the one going and why the last failed; GET `?page` answers the
 *  analysis's page as text, for the page to frame in a sandboxed iframe.
 *  POST `{act}` starts an analysis in the background (`run`, with an
 *  optional `language`, answering 202) or removes the folder (`remove`).
 *  No model runs: the server calls Archify's `code-analysis prepare`
 *  itself. The analysis reads the checkout, so a repo on another host and
 *  an incubator seed are refused, as for the map. */
async function diagnosisRoute(state: ServerState, repo: Repo, method: string, req: Request): Promise<Response> {
  if (repo.host) throw new HttpError(400, `the analysis reads the checkout on its own machine; ${repo.name} is on ${repo.host}`);
  if (isSeedPath(state.root, repo.path)) throw new HttpError(400, "a seed's files may live with its stage, where canopy cannot analyze them");
  try {
    if (method === "GET") {
      if (!new URL(req.url).searchParams.has("page")) return json(await diagnosisInfo(repo.path));
      const page = diagnosisPage(repo.path);
      return new Response(Bun.file(page.path), {
        headers: {
          // text, not a page, as for a diagram: the browser frames it
          // through srcdoc in a sandbox, never at canopy's origin
          "content-type": "text/plain; charset=utf-8",
          "content-length": String(page.bytes),
          "content-disposition": `inline; filename*=UTF-8''${encodeURIComponent(DIAGNOSIS_PAGE)}`,
          "cache-control": "no-store",
          "x-content-type-options": "nosniff",
          "content-security-policy": "sandbox; default-src 'none'",
        },
      });
    }
    if (method !== "POST") throw new HttpError(405, "GET or POST");
    const b = await objectBody(req);
    if (b.act === "remove") {
      await removeDiagnosis(repo.path);
      return json({ removed: true });
    }
    if (b.act !== "run") throw new HttpError(400, "act is run or remove");
    const language = b.language ?? "auto";
    if (!isDiagnosisPick(language)) throw new HttpError(400, `language is auto or one of ${DIAGNOSIS_LANGUAGES.join(", ")}`);
    return json({ running: await startDiagnosis(repo.path, language) }, 202);
  } catch (err) {
    if (err instanceof DiagnosisError) throw new HttpError(err.busy ? 409 : 400, err.message);
    throw err;
  }
}

/** A checkout's knowledge graph (FR-072). GET reads it (the graph file, the
 *  commits since, the prepared plugin, its viewer, the run at it). POST
 *  `{act}` makes, updates or rebuilds it (`make`, with `full` for a
 *  rebuild: a Claude run in the checkout with canopy's prepared copy of
 *  Understand-Anything loaded), starts its viewer for a preview slot
 *  (`open`, answering the port and the viewer's token), stops that
 *  (`stop`), or prepares the plugin (`prepare`). A start or an open before
 *  the plugin is prepared on this machine starts the prepare and answers
 *  202 `{preparing}`; the caller waits and asks again. The graph lives in
 *  the checkout, so a repo on another host and an incubator seed are
 *  refused, as for the map. */
async function understandRoute(state: ServerState, repo: Repo, method: string, req: Request): Promise<Response> {
  if (repo.host) throw new HttpError(400, `the graph is made on the checkout's own machine; ${repo.name} is on ${repo.host}`);
  if (isSeedPath(state.root, repo.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
  const liveRun = (): string | null => state.runner.activeRunsFor(repo.id).find((r) => r.action === UNDERSTAND_ACTION)?.id ?? null;
  if (method === "GET") return json(await understand.understandInfo(repo.path, liveRun()));
  if (method !== "POST") throw new HttpError(405, "GET or POST");
  const b = await objectBody(req);
  const wait = (): Response => json({ preparing: true, plugin: understand.startPrepare() } satisfies UnderstandWait, 202);
  try {
    if (b.act === "stop") return json({ stopped: await understand.stopUnderstand(repo.path) });
    if (b.act !== "make" && b.act !== "open" && b.act !== "prepare") throw new HttpError(400, "act is make, open, stop or prepare");
    if (b.note !== undefined && typeof b.note !== "string") throw new HttpError(400, "note must be text");
    if (understand.pluginInfo().state !== "ready") return wait();
    if (b.act === "prepare") return json({ plugin: understand.pluginInfo() });
    if (b.act === "open") return json(await understand.openUnderstand(repo.path));
    if (liveRun()) throw new HttpError(409, "a graph run is going on this repo already");
    const root = realRoot(repo.path);
    const folder = understand.folderOf(root);
    const info = await understand.understandInfo(root, null);
    await understand.keepOutOfGit(root, folder);
    const spec = understandSpec({
      pluginDir: understand.pluginDir(),
      skillDir: understand.skillDir(),
      scripts: understand.skillScripts(),
      root,
      folder,
      how: graphRun(info.state, b.full === true),
    });
    const run = await startRepoRun(state, repo, "ask", typeof b.note === "string" ? b.note : "", b.client, undefined, false, false, "interactive", {
      loadout: NO_LOADOUT,
      tools: false,
      custom: { action: UNDERSTAND_ACTION, spec, extras: { pluginDirs: [understand.pluginDir()], env: understand.understandEnv() }, claudeOnly: "the graph is made by Claude Code" },
    });
    return json(run, 201);
  } catch (err) {
    if (err instanceof understand.UnderstandError) throw new HttpError(400, err.message);
    throw err;
  }
}

/** A start's `name` as the runner takes it: cleaned text, or undefined for
 *  none, so the run is named from its first message (FR-073). */
const runNameOf = (v: unknown): string | undefined => (typeof v === "string" && cleanName(v)) || undefined;

/** What a start says beyond the plain arguments (FR-038). */
interface RunStartHow {
  /** canopy's tools on or off for this start, over the settings' */
  tools?: boolean;
  /** the run this is a child of */
  parent?: string;
  /** who started it, in place of the device */
  by?: string;
  /** the pre-flight's toggle: the dev task starts in the branch's worktree */
  devTask?: boolean;
  /** a loadout from kit.json to start with (FR-065) */
  loadout?: string;
  /** the run's name, in place of one cut from its first message (FR-073) */
  name?: string;
  /** a run that is none of the built-in actions, in the checkout: its own
   *  action name and spec, extras laid over the start's, and, for a run only
   *  Claude Code can do (a map run, FR-070), why no other harness can run
   *  it. Such a start takes the repo's first Claude settings over a route
   *  to another harness. */
  custom?: { action: string; spec: ActionSpec; extras: StartExtras; claudeOnly?: string };
}

/** Why a run here cannot hold canopy's tools, or null. An incubator seed runs
 *  in another container, which has no way to the file or the server. */
function toolsRefusal(state: ServerState, repo: Repo): string | null {
  if (isSeedPath(state.root, repo.path)) return "an incubator seed's run holds no canopy tools";
  if (!state.apiUrl) return "this server is not listening yet";
  return null;
}

/** Mints a run's token and writes its `mcp.json`, for a run whose id is chosen
 *  here. The token rides in the file and never in the agent's env, and dies
 *  with the run (`dropRunTools`). `release` undoes both for a start that fails.
 *  A loadout's `servers` go in the same file beside canopy's. */
async function runTools(state: ServerState, repo: Repo, extras: StartExtras, servers: Readonly<Record<string, KitMcpEntry>> = {}): Promise<{ extras: StartExtras; release: () => Promise<void> }> {
  const id = extras.id ?? crypto.randomUUID().slice(0, 8);
  const { token } = state.callers.mint("run", { label: `run ${repo.id}`, run: id, ...(actor() ? { user: actor()?.person } : {}) });
  const release = (): Promise<void> => dropRunTools(state, id);
  const names = Object.keys(servers);
  try {
    // canopy's last, so a server of the same name never takes the token's place
    const mcpConfig = await writeMcpConfig(id, { ...servers, canopy: { ...canopyMcpCommand(), env: { CANOPY_API: state.apiUrl ?? "", CANOPY_TOKEN: token, CANOPY_RUN: id } } });
    return { extras: { ...extras, id, canopy: true, mcpConfig, mcpServer: runConfigLaunch(mcpConfig), brief: await toolsBrief(), ...(names.length ? { servers: names } : {}) }, release };
  } catch (err) {
    await release();
    throw new HttpError(500, `could not write the run's mcp.json: ${String(err instanceof Error ? err.message : err)}`);
  }
}

/** Revokes a run's token and removes its files; safe to call twice, and for
 *  a run that has none of them. */
async function dropRunTools(state: ServerState, id: string): Promise<void> {
  await state.callers.dropRun(id).catch(() => {});
  await removeMcpConfig(id).catch(() => {});
  await removeRunSettings(id).catch(() => {});
}

/** Removes a card flow's settings file and `mcp.json`, kept under
 *  `flowToolsId`; safe for a flow that has none. A step's run going never
 *  takes them, since its files are named by its own id. */
async function dropFlowTools(flowId: string): Promise<void> {
  await removeMcpConfig(flowToolsId(flowId)).catch(() => {});
  await removeRunSettings(flowToolsId(flowId)).catch(() => {});
}

/** What every step of a coordinator's card's flow starts with (FR-065): the
 *  flow's own settings file, its `mcp.json` and servers when the loadout has
 *  any, and the equip. A step that names a profile runs on that profile's
 *  model and effort, so its equip reads them; the rest stays the flow's. Read
 *  off the flow and the step's agent alone, so a restart's step and a
 *  pick-up's get them too. None for any other flow. */
function flowStepExtras(flow: Flow, step: FlowStep, agent: AgentSettings): StepExtras | undefined {
  // each step's run is its flow's starter's (FR-074)
  const who = flow.who ? { who: flow.who } : {};
  if (!flow.equip) return flow.who ? who : undefined;
  const id = flowToolsId(flow.id);
  return {
    ...who,
    settings: settingsPath(id),
    equip: step.profile ? { ...flow.equip, model: agent.model, effort: agent.effort } : flow.equip,
    ...(flow.equip.mcp.length > 0 ? { mcpConfig: mcpConfigPath(id), servers: [...flow.equip.mcp] } : {}),
  };
}

/** A card flow's step that names no profile, after a restart: the route's
 *  agent with the loadout's model and effort on Claude Code, as
 *  `planLoadoutStart` made it at the flow's start (the route's provider and
 *  extra flags dropped when the route is on another harness). */
function equipAgent(routed: AgentSettings, equip: RunEquip): AgentSettings {
  const { provider: _provider, ...rest } = routed;
  const kept = routed.harness === "claude" ? routed : { ...rest, extra: "" };
  // the loadout's provider (FR-069) beats the route's, as at the flow's start
  return { ...kept, harness: "claude", model: equip.model, effort: equip.effort, ...(equip.provider ? { provider: equip.provider } : {}) };
}

/** A loadout's plan for a start here (FR-065), or the 400 that says why it
 *  cannot start. A seed's run goes to a stage, which has neither the run's
 *  files nor this machine's skills. A loadout given whole (a card's, with
 *  Eric's overrides) is planned in place of kit.json's of its name. */
async function planLoadout(state: ServerState, repo: Repo, loadout: string | Loadout, agent: AgentSettings): Promise<LoadoutStartPlan> {
  if (isSeedPath(state.root, repo.path)) throw new HttpError(400, "an incubator seed's run takes no loadout");
  const kit = state.kit.loadouts();
  const name = typeof loadout === "string" ? loadout : loadout.name;
  const info: LoadoutsInfo = typeof loadout === "string" ? kit : { ...kit, loadouts: [...kit.loadouts.filter((l) => l.name !== name), loadout] };
  // a codex loadout takes no skills, so only a claude one reads them
  const claude = info.loadouts.find((l) => l.name === name)?.harness === "claude";
  const skills = claude ? await listMentions(repo.path).catch((err: unknown) => { throw err instanceof FinderError ? new HttpError(err.status, err.message) : err; }) : [];
  const plan = planLoadoutStart({
    name, info, agent, skills, machine: state.kit.machineName() ?? hostname(), entryOf: (s) => state.kit.runEntry(s), providerRefusal: (id) => state.kit.providerRefusal(id),
  });
  if ("refused" in plan) throw new HttpError(400, plan.refused);
  return plan;
}

/** A repo's key for `defaults.repos` (FR-069): a kept worktree's card reads
 *  as the checkout it was made from. */
function repoRelFor(state: ServerState, repo: Repo): string | null {
  const checkout = state.trees.checkoutOf(repo.path);
  const r = checkout === null ? repo : state.result.repos.find((x) => x.path === checkout);
  return r ? defaultsKey(r) : null;
}

/** The loadout a start in this repo takes when it names none (FR-069): the
 *  repo's default, the machine's, then kit.json's. One the start's route is
 *  narrower than (`route`, the layer the start's agent came from: FR-083),
 *  one whose harness this backend lacks or the start cannot run
 *  (`claudeOnly` says why), or one whose provider cannot serve here is
 *  passed over. A repo on another host or the forge and an incubator seed
 *  take none. */
async function inheritedLoadout(state: ServerState, repo: Repo, claudeOnly: string | null, route: AgentLayer | null): Promise<LoadoutDefault> {
  const none: LoadoutDefault = { name: null, from: null };
  if (repo.host || repo.forge || isSeedPath(state.root, repo.path)) return none;
  const info = state.kit.loadouts();
  if (!info.defaults) return none;
  const lacks = new Map<Harness, string | null>();
  for (const h of new Set(info.loadouts.map((l) => l.harness))) lacks.set(h, await harnessRefusal(state, h, repo.path));
  return defaultLoadout(info, { machine: state.kit.machineName(), rel: repoRelFor(state, repo), route }, (l) => {
    if (claudeOnly && l.harness !== "claude") return `runs ${l.harness}; ${claudeOnly}`;
    const lack = lacks.get(l.harness);
    if (lack) return lack;
    return l.provider ? state.kit.providerRefusal(l.provider) : null;
  });
}

/** What a run's equip says about where its inherited loadout came from. */
const fromOf = (d: LoadoutDefault | null): RunEquip["from"] =>
  d?.name && d.from ? { from: d.from, ...(d.key ? { key: d.key } : {}) } : undefined;

/** Why a card's flow is Claude Code's, listed with a route layer it passes over. */
const CARD_FLOW_CLAUDE = "a card's flow needs Claude Code";

/** The route a card's work takes with no loadout: its flow's, as
 *  `startCoordWorkflow` reads it (Claude settings over a route to another
 *  harness), or its action's. */
const cardRoute = (cfg: CanopyConfig, repo: Repo, task: Pick<CoordTask, "workflow" | "action">) =>
  task.workflow
    ? claudeRouteFor(cfg, repo.path, "job", CARD_FLOW_CLAUDE, { kind: "workflow", name: task.workflow })
    : agentRouteFor(cfg, repo.path, "job", undefined, { kind: "task", name: task.action });

/** A coordinator's card's loadout: the one it names with Eric's overrides
 *  laid over (refused when kit.json can no longer give it), none for `none`,
 *  and otherwise the repo's, the machine's or kit.json's default (FR-069),
 *  unless `noInherit` (a group: each member's profile is the point). A
 *  manager's worker never holds canopy's tools, inherited or not. */
async function cardLoadoutFor(
  state: ServerState, task: CoordTask, repo: Repo, claudeOnly: string | null, noInherit = false,
): Promise<{ loadout: Loadout | null; from?: RunEquip["from"] }> {
  const info = state.kit.loadouts();
  const name = task.equip?.loadout;
  if (name === NO_LOADOUT) return { loadout: null };
  if (name && task.equip) {
    const lo = cardLoadout(task.equip, info);
    if ("refused" in lo) throw new Error(lo.refused);
    return { loadout: lo };
  }
  if (noInherit) return { loadout: null };
  const d = await inheritedLoadout(state, repo, claudeOnly, cardRoute(await loadConfig(), repo, task).from);
  const lo = d.name === null ? undefined : info.loadouts.find((l) => l.name === d.name);
  return lo ? { loadout: { ...lo, canopyTools: false }, from: fromOf(d) } : { loadout: null };
}

/** A claude loadout run's files: its own settings file (the provider's, with
 *  the loadout's skill overrides and plugins off laid over) and, when it has servers or holds
 *  canopy's tools, its `mcp.json`. The provider is read before anything is
 *  written; `release` removes whatever was, for a start that fails. */
async function loadoutFiles(state: ServerState, repo: Repo, plan: LoadoutStartPlan, extras: StartExtras, withTools: boolean): Promise<{ extras: StartExtras; release: () => Promise<void> }> {
  const provider = await providerSettings(plan.agent);
  const id = extras.id ?? crypto.randomUUID().slice(0, 8);
  const release = (): Promise<void> => dropRunTools(state, id);
  const names = Object.keys(plan.servers);
  try {
    const settings = await writeRunSettings(id, mergeProviderSettings(provider, plan.overrides, plan.plugins));
    const own: StartExtras = { ...extras, id, settings };
    if (withTools) return await runTools(state, repo, own, plan.servers);
    if (names.length === 0) return { extras: own, release };
    return { extras: { ...own, mcpConfig: await writeMcpConfig(id, plan.servers), servers: names }, release };
  } catch (err) {
    await release();
    if (err instanceof HttpError) throw err;
    throw new HttpError(500, `could not write the run's files: ${String(err instanceof Error ? err.message : err)}`);
  }
}

/** The agent and extras a start takes for a loadout (FR-065): the plan's
 *  agent, the run's id and `equip`, and a claude loadout's files. A codex
 *  loadout writes none, and holds canopy's tools only through `runTools`.
 *  It never sets `child`: a coordinator's card names its `parent` alone.
 *  `release` removes what was written, for a start that fails. */
async function withLoadout(
  state: ServerState, repo: Repo, loadout: string | Loadout, routed: AgentSettings, base: StartExtras, withTools: boolean,
  /** where an inherited loadout came from (FR-069); absent for one the start named */
  from?: RunEquip["from"],
): Promise<{ agent: AgentSettings; extras: StartExtras; release: () => Promise<void> }> {
  const plan = await planLoadout(state, repo, loadout, routed);
  if (from) plan.equip = { ...plan.equip, from };
  // a loadout run's files are named by its id, so the id comes first
  const own: StartExtras = { ...base, id: base.id ?? crypto.randomUUID().slice(0, 8), equip: plan.equip };
  const files = plan.agent.harness === "claude" ? await loadoutFiles(state, repo, plan, own, withTools)
    : withTools ? await runTools(state, repo, own)
    : { extras: own, release: async () => {} };
  return { agent: plan.agent, ...files };
}

/** The settings file of the Claude provider the agent names, or null when it
 *  names none. One that cannot be read refuses the start, since a run must
 *  never go to another endpoint than the route said. */
async function providerSettings(agent: AgentSettings): Promise<Record<string, unknown> | null> {
  if (agent.harness !== "claude" || !takesProvider("claude", agent.provider)) return null;
  const file = providerFile(agent.provider);
  let got: unknown;
  try {
    got = JSON.parse(await readFile(file, "utf8"));
  } catch (err) {
    throw new HttpError(400, `provider ${agent.provider}'s settings file ${file} cannot be read: ${String(err instanceof Error ? err.message : err)}`);
  }
  if (!isRecord(got)) throw new HttpError(400, `provider ${agent.provider}'s settings file ${file} cannot be read: it is not a JSON object`);
  return got;
}

/** A child a run starts through its tools, or a person starts for it with
 *  `canopy runs child`: one branch run in the parent's repo, at low priority,
 *  holding tools when its parent does. A run's token speaks only for its own
 *  run and repo, whatever the body says. */
async function startChildRun(state: ServerState, caller: Caller | null, b: Record<string, unknown>): Promise<Run> {
  const own = caller?.kind === "run" ? caller.run : undefined;
  if (caller?.kind === "run" && !own) throw new HttpError(403, "this token is bound to no run");
  const named = typeof b["parent"] === "string" ? b["parent"] : undefined;
  if (own && named !== undefined && named !== own) throw new HttpError(403, "a run's token starts children of its own run alone");
  const parentId = own ?? named;
  if (!parentId) throw new HttpError(400, "name the parent run");
  const parent = state.runner.get(parentId);
  if (!parent) throw new HttpError(404, `no run ${parentId} on this backend`);
  if (b["repo"] !== undefined && b["repo"] !== parent.repoId) throw new HttpError(403, `a child works in its parent's repo, ${parent.repoId}`);
  const action = b["action"] ?? "ask";
  const picked = RUN_CHILD_ACTIONS.find((a) => a === action);
  if (!picked) throw new HttpError(400, `a child's action is one of ${RUN_CHILD_ACTIONS.join(", ")}`);
  const note = typeof b["note"] === "string" ? b["note"].trim() : "";
  if (!note) throw new HttpError(400, "a child's note must say what it should do");
  const refused = state.runner.childRefusal(parentId);
  if (refused) throw new HttpError(409, refused);
  const repo = state.result.repos.find((r) => r.id === parent.repoId);
  if (!repo) throw new HttpError(404, `${parent.repoId} is not in the tree`);
  return startRepoRun(state, repo, picked, note, undefined, undefined, true, false, "low", { parent: parentId, by: "run", ...(parent.canopyTools ? { tools: true } : {}) });
}

/** A group reserves its preflight through fanout against other API branch starts. */
async function withBranchStart<T>(state: ServerState, repoId: string, start: () => Promise<T>): Promise<T> {
  const previous = state.branchStarts.get(repoId) ?? Promise.resolve();
  let release = () => {};
  const done = new Promise<void>(resolve => { release = resolve; });
  const pending = previous.then(() => done);
  state.branchStarts.set(repoId, pending);
  await previous;
  try { return await start(); }
  finally { release(); if (state.branchStarts.get(repoId) === pending) state.branchStarts.delete(repoId); }
}

/** What a group's start says beyond the pre-flight's fields. A coordinator's
 *  card names itself as `by`, `parent` and `work`, and its note goes in as
 *  written, as a plain child's does. */
interface GroupStart {
  reviewers?: 2;
  by?: string;
  parent?: string;
  work?: WorkStart;
  /** every member starts with this loadout in place of a profile (FR-065):
   *  a coordinator's card's, never holding canopy's tools */
  loadout?: Loadout;
}

async function startGroup(state: ServerState, repo: Repo, action: RunAction, note: string, client: unknown, times: number, profiles: (string | null)[] | undefined, autoLand: boolean, pr: boolean, priority: Priority = "low", extra: GroupStart = {}): Promise<RunGroup> {
  return withBranchStart(state, repo.id, async () => {
    if (action === "compare" || action === "coordinate") throw new HttpError(400, "that action does not start a branch group");
    if (repo.host || repo.forge) throw new HttpError(400, "branch groups run only in local checkouts");
    if (isSeedPath(state.root, repo.path)) throw new HttpError(400, "an incubator seed works in its seed, not in branch groups");
    if (ACTIONS[action].noteRequired && !note.trim()) throw new HttpError(400, "write what the agent should do first");
    const going = Math.max(branchSlotsTaken(state, repo.id), state.runner.branchSlotsFor(repo.id));
    if (going + times > BRANCH_RUNS_PER_REPO) throw new HttpError(409, `${repo.name} has ${BRANCH_RUNS_PER_REPO - going} free branch slots; this group needs ${times}`);
    const cfg = await loadConfig();
    // every member is checked before anything is cut, so one that cannot run
    // refuses the whole start; a loadout's harness is every member's
    const lineup = memberProfiles(extra.loadout ? undefined : profiles, times).map((profile, i) => {
      if (profile && !hasProfile(agentRoutes(cfg).profiles, profile)) throw new HttpError(400, `unknown agent profile ${profile}`);
      const agent = agentFor(cfg, repo.path, "job", profile ? { profile } : undefined, { kind: "task", name: action });
      const harness = extra.loadout?.harness ?? agent.harness;
      if (action === "propose" && harness !== "claude") throw new HttpError(400, `plan, then build needs Claude Code; member ${i + 1} runs ${harness}`);
      return { profile, agent, harness };
    });
    for (const harness of new Set(lineup.map((member) => member.harness))) {
      await needHarness(state, harness, repo.path);
      // a fan-out is low work unless its start says otherwise (FR-036)
      needCapacity(state, harness, priority);
    }
    const resolved = extra.work ? { note, work: extra.work } : await issueNoteFor(repo, note);
    const group = await state.groups.create({ repoId: repo.id, repoPath: repo.path, action, note: resolved.note, autoLand, expectedMembers: times, startedAt: Date.now(), ...(pr ? { pr: true } : {}), ...(extra.reviewers ? { reviewers: extra.reviewers } : {}) });
    const cuts: BranchStart[] = [];
    const items: string[] = [];
    const runs: Run[] = [];
    const by = extra.by ?? deviceNameOf(state, typeof client === "string" ? client : null) ?? undefined;
    const who = extra.by ? {} : byWhom();
    /** each member's loadout files, removed again if the group does not start */
    const releases: (() => Promise<void>)[] = [];
    try {
      // a loadout's files for every member before anything is cut, so one
      // that cannot be planned or written refuses the whole start
      const equipped: { agent: AgentSettings; extras: StartExtras }[] = [];
      if (extra.loadout) {
        for (const member of lineup) {
          const got = await withLoadout(state, repo, extra.loadout, member.agent, {}, false);
          releases.push(got.release);
          equipped.push(got);
        }
      }
      for (let i = 0; i < times; i++) {
        const item = state.work.mint({ ...(resolved.work ?? { title: titleOf(resolved.note), from: { kind: "note" } }), repos: [repo.id] });
        items.push(item.id);
        const cut = await cutBranch(repo, resolved.note, false, item.id, state.warm);
        cut.branch.group = group.id;
        cuts.push(cut);
      }
      for (const [i, cut] of cuts.entries()) {
        const member = lineup[i];
        if (!member) throw new Error("a group member has no agent");
        const own = extra.loadout ? equipped[i] : { agent: member.agent, extras: {} };
        if (!own) throw new Error("a group member has no loadout");
        const run = state.runner.start(repo, action, ACTIONS[action], resolved.note, own.agent, by, undefined, cut, { ...own.extras, group: group.id, priority, ...(extra.parent ? { parent: extra.parent } : {}), ...who });
        runs.push(run);
        await state.groups.addMember(group.id, { run: run.id, origin: cut.branch.origin, profile: member.profile });
      }
      return state.groups.info().find(g => g.id === group.id) ?? group;
    } catch (error: unknown) {
      // Stop every member before removing any tree. Their final state events
      // must settle before records are forgotten, or they could resurrect one.
      const stopped = await Promise.allSettled(runs.map(run => state.runner.stopAndWait(run.id)));
      for (const result of stopped) if (result.status === "rejected") console.error(`groups: rollback stop: ${String(result.reason)}`);
      // a member that never started has no end to remove its files
      for (const release of releases) await release();
      await state.landing.idle();
      for (const cut of cuts) {
        try { await removeRunTree(repo.path, cut.branch.dir, cut.branch.name); }
        catch (cleanup: unknown) { console.error(`groups: rollback ${cut.branch.origin}: ${String(cleanup)}`); }
        await state.landing.forget(cut.branch.origin).catch(cleanup => console.error(`groups: rollback record ${cut.branch.origin}: ${String(cleanup)}`));
      }
      for (const run of runs) {
        try { state.runner.dismiss(run.id); }
        catch (cleanup: unknown) { console.error(`groups: rollback run ${run.id}: ${String(cleanup)}`); }
      }
      const message = error instanceof Error ? error.message : String(error);
      for (const id of items) state.work.close(id, "dropped", `the group did not start: ${message}`);
      await state.groups.remove(group.id).catch(cleanup => console.error(`groups: rollback group ${group.id}: ${String(cleanup)}`));
      if (error instanceof HttpError || isCapacityHeld(error)) throw error;
      if (error instanceof BranchCapError) throw new SlotsFullError(message);
      throw new HttpError(400, message);
    }
  });
}

/** A branch run's note when it opens with `#123` or an issue's URL: the
 *  GitHub issue, read with gh off the repo's GitHub remote (core/issue).
 *  Only here, after every refusal, so a run that cannot start never calls
 *  gh; a chat in the checkout that opens with `#12` keeps its words. */
async function issueNoteFor(repo: Repo, note: string): Promise<{ note: string; work?: WorkStart }> {
  const got = await resolveIssueNote(note, {
    slug: async () => (await githubRemote(repo))?.slug ?? null,
    gh: (args) => exec(["gh", ...args], { cwd: repo.path, timeoutMs: 30_000 }),
  });
  if ("error" in got) throw new HttpError(400, got.error);
  return {
    note: got.note,
    ...(got.issue
      ? { work: { title: got.issue.title, from: { kind: "issue", service: "github", key: `${got.issue.slug}#${got.issue.number}`, link: got.issue.url } } }
      : {}),
  };
}

/** A run on a branch of its own: a worktree under the config dir on
 *  `run/<work id>-<slug>`, cut from the default branch's tip, where the gates'
 *  setup runs before the agent starts. A warm worktree skips unchanged setup.
 *  The landing queue lands it later. */
async function startBranchRun(
  state: ServerState,
  repo: Repo,
  action: RunAction,
  note: string,
  agent: AgentSettings,
  by: string | undefined,
  pr = false,
  spec: ActionSpec = ACTIONS[action],
  extras: StartExtras = {},
  work: WorkStart = { title: titleOf(note), from: { kind: "note" } },
  valid?: () => boolean,
): Promise<Run> {
  const current = () => { if (valid && !valid()) throw new Error("the trigger no longer holds the flows lock"); };
  return withBranchStart(state, repo.id, async () => {
    current();
    const going = Math.max(branchSlotsTaken(state, repo.id), state.runner.branchSlotsFor(repo.id));
    if (going >= BRANCH_RUNS_PER_REPO) throw new SlotsFullError(`${repo.name} has ${going} branch runs going; wait for one to end`);
    // before the work item and the branch, so a held start leaves neither
    needCapacity(state, agent.harness, extras.priority ?? "interactive");
    const item = state.work.mint({ ...work, repos: [repo.id] });
    let start: BranchStart | undefined;
    try {
      start = await cutBranch(repo, note, pr, item.id, state.warm);
      if (extras.devTask) start = withDevTask(state, repo, start);
      current();
      const prepare = start.prepare;
      const owned = valid ? { ...start, prepare: async (say: (text: string) => void) => { await prepare?.(say); current(); } } : start;
      return await state.runner.start(repo, action, spec, note, agent, by, undefined, owned, extras);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      state.work.close(item.id, "dropped", `the run did not start: ${message}`);
      if (start) await removeRunTree(repo.path, start.branch.dir, start.branch.name);
      if (err instanceof Error && err.name === "StageAwayError") throw err;
      if (isCapacityHeld(err)) throw err;
      if (err instanceof BranchCapError) throw new SlotsFullError(err.message);
      if (err instanceof Error && err.name === "ChildRefusedError") throw new HttpError(409, message);
      if (!start && err instanceof HttpError) throw err;
      throw new HttpError(400, message);
    }
  });
}

/** What a coordinate run says where no isolated coordinator runner is set
 *  up (the Mac): it never runs unsandboxed. */
export const COORD_REFUSAL = "the coordinator runs only where an isolated coordinator runner is set up (docs/deploy.md, The coordinator)";
/** the coordinator's brief bundled with canopy; `<config dir>/coordinator.md` replaces it */
const COORD_BRIEF = join(import.meta.dir, "../../lib/coordinator.md");

/** The coordinator's brief, the prompt it starts from: the config dir's
 *  copy, else the bundled one, else the action's own line. Its last line
 *  says where Eric started the goal: at the repo, or from the top (`top`),
 *  with the repos he named and the files he brought. */
async function coordinatorBrief(repo: Repo, top?: { repos: readonly string[]; dir: string | null; files: readonly string[] }): Promise<string> {
  let brief = "";
  for (const file of [join(configDir(), "coordinator.md"), COORD_BRIEF]) {
    try {
      brief = (await readFile(file, "utf8")).trim();
    } catch {
      // the next one
    }
    if (brief) break;
  }
  const last = top ? goalTopLine(top.repos, top.dir, top.files) : goalRepoLine(repo.id);
  return withStandingRules(`${brief || ACTIONS.coordinate.task}\n\n${last}`, await standingRules());
}

/** Eric's standing rules for every manager, `~/.claude/manager.md`, read at
 *  each coordinator start so an edit applies to the next goal. A missing
 *  file is no rules; any other read error is logged once and is no rules. */
let rulesFailed = false;
async function standingRules(): Promise<string | null> {
  try {
    return await readFile(join(process.env["HOME"]?.trim() || homedir(), ".claude", "manager.md"), "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === "ENOENT") return null;
    if (!rulesFailed) {
      rulesFailed = true;
      console.error(`coordinator: could not read ~/.claude/manager.md, so no standing rules apply: ${err instanceof Error ? err.message : String(err)}`);
    }
    return null;
  }
}

/** What a goal started from the top brings beyond its text (FR-067): the
 *  repos Eric named, his files (named by `goalFileNames`), and the model and
 *  effort he picked over the coordinate route's. */
interface GoalStart {
  repos?: readonly string[];
  files?: readonly GoalFile[];
  model?: string;
  effort?: AgentEffort;
}

/** Starts a coordinator at a repo (FR-010), or from the top at the goal
 *  anchor (FR-067). It holds no repo, so no busy or workflow check applies,
 *  but a repo has one at a time; goals at the anchor go any number at once.
 *  It runs only through the isolated coordinator runner, on Claude Code with
 *  its permissions bypassed inside that sandbox, and gets a `coordinator`
 *  token bound to its run (read and plan, nothing more) and the address it
 *  reaches canopy at. The token is minted for the run's id before the run
 *  exists. A goal from the top that brings files gets them in its own folder
 *  (`goalFilesDir`), which the agent is given and which outlives the run. A
 *  start that fails revokes the token and removes both folders. */
async function startCoordinator(state: ServerState, repo: Repo, goal: string, client?: unknown, opts?: GoalStart): Promise<Run> {
  const top = isGoalAnchor(repo.id);
  if (!top) {
    if (repo.host) throw new HttpError(400, `a coordinator runs only on this machine; ${repo.name} is on ${repo.host}`);
    if (repo.forge) throw new HttpError(400, `${repo.name} is on the forge; a coordinator starts at a repo on this machine`);
    if (isSeedPath(state.root, repo.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
  }
  const { api, seeds } = coordRunnerOrRefuse(state);
  if (!goal.trim()) throw new HttpError(400, "write the goal first");
  const going = top ? undefined : state.runner.coordinatorFor(repo.id);
  if (going) throw new HttpError(409, `${repo.name} already has a coordinator going`);
  // Claude Code alone, in bypass mode; a route's extra flags are dropped,
  // since they could change the mode or bring MCP servers in. A goal from
  // the top takes the coordinate route with no repo's override (no path
  // matches ""), and the model and effort Eric picked over it.
  const routed = agentFor(await loadConfig(), top ? "" : repo.path, "coordinate");
  const agent: AgentSettings = { ...routed, harness: "claude", yolo: true, extra: "", ...(opts?.model ? { model: opts.model } : {}), ...(opts?.effort ? { effort: opts.effort } : {}) };
  const by = deviceNameOf(state, typeof client === "string" ? client : null) ?? undefined;
  const id = crypto.randomUUID().slice(0, 8);
  // its own folder under the coord runner's seeds, the same path in both
  // containers: no checkout, nothing of the repo's
  const cwd = join(seeds, id);
  const files = top ? (opts?.files ?? []) : [];
  // a files folder only for a goal that brings files
  const filesDir = files.length > 0 ? goalFilesDir(seeds, id) : null;
  const spec: ActionSpec = { ...ACTIONS.coordinate, task: await coordinatorBrief(repo, top ? { repos: opts?.repos ?? [], dir: filesDir, files: files.map((f) => f.name) } : undefined) };
  try {
    await mkdir(cwd, { mode: 0o700 });
    await chmod(cwd, 0o700);
  } catch (err) {
    throw new HttpError(500, `could not make the coordinator's folder ${cwd}: ${String(err instanceof Error ? err.message : err)}`);
  }
  let wrote = false;
  let minted: string | null = null;
  try {
    if (filesDir) {
      try {
        await writeGoalFiles(filesDir, files);
      } catch (err) {
        throw new HttpError(500, `could not write the goal's files to ${filesDir}: ${String(err instanceof Error ? err.message : err)}`);
      }
      wrote = true;
    }
    const { token, caller } = state.callers.mint("coordinator", { label: `coordinator ${repo.id}`, run: id, ...(actor() ? { user: actor()?.person } : {}) });
    minted = caller.id;
    return state.runner.start(repo, "coordinate", spec, goal, agent, by, undefined, undefined, { id, cwd, env: { CANOPY_API: api, CANOPY_TOKEN: token }, ...(filesDir ? { addDirs: [filesDir] } : {}), ...byWhom() });
  } catch (err) {
    if (minted) state.callers.revoke(minted).catch(() => {});
    await rm(cwd, { recursive: true, force: true }).catch(() => {});
    // writeGoalFiles removes a folder it made when it throws itself
    if (filesDir && wrote) await rm(filesDir, { recursive: true, force: true }).catch(() => {});
    if (err instanceof Error && err.name === "StageAwayError") throw err;
    if (err instanceof HttpError) throw err;
    throw new HttpError(400, String(err instanceof Error ? err.message : err));
  }
}

/** the coordinator runner's seeds, `CANOPY_COORD_ROOT`, when it is set */
function coordSeeds(): string | null {
  return process.env["CANOPY_COORD_ROOT"]?.trim() || null;
}

/** This backend's coordinator runner, its address for canopy and its seeds,
 *  or a 409 saying why it runs no coordinator: no runner's socket, callers
 *  not enforced or the runner down, or no address or seeds set. A start
 *  asks it first, and a new goal before it reads the form. */
function coordRunnerOrRefuse(state: ServerState): { api: string; seeds: string } {
  if (!process.env["CANOPY_COORD_SOCKET"]) throw new HttpError(409, COORD_REFUSAL);
  const unsafe = state.coordRefusal();
  if (unsafe) throw new HttpError(409, unsafe);
  const api = process.env["CANOPY_COORD_API"]?.trim();
  if (!api) throw new HttpError(409, "CANOPY_COORD_API is not set, so a coordinator would have no address to reach canopy at");
  const seeds = coordSeeds();
  if (!seeds) throw new HttpError(409, "CANOPY_COORD_ROOT is not set, so a coordinator would have no folder to start in");
  return { api, seeds };
}

/** A goal's files folder, the seeds it sits under and the plain files in
 *  it, for a coordinator started from the top; null for one started at a
 *  repo, which has none. */
async function goalFolder(state: ServerState, coordId: string): Promise<{ seeds: string; dir: string; files: string[] } | null> {
  const run = state.runner.get(coordId);
  const seeds = coordSeeds();
  if (!run || run.action !== "coordinate" || !isGoalAnchor(run.repoId) || !seeds) return null;
  const dir = goalFilesDir(seeds, coordId);
  return { seeds, dir, files: await goalFileList(dir) };
}

/** Takes the goals' files folders a week past their newest file whose
 *  coordinator is not going, that no run at work still reads, and that no
 *  branch's landing record holds for a later fix or follow-up
 *  (`liveGoalIds`, `pruneGoalFiles`): at each new goal and once at server
 *  start. A failure is logged and the next one tries again. */
async function pruneGoals(state: ServerState): Promise<void> {
  const seeds = coordSeeds();
  if (!seeds) return;
  const live = liveGoalIds(seeds, [...state.runner.list().filter(isRunActive), ...state.landing.info().runs]);
  try {
    await pruneGoalFiles(seeds, live, Date.now());
  } catch (err) {
    console.error(`coordinator: could not prune the goals' files: ${err instanceof Error ? err.message : String(err)}`);
  }
}

/** a goal's form over its bytes cap, with room for the form's own framing */
const GOAL_FORM_MAX = GOAL_LIMITS.bytes + 1024 * 1024;
const GOAL_TOO_BIG = `a goal's files come to over ${GOAL_LIMITS.bytes / (1024 * 1024)} MB`;

/** `POST /api/coordinator/new` (FR-067): a goal from the top, multipart, as
 *  the composer and the CLI send it. `goal` is its text; `repos[]` the repos
 *  Eric named, each a local repo this backend holds and not a seed; `file`
 *  or `files[]` his files; `model` and `effort` Claude Code's, over the
 *  coordinate route's. A backend that runs no coordinator refuses before
 *  the form is read, and everything is checked before anything is made. */
async function newGoal(state: ServerState, req: Request): Promise<Run> {
  // a backend that runs no coordinator says so before it takes an upload
  coordRunnerOrRefuse(state);
  const type = (req.headers.get("content-type") ?? "").toLowerCase();
  if (!type.startsWith("multipart/form-data")) throw new HttpError(415, "send a goal as multipart/form-data");
  // read no further than the cap: a form sent in chunks names no length to refuse it by
  const bytes = await bodyUpTo(req, GOAL_FORM_MAX);
  if (!bytes) throw new HttpError(413, GOAL_TOO_BIG);
  const form = await new Response(bytes, { headers: { "content-type": req.headers.get("content-type") ?? "" } }).formData().catch(() => null);
  if (!form) throw new HttpError(400, "the form could not be read");
  const text = (name: string): string => {
    const v = form.get(name);
    return typeof v === "string" ? v.trim() : "";
  };
  const goal = form.get("goal");
  const goalText = typeof goal === "string" ? goal : "";
  if (goalText.length > GOAL_LIMITS.goal) throw new HttpError(400, `the goal is over ${GOAL_LIMITS.goal} characters`);
  const named = form.getAll("repos[]").flatMap((v) => (typeof v === "string" && v.trim() ? [v.trim()] : []));
  if (named.length > GOAL_LIMITS.repos) throw new HttpError(400, `at most ${GOAL_LIMITS.repos} repos`);
  const repos = [...new Set(named)];
  for (const id of repos) {
    const repo = state.result.repos.find((r) => r.id === id);
    if (!repo) throw new HttpError(400, `no repo ${id} on this backend`);
    if (repo.host || repo.forge) throw new HttpError(400, `${id} is not a folder on this machine`);
    if (isSeedPath(state.root, repo.path)) throw new HttpError(400, `${id} is an incubator seed; a goal names repos`);
  }
  const uploads = [...form.getAll("file"), ...form.getAll("files[]")].flatMap((v) => (typeof v === "string" ? [] : [v]));
  if (uploads.length > GOAL_LIMITS.files) throw new HttpError(400, `at most ${GOAL_LIMITS.files} files`);
  if (uploads.reduce((n, f) => n + f.size, 0) > GOAL_LIMITS.bytes) throw new HttpError(413, GOAL_TOO_BIG);
  const model = text("model");
  if (model && !takesModel("claude", model)) throw new HttpError(400, `claude does not take model ${model}`);
  const asked = text("effort");
  if (asked && !takesEffort("claude", asked)) throw new HttpError(400, `claude does not take effort ${asked}`);
  const effort: AgentEffort | undefined = asked && takesEffort("claude", asked) ? asked : undefined;
  const names = goalFileNames(uploads.map((f) => f.name));
  const files = await Promise.all(uploads.map(async (f, i): Promise<GoalFile> => ({ name: names[i] ?? "file", data: new Uint8Array(await f.arrayBuffer()) })));
  const run = await startCoordinator(state, goalAnchor(state.root), goalText, text("client") || undefined, {
    repos,
    files,
    ...(model ? { model } : {}),
    ...(effort ? { effort } : {}),
  });
  void pruneGoals(state);
  return run;
}

/** Removes a coordinator's folder, `<CANOPY_COORD_ROOT>/<run id>`, once its
 *  run has ended or gone: that exact directory under the root and nothing
 *  else, never a link, and nothing for an id that is not a run id. */
async function dropCoordFolder(id: string): Promise<void> {
  const seeds = process.env["CANOPY_COORD_ROOT"]?.trim();
  if (!seeds || !isAbsolute(seeds) || !/^[0-9a-f]{8}$/.test(id)) return;
  const dir = join(seeds, id);
  if (dirname(dir) !== resolve(seeds)) return;
  try {
    if (!(await lstat(dir)).isDirectory()) return;
  } catch {
    return;
  }
  await rm(dir, { recursive: true, force: true }).catch(() => {});
}

/** A new branch off the default branch, its worktree made, and the setup
 *  line to run there before the first agent: what a branch run, or a flow
 *  on a branch, starts with. It uses a warm worktree when the pool has one.
 *  `from` cuts the branch at that commit instead of the default branch's
 *  tip (a fork starts where its original did, FR-043 plan 3); a warm
 *  worktree sits at the tip, so none is taken then. */
/** The pre-flight's toggle: the dev task starts in the worktree once setup
 *  is done, so it finds its dependencies. A dev task that will not start is
 *  said in the run and never fails it. */
function withDevTask(state: ServerState, repo: Repo, start: BranchStart): BranchStart {
  const { branch, prepare } = start;
  return {
    ...start,
    prepare: async (say) => {
      await prepare?.(say);
      try {
        const { trees } = await state.tasks.actIn(repo, { id: branch.origin, dir: branch.dir, branch: branch.name }, "start");
        const task = trees?.find((t) => t.tree?.id === branch.origin);
        say(`${task?.name ?? "the dev task"} started in the worktree${task?.port !== undefined ? ` on :${task.port}` : ""}`);
      } catch (err) {
        say(`the dev task did not start: ${err instanceof Error ? err.message : String(err)}`);
      }
    },
  };
}

/** a run worktree of `repo` by its branch id, from the landing record or the
 *  run that owns it; only ever the folder canopy itself cut for that id */
function runTreeOf(state: ServerState, repo: Repo, id: string): TaskTree | null {
  const rec = state.landing.info().runs.find((r) => r.id === id && r.repoPath === repo.path);
  const live = state.runner.list().find((r) => r.repoId === repo.id && r.branch?.origin === id)?.branch;
  const branch = rec?.branch ?? live?.name;
  const dir = runTreeDir(repo.path, id);
  return branch && (rec?.dir ?? live?.dir) === dir ? { id, dir, branch } : null;
}

async function cutBranch(repo: Repo, note: string, pr: boolean, work: string, pool: WarmPool, from?: string): Promise<BranchStart> {
  const target = await defaultBranch(repo.path);
  const tip = target ? await revOf(repo.path, `refs/heads/${target}`) : null;
  if (!target || !tip) throw new HttpError(400, `${repo.name} has no main or master branch to cut a run's branch from`);
  const base = from === undefined || from === tip ? tip : await revOf(repo.path, from);
  if (!base) throw new HttpError(400, `the commit the original run started from, ${from}, is gone from ${repo.name}`);
  const id = crypto.randomUUID().slice(0, 8);
  const name = workBranchName(work, note);
  const dir = runTreeDir(repo.path, id);
  if (existsSync(dir) || await revOf(repo.path, `refs/heads/${name}`)) throw new HttpError(409, "the run's branch or worktree exists already");
  // Check readiness before take: an unowned backend can still start cold.
  // A rejected take may have moved its destination, so it must never fall back.
  const take: Take = pool.ready && base === tip
    ? await pool.take(repo.path, dir, name, base)
    : { took: false, wanted: warmFor(await loadConfig(), repo.path) > 0 };
  try {
    if (!take.took) await addRunTree(repo.path, dir, name, base);
  } catch (err) {
    // git can leave the new tree/branch behind when a checkout hook fails.
    await removeRunTree(repo.path, dir, name).catch(() => {});
    throw new HttpError(500, `could not make the run's worktree: ${String(err instanceof Error ? err.message : err)}`);
  }
  // read from the main checkout, so a run cannot change its own setup
  let setup: string | undefined;
  let gatesWhy: string | null = null;
  try {
    setup = (await readGates(repo.path)).setup;
  } catch (err) {
    gatesWhy = String(err instanceof Error ? err.message : err);
  }
  const prepare = async (say: (text: string) => void): Promise<void> => {
    if (gatesWhy) say(`no setup run: ${gatesWhy}`);
    if (!setup || (take.took && !take.setupAgain)) return;
    say(`$ ${setup}`);
    const r = await runGate(dir, setup);
    if (r.exit !== 0) throw new Error(`${setup} exited ${r.exit ?? "on a signal"}${r.output ? `: ${r.output.split("\n").slice(-3).join(" ")}` : ""}`);
  };
  const startNote = take.took ? "started in a warm worktree" : take.wanted ? (setup ? "no warm worktree; setup will run" : "no warm worktree") : undefined;
  return {
    ...(startNote ? { startNote } : {}),
    branch: { name, target, base, dir, state: "working", origin: id, work, ...(pr ? { openPr: true as const } : {}) },
    prepare,
  };
}

/** The fork of a finished run (FR-043 plan 3): a new branch run on the same
 *  repo, cut from the commit the original started at, that goes on from
 *  one of the original's steps, or from its end, with the original's
 *  context. How it gets that context is decided here and kept on the run
 *  as `forkOf.how`. A Claude run forked onto Claude resumes a copy of its
 *  transcript cut after the step, placed where the CLI looks for the
 *  fork's worktree and removed when the run ends (`cut`; probes P2 and P3
 *  of the spec); from its end, or when the step is not in the transcript,
 *  the whole session is resumed under a new id and the cut is said in
 *  words (`whole`, probe P1). A Codex run forked onto Codex has its thread
 *  forked (`whole`, probe P4). Anything else (the other harness, no session
 *  or transcript left) starts fresh from a fenced brief of the steps to
 *  there (`brief`, `core/handoff.ts`). Under every other rule a fork is a
 *  new run: the branch slots, the governor (interactive), the landing
 *  queue's review when it lands. The body: `run`, the original's id;
 *  `step`, a step's id or its number from 1, absent for the end; `profile`,
 *  an agent profile for the fork; `note`, words for it; `client`. */
async function startForkRun(state: ServerState, b: Record<string, unknown>, client: unknown): Promise<Run> {
  const id = typeof b["run"] === "string" ? b["run"] : "";
  if (!RUN_ID.test(id)) throw new HttpError(400, "run must be a run id");
  const live = state.runner.get(id);
  if (live && isRunActive(live)) throw new HttpError(409, "the run is still going; fork it once it has ended");
  let found: Run | null = live ?? null;
  if (!found) { await state.readyRunlog(); found = await readKeptRun(runsDir(), id); }
  if (!found) throw new HttpError(404, "no run by that id");
  const original: Run = found;
  if (original.action === "coordinate") throw new HttpError(400, "a coordinator is not forked; one of its cards' runs is");
  const repo = state.result.repos.find((r) => r.id === original.repoId);
  if (!repo) throw new HttpError(404, `${original.repoId} is not in the last scan`);
  if (repo.host) throw new HttpError(400, `agent runs only work on this machine; ${repo.name} is on ${repo.host}`);
  if (repo.forge) throw new HttpError(400, `${repo.name} is on the forge; an agent runs in a folder on this machine`);
  if (isSeedPath(state.root, repo.path)) throw new HttpError(400, "an incubator seed's runs work in the seed, not on a branch");
  const userNote = typeof b["note"] === "string" ? b["note"].trim() : "";
  // where the original worked: its worktree, spelled from its origin rather
  // than read off the record, whose paths a kept run has redacted
  const originalCwd = original.branch ? runTreeDir(repo.path, original.branch.origin) : repo.path;
  // the steps as the replay bar numbers them: the record's with the asks
  // placed among them, or folded out of the wire for a record a restart
  // left empty; the record alone when no wire is kept
  let steps: readonly RunStep[] = original.steps;
  const wire = await readWire(runsDir(), id).catch(() => null);
  if (wire) steps = replayWire(wire, original, { cwd: originalCwd, home: homedir() }).steps;
  const stepRaw = b["step"];
  let step: RunStep | null = null;
  if (typeof stepRaw === "number") {
    if (!Number.isInteger(stepRaw) || stepRaw < 1 || stepRaw > steps.length) throw new HttpError(400, steps.length ? `step must be 1 to ${steps.length}` : "the run has no steps to fork at");
    step = steps[stepRaw - 1] ?? null;
  } else if (typeof stepRaw === "string" && stepRaw) {
    step = steps.find((s) => s.id === stepRaw) ?? null;
    if (!step) throw new HttpError(400, `no step ${stepRaw} in run ${id}`);
  } else if (stepRaw !== undefined && stepRaw !== null) {
    throw new HttpError(400, "step must be a step's id or its number");
  }
  const index = step ? steps.indexOf(step) : steps.length;
  const at = step ? index + 1 : steps.length;
  const cfg = await loadConfig();
  const profile = b["profile"];
  if (profile !== undefined && profile !== null && (typeof profile !== "string" || !hasProfile(agentRoutes(cfg).profiles, profile))) throw new HttpError(400, `unknown agent profile ${String(profile)}`);
  const action: RunAction = original.action === "propose" ? "propose" : "ask";
  const routed = agentFor(cfg, repo.path, "job", typeof profile === "string" ? { profile } : undefined, { kind: "task", name: action });
  // a fork of a loadout run starts with the loadout, rebuilt from the run's equip (so a kit.json
  // that changed since does not matter); the plan is read now so its harness decides the context.
  // A profile named for the fork is this start's own pick and beats it (FR-083).
  const forkLoadout = original.equip && typeof profile !== "string" ? loadoutOfEquip(original.equip, original.harness) : null;
  const agent = forkLoadout ? (await planLoadout(state, repo, forkLoadout, routed)).agent : routed;
  if (action === "propose" && agent.harness !== "claude") throw new HttpError(400, "plan, then build needs Claude Code");
  await needHarness(state, agent.harness, repo.path);
  const by = deviceNameOf(state, typeof client === "string" ? client : null) ?? undefined;
  // how the fork gets its context
  const isWork = (s: RunStep): boolean => s.kind === "text" || s.kind === "tool";
  let how: ForkHow = "brief";
  let resume: string | undefined;
  let cut: { id: string; lines: string[] } | null = null;
  const session = original.session;
  if (session !== undefined && isSessionId(session) && original.harness === agent.harness) {
    if (agent.harness === "codex") {
      how = "whole";
      resume = session;
    } else if (agent.harness === "claude") {
      let lines: string[] | null = null;
      for (const file of await transcriptPaths(originalCwd, session)) lines ??= await readTranscript(file);
      if (lines) {
        how = "whole";
        resume = session;
        // the step's line, or the nearest work step before a note's
        const target = step ? steps.slice(0, index + 1).reverse().find(isWork) : undefined;
        if (target) {
          const forkId = crypto.randomUUID();
          const kept = cutTranscript(lines, target, originalCwd, forkId, steps.slice(0, steps.indexOf(target)));
          if (kept) {
            how = "cut";
            resume = forkId;
            cut = { id: forkId, lines: kept };
          }
        }
      }
    }
  }
  const slug = userNote || original.note;
  return withBranchStart(state, repo.id, async () => {
    const going = Math.max(branchSlotsTaken(state, repo.id), state.runner.branchSlotsFor(repo.id));
    if (going >= BRANCH_RUNS_PER_REPO) throw new SlotsFullError(`${repo.name} has ${going} branch runs going; wait for one to end`);
    needCapacity(state, agent.harness, "interactive");
    const item = state.work.mint({ title: `fork of ${id}: ${titleOf(original.note) || original.verb}`, from: { kind: "note" }, repos: [repo.id] });
    let start: BranchStart | undefined;
    let copy: string | null = null;
    let release: (() => Promise<void>) | undefined;
    try {
      start = await cutBranch(repo, slug, false, item.id, state.warm, original.branch?.base);
      const branch = start.branch;
      const where = step ? `step ${at} of ${steps.length} ("${stepWords(step)}")` : "its end";
      let note = userNote;
      let message: string | undefined;
      if (how === "brief") {
        // a fresh run: the brief rides in the note, which the usual framing wraps
        note = `${handoffBrief({ ...original, steps: [...steps] }, step, { repoName: repo.name })}\n\n${userNote || "Go on from where that run was forked, in this worktree."}`;
      } else {
        const head = how === "cut"
          ? `This run is a fork of the session so far, taken at ${where}: the record ends there, and nothing after it happened in this run.`
          : step
            ? `This run is a fork of the session so far, taken at ${where}: go on from that point and disregard everything after it, which belongs to the original run.`
            : "This run is a fork of the session so far, taken at its end.";
        const tree = "It works in a fresh worktree now, cut from the commit the original run started at: none of the files the original changed are changed here, so redo what still matters before building on it.";
        message = [head, tree, branchLine(branch), userNote ? `Note from the user:\n${userNote}` : "Go on from there."].join("\n\n");
      }
      if (cut) copy = await placeCut(branch.dir, cut.id, cut.lines);
      const forkOf: RunFork = { run: id, ...(step ? { step: step.id } : {}), at, how };
      const file = copy;
      const base: StartExtras = { forkOf, ...(file ? { cleanup: () => removeCut(file) } : {}) };
      const equipped = forkLoadout ? await withLoadout(state, repo, forkLoadout, routed, base, false) : null;
      release = equipped?.release;
      return state.runner.start(repo, action, ACTIONS[action], note, equipped?.agent ?? agent, by, undefined, {
        ...start,
        ...(message !== undefined ? { message } : {}),
        ...(resume !== undefined ? { resume, fork: true as const } : {}),
      }, { ...(equipped?.extras ?? base), ...byWhom() });
    } catch (err) {
      await release?.();
      const text = err instanceof Error ? err.message : String(err);
      state.work.close(item.id, "dropped", `the fork did not start: ${text}`);
      if (copy) await removeCut(copy).catch(() => {});
      if (start) await removeRunTree(repo.path, start.branch.dir, start.branch.name).catch(() => {});
      if (err instanceof Error && err.name === "StageAwayError") throw err;
      if (isCapacityHeld(err)) throw err;
      if (err instanceof BranchCapError) throw new SlotsFullError(err.message);
      if (!start && err instanceof HttpError) throw err;
      throw new HttpError(400, text);
    }
  });
}

/** A side question beside a live run (FR-077): a chat forked from the run's
 *  session as it stands, in the folder the run works in. The run gets no
 *  message and works on, and its timeline never shows the question. `b`:
 *  `id`, the run; `text`, the question; `model`, one for this thread alone
 *  (the repo's chat route's otherwise); `client`. The chat runs on the
 *  run's harness, whose session it forks, with no loadout and none of
 *  canopy's tools. */
async function startSideQuestion(state: ServerState, b: Record<string, unknown>, client: unknown): Promise<Run> {
  const id = typeof b["id"] === "string" ? b["id"] : "";
  if (!RUN_ID.test(id)) throw new HttpError(400, "id must be a run id");
  const text = typeof b["text"] === "string" ? b["text"] : "";
  if (!text.trim()) throw new HttpError(400, "write the question first");
  const model = b["model"];
  if (model !== undefined && typeof model !== "string") throw new HttpError(400, "model must be a model's name");
  const parent = state.runner.get(id);
  if (!parent) throw new HttpError(404, "no such run");
  const refused = sideRefusal(parent);
  if (refused) throw new HttpError(409, refused);
  const repo = state.result.repos.find((r) => r.id === parent.repoId);
  if (!repo) throw new HttpError(404, `${parent.repoId} is not in the last scan`);
  if (model !== undefined && !takesModel(parent.harness, model)) throw new HttpError(400, `${HARNESS[parent.harness].label} does not take model ${model}`);
  const routed = agentFor(await loadConfig(), repo.path, "chat", { harness: parent.harness });
  const agent = model !== undefined ? { ...routed, model } : routed;
  await needHarness(state, parent.harness, repo.path);
  const by = deviceNameOf(state, typeof client === "string" ? client : null) ?? undefined;
  return steering(() => state.runner.side(id, text, agent, by));
}

/** A "fix it" run on a branch the landing queue sent back: Claude resumes
 *  the branch's last session with the reason; anything else starts fresh
 *  with the run's note and the reason. Same worktree, same branch. */
async function startFixRun(state: ServerState, rec: LandingRun, entry: LandEntry, how: FixStart = {}): Promise<Run> {
  return startBranchFix(state, rec, fixPrompt(entry), `fix it: ${landWord(entry, [entry])}`, true, how);
}

/** What a fix on a branch starts with beyond its words: who may go first
 *  (FR-036; a group's member is low, anything else interactive unless it
 *  says), and the coordinator a resumed child belongs to. */
interface FixStart {
  priority?: Priority;
  parent?: string;
}

/** A fix on a branch: Claude resumes the branch's last session with
 *  `reason`; anything else starts fresh with the run's note and it. Same
 *  worktree, same branch. A PR's fix (FR-011) says canopy pushes, so the
 *  landing queue's branch paragraph stays off its resumed message. Every
 *  run through here is a later run on its work item's branch, so the
 *  item's notes go ahead of the message as fenced data (FR-037). */
async function startBranchFix(state: ServerState, rec: LandingRun, reason: string, note: string, queueLine: boolean, how: FixStart = {}): Promise<Run> {
  const repo = state.result.repos.find((r) => r.id === rec.repoId);
  if (!repo) throw new HttpError(404, `${rec.repoId} is not in the tree`);
  const cfg = await loadConfig();
  // a group's member stays on its own profile, so a fix does not blur the compare
  const memberProfile = state.groups.info().find((g) => g.id === rec.group)?.members.find((m) => m.origin === rec.id)?.profile;
  const profile = memberProfile && hasProfile(agentRoutes(cfg).profiles, memberProfile) ? memberProfile : undefined;
  const agent = agentFor(cfg, repo.path, "job", profile ? { profile } : undefined, { kind: "task", name: "ask" });
  // a run that started with a loadout is fixed with it, rebuilt from its
  // equip, and runs the loadout's harness, which may not be the route's: the
  // harness and the governor are asked of that one, before anything is written
  const fixLoadout = rec.equip ? loadoutOfEquip(rec.equip, rec.harness) : null;
  const harness = fixLoadout ? fixLoadout.harness : agent.harness;
  await needHarness(state, harness, repo.path);
  const priority: Priority = how.priority ?? (rec.group ? "low" : "interactive");
  needCapacity(state, harness, priority);
  const b = { name: rec.branch, target: rec.target, base: rec.base, dir: rec.dir, state: "working" as const, origin: rec.id, ...(rec.work ? { work: rec.work } : {}), ...(rec.group ? { group: rec.group } : {}) };
  const resume = harness === "claude" && rec.harness === "claude" ? rec.session : undefined;
  const notes = rec.work ? state.work.get(rec.work)?.notes ?? [] : [];
  const fence = handoffFence(notes);
  const resumed = queueLine ? `${reason}\n\n${branchLine(b)}` : reason;
  // a resumed session read the brief when it began; a fresh one needs it again
  const holdsTools = rec.canopyTools === true && !toolsRefusal(state, repo);
  const askSpec = holdsTools && !resume ? { ...ACTIONS.ask, brief: await toolsBrief() } : ACTIONS.ask;
  const message = resume ? (fence ? `${fence}\n\n${resumed}` : resumed) : branchPrompt(repo, askSpec, `${rec.note}\n\n${reason}`, b, notes);
  // a fix of a child stays one, a run that held tools gets a fresh token,
  // and one given a goal's files folder keeps it while the folder is there
  // (the coordinator can remove its goal's folder, and a prune can take it)
  const parent = how.parent ?? rec.parent;
  const addDirs = (rec.addDirs ?? []).filter((d) => existsSync(d));
  const base: StartExtras = {
    ...(rec.group ? { group: rec.group } : {}),
    ...(priority !== "interactive" ? { priority } : {}),
    ...(parent ? { parent } : {}),
    ...(rec.depth ? { depth: rec.depth } : {}),
    ...(addDirs.length > 0 ? { addDirs } : {}),
  };
  const tools: { agent?: AgentSettings; extras: StartExtras; release: () => Promise<void> } = fixLoadout
    ? await withLoadout(state, repo, fixLoadout, agent, base, holdsTools)
    : holdsTools ? await runTools(state, repo, base) : { extras: base, release: async () => {} };
  try {
    return state.runner.start(repo, "ask", ACTIONS.ask, note, tools.agent ?? agent, undefined, undefined, {
      branch: b,
      message,
      ...(resume ? { resume } : {}),
    }, { ...tools.extras, ...byWhom() });
  } catch (err) {
    await tools.release();
    if (err instanceof Error && err.name === "StageAwayError") throw err;
    if (isCapacityHeld(err)) throw err;
    // full branch slots clear on their own: a 409 to a route, a wait to a card
    if (err instanceof BranchCapError) throw new SlotsFullError(err.message);
    throw new HttpError(400, String(err instanceof Error ? err.message : err));
  }
}

/** Whether a writer works on the branch `origin`, or is about to: a live
 *  run on it or one the stall watchdog is resuming, an active flow on it,
 *  or a later run between its check and its start. A follow-up, a stopped
 *  flow's pickup, a trigger event's resume, a Linear session's message, a
 *  landing "fix it" and a card's resume after the limit each refuse while
 *  it holds, and the PR watch neither rebases, fixes nor merges. */
function branchBusy(state: ServerState, origin: string): boolean {
  if (state.branchStarting.has(origin)) return true;
  if (state.runner.list().some((r) => r.branch?.origin === origin && (isRunActive(r) || state.stalls.starting(r.id)))) return true;
  return state.flows.list().some((f) => f.branch?.origin === origin && isFlowActive(f));
}

/** Whether run `id` still goes, as the landing queue and the PR watch read
 *  it: live, stopped by the stall watchdog and being resumed (followed to
 *  the run that resumed it), on a branch a later run is starting on, or on
 *  a branch a flow still works, gated between steps or picked up and not
 *  yet into its step's run. */
function runGoing(state: ServerState, id: string): boolean {
  if (state.stalls.starting(id)) return true;
  const run = state.runner.get(state.stalls.latest(id));
  const origin = run?.branch?.origin ?? state.landing.record(id)?.id ?? id;
  if (state.branchStarting.has(origin)) return true;
  if (state.flows.list().some((f) => f.branch?.origin === origin && isFlowActive(f))) return true;
  return run !== undefined && isRunActive(run);
}

/** Starts a run on a branch with the branch marked as starting, so a check
 *  made while `start` awaits its config, harness and loadout sees the
 *  branch taken. The mark goes once the runner holds the run, or the start
 *  failed. The caller adds nothing async between its check and this. */
async function startingOn(state: ServerState, origin: string, start: () => Promise<Run>): Promise<Run> {
  state.branchStarting.add(origin);
  try {
    return await start();
  } finally {
    state.branchStarting.delete(origin);
  }
}

/** Why a stopped branch flow may not be picked up now, or null, for the
 *  pickup route and a trigger event's resume alike: never while another
 *  writer works on its branch, while the branch has a landing entry
 *  (queued, sent back or landed), or while the PR watch holds its PR, said
 *  in a follow-up's words (`pickupRefusal` in core). Anything else is
 *  `Flows.pickUp`'s to say. */
function flowPickupRefusal(state: ServerState, id: string): string | null {
  const flow = state.flows.get(id);
  if (!flow?.branch || flow.status !== "stopped") return null;
  const origin = state.landing.record(flow.branch.origin)?.id ?? flow.branch.origin;
  return pickupRefusal(state.landing.info().entries.find((e) => e.id === origin), branchBusy(state, origin), state.prs.holds(origin));
}

/** `POST /api/landing/followup`: a later run on a branch that settled
 *  outside the landing queue (ready, stopped or failed), with Eric's words
 *  as the reason, or with none to resume it. Refused while a writer works
 *  on the branch or is starting on it (`branchBusy`), while its kept flow
 *  is stopped, while the PR watch holds its PR, and while the branch has a
 *  landing entry (`followupRefusal`). It keeps the record's parent, so a
 *  coordinator's card takes the run back, and its loadout, which
 *  `startBranchFix` rebuilds from the record's equip. */
async function startFollowup(state: ServerState, body: Record<string, unknown>): Promise<{ run: Run }> {
  const id = body["id"];
  const note = body["note"];
  if (typeof id !== "string" || !id) throw new HttpError(400, "id is required");
  if (note !== undefined && typeof note !== "string") throw new HttpError(400, "note must be text");
  const rec = state.landing.record(id);
  const origin = rec?.id ?? id;
  const entry = state.landing.info().entries.find((e) => e.id === origin);
  const refused = followupRefusal(rec, entry, branchBusy(state, origin), id, {
    pr: state.prs.holds(origin),
    flowStopped: state.flows.list().some((f) => f.branch?.origin === origin && f.status === "stopped"),
  });
  if (refused) throw new HttpError(refused.status, refused.error);
  // the refusal above covers a missing record; this tells the types so
  if (!rec) throw new HttpError(404, `canopy holds no branch ${id}`);
  const said = note?.trim() ?? "";
  const reason = said || "Carry on with the task from where you stopped.";
  return { run: await startingOn(state, rec.id, () => startBranchFix(state, rec, reason, said ? "follow-up" : "resume", rec.pr === undefined, { priority: "interactive" })) };
}

/** How a trigger runs its workflow. A plain one-step workflow is the action
 *  its branch run starts with: the step's task, tools and turns, no one to
 *  answer it, and a PR when it settles ready. Anything more is a flow on a
 *  branch, every step unattended the same way. Read from the bundled and
 *  user workflows only, like a fleet's: repo modes decide whether a step
 *  may start, while its task still comes from the trusted workflow file. */
async function triggerSpec(name: string, repo: Repo): Promise<{ kind: "run"; spec: ActionSpec; workflow: string; profile?: string } | { kind: "flow"; workflow: Workflow } | string> {
  const base = findWorkflow(await loadWorkflows({ path: "", host: "none" }), name);
  if (!base) return `unknown workflow: ${name}`;
  const wf = await withRepoModes(repo, base);
  const step = triggerPlan(wf);
  if (typeof step === "string") return step;
  if (step.kind === "flow") return { kind: "flow", workflow: { ...wf, unattended: TRIGGER_UNATTENDED, agentRole: "job" } };
  return {
    kind: "run",
    workflow: wf.name,
    ...(wf.steps[0]?.agent ? { profile: wf.steps[0].agent } : {}),
    spec: {
      ...ACTIONS.ask,
      label: wf.label,
      verb: wf.verb,
      blurb: wf.blurb,
      allowedTools: step.tools,
      maxTurns: step.turns,
      expectsChange: wf.expectsChange,
      task: step.task,
      unattended: TRIGGER_UNATTENDED,
    },
  };
}

const TRIGGER_UNATTENDED =
  "No one answers this run: it is canopy's trigger run, started by an outside event. Do not ask questions or use tools outside your allowed list. When you cannot finish, commit nothing you are unsure of and say what stopped you.";

/** Where a github or forgejo rule reads its issues: the repo's slug on the
 *  rule's forge and, for Forgejo, a token (`own`, the rule's `tokenEnv`
 *  value, else the configured forge source's, else CANOPY_FORGEJO_TOKEN).
 *  GitHub is read with gh off the repo's GitHub remote, as the issue start
 *  is; Forgejo through its API on the remote whose host is the rule's `api`. */
async function issueForge(
  state: ServerState,
  rule: TriggerRule,
  repo: Repo,
  own: string | undefined,
): Promise<{ kind: "github"; slug: string; gh: GhRun } | { kind: "forgejo"; slug: string; token: string }> {
  if (rule.source === "github") {
    const remote = await githubRemote(repo);
    if (!remote) throw new Error(`${repo.id} has no GitHub remote`);
    return { kind: "github", slug: remote.slug, gh: (args) => exec(["gh", ...args], { cwd: repo.path, timeoutMs: 30_000 }) };
  }
  const host = new URL(rule.api).hostname.toLowerCase();
  const hostOf = (url: string): string | null => {
    try {
      return new URL(apiBase(url)).hostname.toLowerCase();
    } catch {
      return null;
    }
  };
  const urls = repo.remotes ?? (await listRemotes(repo.path)).map((r) => r.url);
  const ref = urls.map(parseRemote).find((r) => r !== null && r.host.toLowerCase() === host);
  if (!ref) throw new Error(`${repo.id} has no remote on ${host}`);
  const source = state.sources.map((rt) => rt.src).find((s) => s.kind === "forgejo" && hostOf(s.url) === host);
  const token = own?.trim() || (await readToken(source?.kind === "forgejo" ? source : {}));
  if (!token) throw new Error(`no token for ${host}: set tokenEnv on the ${rule.name} rule, or add the forge as a source with a token file`);
  return { kind: "forgejo", slug: `${ref.owner}/${ref.name}`, token };
}

/** A trigger event's branch run, or its flow on a branch, after the checks a
 *  branch run route makes; a repo whose branch slots are full answers busy,
 *  and the event waits. A flow counts for a slot from its start to its end,
 *  checks and gates between steps included. Queue events keep their branch
 *  for local landing; PR events open a pull request when ready. */
async function startTriggerRun(state: ServerState, event: TriggerEvent, repo: Repo, valid: () => boolean, priority: Priority = "low"): Promise<StartOutcome> {
  const current = () => { if (!valid()) throw new Error("the trigger no longer holds the flows lock"); };
  current();
  if (repo.host) throw new Error(`${repo.name} is on ${repo.host}; a trigger runs only on this machine`);
  if (repo.forge) throw new Error(`${repo.name} is on the forge; a trigger runs in a folder on this machine`);
  if (isSeedPath(state.root, repo.path)) throw new Error(`${repo.name} is an incubator seed`);
  // a trigger's run is low work (FR-036), and always Claude Code's: a held
  // start stays queued with the governor's words, before anything is read
  try { needCapacity(state, "claude", priority); }
  catch (err) { if (isCapacityHeld(err)) return { busy: err.message }; throw err; }
  const extras = priority === "interactive" ? {} : { priority };
  const got = await triggerSpec(event.workflow, repo);
  current();
  if (typeof got === "string") throw new Error(got);
  const going = Math.max(branchSlotsTaken(state, repo.id), state.runner.branchSlotsFor(repo.id));
  if (going >= BRANCH_RUNS_PER_REPO) return { busy: `${repo.name} has ${going} branch runs going` };
  const cfg = await loadConfig();
  const profiles = got.kind === "run" ? [got.profile] : got.workflow.steps.filter((s) => s.body).map((s) => s.agent);
  for (const profile of profiles) {
    if (profile && !hasProfile(agentRoutes(cfg).profiles, profile)) throw new Error(`unknown agent profile ${profile}`);
  }
  const select = (profile: string | undefined) => claudeStepAgent(cfg, repo.path, profile, event.workflow, "a trigger run needs Claude Code");
  for (const profile of profiles) {
    const agent = select(profile);
    if (agent.harness !== "claude") throw new Error(`${repo.name}'s trigger names profile ${profile ?? ""}, which runs ${agent.harness}; a trigger run needs Claude Code`);
    await needHarness(state, agent.harness, repo.path);
    current();
  }
  const pr = opensPr(event);
  const work: WorkStart = { title: event.title, from: { kind: "trigger", event: event.id } };
  if (got.kind === "run") {
    try { return { run: await startBranchRun(state, repo, "ask", event.note, select(got.profile), `trigger ${event.rule}`, pr, got.spec, extras, work, valid) }; }
    catch (err) { if (err instanceof SlotsFullError || isCapacityHeld(err)) return { busy: err.message }; throw err; }
  }
  return withBranchStart(state, repo.id, async () => {
    current();
    const going = Math.max(branchSlotsTaken(state, repo.id), state.runner.branchSlotsFor(repo.id));
    if (going >= BRANCH_RUNS_PER_REPO) return { busy: `${repo.name} has ${going} branch runs going` };
    const item = state.work.mint({ ...work, repos: [repo.id] });
    let start: BranchStart | undefined;
    try {
      start = await cutBranch(repo, event.note, pr, item.id, state.warm);
      current();
      const prepare = start.prepare;
      const owned = { ...start, prepare: async (say: (text: string) => void) => { await prepare?.(say); current(); } };
      return { flow: state.flows.start(repo, got.workflow, event.note, select, { branch: owned, priority }) };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      state.work.close(item.id, "dropped", `the run did not start: ${message}`);
      if (start) await removeRunTree(repo.path, start.branch.dir, start.branch.name);
      throw err;
    }
  });
}

/** The repo's branch slots taken, as a trigger counts them: its branch runs
 *  outside a flow, and each branch flow from its start to its end. */
function branchSlotsTaken(state: ServerState, repoId: string): number {
  const runs = state.runner.branchRunsFor(repoId).flatMap((run) => run.branch && !run.branch.held ? [run.branch.origin] : []);
  const flows = state.flows.list().flatMap((flow) => flow.repoId === repoId && flow.branch && isFlowActive(flow) ? [flow.branch.origin] : []);
  return new Set([...runs, ...flows]).size;
}

/** What the landing queue and the PR watch know of a branch by its origin,
 *  for a coordinator's card: its queue entry, its PR and whether that PR
 *  merged, the sort's verdict, whether it opens a PR in place of the queue,
 *  and the record's branch state and last run's end while the queue keeps
 *  the record. A merged PR's watch stays for the list after its record goes. */
function branchFacts(state: ServerState, origin: string): ChildBranch {
  const rec = state.landing.record(origin);
  const entries = state.landing.info().entries;
  const entry = entries.find((e) => e.id === origin);
  const pr = state.prs.info().find((w) => w.id === origin);
  return {
    ...(entry ? { entry, entries } : {}),
    ...(pr ? { prUrl: pr.url } : {}),
    ...(pr?.state?.status === "merged" ? { prMerged: true as const } : {}),
    ...(pr?.state?.status === "closed" ? { prClosed: true as const } : {}),
    ...(rec?.review ? { verdict: rec.review.verdict } : {}),
    ...(rec?.openPr ? { openPr: true } : {}),
    ...(rec ? { branchState: rec.state, ...(rec.endedAt !== undefined ? { branchEnded: rec.endedAt } : {}) } : {}),
    // dropped with its worktree, or landed or merged (which the entry or the PR says)
    ...(!rec ? { gone: true as const } : {}),
  };
}

/** The workflows a coordinator's card in a repo may name: the bundled and
 *  user ones that parse and are listed, and with `withRepo` the repo's own
 *  as well, each marked. The two lists are read apart, since a repo's own
 *  replaces a bundled one of its name in the merged list, and a coordinator
 *  still names the bundled one. */
async function coordWorkflowNames(state: ServerState, repoId: string, withRepo: boolean): Promise<{ name: string; fromRepo: boolean }[]> {
  const usable = (list: WorkflowEntry[]) => list.flatMap((e) => (e.ok && e.workflow.listed !== false ? [e.workflow] : []));
  const shared = usable(await loadWorkflows({ path: "", host: "none" })).map((w) => ({ name: w.name, fromRepo: false }));
  if (!withRepo) return shared;
  const repo = state.result.repos.find((r) => r.id === repoId);
  if (!repo || repo.host || repo.forge) return shared;
  const own = usable(await loadWorkflows(repo)).filter((w) => w.source === "repo").map((w) => ({ name: w.name, fromRepo: true }));
  return [...shared, ...own];
}

/** A card that starts a run of its own: any card but a project card, whose
 *  action is no run's (FR-067 plan 3). */
type RunCard = CoordTask & { action: RunCardAction };

/** A coordinator's card as a branch run (FR-010): the repo's agent on its
 *  job route, `by` coordinator and `parent` the coordinator, set before the
 *  run is first heard of. It lands through the landing queue, never opening
 *  a PR on its own: canopy has no per-repo setting for that yet, and "open
 *  PR" on the ready run still can. A repo whose branch slots are full
 *  answers busy, and the card waits. A card that names a kept tree runs in
 *  place there instead (`startCoordTree`, FR-067). A project card starts no
 *  run: it is refused here, since it starts in the incubator. */
async function startCoordChild(state: ServerState, coordId: string, task: CoordTask, priority: Priority = "normal"): Promise<RunStart> {
  if (!isRunCard(task)) throw new Error(`${task.id} is a project card; it starts in the incubator`);
  const repo = state.result.repos.find((r) => r.id === task.repo);
  if (!repo) throw new Error(`${task.repo} is no longer in the tree`);
  if (repo.host || repo.forge) throw new Error(`${repo.name} is not a folder on this machine`);
  if (isSeedPath(state.root, repo.path)) throw new Error(`${repo.name} is an incubator seed; its runs work in the seed, not on a branch`);
  // the card's loadout with Eric's overrides, as kit.json has it now; one
  // it can no longer have fails the card in its words (FR-065)
  // a card in a kept tree runs in place there and holds no branch slot (FR-067)
  if (task.tree !== undefined) {
    // its loadout is read again at the tree run's start; a bad one stops it here
    await cardLoadoutFor(state, task, repo, null);
    return startCoordTree(state, coordId, task, repo, priority);
  }
  const times = task.times ?? 1;
  const { loadout, from } = await cardLoadoutFor(state, task, repo, task.workflow ? "a card's flow needs Claude Code" : task.action === "propose" ? "plan, then build needs Claude Code" : null, times > 1);
  // the runner's own count takes held branch runs too, so both are asked
  const going = Math.max(branchSlotsTaken(state, repo.id), state.runner.branchSlotsFor(repo.id));
  if (going + times > BRANCH_RUNS_PER_REPO) return { busy: `${repo.name} has ${going} branch runs going` };
  const work: WorkStart = { title: task.title, from: { kind: "coordinator", run: coordId, card: task.id } };
  if (task.workflow) {
    try {
      return await startCoordWorkflow(state, coordId, task, repo, loadout, work, priority, from);
    } catch (err) {
      if (err instanceof SlotsFullError || isCapacityHeld(err)) return { busy: err.message };
      throw err;
    }
  }
  if (times > 1) {
    // a group's members are low unless "start anyway" let the card go, and it
    // lands by Eric's hand: a fan-out is a choice to compare (the spec's call 4)
    try {
      return { group: await startGroup(state, repo, task.action, task.note, null, times, undefined, false, false, priority === "interactive" ? "interactive" : "low", { by: "coordinator", parent: coordId, work, ...(loadout ? { loadout } : {}) }) };
    } catch (err) {
      if (err instanceof SlotsFullError || isCapacityHeld(err)) return { busy: err.message };
      if (err instanceof HttpError && err.status === 409) return { busy: err.message };
      throw err;
    }
  }
  const routed = agentFor(await loadConfig(), repo.path, "job", undefined, { kind: "task", name: task.action });
  const harness = loadout?.harness ?? routed.harness;
  if (task.action === "propose" && harness !== "claude") throw new Error("plan, then build needs Claude Code");
  await needHarness(state, harness, repo.path);
  // validatePlan keeps files off a card with times or a workflow, so only a
  // card's one run gets here with them
  const files = await cardFiles(state, coordId, task);
  const note = files.line ? `${task.note}\n\n${files.line}` : task.note;
  // a card's child names its parent and never `child`: the tool-child
  // refusal and depth are for runs a run starts through canopy's tools
  const base: StartExtras = { parent: coordId, ...(priority !== "interactive" ? { priority } : {}), ...(files.dirs.length > 0 ? { addDirs: files.dirs } : {}) };
  let release = async (): Promise<void> => {};
  try {
    // the governor before the loadout's files, so a held card writes none
    needCapacity(state, harness, priority);
    // a manager's worker never holds canopy's tools, whatever its loadout says
    const loaded = loadout ? await withLoadout(state, repo, loadout, routed, base, false, from) : { agent: routed, extras: base, release };
    release = loaded.release;
    return {
      run: await startBranchRun(state, repo, task.action, note, loaded.agent, "coordinator", false, ACTIONS[task.action], loaded.extras, work),
    };
  } catch (err) {
    await release();
    // another branch run took the last slot while this one got ready, or
    // the governor holds the card (FR-036): it waits either way
    if (err instanceof SlotsFullError || isCapacityHeld(err)) return { busy: err.message };
    throw err;
  }
}

/** A card that lists its goal's files (FR-067): a line for under its note
 *  naming each, and the folder its run is given. None for a card that lists
 *  none. The coordinator can rewrite its goal's folder, so a name it planned
 *  with may be gone by the start: that throws naming it, so the card never
 *  starts with a path that is not there. */
async function cardFiles(state: ServerState, coordId: string, task: CoordTask): Promise<{ line: string | null; dirs: string[] }> {
  if (!task.files?.length) return { line: null, dirs: [] };
  const { dir } = await goalFolderWith(state, coordId, task.files);
  return { line: cardFilesLine(dir, task.files), dirs: [dir] };
}

/** The goal's files folder when it still holds every name a card lists;
 *  throws naming what is gone, the folder or the files. */
async function goalFolderWith(state: ServerState, coordId: string, names: readonly string[]): Promise<{ seeds: string; dir: string }> {
  const folder = await goalFolder(state, coordId);
  if (!folder) throw new Error("the goal's files folder is gone");
  const missing = names.filter((name) => !folder.files.includes(name));
  if (missing.length > 0) throw new Error(`${missing.join(", ")} ${missing.length === 1 ? "is" : "are"} no longer in the goal's files folder`);
  return folder;
}

/** A project card's start (FR-067): its sprout, made in this process's
 *  incubator with the card's title and note as the idea and its goal files
 *  as intake files, each marked as from a coordinator's card. Every
 *  refusal comes before `create`, so a card that fails leaves no sprout
 *  behind: the incubator cannot take a project here (the words a project
 *  from the page is refused with), the goal's folder or a file is gone, or
 *  a file is one the incubator does not take. The incubator's own checks on
 *  the intake run before it makes anything too. */
async function startCoordProject(state: ServerState, coordId: string, task: CoordTask): Promise<{ sprout: Sprout }> {
  const refused = state.incubator.takesProjects();
  if (refused) throw new Error(refused);
  const files: IntakeFile[] = [];
  if (task.files?.length) {
    const { seeds } = await goalFolderWith(state, coordId, task.files);
    const typed = task.files.map((name) => {
      const type = inputType("", name);
      if (!type) throw new Error(`the incubator takes audio, images, pdf, text and markdown; ${name} is none of them`);
      return { name, type };
    });
    // each file under the incubator's cap and all of them under its total, before any is held whole
    for (const f of await readGoalFiles(seeds, coordId, typed, INPUT_FILE_MAX, INPUT_TOTAL_MAX)) files.push({ label: f.name, type: f.type, data: f.data });
  }
  return { sprout: await state.incubator.inc.create({ text: `${task.title}\n\n${task.note}`, urls: [], files, via: "coordinator" }) };
}

/** The trees source's scanned card at a kept tree's folder (FR-067). A
 *  fresh tree's `.git` is a file the watcher never reports, so nothing
 *  rescans for it: when the card is not there yet, the source is scanned
 *  here (after any scan already under way, which may have walked past the
 *  folder) and the page hears the new list. Null when even that scan does
 *  not list it. */
async function treeCardFor(state: ServerState, dir: string): Promise<Repo | null> {
  const find = (): Repo | null => state.result.repos.find((r) => isTreeCard(r) && r.path === dir) ?? null;
  const found = find();
  if (found) return found;
  const rt = state.sources.find((s) => s.src.id === TREES_SOURCE);
  if (!rt) return null;
  if (rt.scanning) await rt.scanning;
  if (!find()) await scanOne(state, rt, scanOpts(state, await loadConfig()));
  broadcast(state, { type: "scan", result: state.result });
  return find();
}

/** The task a tree card's first run is sent, which a later run that starts
 *  a fresh session is sent again ahead of its own words. */
const treeTaskMessage = (task: CoordTask): string => task.note;

/** How a tree card's run starts: the action it runs (whose spec it takes),
 *  its message, its priority, and the card's run it comes after, if any. */
interface TreeRunHow {
  action: RunCardAction;
  message: string;
  priority: Priority;
  after?: Run;
}

/** whether a workflow or another in-place run holds a repo's checkout */
const checkoutInUse = (state: ServerState, repoId: string): boolean => (state.flows.activeFor(repoId) ?? state.runner.activeFor(repoId)) !== undefined;

/** The workflow going in place on a kept tree's card, in words (`workflow
 *  <id> (<verb>)`), from its start to its end. Between steps, gated at an
 *  ask or running a step's check, it has no live run, so `runsInTrees`
 *  does not see it. */
function flowInTree(state: ServerState, dir: string): string | undefined {
  const card = state.result.repos.find((r) => isTreeCard(r) && r.path === dir);
  const flow = card ? state.flows.activeFor(card.id) : undefined;
  return flow ? `workflow ${flow.id} (${flow.verb})` : undefined;
}

/** A tree card's run (FR-067): in place on the tree's own repo, no branch,
 *  with the coordinator as `parent` and never `child`. It runs `how.action`
 *  with that action's spec: the card's own on its first start, an ask on a
 *  follow-up, as a branch fix is. The agent is the card repo's job route
 *  for the card's action with the card's loadout over it, never holding
 *  canopy's tools. A run after the card's own
 *  (`after`) resumes its Claude session when both are Claude Code's, and
 *  is sent the card's task again ahead of its words when it cannot. The
 *  in-use check, a fresh read of the tree, and the start share one
 *  synchronous stretch after the last await, so neither the runner's
 *  one-run-per-repo refusal nor a merge, clean-up or remove that began
 *  meanwhile races it: a tree in use, merging, leaving or gone, or a start
 *  the governor holds, answers busy, and anything else throws. Whatever the
 *  loadout wrote goes again unless the run started. */
async function startTreeRun(state: ServerState, coordId: string, task: CoordTask, treeRepo: Repo, how: TreeRunHow): Promise<ChildResume> {
  const repo = state.result.repos.find((r) => r.id === task.repo);
  if (!repo) throw new Error(`${task.repo} is no longer in the tree`);
  const { loadout, from } = await cardLoadoutFor(state, task, repo, how.action === "propose" ? "plan, then build needs Claude Code" : null);
  const routed = agentFor(await loadConfig(), repo.path, "job", undefined, { kind: "task", name: task.action });
  const harness = loadout?.harness ?? routed.harness;
  if (how.action === "propose" && harness !== "claude") throw new Error("plan, then build needs Claude Code");
  await needHarness(state, harness, treeRepo.path);
  const files = await cardFiles(state, coordId, task);
  const resume = how.after?.session !== undefined && how.after.harness === "claude" && harness === "claude" ? how.after.session : undefined;
  // a resumed session read the card's task when it began, so it gets the
  // message alone; a fresh one needs the task again, ahead of a later run's
  // words, and the goal's files line
  const message = !resume && how.after ? `${treeTaskMessage(task)}\n\n${how.message}` : how.message;
  const note = resume || !files.line ? message : `${message}\n\n${files.line}`;
  const base: StartExtras = {
    parent: coordId,
    ...(how.priority !== "interactive" ? { priority: how.priority } : {}),
    ...(files.dirs.length > 0 ? { addDirs: files.dirs } : {}),
    ...(resume ? { resume } : {}),
  };
  let release = async (): Promise<void> => {};
  try {
    // the governor before the loadout's files, so a held card writes none
    needCapacity(state, harness, how.priority);
    // a manager's worker never holds canopy's tools, whatever its loadout says
    const loaded = loadout ? await withLoadout(state, treeRepo, loadout, routed, base, false, from) : { agent: routed, extras: base, release };
    release = loaded.release;
    // no await from here to the start: the tree is read again here, since a
    // merge, a clean-up or a remove may have begun during the awaits above
    const tree = state.trees.treeFor(repo.path, task.tree ?? "");
    if (checkoutInUse(state, treeRepo.id) || tree?.dir !== treeRepo.path || tree.state !== "ready" || state.trees.isLeaving(tree.dir)) {
      await release();
      return { busy: treeBusyWords(task.tree ?? "") };
    }
    return { run: state.runner.start(treeRepo, how.action, ACTIONS[how.action], note, loaded.agent, "coordinator", undefined, undefined, loaded.extras) };
  } catch (err) {
    await release();
    if (isCapacityHeld(err)) return { busy: err.message };
    throw err;
  }
}

/** What a tree card does in a tree that has a record (FR-067): a ready
 *  tree's card is found, scanned in when new, and asked whether a run holds
 *  it; then `treeStep` says wait (its words as busy), fail (thrown), or
 *  start the run. */
async function stepInTree(
  state: ServerState,
  coordId: string,
  task: CoordTask,
  tree: { dir: string; state: BranchTreeState; why?: string },
  how: TreeRunHow,
): Promise<ChildResume> {
  const branch = task.tree ?? "";
  const treeRepo = tree.state === "ready" ? await treeCardFor(state, tree.dir) : null;
  if (tree.state === "ready" && !treeRepo) throw new Error(`tree ${branch} is ready, but canopy's scan does not list ${tree.dir}`);
  const step = treeStep(branch, tree, treeRepo !== null && checkoutInUse(state, treeRepo.id));
  if ("fail" in step) throw new Error(step.fail);
  if ("start" in step && treeRepo) return startTreeRun(state, coordId, task, treeRepo, how);
  // a tree that has a record is never made again
  return { busy: "wait" in step ? step.wait : treeBusyWords(branch) };
}

/** A coordinator's card that names a kept tree (FR-067). Its repo's tree for
 *  that branch, made when there is none: `add` makes the worktree before it
 *  answers and prepares it in the background, so the card waits with the
 *  making words and the `trees` event pumps it again. An add git refuses (a
 *  branch checked out elsewhere) fails the card in git's words and leaves no
 *  record; one refused because another add made the tree meanwhile waits
 *  for that one. */
async function startCoordTree(state: ServerState, coordId: string, task: RunCard, repo: Repo, priority: Priority): Promise<RunStart> {
  const branch = task.tree ?? "";
  const tree = state.trees.treeFor(repo.path, branch);
  if (tree) return stepInTree(state, coordId, task, tree, { action: task.action, message: treeTaskMessage(task), priority });
  try {
    await state.trees.add(repo, branch, undefined, true);
  } catch (err) {
    if (!state.trees.treeFor(repo.path, branch)) throw new Error(String(err instanceof Error ? err.message : err));
  }
  return { busy: treeMakingWords(branch) };
}

/** A settled tree card carried on in its tree (FR-067): Eric's follow-up, or
 *  a run that hit the plan's limit resumed, as an ask run after the card's
 *  own, with `message`. Busy while a merge or another run holds the tree;
 *  throws when the card's repo or its tree is gone. */
async function followCoordTree(state: ServerState, coordId: string, task: CoordTask, message: string, priority: Priority): Promise<ChildResume> {
  const repo = state.result.repos.find((r) => r.id === task.repo);
  if (!repo) throw new Error(`${task.repo} is no longer in the tree`);
  const branch = task.tree ?? "";
  const tree = state.trees.treeFor(repo.path, branch);
  if (!tree) throw new Error(`tree ${branch} is no longer kept in ${repo.name}`);
  const after = task.run ? state.runner.get(task.run) : undefined;
  return stepInTree(state, coordId, task, tree, { action: "ask", message, priority, ...(after ? { after } : {}) });
}

/** A coordinator's card that names a workflow (FR-065). The workflow is read
 *  from the source the card names, never by name through the repo's merged
 *  list: the repo's own only when Eric picked it (`workflowRepo`), else the
 *  bundled and user ones. The repo's modes are laid over it. One plain step
 *  is a branch run with that step's spec, as a trigger's but attended; anything
 *  more is a flow on a branch of its own, at the pump's priority. Every step
 *  runs Claude Code: a step that names a profile keeps that profile's agent,
 *  every other takes the loadout's (or the repo's job route for the
 *  workflow), and the loadout's settings file and servers cover every step,
 *  kept under the flow's own id (`flowToolsId`) until the flow ends. Every
 *  refusal comes before anything is written. */
async function startCoordWorkflow(
  state: ServerState, coordId: string, task: CoordTask, repo: Repo, loadout: Loadout | null, work: WorkStart, priority: Priority,
  /** where an inherited loadout came from (FR-069) */
  from?: RunEquip["from"],
): Promise<RunStart> {
  const name = task.workflow ?? "";
  const own = task.workflowRepo === true;
  const found = findWorkflow(await loadWorkflows(own ? repo : { path: "", host: "none" }), name);
  // the repo's own of that name may be gone, and the merged list would then answer the bundled one
  if (!found || found.listed === false || own !== (found.source === "repo")) throw new Error(own ? `${repo.name} has no workflow ${name} of its own` : `no workflow ${name}`);
  let wf: Workflow;
  try {
    wf = await withRepoModes(repo, found);
  } catch {
    // the parser's words can quote the file, which is the repo's text and
    // not the coordinator's to read; the page's workflows list shows them
    throw new Error(`${repo.name}'s ${FLOW_MODES_FILE} does not read; the repo's workflows show why`);
  }
  const plan = workflowPlan(wf);
  if (typeof plan === "string") throw new Error(plan);
  const cfg = await loadConfig();
  const refused = stepProfileRefusal(cfg, wf);
  if (refused) throw new Error(refused);
  if (loadout && loadout.harness !== "claude") throw new Error(`loadout ${loadout.name} runs ${loadout.harness}; a card's flow needs Claude Code`);
  const routed = claudeStepAgent(cfg, repo.path, undefined, wf.name, CARD_FLOW_CLAUDE);
  // planned before anything is written; its files come once nothing refuses
  const planned = loadout ? await planLoadout(state, repo, loadout, routed) : null;
  if (planned && from) planned.equip = { ...planned.equip, from };
  const base = planned?.agent ?? routed;
  const select = (profile: string | undefined): AgentSettings => (profile ? agentFor(cfg, repo.path, "job", { profile }, { kind: "workflow", name: wf.name }) : base);
  for (const step of wf.steps.filter((s) => s.body)) {
    const agent = select(step.agent);
    if (agent.harness !== "claude") throw new Error(`step ${step.name} of ${wf.name} runs ${agent.harness}; a card's flow needs Claude Code`);
    // one settings file serves every step, and it holds the loadout's provider
    if (planned && (agent.provider ?? "") !== (base.provider ?? "")) {
      throw new Error(`step ${step.name} of ${wf.name} runs on provider ${agent.provider ?? "none"}; a card's flow keeps its loadout's, ${base.provider ?? "none"}`);
    }
  }
  await needHarness(state, "claude", repo.path);
  // the governor before the files, so a held card writes none
  needCapacity(state, "claude", priority);
  if (plan.kind === "run") {
    const spec: ActionSpec = { ...ACTIONS.ask, label: wf.label, verb: wf.verb, blurb: wf.blurb, allowedTools: plan.tools, maxTurns: plan.turns, expectsChange: wf.expectsChange, task: plan.task };
    const child: StartExtras = { parent: coordId, ...(priority !== "interactive" ? { priority } : {}) };
    let release = async (): Promise<void> => {};
    try {
      // a manager's worker never holds canopy's tools, whatever its loadout says
      const loaded = planned ? await loadoutFiles(state, repo, planned, { ...child, id: crypto.randomUUID().slice(0, 8), equip: planned.equip }, false) : { extras: child, release };
      release = loaded.release;
      return { run: await startBranchRun(state, repo, "ask", task.note, select(wf.steps[0]?.agent), "coordinator", false, spec, loaded.extras, work) };
    } catch (err) {
      await release();
      throw err;
    }
  }
  return withBranchStart(state, repo.id, async () => {
    const going = Math.max(branchSlotsTaken(state, repo.id), state.runner.branchSlotsFor(repo.id));
    if (going >= BRANCH_RUNS_PER_REPO) return { busy: `${repo.name} has ${going} branch runs going` };
    const item = state.work.mint({ ...work, repos: [repo.id] });
    // chosen first, so the loadout's files are in place under it before the first step starts
    const id = crypto.randomUUID().slice(0, 8);
    let start: BranchStart | undefined;
    try {
      start = await cutBranch(repo, task.note, false, item.id, state.warm);
      if (planned) await loadoutFiles(state, repo, planned, { id: flowToolsId(id) }, false);
      return { flow: state.flows.start(repo, { ...wf, agentRole: "job" }, task.note, select, { branch: start, priority, id, ...(planned ? { equip: planned.equip } : {}) }) };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      state.work.close(item.id, "dropped", `the flow did not start: ${message}`);
      await dropFlowTools(id);
      if (start) await removeRunTree(repo.path, start.branch.dir, start.branch.name);
      throw err;
    }
  });
}

/** what a card's run carries on with when Eric's follow-up says nothing */
const CARRY_ON = "Carry on with the task from where you stopped.";
/** what a card's child that hit the plan's usage limit carries on with */
const AFTER_LIMIT = `The plan's usage window has reset. ${CARRY_ON}`;

/** A coordinator's child that hit the plan's usage limit carries on on its
 *  branch, its session resumed, as a new child of the same coordinator.
 *  Never where a follow-up may not go: beside another writer on the
 *  branch, on a branch with a landing entry (queued, sent back or landed),
 *  or on a PR the PR watch fixes from its comments. The card waits, as it
 *  does for full branch slots or the governor, and its next wake tries
 *  again unless the card took another writer's run in the meantime. */
async function resumeCoordChild(state: ServerState, coordId: string, child: Run, priority: Priority): Promise<ChildResume> {
  const rec = child.branch ? state.landing.record(child.branch.origin) : undefined;
  if (!rec) throw new Error("its branch is gone, so the card cannot carry on");
  if (branchBusy(state, rec.id)) return { busy: BRANCH_BUSY };
  const held = entryRefusal(state.landing.info().entries.find((e) => e.id === rec.id));
  if (held) return { busy: held };
  if (state.prs.holds(rec.id)) return { busy: PR_HELD };
  try {
    return { run: await startingOn(state, rec.id, () => startBranchFix(state, rec, AFTER_LIMIT, "carry on after the limit", true, { priority, parent: coordId })) };
  } catch (err) {
    if (err instanceof SlotsFullError || isCapacityHeld(err)) return { busy: err.message };
    throw err;
  }
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** A JSON body that must be an object. Bad JSON, null or an array is a 400
 *  here, not the TypeError reading a field off one would turn into a 500. */
async function objectBody(req: Request): Promise<Record<string, unknown>> {
  const raw: unknown = await req.json().catch(() => null);
  if (!isRecord(raw)) throw new HttpError(400, "malformed body");
  return raw;
}

/** A workflow whose steps name an agent profile this backend has not got
 *  is refused before anything starts, rather than quietly running that step
 *  on the repo's flow route instead. */
function stepProfileRefusal(cfg: CanopyConfig, wf: Workflow): string | null {
  const profiles = agentRoutes(cfg).profiles;
  const step = wf.steps.find((s) => s.agent && !hasProfile(profiles, s.agent));
  return step ? `step ${step.name} of ${wf.name} names agent profile ${step.agent ?? ""}, which this backend does not have` : null;
}

/** Committed repo modes have the last word. Seeds never supply stage policy. */
async function withRepoModes(repo: Repo, wf: Workflow): Promise<Workflow> {
  if (isSeedRepoId(repo.id)) return wf;
  try {
    const { workflow, warnings } = applyModes(wf, await readFlowModes(repo.path));
    for (const warning of warnings) console.error(`workflows: ${repo.name}: ${warning}`);
    return workflow;
  } catch (err) {
    throw new HttpError(400, String(err instanceof Error ? err.message : err));
  }
}

/** The repo's modes as the workflows list shows them: read at HEAD like
 *  `withRepoModes`, with a broken file said rather than thrown. A seed's
 *  file is never read, and a repo with no checkout here runs no flow. */
async function listedModes(repo: Repo): Promise<ModesRead> {
  if (isSeedRepoId(repo.id) || repo.host || repo.forge) return { ok: true, modes: {} };
  try {
    return { ok: true, modes: await readFlowModes(repo.path) };
  } catch (err) {
    return { ok: false, error: String(err instanceof Error ? err.message : err) };
  }
}

/** The settings a workflow step's run starts with on a repo: the step's own
 *  `agent:` profile as the explicit pick, else the repo's flow route. A
 *  trigger's or a card's flow (role `job`) is Claude Code's: a step naming
 *  no profile takes Claude settings over a route to another harness, and
 *  one naming a profile of another harness is refused. */
const stepAgentFor = (cfg: CanopyConfig, path: string, profile: string | undefined, workflow?: string, role: "flow" | "job" = "flow"): AgentSettings => {
  if (role === "flow") return agentFor(cfg, path, role, profile ? { profile } : undefined, workflow ? { kind: "workflow", name: workflow } : undefined);
  const agent = claudeStepAgent(cfg, path, profile, workflow, "a trigger workflow needs Claude Code");
  if (agent.harness !== "claude") throw new Error(`profile ${profile ?? ""} runs ${agent.harness}; a trigger workflow needs Claude Code`);
  return agent;
};

/** A job-route step of a flow only Claude Code runs (a trigger's, a card's):
 *  a profile the step names is its explicit pick, kept whatever it runs so
 *  the caller can refuse it in words; with none, the workflow's job route
 *  passes a layer naming another harness over for Claude settings, else
 *  Claude's builtin defaults (`why` is listed with the skipped layer). */
function claudeStepAgent(cfg: CanopyConfig, path: string, profile: string | undefined, workflow: string | undefined, why: string): AgentSettings {
  const scope = workflow ? { kind: "workflow" as const, name: workflow } : undefined;
  return profile ? agentFor(cfg, path, "job", { profile }, scope) : claudeRouteFor(cfg, path, "job", why, scope).settings;
}

/** No incubator stage runs with permissions bypassed, whatever the routes
 *  say: a seed may be a stranger's clone, and the stage is unattended. Yolo
 *  is off, and a route's extra flags are dropped, since they could carry a
 *  bypass of their own (`--dangerously-skip-permissions`, a codex sandbox
 *  override) that no list of words would surely catch. */
const stageAgent = (a: AgentSettings): AgentSettings => ({ ...a, yolo: false, extra: "" });

/** What accepting a piece of retro advice does (amendment 5, ruling 12). A
 *  workflow of the user's own, in the config dir, is opened on this
 *  backend's desktop when it has one, else named for the page to show. A
 *  bundled workflow, or advice with no file, opens a chat on canopy's own
 *  checkout, idle: the lesson and its edit come back as a draft for the
 *  page's message box, and no agent starts until the user reads it and
 *  sends it. The text is an agent's, so it is never sent on the user's
 *  behalf. The chat's agent is the repo's chat route with yolo off and its
 *  extra flags dropped, as a stage's is; the user's own allow rules still
 *  apply, as in any chat they start. */
async function acceptAdvice(state: ServerState, entry: AdviceEntry): Promise<AdviceAccepted> {
  const wf = entry.file ? findWorkflow(await loadWorkflows({ path: "", host: "none" }), entry.file) : undefined;
  if (wf?.source === "user") {
    let opened = false;
    if (hostOpeners()) opened = await openFile(dirname(wf.file), basename(wf.file), 1).then(
      () => true,
      () => false,
    );
    return { kind: "file", path: wf.file, opened, ...(entry.edit ? { edit: entry.edit } : {}) };
  }
  const repo = await canopyRepoOf(state.result.repos, CANOPY_DIR, readPkg().homepage, realpath);
  if (!repo) throw new IncubatorError(409, "canopy's own checkout is not in this backend's scan, so there is no repo to open the chat on");
  const full = state.runner.checkoutRefusal(repo);
  if (full) throw new IncubatorError(409, full);
  const agent = { ...agentFor(await loadConfig(), repo.path, "chat"), yolo: false, extra: "" };
  await needHarness(state, agent.harness, repo.path);
  // the bundled file as the checkout holds it, not where this process runs from
  const file = wf ? join("lib", "workflows", relative(BUNDLED_DIR, wf.file)) : null;
  const run = state.runner.start(repo, "chat", ACTIONS.chat, "", agent, undefined, undefined, undefined, byWhom());
  // the run itself, so the page shows the chat before its event lands
  return { kind: "chat", runId: run.id, repoId: repo.id, run, draft: adviceMessage(entry, file) };
}

/** whether a repo is a sprout's seed, by its path under the launch root:
 *  true before the incubator has taken its records back, so a flow restored
 *  first is held to the same rule */
export const isSeedPath = (root: string, path: string): boolean => path.startsWith(join(root, SEEDS_DIR) + sep);

/** Every harness a workflow's steps would start on for these repos is
 *  installed here, checked before the first step starts. */
async function needStepHarnesses(state: ServerState, cfg: CanopyConfig, wf: Workflow, paths: string[]): Promise<void> {
  const needed = new Map<Harness, string>();
  for (const path of paths) for (const s of wf.steps) if (s.body) needed.set(stepAgentFor(cfg, path, s.agent, wf.name).harness, path);
  for (const [h, path] of needed) await needHarness(state, h, path);
}

/** A shell running again under the name it had, at the same repo, with what
 *  it printed before the machine went down ahead of it and a banner saying
 *  where that came from. The processes that were in it are gone: the agent
 *  that was running is offered as a line to run, not resumed. */
async function restoreTerm(state: ServerState, id: string, size: TermSize, resume: boolean): Promise<TermInfo> {
  const tmux = state.tmux;
  if (!tmux) throw new HttpError(400, "this backend holds shells on plain ptys, which nothing outlives");
  const rec = state.kept.find((k) => k.id === id);
  if (!rec) throw new HttpError(404, "no shell kept under that name");
  if (state.terms.has(id) || (await hasSession(tmux, id))) throw new HttpError(409, "that shell is running already");
  if (!state.result.repos.some((r) => r.id === rec.repoId)) throw new HttpError(400, `the repo that shell was in is not in the scan: ${rec.repoId}`);
  // the harness that was running, with the repo's own flags for it when its
  // shell route is that harness; checked before anything is undone
  let line: string | null = null;
  if (resume && rec.agent) {
    if (isSeedPath(state.root, rec.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
    await needHarness(state, rec.agent, rec.path);
    const env = lineEnv(state, rec.repoId, rec.path, id);
    const settings = agentFor(await loadConfig(), rec.path, "shell", { harness: rec.agent });
    // its own conversation when the record names one, else the folder's newest
    line = rec.session ? resumeKeptLine(rec.agent, rec.session, settings, env) : continueLine(rec.agent, settings, env);
  }
  // The replay runs in the pane, ahead of the shell, so what the lost shell
  // had becomes this session's own tmux history: every client that attaches,
  // now or tomorrow, gets it the way it gets any other history. The record
  // goes first and the replay file is written after it, since forgetting a
  // shell takes any replay file with it.
  const history = await readKeptHistory(id);
  await forgetKept(id);
  const file = await replayFile(id, history);
  const shell = shellArgs(rec.path);
  const command = file ? replayCommand(file, restoredBanner(new Date(rec.savedAt).toLocaleString()), shell) : shell;
  try {
    await newSession(
      tmux,
      // a shell kept in a worktree comes back into it, with the tree's port again
      { id, repoId: rec.repoId, path: rec.path, place: rec.place, ...handleOf(state, rec.repoId, rec.path, id), ...(rec.label ? { label: rec.label } : {}), env: { ...sessionEnv(state, rec.repoId, rec.path, id), ...treeEnv(state.trees.treeAt(rec.path)) } },
      size,
      command,
    );
  } catch (e) {
    // nothing will read the replay now, and the retention sweep only knows
    // about records
    await forgetKept(id);
    throw e;
  }
  const at = Date.now();
  const live: LiveTerm = {
    info: { id, repoId: rec.repoId, path: rec.path, place: rec.place, attached: false, viewers: [], startedAt: at, restoredAt: at, ...handleOf(state, rec.repoId, rec.path, id), ...(rec.label ? { label: rec.label } : {}) },
    pty: null,
    sockets: new Set(),
  };
  state.terms.set(id, live);
  if (line) {
    // the shell has to be up to read it; send-keys is input, not a command
    await Bun.sleep(400);
    await sendLine(tmux, id, line);
  }
  tellTerms(state);
  await refreshKept(state);
  return termInfo(state, live);
}

/** A new shell at a repo under the browser's name, with an agent
 *  conversation from that repo picked back up in it: `claude --resume` or
 *  `codex resume`, with the repo's settings for that harness, typed in once
 *  the shell is up, so quitting the agent leaves the shell at the repo. The
 *  browser's tab then joins it like any held shell, and so does every other
 *  device's. */
async function resumeTerm(
  state: ServerState,
  repo: Repo,
  id: string,
  place: ShellPlace,
  session: string,
  harness: Harness,
  size: TermSize,
): Promise<TermInfo> {
  if (repo.host) throw new HttpError(400, "conversations are read off this machine; a repo on another host has none here");
  if (!(await hasAgentSession(harness, repo.path, session))) throw new HttpError(404, `no ${harness} conversation under that id at this repo`);
  if (state.terms.has(id) || state.kept.some((k) => k.id === id)) throw new HttpError(409, "that shell name is taken");
  await needHarness(state, harness, repo.path);
  const env = lineEnv(state, repo.id, repo.path, id);
  const line = resumeLine(session, agentFor(await loadConfig(), repo.path, "shell", { harness }), env);
  const tmux = state.tmux;
  let live: LiveTerm;
  if (tmux) {
    if (await hasSession(tmux, id)) throw new HttpError(409, "that shell name is taken");
    await newSession(tmux, { id, repoId: repo.id, path: repo.path, place, ...handleOf(state, repo.id, repo.path, id), env: sessionEnv(state, repo.id, repo.path, id) }, size);
    live = {
      info: { id, repoId: repo.id, path: repo.path, place, attached: false, viewers: [], startedAt: Date.now(), ...handleOf(state, repo.id, repo.path, id) },
      pty: null,
      sockets: new Set(),
    };
    state.terms.set(id, live);
    tellTerms(state);
    // the shell has to be up to read it; send-keys is input, not a command
    await Bun.sleep(400);
    await sendLine(tmux, id, line);
  } else {
    live = openPtyTerm(state, { repo, path: repo.path, tree: null, id, place, attach: false, start: null, refused: null, prompt: "", label: "", device: null, caller: null, ...size }, size);
    await Bun.sleep(400);
    live.pty?.session.write(`${line}${LINE_END}`);
  }
  return termInfo(state, live);
}

/** A move's shell: held, a plain shell (not a task or the ranger), on this
 *  machine, in a repo peer sync covers, with tmux to drive it. */
function moveShell(state: ServerState, term: string): { live: LiveTerm; repo: Repo; tmux: string[] } {
  const live = state.terms.get(term);
  if (live?.info.task || state.tasks.knows(term) || state.ranger.knows(term)) throw new HttpError(400, "only a plain shell moves");
  if (!live || live.ending) throw new HttpError(404, "no such shell");
  const repo = repoById(state, live.info.repoId);
  if (!peerable(state, repo)) throw new HttpError(400, "a move covers local repos under the launch root");
  // a seed's agents start through the incubator alone, and a move's undo
  // types the resume line, so a seed's shell never moves
  if (isSeedPath(state.root, repo.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
  if (!state.tmux) throw new HttpError(400, "a move needs tmux shells");
  return { live, repo, tmux: state.tmux };
}

/** peer sync's settings when a move can use them: on, with a self */
async function movePeers(): Promise<PeerSettings & { self: string }> {
  const s = await peerSettings();
  if (!s.self) throw new HttpError(400, "peers are not set up: no self in the config");
  if (s.peerSync === "off") throw new HttpError(409, "peer sync is off");
  return { ...s, self: s.self };
}

/** the git peer a move comes from, by the name the page gives */
function movePeer(s: PeerSettings, from: unknown): Peer {
  const peer = s.peers.find((p) => p.name === from && p.role === "git");
  if (!peer) throw new HttpError(404, `no git peer named ${String(from)}`);
  return peer;
}

/** a peer that has no copy of the repo where this one looks, or one not where the move says */
const notThere = (from: string, name: string, branch: string): string =>
  `${from} could not be reached for ${name}, or its ${branch} is not where the move says (is the repo filed under the same folder on both machines?)`;

/** why a move's fetch from the peer does not count, or null when it answered */
function fetchRefusal(got: FetchOutcome, from: string, name: string, branch: string): string | null {
  if (got === "ok") return null;
  if (got === "missing") return notThere(from, name, branch);
  return `${from} could not be reached for ${name} (${"error" in got ? got.error : got.unreachable})`;
}

/** what a move check and a load both answer when peer sync only reports */
const MOVE_DRY = "peer sync is in dry mode; a move needs it on";

/** Why the target cannot take a move as it stands, or null when it can:
 *  the peer's branch as fetched is `head` (which proves the fetch reached
 *  the source under this repo's id and this peer's name, so the load's
 *  fetch will too), and here is on `branch`, at `head`, clean, with no
 *  merge or rebase in progress. */
async function moveBlocker(path: string, name: string, from: string, branch: string, head: string): Promise<string | null> {
  const theirs = await git(path, ["rev-parse", "-q", "--verify", `refs/remotes/${from}/${branch}`]);
  if (theirs.code !== 0 || theirs.stdout.trim() !== head) return notThere(from, name, branch);
  if (await isBusy(path)) return `${name} has a merge, rebase or similar in progress`;
  const on = await currentBranch(path);
  if (on !== branch) return `${name} is on ${on ?? "a detached HEAD"} here, not ${branch}`;
  const here = (await git(path, ["rev-parse", "HEAD"])).stdout.trim();
  if (here !== head) return `${name} is at ${here.slice(0, 7)} here and ${head.slice(0, 7)} there, and a sync could not bring it level`;
  if (await isDirty(path)) return `${name} has uncommitted changes here`;
  return null;
}

/** The session a move carries: the card's when the page names one, which
 *  must be filed under the repo here, else the newest of the running
 *  harness at the repo. A named one that is not found is a 404, not the
 *  newest, which may be another conversation. */
async function moveSession(path: string, harness: Harness, asked: string | null): Promise<{ session: string; file: string; name: string }> {
  if (asked) {
    const got = isSessionId(asked) ? await transcriptFile(harness, path, asked) : null;
    if (!got) throw new HttpError(404, `that ${harness} conversation is not filed under ${path} here`);
    return { session: asked, ...got };
  }
  const newest = await newestTranscript(harness, path);
  const id = newest?.match(/([0-9a-f-]{36})\.jsonl$/)?.[1];
  const got = id ? await transcriptFile(harness, path, id) : null;
  if (!id || !got) throw new HttpError(404, `no ${harness} transcript in ${path}`);
  return { session: id, ...got };
}

/** uncommitted paths and gitignored entries, off one porcelain listing */
async function moveFiles(path: string): Promise<{ files: MoveFile[]; changed: number; ignored: number }> {
  const r = await git(path, ["status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignored=traditional"]);
  return moveFileList(r.stdout);
}

/** what transcript and finish say when the agent quit but the snapshot did not land */
const NOT_SAVED = "the agent stopped but its work was not saved; resume here";

/** what out says when its record went (the shell ended, or the move was
 *  undone) while it stopped the agent or saved the work */
const CALLED_OFF = "the move was called off; nothing was reset";

/** The move on record for a shell, null when there is none; a 409 when the
 *  caller names another move, so one window can never finish or undo a
 *  move another window started. */
function ownMove(state: ServerState, term: string, move: string | null): MoveRecord | null {
  const rec = state.moving.get(term);
  if (!rec) return null;
  if (rec.move !== move) throw new HttpError(409, "another move has that shell in hand");
  return rec;
}

/** Another shell at the same repo with an agent running in it, by id, or
 *  null: a move's snapshot and reset would pull the tree out from under
 *  that agent. Task and ranger sessions and shells on their way out do not
 *  count, nor does one tmux will not read, which is most often one gone. */
async function otherAgentAt(state: ServerState, tmux: string[], term: string, path: string): Promise<string | null> {
  for (const [id, t] of state.terms) {
    if (id === term || t.ending || t.info.task || t.info.ranger || state.tasks.knows(id) || state.ranger.knows(id) || t.info.path !== path) continue;
    const pane = await paneInfo(tmux, id);
    if (pane && (await paneAgent(pane))) return id;
  }
  return null;
}

/** what plan and out both refuse before anything stops: another agent at
 *  the repo, and a tree the move's finish could not reset after it */
async function assertMovable(state: ServerState, tmux: string[], term: string, at: string): Promise<void> {
  if (await otherAgentAt(state, tmux, term, at)) throw new HttpError(409, "an agent runs in another shell at this repo; a move would take the tree from under it");
  if (!(await isDirty(at))) return;
  const blocker = await resetBlocker(at);
  if (blocker) throw new HttpError(409, `${blocker}, so the move could not clean up here after it`);
}

/** move/out up to the agent quitting: the checks, then the stop. Throws
 *  before anything is touched when one fails or the agent stays. */
async function stopForMove(state: ServerState, req: Request, term: string, move: string, live: LiveTerm, repo: Repo, tmux: string[]): Promise<{ out: MoveOut; self: string }> {
  const b: unknown = await req.json().catch(() => null);
  const session = b && typeof b === "object" && "session" in b ? b.session : undefined;
  const harness = b && typeof b === "object" && "harness" in b ? b.harness : undefined;
  if (!isSessionId(session) || !isHarness(harness)) throw new HttpError(400, "session and harness are required");
  const s = await movePeers();
  const activeRun = state.runner.activeFor(repo.id);
  if (activeRun) throw new HttpError(409, busyWith(repo.name, activeRun.verb));
  if (state.flows.activeFor(repo.id)) throw new HttpError(409, "a workflow is running here");
  const at = live.info.path;
  const branch = await currentBranch(at);
  if (!branch) throw new HttpError(409, "a detached HEAD: a move needs a branch");
  await assertMovable(state, tmux, term, at);
  const found = await transcriptFile(harness, at, session);
  if (!found) throw new HttpError(404, `no ${harness} conversation under that id at this repo`);
  let stopped: boolean;
  try {
    stopped = await endAgent(paneDriver(state, tmux, term), harness);
  } catch (err) {
    if (err instanceof MoveError) throw new HttpError(err.status, err.message);
    throw err;
  }
  if (!stopped) throw new HttpError(409, "the agent did not quit within 20 s; nothing else was touched");
  const head = (await git(at, ["rev-parse", "HEAD"])).stdout.trim();
  return { out: { session, harness, path: at, branch, head, name: found.name, wip: null, move }, self: s.self };
}

/** The pane as a move's stop drives it. A pane tmux will not read is
 *  "unread", never taken for one at its shell, unless canopy is ending or
 *  has ended the shell: no agent is left in a killed session, and the move
 *  is then called off rather than refused. */
const paneDriver = (state: ServerState, tmux: string[], term: string): PaneDriver => ({
  keys: (keys, literal) => sendKeys(tmux, term, keys, literal),
  agent: async () => {
    const pane = await paneInfo(tmux, term);
    if (pane) return await paneAgent(pane);
    const live = state.terms.get(term);
    return !live || live.ending ? null : "unread";
  },
});

/** the longest first message a new agent shell takes off its socket's url */
const PROMPT_MAX = 6000;

/** The agent's line into a shell this socket just started, after the same
 *  beat resume waits for the shell to read input, with the first message as
 *  its argument: either harness takes it as the conversation's first turn
 *  once its own start-up (the folder trust question among it) is through,
 *  which typing it in later cannot be sure of. */
async function typeAgent(state: ServerState, live: LiveTerm, repo: Repo, agent: AgentSettings, prompt: string): Promise<void> {
  const base = await state.agentLine(repo, agent, lineEnv(state, live.info.repoId, live.info.path, live.info.id));
  const line = prompt ? `${base} ${shellQuote(prompt)}` : base;
  await Bun.sleep(400);
  if (state.tmux) await sendLine(state.tmux, live.info.id, line);
  else live.pty?.session.write(`${line}${LINE_END}`);
}

/** What the agent in a canopy shell hands its own commands, beside what the
 *  shell already has: its tailchan handle and where it runs (`canopyEnv`),
 *  which a harness that filters its commands' environment (codex) would
 *  otherwise drop. This is for a line typed into a shell that is already
 *  running, so it never mints: the token is the reference TOKEN_REF, which
 *  the shell expands to its own, and no token value reaches the pane. */
function lineEnv(state: ServerState, repoId: string, path: string, id: string): AgentEnv {
  const handle = handleOf(state, repoId, path, id).handle;
  const local = parseLocator(path).host === null;
  return { ...(handle ? { TAILCHAN_AS: handle } : {}), ...canopyEnv(state, repoId, path, id), ...(local ? { CANOPY_TOKEN: TOKEN_REF } : {}) };
}

/** The environment of a new pty shell: its tailchan handle and `newProcessEnv`'s
 *  own token. */
function shellEnv(state: ServerState, repoId: string, path: string, id: string): AgentEnv {
  const handle = handleOf(state, repoId, path, id).handle;
  return { ...(handle ? { TAILCHAN_AS: handle } : {}), ...newProcessEnv(state, repoId, path, id) };
}

/** Drops the tokens a shell's id held. Memory changes at once; a failed
 *  write is logged by the book, and the shell's end goes on regardless. */
function dropTermToken(state: ServerState, id: string): void {
  state.callers.dropTerm(id).catch(() => {});
}

/** Where a shell runs, in its environment, so an agent's hook can put
 *  it on the registry card (`where.canopy`) and call back: the shell's id,
 *  this backend's name, the repo's id here, and this server's address on
 *  the machine's loopback. None for an ssh line, which would leave them on
 *  this side of the connection. */
function canopyEnv(state: ServerState, repoId: string, path: string, id: string): Record<string, string> {
  if (parseLocator(path).host !== null) return {};
  return {
    CANOPY_TERM: id,
    CANOPY_BACKEND: state.backendName,
    CANOPY_REPO: repoId,
    ...(state.apiUrl ? { CANOPY_API: state.apiUrl } : {}),
  };
}

/** `canopyEnv` and a token, for a process that is starting now (a pty
 *  shell, a tmux session). The book keeps hashes and cannot hand an old
 *  token back, so a start under an id the book already knows (a restore, a
 *  resume) drops the old token and mints a new one. Only a new process env
 *  may call this: a line typed into a running shell uses `lineEnv`. */
function newProcessEnv(state: ServerState, repoId: string, path: string, id: string): Record<string, string> {
  const env = canopyEnv(state, repoId, path, id);
  if (parseLocator(path).host !== null) return env;
  // the shell is its opener's (FR-074); one started again with nobody
  // asking (a restore at start) stays whose it was
  const user = actor()?.person ?? state.callers.userOfTerm(id);
  dropTermToken(state, id);
  return { ...env, CANOPY_TOKEN: state.callers.mint("shell", { label: `shell ${repoId}`, term: id, ...(user ? { user } : {}) }).token };
}

/** What a new tmux session's environment adds to `newProcessEnv`: canopy's own
 *  `TZ` when it has one. The tmux server lives in the shells container,
 *  whose processes would otherwise read the zone off `/etc/localtime`, and
 *  Bun, so Claude Code too, takes that name (the image's says `Etc/UTC`);
 *  passing it here gives every new shell the host's local time without
 *  recreating that container. A plain pty inherits canopy's env already. */
function sessionEnv(state: ServerState, repoId: string, path: string, id: string): Record<string, string> {
  const tz = process.env["TZ"];
  return { ...newProcessEnv(state, repoId, path, id), ...(tz && parseLocator(path).host === null ? { TZ: tz } : {}) };
}

/** What a shell in a kept worktree (FR-051) adds: the tree's name, and its
 *  port as `PORT`, which most dev servers read, and under canopy's own name
 *  for a script that wants to be sure where it came from. */
function treeEnv(tree: { slug: string; port: number | null } | null): Record<string, string> {
  if (!tree) return {};
  return { CANOPY_TREE: tree.slug, ...(tree.port !== null ? { PORT: String(tree.port), CANOPY_TREE_PORT: String(tree.port) } : {}) };
}

/** `CANOPY_API` off the address the server binds: loopback for a loopback
 *  or wildcard bind, else that address itself */
function apiUrlFor(bind: string, port: number): string {
  const any = bind === "0.0.0.0" || bind === "::" || bind === "[::]" || bind === "localhost" || bind.startsWith("127.") || bind === "::1";
  const host = any ? "127.0.0.1" : bind.includes(":") && !bind.startsWith("[") ? `[${bind}]` : bind;
  return `http://${host}:${port}`;
}

/** The tailchan handle a new shell runs under, as a spread: none when the
 *  backend knows no broker (the variable would mean nothing) or the shell
 *  is an ssh line (it would stay on this side of the connection). */
function handleOf(state: ServerState, repoId: string, path: string, id: string): { handle?: string } {
  if (!state.chan.cfg || parseLocator(path).host !== null) return {};
  const name = state.result.repos.find((r) => r.id === repoId)?.name ?? repoId;
  return { handle: shellHandle(name, id) };
}

/** A shell on a plain pty under the browser's name: the one session every
 *  socket on it shares, its output kept for the next socket, its exit told
 *  to them all. Throws when the spawn fails (a folder that is gone, a shell
 *  that is not there). */
function openPtyTerm(state: ServerState, data: TermSocket, size: TermSize): LiveTerm {
  const { repo, id, place, label, path } = data;
  const scrollback = new Scrollback();
  const sockets = new Set<ServerWebSocket<TermSocket>>();
  const env = { ...shellEnv(state, repo.id, path, id), ...treeEnv(data.tree) };
  const session = startTerm(path, size, {
    data: (chunk) => {
      scrollback.push(chunk);
      for (const ws of sockets) ws.sendBinary(chunk);
    },
    exit: (code) => {
      state.terms.delete(id);
      dropTermToken(state, id);
      state.moving.delete(id);
      for (const ws of sockets) {
        try {
          ws.send(JSON.stringify({ exit: code }));
          ws.close(1000, "the shell exited");
        } catch {
          // the browser went first
        }
      }
      sockets.clear();
      tellTerms(state);
    },
  }, Object.keys(env).length ? env : undefined);
  const live: LiveTerm = {
    info: { id, repoId: repo.id, path, place, attached: false, viewers: [], startedAt: Date.now(), ...handleOf(state, repo.id, path, id), ...(label ? { label } : {}) },
    pty: { session, scrollback },
    sockets,
  };
  state.terms.set(id, live);
  tellTerms(state);
  noteShell(state, repo);
  return live;
}

/** a shell someone opened, as a line of who did what (FR-074); a restore
 *  with nobody asking leaves none */
function noteShell(state: ServerState, repo: Repo): void {
  const who = actor();
  if (who) state.people.note(who, "opened a shell", { id: repo.id, name: repo.name });
}

/** A socket onto a shell on tmux: the session made when this is the first
 *  socket to name it, then what scrolled off before now, then a client of
 *  the socket's own on the session, which tmux draws for and asks about the
 *  terminal while the browser is there to answer. A session that turns out
 *  gone (the shell exited with no one watching) is told so. */
async function joinTmuxTerm(state: ServerState, tmux: string[], ws: ServerWebSocket<TermSocket>): Promise<void> {
  const { repo, id, place, label, cols, rows, path } = ws.data;
  const size = { cols, rows };
  let live = state.terms.get(id);
  if (!live) {
    const named = label ? { label } : {};
    await newSession(tmux, { id, repoId: repo.id, path, place, ...handleOf(state, repo.id, path, id), ...named, env: { ...sessionEnv(state, repo.id, path, id), ...treeEnv(ws.data.tree) } }, size);
    live = {
      info: { id, repoId: repo.id, path, place, attached: false, viewers: [], startedAt: Date.now(), ...handleOf(state, repo.id, path, id), ...named },
      pty: null,
      sockets: new Set(),
    };
    state.terms.set(id, live);
    tellTerms(state);
    noteShell(state, repo);
    const start = ws.data.start;
    if (start) void typeAgent(state, live, repo, start, ws.data.prompt).catch(() => {});
  } else if (!(await hasSession(tmux, id))) {
    state.terms.delete(id);
    dropTermToken(state, id);
    tellTerms(state);
    ws.close(TERM_GONE, "that shell is gone");
    return;
  }
  const missed = await history(tmux, id, rows);
  if (ws.readyState !== WebSocket.OPEN) return;
  if (missed) ws.sendBinary(new TextEncoder().encode(missed));
  const held = live;
  const client = attachTmuxTerm(tmux, id, size, {
    data: (chunk) => {
      ws.sendBinary(chunk);
    },
    exit: (code) => {
      held.sockets.delete(ws);
      ws.data.client = undefined;
      void (held.ending ? Promise.resolve(false) : hasSession(tmux, id)).then((alive) => {
        try {
          if (alive) {
            // the client went but the shell did not (a detach from inside):
            // no exit frame, so the browser rejoins and gets a new client
            ws.close(1000, "the client detached");
          } else {
            if (state.terms.get(id) === held) {
              state.terms.delete(id);
              dropTermToken(state, id);
              state.moving.delete(id);
            }
            // A shell that exited leaves nothing worth restoring, but the
            // session can also be gone because the tmux server went with its
            // container or its machine, which is the one case where what it
            // left is the whole point. Only the first forgets. The client
            // exits 0 when its session ended under a live server, which
            // includes the last shell on a Mac's tmux server, where the
            // server then exits with it (`exit-empty on`) and asking it
            // afterwards finds nothing; it exits 1 when the server went.
            // The sweep's end kept the record on purpose, and it is what a
            // restore wants.
            void (code === 0 ? Promise.resolve(true) : serverUp(tmux)).then(async (exited) => {
              if (!exited || held.kept) return;
              await state.keeping;
              await forgetKept(id);
            });
            ws.send(JSON.stringify({ exit: code }));
            ws.close(1000, "the shell exited");
          }
        } catch {
          // the browser went first
        }
        tellTerms(state);
      });
    },
  });
  ws.data.live = held;
  ws.data.client = client;
  held.sockets.add(ws);
  tellTerms(state);
}

interface HistoryCache {
  at: number;
  /** the scan the repo→project map was built from */
  scannedAt: number;
  /** null when the CLI could not be located */
  bin: string | null;
  value: HistoryOverview;
}

/** claude-history syncs hourly; a five-minute memo keeps the two CLI calls
 *  behind the overview off every reload. */
const HISTORY_TTL = 5 * 60_000;

const isFlowChoice = (v: unknown): v is FlowChoice => v === "continue" || v === "retry" || v === "stop";

const isHistoryWindow = (v: unknown): v is HistoryWindow =>
  typeof v === "string" && (HISTORY_WINDOWS as readonly string[]).includes(v);

/** Only the costs view's explicit 90-day window widens the archive strip. */
const overviewDays = (window: string | null): number => (window === "90d" ? 90 : RING_DAYS);

async function loadHistory(state: ServerState, force = false, days = RING_DAYS): Promise<HistoryCache> {
  const c = state.history.get(days);
  if (
    !force &&
    c &&
    c.scannedAt === state.result.scannedAt &&
    Date.now() - c.at < HISTORY_TTL
  ) {
    return c;
  }
  const pending = state.historyPending.get(days);
  if (pending) return pending;
  const scannedAt = state.result.scannedAt;
  const building = (async () => {
    const cfg = await loadConfig();
    const loc = locateHistory(cfg);
    let entry: HistoryCache;
    if ("reason" in loc) {
      entry = {
        at: Date.now(),
        scannedAt,
        bin: null,
        value: { available: false, reason: loc.reason, fetchedAt: Date.now() },
      };
    } else {
      const value = await historyOverview(loc.bin, state.result.repos, new Date(), days).catch(
        (err: unknown): HistoryOverview => ({
          available: false,
          reason: String(err instanceof Error ? err.message : err),
          fetchedAt: Date.now(),
        }),
      );
      entry = { at: Date.now(), scannedAt, bin: loc.bin, value };
    }
    state.history.set(days, entry);
    return entry;
  })().finally(() => {
    state.historyPending.delete(days);
  });
  state.historyPending.set(days, building);
  return building;
}

/** The CLI and the project id behind one repo's history routes. */
async function historyContext(
  state: ServerState,
  repo: Repo,
): Promise<{ bin: string; project: string }> {
  const c = await loadHistory(state);
  const v = c.value;
  if (!v.available) throw new HttpError(503, v.reason);
  if (!c.bin) throw new HttpError(503, "claude-history is not available");
  const h = v.repos[repo.id];
  if (!h) throw new HttpError(404, "no Claude sessions recorded for this repo");
  return { bin: c.bin, project: h.project };
}

/** Scan options from config — DEFAULT_IGNORE plus whatever the user added.
 *  A repo's tip comes off the remotes the activity pass has found to be the
 *  user's own; until it has looked, none. */
function scanOpts(state: ServerState, cfg: CanopyConfig): Required<ScanOptions> {
  return {
    maxDepth: cfg.maxDepth,
    ignore: [...DEFAULT_IGNORE, ...cfg.ignore],
    tipRemotes: (path) => state.own.get(path) ?? [],
  };
}

type PeerSettings = Pick<CanopyConfig, "self" | "peers" | "peerSync" | "seed">;

/** The test hook behind `peerSettings`: CANOPY_PEERS_JSON, read only under
 *  NODE_ENV=test (bun test sets it), so a local folder named as a peer
 *  (alias null) — which config validation would refuse — never reaches a
 *  real run. Pure, so the gate itself can be tested without a server. */
export function peerSettingsFromEnv(env: Record<string, string | undefined>): PeerSettings | null {
  if (env["NODE_ENV"] !== "test") return null;
  const raw = env["CANOPY_PEERS_JSON"];
  return raw ? (JSON.parse(raw) as PeerSettings) : null;
}

/** The peer settings: the config's, or CANOPY_PEERS_JSON in tests. */
async function peerSettings(): Promise<PeerSettings> {
  const fromEnv = peerSettingsFromEnv(process.env);
  if (fromEnv) return fromEnv;
  const cfg = await loadConfig();
  return { self: cfg.self, peers: cfg.peers, peerSync: cfg.peerSync, seed: cfg.seed };
}

const enc = new TextEncoder();

/** An error carrying the status the client should see. */
class HttpError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

/** A branch run the runner refused because its repo's branch slots are
 *  full: a 409 to a route, and a card that waits to a coordinator. */
class SlotsFullError extends HttpError {
  constructor(message: string) {
    super(409, message);
  }
}

/** A shell a person's words or keys may go into from outside its terminal:
 *  a live shell, a task's session or the ranger's, on tmux. Its tmux base. */
async function steerableShell(state: ServerState, term: string): Promise<string[]> {
  const live = state.terms.get(term);
  const known = (live !== undefined && !live.ending) || state.tasks.knows(term) || state.ranger.knows(term);
  if (!known) throw new HttpError(404, "no such shell");
  if (!state.tmux) throw new HttpError(400, "typing into a shell from here needs tmux shells");
  if (!(await hasSession(state.tmux, term))) throw new HttpError(404, "no such shell");
  return state.tmux;
}

/** Why a shell's agent cannot take a steer now: its hooks say it waits on a
 *  permission or a question, or an ask of its is open. Typed words and an
 *  Enter would answer that, and an answer is a deliberate act. */
function shellWaits(state: ServerState, term: string): string | null {
  const open = new Set(state.asks.list().filter((a) => a.state === "open").map((a) => a.agent));
  const card = state.registry.list().find((c) => c.where.canopy?.term === term && isLiveAgent(c) && (cardAsks(c) || open.has(c.id)));
  if (!card) return null;
  return `it waits on you (${card.waiting ?? "an ask"}): answer that in its shell or the inbox, where an answer is a deliberate act`;
}

/** a message or a stop into a run, its refusals as the HTTP errors they
 *  are: a run not held here is 404, one that cannot take it now is 409 */
function steering<T>(act: () => T): T {
  try {
    return act();
  } catch (err) {
    if (err instanceof UnknownRunError) throw new HttpError(404, "no such run");
    if (err instanceof SteerError) throw new HttpError(409, err.message);
    throw err;
  }
}

/** `steering` for an act that settles later */
async function steeringLater<T>(act: () => Promise<T>): Promise<T> {
  try {
    return await act();
  } catch (err) {
    return steering(() => {
      throw err;
    });
  }
}

/** a files-section call, its refusals as the HTTP errors they are */
async function finding<T>(run: () => Promise<T>): Promise<T> {
  try {
    return await run();
  } catch (err) {
    if (err instanceof FinderError) throw new HttpError(err.status, err.message);
    throw err;
  }
}

/** Ends the event streams the callers `ids` hold: a stream is opened once
 *  and then only written to, so a caller dropped since would go on reading
 *  it. The page dials again, which now takes a token that still works. */
function endStreams(state: ServerState, ids: readonly string[]): void {
  let told = false;
  for (const [c, id] of state.streamCallers) {
    if (!ids.includes(id)) continue;
    state.streamCallers.delete(c);
    state.clients.delete(c);
    told = state.streams.delete(c) || told;
    try {
      c.close();
    } catch {
      // already closed by its reader
    }
  }
  if (told) tellDevices(state);
}

/** the events after which the push hub reads its "needs you" list again */
const PUSH_EVENTS: ReadonlySet<ServerEvent["type"]> = new Set(["run", "run-gone", "flow", "flow-gone", "asks", "landing", "prs", "triggers", "ranger"]);

/** The scope a stream's caller is held to (FR-074, plan 2): null for the
 *  whole backend, which is also a stream with no caller, since only a page
 *  outside enforce has none and that page is the owner's; `gone` for a
 *  stream whose caller was dropped, which hears nothing until it is ended. */
function streamScope(state: ServerState, c: ReadableStreamDefaultController<Uint8Array>): Scope | null | "gone" {
  const id = state.streamCallers.get(c);
  if (id === undefined) return null;
  const caller = state.callers.byId(id);
  return caller ? state.people.scopeOf(caller) : "gone";
}

function broadcast(state: ServerState, event: ServerEvent): void {
  // a commit in a kept worktree moves refs in the common git dir, which the
  // main checkout's watcher reports: its trees' counts are read again
  if (event.type === "repo") state.trees.touched(event.repo.path);
  if (PUSH_EVENTS.has(event.type)) state.push.poke();
  const data = enc.encode(`data: ${JSON.stringify(event)}\n\n`);
  // a backend where nobody is scoped sends every stream the same frame
  if (!state.people.anyScoped()) {
    for (const c of state.clients) send(state, c, data);
    return;
  }
  // a scoped person's streams hear the event cut to their teams' repos, or
  // not at all; the cut is made once a person
  const cuts = new Map<string, Uint8Array | null>();
  for (const c of state.clients) {
    const scope = streamScope(state, c);
    if (scope === "gone") continue;
    if (!scope) {
      send(state, c, data);
      continue;
    }
    let cut = cuts.get(scope.person);
    if (cut === undefined) {
      const ev = scopeEvent(event, viewOf(scope, state.result.repos));
      cut = ev ? enc.encode(`data: ${JSON.stringify(ev)}\n\n`) : null;
      cuts.set(scope.person, cut);
    }
    if (cut) send(state, c, cut);
  }
}

/** One frame down one stream; a stream that is gone is let go. */
function send(state: ServerState, c: ReadableStreamDefaultController<Uint8Array>, data: Uint8Array): void {
  try {
    c.enqueue(data);
  } catch {
    state.clients.delete(c);
    state.streamCallers.delete(c);
    state.streams.delete(c);
  }
}

/** The pair requests waiting, to every stream as `GET /api/auth` gives them
 *  (callers.ts `authInfo`): the whole list to a stream opened by a caller
 *  that holds admin, or to any stream while the gate does not enforce, and
 *  an empty one to the rest. A request names a device, an address and its
 *  code, which a read token must not learn. */
function broadcastPairs(state: ServerState, pending: PendingPair[]): void {
  const whole = enc.encode(`data: ${JSON.stringify({ type: "auth", pending } satisfies ServerEvent)}\n\n`);
  const none = enc.encode(`data: ${JSON.stringify({ type: "auth", pending: [] } satisfies ServerEvent)}\n\n`);
  const open = state.gate.mode !== "enforce";
  for (const c of state.clients) {
    const id = state.streamCallers.get(c);
    const caller = id === undefined ? null : state.callers.byId(id);
    // admin by the caller's kind and its person's role, both (FR-074); a
    // scoped person reads no pair request, whatever the mode
    const admin = caller !== null && state.gate.can(caller, "admin");
    const scoped = caller !== null && state.people.scopeOf(caller) !== null;
    send(state, c, (open && !scoped) || admin ? whole : none);
  }
}

/** Tells keep awake how many agents work on this machine: this backend's
 *  runs, and the registry's cards that are this machine's (core/awake). */
function recountAwake(state: ServerState): void {
  state.awake.setWorking(workingCount(state.runner.list(), state.registry.list(), state.backendName, hostname()));
}

const deviceList = (state: ServerState): Device[] => devicesOf(state.streams.values());

/** the device a stream id belongs to right now, by name, or null */
function deviceNameOf(state: ServerState, id: string | null): string | null {
  if (!id) return null;
  return deviceList(state).find((d) => d.id === id)?.name ?? null;
}

/** the devices list to every stream, a beat after the last change so a
 *  reload (one stream closing, another opening) is one event, not two */
function tellDevices(state: ServerState): void {
  const t = state.timers.get("devices");
  if (t) clearTimeout(t);
  state.timers.set(
    "devices",
    setTimeout(() => {
      state.timers.delete("devices");
      broadcast(state, { type: "devices", devices: deviceList(state) });
      // who is on, and where, follows the browsers (FR-074)
      state.people.sawDevices();
    }, 300),
  );
}

/** one shell as the list shows it: attached when any socket is on it, the
 *  devices behind those sockets by name */
function termInfo(state: ServerState, t: LiveTerm): TermInfo {
  const viewers: string[] = [];
  for (const ws of t.sockets) {
    const name = deviceNameOf(state, ws.data.device);
    if (name && !viewers.includes(name)) viewers.push(name);
  }
  // whose shell it is, off its token, which a restart keeps (FR-074)
  const who = state.callers.userOfTerm(t.info.id);
  return { ...t.info, attached: t.sockets.size > 0, viewers, ...(who ? { who } : {}) };
}

/** who a caller is, for the request or the socket being handled (server/actor) */
const actorOf = (state: ServerState, caller: Caller | null): Actor => ({ person: state.people.idOf(caller), kind: caller?.kind ?? "none" });

/** The person a start is made for, as a run's `who`: the caller's own, read
 *  only where a person's call starts the run. A start made in another's name
 *  (a coordinator's card, a trigger) passes none. */
const byWhom = (): { who?: string } => {
  const person = actor()?.person;
  return person ? { who: person } : {};
};

/** The repo a write named, for its line of activity: an id in the query or
 *  in a small JSON body, or a run's. The body is read off a clone, so the
 *  route still reads its own. */
async function repoNamed(state: ServerState, req: Request, url: URL): Promise<{ id: string; name: string } | undefined> {
  const refs: string[] = [];
  for (const k of ["id", "repo", "repoId"]) {
    const v = url.searchParams.get(k);
    if (v) refs.push(v);
  }
  const size = Number(req.headers.get("content-length") ?? "0");
  if ((req.headers.get("content-type") ?? "").includes("json") && size > 0 && size <= 64 * 1024) {
    const body: unknown = await req.clone().json().catch(() => null);
    if (typeof body === "object" && body !== null) {
      for (const k of ["id", "repo", "repoId", "primary", "run"]) {
        const v: unknown = Reflect.get(body, k);
        if (typeof v === "string" && v) refs.push(v);
      }
    }
  }
  for (const ref of refs) {
    const repo = state.result.repos.find((r) => r.id === ref);
    if (repo) return { id: repo.id, name: repo.name };
  }
  for (const ref of refs) {
    const run = state.runner.get(ref);
    const repo = run ? state.result.repos.find((r) => r.id === run.repoId) : undefined;
    if (repo) return { id: repo.id, name: repo.name };
  }
  return undefined;
}

/** the shells to every stream: after a start, an end, a join or a leave.
 *  Off the map alone, no tmux reconcile (that shells out) behind it; the
 *  GET does that. One being ended is left out, so no window adopts it in
 *  the moment before it goes. */
function tellTerms(state: ServerState): void {
  const terms = [...state.terms.values()].filter((t) => !t.ending && !t.info.task && !t.info.ranger).map((t) => termInfo(state, t));
  broadcast(state, { type: "terms", terms });
  state.tasks.refresh();
  state.ranger.refresh();
}

function repoById(state: ServerState, id: string): Repo {
  const repo = state.result.repos.find((r) => r.id === id);
  if (!repo) throw new HttpError(404, `unknown repo: ${id}`);
  return repo;
}

/** the image a paste or a design-mode picture sends, or the refusal to
 *  answer with: empty, or over `PASTE_MAX` */
async function imageBody(req: Request): Promise<ArrayBuffer | Response> {
  const bytes = await bodyUpTo(req, PASTE_MAX);
  if (!bytes) return json({ error: "the image is over 20 MB" }, 413);
  if (bytes.byteLength === 0) return json({ error: "the image is empty" }, 400);
  return bytes.buffer;
}

async function refreshAndBroadcast(
  state: ServerState,
  id: string,
): Promise<Repo> {
  return (await refreshHeld(state, id)).repo;
}

/** refreshAndBroadcast, saying whether the seed was held: a busy seed, or
 *  one whose stage runner could not read it, keeps its last status and is
 *  read again later */
async function refreshHeld(state: ServerState, id: string): Promise<{ repo: Repo; held: boolean }> {
  const repo = state.result.repos.find((r) => r.id === id);
  if (!repo) throw new HttpError(404, `unknown repo: ${id}`);
  if (busySeed(repo)) {
    scheduleRefresh(state, id, SEED_RETRY);
    return { repo, held: true };
  }
  const fresh = await refreshRepo(repo, state.own.get(repo.path) ?? []);
  if (seedHeld(fresh.error)) {
    scheduleRefresh(state, id, SEED_RETRY);
    return { repo, held: true };
  }
  // Re-find after the await: a concurrent rescan may have replaced the array,
  // and writing back a pre-await index would land in the wrong slot. The card
  // there may also be newer than the one this read started from: a peer pass
  // that ended meanwhile set its peers, and writing the old copy back dropped
  // them until the next rescan, since an unchanged pass applies nothing. So
  // only what was read, the status and the error, goes onto the card.
  const idx = state.result.repos.findIndex((r) => r.id === id);
  const now = state.result.repos[idx];
  const next: Repo = now ? (fresh === repo ? now : { ...now, status: fresh.status, error: fresh.error }) : fresh;
  if (idx !== -1) state.result.repos[idx] = next;
  broadcast(state, { type: "repo", repo: next });
  state.collisions.onRepo(next);
  if (goneRepo(next)) healGone(state, next);
  return { repo: next, held: false };
}

const GONE_CHECK = "canopy:gone";

/** A local repo whose checkout is no longer on disk: its folder moved,
 *  was renamed or deleted, or lost its .git. Its file events still match
 *  the old card, so it would read "not a readable repo" until something
 *  rescanned the source. A corrupt .git or a permission error leaves the
 *  checkout there, and stays a visible error rather than a heal. */
const goneRepo = (r: Repo): boolean => r.error !== undefined && !r.host && !r.forge && !existsSync(join(r.path, ".git"));

/** The heal: rescan the repo's source, which drops the card and finds the
 *  folder wherever it went under a source. It cannot loop, since a scan
 *  only finds checkouts that are there. */
function healGone(state: ServerState, repo: Repo): void {
  const rt = state.sources.find((s) => s.src.id === repo.source);
  if (!rt) return;
  state.health.report(GONE_CHECK, { state: "healing", why: `${repo.id} is gone from disk, rescanning ${rt.src.label}` });
  scheduleRescan(state, rt);
}

/** after a rescan: ok once no card is left for a checkout that is gone */
function reportGone(state: ServerState): void {
  const left = state.result.repos.filter(goneRepo).map((r) => r.id);
  state.health.report(GONE_CHECK, left.length === 0 ? { state: "ok" } : { state: "down", why: `still on the tree after a rescan: ${left.join(", ")}` });
}

const WATCH_GIT_HINTS = ["HEAD", "index", "ORIG_HEAD", "refs", "worktrees"];

/** the folders of the repos on this machine, for a session's rules */
const localRoots = (state: ServerState): string[] => state.result.repos.filter((r) => !r.host && !r.forge).map((r) => r.path);

/** A remember on an agent's ask: the agent's folder (its registry card) must
 *  be in a repo on this machine, and the rule one canopy offers for the call
 *  and that covers it; it is kept for that repo, which the agent's hook then
 *  reads through `/api/remembered/check`. */
function rememberForAsk(state: ServerState, ask: Ask, rule: string): { error: string } | { save: (by: string | null) => Promise<void> } {
  if (ask.kind !== "permission" || !ask.tool) return { error: "only a permission can be remembered" };
  const card = state.registry.list().find((c) => c.id === ask.agent);
  const root = card ? repoHolding(localRoots(state), card.cwd) : null;
  if (!card || !root) return { error: "that agent does not work in a repo on this machine, so its hook would never read the rule here" };
  let input: unknown;
  try {
    input = JSON.parse(ask.detail);
  } catch {
    input = null;
  }
  if (!input || typeof input !== "object" || Array.isArray(input)) return { error: "canopy cannot read that request's input" };
  const p = sessionAsk(ask.tool, input as Record<string, unknown>, card.cwd);
  const ok = sessionRemember(rule, p, root);
  if ("error" in ok) return ok;
  return {
    save: async (by) => {
      // the broker took the allow, so the answer key was good
      await state.remembered.add(rule, { kind: "repo", path: root }, { ...(by ? { by } : {}), from: ask.title, keyed: true });
      broadcast(state, { type: "remembered", rules: state.remembered.list() });
    },
  };
}

/** How often a remote source's repos get their status re-read: there is no
 *  watcher on another host, and a scan of a whole tree is too much to repeat. */
const REMOTE_REFRESH = 5 * 60_000;
/** how long after start a stage runner that has never answered reads down */
const STAGE_GRACE = 60_000;
const STAGE_NEVER = "the stage runner has not answered since canopy started: check that the stages container is up (docker compose ps, docker compose logs stages)";
/** why a runner whose hello lists no harness is not ready */
const NO_HARNESS = "the stage runner answers but can start neither claude nor codex: both must be installed on its PATH, outside the stage root, where the stage user cannot change them";

/** How long after start the first fetch and pull request pass runs. */
const ACTIVITY_DELAY = 3_000;

const bySource = (order: string[]) => (a: Repo, b: Repo): number =>
  order.indexOf(a.source) - order.indexOf(b.source) || a.id.localeCompare(b.id);

/** The tree the clients see, rebuilt from the sources after any change. */
function rebuildResult(state: ServerState, repos: Repo[]): void {
  const order = state.sources.map((rt) => rt.src.id);
  state.result = {
    root: state.root,
    sources: state.sources.map((rt) => ({ ...rt.src })),
    // Which forge repos are already cloned here can only be told once every
    // source is in the same list, so it is settled on the way out; the pull
    // request counts and the peer states ride along from the last activity
    // pass and the last peer pass.
    repos: linkHarness(
      linkFavorites(
        linkArchived(
          linkPeers(linkPulls(linkForgeClones([...repos].sort(bySource(order))), state.pulls), state.peerStates),
          state.archived,
        ),
        state.favorites,
      ),
      state.harness,
    ),
    scannedAt: Date.now(),
    backend: backendCaps(state.harnesses()),
  };
  syncRepoHealthSoon(state);
}

/** Seeds the harness mark once, from local repos whose root package declares
 *  the canopy name. A broken manifest skips that repo without leaving the
 *  config eligible for a later guess. */
async function seedHarness(state: ServerState): Promise<void> {
  const cfg = await loadConfig();
  if (cfg.harness !== null) return;
  const found: string[] = [];
  for (const repo of state.result.repos) {
    if (repo.host || repo.forge) continue;
    try {
      const manifest: unknown = JSON.parse(await readFile(join(repo.path, "package.json"), "utf8"));
      if (manifest !== null && typeof manifest === "object" && !Array.isArray(manifest) && "name" in manifest && manifest.name === "canopy") {
        found.push(repo.path);
      }
    } catch {
      // Missing, unreadable, or malformed package files do not block seeding.
    }
  }
  state.harness = new Set(await seedHarnessList(found));
  rebuildResult(state, state.result.repos);
}

/** the folder the health file sits in: its removal takes the file too */
const HEALTH_DIR = HEALTH_FILE.split("/")[0];

/** The repos' checks follow the tree, once a burst of rescans settles. */
function syncRepoHealthSoon(state: ServerState): void {
  // the first build of the tree runs inside the state's own construction
  if (!state.repoHealth) return;
  clearTimeout(state.repoHealthTimer);
  state.repoHealthTimer = setTimeout(() => void state.repoHealth.sync().catch((err) => console.error("canopy: repo health", err)), 1_000);
}

/** Whether a repo is the user's, which is what lets its own files ask for
 *  things to run on their own: its task file's auto flags, its health
 *  file's commands and auto heals. */
async function ownRepo(state: ServerState, repo: Repo): Promise<boolean> {
  // a seed's files are the agents' to write: nothing in them runs on its own
  if (isSeedPath(state.root, repo.path)) return false;
  // no remote is never the user's by this test, and asking gh costs a process
  if (!repo.remotes?.length) return false;
  if (state.login === undefined) state.login = await githubLogin();
  return (await accessFromUrls(repo.remotes ?? [], { login: state.login, permission: state.access })) === "ok";
}

/** Rescans one source and swaps its repos into the tree. A failed scan keeps
 *  the repos from the last good one and records why on the source. */
function scanOne(state: ServerState, rt: SourceRuntime, opts: Required<ScanOptions>): Promise<void> {
  if (rt.scanning) return rt.scanning;
  rt.scanning = (async () => {
    try {
      const fresh = (await scanSource(rt.src, opts)).map((r) => {
        // by the refusal, not by the seed being busy now: it may have gone
        // quiet between the read and here
        if (!seedHeld(r.error)) return r;
        // the scan's read was refused: keep the last status, read it later
        scheduleRefresh(state, r.id, SEED_RETRY);
        const was = state.result.repos.find((p) => p.id === r.id);
        return was ? { ...r, status: was.status, error: was.error } : r;
      });
      const kept = state.result.repos.filter((r) => r.source !== rt.src.id);
      // a kept worktree's card is named and filed after its checkout
      const dressed = rt.src.id === TREES_SOURCE ? state.trees.dress(fresh, kept) : fresh;
      rt.src = { ...rt.src, repos: dressed.length, scannedAt: Date.now(), error: undefined };
      rebuildResult(state, [...kept, ...dressed]);
    } catch (err) {
      rt.src = { ...rt.src, error: String(err instanceof Error ? err.message : err) };
      rebuildResult(state, state.result.repos);
    }
  })().finally(() => {
    rt.scanning = null;
  });
  return rt.scanning;
}

async function scanAll(state: ServerState): Promise<void> {
  const cfg = await loadConfig();
  const opts = scanOpts(state, cfg);
  state.ignore = opts.ignore;
  await Promise.all(state.sources.map((rt) => scanOne(state, rt, opts)));
}

/** Key for the debounce timer of a whole-source rescan (no repo owns it). */
const rescanKey = (id: string): string => `\0rescan:${id}`;

function scheduleRescan(state: ServerState, rt: SourceRuntime): void {
  const key = rescanKey(rt.src.id);
  clearTimeout(state.timers.get(key));
  state.timers.set(
    key,
    setTimeout(() => {
      state.timers.delete(key);
      void (async () => {
        try {
          const cfg = await loadConfig();
          const opts = scanOpts(state, cfg);
          state.ignore = opts.ignore;
          await scanOne(state, rt, opts);
          broadcast(state, { type: "scan", result: state.result });
        } catch {
          // a rescan that fails leaves the previous tree in place
        }
        reportGone(state);
      })();
    }, 1_000),
  );
}

/** A status re-read for one repo, debounced: a burst of file events, or a
 *  fetch and the watcher seeing its refs move, become one read. */
function scheduleRefresh(state: ServerState, id: string, wait = 400): void {
  clearTimeout(state.timers.get(id));
  state.timers.set(
    id,
    setTimeout(() => {
      state.timers.delete(id);
      // a busy seed keeps its last status and is read once it is quiet
      const repo = state.result.repos.find((r) => r.id === id);
      if (repo && busySeed(repo)) return scheduleRefresh(state, id, SEED_RETRY);
      refreshAndBroadcast(state, id).catch(() => {});
    }, wait),
  );
}

/** A status read for a run's or a flow's outcome: null, not the last
 *  status, for a busy seed, so nothing is judged on a reading from before
 *  the run; the card is read again once the seed is quiet. */
async function freshStatus(state: ServerState, id: string): Promise<RepoStatus | null> {
  const repo = state.result.repos.find((r) => r.id === id);
  if (repo && busySeed(repo)) {
    scheduleRefresh(state, id, SEED_RETRY);
    return null;
  }
  return refreshHeld(state, id)
    .then((r) => {
      if (r.held) return null;
      // a run's or a flow's outcome read: the seed's mirror follows it
      void syncMirror(state, r.repo.path);
      return r.repo.status;
    })
    .catch(() => null);
}

/** Brings a seed's mirror up to the seed, in the background: after canopy's
 *  own commit there and after a run's outcome is read there. A seed held
 *  now is left for the next sync; a failure is logged, never thrown. */
function syncMirror(state: ServerState, path: string): Promise<void> {
  if (!isSeedPath(state.root, path)) return Promise.resolve();
  return state.mirrors.sync(path).then(
    () => {},
    (err: unknown) => console.error(`canopy: mirror of ${path}:`, err instanceof Error ? err.message : err),
  );
}

/** the launch root's seeds, by path */
const seedPaths = (state: ServerState): string[] =>
  state.result.repos.filter((r) => r.source === LAUNCH_SOURCE && isSeedRepoId(r.id)).map((r) => r.path);

/** how often a status read put off by a busy seed asks again */
const SEED_RETRY = 1_000;

/** a seed canopy runs no git in for now (seedgit.ts) */
const busySeed = (repo: Repo): boolean => !repo.host && !repo.forge && seedBusy(repo.path);

function startWatcher(state: ServerState, rt: SourceRuntime): void {
  if (rt.src.kind !== "local" || rt.watcher) return;
  const sourceId = rt.src.id;
  try {
    rt.watcher = watch(
      rt.src.path,
      { recursive: true },
      (_ev, filename) => {
        if (!filename) return;
        const parts = filename.split("/");
        if (parts.some((p) => state.ignore.includes(p))) return;
        const gitIdx = parts.indexOf(".git");
        if (gitIdx !== -1) {
          const inner = parts[gitIdx + 1] ?? "";
          if (!WATCH_GIT_HINTS.includes(inner)) return;
        }
        // longest repo (by its path under this source) that prefixes the
        // changed path
        let match: Repo | null = null;
        for (const r of state.result.repos) {
          if (r.source !== sourceId) continue;
          const rel = repoRel(r);
          if (rel === "." || filename === rel || filename.startsWith(rel + "/")) {
            if (!match || rel.length > repoRel(match).length) match = r;
          }
        }
        if (!match) {
          // A .git appearing outside every known repo means a new clone or
          // init — only a rescan can pick it up. Try each location once: if
          // the rescan does find it, later events match a repo id instead.
          const owner = parts.slice(0, gitIdx).join("/");
          if (gitIdx !== -1 && !rt.probed.has(owner)) {
            rt.probed.add(owner);
            scheduleRescan(state, rt);
          }
          return;
        }
        scheduleRefresh(state, match.id);
        // a repo's checks follow its health file the moment it is saved
        const rel = repoRel(match);
        const inner = rel === "." ? filename : filename.slice(rel.length + 1);
        if (inner === HEALTH_FILE || inner === HEALTH_DIR) syncRepoHealthSoon(state);
      },
    );
    rt.watchError = null;
    // A watcher that dies (out of inotify watches, the folder gone) says so
    // here and nowhere else: it goes, and health heals it.
    const mine = rt.watcher;
    mine.on("error", (err) => {
      console.error(`watcher for ${rt.src.label} stopped:`, err);
      if (rt.watcher !== mine) return;
      rt.watchError = `it stopped: ${err instanceof Error ? err.message : String(err)}`;
      mine.close();
      rt.watcher = null;
      void state.health.probeNow(watchCheckId(rt));
    });
  } catch (err) {
    rt.watchError = `it could not start: ${err instanceof Error ? err.message : String(err)}`;
    console.error(`watcher unavailable for ${rt.src.label}:`, err);
  }
}

const watchCheckId = (rt: SourceRuntime): string => `canopy:watch:${rt.src.id}`;

/** Canopy's own pieces as health checks (the flows and the stage runner are
 *  added where they start). Most adapt a status the piece already keeps;
 *  tmux and the watchers are polled. */
function addCanopyChecks(state: ServerState, broker: boolean): void {
  const canopy = { kind: "canopy" } as const;
  state.health.add({ id: "canopy:worktrees", label: "worktrees", scope: canopy, heal: "button", every: 60_000, probe: () => state.warm.probe(), doHeal: async () => { await state.warm.prune(); } });
  const streams = [
    ["canopy:tailchan", "tailchan stream"],
    ["canopy:registry", "agent registry stream"],
    ["canopy:asks", "asks stream"],
  ] as const;
  for (const [id, label] of streams) {
    state.health.add({ id, label, scope: canopy, heal: "self" });
    if (!broker) state.health.report(id, { state: "off" });
  }
  state.health.add({
    id: "canopy:ranger",
    label: "the ranger",
    scope: canopy,
    heal: "self",
    doHeal: async () => {
      await state.ranger.restart();
    },
  });
  state.health.report("canopy:ranger", rangerResult(state.ranger.info()));
  state.health.add({ id: GONE_CHECK, label: "cards for checkouts that are gone", scope: canopy, heal: "self" });
  state.health.report(GONE_CHECK, { state: "ok" });
  // reported by the PR loop after each read; ok until it reads one
  state.health.add({ id: PRS_CHECK, label: "PR watch (gh)", scope: canopy, heal: "self" });
  state.health.report(PRS_CHECK, { state: "ok" });
  // fed by the push hub: down without a key or with every browser stale,
  // off while no browser has turned push on
  state.health.add({ id: PUSH_CHECK, label: "web push", scope: canopy, heal: "none" });
  // one check per trigger rule, added and removed as triggers.json changes
  // (the hub's rulesChanged dep); this first load makes them before any
  // poll, each ok until its rule polls
  void state.triggers.loadRules();
  // reported after each pull; off until the first one says otherwise
  state.health.add({ id: LIBRARY_SYNC_CHECK, label: "Library sync", scope: canopy, heal: "self" });
  state.health.report(LIBRARY_SYNC_CHECK, { state: "off", why: "librarySync is off" });
  // ok in both modes, the count in words: a log week would otherwise keep
  // the top bar on a warning the whole time
  state.health.add({
    id: CALLERS_CHECK,
    label: "caller check",
    scope: canopy,
    heal: "none",
    every: 30_000,
    probe: async () => {
      const { mode, refused } = state.gate;
      if (mode === "off") return { state: "off", why: "CANOPY_CALLERS=off: no caller is checked" };
      const n = `${refused.count} ${refused.count === 1 ? "call" : "calls"}`;
      return {
        state: "ok",
        detail: mode === "log" ? `log mode: ${n} would be refused under enforce; GET /api/auth lists the latest` : `enforce mode: ${n} refused`,
      };
    },
  });
  const base = state.tmux;
  state.health.add({
    id: "canopy:tmux",
    label: "shells server (tmux)",
    scope: canopy,
    heal: "none",
    every: 30_000,
    timeout: 5_000,
    probe: async () => {
      if (!base) return { state: "off" };
      const r = await exec([...base, "list-sessions"], { timeoutMs: 5_000 });
      if (r.code === 0) return { state: "ok" };
      if (!noServer(r.stderr)) return { state: "down", why: r.stderr.trim().split("\n")[0] || "tmux could not list its sessions" };
      // no server is how a machine with no shells yet looks; with shells
      // on record it is the server gone (its container restarted)
      const held = [...state.terms.values()].filter((t) => t.pty === null).length;
      return held ? { state: "down", why: `the tmux server is gone; ${held} ${held === 1 ? "shell was" : "shells were"} on it` } : { state: "ok", detail: "starts with the first shell" };
    },
  });
  for (const rt of state.sources) watchCheck(state, rt);
}

const PRS_CHECK = "canopy:prs";
/** fed by the push hub after its start and every pass (FR-042) */
const PUSH_CHECK = "canopy:push";
/** the prefix of the per-rule issue-poll checks, `canopy:triggers:<rule>` */
const TRIGGERS_CHECK = "canopy:triggers:";
const triggerCheckId = (rule: string): string => `${TRIGGERS_CHECK}${rule}`;
const LIBRARY_SYNC_CHECK = "canopy:library-sync";
const CALLERS_CHECK = "canopy:callers";

const PASS_LABEL = { "canopy:activity": "fetch and pull request pass", "canopy:remote": "remote repos refresh", "canopy:keep": "kept shells" } as const;

/** How a timed pass went. Its check appears with its first pass, so one
 *  that runs every few minutes never sits "checking" in the meantime; the
 *  next pass is its heal. */
function passReport(state: ServerState, id: keyof typeof PASS_LABEL, r: ProbeResult): void {
  if (!state.health.has(id)) state.health.add({ id, label: PASS_LABEL[id], scope: { kind: "canopy" }, heal: "self" });
  state.health.report(id, r);
}

/** A local source's watcher as a check, healed by starting it again. */
function watchCheck(state: ServerState, rt: SourceRuntime): void {
  if (rt.src.kind !== "local") return;
  state.health.add({
    id: watchCheckId(rt),
    label: `watching ${rt.src.label}`,
    scope: { kind: "canopy" },
    heal: "auto",
    every: 30_000,
    probe: async () => (rt.watcher ? { state: "ok" } : { state: "down", why: rt.watchError ?? "not watching" }),
    doHeal: async () => {
      rt.watcher?.close();
      rt.watcher = null;
      startWatcher(state, rt);
    },
  });
}

/** Re-reads every remote repo's status, a few at a time. Broadcast per
 *  repo, so a card updates as soon as its own answer is in. */
async function refreshRemote(state: ServerState): Promise<void> {
  // A forge answers with the whole list or nothing, so its source is scanned
  // again rather than walked repo by repo.
  const forges = state.sources.filter((rt) => rt.src.kind === "forgejo" && !rt.scanning);
  if (forges.length > 0) {
    const opts = scanOpts(state, await loadConfig());
    await Promise.all(forges.map((rt) => scanOne(state, rt, opts)));
    broadcast(state, { type: "scan", result: state.result });
  }
  const remote = new Set(
    state.sources.filter((rt) => rt.src.kind === "ssh" && !rt.scanning).map((rt) => rt.src.id),
  );
  const ids = state.result.repos.filter((r) => remote.has(r.source)).map((r) => r.id);
  let next = 0;
  const worker = async (): Promise<void> => {
    while (next < ids.length) {
      const id = ids[next++];
      if (id !== undefined) await refreshAndBroadcast(state, id).catch(() => {});
    }
  };
  await Promise.all(Array.from({ length: Math.min(4, ids.length) }, worker));
}

/** How many repos fetch at once: enough to get through the tree in a
 *  minute or two, few enough not to swamp a link or a rate limit. */
const FETCH_CONCURRENCY = 4;

/** A repo's own remotes, remembered by path. `learned` says this was the
 *  first look, so the caller can re-read a status taken before it. The
 *  GitHub lookups behind it are memoized in `access`. */
/** Whether `peer`'s remote on this repo is canopy's own: either the
 *  no-push marker is set, or the url is exactly what canopy would have
 *  written (peerUrl(peer, id)). The url check is what lets a half-made
 *  remote a crash left between `remote add` and the marker (url set,
 *  nothing else yet) be recognized as canopy's own and repaired rather
 *  than mistaken for a stranger's forever. A same-named remote matching
 *  neither is the user's own; initRepo leaves it alone, and this keeps it
 *  in `own` too, since it is exactly the kind of remote the origin fetch
 *  is for. Exported for a direct unit test of the url-match repair case. */
export async function isPeerRemote(repoPath: string, repoId: string, peer: Peer): Promise<boolean> {
  // through git(), so a seed's remotes are read only past the seed guard
  const url = await git(repoPath, ["remote", "get-url", peer.name]);
  if (url.code === 0 && url.stdout.trim() === peerUrl(peer, repoId)) return true;
  const pushurl = await git(repoPath, ["config", "--get", `remote.${peer.name}.pushurl`]);
  return pushurl.code === 0 && pushurl.stdout.trim() === NO_PUSH;
}

/** Exported for a direct unit test: narrowed to the slice of ServerState
 *  and Repo it actually needs, so a test can drive it against a bare fake
 *  (a `login` of `null` skips the real `gh api user` call below). */
export async function ownRemotesOf(
  state: { own: Map<string, string[]>; peerNamesSeen: Peer[]; login?: string | null; access: Map<string, boolean | null> },
  repo: { path: string; id: string },
): Promise<{ names: string[]; learned: boolean }> {
  const known = state.own.get(repo.path);
  if (known !== undefined) return { names: known, learned: false };
  // No disk read here: state.peerNamesSeen is the peer list as of the last
  // whole-tree pass (peerPass keeps it current and clears `own` itself when
  // it changes), so a memo miss costs one status read and some git config
  // reads, never a fresh peerSettings() call.
  const peers = state.peerNamesSeen;
  if (state.login === undefined) state.login = await githubLogin();
  let names = await ownRemotes(await listRemotes(repo.path), { login: state.login, permission: state.access });
  // Peer remotes are pulled by the peer pass, not the origin fetch, and kept
  // out of status.tip too: the tip reads only the names settled here.
  const drop = await Promise.all(
    names.map((n) => {
      const peer = peers.find((p) => p.name === n);
      return peer ? isPeerRemote(repo.path, repo.id, peer) : Promise.resolve(false);
    }),
  );
  names = names.filter((_, i) => !drop[i]);
  state.own.set(repo.path, names);
  return { names, learned: true };
}

/** Fetches every local repo's own remotes, a few at a time, and schedules
 *  a status re-read for each repo whose remote refs moved, or whose status
 *  was read before its own remotes were known and so has no tip yet. A
 *  repo with a run under way is skipped: a fetch landing mid-run would
 *  change the fingerprint the run's outcome is judged by. */
async function fetchLocal(state: ServerState): Promise<void> {
  const local = new Set(state.sources.filter((rt) => rt.src.kind === "local").map((rt) => rt.src.id));
  const repos = state.result.repos.filter(
    (r) => local.has(r.source) && !r.forge && !r.error && (r.remotes?.length ?? 0) > 0 && !(state.seedsStayHome && isSeedPath(state.root, r.path)),
  );
  await mapPool(repos, FETCH_CONCURRENCY, async (repo) => {
    const { names, learned } = await ownRemotesOf(state, repo);
    if (names.length === 0) return;
    if (state.runner.activeFor(repo.id)) return;
    const { changed } = await fetchRepo(repo.path, names);
    if (changed || learned) scheduleRefresh(state, repo.id);
  });
}

/** Re-reads the open pull request counts for every repo the gh login can
 *  see and broadcasts each repo whose count changed. A missing or logged
 *  out gh leaves the counts as they were. */
async function refreshPulls(state: ServerState): Promise<void> {
  const r = await exec(["gh", "api", "graphql", "--paginate", "--slurp", "-f", `query=${PULLS_QUERY}`], {
    timeoutMs: 60_000,
  });
  if (r.code !== 0) return;
  let body: unknown;
  try {
    body = JSON.parse(r.stdout);
  } catch {
    return;
  }
  state.pulls = parsePullCounts(body);
  const before = state.result.repos;
  const after = linkArchived(linkPulls(before, state.pulls), state.archived);
  state.result.repos = after;
  after.forEach((repo, i) => {
    // A count first arriving as zero is what the browser already assumes;
    // announcing it would pulse most of the board on every start.
    const was = before[i]?.pulls?.open ?? 0;
    const counted = was > 0 || (repo.pulls?.open ?? 0) > 0;
    if (repo !== before[i] && (counted || repo.archived !== before[i]?.archived)) {
      broadcast(state, { type: "repo", repo });
      state.collisions.onRepo(repo);
    }
  });
}

/** A GitHub login that did not resolve (gh offline when the server started,
 *  a DNS hiccup) is asked for again on every pass until it answers. Every
 *  repo judged while it was missing had its GitHub remotes counted as not
 *  the user's, so no background fetch and no remote tip; those judgements,
 *  and the push lookups that failed with it, are made again. */
async function retryLogin(state: ServerState): Promise<void> {
  if (state.login !== null) return;
  const login = await githubLogin();
  if (!login) return;
  state.login = login;
  state.own.clear();
  for (const [slug, perm] of state.access) if (perm === null) state.access.delete(slug);
}

/** The activity pass: fetch the user's own repos, then count their pull
 *  requests, each on the remote refresh timer and once soon after start. */
function refreshActivity(state: ServerState): Promise<void> {
  if (state.activity) return state.activity;
  state.activity = (async () => {
    try {
      await retryLogin(state);
      // every seed's mirror, so the gate is at most one pass behind
      await Promise.all(seedPaths(state).map((p) => syncMirror(state, p)));
      const cfg = await loadConfig();
      if (cfg.fetch) await fetchLocal(state);
      await refreshPeers(state).catch((err) => console.error("canopy: peer pass", err));
      await refreshPulls(state);
      passReport(state, "canopy:activity", { state: "ok" });
    } catch (err) {
      console.error("activity refresh failed:", err);
      passReport(state, "canopy:activity", { state: "down", why: err instanceof Error ? err.message : String(err) });
    }
  })().finally(() => {
    state.activity = null;
  });
  return state.activity;
}

/** A repo peer sync covers: a local repo under the launch root, with no
 *  ongoing scan error, not a seed on an isolated backend, where canopy
 *  runs no git in one (amendment 4, ruling 9), and not a linked worktree,
 *  whose config and refs are its main checkout's (isLinkedWorktree). */
const peerable = (state: ServerState, r: Repo): boolean =>
  r.source === LAUNCH_SOURCE && !r.host && !r.forge && !r.error && !(state.seedsStayHome && isSeedRepoId(r.id)) && !isLinkedWorktree(r.path);

/** Pulls from every peer: snapshot, fetch, fast-forward, clone what is
 *  missing. Repos with a run under way are skipped, like the fetch. A timer
 *  pass, a manual /api/peers/sync, and every route action (sync, take,
 *  track, seed) all go through the one peering queue (withPeering), so none of
 *  them ever runs at the same time as another; a pass specifically also
 *  coalesces through queuePass, since a second timer tick or sync request
 *  while one is already pending should join it, not queue a duplicate pass
 *  behind it. */
function refreshPeers(state: ServerState): Promise<void> {
  return queuePass(state, () => peerPass(state));
}

async function peerPass(state: ServerState): Promise<void> {
  const s = await peerSettings();
  notePeerList(state, s.peers);
  if (s.peerSync === "off" || !s.self) return;
  if (s.peers.length === 0) return;
  const dry = s.peerSync === "dry";
  const repos = state.result.repos.filter((r) => peerable(state, r) && !state.runner.activeFor(r.id));
  for (const r of repos) {
    if (state.inited.has(r.path)) continue;
    await initRepo(r.path, r.id, s.peers, dry);
    // Only a non-dry setup counts as inited: a dry pass wrote no remotes, so
    // flipping to "on" without a restart must still set them up.
    if (!dry) state.inited.add(r.path);
  }
  const { states, seen, slips, cloned, failed } = await syncAll(
    repos.map((r) => r.id),
    { self: s.self, peers: s.peers, seed: s.seed, dry, root: state.root, ...(state.seedsStayHome ? { skip: isSeedRepoId } : {}) },
    FETCH_CONCURRENCY,
  );
  if (seenChanged(state.peerSeen, seen)) broadcast(state, { type: "peers", seen });
  state.peerSeen = seen;
  for (const [id, st] of states) applyPeerState(state, id, st);
  for (const f of failed) console.error(`canopy: peer clone failed: ${f.id}: ${f.error}`);
  for (const f of slips) console.error(`canopy: peer fetch failed: ${f.peer} ${f.id}: ${f.error}`);
  // In dry mode cloneMissing only lists what it would clone, without making
  // the folder, so `cloned` here is not real: nothing to rescan or announce.
  if (!dry && cloned.length > 0) {
    const launch = state.sources.find((rt) => rt.src.id === LAUNCH_SOURCE);
    if (launch) await scanOne(state, launch, scanOpts(state, await loadConfig()));
    broadcast(state, { type: "scan", result: state.result });
  }
  // Drop peer state for anything no longer in the tree: a repo removed since
  // the last pass, or (defensively) an id that never belonged there.
  const treeIds = new Set(state.result.repos.map((r) => r.id));
  for (const id of state.peerStates.keys()) if (!treeIds.has(id)) state.peerStates.delete(id);
}

/** Whether `after` differs from `before`, ignoring `at` and ignoring order:
 *  syncAll's workers race, so which peer gets marked first varies pass to
 *  pass even when reachability itself hasn't changed. */
function seenChanged(before: PeerSeen[], after: PeerSeen[]): boolean {
  const key = (list: PeerSeen[]) =>
    JSON.stringify([...list].map((s) => ({ ...s, at: 0 })).sort((a, b) => a.name.localeCompare(b.name)));
  return key(before) !== key(after);
}

/** Whether two peer lists are the same, ignoring order: what ownRemotesOf's
 *  classification actually depends on (name, alias and root all feed
 *  peerUrl; a change to any of them, not just a name added or removed,
 *  means a repo's remotes need judging again). */
function samePeerList(a: Peer[], b: Peer[]): boolean {
  const key = (list: Peer[]) => JSON.stringify([...list].sort((x, y) => x.name.localeCompare(y.name)));
  return key(a) === key(b);
}

/** Keeps `peerNamesSeen` (what ownRemotesOf reads, never the disk) in step
 *  with the peer list: called once per pass, off or on, dry or not, so a
 *  repo's remotes are classified against whatever the peer list actually
 *  is right now rather than whatever it was on the last own-remotes memo
 *  miss (which, once every repo is warm, might be never). Clears `own`
 *  only when the list actually changed, so a same-list call costs nothing.
 *  Exported for a direct unit test of this bookkeeping on its own. */
export function notePeerList(state: { own: Map<string, string[]>; peerNamesSeen: Peer[] }, peers: Peer[]): void {
  if (samePeerList(state.peerNamesSeen, peers)) return;
  state.own.clear();
  state.peerNamesSeen = peers;
}

/** What the peer routes (server/peers) reach of this server. */
const peerDeps = (state: ServerState): PeerDeps => ({
  state,
  peerSettings,
  refreshPeers: () => refreshPeers(state),
  peerable: (repo) => peerable(state, repo),
  applyPeerState: (id, st) => applyPeerState(state, id, st),
  refreshAndBroadcast: (id) => refreshAndBroadcast(state, id),
});

/** The divergences in a repo's new peer state not reported yet. `seen`
 *  keeps exactly the pairs diverged now, so one that settles and later
 *  diverges again is reported again. A state that carries an error may
 *  have stopped before it compared anything, so its short list forgets
 *  nothing. Exported for a direct unit test. */
export function newDivergences(
  seen: Map<string, Set<string>>,
  id: string,
  diverged: PeerBranch[],
  opts: { errored?: boolean } = {},
): PeerBranch[] {
  const had = seen.get(id);
  const now = new Set<string>(opts.errored ? had : []);
  const fresh: PeerBranch[] = [];
  for (const d of diverged) {
    const key = `${d.branch} ${d.peer}`;
    now.add(key);
    if (!had?.has(key)) fresh.push(d);
  }
  if (now.size > 0) seen.set(id, now);
  else seen.delete(id);
  return fresh;
}

/** Records one repo's peer state, notifies on a divergence the first time it
 *  is seen, schedules a status re-read when something moved, and broadcasts
 *  the repo only when its peer state actually changed (broadcasting every
 *  repo each pass would pulse the whole board). Ignores an id not in the
 *  tree: a dry pass's would-be clone, or a repo removed mid-pass. */
function applyPeerState(state: ServerState, id: string, st: PeerState): void {
  const idx = state.result.repos.findIndex((r) => r.id === id);
  if (idx === -1) return;
  const before = state.peerStates.get(id);
  const changed = !before || JSON.stringify({ ...before, at: 0 }) !== JSON.stringify({ ...st, at: 0 });
  state.peerStates.set(id, st);
  if (!changed) return;
  for (const d of newDivergences(state.divergedSeen, id, st.diverged, { errored: !!st.error })) notifyDiverged(id, d);
  if (st.moved.length > 0 || (st.upstreams?.length ?? 0) > 0) scheduleRefresh(state, id);
  const repo = state.result.repos[idx]!;
  const next = { ...repo, peers: st };
  state.result.repos[idx] = next;
  broadcast(state, { type: "repo", repo: next });
  state.collisions.onRepo(next);
}

/** Best effort: `ctl` exists only where _control is installed. The PATH is
 *  passed explicitly: `Bun.which` with no options resolves against the PATH
 *  the process started with, not a later `process.env["PATH"]`, which would
 *  otherwise make this unstubbable in a test. */
function notifyDiverged(id: string, d: PeerBranch): void {
  const ctl = Bun.which("ctl", { PATH: process.env["PATH"] ?? "" });
  if (!ctl) return;
  void exec([ctl, "notify", "soft", `${id}: ${d.branch} diverged from ${d.peer} (${d.behind} here, ${d.ahead} there)`], { timeoutMs: 10_000 });
}

/* ---------- adding a source: check the folder before storing it ---------- */

/** Parses the add-a-folder body; anything off gets a 400 with the reason. */
function parseSourceInput(v: unknown): SourceInput {
  if (!v || typeof v !== "object") throw new HttpError(400, "malformed source");
  const b = v as {
    kind?: unknown;
    path?: unknown;
    host?: unknown;
    label?: unknown;
    url?: unknown;
    tokenFile?: unknown;
  };
  const path = typeof b.path === "string" ? b.path.trim() : "";
  const label = typeof b.label === "string" && b.label.trim() ? b.label.trim() : undefined;
  if (b.kind === "local") {
    if (!path) throw new HttpError(400, "a folder path is needed");
    return { kind: "local", path, ...(label ? { label } : {}) };
  }
  if (b.kind === "ssh") {
    const host = typeof b.host === "string" ? b.host.trim() : "";
    if (!isSshHost(host)) throw new HttpError(400, "an ssh host alias is needed");
    return { kind: "ssh", host, path: path || "~", ...(label ? { label } : {}) };
  }
  if (b.kind === "forgejo") {
    const raw = typeof b.url === "string" ? b.url.trim() : "";
    if (!raw) throw new HttpError(400, "the forge's address is needed");
    const tokenFile = typeof b.tokenFile === "string" ? b.tokenFile.trim() : "";
    let url: string;
    try {
      url = apiBase(raw);
    } catch (err) {
      throw new HttpError(400, String(err instanceof Error ? err.message : err));
    }
    return {
      kind: "forgejo",
      url,
      ...(tokenFile ? { tokenFile } : {}),
      ...(label ? { label } : {}),
    };
  }
  throw new HttpError(400, "kind must be local, ssh or forgejo");
}

/** The folder as its host knows it: absolute, and confirmed to be a
 *  directory. A remote check also proves ssh can get in at all. */
async function resolveSource(input: SourceInput): Promise<SourceInput> {
  if (input.kind === "forgejo") {
    // Listing the repos is the only check worth making: it proves the
    // address answers, the token is accepted, and there is something to show.
    try {
      await listForgeRepos(input, { timeoutMs: 20_000 });
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      throw new HttpError(err instanceof ForgeAuthError ? 400 : 502, msg);
    }
    return input;
  }
  if (input.kind === "local") {
    const path = resolve(expandHome(input.path));
    const st = await stat(path).catch(() => null);
    if (!st?.isDirectory()) throw new HttpError(400, `not a folder: ${path}`);
    return { ...input, path };
  }
  const r = await onHost(
    input.host,
    ["sh", "-c", `cd ${tildeQuote(input.path)} && pwd -P`],
    { timeoutMs: 20_000 },
  );
  if (r.code === 255) {
    throw new HttpError(502, `ssh ${input.host}: ${r.stderr.trim() || "connection failed"}`);
  }
  const path = r.stdout.trim();
  if (r.code !== 0 || !path.startsWith("/")) {
    throw new HttpError(400, `${input.host}: ${r.stderr.trim() || `not a folder: ${input.path}`}`);
  }
  return { ...input, path };
}

/** A local folder inside, or around, one already scanned would list the
 *  same repos twice under two ids. */
function overlapping(state: ServerState, path: string): Source | undefined {
  return state.sources
    .map((rt) => rt.src)
    .find(
      (s) =>
        s.kind === "local" &&
        (s.path === path || path.startsWith(s.path + "/") || s.path.startsWith(path + "/")),
    );
}

async function sshHosts(): Promise<string[]> {
  const text = await readFile(join(homedir(), ".ssh", "config"), "utf8").catch(() => "");
  return parseSshHosts(text);
}

/** how many repos a search runs git grep in at once */
const GREP_CONCURRENCY = 8;
/** the longest search a browser can ask for */
const GREP_MAX = 200;

/** One search term, checked: git grep reads a newline as two patterns and a
 *  NUL cannot reach an argv at all, so both are refused rather than mangled. */
function grepQuery(v: unknown): string {
  const q = typeof v === "string" ? v.trim() : "";
  if (q === "") throw new HttpError(400, "empty query");
  if (q.length > GREP_MAX) throw new HttpError(400, `query longer than ${GREP_MAX} characters`);
  if (/[\n\r\0]/.test(q)) throw new HttpError(400, "query must be one line");
  return q;
}

const json = (body: unknown, status = 200): Response =>
  Response.json(body, { status });

async function handleApi(
  state: ServerState,
  req: Request,
  url: URL,
  key: string,
  /** who is calling, as route() read it; read once, since a ticket is spent there */
  caller: Caller | null,
): Promise<Response> {
  const path = url.pathname;
  const method = req.method;
  const here = onThisMachine(key, url);

  if (path === "/api/tree" && method === "GET") return json(state.result);
  if (path === "/api/about" && method === "GET") return json(state.about);
  // what a redeploy would cut off, asked by the deploy script on the host,
  // which holds no token: ids, repos and states, none of an agent's words
  if (path === "/api/going" && method === "GET") {
    return json({ going: goingOf(state.runner.list(), state.flows.list(), state.flows.fleets(), state.landing.info().entries) });
  }
  if (path === "/api/voice" && method === "GET") return json({ model: state.voice?.model ?? null, live: state.live?.model ?? null, dictate: state.dictate !== null } satisfies VoiceInfo);
  if (path === "/api/voice/dictate" && method === "POST") {
    if (!state.dictate) return json({ error: "dictation is off: this backend has no CANOPY_TRANSCRIBE_URL" }, 503);
    const tooBig = { error: `a clip over ${DICTATE_MAX / 1024 / 1024} MB` };
    const data = await bodyUpTo(req, DICTATE_MAX);
    if (!data) return json(tooBig, 413);
    if (data.length === 0) return json({ error: "the clip is empty" }, 400);
    const type = req.headers.get("content-type") ?? "audio/webm";
    try {
      const text = await state.dictate(data, dictationName(type), type);
      if (state.speech) {
        state.recordCost({
          at: Date.now(),
          service: "speech",
          provider: state.speech.provider,
          model: state.speech.model,
          repo: null,
          repoName: null,
          run: null,
          label: "dictation",
          session: null,
          usd: null,
          tokens: null,
          seconds: saneSeconds(Number(url.searchParams.get("seconds"))),
        });
      }
      return json({ text } satisfies Dictation);
    } catch (e) {
      return json({ error: e instanceof Error ? e.message : String(e) }, 502);
    }
  }
  if (path === "/api/voice/live" && method === "POST") {
    if (!state.live) return json({ error: "GPT-Live is off: this backend has no CANOPY_LIVE_KEY" }, 503);
    const tooBig = { error: `an offer over ${LIVE_OFFER_MAX / 1024} KB` };
    const offer = await bodyUpTo(req, LIVE_OFFER_MAX);
    if (!offer) return json(tooBig, 413);
    const text = new TextDecoder().decode(offer);
    let sdp: unknown;
    let context: VoiceContext | undefined;
    try {
      const body: unknown = JSON.parse(text);
      sdp = typeof body === "object" && body !== null && "sdp" in body ? body.sdp : undefined;
      if (typeof body === "object" && body !== null && "context" in body) {
        const parsed = parseVoiceContext(body.context);
        if (!parsed) return json({ error: "invalid voice context" }, 400);
        context = parsed;
      }
    } catch {
      sdp = undefined;
    }
    if (typeof sdp !== "string" || !sdp.trim()) return json({ error: "an SDP offer is required" }, 400);
    try {
      return json(await state.live.open(sdp, context));
    } catch (e) {
      return json({ error: e instanceof Error ? e.message : String(e) }, 502);
    }
  }
  // the page says how long a call ran when it ends; the minutes are billed
  // on this backend's key, so the row is written here
  if (path === "/api/voice/ended" && method === "POST") {
    const body: unknown = await req.json().catch(() => null);
    if (typeof body !== "object" || body === null || !("engine" in body) || (body.engine !== "eleven" && body.engine !== "live")) return json({ error: "engine is eleven or live" }, 400);
    const seconds = saneSeconds("seconds" in body ? body.seconds : null);
    if (seconds === null) return json({ error: "seconds is a call's length" }, 400);
    const context = "context" in body ? parseVoiceContext(body.context) : null;
    const live = body.engine === "live";
    const repo = context && context.kind !== "global" ? context.repo : null;
    state.recordCost({
      at: Date.now(),
      service: "voice",
      provider: live ? "openai" : "elevenlabs",
      model: (live ? state.live?.model : state.voice?.model) ?? null,
      repo: repo?.path ?? null,
      repoName: repo?.name ?? null,
      run: context?.kind === "chat" ? context.chat.id : null,
      label: "voice call",
      session: null,
      usd: null,
      tokens: null,
      seconds,
    });
    return json({ ok: true });
  }
  if (path === "/api/costs" && method === "GET") {
    const days = Math.min(400, Math.max(1, Math.floor(Number(url.searchParams.get("days") ?? 30)) || 30));
    const since = sinceDays(days, Date.now());
    const [rows, prices] = await Promise.all([readCosts(since), loadPrices()]);
    const idOf = (p: string): string | null => repoAtPath(state.result.repos, p)?.id ?? null;
    return json({ since, rows: servedRows(rows, prices, idOf), priced: prices !== null } satisfies CostReport);
  }
  if (path === "/api/voice/session" && method === "POST") {
    if (!state.voice) return json({ error: "voice is off: this backend has no CANOPY_VOICE_KEY" }, 503);
    try {
      return json(await state.voice.mint());
    } catch (e) {
      return json({ error: e instanceof Error ? e.message : String(e) }, 502);
    }
  }
  // what the backend knows of this browser, and the helpers dialled in
  if (path === "/api/client" && method === "GET") return json(clientInfo(state, key, here));
  if (path === "/api/helpers" && method === "GET") return json(helperList(state));
  if (path === "/api/devices" && method === "GET") return json(deviceList(state));
  const chanRes = await state.chan.handle(req, url);
  if (chanRes) return chanRes;
  const registryRes = await state.registry.handle(req, url);
  if (registryRes) return registryRes;
  const rangerRes = await state.ranger.handle(req, url, caller?.kind === "run" ? caller.run ?? "" : undefined);
  if (rangerRes) return rangerRes;
  if (path === "/api/loadouts" && method === "GET") {
    // a coordinator reads the loadouts to name one on a card (see loadoutsView)
    return json(loadoutsView(state.kit.loadouts(), caller?.kind));
  }
  if (path === "/api/loadouts/resolve" && method === "GET") {
    // the loadout a start in this repo takes when it names none (FR-069)
    const id = url.searchParams.get("id") ?? "";
    const repo = state.result.repos.find((r) => r.id === id);
    if (!repo) return json({ error: `no repo ${id}` }, 404);
    const action = url.searchParams.get("action");
    const workflow = url.searchParams.get("workflow");
    const claudeOnly = action === "propose" ? "plan, then build needs Claude Code" : action === "workflow" ? "a card's flow needs Claude Code" : null;
    // weighed against the route the start would take (FR-083): a card's
    // flow, else the action's task route, as the starts read them
    const cfg = await loadConfig();
    const route = action === "workflow"
      ? (workflow && isAgentScopeName(workflow) ? cardRoute(cfg, repo, { workflow, action: "ask" }) : claudeRouteFor(cfg, repo.path, "job", CARD_FLOW_CLAUDE))
      : agentRouteFor(cfg, repo.path, action === "chat" ? "chat" : "job", undefined, action ? { kind: "task", name: action } : undefined);
    return json(await inheritedLoadout(state, repo, claudeOnly, route.from));
  }
  if (path === "/api/coordinator/workflows" && method === "GET") return json(coordWorkflows(await loadWorkflows({ path: "", host: "none" })));
  // a goal from the top (FR-067), ahead of the hub, since it starts the coordinator
  if (path === "/api/coordinator/new" && method === "POST") return json(await newGoal(state, req), 201);
  const kitRes = await state.kit.handle(req, url);
  if (kitRes) return kitRes;
  const groupsRes = await state.groups.handle(req, url);
  if (groupsRes) return groupsRes;
  if (path === "/api/landing" && method === "GET") return json({ ...state.landing.info(), groups: state.groups.info() });
  // a later run on a settled branch with Eric's words, or none to resume;
  // here, ahead of the hub, since it starts through startBranchFix
  if (path === "/api/landing/followup" && method === "POST") return json(await startFollowup(state, await objectBody(req)), 201);
  const landingRes = await state.landing.handle(req, url);
  if (landingRes) return landingRes;
  const worktreesRes = await state.warm.handle(req, url);
  if (worktreesRes) return worktreesRes;
  const treesRes = await state.trees.handle(req, url);
  if (treesRes) return treesRes;
  const scenariosRes = await state.scenarios.handle(req, url);
  if (scenariosRes) return scenariosRes;
  const prsRes = await state.prs.handle(req, url);
  if (prsRes) return prsRes;
  const sweepRes = await state.sweep.handle(req, url);
  if (sweepRes) return sweepRes;
  const libSyncRes = await state.librarySync.handle(req, url);
  if (libSyncRes) return libSyncRes;
  const triggersRes = await state.triggers.handle(req, url);
  if (triggersRes) return triggersRes;
  const coordRes = await state.coordinator.handle(req, url, caller);
  if (coordRes) return coordRes;
  const workRes = await state.work.handle(req, url, caller);
  if (workRes) return workRes;
  const notesRes = await state.notes.handle(req, url);
  if (notesRes) return notesRes;
  const peopleRes = await state.people.handle(req, url, caller);
  if (peopleRes) return peopleRes;
  const clipsRes = await state.clips.handle(req, url);
  if (clipsRes) return clipsRes;
  const healthRes = await state.health.handle(req, url);
  if (healthRes) return healthRes;
  const capacityRes = await state.capacity.handle(req, url);
  if (capacityRes) return capacityRes;
  const secretsRes = await state.secrets.handle(req, url);
  if (secretsRes) return secretsRes;
  const repoHealthRes = await state.repoHealth.handle(req, url, (id) => state.result.repos.find((r) => r.id === id));
  if (repoHealthRes) return repoHealthRes;
  const askRes = await state.asks.handle(req, url);
  if (askRes) return askRes;
  const pushRes = await state.push.handle(req, url, caller);
  if (pushRes) return pushRes;
  const incubatorRes = await state.incubator.handle(req, url);
  if (incubatorRes) return incubatorRes;
  const layoutsRes = await state.layouts.handle(req, url);
  if (layoutsRes) return layoutsRes;
  const taskRes = await state.tasks.handle(req, url, (id) => state.result.repos.find((r) => r.id === id));
  if (taskRes) return taskRes;

  // The in-app browser: what listens on the backend's loopback, each port
  // with the repo its process runs in when that can be seen, and a preview
  // port for one of them.
  if (path === "/api/ports" && method === "GET") {
    const reserved = state.preview?.reserved ?? [];
    const local = state.result.repos.filter((r) => !r.host && !r.forge);
    const trees: TreeFolder[] = [...state.tasks.treeHolds(), ...state.landing.info().runs.map((r) => ({ repoId: r.repoId, dir: r.dir, branch: r.branch }))];
    const ports: ListeningPort[] = (await listeningPorts())
      .filter((l) => !reserved.includes(l.port) && mayServeHttp(l.command))
      .map((l) => {
        const repo = repoOfCwd(l.cwd, local);
        const tree = repo ? undefined : treeOfPort(l, trees);
        return { port: l.port, ...(l.command ? { command: l.command } : {}), ...(repo ? { repo } : {}), ...(tree ? { tree } : {}) };
      });
    const pub = state.preview?.publicTemplate;
    const host = state.preview?.host;
    return json({
      ports,
      slots: state.preview?.slots ?? [],
      ...(pub ? { public: pub } : {}),
      ...(host ? { host } : {}),
    } satisfies PortsResult);
  }
  if (path === "/api/preview" && method === "POST") {
    if (!state.preview) throw new HttpError(503, "previews are off (CANOPY_PREVIEW_PORTS)");
    const b = (await req.json()) as { port?: unknown };
    if (!previewable(b.port, state.preview.reserved)) throw new HttpError(400, "a port to preview is needed (not canopy's own)");
    const slot = await state.preview.serve(b.port);
    if (slot === null) throw new HttpError(503, "no preview port could be opened");
    return json({ slot, port: b.port } satisfies PreviewSlot);
  }

  if (path === "/api/rescan" && method === "POST") {
    await scanAll(state);
    broadcast(state, { type: "scan", result: state.result });
    return json(state.result);
  }

  if (path === "/api/sources" && method === "GET") return json(state.result.sources);
  if (path === "/api/hosts" && method === "GET") return json(await sshHosts());
  if (path === "/api/browse" && method === "GET") {
    // Read-only, and loopback-only like everything else here; still, a
    // remote listing goes through the same host check as adding one.
    const dir = url.searchParams.get("path") ?? "~";
    const host = url.searchParams.get("host");
    const opts = { hidden: url.searchParams.get("hidden") === "1" };
    if (host === null || host === "") {
      try {
        return json(await browseLocal(dir, opts));
      } catch (err) {
        throw new HttpError(400, String(err instanceof Error ? err.message : err));
      }
    }
    if (!isSshHost(host)) throw new HttpError(400, "an ssh host alias is needed");
    try {
      return json(await browseRemote(host, dir, opts));
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      throw new HttpError(err instanceof SshError ? 502 : 400, msg);
    }
  }
  if (path === "/api/sources" && method === "POST") {
    const input = await resolveSource(parseSourceInput(await req.json()));
    if (input.kind === "local") {
      const clash = overlapping(state, input.path);
      if (clash) throw new HttpError(409, `already covered by ${clash.label}`);
    }
    let stored;
    try {
      stored = await addSource(input);
    } catch (err) {
      throw new HttpError(409, String(err instanceof Error ? err.message : err));
    }
    const rt: SourceRuntime = {
      src: { ...stored, launch: false, repos: 0, scannedAt: 0 },
      watcher: null,
      probed: new Set(),
      scanning: null,
      watchError: null,
    };
    state.sources.push(rt);
    const opts = scanOpts(state, await loadConfig());
    await scanOne(state, rt, opts);
    startWatcher(state, rt);
    watchCheck(state, rt);
    broadcast(state, { type: "scan", result: state.result });
    return json(state.result, 201);
  }
  if (path === "/api/sources" && method === "DELETE") {
    const id = url.searchParams.get("id") ?? "";
    const rt = state.sources.find((s) => s.src.id === id);
    if (!rt) throw new HttpError(404, `unknown source: ${id}`);
    if (rt.src.launch) throw new HttpError(400, "the launch folder stays; start canopy elsewhere to change it");
    if (rt.src.id === TREES_SOURCE) throw new HttpError(400, "the worktrees folder is canopy's own; remove its trees instead");
    await removeSource(id);
    rt.watcher?.close();
    state.health.remove(watchCheckId(rt));
    clearTimeout(state.timers.get(rescanKey(id)));
    state.sources = state.sources.filter((s) => s !== rt);
    rebuildResult(state, state.result.repos.filter((r) => r.source !== id));
    broadcast(state, { type: "scan", result: state.result });
    return json(state.result);
  }
  if (path === "/api/sources/rescan" && method === "POST") {
    const id = url.searchParams.get("id") ?? "";
    const rt = state.sources.find((s) => s.src.id === id);
    if (!rt) throw new HttpError(404, `unknown source: ${id}`);
    const opts = scanOpts(state, await loadConfig());
    state.ignore = opts.ignore;
    await scanOne(state, rt, opts);
    broadcast(state, { type: "scan", result: state.result });
    return json(state.result);
  }

  // A search across many repos at once: one row per repo, in the order
  // asked, each with its hits or the reason it could not be searched. A
  // slow host only costs its own row.
  if (path === "/api/grep" && method === "POST") {
    const b = (await req.json()) as { q?: unknown; ids?: unknown };
    const q = grepQuery(b.q);
    if (!Array.isArray(b.ids) || !b.ids.every((id): id is string => typeof id === "string")) {
      return json({ error: "ids must be a list of repo ids" }, 400);
    }
    const repos = b.ids.map((id) => repoById(state, id));
    const rows = await mapPool(repos, GREP_CONCURRENCY, async (repo): Promise<GrepRepoResult> => {
      if (repo.forge) {
        return { repo: repo.id, hits: [], truncated: false, error: "only on the forge" };
      }
      try {
        return { repo: repo.id, ...(await searchRepo(repo.path, q)) };
      } catch (err) {
        const error = err instanceof Error ? err.message : String(err);
        return { repo: repo.id, hits: [], truncated: false, error };
      }
    });
    return json(rows);
  }

  if (path === "/api/history" && method === "GET") {
    const days = overviewDays(url.searchParams.get("window"));
    const c = await loadHistory(state, url.searchParams.get("refresh") === "1", days);
    return json(c.value);
  }

  if (path === "/api/runs/prune" && method === "POST") {
    await state.readyRunlog();
    const settings = (await loadConfig()).sweep;
    const facts = await sweepFacts(state, state.about.startedAt);
    return json(await pruneKept(runsDir(), settings.spans.transcript, new Set([...facts.heldRuns, ...(facts.livePrs ?? [])])));
  }
  if (path === "/api/runs" && method === "GET" && url.searchParams.get("kept") === "1") {
    await state.readyRunlog();
    return json((await listKeptRuns(runsDir())).sort((a, b) => b.ended - a.ended));
  }
  const keptRoute = /^\/api\/runs\/([^/]+)(\/export|\/replay)?$/.exec(path);
  if (keptRoute && method === "GET") {
    const id = keptRoute[1] ?? "";
    if (!RUN_ID.test(id)) return json({ error: "no run by that id" }, 404);
    let run = state.runner.get(id) ?? null;
    if (!run) { await state.readyRunlog(); run = await readKeptRun(runsDir(), id); }
    if (!run) return json({ error: "no run by that id" }, 404);
    if (!keptRoute[2]) return json(run);
    if (keptRoute[2] === "/replay") {
      // a replay is of a run that has ended: a live one's wire is still coming
      if (!run.kept && isRunActive(run)) return json({ error: "the run is still going" }, 409);
      await state.readyRunlog();
      const lines = await readWire(runsDir(), id);
      if (!lines) return json({ error: "no wire is kept for that run" }, 404);
      let secrets: ReturnType<DiskRunLogger["currentSecrets"]>["secrets"];
      try { secrets = state.runlog.currentSecrets().secrets; } catch { throw new HttpError(503, "current transcript secrets are unavailable"); }
      // where the run worked, as the wire spells it: redacted the same way
      const cwd = run.branch?.dir ?? state.result.repos.find((r) => r.id === run.repoId)?.path ?? "";
      return json(redactReplay(replayWire(lines, run, { cwd: redactLine(cwd, secrets).line, home: homedir() }), secrets));
    }
    const origin = run.branch?.origin ?? run.id;
    const landing = state.landing.info().entries.find((e) => e.id === origin);
    const pr = state.prs.info().find((w) => w.id === origin);
    const where = landing?.state === "landed" ? `landed on ${landing.target}`
      : landing && sentBack(landing) ? `sent back: ${landing.reason ?? ""}`
      : pr ? `PR #${pr.number} ${pr.state?.status ?? "unknown"}` : undefined;
    const repoName = state.result.repos.find((r) => r.id === run.repoId)?.name ?? run.repoId;
    let secrets: ReturnType<DiskRunLogger["currentSecrets"]>["secrets"];
    try { secrets = state.runlog.currentSecrets().secrets; } catch { throw new HttpError(503, "current transcript secrets are unavailable"); }
    return new Response(exportRun(run, secrets, { repoName, ...(where ? { where } : {}) }), { headers: { "content-type": "text/markdown; charset=utf-8" } });
  }
  if (path === "/api/runs" && method === "GET") {
    return json(state.runner.list());
  }
  if (path === "/api/runs" && method === "DELETE") {
    state.runner.dismiss(url.searchParams.get("id") ?? "");
    return json({ ok: true });
  }

  if (path === "/api/terms" && method === "GET") return json(await listTerms(state));
  if (path === "/api/terms/kept" && method === "GET") {
    await listTerms(state);
    return json({ keeping: (await loadConfig()).keepShells, kept: await refreshKept(state) });
  }
  if (path === "/api/terms/kept" && method === "DELETE") {
    const term = url.searchParams.get("term") ?? "";
    if (!state.kept.some((k) => k.id === term)) return json({ error: "no shell kept under that name" }, 404);
    await forgetKept(term);
    await refreshKept(state);
    return json({ ok: true });
  }
  if (path === "/api/terms/restore" && method === "POST") {
    const b = (await req.json()) as { term?: unknown; cols?: unknown; rows?: unknown; resume?: unknown };
    if (typeof b.term !== "string") return json({ error: "term must be a shell name" }, 400);
    const size = termSize(typeof b.cols === "number" ? b.cols : 80, typeof b.rows === "number" ? b.rows : 24);
    return json(await restoreTerm(state, b.term, size, b.resume === true));
  }
  if (path === "/api/awake" && method === "GET") return json(state.awake.status());
  if (path === "/api/awake" && method === "POST") {
    const b = (await req.json()) as { mode?: unknown };
    const mode = AWAKE_MODES.find((m) => m === b.mode);
    if (!mode) return json({ error: `mode must be one of ${AWAKE_MODES.join(", ")}` }, 400);
    // saved first, through the config queue, so a restart comes back in it
    await setAwake(mode);
    state.awake.setMode(mode);
    return json(state.awake.status());
  }
  if (path === "/api/keep" && method === "POST") {
    const b = (await req.json()) as { on?: unknown };
    if (typeof b.on !== "boolean") return json({ error: "on must be true or false" }, 400);
    // through the config queue: a write of its own raced every other
    // setting's and could lose one or leave the file unreadable
    await setKeepShells(b.on);
    // awaited, so the answer means the shells held right now are written;
    // a pass already running read the switch before it was set, so it is
    // waited out and a fresh one taken
    if (b.on) {
      await state.keeping;
      await keepPass(state);
    }
    return json({ keeping: b.on });
  }
  if (path === "/api/terms/paste" && method === "POST") {
    // an image the browser could not paste through the terminal, saved
    // where the shell can read it; the browser types the path in
    const live = state.terms.get(url.searchParams.get("term") ?? "");
    if (!live) return json({ error: "no such shell" }, 404);
    const host = parseLocator(live.info.path).host;
    if (host) return json({ error: `this shell runs on ${host}, where a pasted image cannot be saved` }, 400);
    const name = pasteName(live.info.id, req.headers.get("content-type") ?? "", Date.now());
    if (!name) return json({ error: "only a png, jpeg, gif or webp image can be pasted" }, 415);
    const bytes = await imageBody(req);
    if (bytes instanceof Response) return bytes;
    const saved = await savePaste(name, bytes);
    return json({ path: saved, text: pasteText(saved) }, 201);
  }
  if (path === "/api/repos/clip" && method === "POST") {
    // a picture taken in the preview's design mode (FR-029), saved beside
    // the pasted images so the repo's agent, in a chat or a shell, can
    // read it from the path the prompt names
    const repo = repoById(state, url.searchParams.get("id") ?? "");
    if (repo.host) return json({ error: `${repo.name} is on ${repo.host}, where a picture cannot be saved` }, 400);
    const name = pasteName("design", req.headers.get("content-type") ?? "", Date.now());
    if (!name) return json({ error: "only a png, jpeg, gif or webp image can be saved" }, 415);
    const bytes = await imageBody(req);
    if (bytes instanceof Response) return bytes;
    const saved = await savePaste(name, bytes);
    return json({ path: saved, text: pasteText(saved) }, 201);
  }
  if (path === "/api/terms/agent" && method === "GET") {
    const term = url.searchParams.get("term") ?? "";
    const live = state.terms.get(term);
    if (live?.info.task || state.tasks.knows(term)) return json({ error: "that is a task, not a shell" }, 400);
    // A shell not held (yet: a panel asks as its tab appears, before its
    // socket starts the shell; or no more) runs no agent. Every caller reads
    // a failure as none anyway, so an error status would only be noise.
    if (!live || live.ending) return json({ agent: null });
    // a plain pty has no one to ask: what canopy started there may have
    // exited back to the shell, so it never counts as an agent
    if (!state.tmux) return json({ agent: null });
    const pane = await paneInfo(state.tmux, term);
    return json({ agent: pane ? await paneAgent(pane) : null });
  }
  // Whether someone is at this shell: a browser typed into it within
  // WATCH_SPAN. The tailchan hook asks before it routes an ask, so an
  // unknown shell (or a task) is simply not watched rather than an error,
  // and the hook fails safe.
  if (path === "/api/terms/watched" && method === "GET") {
    const live = state.terms.get(url.searchParams.get("term") ?? "");
    const at = live && !live.info.task ? live.lastInput : undefined;
    return json({ watched: at !== undefined && Date.now() - at < WATCH_SPAN });
  }
  // The newest transcript of the agent in a shell, in the shell's repo on
  // this machine, for a hand-off to the other harness: the pane's own agent
  // when tmux can say, else the `harness` the page names.
  if (path === "/api/terms/transcript" && method === "GET") {
    const term = url.searchParams.get("term") ?? "";
    const live = state.terms.get(term);
    if (live?.info.task || state.tasks.knows(term)) return json({ error: "that is a task, not a shell" }, 400);
    if (!live || live.ending) return json({ error: "no such shell" }, 404);
    if (parseLocator(live.info.path).host) return json({ error: "that shell runs on another machine" }, 404);
    const asked = url.searchParams.get("harness");
    const pane = state.tmux ? await paneInfo(state.tmux, term) : null;
    const running = pane ? await paneAgent(pane) : null;
    const harness = running ?? (isHarness(asked) ? asked : null);
    if (!harness) return json({ error: "no agent runs in that shell" }, 404);
    const file = await newestTranscript(harness, live.info.path);
    if (!file) return json({ error: `no ${harness} transcript in ${live.info.path}` }, 404);
    return json({ harness, path: file });
  }
  // Moving a shell's agent session to another backend, this machine's half:
  // what would go, stopping the agent and snapshotting the tree, the
  // transcript for the target to fetch, the clean-up once the target holds
  // it, and putting the agent back when the move is called off.
  if (path === "/api/terms/move/plan" && method === "GET") {
    const term = url.searchParams.get("term") ?? "";
    const { live, tmux } = moveShell(state, term);
    await movePeers();
    const running = await paneDriver(state, tmux, term).agent();
    if (running === "unread") throw new HttpError(502, "tmux did not answer");
    if (!running) throw new HttpError(409, "no agent runs in that shell");
    const at = live.info.path;
    const branch = await currentBranch(at);
    if (!branch) throw new HttpError(409, "a detached HEAD: a move needs a branch");
    await assertMovable(state, tmux, term, at);
    const head = (await git(at, ["rev-parse", "HEAD"])).stdout.trim();
    const { session, file, name } = await moveSession(at, running, url.searchParams.get("session"));
    const st = await stat(file);
    if (st.size > MOVE_MAX) throw new HttpError(413, "the transcript is over 64 MB");
    const seen = (await agentSessions(at, 200)).find((x) => x.id === session);
    const plan: MovePlan = { session, harness: running, path: at, branch, head, name, transcriptBytes: st.size, prompt: seen?.prompt ?? null, at: st.mtimeMs, ...(await moveFiles(at)) };
    return json(plan);
  }
  if (path === "/api/terms/move/out" && method === "POST") {
    const term = url.searchParams.get("term") ?? "";
    const move = url.searchParams.get("move");
    const { live, repo, tmux } = moveShell(state, term);
    if (!isTermId(move)) throw new HttpError(400, "a move is named by 32 hex digits in move");
    const before = state.moving.get(term);
    if (before) {
      // A record past its stop, with an agent running in the shell again, is
      // one no page can name any more (a reload or a closed tab lost its id,
      // and someone started the agent by hand): it gives way to this move,
      // as undo would forget it. Anything else is another move's shell.
      const there = before.stage === "stopping" ? null : await paneDriver(state, tmux, term).agent();
      if (!there || there === "unread" || state.moving.get(term) !== before) throw new HttpError(409, "that shell is already moving");
      state.moving.delete(term);
    }
    // held before any await below, so a second out while this one waits on
    // the agent is refused above; dropped again if the agent never stops
    const holding: MoveRecord = { stage: "stopping", move };
    state.moving.set(term, holding);
    let stopped: { out: MoveOut; self: string };
    try {
      stopped = await stopForMove(state, req, term, move, live, repo, tmux);
    } catch (err) {
      if (state.moving.get(term) === holding) state.moving.delete(term);
      throw err;
    }
    // the shell ended while the agent stopped: nothing is left to carry on
    if (state.moving.get(term) !== holding) throw new HttpError(409, CALLED_OFF);
    // on record as soon as the agent is gone, so a snapshot that fails
    // below still leaves "resume here" (move/undo) something to resume
    const { self } = stopped;
    const { path: at, branch } = stopped.out;
    const quit: MoveRecord = { stage: "stopped", move, out: stopped.out };
    state.moving.set(term, quit);
    const out = await withPeering(state, async (): Promise<MoveOut> => {
      const head = (await git(at, ["rev-parse", "HEAD"])).stdout.trim();
      let wip: string | null = null;
      if (await hasWork(at)) {
        const notSaved = new HttpError(500, "the snapshot was not written; resume here to carry on");
        // a failed write leaves whatever refs/wip/<branch> a peer pass wrote
        // earlier, so the ref counts only when this call wrote or confirmed
        // it and it sits right on the HEAD read above
        const snap = await snapshotWip(at, self, false);
        if (!snap || snap.branch !== branch) throw notSaved;
        const r = await git(at, ["rev-parse", "-q", "--verify", `refs/wip/${branch}`]);
        if (r.code !== 0) throw notSaved;
        const parent = await git(at, ["rev-parse", "-q", "--verify", `${r.stdout.trim()}^`]);
        if (parent.code !== 0 || parent.stdout.trim() !== head) throw notSaved;
        wip = r.stdout.trim();
      }
      return { ...stopped.out, head, wip };
    });
    // undone or ended while the snapshot was written: the work stays in
    // refs/wip, and a record set now would bring back a move called off
    if (state.moving.get(term) !== quit) throw new HttpError(409, CALLED_OFF);
    state.moving.set(term, { stage: "saved", move, out });
    return json(out);
  }
  if (path === "/api/terms/move/transcript" && method === "GET") {
    const term = url.searchParams.get("term") ?? "";
    const rec = ownMove(state, term, url.searchParams.get("move"));
    if (rec?.stage === "stopped") throw new HttpError(409, NOT_SAVED);
    if (rec?.stage !== "saved" || rec.out.session !== url.searchParams.get("session")) throw new HttpError(409, "stop the agent first (move/out)");
    const { out } = rec;
    const found = await transcriptFile(out.harness, out.path, out.session);
    if (!found) throw new HttpError(404, "the transcript is gone");
    return new Response(Bun.file(found.file), { headers: { "Content-Type": "application/x-ndjson" } });
  }
  if (path === "/api/terms/move/finish" && method === "POST") {
    const term = url.searchParams.get("term") ?? "";
    const rec = ownMove(state, term, url.searchParams.get("move"));
    if (!rec) throw new HttpError(409, "that shell is not moving");
    if (rec.stage === "stopping") throw new HttpError(409, "the agent in that shell is still stopping");
    if (rec.stage === "stopped") throw new HttpError(409, NOT_SAVED);
    const { out } = rec;
    const wip = out.wip;
    const tmux = state.tmux;
    // someone started the agent again by hand, in this shell or (when there
    // is a tree to reset) another at the repo: ending the shell would end
    // that conversation, and the reset would pull the tree out from under it
    const held = async (): Promise<void> => {
      if (!tmux) return;
      const here = await paneDriver(state, tmux, term).agent();
      if (here === "unread") throw new HttpError(409, "tmux would not say what runs in that shell; nothing was reset");
      if (here) throw new HttpError(409, "an agent runs in that shell again; nothing was reset");
      if (wip && (await otherAgentAt(state, tmux, term, out.path))) throw new HttpError(409, "an agent runs in another shell at this repo; nothing was reset");
    };
    await held();
    const live = state.terms.get(term);
    const repoId = live?.info.repoId;
    let reset: "reset" | "clean" | "none" = "none";
    if (wip) {
      // asked again under the peer lock, since an agent can start, or the
      // move be undone, while the reset waits its turn
      reset = await withPeering(state, async () => {
        if (state.moving.get(term) !== rec) throw new HttpError(409, CALLED_OFF);
        await held();
        try {
          return await resetTree(out.path, wip, out.session);
        } catch (err) {
          throw new HttpError(409, err instanceof Error ? err.message : String(err));
        }
      });
    }
    await endTerm(state, term);
    state.moving.delete(term);
    if (repoId) await refreshAndBroadcast(state, repoId);
    return json({ ok: true, reset });
  }
  if (path === "/api/terms/move/undo" && method === "POST") {
    const term = url.searchParams.get("term") ?? "";
    const rec = ownMove(state, term, url.searchParams.get("move"));
    // a stop that failed before the agent quit left nothing to undo, and
    // one still waiting on the agent is out's to finish or drop
    if (!rec || rec.stage === "stopping") return json({ ok: true, resumed: false });
    const { out } = rec;
    const { repo, tmux } = moveShell(state, term);
    // an agent back in the pane (someone started one by hand) is left be:
    // typing the resume line would land in its prompt. A pane tmux will not
    // read might hold one, so the move stays on record for another try.
    const there = await paneDriver(state, tmux, term).agent();
    if (there === "unread") throw new HttpError(502, "tmux did not answer; nothing was typed");
    if (there) {
      state.moving.delete(term);
      return json({ ok: true, resumed: false });
    }
    const line = resumeLine(out.session, agentFor(await loadConfig(), repo.path, "shell", { harness: out.harness }), lineEnv(state, repo.id, repo.path, term));
    await sendLine(tmux, term, line);
    state.moving.delete(term);
    return json({ ok: true, resumed: true });
  }
  if (path === "/api/terms/text" && method === "GET") {
    const term = url.searchParams.get("term") ?? "";
    const live = state.terms.get(term);
    if (!live || live.ending) return json({ error: "no such shell" }, 404);
    // a plain pty's text is the browser terminal's own buffer, which has no
    // stale frames in it since nothing strips the alternate screen there
    if (!state.tmux) return json({ text: null, fullscreen: false });
    const got = await paneText(state.tmux, term);
    return got ? json(got) : json({ error: "tmux did not answer" }, 502);
  }
  if (path === "/api/terms/screen" && method === "GET") {
    const term = url.searchParams.get("term") ?? "";
    const live = state.terms.get(term);
    if (!live || live.ending) return json({ error: "no such shell" }, 404);
    // a plain pty has no pane to read; the board shows its facts instead
    if (!state.tmux) return json({ text: null });
    const text = await paneScreen(state.tmux, term);
    return text === null ? json({ error: "tmux did not answer" }, 502) : json({ text });
  }
  // A person's words into a shell from outside its terminal (a phone, the
  // agents board): typed and sent as at the keyboard, without joining, so
  // the agent's terminal keeps its size. A shell's agent, a task and the
  // ranger alike. Never `lastInput`: a steer from a phone is not someone at
  // the terminal, and an ask must still page them.
  if (path === "/api/terms/say" && method === "POST") {
    const b = await objectBody(req);
    const { term, text } = b;
    if (typeof term !== "string" || typeof text !== "string") return json({ error: "a shell in term and the words in text" }, 400);
    const said = steerWords(text);
    if (!said.ok) return json({ error: said.error }, 400);
    const tmux = await steerableShell(state, term);
    const waits = shellWaits(state, term);
    if (waits) return json({ error: waits }, 409);
    const screen = await paneScreen(tmux, term);
    if (screen !== null && choiceOnScreen(screen)) return json({ error: CHOICE_WAITING }, 409);
    if (screen !== null && codexAgentListOnScreen(screen)) {
      return json({ error: "Codex shows its agent list, where letters act on the selected task and Enter opens one: esc takes it back to its prompt" }, 409);
    }
    // sayTo looks again just before its Enter: a dialog that came up while
    // the words went in gets no Enter, and says so as the check above does
    const sent = await sayTo(tmux, term, said.words);
    if (sent === "choice") return json({ error: CHOICE_WAITING }, 409);
    if (sent !== "sent") return json({ error: "tmux would not take the words" }, 502);
    return json({ ok: true });
  }
  // Escape into a shell, which stops the turn an agent there is on
  if (path === "/api/terms/keys" && method === "POST") {
    const b = await objectBody(req);
    const { term, key } = b;
    if (typeof term !== "string" || key !== "escape") return json({ error: "a shell in term and escape in key" }, 400);
    const tmux = await steerableShell(state, term);
    await sendKeys(tmux, term, ["Escape"]);
    return json({ ok: true });
  }
  if (path === "/api/terms/label" && method === "POST") {
    const b = (await req.json()) as { term?: unknown; label?: unknown };
    if (typeof b.term !== "string" || typeof b.label !== "string") return json({ error: "a shell in term and its name in label" }, 400);
    const live = state.terms.get(b.term);
    if (!live || live.ending || live.info.task || live.info.ranger) return json({ error: "no such shell" }, 404);
    const label = cleanLabel(b.label);
    if (state.tmux && !(await setLabel(state.tmux, b.term, label ?? ""))) return json({ error: "tmux would not name that shell" }, 502);
    if (label) live.info.label = label;
    else delete live.info.label;
    tellTerms(state);
    return json({ ok: true, ...(label ? { label } : {}) });
  }
  if (path === "/api/terms/place" && method === "POST") {
    const b = (await req.json()) as { term?: unknown; place?: unknown };
    if (typeof b.term !== "string" || (b.place !== "panel" && b.place !== "strip")) return json({ error: "a shell in term and panel or strip in place" }, 400);
    const live = state.terms.get(b.term);
    if (!live || live.ending || live.info.task || live.info.ranger) return json({ error: "no such shell" }, 404);
    if (state.tmux && !(await setPlace(state.tmux, b.term, b.place))) return json({ error: "tmux would not move that shell" }, 502);
    live.info.place = b.place;
    tellTerms(state);
    return json({ ok: true, place: b.place });
  }
  if (path === "/api/terms" && method === "DELETE") {
    const term = url.searchParams.get("term") ?? "";
    // a task's session, held or only on record, is stopped by the task routes alone
    if (state.terms.get(term)?.info.task || state.tasks.knows(term)) return json({ error: "that is a task; stop it from its repo's tasks" }, 400);
    if (state.ranger.knows(term)) return json({ error: "that is the ranger; turn it off in settings" }, 400);
    // A tab's × asks without force, and an agent in the shell keeps it: the
    // agent's background work dies with its process, and a card reading idle
    // says nothing about that work, so the process is what counts here.
    if (url.searchParams.get("force") !== "1" && state.tmux) {
      const pane = await paneInfo(state.tmux, term).catch(() => null);
      if (pane && (await paneAgent(pane))) return json({ error: "an agent is running in that shell" }, 409);
    }
    if (!(await endTerm(state, term))) return json({ error: "no such shell" }, 404);
    return json({ ok: true });
  }
  if (path === "/api/runs/answer" && method === "POST") {
    const b = (await req.json()) as { id?: unknown; promptId?: unknown; answer?: unknown; client?: unknown };
    const answer = parseAnswer(b.answer);
    if (typeof b.id !== "string" || typeof b.promptId !== "string" || !answer) {
      return json({ error: "malformed answer" }, 400);
    }
    // a run canopy does not hold, a prompt the run never asked (404), and
    // one it asked and is not waiting on now (409) are the browser's stale
    // view, not the server failing
    if (!state.runner.get(b.id)) return json({ error: "no such run" }, 404);
    if (!state.runner.asked(b.id, b.promptId)) return json({ error: "this run never asked that prompt" }, 404);
    if (!state.runner.waiting(b.id, b.promptId)) return json({ error: new NotWaitingError().message }, 409);
    // checked before a rule is kept: an answer of the wrong kind settles nothing
    const misfit = state.runner.misfit(b.id, b.promptId, answer);
    if (misfit) return json({ error: misfit }, 400);
    // an allow that remembers keeps its rule first: one that would not
    // cover this very prompt, or a scope the run does not have, is refused
    // and nothing is answered
    if (answer.kind === "allow" && answer.remember) {
      const { rule, scope: kind } = answer.remember;
      let held: ReturnType<Runner["rememberScope"]>;
      try {
        held = state.runner.rememberScope(b.id, b.promptId, rule);
      } catch (err) {
        return json({ error: String(err instanceof Error ? err.message : err) }, 409);
      }
      const scope = scopeOf(kind, held.scope);
      if (!scope) return json({ error: "only a workflow's step run can be remembered for its step or its workflow" }, 400);
      const by = deviceNameOf(state, typeof b.client === "string" ? b.client : null);
      // an answer key the broker takes makes the rule good for terminal
      // sessions too (core/sessionrules.ts); without one it answers runs alone
      const keyed = scope.kind === "repo" && (await state.asks.keyHolds(req));
      await state.remembered.add(rule, scope, { ...(by ? { by } : {}), from: held.title, keyed });
      broadcast(state, { type: "remembered", rules: state.remembered.list() });
    }
    // the questions as they were asked, before the answer settles them
    const asked = state.runner.get(b.id)?.prompt;
    let run: Run;
    try {
      run = state.runner.answer(b.id, b.promptId, answer);
    } catch (err) {
      // settled by someone else while the rule above was being kept
      if (err instanceof NotWaitingError) return json({ error: err.message }, 409);
      throw err;
    }
    // the new rule may cover what other runs are waiting on
    if (answer.kind === "allow" && answer.remember) state.runner.recheck();
    // an answer inside an incubator stage is one of the sprout's inputs (amendment 6, ruling 14)
    if (answer.kind === "answers" && asked?.kind === "question" && asked.id === b.promptId) {
      state.incubator.inc.runAnswered(b.id, asked.questions, answer.answers);
    }
    return json(run);
  }
  if (path === "/api/remembered" && method === "GET") return json({ rules: state.remembered.list() });
  // a terminal session's hook, before it raises an ask: the rule that lets
  // its call through, if any (core/sessionrules.ts)
  if (path === "/api/remembered/check" && method === "POST") {
    const b = (await req.json().catch(() => null)) as { tool?: unknown; input?: unknown; cwd?: unknown } | null;
    const input = b?.input && typeof b.input === "object" && !Array.isArray(b.input) ? (b.input as Record<string, unknown>) : null;
    if (typeof b?.tool !== "string" || typeof b.cwd !== "string" || !input) return json({ error: "a check is {tool, input, cwd}" }, 400);
    return json({ rule: await sessionRule(state.remembered.list(), localRoots(state), b.tool, input, b.cwd) });
  }
  if (path === "/api/remembered/forget" && method === "POST") {
    const b = (await req.json()) as { id?: unknown };
    if (typeof b.id !== "string") return json({ error: "missing rule id" }, 400);
    if (!(await state.remembered.forget(b.id))) return json({ error: "no such remembered rule" }, 404);
    broadcast(state, { type: "remembered", rules: state.remembered.list() });
    return json({ rules: state.remembered.list() });
  }
  if (path === "/api/runs/stop" && method === "POST") {
    const b: { id?: unknown } = await objectBody(req);
    if (typeof b.id !== "string") return json({ error: "missing run id" }, 400);
    // the kept timeline says who ended it ("ended from Mac, Chrome")
    return json(state.runner.stop(b.id, caller ? `from ${caller.label}` : undefined));
  }
  if (path === "/api/runs/fork" && method === "POST") {
    const b = await objectBody(req);
    return json(await startForkRun(state, b, b["client"]), 201);
  }
  if (path === "/api/runs/say" && method === "POST") {
    const b: { id?: unknown; text?: unknown } = await objectBody(req);
    if (typeof b.id !== "string" || typeof b.text !== "string") {
      return json({ error: "missing run id or text" }, 400);
    }
    if (caller?.kind === "run") {
      const me = caller.run ? state.runner.get(caller.run) : undefined;
      const them = state.runner.get(b.id);
      if (!me || !them || !areKin(me, them)) return json({ error: "a run's token says only to its own parent and children" }, 403);
    }
    // a person steers any working run; an agent's token (a shell's, the
    // ranger's, a run's) keeps to a chat between turns, so one agent never
    // redirects another mid-turn
    const { id, text } = b;
    return json(steering(() => state.runner.say(id, text, { steer: isPerson(caller) })));
  }
  if (path === "/api/runs/interrupt" && method === "POST") {
    const b: { id?: unknown; text?: unknown } = await objectBody(req);
    if (typeof b.id !== "string" || (b.text !== undefined && typeof b.text !== "string")) {
      return json({ error: "a run id, and text to go next if any" }, 400);
    }
    if (!isPerson(caller)) return json({ error: "only a person stops a run's turn; an agent's token says to a chat between turns" }, 403);
    const id = b.id;
    const text = typeof b.text === "string" ? b.text : undefined;
    return json(steering(() => state.runner.interrupt(id, text)));
  }
  if (path === "/api/runs/child" && method === "POST") return json(await startChildRun(state, caller, await objectBody(req)), 201);
  // a side question beside a live run, and another model for its later
  // messages (FR-077)
  if (path === "/api/runs/side" && method === "POST") {
    const b = await objectBody(req);
    return json(await startSideQuestion(state, b, b["client"]), 201);
  }
  if (path === "/api/runs/model" && method === "POST") {
    const b: { id?: unknown; model?: unknown } = await objectBody(req);
    if (typeof b.id !== "string" || typeof b.model !== "string") return json({ error: "missing run id or model" }, 400);
    const { id, model } = b;
    return json(await steeringLater(() => state.runner.remodel(id, model)));
  }
  // a person's name for a run that is still going (FR-073)
  if (path === "/api/runs/name" && method === "POST") {
    const b: { id?: unknown; name?: unknown } = await objectBody(req);
    if (typeof b.id !== "string" || typeof b.name !== "string") return json({ error: "missing run id or name" }, 400);
    const { id, name } = b;
    return json(steering(() => state.runner.rename(id, name)));
  }

  if (path === "/api/verdict" && method === "GET") return json({ ready: state.flows.hasEvaluator });

  if (path === "/api/flows" && method === "GET") return json(state.flows.list());
  if (path === "/api/flows" && method === "DELETE") {
    try {
      state.flows.dismiss(url.searchParams.get("id") ?? "");
    } catch (err) {
      throw new HttpError(400, String(err instanceof Error ? err.message : err));
    }
    return json({ ok: true });
  }
  if (path === "/api/flows/resume" && method === "POST") {
    const b = (await req.json()) as { id?: unknown; choice?: unknown };
    if (typeof b.id !== "string" || !isFlowChoice(b.choice)) return json({ error: "missing flow id or choice" }, 400);
    try {
      return json(state.flows.resume(b.id, b.choice));
    } catch (err) {
      throw new HttpError(400, String(err instanceof Error ? err.message : err));
    }
  }
  if (path === "/api/flows/pickup" && method === "POST") {
    const id = (await objectBody(req))["id"];
    if (typeof id !== "string") return json({ error: "missing flow id" }, 400);
    const refused = flowPickupRefusal(state, id);
    if (refused) return json({ error: refused }, 409);
    try {
      return json(state.flows.pickUp(id));
    } catch (err) {
      const message = String(err instanceof Error ? err.message : err);
      throw new HttpError(message.startsWith("unknown flow") ? 404 : 409, message);
    }
  }
  if (path === "/api/flows/stop" && method === "POST") {
    const b = (await req.json()) as { id?: unknown };
    if (typeof b.id !== "string") return json({ error: "missing flow id" }, 400);
    try {
      return json(state.flows.stop(b.id));
    } catch (err) {
      throw new HttpError(400, String(err instanceof Error ? err.message : err));
    }
  }

  if (path === "/api/fleets" && method === "GET") return json(state.flows.fleets());
  if (path === "/api/fleet" && method === "POST") {
    const b = (await req.json()) as { workflow?: unknown; ids?: unknown; note?: unknown; request?: unknown };
    if (typeof b.workflow !== "string" || !Array.isArray(b.ids) || !b.ids.every((x) => typeof x === "string")) {
      return json({ error: "missing workflow or ids" }, 400);
    }
    // a start sent again (its answer lost) finds the fleet the first one made
    if (b.request !== undefined && !isRequestId(b.request)) return json({ error: "request must be 32 hex digits" }, 400);
    const request = b.request;
    const again = request ? state.flows.fleetForRequest(request) : undefined;
    if (again) {
      await Promise.all(again.repos.flatMap((entry) => entry.flowId ? [state.flows.whenStarted(entry.flowId)] : []));
      return json(again);
    }
    const ids = b.ids as string[];
    const repos = ids.map((id) => state.result.repos.find((r) => r.id === id)).filter((r): r is Repo => r !== undefined);
    if (!repos.length) return json({ error: "no known repos in ids" }, 400);
    // The fleet uses one bundled/user file, with each repo's committed modes.
    const wf = findWorkflow(await loadWorkflows({ path: "", host: "none" }), b.workflow);
    if (!wf) return json({ error: `unknown workflow: ${b.workflow}` }, 400);
    if (wf.listed === false) return json({ error: `${wf.name} runs only inside the incubator` }, 400);
    const note = typeof b.note === "string" ? b.note : "";
    if (wf.noteRequired && !note.trim()) return json({ error: "this workflow needs a note" }, 400);
    const cfg = await loadConfig();
    const refused = stepProfileRefusal(cfg, wf);
    if (refused) return json({ error: refused }, 400);
    const byRepo = new Map<string, Workflow | string>();
    const eligible = repos.filter((r) => !fleetSkipReason(r, wf));
    await Promise.all(eligible.map(async (repo) => {
      try { byRepo.set(repo.id, await withRepoModes(repo, wf)); }
      catch (err) { byRepo.set(repo.id, String(err instanceof Error ? err.message : err)); }
    }));
    const runnable = eligible.filter((r) => {
      const resolved = byRepo.get(r.id);
      return typeof resolved !== "string" && !unattendedRefusal(resolved ?? wf, "a fleet's run");
    });
    await needStepHarnesses(state, cfg, wf, runnable.map((r) => r.path));
    const fleet = state.flows.startFleet(repos, wf, note, (r, profile) => stepAgentFor(cfg, r.path, profile, wf.name), request, (repo) => {
      const resolved = byRepo.get(repo.id);
      if (typeof resolved === "string") throw new Error(resolved);
      return resolved ?? wf;
    });
    await Promise.all(fleet.repos.flatMap((entry) => entry.flowId ? [state.flows.whenStarted(entry.flowId)] : []));
    return json(fleet, 201);
  }
  if (path === "/api/fleet/stop" && method === "POST") {
    const b = (await req.json()) as { id?: unknown };
    if (typeof b.id !== "string") return json({ error: "missing fleet id" }, 400);
    try {
      return json(state.flows.stopFleet(b.id));
    } catch (err) {
      throw new HttpError(400, String(err instanceof Error ? err.message : err));
    }
  }
  if (path === "/api/fleet" && method === "DELETE") {
    try {
      state.flows.dismissFleet(url.searchParams.get("id") ?? "");
    } catch (err) {
      throw new HttpError(400, String(err instanceof Error ? err.message : err));
    }
    return json({ ok: true });
  }

  // agent settings, per repo, keyed by path like workspaces
  if (path === "/api/launchers" && method === "GET") {
    return json((await loadConfig()).launchers);
  }
  if (path === "/api/jobs" && method === "GET") return json(state.launcher.list());
  if (path === "/api/jobs" && method === "DELETE") {
    state.launcher.dismiss(url.searchParams.get("id") ?? "");
    return json({ ok: true });
  }
  if (path === "/api/jobs/stop" && method === "POST") {
    const b = (await req.json()) as { id?: unknown };
    if (typeof b.id !== "string") return json({ error: "missing id" }, 400);
    return json(state.launcher.stop(b.id));
  }
  // agent routing: the profiles, the route per role and the repo overrides
  // (core/route); every write is normalized here and broadcast whole
  if (path === "/api/agents" && method === "GET") {
    return json(agentRoutes(await loadConfig()));
  }
  if (path === "/api/agents/profile" && method === "POST") {
    const b = (await req.json().catch(() => null)) as { name?: unknown; settings?: unknown } | null;
    if (!b || !isProfileName(b.name)) return json({ error: "a profile is named by lowercase letters, digits, - and _, up to 32" }, 400);
    if (b.settings !== null && (typeof b.settings !== "object" || Array.isArray(b.settings))) {
      return json({ error: "settings, or null to delete the profile" }, 400);
    }
    const agents = await setProfile(b.name, b.settings === null ? null : normalizeAgent(b.settings));
    await state.refreshStageRouting();
    broadcast(state, { type: "agents", agents });
    return json(agents);
  }
  if (path === "/api/agents/role" && method === "POST") {
    const b = (await req.json().catch(() => null)) as { role?: unknown; pick?: unknown } | null;
    if (!b || !isAgentRole(b.role)) return json({ error: "unknown role" }, 400);
    const pick = b.pick === null || b.pick === undefined ? null : normalizePick(b.pick);
    if (b.pick !== null && b.pick !== undefined && !pick) return json({ error: "a pick is a profile by name or settings of its own" }, 400);
    const why = pick ? pickRefusal(b.role, pick) : null;
    if (why) return json({ error: why }, 400);
    const agents = await setRole(b.role, pick);
    await state.refreshStageRouting();
    broadcast(state, { type: "agents", agents });
    return json(agents);
  }
  if (path === "/api/agents/scope" && method === "POST") {
    const b = await objectBody(req);
    if ((b.kind !== "workflow" && b.kind !== "task") || !isAgentScopeName(b.name)) return json({ error: "a scope needs a workflow or task kind and a valid name" }, 400);
    if (b.kind === "task" && b.name !== "ask" && b.name !== "propose") return json({ error: "unknown agent task" }, 400);
    const pick = b.pick === null ? null : normalizePick(b.pick);
    if (b.pick !== null && !pick) return json({ error: "a pick is a profile by name or settings of its own; null inherits" }, 400);
    const agents = await setAgentScope({ kind: b.kind, name: b.name }, pick);
    await state.refreshStageRouting();
    broadcast(state, { type: "agents", agents });
    return json(agents);
  }
  if (path === "/api/agents/resolve" && method === "GET") {
    const repo = repoById(state, url.searchParams.get("id") ?? "");
    const routes = agentRoutes(await loadConfig());
    const kind = url.searchParams.get("kind");
    const name = url.searchParams.get("name");
    if (kind !== null || name !== null) {
      if ((kind !== "workflow" && kind !== "task") || !isAgentScopeName(name)) return json({ error: "invalid scope" }, 400);
      return json(resolveAgent(routes, repo.path, kind === "workflow" ? "flow" : "job", undefined, { kind, name }));
    }
    const table: AgentTable = { roles: effectiveAgents(routes, repo.path), harnesses: state.harnesses() };
    return json(table);
  }
  // What a registry card's session did, from its transcript on this
  // machine (core/activity): found by harness and session id, `cwd` only
  // naming the folder Claude Code files it under, so no path reaches the disk.
  if (path === "/api/agents/activity" && method === "GET") {
    const harness = url.searchParams.get("harness");
    const session = url.searchParams.get("session") ?? "";
    if (!isHarness(harness)) return json({ error: "unknown harness" }, 400);
    if (!isSessionId(session)) return json({ error: "session must be a session id" }, 400);
    const got = await readActivity(harness, session, url.searchParams.get("cwd") ?? "");
    if (!got) return json({ error: `no ${harness} transcript of that session on ${state.backendName}` }, 404);
    return json(got);
  }
  // What this backend last read in its own live agents' transcripts
  // (server/pulse.ts): background work, a long tool call, a stall.
  if (path === "/api/agents/pulse" && method === "GET") return json({ pulses: state.pulse.list() });

  if (path === "/api/backends" && method === "GET") {
    const cfg = await loadConfig();
    return json({ self: selfName(cfg.self, hostname()), backends: cfg.backends });
  }

  if (path === "/api/peers" && method === "GET") return getPeers(peerDeps(state));
  if (path === "/api/peers/sync" && method === "POST") return postPeersSync(peerDeps(state));

  if (path === "/api/workspaces" && method === "GET") {
    return json((await loadConfig()).workspaces);
  }
  // workspace membership arrives as repo ids; stored as absolute paths.
  // An unknown id is a client bug — never store it as if it were a path.
  // A forge repo has a web address where a path would be, and a workspace
  // opens its members as folders, so it cannot join one.
  const idToPath = (id: string): string => {
    const repo = repoById(state, id);
    if (repo.forge) {
      throw new HttpError(400, `${repo.name} is on the forge, not a folder a workspace can open`);
    }
    return repo.path;
  };
  if (path === "/api/workspaces" && method === "POST") {
    const b = (await req.json()) as { name: string; repos?: string[] };
    const workspaces = await upsertWorkspace(
      b.name,
      (b.repos ?? []).map(idToPath),
    );
    broadcast(state, { type: "workspaces", workspaces });
    return json(workspaces);
  }
  if (path === "/api/workspaces" && method === "DELETE") {
    const b = (await req.json()) as { name: string; repo?: string };
    const workspaces = await removeWorkspace(
      b.name,
      b.repo ? idToPath(b.repo) : undefined,
    );
    broadcast(state, { type: "workspaces", workspaces });
    return json(workspaces);
  }
  // The look: the primary (a member, by repo id) and the color, each set,
  // cleared with null, or left alone when absent. Membership never moves.
  if (path === "/api/workspaces" && method === "PATCH") {
    const b = await objectBody(req);
    if (typeof b.name !== "string") return json({ error: "missing workspace name" }, 400);
    const look: { primary?: string | null; color?: WsColor | null } = {};
    if (b.primary === null) look.primary = null;
    else if (typeof b.primary === "string") {
      // a workspace run starts in its primary, and runs start only here
      const repo = repoById(state, b.primary);
      if (repo.host) throw new HttpError(400, `${repo.name} is on ${repo.host}; a workspace run starts in a primary on this machine`);
      look.primary = idToPath(b.primary);
    }
    else if (b.primary !== undefined) return json({ error: "a primary is a repo id or null" }, 400);
    if (b.color === null) look.color = null;
    else if (isWsColor(b.color)) look.color = b.color;
    else if (b.color !== undefined) return json({ error: "unknown color" }, 400);
    let workspaces: Workspace[];
    try {
      workspaces = await setWorkspaceLook(b.name, look);
    } catch (err) {
      const msg = String(err instanceof Error ? err.message : err);
      if (msg === "unknown workspace") throw new HttpError(404, msg);
      if (msg.startsWith("not a member of ")) throw new HttpError(400, msg);
      throw err;
    }
    broadcast(state, { type: "workspaces", workspaces });
    return json(workspaces);
  }
  // One run on the primary, the other local members added as folders. The
  // run is counted in every member's checkout (`otherIds`), so a member
  // with no room for another run refuses it, and the runs and workflows
  // going in any member are told of it as it is of them (FR-073). A seed's
  // agents run only through the incubator, behind its git guards and in its
  // stage, so a seed primary refuses the run and a seed member is left out
  // like one on another host.
  if (path === "/api/workspaces/run" && method === "POST") {
    const b = await objectBody(req);
    if (typeof b.name !== "string") return json({ error: "missing workspace name" }, 400);
    if (!isRunAction(b.action) || b.action === "compare") return json({ error: "unknown action" }, 400);
    if (b.action === "coordinate") return json({ error: "a coordinator starts at a repo, not at a workspace" }, 400);
    const ws = (await loadConfig()).workspaces.find((w) => w.name === b.name);
    if (!ws) return json({ error: "unknown workspace" }, 404);
    const primaryPath = effectivePrimary(ws);
    if (!primaryPath) return json({ error: "the workspace has no repos" }, 400);
    const primary = state.result.repos.find((r) => r.path === primaryPath);
    if (!primary) return json({ error: `the primary ${primaryPath} is not among the scanned repos` }, 404);
    if (isSeedPath(state.root, primary.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
    const { others, skipped } = splitMembers(ws, primaryPath, state.result.repos, (r) => isSeedPath(state.root, r.path));
    for (const r of others) {
      const full = state.runner.checkoutRefusal(r);
      if (full) throw new HttpError(409, full);
    }
    const note = typeof b.note === "string" ? b.note : "";
    const scope: WorkspaceScope = { workspace: ws.name, primary: primary.path, others: others.map((r) => r.path), otherIds: others.map((r) => r.id), skipped };
    return json(await startRepoRun(state, primary, b.action, note, b.client, scope), 201);
  }
  if (path === "/api/workspaces/open" && method === "POST") {
    const b = (await req.json()) as { name: string; app: string; helper?: unknown };
    if (!isOpenerId(b.app)) return json({ error: "unknown app" }, 400);
    const via = openVia(state, here, b.helper);
    const cfg = await loadConfig();
    const ws = cfg.workspaces.find((w) => w.name === b.name);
    if (!ws) return json({ error: "unknown workspace" }, 404);
    const primary = effectivePrimary(ws) ?? undefined;
    if (via.via === "backend") {
      await openGroup(b.app, b.name, ws.repos, (p) => agentFor(cfg, p), primary);
    } else {
      const agents: Record<string, AgentSettings> = {};
      const repos = ws.repos.map((p) => {
        const there = helperPath(state, via.name, p);
        agents[there] = agentFor(cfg, p);
        return there;
      });
      const group = { app: b.app, name: b.name, repos, agents, ...(primary ? { primary: helperPath(state, via.name, primary) } : {}) };
      await askHelper(state, via.name, { group });
    }
    return json({ ok: true });
  }

  // /api/repos/<action>?id=<repo id> — the id rides in the query string
  // because it can be "." (the scan root itself), and a "." path segment is
  // normalized away before the request ever reaches us.
  const m = /^\/api\/repos\/([a-z]+)$/.exec(path);
  if (m) {
    const repo = repoById(state, url.searchParams.get("id") ?? "");
    const action = m[1];
    // Archiving is canopy's own mark, not git's, so a forge-only card can
    // take it too; it comes ahead of the forge refusal below.
    if (method === "POST" && action === "archive") {
      const body = (await req.json().catch(() => null)) as { archived?: unknown } | null;
      if (typeof body?.archived !== "boolean") throw new HttpError(400, "archived must be true or false");
      state.archived = new Set(await setArchived(repo.path, body.archived));
      // Re-found after the write: a rescan may have replaced the array.
      const idx = state.result.repos.findIndex((r) => r.id === repo.id);
      const now = state.result.repos[idx];
      if (!now) throw new HttpError(404, `unknown repo: ${repo.id}`);
      const [marked] = linkArchived([now], state.archived);
      state.result.repos[idx] = marked!;
      broadcast(state, { type: "repo", repo: marked! });
      return json(marked);
    }
    // The star is canopy's own mark too, so it sits here for the same reason.
    if (method === "POST" && action === "favorite") {
      const body = (await req.json().catch(() => null)) as { favorite?: unknown } | null;
      if (typeof body?.favorite !== "boolean") throw new HttpError(400, "favorite must be true or false");
      state.favorites = new Set(await setFavorite(repo.path, body.favorite));
      const idx = state.result.repos.findIndex((r) => r.id === repo.id);
      const now = state.result.repos[idx];
      if (!now) throw new HttpError(404, `unknown repo: ${repo.id}`);
      const [starred] = linkFavorites([now], state.favorites);
      state.result.repos[idx] = starred!;
      broadcast(state, { type: "repo", repo: starred! });
      return json(starred);
    }
    // Harness membership is canopy's own path mark, so it can be set before
    // the forge-only repo refusal just like the star and archive marks.
    if (method === "POST" && action === "harness") {
      const body: unknown = await req.json().catch(() => null);
      if (body === null || typeof body !== "object" || Array.isArray(body) || !("harness" in body) || typeof body.harness !== "boolean") {
        throw new HttpError(400, "harness must be true or false");
      }
      state.harness = new Set(await setHarness(repo.path, body.harness));
      const idx = state.result.repos.findIndex((r) => r.id === repo.id);
      const now = state.result.repos[idx];
      if (!now) throw new HttpError(404, `unknown repo: ${repo.id}`);
      const marked = linkHarness([now], state.harness)[0];
      if (!marked) throw new HttpError(404, `unknown repo: ${repo.id}`);
      state.result.repos[idx] = marked;
      broadcast(state, { type: "repo", repo: marked });
      return json(marked);
    }
    // A forge repo is a listing, not a checkout: git has nothing to run
    // against and no folder to open. Where the clone is known, say so — the
    // card next to it is the one that answers.
    if (repo.forge) {
      const clone = repo.forge.clonedAs;
      throw new HttpError(
        400,
        clone === undefined
          ? `${repo.name} is only on the forge — clone it before ${action}`
          : `${repo.name} is the forge's copy — ${action} belongs to the clone, ${clone}`,
      );
    }

    if (action === "floorplan") return floorplanRoute(state, repo, method, req);
    if (action === "archify") return archifyRoute(state, repo, method, req);
    if (action === "diagnosis") return diagnosisRoute(state, repo, method, req);
    if (action === "understand") return understandRoute(state, repo, method, req);
    if (method === "GET" && action === "log") {
      return json(await getLog(repo.path));
    }
    // the changes section's drill into a worktree or branch: only one the
    // repo's last status named, so a page cannot point git anywhere else
    if (method === "GET" && action === "elsewhere") {
      const e = repo.status?.elsewhere;
      const path = url.searchParams.get("worktree");
      const name = url.searchParams.get("branch");
      if (path !== null) {
        const w = e?.worktrees.find((x) => x.path === path);
        if (!w) throw new HttpError(404, "that worktree holds no work this repo's status knows of");
        return json(await elsewhereDetail(repo.path, { branch: w.branch, worktree: w.path }));
      }
      if (name !== null) {
        const b = e?.branches.find((x) => x.name === name);
        if (!b) throw new HttpError(404, "that branch holds no work this repo's status knows of");
        return json(await elsewhereDetail(repo.path, { branch: b.name }));
      }
      return json({ error: "name a worktree or a branch" }, 400);
    }
    if (method === "GET" && action === "access") {
      // Resolve the identity once per server, not once per request.
      if (state.login === undefined) state.login = await githubLogin();
      return json({
        access: await pushAccess(repo.path, {
          login: state.login,
          permission: state.access,
        }),
      });
    }
    if (method === "GET" && action === "resumable") {
      // Claude Code and Codex conversations started at the repo on this
      // machine, read straight off ~/.claude and ~/.codex, so it answers
      // without claude-history
      return json(repo.host ? [] : await agentSessions(repo.path));
    }
    if (method === "POST" && action === "resume") {
      const b = (await req.json()) as { term?: unknown; place?: unknown; session?: unknown; harness?: unknown; cols?: unknown; rows?: unknown };
      if (!isTermId(b.term)) return json({ error: "a shell is named by 32 hex digits in term" }, 400);
      if (!isSessionId(b.session)) return json({ error: "session must be a session id" }, 400);
      // a page from before harnesses resumes claude, all it ever listed
      const harness = b.harness === undefined ? "claude" : b.harness;
      if (!isHarness(harness)) return json({ error: "unknown harness" }, 400);
      if (isSeedPath(state.root, repo.path)) return json({ error: SEED_AGENT_REFUSAL }, 400);
      return json(await resumeTerm(state, repo, b.term, termPlace(b.place), b.session, harness, termSize(b.cols, b.rows)), 201);
    }
    if (method === "GET" && action === "sessions") {
      const { bin, project } = await historyContext(state, repo);
      const w = url.searchParams.get("since") ?? "30d";
      if (!isHistoryWindow(w)) return json({ error: "unknown window" }, 400);
      return json(await historySessions(bin, project, w));
    }
    if (method === "GET" && action === "session") {
      const { bin, project } = await historyContext(state, repo);
      const sid = url.searchParams.get("session") ?? "";
      return json(await historySession(bin, project, sid));
    }
    if (method === "GET" && action === "grep") {
      return json(await searchRepo(repo.path, grepQuery(url.searchParams.get("q"))));
    }
    // the files section: the working tree's files, and one file's bytes
    if (method === "GET" && action === "ls") {
      return json(await finding(() => listFiles(repo.path)));
    }
    // a prompt box's words after / and $: the agents' commands and skills
    if (method === "GET" && action === "mentions") {
      return json(await finding(() => listMentions(repo.path)));
    }
    // one folder straight off the disk, ignored entries included
    if (method === "GET" && action === "dir") {
      const asked = url.searchParams.get("path") ?? "";
      const rel = asked === "" ? "" : safeRel(asked);
      if (rel === null) return json({ error: "path must be a folder's path from the repo's root" }, 400);
      if (isSeedPath(state.root, repo.path)) return json({ error: "the files view does not read an incubator seed" }, 400);
      return json(await finding(() => listDir(repo.path, rel)));
    }
    if (method === "GET" && action === "raw") {
      const rel = safeRel(url.searchParams.get("path") ?? "");
      if (rel === null) return json({ error: "path must be a file's path from the repo's root" }, 400);
      // an incubator seed's files may live with its stage, not on this disk
      if (isSeedPath(state.root, repo.path)) return json({ error: "the files view does not read an incubator seed" }, 400);
      const asked = Number(url.searchParams.get("max"));
      const max = Number.isFinite(asked) && asked > 0 ? asked : RAW_MAX.local;
      const file = await finding(() => readRaw(repo.path, rel, max));
      const name = rel.slice(rel.lastIndexOf("/") + 1);
      const headers: Record<string, string> = {
        "content-type": mimeOf(name),
        "content-length": String(file.size),
        "content-disposition": `inline; filename*=UTF-8''${encodeURIComponent(name)}`,
        "cache-control": "no-store",
        // A repo's HTML or SVG opened at this address must not run as a page
        // of canopy's own origin, which can start shells: no sniffing it into
        // something runnable, and a sandbox with nothing allowed if it is.
        "x-content-type-options": "nosniff",
        "content-security-policy": "sandbox; default-src 'none'",
      };
      if (file.mtime !== null) headers["last-modified"] = new Date(file.mtime).toUTCString();
      return new Response(file.body, { headers });
    }
    if (method === "POST" && (action === "openfile" || action === "openshellfile")) {
      const b = (await req.json()) as { file?: unknown; line?: unknown; column?: unknown; helper?: unknown; term?: unknown; cwd?: unknown };
      if (typeof b.file !== "string" || b.file === "" || b.file.includes("\0")) {
        return json({ error: "file must be a path in the repo" }, 400);
      }
      const line = typeof b.line === "number" && Number.isSafeInteger(b.line) && b.line > 0 ? b.line : 1;
      const column = typeof b.column === "number" && Number.isSafeInteger(b.column) && b.column > 0 ? b.column : undefined;
      let path = repo.path;
      let file = b.file;
      if (action === "openshellfile") {
        const term = typeof b.term === "string" ? state.terms.get(b.term) : undefined;
        if (!term || term.info.repoId !== repo.id) return json({ error: "no such shell in this repo" }, 404);
        const target = await shellFile(term.info, state.tmux, repo.path, file, typeof b.cwd === "string" ? b.cwd : undefined);
        if (target.preview) {
          return json({ ok: true, preview: target.preview });
        }
        path = target.path;
        file = target.file;
      }
      const via = openVia(state, here, b.helper);
      if (via.via === "backend") await openFile(path, file, line, column);
      else await askHelper(state, via.name, { file: { path: helperPath(state, via.name, path), file, line, ...(column ? { column } : {}) } });
      return json({ ok: true });
    }
    if (method === "GET" && action === "search") {
      const { bin, project } = await historyContext(state, repo);
      const q = (url.searchParams.get("q") ?? "").trim();
      if (!q) return json({ error: "empty query" }, 400);
      return json(await historySearch(bin, project, q));
    }
    if (method === "POST" && action === "note") {
      const { bin, project } = await historyContext(state, repo);
      const b = (await req.json()) as { session?: unknown };
      if (typeof b.session !== "string") return json({ error: "missing session" }, 400);
      await openHistoryNote(bin, project, b.session);
      return json({ ok: true });
    }
    if (method === "GET" && action === "commit") {
      const hash = url.searchParams.get("hash") ?? "";
      if (!isHash(hash)) return json({ error: "invalid commit hash" }, 400);
      try {
        return json(await getCommit(repo.path, hash));
      } catch (err) {
        if (err instanceof UnknownCommitError) {
          throw new HttpError(404, err.message);
        }
        throw err;
      }
    }
    if (method === "GET" && action === "diff") {
      const file = url.searchParams.get("file") ?? "";
      const commit = url.searchParams.get("commit");
      const orig = url.searchParams.get("orig");
      let target: DiffTarget;
      if (commit !== null) {
        if (!isHash(commit)) return json({ error: "invalid commit hash" }, 400);
        target =
          orig === null
            ? { kind: "commit", hash: commit }
            : { kind: "commit", hash: commit, orig };
      } else if (url.searchParams.get("untracked") === "1") {
        target = { kind: "untracked" };
      } else {
        target = {
          kind: "worktree",
          staged: url.searchParams.get("staged") === "1",
        };
      }
      // a linked worktree's file, for the changes section's drill: only a
      // worktree the repo's last status named, as the elsewhere route
      const wt = url.searchParams.get("worktree");
      let at = repo.path;
      if (wt !== null) {
        const w = repo.status?.elsewhere?.worktrees.find((x) => x.path === wt);
        if (!w) throw new HttpError(404, "that worktree holds no work this repo's status knows of");
        at = toLocator(parseLocator(repo.path).host, w.path);
      }
      const diff = await getDiff(at, file, target);
      return json({ diff });
    }
    if (method === "POST" && action === "stage") {
      const b = (await req.json()) as { file: string; unstage?: boolean; orig?: unknown };
      await stageFile(repo.path, b.file, b.unstage ?? false, typeof b.orig === "string" ? b.orig : undefined);
      return json(await refreshAndBroadcast(state, repo.id));
    }
    if (method === "POST" && action === "commit") {
      const b = (await req.json()) as { message: string; stageAll?: boolean };
      if (!b.message?.trim()) return json({ error: "empty message" }, 400);
      const out = await commit(repo.path, b.message, {
        stageAll: b.stageAll ?? false,
      });
      await refreshAndBroadcast(state, repo.id);
      return json({ ok: true, out });
    }
    if (method === "POST" && action === "push") {
      let out: string;
      try {
        out = await push(repo.path);
      } catch (err) {
        // upstream holds an amend of a local commit (FR-048): the note
        // offers to drop the stale copy, and needs the offer to do it
        if (!(err instanceof StaleCopyError)) throw err;
        await refreshAndBroadcast(state, repo.id);
        return json({ error: err.message, stale: err.offer }, 409);
      }
      await refreshAndBroadcast(state, repo.id);
      return json({ ok: true, out });
    }
    // drop the stale copies a refused push offered, then push what is left;
    // stale and onto are the offer's, so a branch that moved since refuses
    if (method === "POST" && action === "dropstale") {
      const b = (await req.json().catch(() => null)) as { stale?: unknown; onto?: unknown } | null;
      if (!isFullHash(b?.stale) || !isFullHash(b?.onto)) throw new HttpError(400, "stale and onto are whole commit hashes from the push's offer");
      let moved: { out: string; kept: number };
      try {
        moved = await dropStaleCopies(repo.path, { stale: b.stale, onto: b.onto });
      } catch (err) {
        if (err instanceof DropRefused) throw new HttpError(409, err.message);
        throw err;
      }
      let out = moved.out;
      if (moved.kept > 0) {
        try {
          out += `\n${await push(repo.path)}`;
        } catch (err) {
          await refreshAndBroadcast(state, repo.id);
          throw new HttpError(409, `${moved.out}\n\nThe push after it failed:\n${err instanceof Error ? err.message : String(err)}`);
        }
      }
      await refreshAndBroadcast(state, repo.id);
      return json({ ok: true, out });
    }
    // a stale index.lock, cleared only when it is old and no git process is
    // at work in the repo to hold it (clearStaleLock); 409 says why not
    if (method === "POST" && action === "unlock") {
      let cleared: string;
      try {
        cleared = await clearStaleLock(repo.path);
      } catch (err) {
        throw new HttpError(409, String(err instanceof Error ? err.message : err));
      }
      await refreshAndBroadcast(state, repo.id);
      return json({ ok: true, cleared });
    }
    if (method === "POST" && action === "pull") {
      const out = await pull(repo.path);
      await refreshAndBroadcast(state, repo.id);
      return json({ ok: true, out });
    }
    // `canopy spec sync <repo> [--visual | --doc]`: write the shared spec's
    // blocks into a checkout on this machine. halves ["doc", "visual"] is
    // --visual, ["doc"] is --doc, none keeps what the repo took before.
    if (method === "POST" && action === "spec") {
      if (repo.host) throw new HttpError(400, `${repo.name} is on ${repo.host}: sync its spec there`);
      const b = (await req.json().catch(() => null)) as { halves?: unknown } | null;
      const halves = b?.halves;
      if (
        halves !== undefined &&
        !(Array.isArray(halves) && halves.length > 0 && halves.every((h) => h === "doc" || h === "visual") && halves.includes("doc"))
      ) {
        throw new HttpError(400, 'halves must be ["doc"] or ["doc", "visual"]');
      }
      const { written, removed, record } = await syncSpec(repo.path, halves === undefined ? {} : { halves: [...new Set(halves as SpecHalf[])] });
      const spec = await repoSpecState(repo.path);
      const { repo: fresh } = await refreshHeld(state, repo.id);
      const idx = state.result.repos.findIndex((r) => r.id === repo.id);
      const marked: Repo = spec === undefined ? fresh : { ...fresh, spec };
      if (idx !== -1) state.result.repos[idx] = marked;
      broadcast(state, { type: "repo", repo: marked });
      return json({ written, removed, version: record.version, halves: record.halves, repo: marked });
    }
    if (method === "POST" && action === "suggest") {
      const files = repo.status?.files ?? [];
      return json(await suggestMessage(repo.path, files, agentFor(await loadConfig(), repo.path, "suggest"), { seed: isSeedPath(state.root, repo.path) }));
    }
    if (method === "POST" && action === "open") {
      const b = (await req.json()) as { app: string; tab?: unknown; helper?: unknown };
      if (!isOpenerId(b.app)) return json({ error: "unknown app" }, 400);
      const via = openVia(state, here, b.helper);
      const agent = agentFor(await loadConfig(), repo.path);
      const tab = b.tab === true;
      // the backend's own desktop runs the agent here, so its harness has to
      // be here; a helper's machine answers for itself
      if (via.via === "backend" && (b.app === "agent" || b.app === "herdr")) await needHarness(state, agent.harness, repo.path);
      if (via.via === "backend") await openIn(b.app, repo.path, agent, { tab });
      else await askHelper(state, via.name, { open: { app: b.app, path: helperPath(state, via.name, repo.path), agent, tab } });
      return json({ ok: true });
    }
    // a preview in a simulator or emulator on the browser's machine (FR-050):
    // the backend's own Mac sends it to the dev server itself, a helper's
    // machine to the preview slot at the backend's tailnet address
    if (method === "POST" && action === "emulator") {
      const b = (await req.json().catch(() => null)) as { kind?: unknown; device?: unknown; port?: unknown; path?: unknown; helper?: unknown; turned?: unknown } | null;
      const kind = EMULATOR_KINDS.find((k) => k === b?.kind);
      const device = b?.device;
      if (!kind || typeof device !== "string" || !emulatorIdOk(kind, device)) throw new HttpError(400, "a simulator or emulator is needed: kind ios or android, and its device id");
      if (repo.host || repo.forge) throw new HttpError(400, `${repo.name} is not on this backend, so neither is its dev server`);
      const reserved = state.preview?.reserved ?? [];
      if (!previewable(b?.port, reserved)) throw new HttpError(400, "a dev server's port is needed (not canopy's own)");
      const port = b.port;
      const path = typeof b.path === "string" && b.path.startsWith("/") && b.path.length <= 1000 ? b.path : "/";
      const via = openVia(state, here, b.helper);
      const turned = typeof b.turned === "boolean" ? { turned: b.turned } : {};
      const log = (line: string) => process.env["NODE_ENV"] !== "test" && console.log(`emulator: ${line}`);
      let url: string;
      let note: string | undefined;
      if (via.via === "backend") {
        url = `http://localhost:${port}${path}`;
        try {
          note = await openInEmulator(kind, device, url, { log, ...turned });
        } catch (e) {
          throw new HttpError(502, e instanceof Error ? e.message : String(e));
        }
      } else {
        const helper = state.helpers.get(via.name);
        if (!(helper?.info.emulators ?? []).some((e) => e.kind === kind && e.id === device)) {
          throw new HttpError(400, `the helper on ${via.name} does not list that device; restart canopy helper there to list it again`);
        }
        // a helper on this backend's own machine reaches the dev server itself
        const target = helper?.info.local
          ? emulatorTarget({ local: true }, port, path)
          : emulatorTarget({ local: false, host: state.preview?.host ?? null, slot: state.preview ? await state.preview.serve(port) : null }, port, path);
        if (typeof target !== "string") throw new HttpError(400, target.error);
        url = target;
        note = await askHelper(state, via.name, { emulator: { kind, device, url, ...turned } }, EMULATOR_TIMEOUT);
      }
      return json({ ok: true, url, ...(note ? { note } : {}) } satisfies EmulatorOpened);
    }
    if (method === "POST" && action === "agent") {
      // Validated field by field: a stray value must not reach a command
      // line. A body of plain settings is a page from before roles: the
      // repo's whole-repo pick, and at the builtin defaults its reset, the
      // way that page meant them. That page knows of no roles, so the
      // repo's per-role picks stay as they are either way.
      const raw: unknown = await req.json().catch(() => null);
      const legacy =
        typeof raw === "object" && raw !== null && !Array.isArray(raw) && Object.keys(raw).length > 0 && !("all" in raw) && !("roles" in raw) && !("workflows" in raw) && !("tasks" in raw);
      if (legacy) {
        const all = normalizeAgent(raw);
        const agents = await setRepoAll(repo.path, isDefaultAgent(all) ? null : all);
        await state.refreshStageRouting();
        broadcast(state, { type: "agents", agents });
        return json(agents);
      }
      const next = normalizeRepoAgent(raw);
      const why = repoAgentRefusal(next);
      if (why) return json({ error: why }, 400);
      const agents = await setRepoAgent(repo.path, next);
      await state.refreshStageRouting();
      broadcast(state, { type: "agents", agents });
      return json(agents);
    }
    if (method === "POST" && action === "refresh") {
      return json(await refreshAndBroadcast(state, repo.id));
    }
    if (method === "GET" && action === "workflows") {
      // the incubator's stages run only from the incubator; each workflow
      // carries its graph with the repo's modes laid over (FR-034)
      const listed = (await loadWorkflows(repo)).filter((e) => !e.ok || e.workflow.listed !== false);
      const modes = await listedModes(repo);
      return json(listed.map((e): WorkflowEntry => (e.ok ? { ...e, graph: workflowGraph(e.workflow, modes) } : e)));
    }
    // The launcher. Releases are read and installed for any repo with a
    // GitHub remote, wherever its checkout is: the download lands here and
    // runs here. Builds need the checkout, so a repo on another host gets
    // 400 from the launcher itself.
    if (method === "GET" && action === "releases") {
      return json(await state.launcher.releases(repo, launchFor(await loadConfig(), repo.path)));
    }
    if (method === "GET" && action === "pulls") {
      return json(await state.launcher.pulls(repo));
    }
    if (method === "GET" && action === "builds") {
      return json(await state.launcher.builds(repo, launchFor(await loadConfig(), repo.path)));
    }
    if (method === "POST" && action === "install") {
      if (!hostOpeners()) return json({ error: NO_DESKTOP }, 400);
      const b = (await req.json()) as { tag?: unknown; asset?: unknown };
      if (typeof b.tag !== "string" || !b.tag) return json({ error: "missing tag" }, 400);
      const asset = typeof b.asset === "string" && b.asset ? b.asset : null;
      const job = await state.launcher.install(repo, b.tag, asset, launchFor(await loadConfig(), repo.path));
      return json(job, 201);
    }
    if (method === "POST" && action === "build") {
      if (isSeedPath(state.root, repo.path)) return json({ error: "a seed is built by its own stages; the launcher builds it once it ships" }, 400);
      if (!hostOpeners()) return json({ error: NO_DESKTOP }, 400);
      const b = (await req.json()) as { pr?: unknown };
      const ref =
        b.pr === undefined || b.pr === null
          ? ({ kind: "local" } as const)
          : typeof b.pr === "number" && Number.isInteger(b.pr) && b.pr > 0
            ? ({ kind: "pr", number: b.pr } as const)
            : null;
      if (!ref) return json({ error: "pr must be a pull request number" }, 400);
      return json(await state.launcher.build(repo, ref, launchFor(await loadConfig(), repo.path)), 201);
    }
    if (method === "POST" && action === "launch") {
      if (!hostOpeners()) return json({ error: NO_DESKTOP }, 400);
      const b = (await req.json()) as { build?: unknown };
      if (typeof b.build !== "string") return json({ error: "missing build" }, 400);
      return json(await state.launcher.launch(repo, b.build, launchFor(await loadConfig(), repo.path)));
    }
    if (method === "POST" && action === "halt") {
      const b = (await req.json()) as { build?: unknown };
      if (typeof b.build !== "string") return json({ error: "missing build" }, 400);
      return json({ ok: true, stopped: state.launcher.stopLaunch(repo, b.build) });
    }
    if (method === "POST" && action === "uninstall") {
      const b = (await req.json()) as { build?: unknown };
      if (typeof b.build !== "string") return json({ error: "missing build" }, 400);
      await state.launcher.remove(repo, b.build);
      return json({ ok: true });
    }
    if (method === "POST" && action === "launcher") {
      const launchers = await setLaunch(repo.path, normalizeLaunch(await req.json()));
      broadcast(state, { type: "launchers", launchers });
      return json(launchers);
    }
    if (method === "POST" && action === "flow") {
      if (repo.host) return json({ error: `agent runs only work on this machine; ${repo.name} is on ${repo.host}` }, 400);
      const b = (await req.json()) as { workflow?: unknown; note?: unknown; request?: unknown; priority?: unknown };
      if (typeof b.workflow !== "string") return json({ error: "missing workflow" }, 400);
      const flowPriority = b.priority === undefined ? undefined : parsePriority(b.priority);
      if (flowPriority === null) return json({ error: "priority must be interactive, normal or low" }, 400);
      // a start sent again (its answer lost) finds the flow the first one made
      if (b.request !== undefined && !isRequestId(b.request)) return json({ error: "request must be 32 hex digits" }, 400);
      const request = b.request;
      const again = request ? state.flows.forRequest(request) : undefined;
      if (again) {
        if (again.repoId !== repo.id) return json({ error: "that request started a flow on another repo" }, 409);
        await state.flows.whenStarted(again.id);
        return json(again);
      }
      const entries = await loadWorkflows(repo);
      const wf = findWorkflow(entries, b.workflow);
      if (wf?.listed === false) return json({ error: `${wf.name} runs only inside the incubator` }, 400);
      if (!wf) {
        const broken = entries.find((e) => !e.ok && e.name === b.workflow);
        return json({ error: broken && !broken.ok ? broken.error : `unknown workflow: ${b.workflow}` }, 400);
      }
      const note = typeof b.note === "string" ? b.note : "";
      const cfg = await loadConfig();
      const refused = stepProfileRefusal(cfg, wf);
      if (refused) return json({ error: refused }, 400);
      await needStepHarnesses(state, cfg, wf, [repo.path]);
      try {
        const flow = state.flows.start(repo, await withRepoModes(repo, wf), note, (profile) => stepAgentFor(cfg, repo.path, profile, wf.name), { ...(request ? { request } : {}), ...(flowPriority ? { priority: flowPriority } : {}), ...byWhom() });
        await state.flows.whenStarted(flow.id);
        return json(flow, 201);
      } catch (err) {
        throw new HttpError(400, String(err instanceof Error ? err.message : err));
      }
    }
    if (method === "POST" && action === "run") {
      const b = await objectBody(req);
      if (!isRunAction(b.action) || b.action === "compare") return json({ error: "unknown action" }, 400);
      const note = typeof b.note === "string" ? b.note : "";
      if (b.branch !== undefined && typeof b.branch !== "boolean") return json({ error: "branch must be true or false" }, 400);
      if (b.pr !== undefined && typeof b.pr !== "boolean") return json({ error: "pr must be true or false" }, 400);
      const groupFields = b.times !== undefined || b.profiles !== undefined || b.autoLand !== undefined || b.reviewers !== undefined;
      if (groupFields && b.branch !== true) return json({ error: "group settings require branch: true" }, 400);
      const times = b.times ?? 1;
      if (typeof times !== "number" || !Number.isInteger(times) || times < 1 || times > GROUP_MAX) return json({ error: `times must be 1 to ${GROUP_MAX}` }, 400);
      if (b.autoLand !== undefined && typeof b.autoLand !== "boolean") return json({ error: "autoLand must be true or false" }, 400);
      const rawProfiles = b.profiles;
      // a single run would start on the repo's route and drop the pick, so
      // it is refused, as the CLI's --profiles is without --times 2 or 3
      if (rawProfiles !== undefined && times === 1) return json({ error: "profiles pick a group's members; a single run takes a loadout" }, 400);
      if (rawProfiles !== undefined && (!Array.isArray(rawProfiles) || rawProfiles.length > times || !rawProfiles.every((p) => p === null || isProfileName(p)))) return json({ error: `profiles must list at most ${times} valid names, null for the repo's job route` }, 400);
      const profiles = Array.isArray(rawProfiles) ? rawProfiles.map((p) => (isProfileName(p) ? p : null)) : undefined;
      if (b.reviewers !== undefined && b.reviewers !== 1 && b.reviewers !== 2) return json({ error: "reviewers must be 1 or 2" }, 400);
      if (b.reviewers === 2 && times === 1) return json({ error: "a second reviewer needs times 2 or 3" }, 400);
      // who may go first when the window runs low (FR-036): the CLI's
      // --priority and the pre-flight's raise; absent, by who starts it
      const priority = b.priority === undefined ? undefined : parsePriority(b.priority);
      if (priority === null) return json({ error: "priority must be interactive, normal or low" }, 400);
      if (b.canopyTools !== undefined && typeof b.canopyTools !== "boolean") return json({ error: "canopyTools must be true or false" }, 400);
      if (b.canopyTools === true && (times > 1 || b.action === "coordinate")) return json({ error: "a group or a coordinator starts without canopy tools" }, 400);
      if (b.loadout !== undefined && !(typeof b.loadout === "string" && LOADOUT_NAME.test(b.loadout))) return json({ error: "loadout must be a loadout's name" }, 400);
      const loadout = typeof b.loadout === "string" ? b.loadout : undefined;
      if (loadout !== undefined && loadout !== NO_LOADOUT && times > 1) return json({ error: "a loadout starts one run; a group picks a profile per member" }, 400);
      if (loadout !== undefined && loadout !== NO_LOADOUT && b.action === "coordinate") return json({ error: "a coordinator starts without a loadout" }, 400);
      if (b.name !== undefined && typeof b.name !== "string") return json({ error: "name must be text" }, 400);
      const name = runNameOf(b.name);
      if (name && (times > 1 || b.action === "coordinate")) return json({ error: "a group or a coordinator takes no name" }, 400);
      if (times > 1) return json(await startGroup(state, repo, b.action, note, b.client, times, profiles, b.autoLand === true, b.pr === true, priority, b.reviewers === 2 ? { reviewers: 2 } : {}), 201);
      if (b.action === "coordinate") {
        if (b.branch === true || b.pr === true) return json({ error: "a coordinator works on no branch; each of its tasks gets one" }, 400);
        return json(await startCoordinator(state, repo, note, b.client), 201);
      }
      return json(await startRepoRun(state, repo, b.action, note, b.client, undefined, b.branch, b.pr === true, priority, { ...(b.canopyTools === undefined ? {} : { tools: b.canopyTools }), ...(b.devTask === true ? { devTask: true } : {}), ...(loadout !== undefined ? { loadout } : {}), ...(name ? { name } : {}) }), 201);
    }
    if (method === "POST" && action === "peer") return postRepoPeer(peerDeps(state), repo, req);
    if (method === "POST" && action === "movecheck") {
      if (!peerable(state, repo)) throw new HttpError(400, "a move covers local repos under the launch root");
      if (isSeedPath(state.root, repo.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
      const b = (await req.json().catch(() => null)) as { from?: unknown; branch?: unknown; head?: unknown; transcriptBytes?: unknown; session?: unknown; harness?: unknown } | null;
      if (typeof b?.branch !== "string" || typeof b.head !== "string" || typeof b.transcriptBytes !== "number" || !isSessionId(b.session) || !isHarness(b.harness)) {
        throw new HttpError(400, "from, branch, head, transcriptBytes, session and harness are required");
      }
      if (b.transcriptBytes > MOVE_MAX) throw new HttpError(413, "the transcript is over 64 MB");
      const { branch, head } = b;
      const s = await movePeers();
      const peer = movePeer(s, b.from);
      const activeRun = state.runner.activeFor(repo.id);
      if (activeRun) throw new HttpError(409, busyWith(repo.name, activeRun.verb));
      if (state.flows.activeFor(repo.id)) throw new HttpError(409, "a workflow is running here");
      const existing = await hasAgentSession(b.harness, repo.path, b.session);
      const refuse = (reason: string): Response => json({ ok: false, reason, path: repo.path, existing } satisfies MoveCheck);
      if (s.peerSync === "dry") return refuse(MOVE_DRY);
      const noHarness = await harnessRefusal(state, b.harness, repo.path);
      if (noHarness) return refuse(noHarness);
      const fetched = await withPeering(state, async () => {
        await initRepo(repo.path, repo.id, s.peers, false);
        applyPeerState(state, repo.id, await syncRepo(repo.id, { self: s.self, peers: s.peers, seed: s.seed, dry: false, root: state.root }, new PassSeen()));
        // syncRepo swallows a peer it cannot reach and keeps the refs from the
        // last fetch, so this fetch is what proves the source answers now
        return fetchPeer(repo.path, repo.id, peer, { GIT_SSH_COMMAND: gitSshCommand(configDir()) });
      });
      const reason = fetchRefusal(fetched, peer.name, repo.name, branch) ?? (await moveBlocker(repo.path, repo.name, peer.name, branch, head));
      if (reason) return refuse(reason);
      return json({ ok: true, path: repo.path, existing } satisfies MoveCheck);
    }
    if (method === "POST" && action === "movein") {
      if (!peerable(state, repo)) throw new HttpError(400, "a move covers local repos under the launch root");
      if (isSeedPath(state.root, repo.path)) throw new HttpError(400, SEED_AGENT_REFUSAL);
      if (Number(req.headers.get("content-length") ?? 0) > MOVE_MAX + 1024 * 1024) throw new HttpError(413, "the transcript is over 64 MB");
      const form = await req.formData().catch(() => null);
      const raw = form?.get("meta");
      const file = form?.get("transcript");
      if (typeof raw !== "string" || !(file instanceof Blob)) throw new HttpError(400, "meta and transcript are required");
      if (file.size > MOVE_MAX) throw new HttpError(413, "the transcript is over 64 MB");
      let parsed: unknown;
      try {
        parsed = JSON.parse(raw);
      } catch {
        throw new HttpError(400, "malformed meta");
      }
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new HttpError(400, "malformed meta");
      const m = parsed as Partial<Record<keyof MoveMeta | "from" | "term" | "place" | "cols" | "rows", unknown>>;
      if (!isSessionId(m.session) || !isHarness(m.harness) || typeof m.path !== "string" || typeof m.branch !== "string" || typeof m.head !== "string" || typeof m.name !== "string" || !isTermId(m.term)) {
        throw new HttpError(400, "malformed meta");
      }
      const wip = m.wip;
      if (wip !== null && !(typeof wip === "string" && /^[0-9a-f]{40}$/.test(wip))) throw new HttpError(400, "wip must be a commit or null");
      const meta: MoveMeta = { session: m.session, harness: m.harness, path: m.path, branch: m.branch, head: m.head, name: m.name, wip };
      const term = m.term;
      // the shell is the load's name: a retry after a lost answer finds the
      // shell the first one started and answers with it, touching nothing
      const started = state.terms.get(term);
      if (started && !started.ending && started.info.repoId === repo.id) return json(termInfo(state, started), 201);
      // a retry sent while the first is still at work (its answer lost on
      // the way, not the call) waits for that one rather than racing it
      const loading = state.moveLoads.get(term);
      if (loading) {
        if (loading.repoId !== repo.id) throw new HttpError(409, "that shell name is taken");
        return json(await loading.done, 201);
      }
      // a name some other shell holds, here or kept from a machine that went
      // down, is refused now: resumeTerm would only find it after the work
      // and the transcript landed, stranding them with the source stopped
      if (state.terms.has(term) || state.kept.some((k) => k.id === term)) throw new HttpError(409, "that shell name is taken");
      const load = async (): Promise<TermInfo> => {
        // every refusal that can be known up front comes before the work
        // lands, so none of them leaves it stranded here with the source stopped
        await needHarness(state, meta.harness, repo.path);
        const s = await movePeers();
        const peer = movePeer(s, m.from);
        if (s.peerSync === "dry") throw new HttpError(409, MOVE_DRY);
        const activeRun = state.runner.activeFor(repo.id);
        if (activeRun) throw new HttpError(409, busyWith(repo.name, activeRun.verb));
        if (state.flows.activeFor(repo.id)) throw new HttpError(409, "a workflow is running here");
        const text = await file.text();
        try {
          const moved = rewriteTranscript(text, meta.path, repo.path);
          const place = { harness: meta.harness, session: meta.session, text: moved, name: meta.name, to: repo.path };
          await withPeering(state, async () => {
            const split = await transcriptConflict(place);
            if (split) throw new HttpError(409, split);
            // a retry after a lost answer: the work is already here, exactly
            const landed = meta.wip !== null && (await isDirty(repo.path)) && (await treeIs(repo.path, meta.wip));
            if (!landed) {
              const fetched = await fetchPeer(repo.path, repo.id, peer, { GIT_SSH_COMMAND: gitSshCommand(configDir()) });
              const reason = fetchRefusal(fetched, peer.name, repo.name, meta.branch) ?? (await moveBlocker(repo.path, repo.name, peer.name, meta.branch, meta.head));
              if (reason) throw new HttpError(409, reason);
            }
            if (meta.wip && !landed) {
              const got = await git(repo.path, ["rev-parse", "-q", "--verify", `refs/peer-wip/${peer.name}/${meta.branch}`]);
              if (got.stdout.trim() !== meta.wip) throw new HttpError(409, `${peer.name}'s snapshot is not the one this move named`);
              const took = await takeWip(repo.path, peer.name, meta.branch);
              if (took.how === "branch") throw new HttpError(409, `the work landed on branch ${took.branch ?? "?"} instead of the tree; take it from there`);
            }
            // the transcript only after the work landed, so a refused take
            // leaves none behind and a retry finds the work (landed) and skips;
            // its own check here is the last guard, under the lock
            await placeTranscript(place);
          });
        } catch (err) {
          if (err instanceof MoveError) throw new HttpError(err.status, err.message);
          if (err instanceof HttpError) throw err;
          throw new HttpError(409, String(err instanceof Error ? err.message : err));
        }
        const info = await resumeTerm(state, repo, term, termPlace(m.place), meta.session, meta.harness, termSize(m.cols, m.rows));
        await refreshAndBroadcast(state, repo.id);
        return info;
      };
      const done = load();
      state.moveLoads.set(term, { repoId: repo.id, done });
      try {
        return json(await done, 201);
      } finally {
        state.moveLoads.delete(term);
      }
    }
  }
  return json({ error: "not found" }, 404);
}

/** One event stream. `callerId` is the caller it was opened as, when one is
 *  known, so the stream ends with that caller (`endStreams`). */
function sse(state: ServerState, who: Stream | null, callerId: string | null): Response {
  let ctrl: ReadableStreamDefaultController<Uint8Array>;
  const stream = new ReadableStream<Uint8Array>({
    start(c) {
      ctrl = c;
      state.clients.add(c);
      if (callerId !== null) state.streamCallers.set(c, callerId);
      c.enqueue(enc.encode(`: hello\n\n`));
      if (who) {
        state.streams.set(c, who);
        tellDevices(state);
      }
    },
    cancel() {
      state.clients.delete(ctrl);
      state.streamCallers.delete(ctrl);
      if (state.streams.delete(ctrl)) tellDevices(state);
    },
  });
  return new Response(stream, {
    headers: {
      "Content-Type": "text/event-stream",
      "Cache-Control": "no-cache",
      Connection: "keep-alive",
    },
  });
}

/**
 * Thrown when the port cannot be bound, so the CLI can suggest --port instead
 * of surfacing Bun's raw "Failed to start server" text. Deliberately not named
 * "in use": Bun reports EADDRINUSE for privileged ports too, where the real
 * cause is a missing root, so only the caller can tell the two apart.
 */
export class PortUnavailableError extends Error {
  constructor(readonly port: number) {
    super(`port ${port} is unavailable`);
    this.name = "PortUnavailableError";
  }
}

function bind<T>(port: number, listen: () => T): T {
  try {
    return listen();
  } catch (err) {
    // Match on the errno, not the message — Bun's wording is not an API.
    if ((err as { code?: string }).code === "EADDRINUSE") {
      throw new PortUnavailableError(port);
    }
    throw err;
  }
}

export async function startServer(opts: {
  root: string;
  port?: number;
  /** tailchan's address and handles; absent reads them off the env and the
   *  CLI's config, null turns tailchan off */
  chan?: ChanConfig | null;
  /** task timings, shrunk by tests */
  tasks?: Partial<TaskTimings>;
  /** the ranger's tmux (a stand-in, or null for none) and timings; tests */
  ranger?: { tmux?: RangerTmux | null; timings?: Partial<RangerTimings> };
  /** the line start=agent types into a new shell; tests swap in a stand-in */
  agentLine?: (repo: Repo, agent: AgentSettings, env: AgentEnv) => Promise<string>;
  /** the harnesses the backend has, in place of looking on PATH; tests */
  harnesses?: Harness[];
  /** the voice conversation's minter, in place of CANOPY_VOICE_KEY's (null for none); tests */
  voice?: VoiceMinter | null;
  /** GPT-Live's opener, in place of CANOPY_LIVE_KEY's (null for none); tests */
  live?: LiveOpener | null;
  /** the agent registry's timings and scan; tests turn the scan on with a
   *  stand-in lister (it is off under `bun test` and `CANOPY_AGENT_SCAN=0`) */
  registry?: { scanEvery?: number; relistEvery?: number; lister?: () => Promise<AgentProc[]>; container?: boolean };
  /** ms between pulse readings (server/pulse.ts), 0 for none */
  pulseEvery?: number;
  /** the asks hub's timings, shrunk by tests */
  asks?: { closedKeep?: number; relistEvery?: number; sweepEvery?: number };
  /** the incubator: tests turn autostart off and pass a speech model and
   *  vault of their own; `stage` is the stage runner's client in place of
   *  CANOPY_STAGE_SOCKET's (null for none), `unisolated` stands in for
   *  CANOPY_INCUBATOR_UNISOLATED=1, and `stageEvery` is how often the
   *  runner is asked whether it answers */
  incubator?: {
    autostart?: boolean;
    transcribe?: Transcriber | null;
    notes?: NoteSink | null;
    ship?: Shipper | null;
    /** where a renovate or extend seed comes from; seedSource unless a test says */
    source?: SeedSource | null;
    stage?: StageClient | null;
    unisolated?: boolean;
    stageEvery?: number;
    /** how long after start a runner that has never answered reads down
     *  rather than unknown, ms */
    stageGrace?: number;
    /** what accepting a piece of retro advice does, in place of the chat or the file */
    accept?: (entry: AdviceEntry) => Promise<AdviceAccepted>;
    /** how often a park is looked at for its day-old retro */
    tickEvery?: number;
    /** why a coordinator's project card cannot start here, in place of the
     *  hub's own answer, or undefined for the hub's: a test turns a backend
     *  that took the card at plan into one that refuses it at start */
    takesProjects?: () => string | null | undefined;
  };
  /** tests can pause the real reviewer callback after async preflight */
  groups?: { reviewerPreflight?: (group: RunGroup) => Promise<void> };
  /** GitHub reads/writes can be replaced while tests retain the real PR hub. */
  prs?: Pick<PrDeps, "gh" | "slugOf" | "tickEvery">;
  /** the runner's driver per harness; tests swap in a stand-in agent */
  /** `quietWait` shortens how long a stage run's or check's end waits for
   *  the stage runner to call its seed quiet, for tests */
  /** `namer` gives a run its name in place of the user's `claude` (FR-073);
   *  under `bun test` no namer runs unless a test passes one */
  runner?: { driver?: (harness: Harness) => RunDriver; quietWait?: number; namer?: (text: string) => Promise<string | null> };
  /** the coordinator's runner: `client` in place of CANOPY_COORD_SOCKET's
   *  (null for none), how often it is asked whether it answers, and `port`
   *  in place of CANOPY_COORD_PORT's (0 for any free one) */
  coordinator?: { client?: StageClient | null; every?: number; port?: number };
  /** where the caller check's lines go (the first sign-in code, the
   *  would-refuse lines): stdout, or nowhere under `bun test` unless a test
   *  passes its own */
  callersLog?: (line: string) => void;
}): Promise<{
  port: number;
  coordPort: number | null;
  endTerm: (id: string, opts?: { keep?: true }) => Promise<boolean>;
  sweepShell: (id: string, seen?: number) => Promise<"ended" | "in use" | "unkept">;
  stop: () => Promise<void>;
}> {
  // Keep original sources before any await or startup environment stripping.
  const retainedSecrets = Object.entries(process.env).flatMap(([name, value]) => {
    if (!value || !(name.startsWith("CANOPY_") || PRIVATE_ENV.some((n) => n === name))) return [];
    const original = { name, value };
    const trimmed = name.startsWith(TRIGGER_ENV_PREFIX) ? value.trim() : value;
    return trimmed && trimmed !== value ? [original, { name, value: trimmed }] : [original];
  });
  // what the sweep counts a shell's idle from at the latest: keystrokes
  // before it were held in memory and are gone
  const serverStart = Date.now();
  const cfg = await loadConfig();
  const root = await realpath(opts.root);
  // canopy's git in a seed goes through the guard (seedgit.ts)
  setSeedRoots([join(root, SEEDS_DIR)]);
  // and codex trusts no seed, so none of its own .codex/ config is read (codextrust.ts)
  void sweepCodexTrust(process.env["CODEX_HOME"] ?? join(homedir(), ".codex"), join(root, SEEDS_DIR))
    .then((changed) => changed && console.log("canopy: dropped codex's trust in incubator seeds"))
    .catch(() => {});
  const port = opts.port ?? cfg.port;
  const runtime = (src: Source): SourceRuntime => ({
    src: { ...src, repos: 0, scannedAt: 0 },
    watcher: null,
    probed: new Set(),
    scanning: null,
    watchError: null,
  });
  // A stored source that is the launch root again would list every repo
  // twice; the launch root wins and keeps its bare ids.
  const extras = cfg.sources.filter((s) => s.kind !== "local" || s.path !== root);
  // the trees source scans an existing folder, kept trees or none
  mkdirSync(treesRoot(), { recursive: true });
  const fixed = opts.harnesses;
  // one broker address for tailchan and the registry both
  const chanCfg = opts.chan === undefined ? loadChanConfig() : opts.chan;
  // canopy holds no answer token (each browser keeps its own key, which
  // server/asks.ts forwards), but a deploy from before may still set one:
  // it is never read, and kept out of every shell, run and tmux server
  // started from here all the same (`exec` and `termEnv` pass the live env).
  delete process.env["CANOPY_TAILCHAN_ANSWER_TOKEN"];
  // A canopy started from a canopy shell carries that shell's own names
  // (CANOPY_TERM, TAILCHAN_AS and the rest), which every child would
  // otherwise inherit through `{...process.env}`.
  for (const k of INHERITED_ENV) delete process.env[k];
  const scanOff = process.env["CANOPY_AGENT_SCAN"] === "0" || process.env["NODE_ENV"] === "test";
  // Which harnesses a start may use: fixed by a test, else this process's
  // PATH together with what the user's login shell finds (an rc file's
  // PATH, an nvm install, an alias), which is where a canopy shell and the
  // agent opener type the agent in. Under `bun test` the login shell is
  // left alone: a test's backend is the PATH it runs with.
  const login = fixed || process.env["NODE_ENV"] === "test" ? null : new LoginHarnesses();
  const harnesses = fixed ? () => [...fixed] : login ? () => login.list() : availableHarnesses;
  const harnessMissing = fixed
    ? async (h: Harness) => !fixed.includes(h)
    : login
      ? (h: Harness) => login.missing(h)
      : async (h: Harness) => !availableHarnesses().includes(h);
  // Stages fail closed. With CANOPY_STAGE_SOCKET set, a stage runs only
  // through the stage runner, and waits while it is away. Without it, a
  // stage runs here only under CANOPY_INCUBATOR_UNISOLATED=1; otherwise no
  // stage starts at all.
  const socket = process.env["CANOPY_STAGE_SOCKET"];
  const stage: StageClient | null = opts.incubator?.stage !== undefined ? opts.incubator.stage : socket ? new StageClient(socket) : null;
  const unisolated = opts.incubator?.unisolated ?? process.env["CANOPY_INCUBATOR_UNISOLATED"] === "1";
  // The coordinator's runner (FR-010), a second stage runner on its own
  // socket; none, and every coordinate run is refused
  const coordSocket = process.env["CANOPY_COORD_SOCKET"];
  const coord: StageClient | null = opts.coordinator?.client !== undefined ? opts.coordinator.client : coordSocket ? new StageClient(coordSocket) : null;
  // read once: the gate's mode, which a coordinator needs to be enforce, and
  // the port of the coordinator's own listener, where its lane holds
  const callerMode = callersMode();
  const coordListen = opts.coordinator?.port !== undefined ? { port: opts.coordinator.port, error: null } : coordPort();
  /** why the coordinator's listener is not up, null once it is */
  let coordDown: string | null = coordListen.error ?? "the coordinator's listener has not started yet";
  /** no coordinator outside enforce or without its listener; with no
   *  runner set up the runner's own refusal says why */
  const coordRefusal = (): string | null => coordinatorRefusal(callerMode, coord ? coordDown : null);
  /** why the coordinator's runner may not start one though it answers: its
   *  fence is not confirmed, in its own words; null once it is */
  const coordUnfenced = (): string | null => {
    const f = coord?.fenceNow();
    return f?.fenced === true ? null : (f?.reason ?? "the coordinator's runner says nothing of its fence");
  };
  /** Why an answering runner may not start a stage: its fence is not
   *  confirmed (no probe target, the first probe still out, or a probe that
   *  got through), in its own words. Null once its probe timed out. */
  const unfencedWhy = (): string | null => {
    if (!stage || stage.harnessesNow() === null) return null;
    const f = stage.fenceNow();
    return f?.fenced === true ? null : (f?.reason ?? "the stage runner says nothing of its fence: update the stages image");
  };
  /** Why an answering runner can start no stage at all: its hello lists no
   *  harness (neither claude nor codex resolves on its PATH, outside the
   *  stage root and out of the stage user's reach). Null for one that lists
   *  any, or a runner that is not answering. */
  const noHarnessWhy = (): string | null => (stage?.harnessesNow()?.length === 0 ? NO_HARNESS : null);
  /** Whether any stage workflow has a step that runs claude, by the routes
   *  and workflows at startup, after route writes and on each runner hello.
   *  True until read: claude is the default harness. A backend whose stages
   *  all run codex is not held for a claude login it never uses. */
  let claudeStages = true;
  let stageRouteRead = Promise.resolve();
  const readClaudeStages = (): Promise<void> => {
    // A route write waits for its own read even if a hello overlaps it;
    // an older read must never overwrite a newer route's decision.
    stageRouteRead = stageRouteRead.catch(() => {}).then(async () => {
      const c = await loadConfig();
      // any seed's path: the routes that reach a seed reach this one
      const seed = join(root, SEEDS_DIR, "a-seed");
      let any = false;
      for (const name of STAGE_WORKFLOWS) {
        const wf = await incubatorWorkflow(name);
        if (wf?.steps.some((s) => s.body && stepAgentFor(c, seed, s.agent, wf.name).harness === "claude")) any = true;
      }
      claudeStages = any;
    });
    return stageRouteRead;
  };
  /** Why a claude stage cannot run on the login the stages' runner speaks
   *  of, with what to do: its `/login` lapsed (about 30 days after it was
   *  made, used or not) or was never made. Null for a good login, a token,
   *  a runner that says nothing of one, or stages that run no claude. */
  const stageLoginWhy = (): string | null => (claudeStages ? (loginRefusal(stage?.claudeNow() ?? undefined) ?? probeRefusal(stage?.probeNow() ?? undefined)) : null);
  // A dead login holds the queue the way an unconfirmed fence does: a stage
  // started on it would spend its run on "OAuth session expired" and park.
  // Held, the project starts on its own at the first hello that says the
  // login is back.
  const isolation = (): string | null =>
    stage
      ? stage.harnessesNow()
        ? (noHarnessWhy() ?? unfencedWhy() ?? stageLoginWhy())
        : STAGE_AWAY
      : unisolated
        ? null
        : "stages need the stage runner (CANOPY_STAGE_SOCKET), or CANOPY_INCUBATOR_UNISOLATED=1";
  /** a stage's runs and checks: the runner's client while it answers behind
   *  its fence, null while it is away or unfenced (the stage waits),
   *  undefined to run here unisolated */
  const stageFor = (): StageClient | null | undefined =>
    stage ? (stage.harnessesNow() && unfencedWhy() === null ? stage : null) : unisolated ? undefined : null;
  /** what a stage run or check says when `stageFor` gives null: the
   *  runner's absence, or the env to set when no runner is set up */
  const stageAway = (): string => isolation() ?? STAGE_AWAY;
  // On an isolated backend canopy runs no git in a seed: every call goes to
  // the stage runner and runs as the stage user, and while the runner is
  // away or unfenced it waits, never running here instead (amendment 4).
  // Unisolated, seed git runs here behind the guard as before. A stopped
  // server's seeds stay away, so a refresh or a mirror sync still in flight
  // never falls back to git here; the hook answers for this root's seeds
  // alone, so another backend's (a later server's) are its own.
  let stopped = false;
  setSeedGit(
    stage
      ? seedGitThrough(
          () => (stopped ? null : (stageFor() ?? null)),
          () => (stopped ? "canopy is stopping" : stageAway()),
          seedRootsNow,
          (path) => isSeedPath(root, path),
        )
      : null,
  );
  if (process.env["NODE_ENV"] !== "test") {
    console.log(
      stage
        ? `stages: isolated through ${socket ?? "the stage runner"}`
        : unisolated
          ? "stages: not isolated (CANOPY_INCUBATOR_UNISOLATED=1)"
          : "stages: off until the stage runner is set up",
    );
  }
  // the rules an allow said to remember, in the config dir
  const remembered = new RememberedRules();
  // every run is told which backend started it (CANOPY_BACKEND), and codex
  // hears canopy's version in its handshake
  const ledgerOff = process.env["NODE_ENV"] === "test" && !process.env["CANOPY_CONFIG_DIR"];
  const runlog = new DiskRunLogger({ retainedSecrets });
  await runlog.refresh();
  let recordOwner = false;
  let recoveredRunlog = false;
  let runlogFactsReady = false;
  let recoveringRunlog: Promise<void> | null = null;
  const recoverRunlog = async (): Promise<void> => {
    if (ledgerOff || !recordOwner || stopped) throw new HttpError(503, "kept transcripts are unavailable on this backend");
    let privacy: ReturnType<DiskRunLogger["currentSecrets"]>;
    try { privacy = runlog.currentSecrets(); } catch { throw new HttpError(503, "current transcript secrets are unavailable"); }
    if (recoveredRunlog) return;
    recoveringRunlog ??= closeOpen(runsDir(), (id) => {
      const rec = state.landing.record(id);
      return rec ? { verb: rec.verb, note: rec.note, ...(rec.session ? { session: rec.session } : {}), branch: { name: rec.branch, target: rec.target, base: rec.base, dir: rec.dir, state: "stopped", origin: rec.id } } : undefined;
    }, privacy).then(() => { recoveredRunlog = true; }).finally(() => { recoveringRunlog = null; });
    await recoveringRunlog;
  };
  const readyRunlog = async (): Promise<void> => {
    if (!runlogFactsReady) throw new HttpError(503, "kept transcripts await record adoption");
    await recoverRunlog();
  };
  const ownedLog: RunLogger = { open: (...args) => {
    if (!recordOwner || stopped) return null;
    if (!recoveredRunlog) { args[3]("current transcript secrets are unavailable"); return null; }
    return runlog.open(...args);
  } };
  const runNamer = opts.runner?.namer ?? (process.env["NODE_ENV"] === "test" || process.env["CANOPY_RUN_NAMES"] === "0" ? null : makeNamer());
  const runnerOpts = {
    ...(!ledgerOff ? { log: ownedLog } : {}),
    remembered: () => remembered.list(),
    backend: selfName(cfg.self, hostname()),
    version: readPkg().version ?? "0",
    // a seed's runs are an incubator stage's: no GitHub login of canopy's
    stage: (repo: Repo) => isSeedPath(root, repo.path),
    stageExec: stageFor,
    stageAway,
    // the coordinator's runner is the second stage client: a coordinate run
    // starts only while it answers behind its fence, never unisolated
    // and only under enforce, whatever path a coordinate run came by
    coordExec: (): StageClient | null =>
      coord && coordRefusal() === null && coord.harnessesNow() && coordUnfenced() === null ? coord : null,
    coordAway: () =>
      !coord
        ? COORD_REFUSAL
        : (coordRefusal() ??
          (coord.harnessesNow() ? (coordUnfenced() ?? STAGE_AWAY) : "the isolated coordinator runner is not answering")),
    ...(opts.runner?.driver ? { driver: opts.runner.driver } : {}),
    ...(opts.runner?.quietWait !== undefined ? { quietWait: opts.runner.quietWait } : {}),
    // run names (FR-073): the user's own `claude`, off with CANOPY_RUN_NAMES=0
    ...(runNamer ? { namer: runNamer } : {}),
    // the capacity governor (FR-036); the hub exists by the first start
    may: (harness: Harness, priority: Priority) => state.capacity.may(harness, priority),
    // the workflow a run starting in a checkout is told it shares it with
    workflow: (repoId: string) => state.flows.activeFor(repoId)?.verb,
  };
  /** seeds with a check running, by the seed's path */
  const seedChecks = new Map<string, number>();
  /** checks whose seed the stage runner still calls busy, let go on stop */
  const checkHolds = new Set<QuietHold>();
  const runner = new Runner({
    onChange: (run) => {
      broadcast(state, { type: "run", run });
      state.costs.onRun(run);
      state.capacity.onRun(run);
      state.flows.onRun(run);
      state.chan.onRun(run);
      state.ranger.onRun(run.id, isRunActive(run));
      state.landing.onRun(run);
      state.groups.onRun(run);
      state.collisions.onRun(run);
      state.prs.onRun(run);
      state.triggers.onRun(run);
      state.coordinator.onRun(run);
      state.work.onRun(run);
      state.repoHealth.onRun(run);
      recountAwake(state);
      // a coordinator's token and folder live exactly as long as its run
      if (run.action === "coordinate" && !isRunActive(run)) {
        state.callers.dropRun(run.id).catch(() => {});
        void dropCoordFolder(run.id);
        // a top goal's files outlive it for its cards, so they go with it
        // only when it failed before it planned one: a start the runner
        // refused after the run existed leaves no card to read them
        const seeds = coordSeeds();
        if (seeds && run.status === "failed" && isGoalAnchor(run.repoId) && !run.tasks?.length) void dropGoalFiles(seeds, run.id);
      }
      // so does a run's, and its mcp.json with it (FR-038), and a loadout
      // run's settings file and mcp.json (FR-065)
      if ((run.canopyTools || run.equip) && !isRunActive(run)) void dropRunTools(state, run.id);
    },
    // the harness's own count of the plan's windows is this backend's
    // capacity reading (FR-036); a run on a named provider is not on the plan
    onHeard: (run, heard) => {
      const provider = run.agentSettings?.provider;
      if (!provider || provider === "default") state.capacity.onHeard(run.harness, heard);
    },
    onGone: (id) => {
      broadcast(state, { type: "run-gone", id });
      recountAwake(state);
      state.chan.forget(id);
      void dropRunTools(state, id);
      void dropCoordFolder(id);
    },
    // Re-read status directly rather than waiting on the watcher's
    // debounce: the card and the run's outcome should agree at once.
    status: (repoId) => freshStatus(state, repoId),
    // a branch run reads its worktree: commits ahead of its target and clean is ready
    branchState: (run) => LandingHub.branchState(run),
  }, runnerOpts);
  // set once this server holds the flows folder (after the bind); without it
  // no record is written or removed
  let flowFiles: FlowFiles | null = null;
  const flows = new Flows(runner, {
    onChange: (flow) => {
      broadcast(state, { type: "flow", flow });
      state.capacity.touch();
      state.groups.recheck(flow.repoId);
      state.chan.onFlow(flow);
      state.incubator.onFlow(flow);
      state.triggers.onFlow(flow);
      state.coordinator.onFlow(flow);
      // a card flow's files live until it ends for good; a stopped one may be picked up
      if (flow.equip && (flow.status === "done" || flow.status === "failed")) void dropFlowTools(flow.id);
    },
    onGone: (id) => {
      broadcast(state, { type: "flow-gone", id });
      state.chan.forget(id);
      void dropFlowTools(id);
    },
    stepExtras: flowStepExtras,
    onFleet: (fleet) => {
      broadcast(state, { type: "fleet", fleet });
      state.chan.onFleet(fleet);
    },
    onFleetGone: (id) => {
      broadcast(state, { type: "fleet-gone", id });
      state.chan.forget(id);
    },
    // a seed's check starts without canopy's GitHub login, like its runs
    checkTools: (repo, line) => (line === GATES_CHECK ? gateTools(repo.path) : null),
    check: async (repo, line, signal, timeoutMs) => {
      // @gates becomes the repo's gates as a script, then runs like any other line
      let command = line;
      if (command === GATES_CHECK) {
        const script = await gatesCheck(repo.path);
        if (typeof script !== "string") return script;
        command = script;
      }
      // @name is a built-in canopy runs itself over readSeed, never a shell line
      if (isBuiltinCheck(command)) return builtinCheck(command, repo.path, { pick: (p) => state.incubator.inc.wouldRefuse(repo.path, p) });
      if (!isSeedPath(root, repo.path)) return runCheck(repo, command, false, undefined, undefined, signal, timeoutMs);
      // canopy runs no git in any seed while a check runs in one (seedgit.ts),
      // nor after it while the stage runner still says something runs there
      seedChecks.set(repo.path, (seedChecks.get(repo.path) ?? 0) + 1);
      const drop = (): void => {
        const n = (seedChecks.get(repo.path) ?? 1) - 1;
        if (n > 0) seedChecks.set(repo.path, n);
        else seedChecks.delete(repo.path);
      };
      const client = stageFor();
      let held = false;
      try {
        const result = await runCheck(repo, command, true, client, stageAway(), signal, timeoutMs);
        if (client) {
          const hold = holdQuiet(client, repo.path, runnerOpts.quietWait ?? QUIET_WAIT, "check");
          checkHolds.add(hold);
          held = true;
          void hold.released.then(() => {
            checkHolds.delete(hold);
            drop();
          });
          await hold.settled;
        }
        return result;
      } finally {
        if (!held) drop();
      }
    },
    evaluator: hasGatewayKey() ? jev : null,
    judge: hasGatewayKey() ? jevJudge : null,
    // a seed's answers.md is canopy's record, built at the gate from its own
    // store; the seed's copy is a summary any stage could have written over
    evidence: async (repo, paths) => {
      const files = await readEvidence(repo.path, paths);
      if (!isSeedPath(root, repo.path) || !paths.includes(ANSWERS_FILE)) return files;
      return withStoredAnswers(files, (await state.incubator.inc.answersEvidence(repo.path)) ?? null);
    },
    save: (rec) => flowFiles?.save(rec),
    forget: (id) => flowFiles?.forget(id),
    branchState: (b) => LandingHub.stateOf(b),
    // the last step's run carries the session a "fix it" resumes
    onBranchEnd: (flow, runId, releasedRun) => {
      const run = (runId ? runner.get(runId) : undefined) ?? releasedRun;
      if (!run || !flow.branch) {
        console.error(`flows: ${flow.id} ended on ${flow.branch?.name ?? "no branch"} with no run to hand the branch over by`);
        return;
      }
      state.landing.handOver({ ...run, branch: flow.branch });
    },
    // a step's run ends on its result, while its process may still be going;
    // a seed's gate reads status once that process is gone and the seed quiet
    status: async (repoId) => {
      const repo = state.result.repos.find((r) => r.id === repoId);
      if (repo && isSeedPath(root, repo.path)) await runner.whenQuiet(repo.path);
      return freshStatus(state, repoId);
    },
    fingerprint: async (repo) => {
      try {
        // Fingerprints are optional evidence, not the final outcome. A lingering
        // stage makes this read unknown; the outcome hook still waits for quiet.
        if (isSeedPath(root, repo.path) && seedBusy(repo.path)) return null;
        return statusFingerprint(await getStatus(repo.path));
      } catch { return null; }
    },
  });
  const launcher = new Launcher({
    onJob: (job) => broadcast(state, { type: "job", job }),
    onJobGone: (id) => broadcast(state, { type: "job-gone", id }),
    onBuilds: (repoId, what, build) => broadcast(state, { type: "builds", repoId, what, build }),
  });
  const vault = vaultConfig();
  const speech = transcribeConfig();
  const transcribe = opts.incubator?.transcribe !== undefined ? opts.incubator.transcribe : transcriber(speech);
  // the incubator's memos write their own ledger rows, with the length the
  // speech model heard; the field's mic writes its row in its route
  const heard = opts.incubator?.transcribe !== undefined ? null : hearer(speech);
  const memos: Transcriber | null = heard
    ? async (data, name, type) => {
        const h = await heard(data, name, type);
        if (speech) {
          recordCost({ at: Date.now(), service: "speech", provider: hostOf(speech.url), model: speech.model, repo: null, repoName: null, run: null, label: "voice memo", session: null, usd: null, tokens: null, seconds: saneSeconds(h.seconds) });
        }
        return h.text;
      }
    : transcribe;
  const voice = opts.voice !== undefined ? opts.voice : voiceMinter(voiceConfig());
  const live = opts.live !== undefined ? opts.live : liveOpener(liveConfig());
  const ship = shipConfig(process.env, runnerOpts.backend);
  // The configs hold what they read; the env keeps neither secret, so no
  // shell, run or tmux server started from here inherits them (`exec` and
  // `termEnv` pass the live env). /proc/<pid>/environ still shows the
  // values canopy was started with, which deletion cannot reach.
  for (const k of SECRET_ENV) delete process.env[k];
  // the trigger rules' secrets, the same way: the hub holds them, the env does not
  const triggerSecrets = takeTriggerSecrets(process.env);
  if (process.env["NODE_ENV"] !== "test") {
    if (!vault) console.error("incubator: no CANOPY_VAULT_TOKEN, so no vault notes");
    if (!speech) console.error("incubator: no CANOPY_TRANSCRIBE_URL, so voice memos stay untranscribed and the fields' mics stay off");
    if (!ship.vercelToken) console.error("incubator: no VERCEL_TOKEN, so a built project parks before its deploy");
    if (!ship.firebaseToken) console.error("incubator: no FIREBASE_TOKEN, so a vercel+firebase project parks before its deploy");
    if (!voice && !live) console.error("voice: no CANOPY_VOICE_KEY or CANOPY_LIVE_KEY, so the mic stays off");
  }
  // one store, stamped with the realpath'd root, for the incubator and for
  // what a server without the flows lock lists
  const sproutStore = incubatorDir();
  const sprouts = new SproutFiles(root, sproutStore);
  // the improvements list retros fold into, and the page hears of each change
  const adviceFiles = new AdviceFiles(undefined, (advice) => broadcast(state, { type: "advice", advice }));
  const health = new HealthHub({
    broadcast: (ev) => broadcast(state, ev),
    onGaveUp: (c) => state.chan.onHealthGaveUp(c),
    // the checks' records over a restart; a test server with no config dir
    // of its own must not write the real one
    ...(ledgerOff ? {} : { records: new HealthRecords() }),
  });
  const callers = new CallerBook();
  // a test server that never pointed CANOPY_CONFIG_DIR at a scratch folder
  // must not write the real ledger
  const recordCost = (e: CostEntry): void => {
    if (ledgerOff) return;
    appendCost(e).catch((err: unknown) => console.error(`costs: could not write the ledger: ${err instanceof Error ? err.message : String(err)}`));
  };
  const capacity = new CapacityHub({
    broadcast: (event) => broadcast(state, event),
    ledger: (since) => (ledgerOff ? Promise.resolve([]) : readCosts(since)),
    config: loadConfig,
    file: capacityFile(),
    reader: null,
    ...(process.env["NODE_ENV"] === "test"
      ? {}
      : {
          cliReaders: {
            claude: claudeStatusUsageReader(),
            codex: codexUsageReader(),
            antigravity: antigravityUsageReader(),
          },
          watchFiles: {
            claude: claudeRateLimitsFile(),
          },
        }),
    held: () => heldStarts(state),
    wake: () => wakeForCapacity(state),
    saveSettings: setCapacitySettings,
    release: (id) => releaseHeld(state, id),
  });
  // the Library itself is built after the state, so its rebuild is reached through this
  let refreshLibrary: () => Promise<void> = async () => {};
  const state: ServerState = {
    root,
    runlog, readyRunlog,
    agentLine: opts.agentLine ?? (async (_repo, agent, env) => agentLine(agent, undefined, env)),
    harnesses,
    harnessMissing,
    voice,
    live,
    dictate: transcribe,
    // a speech model handed in (a test's) has no url to name it by
    speech: speech ? { provider: hostOf(speech.url), model: speech.model } : transcribe ? { provider: "speech", model: "transcribe" } : null,
    costs: new RunCosts(
      (e) => recordCost(e),
      (id) => {
        const repo = state.result.repos.find((r) => r.id === id);
        return repo ? { path: repo.path, name: repo.name } : null;
      },
      // a resumed session's rows from the last 90 days; older ones are let go
      async (session) => (ledgerOff ? null : sessionSeen(await readCosts(sinceDays(90, Date.now())), session)),
    ),
    recordCost,
    about: {
      ...readBuild(),
      startedAt: Date.now(),
      bun: Bun.version,
      platform: process.platform,
      arch: arch(),
      hostname: hostname(),
      root,
      homepage: readPkg().homepage ?? null,
      // read at each /api/about: a runner set up that has answered a hello,
      // under enforce, with the coordinator's listener up
      get coordinator(): boolean {
        return coord !== null && coordRefusal() === null && coord.harnessesNow() !== null;
      },
    },
    coordRefusal,
    // the kept worktrees' folder scans as a source of its own (FR-051)
    sources: [runtime(launchSource(root)), ...extras.map((s) => runtime({ ...s, launch: false })), runtime(treesSource())],
    result: { root, sources: [], repos: [], scannedAt: 0, backend: backendCaps(harnesses()) },
    ignore: [...DEFAULT_IGNORE, ...cfg.ignore],
    access: new Map(),
    clients: new Set(),
    streams: new Map(),
    streamCallers: new Map(),
    helpers: new Map(),
    gateway: await defaultGateway(),
    timers: new Map(),
    history: new Map(),
    historyPending: new Map(),
    terms: new Map(),
    tmux: tmuxBase(),
    runner,
    remembered,
    flows,
    launcher,
    health,
    capacity,
    repoHealth: new RepoHealth({
      hub: health,
      repos: () => state.result.repos,
      own: (repo) => ownRepo(state, repo),
      seed: (repo) => isSeedPath(root, repo.path),
      config: loadConfig,
      taskStatus: async (repo, name) => (await state.tasks.tasksOf(repo, false)).tasks.find((t) => t.name === name),
      restartTask: async (repo, name) => void (await state.tasks.act(repo, "restart", name)),
      every: 60_000,
    }),
    chan: new ChanHub(chanCfg, {
      broadcast: (ev) => broadcast(state, ev),
      onStream: (up) => state.health.report("canopy:tailchan", streamResult(up)),
      repoName: (id) => state.result.repos.find((r) => r.id === id)?.name ?? id,
      isFlowRun: (runId) => state.flows.list().some((f) => f.steps.some((st) => st.runId === runId)),
      isSproutFlow: (flow) => state.incubator.speaksFor(flow),
    }),
    tasks: new TaskHub({
      tmux: tmuxBase(),
      repos: () => state.result.repos,
      own: (repo) => ownRepo(state, repo),
      viewers: (id) => {
        const t = state.terms.get(id);
        return t ? termInfo(state, t).viewers : [];
      },
      hold: (info) => {
        if (!state.terms.has(info.id)) state.terms.set(info.id, { info, pty: null, sockets: new Set() });
      },
      broadcast: (ev) => broadcast(state, ev),
      gaveUp: (repo, task) => state.chan.onTaskGaveUp(repo, task),
      ports: { hold: (owner, key, count) => state.trees.hold(owner, key, count), release: (owner) => state.trees.release(owner), seed: (owner, ports) => state.trees.seed(owner, ports) },
      keptPort: (dir) => state.trees.treeAt(dir)?.port ?? null,
      treeOf: (repo, id) => runTreeOf(state, repo, id),
      listening: () => listeningPorts(),
      ended: (repoId, text) => console.log(`tasks: ${repoId}: ${text}`),
      compose: { ...realCompose(), ownStack: (repo) => isCanopyStack(repo, join(import.meta.dir, "../..")) },
      ...(opts.tasks ? { timings: opts.tasks } : {}),
    }),
    ranger: new RangerHub({
      tmux: opts.ranger?.tmux !== undefined ? opts.ranger.tmux : (() => {
        const base = tmuxBase();
        return base ? realTmux(base) : null;
      })(),
      root,
      backend: () => state.backendName,
      harnessShare: async () => harnessSlot(harnessWeeks((await loadHistory(state)).value, cardsOf(state.result.repos)), HARNESS_SHARE_MAX),
      // what any canopy shell gets, less CANOPY_REPO: it is in no repo
      env: (term) => {
        dropTermToken(state, term);
        return {
          CANOPY_TERM: term,
          CANOPY_TOKEN: state.callers.mint("ranger", { label: "ranger", term }).token,
          CANOPY_BACKEND: state.backendName,
          ...(state.apiUrl ? { CANOPY_API: state.apiUrl } : {}),
          // the host's local time for its claude, as sessionEnv gives a shell
          ...(process.env["TZ"] ? { TZ: process.env["TZ"] } : {}),
        };
      },
      shell: userShell(),
      hasClaude: () => state.harnesses().includes("claude"),
      settings: async (profile) => agentFor(await loadConfig(), root, "shell", profile ? { profile } : undefined),
      cards: () => state.registry.list(),
      broker: () => state.chan.cfg !== null,
      send: (handle, text) => state.chan.dm(handle, text),
      gaveUp: (text) => state.chan.onRangerGaveUp(text),
      run: (id) => {
        const run = state.runner.get(id);
        return run ? { status: run.status, repo: state.result.repos.find((r) => r.id === run.repoId)?.name ?? run.repoId, active: isRunActive(run) } : undefined;
      },
      viewers: (id) => {
        const t = state.terms.get(id);
        return t ? termInfo(state, t).viewers : [];
      },
      lastInput: (id) => state.terms.get(id)?.lastInput,
      hold: (info) => {
        const t = state.terms.get(info.id);
        if (t) t.info = { ...info, ...(t.info.restoredAt ? { restoredAt: t.info.restoredAt } : {}) };
        else state.terms.set(info.id, { info, pty: null, sockets: new Set() });
      },
      drop: (id) => {
        if (state.terms.get(id)?.info.ranger) {
          state.terms.delete(id);
          dropTermToken(state, id);
        }
      },
      broadcast: (ev) => {
        broadcast(state, ev);
        if (ev.type === "ranger") state.health.report("canopy:ranger", rangerResult(ev.ranger));
      },
      ...(opts.ranger?.timings ? { timings: opts.ranger.timings } : {}),
    }),
    pulls: new Map(),
    archived: new Set(cfg.archived),
    favorites: new Set(cfg.favorites),
    harness: new Set(cfg.harness ?? []),
    own: new Map(),
    // Seeded from settings at startup, not []: fetchLocal can run before
    // the first peer pass does (refreshActivity fetches, then peers), and
    // an empty seed would have it treat every existing peer remote as the
    // user's own for that one pass, fetching and reading tips off it,
    // before the pass corrects it and clears own again.
    peerNamesSeen: (await peerSettings()).peers,
    peerStates: new Map(),
    peerSeen: [],
    divergedSeen: new Map(),
    inited: new Set(),
    peering: null,
    moving: new Map(),
    moveLoads: new Map(),
    pendingPass: null,
    mirrors: new SeedMirrors(root),
    seedsStayHome: stage !== null,
    activity: null,
    kept: [],
    keeping: null,
    preview: null,
    // armed by start() below, outside tests: a test server holds nothing
    awake: new Awake(cfg.awake, { onChange: (awake) => broadcast(state, { type: "awake", awake }) }),
    registry: new RegistryHub(chanCfg, {
      broadcast: (ev) => {
        broadcast(state, ev);
        if (ev.type === "registry") {
          recountAwake(state);
          state.pulse.nudge();
        }
      },
      onStream: (up) => state.health.report("canopy:registry", streamResult(up)),
      repos: () => state.result.repos,
      scanEvery: opts.registry?.scanEvery ?? (scanOff ? 0 : SCAN_EVERY),
      ...(opts.registry?.relistEvery !== undefined ? { relistEvery: opts.registry.relistEvery } : {}),
      ...(opts.registry?.lister ? { lister: opts.registry.lister } : {}),
      ...(opts.registry?.container !== undefined ? { container: opts.registry.container } : {}),
    }),
    pulse: new PulseHub({
      cards: () => state.registry.list(),
      own: (c, cards) => ownCard(c, state.backendName, hostname(), cards),
      read: (harness, session, cwd) => readActivity(harness, session, cwd),
      broadcast: (ev) => broadcast(state, ev),
      // off under `bun test` unless a test asks: a stand-in broker's cards name no transcript here
      every: opts.pulseEvery ?? (process.env["NODE_ENV"] === "test" ? 0 : PULSE_EVERY),
    }),
    asks: new AskHub(chanCfg, {
      broadcast: (ev) => broadcast(state, ev),
      onStream: (up) => {
        state.health.report("canopy:asks", streamResult(up));
        // the open list is read again on a reconnect: that is no news
        if (up) state.push.reseed();
      },
      deviceName: (client) => deviceNameOf(state, client),
      remember: (ask, rule) => rememberForAsk(state, ask, rule),
      ...opts.asks,
    }),
    push: new PushHub({
      dir: join(configDir(), "push"),
      subject: cfg.push.subject,
      backend: selfName(cfg.self, hostname()),
      snapshot: () => {
        const landing = state.landing.info();
        return {
          asks: state.asks.list(),
          runs: state.runner.list(),
          flows: state.flows.list(),
          landing: landing.entries,
          notices: landing.notices ?? [],
          prs: state.prs.info(),
          triggers: state.triggers.list(),
          ranger: state.ranger.info(),
          nameOf: (id) => state.result.repos.find((r) => r.id === id)?.name ?? "",
        };
      },
      streams: () => state.streams.size,
      onHealth: (r) => state.health.report(PUSH_CHECK, r),
      // quiet under `bun test`: every test server makes its own key pair, and
      // the line landed between the reporter's ticks; the health check still
      // carries a push error
      log: (line) => process.env["NODE_ENV"] !== "test" && console.error(`canopy: ${line}`),
    }),
    refreshStageRouting: async () => {
      if (!stage) return;
      await readClaudeStages().catch((e: unknown) => {
        claudeStages = true;
        console.error("canopy: could not read which stages run claude", e);
      });
      state.incubator.inc.pump();
      tellStages();
    },
    incubator: new IncubatorHub(
      new Incubator({
        root,
        store: sprouts,
        seeds: seedOps(runnerOpts.backend, (path) => syncMirror(state, path)),
        flows: {
          // the same checks a flow started from a repo's menu passes
          start: async (repo, wf, note) => {
            const c = await loadConfig();
            const refused = stepProfileRefusal(c, wf);
            if (refused) throw new Error(refused);
            await needStepHarnesses(state, c, wf, [repo.path]);
            return state.flows.start(repo, wf, note, (profile) => stageAgent(stepAgentFor(c, repo.path, profile, wf.name)));
          },
          get: (id) => state.flows.get(id),
          resume: (id, choice) => state.flows.resume(id, choice),
          stop: (id) => state.flows.stop(id),
        },
        // the bundled and the user's own only: a seed's .canopy/workflows never replaces a stage
        workflow: incubatorWorkflow,
        rescan: async () => {
          const rt = state.sources.find((s) => s.src.id === LAUNCH_SOURCE);
          if (!rt) return;
          // a scan already under way may have walked past the new seed
          if (rt.scanning) await rt.scanning;
          await scanOne(state, rt, scanOpts(state, await loadConfig()));
          broadcast(state, { type: "scan", result: state.result });
        },
        repo: (id) => state.result.repos.find((r) => r.id === id),
        transcribe: memos,
        notes: opts.incubator?.notes !== undefined ? opts.incubator.notes : vaultNotes(vault),
        ship: opts.incubator?.ship !== undefined ? opts.incubator.ship : shipper(ship),
        // a renovate or extend seed is rebuilt in this process; the mirror syncs after, as for a commit
        source:
          opts.incubator?.source !== undefined
            ? opts.incubator.source
            : seedSource({
                repos: () => state.result.repos,
                self: runnerOpts.backend,
                committed: (path) => syncMirror(state, path),
                owners: async () => (await loadConfig()).extendOwners,
              }),
        advice: adviceFiles,
        // through the runner, a stage's claude signs in with the stages' own login: its refusal names that fix
        ...(stage ? { failHint: (error: string) => loginRefusedHint(error) } : {}),
        // a coordinator's project card follows its sprout; the guard is
        // there since the coordinator's hub is built after the incubator here
        onChange: (sprout) => {
          broadcast(state, { type: "incubator", sprout });
          state.chan.onSprout(sprout);
          state.coordinator?.onSprout(sprout);
        },
        onGone: (id) => {
          broadcast(state, { type: "incubator-gone", id });
          state.chan.forget(id);
          state.coordinator?.onSproutGone(id);
        },
        // CANOPY_INCUBATOR_AUTOSTART=0 holds every sprout queued: a scratch
        // server for a UI check, or a pause while something is wrong
        autostart: opts.incubator?.autostart ?? process.env["CANOPY_INCUBATOR_AUTOSTART"] !== "0",
        isolation,
        // a stage starts only once the runner answers behind its fence
        shell: stage !== null,
        onWaiting: () => tellStages(),
      }),
      () => sprouts.list(),
      () => stagesNow(),
      { files: adviceFiles, accept: (entry) => (opts.incubator?.accept ?? ((e) => acceptAdvice(state, e)))(entry) },
      opts.incubator?.takesProjects,
    ),
    layouts: new ScreenLayouts(),
    backendName: selfName(cfg.self, hostname()),
    branchStarts: new Map(),
    branchStarting: new Set(),
    groups: new GroupHub({
      broadcast: ev => broadcast(state, ev),
      publish: ev => {
        broadcast(state, ev);
        // a group's change never passes the landing hub's broadcast, and a card waits on it
        state.coordinator.recheck();
      },
      repo: id => state.result.repos.find(repo => repo.id === id),
      run: id => state.runner.get(id),
      // the reviewer is one more run in the checkout, beside the runs and
      // the workflow going there (FR-073), so only a checkout with no room
      // for it makes the review wait
      activeFor: id => {
        const repo = state.result.repos.find(r => r.id === id);
        return repo && state.runner.checkoutRefusal(repo) ? state.runner.activeFor(id) : undefined;
      },
      dryGates: id => state.landing.dryGates(id),
      landingInfo: () => state.landing.info(),
      dropMember: (id, why) => state.landing.drop(id, why),
      openPr: id => state.prs.open(id),
      land: id => state.landing.land(id),
      stopReviewer: async id => { await state.runner.stopAndWait(id); state.runner.dismiss(id); },
      startReviewer: async (group, prompt, current) => {
        const repo = state.result.repos.find(repo => repo.id === group.repoId);
        if (!repo) throw new HttpError(404, "the group repo is no longer scanned");
        const agent = { ...agentFor(await loadConfig(), repo.path, "flow"), yolo: false, extra: "" };
        await needHarness(state, agent.harness, repo.path);
        await opts.groups?.reviewerPreflight?.(group);
        if (!current()) return null;
        return state.runner.start(repo, "compare", { ...ACTIONS.compare, message: prompt }, group.note, agent, undefined, undefined, undefined, { group: group.id, priority: "low" });
      },
    }),
    landing: new LandingHub({
      treeRemoved: (path) => state.warm.poke(path),
      stopTree: (dir) => state.tasks.endTree(dir),
      treeBusy: (dir) => state.tasks.busy(dir),
      sidesIn: (dir) => state.runner.sidesIn(dir),
      judge: hasGatewayKey() ? jevScenario : null,
      broadcast: (ev) => {
        broadcast(state, ev.type === "landing" ? { ...ev, landing: { ...ev.landing, groups: state.groups.info() } } : ev);
        if (ev.type === "landing") state.groups.onLanding(ev.landing);
        if (ev.type === "landing") state.triggers.onLanding(ev.landing.notices ?? [], ev.landing.entries);
        if (ev.type === "landing") state.coordinator.recheck();
        if (ev.type === "landing") state.work.recheck();
        if (ev.type === "landing") state.collisions.onLanding(ev.landing);
        if (ev.type === "landing") state.capacity.touch();
      },
      repo: (id) => state.result.repos.find((r) => r.id === id),
      repoByPath: (path) => repoAtPath(state.result.repos, path),
      check: (cwd, line) => runGate(cwd, line),
      // never a second writer on the branch: a double tap's second "fix it"
      // finds the first starting, as a second follow-up does
      startFix: (rec, entry, how) => {
        if (branchBusy(state, rec.id)) throw new HttpError(409, BRANCH_BUSY);
        return startingOn(state, rec.id, () => startFixRun(state, rec, entry, how));
      },
      work: {
        note: (id, text) => state.work.note(id, text),
        close: (id, end, text) => state.work.close(id, end, text),
        link: (id, ref) => state.work.link(id, ref),
      },
      scenario: runScenario,
      // a run the stall watchdog is resuming counts as going, so its
      // branch is not sorted into the queue between the stop and the
      // resume, and so does one whose branch a follow-up is starting on
      runActive: (id) => runGoing(state, id),
      openPr: (id) => state.prs.open(id),
      dropped: (id) => state.prs.forgetBranch(id),
      prHeld: (id) => state.prs.holds(id),
      groupBulkEligible: rec => state.groups.canBulkLand(rec),
      collisions: () => state.collisions.list(),
      working: (repoId) => state.collisions.working(repoId),
    }),
    warm: new WarmPool({
      repos: () => state.result.repos.filter((r) => !r.host && r.path.startsWith("/")),
      want: async (path) => warmFor(await loadConfig(), path),
      setWant: (path, n) => setWarm(path, n),
      setup: (dir, line) => runGate(dir, line),
      landing: () => state.landing.info(),
      landingBusy: (path) => state.landing.info().entries.some((e) => e.repoPath === path && (e.state === "rebasing" || e.state === "landing")),
      removeOrphan: (dir, assertOwner) => state.landing.orphan(dir, "remove", assertOwner),
      taskIn: (dir) => state.tasks.taskIn(dir),
      broadcast: (ev) => broadcast(state, ev),
    }),
    trees: new BranchTrees({
      repos: () => state.result.repos,
      gates: (path) => readGates(path),
      setup: (dir, line) => runGate(dir, line),
      listening: async () => (await listeningPorts()).map((l) => l.port),
      shellsIn: (dir) => {
        let count = 0;
        for (const t of state.terms.values()) if (t.info.path === dir && !t.info.task && !t.info.ranger) count++;
        return count;
      },
      stopTree: (dir) => state.tasks.endTree(dir),
      // an agent waiting on its model uses no processor, so an active
      // in-place run in a tree counts as at work there too (FR-067), and so
      // does a workflow on the tree's card between its steps
      working: async (dirs) => {
        const procs = await treesAtWork(dirs).catch(() => new Map<string, string>());
        const runs = runsInTrees(dirs, state.runner.list(), (id) => state.result.repos.find((r) => r.id === id)?.path);
        const flows = dirs.flatMap((dir) => {
          const flow = flowInTree(state, dir);
          return flow ? [[dir, flow] as const] : [];
        });
        return new Map([...procs, ...runs, ...flows]);
      },
      // the same flows and runs, alone: a merge, a remove without force and
      // a clean-up wait for them
      runIn: (dir) => flowInTree(state, dir) ?? runsInTrees([dir], state.runner.list(), (id) => state.result.repos.find((r) => r.id === id)?.path).get(dir),
      broadcast: (ev) => {
        broadcast(state, ev);
        // a tree made, or a merge ended: a card waiting for its tree may go
        if (ev.type === "trees") state.coordinator.onTrees();
      },
    }),
    collisions: new CollisionHub({
      runs: () => state.runner.list(),
      repo: (id) => state.result.repos.find((repo) => repo.id === id),
      landing: () => state.landing.info(),
      note: (id, text) => state.runner.note(id, text),
      say: (id, text) => void state.runner.say(id, text),
      notify: (notice) => state.landing.notice(notice),
      publish: () => state.landing.republish(),
      rememberOverlap: (origin, overlap) => state.landing.rememberOverlap(origin, overlap),
      sayOff: async (path) => (await loadConfig()).agents[path]?.collisionSay === false,
      groupOf: (run) => run.group ?? run.branch?.group,
    }),
    scenarios: new Scenarios({
      root: scenariosRoot(),
      broadcast: (ev) => broadcast(state, ev),
      judge: hasGatewayKey() ? jevScenario : null,
      repo: (id) => state.result.repos.find((r) => r.id === id),
      runDir: (id, repoPath) => {
        const rec = state.landing.record(id);
        return rec && rec.repoPath === repoPath ? rec.dir : undefined;
      },
      run: runScenario,
    }),
    callers,
    callerSockets: new Set(),
    gate: new CallerGate({
      book: callers,
      mode: callerMode,
      log: opts.callersLog ?? (process.env["NODE_ENV"] === "test" ? () => {} : (line) => console.log(line)),
      onPairs: (pending) => broadcastPairs(state, pending),
      // the check is polled; the first refusal is worth a probe at once
      onRefused: () => {
        if (state.gate.refused.count === 1) void state.health.probeNow(CALLERS_CHECK);
      },
      // a caller's rights are its kind's and its person's role's, both (FR-074)
      roleOf: (c) => state.people.roleOf(c),
    }),
    people: new PeopleHub({
      broadcast: (ev) => broadcast(state, ev),
      dropUser: (id) => callers.dropUser(id),
      devices: () => deviceList(state),
      rescoped: (ids) => endStreams(state, callers.list().filter((c) => ids.includes(c.user ?? OWNER_ID)).map((c) => c.id)),
    }),
    prs: new PrHub({
      ...opts.prs,
      stopTree: (dir) => state.tasks.endTree(dir),
      broadcast: (ev) => {
        broadcast(state, ev);
        if (ev.type === "prs") state.groups.onPrs(ev.prs);
        if (ev.type === "prs") state.triggers.onPrs(ev.prs);
        if (ev.type === "prs") state.coordinator.recheck();
        if (ev.type === "prs") state.work.recheck();
        if (ev.type === "prs") state.capacity.touch();
      },
      record: (id) => state.landing.record(id),
      queueHold: (id) => state.landing.queueHold(id),
      markPr: (id, pr) => state.landing.markPr(id, pr),
      forget: (id) => state.landing.forget(id),
      // never a second writer on the branch: the watch holds off while a
      // run or flow works there or is starting, and its own fix marks the
      // branch as starting, so a follow-up checking meanwhile sees it taken
      branchBusy: (id) => branchBusy(state, id),
      startFix: (rec, prompt, label, priority) => startingOn(state, rec.id, () => startBranchFix(state, rec, prompt, label, false, { priority: priority ?? "normal" })),
      // a PR's fix is normal work (FR-036); its harness is the job route's,
      // read at the start, so the hold is asked of Claude Code's window
      hold: (priority) => {
        const decision = state.capacity.may("claude", priority);
        return decision === "go" ? null : holdWords(decision);
      },
      // followed past a watchdog's resume, as runOk is
      limitedRun: (id) => {
        const run = state.runner.get(state.stalls.latest(id));
        return run?.status === "limited" ? (run.limited ?? { at: run.endedAt ?? Date.now(), text: run.error ?? "" }) : null;
      },
      // a fix run the stall watchdog stopped and resumes is followed to the
      // run that resumed it: still going while that starts and runs, and
      // finished as that run finishes; a branch a follow-up is starting on
      // counts as going too
      runActive: (id) => runGoing(state, id),
      // a run a restart took is unknown here, which counts as not finished
      runOk: (id) => state.runner.get(state.stalls.latest(id))?.status === "done",
      report: (r) => state.health.report(PRS_CHECK, r),
      scenarios: { run: runScenario, judge: hasGatewayKey() ? jevScenario : null },
      work: {
        note: (id, text) => state.work.note(id, text),
        close: (id, end, text) => state.work.close(id, end, text),
        link: (id, ref) => state.work.link(id, ref),
      },
    }),
    librarySync: new LibrarySync({
      root,
      dir: libraryStateDir(root),
      settings: async () => {
        const cfg = await loadConfig();
        return { mode: cfg.librarySync, self: cfg.self, backends: cfg.backends };
      },
      write: async (expect, files) => {
        const r = await libraryCall(root, "__sync-write", JSON.stringify({ expect, files }));
        if (r.code === 3) return "changed";
        if (r.code !== 0) throw new Error(`the Library's sync write failed: ${r.stderr.trim() || `exited ${r.code}`}`);
        return "ok";
      },
      refresh: () => refreshLibrary(),
      report: (r) => state.health.report(LIBRARY_SYNC_CHECK, r),
    }),
    sweep: new SweepHub({
      broadcast: (ev) => broadcast(state, ev),
      facts: () => sweepFacts(state, serverStart),
      endShell: async (id, seen) => {
        const how = await sweepShell(state, id, seen);
        return how === "ended" ? "closed" : how === "in use" ? "in use now" : "failed";
      },
      runStatus: (id) => state.runner.get(id)?.status,
      stopChat: (id) => state.runner.stop(id, "by the sweep"),
      dismissRun: (id) => state.runner.dismiss(id),
      // planSweep offers no run with a landing record, but a sibling run of a
      // live branch can come up: only a branch nothing holds loses its tasks
      endRunTasks: async (id) => {
        const branch = state.runner.get(id)?.branch;
        if (!branch || state.landing.info().runs.some((r) => r.id === branch.origin) || state.prs.holds(branch.origin)) return;
        for (const line of await state.tasks.endTree(branch.dir)) if (branch.work) state.work.note(branch.work, line);
      },
      dropKept: async (id) => { await state.readyRunlog(); return dropKept(runsDir(), id); },
      startChat: (c) => startSweptChat(state, c),
      keptSwept: async () => state.kept.filter((k) => k.swept),
      authoredPrs: async () => {
        const r = await exec(["gh", "api", "graphql", "--paginate", "--slurp", "-f", `query=${AUTHORED_QUERY}`], { timeoutMs: 60_000 });
        if (r.code !== 0) throw new Error(`gh api graphql: ${(r.stderr.trim() || r.stdout.trim()).split("\n").pop() ?? `exited ${r.code}`}`);
        return parseAuthoredPulls(JSON.parse(r.stdout));
      },
      prState: (slug, number) => state.prs.readState(slug, number),
      closePr: (pr, comment) => state.prs.closeAuthored(pr.slug, pr.number, comment),
      // the PR watch writes its records only while this server holds the
      // flows lock (adopt and detach), so it answers for the lock; the lock
      // itself is taken after the hubs are built
      holdsFlowsLock: () => state.prs.keeps,
    }),
    triggers: new TriggerHub({
      broadcast: (ev) => {
        broadcast(state, ev);
        state.capacity.touch();
      },
      repo: (ref) => state.result.repos.find((r) => r.id === ref) ?? repoAtPath(state.result.repos, ref),
      repos: () => state.result.repos.filter((r) => !r.host && !r.forge && !isSeedPath(state.root, r.path)),
      workflowProblem: async (name, repo) => {
        try {
          const got = await triggerSpec(name, repo);
          return typeof got === "string" ? got : null;
        } catch (err) {
          return String(err instanceof Error ? err.message : err);
        }
      },
      start: (event, repo, valid, priority) => startTriggerRun(state, event, repo, valid, priority),
      resume: async (event, priority) => {
        // a flow still kept is picked up at the step it stopped in; one the
        // server has let go of leaves its branch to a run, like a branch run's
        const flow = event.flowId ? state.flows.get(event.flowId) : undefined;
        if (flow?.branch && flow.status === "stopped") {
          const refused = flowPickupRefusal(state, flow.id);
          if (refused) throw new TriggerError(refused);
          return { flow: state.flows.pickUp(flow.id) };
        }
        const rec = event.branch ? state.landing.record(event.branch) : undefined;
        if (!rec) throw new HttpError(404, "its branch is gone, so start it again instead");
        // never a second writer on the branch, as a follow-up: not beside a
        // run on it, and not on a PR the PR watch fixes from its comments
        if (branchBusy(state, rec.id)) throw new TriggerError(BRANCH_BUSY);
        if (state.prs.holds(rec.id)) throw new TriggerError(PR_HELD);
        // a resume by hand is interactive; the governor's wake resumes low
        return { run: await startingOn(state, rec.id, () => startBranchFix(state, rec, "Carry on with the task from where you stopped.", "resume", true, { priority: priority ?? "interactive" })) };
      },
      stopRun: (id) => state.runner.stop(id),
      stopFlow: (id) => state.flows.stop(id),
      runKnown: (id) => state.runner.get(id) !== undefined,
      flowKnown: (id) => state.flows.get(id) !== undefined,
      env: (name) => triggerSecrets.get(name),
      listIssues: async (rule, repo) => {
        const forge = await issueForge(state, rule, repo, rule.tokenEnv ? triggerSecrets.get(rule.tokenEnv) : undefined);
        if (forge.kind === "github") {
          const got = await listLabelledIssues(forge.slug, rule.labels, forge.gh);
          if ("error" in got) throw new Error(got.error);
          return got.issues.map(incomingFromIssueView);
        }
        return (await forgejoListIssues(rule.api, forge.slug, rule.labels, forge.token)).map(incomingFromIssueView);
      },
      readIssue: async (rule, repo, inc) => {
        const number = Number(inc.key);
        const forge = await issueForge(state, rule, repo, rule.tokenEnv ? triggerSecrets.get(rule.tokenEnv) : undefined);
        if (forge.kind === "github") {
          const got = await fetchIssue({ number, slug: null, rest: "" }, forge.slug, forge.gh);
          if ("error" in got) throw new Error(got.error);
          return incomingFromIssueView(trustedComments(got.issue));
        }
        return incomingFromIssueView(await forgejoReadIssue(rule.api, forge.slug, number, forge.token));
      },
      reportPoll: (rule, r) => state.health.report(triggerCheckId(rule), r),
      rulesChanged: (names) => {
        const kept = state.health.ids(TRIGGERS_CHECK);
        const wanted = new Set(names.map(triggerCheckId));
        for (const id of kept) if (!wanted.has(id)) state.health.remove(id);
        for (const name of names) {
          const id = triggerCheckId(name);
          if (kept.includes(id)) continue;
          // reported after each of the rule's polls, and by a hook that
          // could not read one of its issues in full; ok until then
          state.health.add({ id, label: `issue polls: ${name}`, scope: { kind: "canopy" }, heal: "self" });
          state.health.report(id, { state: "ok" });
        }
      },
      writeIssue: async (rule, repo, event, write) => {
        const number = Number(event.key);
        const own = rule.tokenEnv ? triggerSecrets.get(rule.tokenEnv) : undefined;
        const forge = await issueForge(state, rule, repo, own);
        if (forge.kind === "github") {
          // gh's login writes, unless the rule names a token of its own
          const gh: GhRun = own ? (args) => exec(["gh", ...args], { cwd: repo.path, timeoutMs: 30_000, env: { GH_TOKEN: own } }) : forge.gh;
          if (write.kind === "comment") await commentIssue(forge.slug, number, write.body, gh);
          else await closeIssue(forge.slug, number, write.comment, gh);
          return;
        }
        if (write.kind === "comment") {
          await forgejoComment(rule.api, forge.slug, number, forge.token, write.body);
          return;
        }
        if (write.comment) await forgejoComment(rule.api, forge.slug, number, forge.token, write.comment);
        await forgejoClose(rule.api, forge.slug, number, forge.token);
      },
      // the landing queue fast-forwards the repo's own target and never
      // pushes, so the close on a landed issue says when the remote still
      // lacks the commit: one fetch of the target, then an ancestry check
      // against what came back; a repo with no remote, or one that cannot
      // be reached, is not claimed either way
      missingFrom: async (repo, target, head) => {
        const remote = await pushRemote(repo.path, target);
        if (!remote) return null;
        if ((await git(repo.path, ["fetch", "--quiet", remote, target], 60_000)).code !== 0) return null;
        return (await git(repo.path, ["merge-base", "--is-ancestor", head, "FETCH_HEAD"])).code === 0 ? null : remote;
      },
      // a message written in a Linear agent session, read by a run on the
      // event's branch; fenced, since anyone in the workspace can write one.
      // Never a second writer on the branch, as a resume: not beside a run
      // on it or starting there, and not on a PR the PR watch fixes
      followUp: async (event, text) => {
        const rec = event.branch ? state.landing.record(event.branch) : undefined;
        if (!rec) throw new HttpError(404, "its branch is gone, so delegate the issue again for a new run");
        if (branchBusy(state, rec.id)) throw new TriggerError(BRANCH_BUSY);
        if (state.prs.holds(rec.id)) throw new TriggerError(PR_HELD);
        const said = text.trim() ? fence("The message from Linear", text.trim()) : "Carry on with the task from where you stopped.";
        return { run: await startingOn(state, rec.id, () => startBranchFix(state, rec, said, "follow-up", true)) };
      },
      ...(process.env["CANOPY_PUBLIC_ORIGIN"] ? { origin: process.env["CANOPY_PUBLIC_ORIGIN"] } : {}),
      work: {
        note: (id, text) => state.work.note(id, text),
        close: (id, end, text) => state.work.close(id, end, text),
        link: (id, ref) => state.work.link(id, ref),
      },
      // the day's line reaches the ranger as a wake does: a DM from canopy's
      // bot to its handle, only while it is on and running
      tellRanger: async (text) => {
        const r = state.ranger.info();
        if (!r.on || r.state !== "running") return false;
        await state.chan.dm(r.handle, text);
        return true;
      },
      // the notes' reminders come due on this clock too (FR-020)
      remind: (now) => state.notes.remind(now),
    }),
    stalls: new StallHub({
      watchdog: (now, after) => state.runner.watchdog(now, after),
      ended: (id) => state.runner.whenEnded(id),
      record: (id) => state.landing.record(id),
      countStall: (id) => state.landing.countStall(id),
      // a PR's fix keeps the PR's words (canopy pushes); any other run gets
      // the landing queue's line, as a resume by hand does
      resume: (rec, message) => startBranchFix(state, rec, message, "resume after a stall", rec.pr === undefined),
      carried: (from, to) => state.triggers.carried(from, to),
      left: (run, why) => {
        state.triggers.stalled(run, why);
        const work = run.branch?.work;
        if (work) state.work.note(work, `stalled: ${why}`);
      },
      coordinatorActive: (id) => {
        const r = state.runner.get(id);
        return r?.action === "coordinate" && isRunActive(r);
      },
    }),
    coordinator: new CoordinatorHub({
      run: (id) => state.runner.get(id),
      runs: () => state.runner.list(),
      startChild: (coordId, task, priority) => startCoordChild(state, coordId, task, priority),
      // a project card makes its sprout in this process's incubator and follows it by its own id
      startProject: (coordId, task) => startCoordProject(state, coordId, task),
      sprout: (id) => state.incubator.inc.get(id),
      projects: () => state.incubator.takesProjects(),
      // a tree card's child carries on in its tree, never on a branch (FR-067)
      resumeChild: (coordId, task, child, priority) => (task.tree !== undefined ? followCoordTree(state, coordId, task, AFTER_LIMIT, priority) : resumeCoordChild(state, coordId, child, priority)),
      followTree: (coordId, task, note, priority) => followCoordTree(state, coordId, task, note?.trim() || CARRY_ON, priority),
      treeCard: (repo) => state.result.repos.some((r) => r.id === repo && isTreeCard(r)),
      say: (id, text) => void state.runner.say(id, text),
      repoFull: (repo, need = 1) => branchSlotsTaken(state, repo) + need > BRANCH_RUNS_PER_REPO,
      group: (id) => state.groups.info().find((g) => g.id === id),
      known: (repo) => {
        const r = state.result.repos.find((x) => x.id === repo);
        return !r ? null : r.host || r.forge ? "remote" : "local";
      },
      landing: (run) => (run.branch?.origin ? branchFacts(state, run.branch.origin) : {}),
      branch: (origin) => branchFacts(state, origin),
      loadouts: () => state.kit.loadouts(),
      workflows: (repo, withRepo) => coordWorkflowNames(state, repo, withRepo),
      goalFiles: async (id) => (await goalFolder(state, id))?.files ?? [],
      flow: (id) => state.flows.get(id),
      broadcast: (run) => {
        broadcast(state, { type: "run", run });
        state.capacity.touch();
      },
      work: {
        note: (id, text) => state.work.note(id, text),
        close: (id, end, text) => state.work.close(id, end, text),
        link: (id, ref) => state.work.link(id, ref),
      },
      workState: (id) => state.work.get(id)?.state,
    }),
    work: new WorkHub({
      broadcast: (ev) => broadcast(state, ev),
      runItem: (run) => state.runner.get(run)?.branch?.work,
      facts: (item) => ({
        active: item.runs.some((id) => {
          const r = state.runner.get(id);
          return r !== undefined && isRunActive(r);
        }) || state.flows.list().some((flow) => flow.branch?.work === item.id && isFlowActive(flow)),
        branches: item.branches.flatMap((id) => {
          const rec = state.landing.record(id);
          if (!rec) return [];
          const entry = state.landing.info().entries.find((e) => e.id === id);
          const pr = state.prs.info().find((w) => w.id === id);
          return [{ state: rec.state, ...(entry ? { land: entry.state } : {}), ...(pr?.state ? { pr: pr.state.status } : {}) }];
        }),
      }),
    }),
    notes: new NotesHub({
      broadcast: (ev) => broadcast(state, ev),
      repo: (ref) => state.result.repos.find((r) => r.id === ref) ?? repoAtPath(state.result.repos, ref),
    }),
    clips: new ClipsHub({
      broadcast: (ev) => broadcast(state, ev),
    }),
    kit: new KitHub({
      self: selfName(cfg.self, hostname()),
      devRoot: root,
      kitPath: kitPath(),
      broadcast: (ev) => broadcast(state, ev),
      // the store's metadata: allowances and sink states, no session needed
      secrets: () => state.secrets.info(null),
      // the mini's canopy writes for the host's home, not the container's /home/bun (docker-compose.yml)
      hostHome: process.env["CANOPY_HOST_HOME"] || homedir(),
      // kit.json's providers, written into this backend's providers folder (FR-069)
      providers: new ProviderSync({ dir: providersDir(), machine: () => state.kit.machineName(), container: inContainer(), env: process.env }),
    }),
    // the same name as backendName below; the reader writes this machine's sinks by it
    secrets: createSecretsHub({
      backend: selfName(cfg.self, hostname()),
      root,
      repoRoots: () => state.result.repos.filter((r) => !r.host).map((r) => r.path),
      // gpd's sinks: the kit's ssh machines this backend reaches (phase 3)
      sshMachines: () => state.kit.sshMachines(),
      broadcast: (ev) => {
        broadcast(state, ev);
        // an allowance or a sink state moved: the kit's MCP cells follow without a rescan
        if (ev.type === "secrets") void state.kit.republish();
      },
    }),
    apiUrl: null,
  };
  // a caller dropped for any reason takes its open sockets with it; the
  // page's dock and the helper read 1008 as a drop and dial again, which
  // under enforce now needs a token that still works
  callers.onDrop = (ids) => {
    for (const ws of state.callerSockets) {
      if (ws.data.caller && ids.includes(ws.data.caller.id)) ws.close(1008, "caller revoked");
    }
    endStreams(state, ids);
  };
  /** where stages run now, for the route and the `stages` event */
  const stagesNow = (): IncubatorStages => ({
    isolated: stage !== null && stage.harnessesNow() !== null && unfencedWhy() === null,
    mode: stage ? "runner" : unisolated ? "unisolated" : "off",
    waiting: state.incubator.inc.waiting(),
    unfenced: unfencedWhy(),
    login: stageLoginWhy(),
    notKeeping: state.incubator.keepingWhy(),
  });
  let toldStages = JSON.stringify(stagesNow());
  /** the `stages` event, only when what it says changed */
  const tellStages = (): void => {
    const now = stagesNow();
    const said = JSON.stringify(now);
    if (said === toldStages) return;
    toldStages = said;
    broadcast(state, { type: "stages", stages: now });
  };
  // A seed is busy while its stages are alive: a check in it, a run on it,
  // or a stage process there (until the stage runner says its seed is
  // quiet). On an isolated backend that is the seed's own stages alone,
  // since canopy's git there runs in the stages container as the stage
  // user (setSeedGit below). Unisolated, git runs here as canopy: canopy
  // reads a seed's config, then git reads it again, and a stage process can
  // write any seed in between, so any stage alive holds every seed.
  setSeedBusy((path) =>
    seedBusyFor(path, seedRootsNow(), {
      isolated: stage !== null,
      checks: seedChecks,
      aliveIn: (seed) => state.runner.stageAliveIn(seed),
      aliveAny: () => state.runner.liveAny(),
    }),
  );
  await rememberRoot(root);
  // The login shell's first answer lands whenever it lands; a list that
  // differs from what the tree offered goes out to the browsers with it.
  void login?.refresh().then(() => {
    const was = state.result.backend.harnesses ?? [];
    const now = state.harnesses();
    if (state.result.scannedAt === 0 || (now.length === was.length && now.every((h, i) => h === was[i]))) return;
    rebuildResult(state, state.result.repos);
    broadcast(state, { type: "scan", result: state.result });
  });
  await Promise.all(state.sources.map((rt) => scanOne(state, rt, scanOpts(state, cfg))));
  // The launch root failing to scan is fatal, as it always was: there is
  // nothing to show. An extra source failing is a note on that source.
  const launch = state.sources[0];
  if (launch?.src.error) throw new Error(launch.src.error);
  await seedHarness(state);
  // The shells the last server left on tmux, before listening, so a
  // browser rejoining finds them held. Said out loud, since a missing
  // tmux falls back to plain ptys and looks the same until a restart.
  await listTerms(state);
  // a shell token whose shell did not come back is stale; one a tmux shell
  // outlived canopy with stays, since that shell still carries it
  state.callers.prune(new Set(state.terms.keys())).catch(() => {});
  // and every coordinator's: no run outlives a restart to hold one
  state.callers.dropKind("coordinator").catch(() => {});
  // and every run's, with its file: a fix gets a fresh one
  state.callers.dropKind("run").catch(() => {});
  await sweepMcpConfigs().catch(() => {});
  // and the ones a machine going down left behind, which are offered to
  // restore rather than held
  const kept = await refreshKept(state);
  await state.tasks.start();
  // quiet under `bun test` for the same reason as push's log
  if (process.env["NODE_ENV"] !== "test") console.error(
    state.tmux
      ? `shells on tmux (${state.tmux[0]}), ${state.terms.size} held from before${kept.length ? `, ${kept.length} to restore` : ""}`
      : "shells on plain ptys (no tmux found; they end with the server)",
  );

  const webDir = join(import.meta.dir, "../../dist/web");
  // Loopback by default: every mutating git route here is unauthenticated,
  // so on a Mac the server is reachable only from the same machine. A shared
  // backend in a container sets CANOPY_BIND=0.0.0.0 to listen on the
  // container's interfaces; its published port is bound to the tailnet
  // address alone, so the tailnet is the trust edge (see docs/deploy.md).
  const bindHost = process.env["CANOPY_BIND"] || "127.0.0.1";
  // No auth does not mean any web page may drive the API: a page on another
  // origin could otherwise post a run or open a shell over a websocket
  // (neither needs a CORS preflight), and a domain rebound to this address
  // could read everything. The same gate as the Library's: a local or
  // tailnet host by its own name, or the configured public origin.
  const publicOrigin = process.env["CANOPY_PUBLIC_ORIGIN"];
  // Other canopy pages (another machine's, or this one's own behind
  // tailscale serve) that may drive this backend; see the multi-backend spec.
  // Parsed before the Library is constructed so it gets the same list.
  const origins = parseOrigins(process.env["CANOPY_ORIGINS"]);
  {
    const raw = process.env["CANOPY_ORIGINS"];
    if (raw) {
      const dropped = raw
        .split(",")
        .map((part) => part.trim())
        .filter((part) => part && !origins.includes(part));
      for (const bad of dropped) {
        console.warn(`canopy: CANOPY_ORIGINS ignores "${bad}" (not an exact http(s) origin)`);
      }
    }
  }
  const beyondLoopback = openBind();
  // CANOPY_LOOPBACK_AUTH: speak for a loopback request as a built-in page
  // caller, so a dev instance bound to loopback needs no sign-in (read at
  // start; honoured per request only when not bound beyond loopback).
  const loopbackWanted = loopbackAuthWanted();
  // the coordinator's address on its bridge's gateway is neither local nor a
  // tailnet name, so the gate lets that exact host through as well, on the
  // coordinator's own listener alone
  const coordHost = coord ? coordApiHost(process.env["CANOPY_COORD_API"]) : null;
  const coordHosts = coordHost ? [coordHost] : [];
  const library = new Library(root, publicOrigin, beyondLoopback, origins);
  refreshLibrary = () => library.refresh();
  // The in-app browser's ports, each listener started on first use. A
  // preview dials the backend's loopback, which in the container is the
  // shells container's too (compose puts canopy in its network namespace),
  // so a dev server started in a canopy shell is reachable.
  const slots = parsePortRange(process.env["CANOPY_PREVIEW_PORTS"]);
  const previewPublic = parsePreviewPublic(process.env["CANOPY_PREVIEW_PUBLIC"]);
  let boundPort = port;
  // Which slot serves which port is kept in previews.json, so a restart
  // (every redeploy) opens the same slots again: a tab or a canopy-p<slot>
  // name through the tunnel otherwise fails until a panel asks for its
  // preview again. Writes go one after another, each whole through a rename.
  const previewsFile = join(configDir(), "previews.json");
  let previewWrites: Promise<unknown> = Promise.resolve();
  const keepPreviews = (pairs: SlotPair[]): void => {
    previewWrites = previewWrites
      .then(async () => {
        await mkdir(dirname(previewsFile), { recursive: true, mode: 0o700 });
        const tmp = `${previewsFile}.${process.pid}.tmp`;
        await writeFile(tmp, `${JSON.stringify({ previews: pairs }, null, 2)}\n`, { mode: 0o600 });
        await rename(tmp, previewsFile);
      })
      .catch((err) => console.error(`previews: ${previewsFile} not written: ${String(err instanceof Error ? err.message : err)}`));
  };
  state.preview = slots.length
    ? new PreviewProxy(slots, {
        bind: bindHost,
        own: () => boundPort,
        hostOk: (h) => previewHostOk(h, beyondLoopback, tailnetHost),
        publicTemplate: previewPublic,
        host: parsePreviewHost(process.env["CANOPY_PREVIEW_HOST"]),
        hostFor: async (p) => (await listeningPorts()).find((l) => l.port === p)?.host,
        onChange: keepPreviews,
      })
    : null;
  /** how the scope lane traces an id to its repo (FR-074, plan 2) */
  const scopeDeps: ScopeDeps = {
    repos: () => state.result.repos,
    runRepo: (id) => state.runner.get(id)?.repoId,
    flowRepo: (id) => state.flows.get(id)?.repoId,
    termRepo: (id) => state.terms.get(id)?.info.repoId ?? state.kept.find((k) => k.id === id)?.repoId ?? state.tasks.repoOf(id),
    isRanger: (id) => state.ranger.knows(id),
    keptRunRepo: async (id) => {
      if (!RUN_ID.test(id)) return undefined;
      await state.readyRunlog();
      return (await listKeptRuns(runsDir())).find((r) => r.id === id)?.repo;
    },
  };
  /** Every request on both listeners. `lane` is true on the coordinator's
   *  own listener, where the lane takes only a coordinator's token and its
   *  routes, so nothing past the lane check (the Library, the event stream,
   *  a socket, a static file) is reached from there. */
  const route = async (req: Request, srv: Bun.Server<Socket>, url: URL, lane: boolean): Promise<Response | undefined> => {
    // Who is calling comes first, so the Library is checked like the rest.
    // The pairing routes wait until after the origin gate: a rebound or
    // foreign page must not read the callers or fill the pair slots.
    let caller = callerOf(state.callers, req, url);
    if (
      !caller &&
      loopbackBypass({
        wanted: loopbackWanted,
        beyondLoopback,
        onLane: lane,
        upgrade: req.headers.get("upgrade") !== null,
        secFetchSite: req.headers.get("sec-fetch-site"),
        addr: srv.requestIP(req)?.address ?? "",
        hostname: url.hostname,
      })
    ) {
      // a socket upgrade is left out on purpose: it carries a one-use
      // ticket minted through the origin-checked /api/auth/ticket, so a
      // page on another origin cannot open a bare shell on this loopback.
      caller = state.callers.localCaller();
    }
    // a page's request is presence, which holds a push (FR-042)
    if (caller?.kind === "page") state.push.sawPage();
    // the coordinator's lane goes first, in every mode
    const laned = state.gate.lane(req, url, caller, srv.requestIP(req)?.address ?? "", lane);
    if (laned) return laned;
    const denied = state.gate.gate(req, url, caller);
    if (denied) return denied;
    // A member or viewer on a team with folders is held to them (FR-074,
    // plan 2), in every mode: a route nobody filed for a scoped caller is
    // closed, and a filed one names only what the folders hold. What
    // answers a request with no token (the page's own files, the sign-in
    // routes, the Library's reads) is no token's scope to close.
    const scope = caller && needs(req.method === "HEAD" ? "GET" : req.method, url.pathname) !== "open" ? state.people.scopeOf(caller) : null;
    const view = scope ? viewOf(scope, state.result.repos) : null;
    if (view && caller) {
      const outside = await scopeRefusal(scopeDeps, view, caller, req, url);
      if (outside) return outside;
    }
    if (url.pathname === "/api/library" || url.pathname === "/library" || url.pathname.startsWith("/library/")) return library.handle(req);
    if (url.pathname.startsWith("/api/") && !libraryOriginAllowed(returnLeg(req, url), publicOrigin, beyondLoopback, origins, lane ? coordHosts : [])) {
      return json({ error: "Foreign origin" }, 403);
    }
    const key = clientKey(srv.requestIP(req)?.address ?? "127.0.0.1");
    // a write worth a line of who did what (FR-074), with the repo it names
    const did = activityWords(req.method, url.pathname);
    const named = did ? await repoNamed(state, req, url) : undefined;
    const said = (res: Response): Response => {
      if (did && res.ok) state.people.note(actorOf(state, caller), did, named);
      return res;
    };
    const auth = await authRoute(state.callers, state.gate, req, url, caller, key, state.people);
    if (auth) return said(auth);
    if (url.pathname === "/api/events") {
      // the stream says whose browser it is, for who is on (FR-074)
      const stream = parseStream(url.searchParams, key);
      const me = state.people.me(caller, state.gate.mode);
      return sse(state, stream && me ? { ...stream, person: me.id } : stream, caller?.id ?? null);
    }
    if (url.pathname === "/api/helper") {
      // a helper dialling in from a client machine: its registration
      // rides in the query, one helper per name (a newer one wins)
      const info = parseHelperQuery(url.searchParams, key);
      if ("error" in info) return json({ error: info.error }, 400);
      const data: HelperSocket = { kind: "helper", info: onThisMachine(key, url) ? { ...info, local: true } : info, caller };
      if (srv.upgrade(req, { data })) return undefined;
      return json({ error: "a websocket is expected here" }, 426);
    }
    if (url.pathname === "/api/term") {
      // The ranger's session has no repo: its id alone, and only to join.
      const rangerTerm = url.searchParams.get("term");
      if (rangerTerm && state.ranger.knows(rangerTerm)) {
        if (url.searchParams.get("attach") !== "1") return json({ error: "the ranger's session is only joined (attach=1)" }, 400);
        const size = termSize(url.searchParams.get("cols"), url.searchParams.get("rows"));
        const dev = url.searchParams.get("client") ?? "";
        const repo = { id: "", name: "ranger", path: root } as Repo;
        const data: Socket = { kind: "term", repo, path: repo.path, tree: null, id: rangerTerm, place: "strip", attach: true, start: null, refused: null, prompt: "", label: "", device: /^[0-9a-f]{16}$/.test(dev) ? dev : null, caller, ...size };
        if (srv.upgrade(req, { data })) return undefined;
        return json({ error: "a websocket is expected here" }, 426);
      }
      // A shell in the browser: the socket carries the repo it lands in.
      // The same rules as the openers: a forge repo has no folder to be in.
      let repo: Repo;
      try {
        repo = repoById(state, url.searchParams.get("id") ?? "");
      } catch (err) {
        const status = err instanceof HttpError ? err.status : 500;
        return json({ error: String(err instanceof Error ? err.message : err) }, status);
      }
      if (repo.forge) return json({ error: `${repo.name} is on the forge; there is no folder to open a shell in` }, 400);
      // a kept worktree of the repo (FR-051), named by its slug or branch:
      // the shell lands in it, with the tree's name and port in its environment
      const treeName = url.searchParams.get("tree");
      const tree = treeName ? state.trees.shellTree(repo.path, treeName) : null;
      if (treeName && !tree) return json({ error: `${repo.name} keeps no worktree named ${treeName}` }, 404);
      const path = tree ? tree.dir : repo.path;
      const id = url.searchParams.get("term");
      if (!isTermId(id)) return json({ error: "a shell is named by 32 hex digits in term=" }, 400);
      const place = termPlace(url.searchParams.get("place"));
      const attach = url.searchParams.get("attach") === "1";
      // start=agent types the shell route's agent in, a launch pick
      // (profile= or harness=) beating the route; start=claude is the same
      // from a page older than harnesses
      const wants = !attach && ["agent", "claude"].includes(url.searchParams.get("start") ?? "");
      const start = wants
        ? agentFor(await loadConfig(), repo.path, "shell", launchPick(url.searchParams.get("profile"), url.searchParams.get("harness")))
        : null;
      // a seed's agents start through the incubator alone, with its limits
      const refused = start && isSeedPath(state.root, repo.path) ? SEED_AGENT_REFUSAL : start ? await harnessRefusal(state, start.harness, repo.path) : null;
      const prompt = start ? (url.searchParams.get("prompt") ?? "").slice(0, PROMPT_MAX) : "";
      const size = termSize(url.searchParams.get("cols"), url.searchParams.get("rows"));
      const dev = url.searchParams.get("client") ?? "";
      const device = /^[0-9a-f]{16}$/.test(dev) ? dev : null;
      const label = attach ? "" : (cleanLabel(url.searchParams.get("label") ?? "") ?? "");
      // a tree card's own shell carries the tree's name and port too
      const data: Socket = { kind: "term", repo, path, tree: tree ? { slug: tree.slug, port: tree.port } : state.trees.treeAt(repo.path), id, place, attach, start, refused, prompt, label, device, caller, ...size };
      if (srv.upgrade(req, { data })) return undefined;
      return json({ error: "a websocket is expected here" }, 426);
    }
    if (url.pathname.startsWith("/api/")) {
      try {
        const res = said(await asActor(actorOf(state, caller), () => handleApi(state, req, url, clientKey(srv.requestIP(req)?.address ?? "127.0.0.1"), caller)));
        // a list a scoped caller asked for goes out cut to their repos
        return view ? await scopeCut(view, req, url, res) : res;
      } catch (err) {
        // a start the governor held (FR-036): a 409 with when it may go
        if (isCapacityHeld(err)) return json({ error: err.message, until: err.until }, 409);
        const status =
          err instanceof HttpError || err instanceof HistoryError || err instanceof LauncherError || err instanceof PeerError
            ? err.status
            : // a stage while the stage runner is away waits; matched by name across modules
              err instanceof Error && err.name === "StageAwayError"
              ? 503
              : 500;
        return json(
          { error: String(err instanceof Error ? err.message : err) },
          status,
        );
      }
    }
    const filePath =
      url.pathname === "/" ? "index.html" : url.pathname.slice(1);
    const file = Bun.file(join(webDir, filePath));
    if (await file.exists()) return new Response(file);
    return new Response(Bun.file(join(webDir, "index.html")));
  };
  const server = bind(port, () =>
    Bun.serve<Socket>({
      port,
      hostname: bindHost,
      idleTimeout: 0,
      // just over the largest body a route takes: an intake, a file posted
      // to tailchan, a pasted image, a moved transcript
      maxRequestBodySize: Math.max(INTAKE_BODY_MAX, PUT_MAX, PASTE_MAX, MOVE_MAX) + 1024 * 1024,
      fetch: async (req, srv) => {
        const url = new URL(req.url);
        const api = url.pathname.startsWith("/api/");
        const cors = api ? corsHeaders(req.headers.get("origin"), origins) : null;
        // A preflight runs nothing: answer it before any route, and only for
        // a listed origin.
        if (api && req.method === "OPTIONS") {
          return cors
            ? new Response(null, { status: 204, headers: { ...cors, ...PREFLIGHT_HEADERS } })
            : json({ error: "Foreign origin" }, 403);
        }
        // A preflight-shaped OPTIONS outside /api is not a real preflight (no
        // route here answers one), and the static file serving below has no
        // method check of its own. Refuse it here, before route runs, rather
        // than letting it fall through to a 200 with the SPA or an asset.
        if (!api && req.method === "OPTIONS") return new Response(null, { status: 405 });
        const res = await route(req, srv, url, false);
        if (!res || !cors) return res;
        // a proxied or streamed answer may hold immutable headers; rewrap it
        const out = new Response(res.body, res);
        for (const [k, v] of Object.entries(cors)) out.headers.set(k, v);
        return out;
      },
      websocket: {
        // Keystrokes go down as binary frames and the pty's output comes
        // back the same way; the one text frame each way is JSON: a resize
        // from the browser, the shell's exit from here. A socket for a shell
        // the server already holds joins it: what the shell wrote while no
        // one was looking goes first, then the pty takes the socket's size so
        // a full-screen program repaints. One that asked only to rejoin and
        // names a shell not here is told so and closed.
        open(ws) {
          // a shell this socket starts is its caller's person's (FR-074)
          asActor(actorOf(state, ws.data.caller), () => {
          if (ws.data.caller) state.callerSockets.add(ws);
          if (ws.data.kind === "helper") {
            const { info } = ws.data;
            const old = state.helpers.get(info.name);
            if (old) {
              state.helpers.delete(info.name);
              old.ws.close(1000, "another helper registered under this name");
              for (const p of old.pending.values()) {
                clearTimeout(p.timer);
                p.reject(new HttpError(502, `the helper ${old.info.name} was replaced`));
              }
            }
            state.helpers.set(info.name, { info, ws, pending: new Map(), next: 1, seen: Date.now() });
            tellHelpers(state);
            return;
          }
          const term = ws as ServerWebSocket<TermSocket>;
          const { id, attach, cols, rows } = term.data;
          const held = state.terms.get(id);
          // A name a lost shell was kept under is not a new shell's to take:
          // a window reloaded after a reboot still names it, and starting a
          // shell there would hide the record from the restore offer and
          // write over it at the next pass. It comes back through a restore.
          // A task's session belongs to the task hub: only an attach-only socket
          // (a task tab) may reach it, and never one that would start a shell.
          if (!attach && state.tasks.knows(id)) {
            term.close(TERM_GONE, "that is a task, not a shell");
            return;
          }
          if (!attach && state.ranger.knows(id)) {
            term.close(TERM_GONE, "that is the ranger, not a shell");
            return;
          }
          if (!held && (attach || state.kept.some((k) => k.id === id))) {
            term.close(TERM_GONE, "that shell is gone");
            return;
          }
          // a start on a harness this backend lacks ends here, before any
          // shell starts, with the reason as the tab's last line; a join
          // onto a held shell starts nothing and goes ahead
          if (!held && term.data.refused) {
            term.close(1011, term.data.refused.slice(0, 120));
            return;
          }
          // Starting takes a moment; what the browser sends before then
          // waits in `pending` and goes down once the shell is up.
          term.data.pending = [];
          const settle = (ok: () => void) => {
            const queued = term.data.pending ?? [];
            term.data.pending = undefined;
            if (term.readyState !== WebSocket.OPEN) return;
            ok();
            const session = sessionOf(term);
            if (session) for (const msg of queued) relay(session, msg);
          };
          const failed = (err: unknown) => {
            term.close(1011, String(err instanceof Error ? err.message : err).slice(0, 120));
          };
          const tmux = state.tmux;
          if (tmux) {
            joinTmuxTerm(state, tmux, term).then(() => settle(() => {}), failed);
            return;
          }
          if (held?.pty) {
            const { session, scrollback } = held.pty;
            settle(() => {
              term.data.live = held;
              held.sockets.add(term);
              const missed = scrollback.bytes();
              if (missed.length > 0) term.sendBinary(missed);
              session.resize({ cols, rows });
              tellTerms(state);
            });
            return;
          }
          try {
            const live = openPtyTerm(state, term.data, { cols, rows });
            const start = term.data.start;
            if (start) void typeAgent(state, live, term.data.repo, start, term.data.prompt).catch(() => {});
            settle(() => {
              term.data.live = live;
              live.sockets.add(term);
              tellTerms(state);
            });
          } catch (err) {
            failed(err);
          }
          });
        },
        message(ws, msg) {
          if (ws.data.kind === "helper") {
            helperSeen(state, ws.data.info.name, ws);
            if (typeof msg === "string") helperReplied(state, ws.data.info.name, msg);
            return;
          }
          const term = ws as ServerWebSocket<TermSocket>;
          // a person at the keyboard, not the terminal answering a query:
          // the shell is watched (the page's own beat says the human is here)
          if (typeof msg !== "string" && isKeystroke(msg)) {
            const live = state.terms.get(term.data.id);
            if (live && !live.info.task) live.lastInput = Date.now();
          }
          const session = sessionOf(term);
          if (session) relay(session, msg);
          else term.data.pending?.push(msg);
        },
        // The websocket layer answers a ping on its own; both handlers are
        // here for what the frame proves, that the machine at the other end
        // of a helper's socket is still up.
        ping(ws) {
          if (ws.data.kind === "helper") helperSeen(state, ws.data.info.name, ws);
        },
        pong(ws) {
          if (ws.data.kind === "helper") helperSeen(state, ws.data.info.name, ws);
        },
        // The browser going away leaves the shell running: a reload, a
        // closed tab or a lost connection comes back to it by name. Ending a
        // shell is DELETE /api/terms. On tmux the socket's own client goes.
        close(ws) {
          state.callerSockets.delete(ws);
          if (ws.data.kind === "helper") {
            dropHelper(state, ws.data.info.name, ws);
            return;
          }
          const term = ws as ServerWebSocket<TermSocket>;
          term.data.client?.detach();
          term.data.client = undefined;
          if (term.data.live?.sockets.delete(term)) tellTerms(state);
        },
      },
    }),
  );
  boundPort = server.port ?? port;
  state.apiUrl = apiUrlFor(bindHost, boundPort);
  // the slots the last run served, once canopy's own port is known, since a
  // saved pair on it would proxy canopy to itself
  if (state.preview) {
    const saved = await readFile(previewsFile, "utf8").catch(() => null);
    const pairs = saved === null ? [] : savedSlots(saved, state.preview.slots, state.preview.reserved);
    const open = state.preview.restore(pairs);
    if (open.length && process.env["NODE_ENV"] !== "test") {
      console.log(`previews: ${pairs.filter((p) => open.includes(p.slot)).map((p) => `${p.slot} → ${p.port}`).join(", ")} open again`);
    }
  }
  // The coordinator's own listener, bound like the main one, where every
  // request is in its lane: which socket a call came in on is something
  // nothing in the coordinator's container can forge, unlike its source
  // address (docker's userland proxy hands canopy one gateway address for
  // every client) or a Host header. No CORS, no sockets, no static files;
  // the lane refuses all of that before it is reached. A port it cannot
  // take leaves the coordinator off, not canopy down.
  let coordServer: Bun.Server<Socket> | null = null;
  if (coord && coordListen.port !== null) {
    const want = coordListen.port;
    try {
      if (want !== 0 && want === boundPort) throw new Error("it is canopy's own port");
      coordServer = Bun.serve<Socket>({
        port: want,
        hostname: bindHost,
        // a plan is the largest body a coordinator sends
        maxRequestBodySize: 1024 * 1024,
        fetch: async (req, srv) => (await route(req, srv, new URL(req.url), true)) ?? json({ error: "nothing answers that here" }, 404),
      });
      coordDown = null;
      if (process.env["NODE_ENV"] !== "test") console.log(`coordinator: its listener is on ${bindHost}:${coordServer.port ?? want}`);
    } catch (err) {
      coordDown = `the coordinator's listener could not take port ${want} (${String(err instanceof Error ? err.message : err)}), so no coordinator starts`;
      console.error(`callers: ${coordDown}`);
    }
  } else if (coord && coordListen.error) {
    console.warn(`callers: ${coordListen.error}`);
  }
  // Only after the bind succeeds: a watcher started earlier would outlive a
  // failed listen and hold the process open.
  for (const rt of state.sources) startWatcher(state, rt);
  // The flows the last server left, only now that the port is ours (a second
  // canopy that fails to bind must not rerun them), and only by the one
  // server holding the flows folder: two on one config dir would both rerun
  // every mid-step flow. Records written for another root stay for it.
  let flowsLock = await lockFlows().catch((err): FlowsLock => {
    console.error(`flows: could not lock ${flowsDir()}: ${String(err instanceof Error ? err.message : err)}`);
    return { owner: false, holder: 0 };
  });
  // One bounded hello before the flows come back and the sprouts are
  // pumped, so a flow restored mid-step finds a runner compose started
  // beside canopy. If it does not answer, that flow parks and the sprouts
  // wait; the watch below starts them once it does.
  if (stage) {
    await readClaudeStages();
    await stage.hello(10_000);
  }
  /** The incubator's leftovers (core/leftovers.ts), swept only by the
   *  canopy that keeps it: at the start that takes its records back, and
   *  every 6 hours. */
  const sweepIncubator = (): void => {
    if (state.incubator.keepingWhy() !== null) return;
    void sweepLeftovers({ root, store: sproutStore }, state.incubator.inc.list(), Date.now())
      .then((gone) => {
        if (gone.length && process.env["NODE_ENV"] !== "test") console.log(`incubator: swept ${gone.length} leftover ${gone.length === 1 ? "folder" : "folders"}: ${gone.join(", ")}`);
      })
      .catch((err: unknown) => console.error(`incubator: the leftovers sweep failed: ${err instanceof Error ? err.message : String(err)}`));
  };
  const leftoverTimer = setInterval(sweepIncubator, LEFTOVER_EVERY);
  leftoverTimer.unref?.();
  /** the flows and sprouts the last server left, taken in by the one
   *  holding the lock: at start, and from health's button once the server
   *  that held it is gone */
  const adoptFlows = async (): Promise<void> => {
    // what the adopted records bring is not news to push
    state.push.reseed();
    flowFiles = new FlowFiles(root);
    // A restored flow can start a branch run synchronously. Adopt its work
    // item first so the runner's onRun event is recorded instead of dropped.
    await state.work.adopt();
    // Read hints without starting the landing queue before restored flows own their branches.
    await state.landing.adoptRecords();
    recordOwner = true;
    if (!ledgerOff) await recoverRunlog().catch((err: unknown) => console.error(`transcripts: ${err instanceof Error ? err.message : String(err)}`));
    const restoreCfg = await loadConfig();
    state.flows.restore(
      await loadFlowRecords(root),
      (path) => state.result.repos.find((r) => r.path === path),
      // a seed's flow is an incubator stage, held to the same rule as a fresh
      // one; a card's flow takes its loadout's model back for a step that names no profile
      (repo, flow) => (profile, workflow, role) => {
        if (isSeedPath(root, repo.path)) return stageAgent(stepAgentFor(restoreCfg, repo.path, profile, workflow, role));
        if (flow.equip && !profile) return equipAgent(role === "job" ? claudeStepAgent(restoreCfg, repo.path, undefined, workflow, CARD_FLOW_CLAUDE) : agentFor(restoreCfg, repo.path, role ?? "flow", undefined, workflow ? { kind: "workflow", name: workflow } : undefined), flow.equip);
        return stepAgentFor(restoreCfg, repo.path, profile, workflow, role);
      },
    );
    await state.flows.whenStarted();
    // the sprouts the last server left, once their flows are back; a server
    // without the lock lists them and takes nothing in (server/incubator.ts)
    await state.incubator.restore();
    // the page hears that this canopy keeps the incubator now
    tellStages();
    sweepIncubator();
    // the branch runs and queues the last server left, by the same lock
    await state.landing.adopt();
    await state.warm.adopt();
    await state.trees.adopt();
    // the first scan ran before the records were read: name the tree cards now
    const treesRt = state.sources.find((s) => s.src.id === TREES_SOURCE);
    if (treesRt && state.trees.anyKept()) scheduleRescan(state, treesRt);
    // Preserve PR activation order; public retention waits for these protection facts.
    await state.prs.adopt();
    runlogFactsReady = true;
    // Group recovery must see the adopted queue and PR facts before retrying
    // a persisted winner's missing dispatch.
    state.groups.onLanding(state.landing.info());
    state.groups.onPrs(state.prs.info());
    await state.groups.adopt();
    // and the trigger events waiting on both
    await state.triggers.adopt();
    state.warm.start();
    state.trees.start();
  };
  if (flowsLock.owner) {
    await adoptFlows();
  } else {
    state.warm.stop();
    state.trees.stop();
    state.incubator.notKeeping(flowsLock.holder);
    tellStages();
    if (flowsLock.holder) {
      console.error(`flows: canopy pid ${flowsLock.holder} keeps the records in ${flowsDir()}; flows started here are not kept across a restart`);
    }
  }
  /** whether a pid is a live process, as far as this user can tell */
  const pidAlive = (pid: number): boolean => {
    try {
      process.kill(pid, 0);
      return true;
    } catch (err) {
      return (err as { code?: string }).code === "EPERM";
    }
  };
  // Taking the lock reruns the flows that were mid-step, so it is the
  // button's to do, never an auto heal.
  state.health.add({
    id: "canopy:flows",
    label: "flows records",
    scope: { kind: "canopy" },
    heal: "button",
    every: 60_000,
    probe: async () => {
      if (flowsLock.owner) return { state: "ok" };
      const { holder } = flowsLock;
      if (!holder) return { state: "down", why: "the flows lock could not be taken; flows started here are not kept across a restart" };
      return pidAlive(holder)
        ? { state: "down", why: `canopy pid ${holder} keeps the flows; flows started here are not kept across a restart` }
        : { state: "down", why: `the canopy that kept the flows (pid ${holder}) is gone; take them over here` };
    },
    doHeal: async () => {
      if (flowsLock.owner) return;
      const next = await lockFlows();
      if (!next.owner) {
        flowsLock = next;
        throw new Error(next.holder ? `canopy pid ${next.holder} still holds it` : "it could not be taken");
      }
      flowsLock = next;
      await adoptFlows();
    },
  });
  // the stage runner redials on its own watch; health only reports it
  state.health.add({ id: "canopy:stages", label: "stage runner", scope: { kind: "canopy" }, heal: "self" });
  if (!stage) state.health.report("canopy:stages", { state: "off" });
  // A runner's claude login, as each of its hellos says it: down the moment
  // it is expired or missing, or Anthropic refused it at the runner's own
  // check, with what to do, so it is seen here and not by the stage that
  // would have spent a run on it. Only where a runner is set up; one that
  // stops answering leaves its last word standing.
  const reportLogin = (id: string, client: StageClient, site: LoginSite): void => {
    const login = client.claudeNow() ?? undefined;
    const probe = client.probeNow() ?? undefined;
    const why = loginRefusal(login, site) ?? probeRefusal(probe, site);
    const word = loginWord(login);
    const checked = probeWord(probe);
    // a runner that says nothing (an older image, a Mac's Keychain login) is not known to be well
    state.health.report(
      id,
      why !== null ? { state: "down", why } : word !== null ? { state: "ok", detail: checked ? `${word}; ${checked}` : word } : { state: "off", why: "the runner does not say" },
    );
  };
  if (stage) state.health.add({ id: "canopy:stage-login", label: "stages' claude login", scope: { kind: "canopy" }, heal: "self" });
  if (coord) state.health.add({ id: "canopy:coord-login", label: "coordinator's claude login", scope: { kind: "canopy" }, heal: "self" });
  /** whether the last good hello said fenced: a flip pumps the queue */
  let wasFenced = unfencedWhy() === null;
  const stopStageWatch = stage
    ? stage.watch(
        opts.incubator?.stageEvery ?? 15_000,
        () => {
          state.incubator.inc.pump();
          tellStages();
        },
        () => {
          state.health.report("canopy:stages", { state: "down", why: STAGE_AWAY });
          state.incubator.inc.pump();
          tellStages();
        },
        // every good hello, not only the one after a miss: a flow can park
        // while the client still believed the runner up, and the fence can
        // come or go while the runner answers throughout. Parks resume only
        // on a hello that says fenced; the resumed flows take their slots
        // back before the queue is pumped.
        () => {
          const unfenced = unfencedWhy();
          // a runner that lists no harness answers, but nothing can start there
          const notReady = noHarnessWhy() ?? unfenced;
          state.health.report("canopy:stages", notReady === null ? { state: "ok" } : { state: "down", why: notReady });
          if (stage) {
            reportLogin("canopy:stage-login", stage, STAGES_LOGIN);
            // Routing and workflow files can change without a login change.
            void state.refreshStageRouting();
          }
          const fenced = unfenced === null;
          const resumed = fenced ? state.flows.resumeStageParks() : 0;
          if (resumed > 0 || fenced !== wasFenced) state.incubator.inc.pump();
          wasFenced = fenced;
          tellStages();
        },
      )
    : null;
  // A runner down from the start never misses after an answer, so the
  // watch never says it went away: past the grace with no answer, the
  // check says so rather than staying unknown for good.
  const stageGraceTimer = stage
    ? setTimeout(() => {
        if (stage.harnessesNow() === null) state.health.report("canopy:stages", { state: "down", why: STAGE_NEVER });
      }, opts.incubator?.stageGrace ?? STAGE_GRACE)
    : null;
  stageGraceTimer?.unref?.();
  tellStages();
  // the Mac's own simulators are read now, so the first page's /api/client
  // already lists them (FR-050)
  if (hostOpeners() && process.env["NODE_ENV"] !== "test") hostEmulators();
  // the goals' files a week past their newest, once at start (FR-067)
  void pruneGoals(state);
  // the coordinator's runner redials on a watch of its own, so harnessesNow
  // and the fence stay fresh for a coordinate run's start and /api/about
  const stopCoordWatch = coord
    ? coord.watch(
        opts.coordinator?.every ?? 15_000,
        () => process.env["NODE_ENV"] !== "test" && console.log("coordinator: its runner answers"),
        () => process.env["NODE_ENV"] !== "test" && console.log("coordinator: its runner is not answering"),
        () => reportLogin("canopy:coord-login", coord, COORD_LOGIN),
      )
    : null;
  // a park waits a day for its retro with nothing else happening to pump the queue
  const retroTimer = setInterval(() => state.incubator.inc.tick(), opts.incubator?.tickEvery ?? 10 * 60_000);
  const remoteTimer = setInterval(() => {
    void refreshRemote(state)
      .then(
        () => passReport(state, "canopy:remote", { state: "ok" }),
        (err: unknown) => {
          console.error("canopy: remote refresh", err);
          passReport(state, "canopy:remote", { state: "down", why: err instanceof Error ? err.message : String(err) });
        },
      )
      .then(() => refreshActivity(state));
  }, REMOTE_REFRESH);
  // The first activity pass soon after the tree is up, not five minutes in:
  // the cards should not claim "in sync" on the strength of last week's fetch.
  const firstActivity = setTimeout(() => void refreshActivity(state), ACTIVITY_DELAY);

  const helperTimer = setInterval(() => sweepHelpers(state), HELPER_PING);

  // What the shells have on their screens, written out while `keepShells`
  // is on, so a machine going down does not take them with the tmux server.
  addCanopyChecks(state, chanCfg !== null);
  // the key pair and the subscriptions, then the first read of what waits
  void state.push.start().then(() => state.push.poke()).catch((err) => console.error("canopy: push", err));
  // while no page or CLI is signed in, the way in is a code only this log shows
  state.gate.announce();
  void state.chan.start().catch((err) => console.error("canopy: tailchan", err));
  state.registry.start();
  if (chanCfg) state.pulse.start();
  if (process.env["NODE_ENV"] !== "test") state.kit.start();
  if (process.env["NODE_ENV"] !== "test") state.landing.start();
  if (process.env["NODE_ENV"] !== "test") state.warm.start();
  if (process.env["NODE_ENV"] !== "test") void state.capacity.start().catch((err) => console.error("canopy: capacity", err));
  if (process.env["NODE_ENV"] !== "test") state.prs.start();
  // a test server never fires the schedule on whatever config it finds
  if (process.env["NODE_ENV"] !== "test") void state.sweep.start().catch((err) => console.error("canopy: sweep", err));
  // a test server pulls no other backend's Library
  if (process.env["NODE_ENV"] !== "test") state.librarySync.start();
  if (process.env["NODE_ENV"] !== "test") state.triggers.start();
  // a test server never stops a run for going quiet
  if (process.env["NODE_ENV"] !== "test") state.stalls.start();
  state.asks.start();
  // a test server pulls nothing and asks no socket
  if (process.env["NODE_ENV"] !== "test") state.secrets.start();
  // a test server never holds the machine awake, whatever config it finds
  if (process.env["NODE_ENV"] !== "test") state.awake.start();
  // after the bind, so its session gets this server's CANOPY_API
  void state.ranger.start().catch((err) => console.error("canopy: ranger", err));
  const keepTimer = setInterval(() => void keepPass(state), KEEP_EVERY);

  // A named event rather than an SSE comment, so the page sees it: a phone
  // behind Cloudflare can hold a stream the browser thinks is open while
  // nothing arrives, and only a missing ping tells the page to open another.
  const heartbeat = setInterval(() => {
    for (const c of state.clients) {
      try {
        c.enqueue(enc.encode(`event: ping\ndata: \n\n`));
      } catch {
        state.clients.delete(c);
        state.streamCallers.delete(c);
        if (state.streams.delete(c)) tellDevices(state);
      }
    }
  }, 25_000);

  const stopLibrary = () => library.stop();
  process.on("exit", stopLibrary);
  // the hold watches this pid too; this only lets go sooner
  const stopAwake = () => state.awake.stop();
  process.on("exit", stopAwake);
  return {
    port: server.port ?? port,
    coordPort: coordServer?.port ?? null,
    /** a shell ended as the sweep ends it, or plainly; tests */
    endTerm: (id: string, opts?: { keep?: true }) => endTerm(state, id, opts),
    /** the sweep's end of a shell, with how it went; tests */
    sweepShell: (id: string, seen?: number) => sweepShell(state, id, seen),
    /** a stopped flow on a branch picked up, as a trigger's resume does; tests */
    stop: async () => {
      state.repoHealth.stop();
      clearTimeout(state.repoHealthTimer);
      state.health.stop();
      state.capacity.stop();
      state.kit.stop();
      state.landing.stop();
      state.warm.stop();
      state.prs.stop();
      state.sweep.stop();
      state.librarySync.stop();
      state.triggers.stop();
      state.stalls.stop();
      state.secrets.stop();
      state.tasks.stop();
      state.ranger.stop();
      clearInterval(heartbeat);
      clearInterval(helperTimer);
      clearInterval(keepTimer);
      clearInterval(remoteTimer);
      clearInterval(retroTimer);
      clearInterval(leftoverTimer);
      clearTimeout(firstActivity);
      for (const t of state.timers.values()) clearTimeout(t);
      stopStageWatch?.();
      if (stageGraceTimer) clearTimeout(stageGraceTimer);
      stopCoordWatch?.();
      // the hook stays, answering SEED_AWAY for this root's seeds
      stopped = true;
      // before the flows stop, so their ends park no sprout
      state.incubator.detach();
      state.flows.detach();
      flowFiles = null;
      state.groups.detach();
      state.landing.detach();
      state.prs.detach();
      state.triggers.detach();
      await state.triggers.idle();
      await state.warm.idle();
      await state.work.detach();
      state.flows.stopAll();
      state.runner.stopAll();
      await state.runner.stopLoggedAndWait();
      recordOwner = false;
      if (flowsLock.owner) flowsLock.release();
      for (const h of checkHolds) h.cancel();
      state.launcher.shutdown();
      state.chan.close();
      state.registry.close();
      state.pulse.close();
      state.asks.close();
      state.push.stop();
      // the ptys go with the server; a shell on tmux stays for the next one
      for (const t of state.terms.values()) {
        t.pty?.session.detach();
        for (const ws of t.sockets) ws.data.client?.detach();
      }
      state.terms.clear();
      for (const [name, h] of state.helpers) {
        h.ws.close(1001, "the backend is stopping");
        dropHelper(state, name, h.ws);
      }
      library.stop();
      state.awake.stop();
      state.preview?.stop();
      process.off("exit", stopLibrary);
      process.off("exit", stopAwake);
      for (const rt of state.sources) rt.watcher?.close();
      coordServer?.stop(true);
      server.stop(true);
      // a revoke or a mint may still be on its way to callers.json; a caller
      // that ignores the promise must never get a rejection from it
      return state.callers.flush().catch((err: unknown) => {
        console.error(`callers: flush at stop: ${err instanceof Error ? err.message : String(err)}`);
      });
    },
  };
}

if (import.meta.main) {
  const root = process.argv[2] ?? process.cwd();
  const { port } = await startServer({ root });
  console.log(`canopy server on http://${process.env["CANOPY_BIND"] || "127.0.0.1"}:${port} (root: ${root})`);
}
