/** The manager's top view (`?view=manager`) as rows: a ring per card, what
 *  waits on Eric, a lane per worker, and the goal's head. Pure: it reads
 *  what the store holds and imports types and pure helpers only.
 *
 *  Tones follow the view's palette: sky running or checking, lichen gated,
 *  held or waiting on Eric, moss passed or landed, rust failed, sent back
 *  or dropped, hair to come. A card's word is `cardStatus`'s; its tone is
 *  the palette's, which differs from `cardStatus`'s chip for a queued card
 *  (to come), a dropped one (rust) and a settled one that waits on Eric. */

import { SEP } from "../../src/core/backendid";
import { cardLanded, groupNeedsEric, isProjectCard, isProjectWait, projectStep } from "../../src/core/coordinator";
import type { RunGroup } from "../../src/core/group";
import { entryRefusal, followupRefusal, pickupRefusal } from "../../src/core/landing";
import { watchHolds } from "../../src/core/pr";
import {
  isFlowActive,
  isRunActive,
  type BranchTreeState,
  type BranchTreesInfo,
  type CoordTask,
  type Flow,
  type LandEntry,
  type LandingInfo,
  type LandingRun,
  type Loadout,
  type PrWatch,
  type Repo,
  type Run,
  type RunPrompt,
  type Sprout,
  type StepStatus,
} from "../../src/core/types";
import { managerOfRun, type StandingManager } from "../../src/core/standing";
import { repoTrees } from "./trees";
import { stageStrip, type StageMark } from "./sprouts";
import { cardCarries, cardCounts, cardStatus, childLine, coordTurn, stepLine } from "./coord";
import { gateWords, STEP_WORD } from "./flows";
import { groupWaiting } from "./groups";
import { backLine, inQueue, runLanding, sentBack, stoppedWhole, verdictWord } from "./landing";
import { equipTitle } from "./loadouts";

export type Tone = "sky" | "lichen" | "moss" | "rust" | "hair";
export interface Arc { label: string; tone: Tone }
export interface Ring { id: string; title: string; repo: string | null; word: string; tone: Tone; model: string | null; arcs: Arc[]; at: string | null; wave: number;
  /** a project card's ring: it starts no run, so it names no model */
  project: boolean }
export type NeedKind = "prompt" | "gate" | "landing" | "cards" | "project" | "group" | "memory";
export interface Need { key: string; kind: NeedKind; card: string | null; who: string; what: string; detail: string; since: number; runId?: string; prompt?: RunPrompt; flowId?: string; landingId?: string; canLand?: boolean;
  /** a project card's sprout, whose sheet the lane opens */
  sprout?: string;
  /** a best-of card's group, whose sheet holds the pick and the land */
  groupId?: string;
  /** a line the goal's standing manager proposed: the manager's qualified id and the proposal's (FR-089) */
  managerId?: string; proposalId?: string }
export type SayTarget = { kind: "steer"; runId: string } | { kind: "followup"; landingId: string } | { kind: "tree"; coordId: string; cardId: string; branch: string } | { kind: "none"; why: string };
/** The kept tree a card runs in: its branch, the tree's state once the page
 *  holds the trees list, and the tree's own card (a repo id) once there is one. */
export interface LaneTree { branch: string; state: BranchTreeState | null; cardId: string | null }
export interface Lane { id: string; title: string; word: string; tone: Tone; repo: string; branch: string | null; startedAt: number | null; live: string | null; steps: Arc[]; loadout: string | null; model: string | null; effort: string | null; skills: number; servers: number; equipTitle: string; files: string | null; runId: string | null;
  /** whether the card makes a new project (it carries no model, skills or servers), and its sprout's id, null before it starts */
  project: boolean; sprout: string | null; flowId: string | null; landingId: string | null;
  /** the best-of group the card started, null for any other card */
  groupId: string | null; canEquip: boolean; canStartNow: boolean; canStop: boolean; canResume: boolean; say: SayTarget; tree: LaneTree | null }
export interface Goal { text: string; model: string | null; effort: string | null; startedAt: number; working: number; waiting: number; held: boolean; ended: boolean }
export interface ManagerRows { goal: Goal; rings: Ring[]; needs: Need[]; lanes: Lane[] }
export interface ManagerInputs { runs: Record<string, Run>; flows: Record<string, Flow>; landing: LandingInfo; prs: readonly PrWatch[]; loadouts: readonly Loadout[];
  /** the kept trees by backend and the page's repos: without them a tree card's lane knows no state and no card */
  trees?: Readonly<Record<string, BranchTreesInfo>>; repos?: readonly Repo[];
  /** the incubator's sprouts by qualified id, for a project card's ring */
  sprouts?: Readonly<Record<string, Sprout>>;
  /** the standing managers, qualified as the store holds them: the goal's
   *  own (FR-089), whose proposed lines wait on Eric */
  managers?: readonly StandingManager[] }

const STEP_TONE: Record<StepStatus, Tone> = {
  running: "sky",
  checking: "sky",
  gated: "lichen",
  held: "lichen",
  passed: "moss",
  failed: "rust",
  pending: "hair",
  skipped: "hair",
};

const notStarted = (t: Pick<CoordTask, "state">): boolean => t.state === "proposed" || t.state === "queued";

/** "t2, homelab": the card and its repo as a person reads it, without the backend's name. */
const whoOf = (t: CoordTask): string => `${t.id}, ${isProjectCard(t) ? "new project" : (t.repo.split(SEP).pop() ?? t.repo)}`;

/** When a run last did something: its newest step, else its start. */
const lastAt = (r: Run): number => r.steps[r.steps.length - 1]?.at ?? r.startedAt;

/** The step run a flow has in hand: the current step's, else the newest
 *  earlier step's the page still holds. */
function stepRun(flow: Flow, runs: Record<string, Run>): Run | undefined {
  for (let i = Math.min(flow.current, flow.steps.length - 1); i >= 0; i--) {
    const id = flow.steps[i]?.runId;
    const r = id ? runs[id] : undefined;
    if (r) return r;
  }
  return undefined;
}

interface BranchOf {
  /** the branch's id: the record's, else the one the card or its run names */
  origin: string | undefined;
  rec: LandingRun | undefined;
  entry: LandEntry | undefined;
}

/** A card's branch and what the landing queue holds of it, found as the
 *  server finds them for a follow-up: the record by the branch's id or its
 *  latest run's, the entry by the record's id. */
function branchOf(task: CoordTask, run: Run | undefined, flow: Flow | undefined, landing: LandingInfo): BranchOf {
  const named = task.branch ?? run?.branch?.origin ?? flow?.branch?.origin;
  const rec = (named ? landing.runs.find((r) => r.id === named) : undefined) ?? (run ? landing.runs.find((r) => r.runId === run.id) : undefined);
  const origin = rec?.id ?? named;
  return { origin, rec, entry: origin ? landing.entries.find((e) => e.id === origin) : undefined };
}

/** Where a lane's say box sends: a steer into the run at work, a follow-up
 *  run on a settled branch the server would take, or why neither applies.
 *  For a flow card, `run` is the step run in hand. Each refusal is asked
 *  the server's way (`entryRefusal`, then `followupRefusal` with the PR
 *  watch's hold), so the box never offers a follow-up the server answers
 *  409; `busy` is false since a run at work is a steer above it. A card
 *  waiting on the usage reset takes no words: its own run carries on. */
export function sayTarget(task: CoordTask, run: Run | undefined, flow: Flow | undefined, landing: LandingInfo, prs: readonly PrWatch[] = []): SayTarget {
  const none = (why: string): SayTarget => ({ kind: "none", why });
  if (notStarted(task)) return none("it has not started");
  if (cardLanded(task)) return none("it has landed");
  if (flow?.status === "gated") return none("release or stop its gate first");
  // a person's words reach a Codex turn too, through turn/steer (FR-066)
  if (run && isRunActive(run)) return { kind: "steer", runId: run.id };
  if (task.limited === 0) return none("it carries on after the reset");
  if (flow && isFlowActive(flow)) return none("no step of its flow is at work just now");
  const { origin, rec, entry } = branchOf(task, run, flow, landing);
  // the queue's hold comes ahead of a stopped flow, whose pickup it refuses too
  const held = entryRefusal(entry);
  if (held) return none(held);
  if (flow?.status === "stopped") return none("pick its flow up first");
  if (!origin) return none("it has no branch to follow up on");
  // the page names the branch by its card, not by canopy's id for it
  if (!rec) return none(task.outcome === "dropped" ? "its branch was dropped" : "canopy no longer holds its branch; it was dropped or never ran");
  // a stopped flow was answered above, so it needs no flowStopped here
  const refused = followupRefusal(rec, entry, false, origin, { pr: watchHolds(prs.find((w) => w.id === origin)) });
  if (refused) return none(refused.error);
  return { kind: "followup", landingId: rec.id };
}

/** Where a tree card's say box sends: a steer into the run at work, or a
 *  follow-up run in the card's kept tree (`POST /api/coordinator/followup`,
 *  which refuses with its own words what the tree no longer takes). */
export function treeSayTarget(task: CoordTask, run: Run | undefined, coord: Run): SayTarget {
  const none = (why: string): SayTarget => ({ kind: "none", why });
  if (notStarted(task)) return none("it has not started");
  // the server answers 409 for a card with no run or no tree of its own
  if (!task.run || !task.treeRepo) return none("it never ran in its tree");
  if (run && isRunActive(run)) return { kind: "steer", runId: run.id };
  if (task.limited === 0) return none("it carries on after the reset");
  if (!isRunActive(coord)) return none("its goal has ended");
  return { kind: "tree", coordId: coord.id, cardId: task.id, branch: task.tree ?? "" };
}

/** the backend an id carries, "" for the home backend's bare ids */
const prefixOf = (id: string): string => (id.includes(SEP) ? id.slice(0, id.indexOf(SEP)) : "");

/** A tree card's tree: its state from the trees list, and its own card, the
 *  repo the server set when the run started, else the scanned repo at the
 *  tree's folder on the card's backend. */
function laneTree(task: CoordTask, at: ManagerInputs): LaneTree | null {
  if (!task.tree) return null;
  const found = repoTrees(at.trees ?? {}, task.repo)?.trees.find((t) => t.branch === task.tree);
  const named = task.treeRepo ?? (found ? (at.repos ?? []).find((r) => r.path === found.dir && prefixOf(r.id) === prefixOf(task.repo))?.id : undefined) ?? null;
  // a tree merged or removed after its card ran leaves no card to open
  const cardId = named !== null && at.repos && !at.repos.some((r) => r.id === named) ? null : named;
  return { branch: task.tree, state: found?.state ?? null, cardId };
}

/** Whom the manager chat's box speaks to, from the card Eric picked in its
 *  "to" list (`to`, "" for the manager). `options` are the lanes that take
 *  words now, and the picked lane whatever it takes. A picked lane that
 *  stops taking words stays picked, with `shut` saying why, so a draft
 *  never goes to the manager unless Eric picks the manager. A picked card
 *  no longer on the goal leaves the manager. */
export function chatAim(lanes: readonly Lane[], to: string): { options: Lane[]; lane?: Lane; shut?: string } {
  const lane = to ? lanes.find((l) => l.id === to) : undefined;
  const options = lanes.filter((l) => l.say.kind !== "none" || l === lane);
  if (!lane) return { options };
  if (lane.say.kind !== "none") return { options, lane };
  return { options, lane, shut: `${lane.id} takes no words now: ${lane.say.why}. Pick the manager or another worker to send this.` };
}

/** Each card's wave by `after`: 0 with nothing it waits for here, else one
 *  past the highest wave it names. A card met again inside a cycle counts
 *  as wave 0 there, and no wave passes the card count. */
export function waves(tasks: readonly CoordTask[]): Map<string, number> {
  const byId = new Map(tasks.map((t) => [t.id, t]));
  const done = new Map<string, number>();
  const visiting = new Set<string>();
  const wave = (id: string): number => {
    const known = done.get(id);
    if (known !== undefined) return known;
    if (visiting.has(id)) return 0;
    visiting.add(id);
    let w = 0;
    for (const a of byId.get(id)?.after ?? []) if (byId.has(a)) w = Math.max(w, wave(a) + 1);
    visiting.delete(id);
    const capped = Math.min(w, tasks.length);
    done.set(id, capped);
    return capped;
  };
  return new Map(tasks.map((t) => [t.id, wave(t.id)]));
}

/** A goal in words: the coordinator's first message, else its note. */
export const goalText = (coord: Run): string => coord.steps.find((s) => s.kind === "user" && s.text)?.text ?? coord.note;

/** The coordinators still going, newest first. */
export function liveCoordinators(runs: Record<string, Run>): Run[] {
  return Object.values(runs)
    .filter((r) => r.action === "coordinate" && isRunActive(r))
    .sort((a, b) => b.startedAt - a.startedAt);
}

/** What one card has in the store. */
interface Work {
  task: CoordTask;
  run: Run | undefined;
  flow: Flow | undefined;
  /** who works for the card: its run, or its flow's step run in hand */
  worker: Run | undefined;
  branch: BranchOf;
  /** the run whose branch the landing queue holds, once no flow works on it:
   *  the card's run, or the record's latest run (a flow hands its branch
   *  over by its last step's run) */
  landed: Run | undefined;
  group: RunGroup | undefined;
  /** a project card's sprout, once the page holds it */
  sprout: Sprout | undefined;
}

function workOf(task: CoordTask, at: ManagerInputs): Work {
  const run = task.run ? at.runs[task.run] : undefined;
  const flow = task.flow ? at.flows[task.flow] : undefined;
  const worker = flow ? stepRun(flow, at.runs) : run;
  const branch = branchOf(task, worker, flow, at.landing);
  const landed = flow && isFlowActive(flow) ? undefined : (run ?? (branch.rec ? at.runs[branch.rec.runId] : undefined));
  const group = task.group ? at.landing.groups?.find((g) => g.id === task.group) : undefined;
  const sprout = task.sprout !== undefined ? at.sprouts?.[task.sprout] : undefined;
  return { task, run, flow, worker, branch, landed, group, sprout };
}

/* ---------- rings ---------- */

/** A propose card's plan: waiting on Eric's approval, approved, turned down. */
function planTone(task: CoordTask, run: Run | undefined): Tone {
  if (!run) return notStarted(task) ? "hair" : task.outcome === "plan turned down" ? "rust" : task.state === "running" ? "sky" : task.state === "done" ? "moss" : "hair";
  switch (run.proposalState) {
    case "approved":
    case "approved-auto":
      return "moss";
    case "waiting":
      return "lichen";
    case "turned down":
      return "rust";
    case "sent back":
      return isRunActive(run) ? "sky" : "rust";
    case undefined:
      break;
  }
  if (isRunActive(run)) return run.prompt?.kind === "proposal" ? "lichen" : "sky";
  if (run.status === "limited") return "lichen";
  return run.status === "failed" || run.status === "stopped" ? "rust" : "moss";
}

/** The build: sky while the run works, moss once its branch settled
 *  ready, rust when it failed, stopped or left changes uncommitted. A run
 *  the usage limit holds is lichen. Without the run, its branch's record
 *  says, else the card. */
function buildTone(task: CoordTask, run: Run | undefined, rec: LandingRun | undefined): Tone {
  if (run && isRunActive(run)) return "sky";
  if (run?.status === "failed" || run?.status === "stopped") return "rust";
  if (run?.status === "limited") return "lichen";
  switch (rec?.state ?? run?.branch?.state) {
    case "working":
      return "sky";
    case "ready":
    case "nothing":
      return "moss";
    case "stopped":
    case "uncommitted":
      return "rust";
    case undefined:
      break;
  }
  if (task.state === "done") return "moss";
  if (task.state === "running") return "sky";
  return task.state === "failed" ? "rust" : "hair";
}

/** The land: hair until ready, lichen while its verdict waits for Eric, it
 *  was sent back or it waits on the judge, sky while the queue works it
 *  (or a ready branch waits to be sorted or queued, or its PR is open),
 *  moss once landed, rust once dropped or its PR closed. */
function landTone(task: CoordTask, b: BranchOf, watch: PrWatch | undefined): Tone {
  const { rec, entry } = b;
  if (entry?.state === "landed" || cardLanded(task)) return "moss";
  if (entry && (entry.state === "judge" || sentBack(entry))) return "lichen";
  if (entry && inQueue(entry)) return "sky";
  if (task.state === "dropped" || task.outcome === "dropped") return "rust";
  if (rec?.pr !== undefined) {
    const s = watch?.state?.status;
    return s === "merged" ? "moss" : s === "closed" ? "rust" : "sky";
  }
  if (rec?.state === "ready") return rec.review && rec.review.verdict !== "auto" ? "lichen" : "sky";
  return "hair";
}

/** A plain run's lifecycle: plan (a propose card only), build, land. The
 *  build waits while the plan has not been approved. */
function lifeArcs(w: Work, watch: PrWatch | undefined): Arc[] {
  const run = w.run ?? w.landed;
  const plan = w.task.action === "propose" ? planTone(w.task, run) : null;
  const build = plan !== null && plan !== "moss" ? "hair" : buildTone(w.task, run, w.branch.rec);
  // a tree card's work stays in its tree, so it has no landing: its last arc is the tree
  const last: Arc = w.task.tree ? { label: "tree", tone: w.task.state === "done" ? "moss" : w.task.state === "failed" ? "rust" : "hair" } : { label: "land", tone: landTone(w.task, w.branch, watch) };
  return [...(plan !== null ? [{ label: "plan", tone: plan }] : []), { label: "build", tone: build }, last];
}

/** "2/3": the first arc not passed yet, or the last when all have. */
function inHand(arcs: readonly Arc[]): string | null {
  if (arcs.length === 0) return null;
  const i = arcs.findIndex((a) => a.tone !== "moss");
  return `${i < 0 ? arcs.length : i + 1}/${arcs.length}`;
}

const MARK_TONE: Record<StageMark, Tone> = { done: "moss", now: "sky", stuck: "lichen", todo: "hair" };

/** A project card's arcs: its sprout's stages, all moss once the card is
 *  done, and once it failed the stage it ended at rust (a rejected or
 *  stopped sprout marks that stage stuck, which is lichen only while a
 *  park waits on Eric). Before the page holds the sprout, one hair arc. */
function projectArcs(w: Work): Arc[] {
  if (!w.sprout) return [{ label: "incubator", tone: w.task.state === "done" ? "moss" : w.task.state === "failed" ? "rust" : "hair" }];
  const { state } = w.task;
  return stageStrip(w.sprout).map(({ stage, mark }) => ({ label: stage, tone: state === "done" ? "moss" : state === "failed" && (mark === "now" || mark === "stuck") ? "rust" : MARK_TONE[mark] }));
}

/** The words a project card waits on Eric with, or null: the sprout's own
 *  when the page holds it, else the card's outcome. */
function projectAsk(w: Work): string | null {
  if (!isProjectCard(w.task) || w.task.state !== "running") return null;
  if (w.sprout) {
    const step = projectStep(w.sprout);
    return "wait" in step && step.needsYou ? step.wait : null;
  }
  return isProjectWait(w.task.outcome) ? (w.task.outcome ?? null) : null;
}

/** When a project card's wait on Eric began: the questions' arrival, the
 *  park's start or the hand-off's review, else the sprout's last change for
 *  a record from before those were kept. With no sprout in the page the
 *  start is not known, so the need sorts after every one whose start is. */
function projectSince(w: Work): number {
  const s = w.sprout;
  if (!s) return Number.MAX_SAFE_INTEGER;
  switch (s.status) {
    case "clarifying":
      return s.questionsAt ?? s.updatedAt;
    case "parked":
      return s.parkedAt ?? s.updatedAt;
    case "approving":
      return s.handOff?.at ?? s.updatedAt;
    default:
      return s.updatedAt;
  }
}

/** A card's arcs: its flow's steps, else its lifecycle. */
function arcsOf(w: Work, prs: readonly PrWatch[]): { arcs: Arc[]; at: string | null } {
  if (isProjectCard(w.task)) {
    const arcs = projectArcs(w);
    return { arcs, at: notStarted(w.task) ? null : inHand(arcs) };
  }
  const f = w.flow;
  if (f && f.steps.length > 0) return { arcs: f.steps.map((s) => ({ label: s.name, tone: STEP_TONE[s.status] })), at: `${Math.min(f.current, f.steps.length - 1) + 1}/${f.steps.length}` };
  const watch = w.branch.origin ? prs.find((p) => p.id === w.branch.origin) : undefined;
  const arcs = lifeArcs(w, watch);
  return { arcs, at: notStarted(w.task) ? null : inHand(arcs) };
}

/** The card's tone: proposed waits on Eric's start, queued is to come,
 *  failed and dropped are rust, a branch sent back is rust, anything else
 *  waiting on Eric is lichen, else done is moss and running sky. */
function cardTone(task: CoordTask, asks: boolean, entry: LandEntry | undefined): Tone {
  switch (task.state) {
    case "proposed":
      return "lichen";
    case "queued":
      return "hair";
    case "failed":
      // a group that needs Eric's pick settles its card failed; it waits on him
      return asks && groupNeedsEric(task) ? "lichen" : "rust";
    case "dropped":
      return "rust";
    case "running":
    case "done":
      if (entry && sentBack(entry)) return "rust";
      if (asks) return "lichen";
      return task.state === "done" ? "moss" : "sky";
  }
}

/* ---------- needs ---------- */

function promptWords(p: RunPrompt): { what: string; detail: string } {
  switch (p.kind) {
    case "proposal":
      return { what: "Plan waits for your approval", detail: stepLine({ id: p.id, at: 0, kind: "text", text: p.plan }) };
    case "question":
      return { what: p.questions.length === 1 ? "Asks you a question" : `Asks you ${p.questions.length} questions`, detail: p.questions[0]?.question ?? "" };
    case "permission":
      return { what: `Asks to use ${p.tool}`, detail: p.title };
  }
}

/** A prompt a run waits on, the coordinator's (no card) or a worker's. */
function promptNeed(r: Run | undefined, task: CoordTask | null, flowId?: string): Need | null {
  if (!r?.prompt || !isRunActive(r)) return null;
  return {
    key: `prompt:${r.id}:${r.prompt.id}`,
    kind: "prompt",
    card: task?.id ?? null,
    who: task ? whoOf(task) : "manager",
    ...promptWords(r.prompt),
    since: lastAt(r),
    runId: r.id,
    prompt: r.prompt,
    ...(flowId ? { flowId } : {}),
  };
}

/** A card's flow parked at a gate, from when its step's run ended. */
function gateNeed(task: CoordTask, flow: Flow, runs: Record<string, Run>): Need | null {
  if (flow.status !== "gated") return null;
  const s = flow.steps[flow.current];
  const ended = s?.runId ? runs[s.runId]?.endedAt : undefined;
  return {
    key: `gate:${flow.id}`,
    kind: "gate",
    card: task.id,
    who: whoOf(task),
    what: s ? `${s.name}: ${STEP_WORD[s.status]}` : `${flow.verb}: waiting for you`,
    detail: s?.reason ?? gateWords(flow).title ?? "",
    since: ended ?? flow.startedAt,
    flowId: flow.id,
    ...(s?.runId ? { runId: s.runId } : {}),
  };
}

/** Where a card's branch stands in the landing queue, as far as Eric's say
 *  goes. `runLanding` reads it when the page holds the branch's run; once
 *  the runner has let the run go (it keeps only so many finished ones), the
 *  record and the entry the queue still holds say the same alone. */
interface LandView {
  canLand: boolean;
  /** sent back with no fix going */
  canFix: boolean;
  entry: LandEntry | undefined;
  /** the verdict in words, once sorted */
  verdict: string | undefined;
  /** the branch's latest run */
  runId: string | undefined;
  /** when the branch settled ready */
  readyAt: number;
}

function landView(w: Work, landing: LandingInfo): LandView | null {
  const { rec, entry } = w.branch;
  const r = w.landed;
  if (r) {
    const rl = runLanding(r, landing);
    if (!rl) return null;
    return { canLand: rl.canLand, canFix: rl.canFix, entry: rl.entry, verdict: rl.verdict, runId: r.id, readyAt: rec?.review?.at ?? rec?.endedAt ?? r.endedAt ?? r.startedAt };
  }
  if (w.flow && isFlowActive(w.flow)) return null;
  if (!rec && !entry) return null;
  const readyAt = rec?.review?.at ?? rec?.endedAt ?? rec?.startedAt ?? 0;
  if (entry) return { canLand: false, canFix: sentBack(entry) && entry.fixing === undefined, entry, verdict: undefined, runId: rec?.runId, readyAt };
  if (!rec || rec.pr !== undefined) return null;
  // a best-of-N member lands only as its group's picked winner
  const group = rec.group ? landing.groups?.find((g) => g.id === rec.group) : undefined;
  const outOfGroup = group !== undefined && (group.state !== "picked" || group.winner !== rec.id);
  const canLand = !outOfGroup && (rec.state === "ready" || stoppedWhole(rec));
  return { canLand, canFix: false, entry: undefined, verdict: canLand && rec.review ? verdictWord(rec) : undefined, runId: rec.runId, readyAt };
}

/** A card's branch the queue leaves to Eric: a verdict of land or approve,
 *  sent back with no fix going, or held for the judge. */
function landingNeed(w: Work, landing: LandingInfo): Need | null {
  const v = landView(w, landing);
  const id = v?.entry?.id ?? w.branch.origin;
  if (!v || !id) return null;
  const base = { key: `landing:${id}`, kind: "landing" as const, card: w.task.id, who: whoOf(w.task), landingId: id, ...(v.runId ? { runId: v.runId } : {}) };
  const verdict = w.branch.rec?.review?.verdict;
  if (v.canLand && (verdict === "land" || verdict === "approve")) {
    return { ...base, what: verdict === "approve" ? "Waits for your approval to land" : "Waits for your land", detail: v.verdict ?? "", since: v.readyAt, canLand: true };
  }
  if (v.canFix && v.entry) return { ...base, what: "Sent back from the landing queue", detail: backLine(v.entry), since: v.entry.updatedAt, canLand: false };
  if (v.entry?.state === "judge") return { ...base, what: "A scenario waits for a judge", detail: v.entry.reason ?? "", since: v.entry.updatedAt, canLand: false };
  return null;
}

/** A best-of card's group that waits on Eric: it settled with no winner
 *  it could pick alone, or its picked winner waits for his land. Dated from
 *  when the last of its members settled, else from the group's start. */
function groupNeed(w: Work, landing: LandingInfo): Need | null {
  const g = w.group;
  if (!g) return null;
  // a member settles when its run ends and its branch is sorted, whichever is later
  const settled = g.members.map((m) => {
    const r = landing.runs.find((x) => x.id === m.origin);
    return Math.max(r?.endedAt ?? 0, r?.review?.at ?? 0);
  });
  const base = { key: `group:${g.id}`, kind: "group" as const, card: w.task.id, who: whoOf(w.task), groupId: g.id, since: Math.max(g.startedAt, ...settled) };
  if (g.state === "needs-you") return { ...base, what: `Best of ${g.expectedMembers} waits for your pick`, detail: g.reason ?? "" };
  if (groupWaiting(g, landing)) return { ...base, what: "Its picked winner waits for your land", detail: (g.winner ? g.scores?.[g.winner]?.branch : undefined) ?? "" };
  return null;
}

/** Everything of one card that waits on Eric: prompts on its run, its
 *  group's member runs and its flow's step runs, its flow's gate, its
 *  group's pick or land, its branch's landing. */
function cardNeeds(w: Work, at: ManagerInputs): Need[] {
  const ask = projectAsk(w);
  if (ask !== null) return [{ key: `project:${w.task.id}`, kind: "project", card: w.task.id, who: whoOf(w.task), what: ask, detail: "", since: projectSince(w), ...(w.task.sprout !== undefined ? { sprout: w.task.sprout } : {}) }];
  const out: (Need | null)[] = [promptNeed(w.run, w.task)];
  for (const m of w.group?.members ?? []) out.push(promptNeed(at.runs[m.run], w.task));
  out.push(groupNeed(w, at.landing));
  if (w.flow) {
    const flowId = w.flow.id;
    for (const s of w.flow.steps) out.push(promptNeed(s.runId ? at.runs[s.runId] : undefined, w.task, flowId));
    out.push(gateNeed(w.task, w.flow, at.runs));
  }
  out.push(landingNeed(w, at.landing));
  return out.filter((n): n is Need => n !== null);
}

/* ---------- the view ---------- */

/** The model a run works on: its settings, else what its loadout resolved to. */
const modelOf = (r: Run | undefined): string | undefined => r?.agentSettings?.model ?? r?.equip?.model;
const effortOf = (r: Run | undefined): string | undefined => r?.agentSettings?.effort ?? r?.equip?.effort;

/** What a card's worker carries: the worker run's own settings and equip,
 *  else the card's equip, else its loadout's in kit.json. */
interface Carried {
  loadout: string | null;
  model: string | null;
  effort: string | null;
  skills: number;
  servers: number;
  title: string;
}

/** what a project card carries: it starts no run, so nothing */
const NO_CARRY: Carried = { loadout: null, model: null, effort: null, skills: 0, servers: 0, title: "" };

function carriedOf(w: Work, loadouts: readonly Loadout[]): Carried {
  const { task, worker } = w;
  if (isProjectCard(task)) return NO_CARRY;
  const equip = worker?.equip;
  const name = equip?.loadout ?? task.equip?.loadout;
  const lo = name ? loadouts.find((l) => l.name === name) : undefined;
  return {
    loadout: name ?? null,
    model: modelOf(worker) ?? task.equip?.model ?? lo?.model ?? null,
    effort: effortOf(worker) ?? task.equip?.effort ?? lo?.effort ?? null,
    skills: equip?.skills.length ?? task.equip?.skills?.length ?? lo?.skills.length ?? 0,
    servers: equip?.mcp.length ?? task.equip?.mcp?.length ?? lo?.mcp.length ?? 0,
    title: equip ? equipTitle(equip) : (cardCarries(task).loadout?.title ?? ""),
  };
}

/** How a card reads on its ring and its lane. */
interface Look {
  word: string;
  tone: Tone;
  /** `cardStatus`'s line under the card */
  line: string;
  arcs: Arc[];
  at: string | null;
  carried: Carried;
}

function laneOf(w: Work, coord: Run, at: ManagerInputs, look: Look): Lane {
  const { task, run, flow, worker } = w;
  const live = (() => {
    if (!flow || !isFlowActive(flow)) return look.line;
    const s = flow.steps[flow.current];
    const sr = s?.runId ? at.runs[s.runId] : undefined;
    const line = sr ? childLine(sr) : "";
    return s && line ? `${s.name}: ${line}` : look.line;
  })();
  const say = isProjectCard(task) ? { kind: "none" as const, why: "its project is in the incubator; open project answers it" } : task.tree ? treeSayTarget(task, worker, coord) : sayTarget(task, worker, flow, at.landing, at.prs);
  const fresh = notStarted(task);
  const c = look.carried;
  return {
    id: task.id,
    title: task.title,
    word: look.word,
    tone: look.tone,
    repo: isProjectCard(task) ? "new project" : task.repo,
    branch: run?.branch?.name ?? flow?.branch?.name ?? w.branch.rec?.branch ?? null,
    startedAt: run?.startedAt ?? flow?.startedAt ?? null,
    live: live || null,
    steps: look.arcs,
    loadout: c.loadout,
    model: c.model,
    effort: c.effort,
    skills: c.skills,
    servers: c.servers,
    equipTitle: c.title,
    // the goal's files the card's worker takes (FR-067)
    files: cardCarries(task).files ?? null,
    runId: task.run ?? null,
    project: isProjectCard(task),
    sprout: task.sprout ?? null,
    flowId: task.flow ?? null,
    landingId: w.branch.rec?.id ?? null,
    groupId: task.group ?? null,
    // an ended goal's cards no longer change: no equip, no start
    canEquip: fresh && !isProjectCard(task) && isRunActive(coord),
    canStartNow: fresh && !coord.held && isRunActive(coord),
    canStop: (run !== undefined && isRunActive(run)) || (flow !== undefined && isFlowActive(flow)),
    // a resume is a follow-up with no words, so it applies where the server
    // takes one; a stopped flow's pickup where the server takes that: no
    // landing entry on its branch and no PR the PR watch holds
    canResume:
      (run?.status === "stopped" && (say.kind === "followup" || say.kind === "tree")) ||
      (flow?.status === "stopped" && flow.branch !== undefined && pickupRefusal(w.branch.entry, false, watchHolds(at.prs.find((p) => p.id === w.branch.origin))) === null),
    say,
    tree: laneTree(task, at),
  };
}

/** a best-of group still at work: its members, their scoring or its review */
const GROUP_AT_WORK: ReadonlySet<RunGroup["state"]> = new Set(["working", "scoring", "reviewing"]);

/** Whether a card's worker is at work: its run, its flow short of a gate,
 *  its best-of group before a pick, or a running project card's sprout. A
 *  gate, a group's pick and a project's wait on Eric count under waiting
 *  instead. */
const atWork = (w: Work): boolean =>
  (w.run !== undefined && isRunActive(w.run)) ||
  (w.flow !== undefined && isFlowActive(w.flow) && w.flow.status !== "gated") ||
  (w.group !== undefined && GROUP_AT_WORK.has(w.group.state)) ||
  (isProjectCard(w.task) && w.task.state === "running" && projectAsk(w) === null);

/** The manager's own state in a word: ended, held, waiting on Eric, or at work. */
function managerLook(coord: Run, asks: boolean): { word: string; tone: Tone } {
  if (!isRunActive(coord)) return coord.status === "failed" ? { word: "failed", tone: "rust" } : { word: "ended", tone: "hair" };
  if (coord.held) return { word: "held", tone: "lichen" };
  if (asks) return { word: "needs you", tone: "lichen" };
  return { word: coord.status === "working" ? "working" : "idle", tone: "sky" };
}

/** The lines the goal's standing manager proposed for its memory, each a
 *  thing for Eric to keep or drop, from the oldest (FR-089). A goal that
 *  runs under no standing manager has none. The ids are the page's, so a
 *  goal's run matches the coordinator's own id on any backend. */
export function memoryNeeds(coord: Pick<Run, "id">, managers: readonly StandingManager[]): Need[] {
  const m = managerOfRun(managers, coord.id);
  if (!m) return [];
  return m.proposed.map((p) => ({
    key: `memory:${m.id}:${p.id}`,
    kind: "memory",
    card: null,
    who: m.name,
    what: `wants to remember: ${p.text}`,
    detail: "",
    since: p.at,
    managerId: m.id,
    proposalId: p.id,
  }));
}

/** The top view of one coordinator's goal. */
export function managerRows(coord: Run, at: ManagerInputs): ManagerRows {
  const tasks = coord.tasks ?? [];
  const works = tasks.map((t) => workOf(t, at));
  const wave = waves(tasks);

  // the manager's own come before a card's at the same moment, then card order
  const found: { need: Need; order: number }[] = [];
  const own = promptNeed(coord, null);
  if (own) found.push({ need: own, order: -1 });
  const turn = isRunActive(coord) ? coordTurn(coord) : null;
  if (turn) {
    const detail = tasks.filter((t) => t.state === "proposed").map((t) => `${t.id} ${t.title}`).join("; ");
    found.push({ need: { key: `cards:${coord.id}`, kind: "cards", card: null, who: "manager", what: turn, detail, since: lastAt(coord) }, order: -1 });
  }
  for (const need of memoryNeeds(coord, at.managers ?? [])) found.push({ need, order: -1 });
  works.forEach((w, i) => {
    for (const need of cardNeeds(w, at)) found.push({ need, order: i });
  });
  // one item per key: a run can be both a card's and its flow's step's
  const byKey = new Map<string, { need: Need; order: number }>();
  for (const f of found) if (!byKey.has(f.need.key)) byKey.set(f.need.key, f);
  const needs = [...byKey.values()].sort((a, b) => a.need.since - b.need.since || a.order - b.order).map(({ need }) => need);

  const model = modelOf(coord) ?? null;
  const cards = works.map((w) => {
    const status = cardStatus(w.task, w.run ?? w.landed, at.landing, at.prs, w.group, w.flow);
    const tone = cardTone(w.task, needs.some((x) => x.card === w.task.id), w.branch.entry);
    const look: Look = { word: status.word, tone, line: status.line, ...arcsOf(w, at.prs), carried: carriedOf(w, at.loadouts) };
    return { w, look };
  });
  const n = tasks.length;
  const manager: Ring = {
    id: "manager",
    title: cardCounts(tasks),
    repo: null,
    ...managerLook(coord, needs.some((x) => x.card === null)),
    model,
    arcs: cards.map(({ w, look }) => ({ label: w.task.id, tone: look.tone })),
    at: `${n} ${n === 1 ? "card" : "cards"}`,
    wave: 0,
    project: false,
  };
  const rings: Ring[] = [
    manager,
    ...cards.map(({ w, look }): Ring => ({ id: w.task.id, title: w.task.title, repo: isProjectCard(w.task) ? "new project" : w.task.repo, word: look.word, tone: look.tone, model: look.carried.model, arcs: look.arcs, at: look.at, wave: wave.get(w.task.id) ?? 0, project: isProjectCard(w.task) })),
  ];
  const lanes = cards.map(({ w, look }) => laneOf(w, coord, at, look));
  return {
    goal: {
      text: goalText(coord),
      model,
      effort: effortOf(coord) ?? null,
      startedAt: coord.startedAt,
      working: works.filter(atWork).length,
      waiting: needs.length,
      held: coord.held === true,
      ended: !isRunActive(coord),
    },
    rings,
    needs,
    lanes,
  };
}

/* ---------- end goal's second press ---------- */

/** A second press sooner than this after the first is the rest of a
 *  double click or a double tap, not a decision. */
export const CONFIRM_GAP_MS = 500;
/** How long a first press stays armed. Safari never moves focus off a
 *  pressed button, so a blur alone would leave it armed. */
export const CONFIRM_WAIT_MS = 4000;

/** A press on a button that asks twice, such as "end goal": the first
 *  press arms it (`armedAt`, when), and a second while armed goes. A second
 *  within `CONFIRM_GAP_MS` does nothing, and an arming older than
 *  `CONFIRM_WAIT_MS` has lapsed, so that press arms it again. */
export function confirmPress(armedAt: number | null, now: number): { armedAt: number | null; go: boolean } {
  if (armedAt === null || now - armedAt >= CONFIRM_WAIT_MS) return { armedAt: now, go: false };
  if (now - armedAt < CONFIRM_GAP_MS) return { armedAt, go: false };
  return { armedAt: null, go: true };
}

/* ---------- the address on a change of view ---------- */

/** The address a change of view goes to from `href`: `view` set (none for
 *  the git view), and `project`, the top view's goal (`run`), its new box
 *  (`new`, `kind`, `for`) and a project's sheet (`sprout`) dropped, since they
 *  belong to the view being left. Only the whole page changes view: a
 *  window of one thing opens the page on the view instead (App.tsx). */
export function viewAddress(href: string, next: string): string {
  const url = new URL(href);
  if (next === "git") url.searchParams.delete("view");
  else url.searchParams.set("view", next);
  for (const key of ["project", "new", "kind", "for", "sprout", "run"]) url.searchParams.delete(key);
  return url.toString();
}
