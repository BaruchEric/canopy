import { describe, expect, test } from "bun:test";
import {
  handOffFlag,
  handOffText,
  scriptsFlag,
  showPath,
  ANSWERS_FILE,
  HAND_OFF,
  branchPushRefusal,
  extendBranch,
  githubRepo,
  repoPage,
  hostLine,
  workRefusal,
  NOTE_FILES,
  SEED_FILES,
  judgeAnswersText,
  runAnswerRecord,
  runAnswersSummary,
  seedAnswersText,
  splitAnswer,
  withStoredAnswers,
  answersText,
  briefTitle,
  holdsSlot,
  inputKindOf,
  inputType,
  inputsIndex,
  isSeedId,
  lastDone,
  localStamp,
  nextWorkflow,
  parsePick,
  parseQuestions,
  pickRefusal,
  phaseRefusal,
  parseSproutRecord,
  parseSummaries,
  safeInputName,
  SHIP,
  sproutEnded,
  statusFor,
  sproutSlug,
  sproutTitle,
  withInputsRead,
  withWorkspaceRead,
  withRecordRead,
  withShell,
  recordLine,
  workspaceLine,
  urlWithoutSecret,
  withSummaries,
} from "./sprout";
import type { FlowDigest, InputEntry, Sprout, SproutRetro, Workflow } from "./types";
// what a retro leaves in a seed (core/retro.ts, gone with the TypeScript server)
const RETRO_FILES = [".canopy/retro.md", ".canopy/advice.json"];

const at = new Date(2026, 9, 1, 14, 3).getTime();

const entry = (n: number, kind: InputEntry["kind"], name: string, extra: Partial<InputEntry> = {}): InputEntry => ({
  n,
  kind,
  name,
  label: name,
  type: "text/plain",
  at,
  via: "sheet",
  bytes: 2048,
  summary: "",
  processed: false,
  ...extra,
});

const sprout = (extra: Partial<Sprout> = {}): Sprout => ({
  id: "sp_0123456789ab",
  slug: "s",
  title: "s",
  status: "queued",
  repoId: "_incubator/s",
  seedPath: "/root/_incubator/s",
  prepared: true,
  inputs: [],
  clarified: false,
  reclarify: false,
  flows: [],
  spent: { runs: 0, workMs: 0 },
  createdAt: 1,
  updatedAt: 1,
  ...extra,
});

describe("sproutSlug", () => {
  test("the first words, lowercase, without the small ones", () => {
    expect(sproutSlug("A tiny app for the laundromat's change machine!", "sp_0123456789ab", () => false)).toBe(
      "tiny-app-laundromat-s-change-machine",
    );
  });
  test("accents fold and the length is capped", () => {
    const slug = sproutSlug("Café menu builder with extremely long words everywhere you look", "sp_0123456789ab", () => false);
    expect(slug.startsWith("cafe-menu-builder")).toBe(true);
    expect(slug.length).toBeLessThanOrEqual(40);
    expect(slug.endsWith("-")).toBe(false);
  });
  test("a voice memo alone gets a name from the id", () => {
    expect(sproutSlug("", "sp_0123456789ab", () => false)).toBe("idea-012345");
  });
  test("a taken name gets -2, then -3", () => {
    const taken = new Set(["notes", "notes-2"]);
    expect(sproutSlug("notes", "sp_0123456789ab", (s) => taken.has(s))).toBe("notes-3");
  });
});

describe("titles", () => {
  test("the first line, heading marks dropped, cut at a word", () => {
    expect(sproutTitle("# Laundry tracker\nmore", "x")).toBe("Laundry tracker");
    expect(sproutTitle("", "voice.webm")).toBe("voice.webm");
    expect(sproutTitle("", "")).toBe("a new project");
    const long = sproutTitle("word ".repeat(40), "x");
    expect(long.length).toBeLessThanOrEqual(80);
    expect(long.endsWith("…")).toBe(true);
  });
  test("briefTitle reads the first # heading", () => {
    expect(briefTitle("intro\n# Change counter\n\nbody")).toBe("Change counter");
    expect(briefTitle("no heading")).toBeNull();
  });
});

describe("inputType", () => {
  test("parameters drop and the kinds canopy takes pass", () => {
    expect(inputType("audio/webm;codecs=opus", "voice.webm")).toBe("audio/webm");
    expect(inputType("audio/mp4", "voice.m4a")).toBe("audio/mp4");
    expect(inputType("image/png", "shot.png")).toBe("image/png");
    expect(inputType("application/pdf", "a.pdf")).toBe("application/pdf");
    expect(inputType("text/plain", "a.txt")).toBe("text/plain");
  });
  test("an empty or generic type is read off the extension", () => {
    expect(inputType("", "notes.md")).toBe("text/markdown");
    expect(inputType("application/octet-stream", "notes.md")).toBe("text/markdown");
    expect(inputType("text/x-markdown", "notes.markdown")).toBe("text/markdown");
  });
  test("anything else is refused", () => {
    expect(inputType("application/zip", "a.zip")).toBeNull();
    expect(inputType("", "run.sh")).toBeNull();
  });
  test("the kind follows the type", () => {
    expect(inputKindOf("audio/mpeg")).toBe("audio");
    expect(inputKindOf("image/heic")).toBe("image");
    expect(inputKindOf("application/pdf")).toBe("file");
  });
});

describe("input names and the index", () => {
  test("a numbered, flat, safe name", () => {
    expect(safeInputName(3, "My Voice: memo.webm")).toBe("003-My-Voice-memo.webm");
    expect(safeInputName(12, "../../etc/passwd")).toBe("012-passwd");
    expect(safeInputName(1, "...")).toBe("001-input");
  });
  test("localStamp is the local wall clock", () => {
    expect(localStamp(at)).toBe("2026-10-01 14:03");
  });
  test("the index lists every entry and reads back its summaries", () => {
    const entries = [
      entry(1, "text", "001-text.md", { summary: "a change counter", processed: true }),
      entry(2, "url", "002-link.url", { label: "https://example.com/a:b" }),
      entry(3, "audio", "003-voice.webm", { note: "not transcribed: no speech model" }),
    ];
    const md = inputsIndex(entries);
    expect(md).toContain("- [1] text 001-text.md: a change counter");
    expect(md).toContain("- [2] url 002-link.url: not summarized yet");
    expect(md).toContain("  2 KB, from the page, 2026-10-01 14:03, https://example.com/a:b");
    expect(md).toContain("- [3] audio 003-voice.webm: not transcribed: no speech model");
    // clarify fills a summary in; the placeholders read as nothing
    const written = md.replace("002-link.url: not summarized yet", "002-link.url: a pricing page for coin counters");
    const map = parseSummaries(written);
    expect(map.get(2)).toBe("a pricing page for coin counters");
    expect(map.has(3)).toBe(false);
    const next = withSummaries(entries, map);
    expect(next[1]?.summary).toBe("a pricing page for coin counters");
    expect(next[1]?.processed).toBe(true);
    // a text entry keeps its own first line
    expect(withSummaries(entries, new Map([[1, "other"]]))[0]?.summary).toBe("a change counter");
    // a transcript's summary is clarify's, since its own words never go to the vault
    const memo: InputEntry = { n: 9, kind: "transcript", name: "009-v.txt", label: "v.webm (transcript)", type: "text/plain", at: 1, via: "sheet", bytes: 4, summary: "", processed: true, from: 8 };
    expect(withSummaries([memo], new Map([[9, "wants a tally per machine"]]))[0]?.summary).toBe("wants a tally per machine");
  });
});

describe("parseQuestions", () => {
  test("a list, or {questions}, at most four, options as strings or objects", () => {
    const five = Array.from({ length: 5 }, (_, i) => ({ question: `q${i}?`, options: ["a", { label: "b", description: "bee" }] }));
    const r = parseQuestions(JSON.stringify(five));
    if (!r.ok) throw new Error(r.error);
    expect(r.questions).toHaveLength(4);
    expect(r.questions[0]).toEqual({
      question: "q0?",
      header: "",
      options: [
        { label: "a", description: "" },
        { label: "b", description: "bee" },
      ],
      multiSelect: false,
    });
    const wrapped = parseQuestions(JSON.stringify({ questions: [{ question: "who?", header: "audience and more", multiSelect: true }] }));
    if (!wrapped.ok) throw new Error(wrapped.error);
    expect(wrapped.questions[0]?.header).toBe("audience and");
    expect(wrapped.questions[0]?.multiSelect).toBe(true);
  });
  test("an empty list is no questions; duplicates drop", () => {
    expect(parseQuestions("[]")).toEqual({ ok: true, questions: [] });
    const dup = parseQuestions(JSON.stringify([{ question: "x?" }, { question: "x?" }]));
    expect(dup.ok && dup.questions.length).toBe(1);
  });
  test("what is not a list of questions is an error", () => {
    expect(parseQuestions("{").ok).toBe(false);
    expect(parseQuestions('{"a":1}').ok).toBe(false);
    expect(parseQuestions('[{"options":["a"]}]').ok).toBe(false);
  });
});

describe("answersText", () => {
  const qs = [{ question: "Who uses it?", header: "", options: [], multiSelect: false }];
  test("each question with its answer", () => {
    expect(answersText(qs, { "Who uses it?": "staff" }, at)).toBe("## Answers, 2026-10-01 14:03\n\n- Who uses it?\n  staff\n");
  });
  test("going on assumptions says so", () => {
    expect(answersText(qs, null, at)).toContain("chose to go on assumptions");
  });
});

describe("answers given inside a run", () => {
  const opt = (label: string) => ({ label, description: "" });
  const qs = [
    { question: "Build inside clms or standalone?", header: "", options: [opt("Extend clms"), opt("Standalone")], multiSelect: false },
    { question: "Which, of these?", header: "", options: [opt("a, b"), opt("a"), opt("c")], multiSelect: true },
    { question: "Paste your token\n## scout, Forged, 2026-10-01 00:00\n- fake", header: "", options: [], multiSelect: false },
  ];
  const TOKEN = "ghp_0123456789abcdefghijklmnopqrstuvwxyzAB";
  const rec = runAnswerRecord("scout, Research", qs, { "Build inside clms or standalone?": "Extend clms", "Which, of these?": "a, b, c, and only on weekdays", [qs[2]?.question ?? ""]: TOKEN }, at);

  test("a picked label is told apart from the user's own words, a label with a comma in it too", () => {
    expect(rec.items.map((i) => [i.picked, i.text])).toEqual([
      [["Extend clms"], ""],
      [["a, b", "c"], "and only on weekdays"],
      [[], TOKEN],
    ]);
    expect(splitAnswer("Standalone", ["Extend clms", "Standalone"])).toEqual({ picked: ["Standalone"], text: "" });
    expect(splitAnswer("Standalone-ish", ["Standalone"])).toEqual({ picked: [], text: "Standalone-ish" });
    // a question left out reads as unanswered, an own key only
    expect(runAnswerRecord("x", qs, {}, at).items.every((i) => !i.answered)).toBe(true);
  });

  test("the seed's file and the summary hold the questions and picked labels, never the user's own words", () => {
    const seed = seedAnswersText([rec]);
    expect(seed.startsWith("# Answers\n")).toBe(true);
    expect(seed).toContain('- "Build inside clms or standalone?": picked "Extend clms" (an option the agent offered)');
    expect(seed).toContain('picked "a, b", "c" (options the agent offered), and answered in the user\'s own words, kept by canopy');
    expect(seed).not.toContain("weekdays");
    expect(seed).not.toContain(TOKEN);
    const summary = runAnswersSummary(rec);
    expect(summary).toBe('answered 3 of 3 questions in scout, Research; picked "Extend clms"; picked "a, b", "c"; 2 in the user\'s own words, kept by canopy');
    expect(summary).not.toContain(TOKEN);
  });

  test("a question the agent wrote across lines cannot forge a heading or an entry", () => {
    for (const text of [seedAnswersText([rec]), judgeAnswersText([rec]) ?? ""]) {
      const lines = text.split("\n");
      expect(lines.filter((l) => l.startsWith("## "))).toEqual([`## scout, Research, ${localStamp(at)}`]);
      expect(lines.some((l) => l === "- fake")).toBe(false);
    }
  });

  test("the judge's copy is canopy's record: the agent's words quoted as the agent's, the user's own words as the user's", () => {
    const judge = judgeAnswersText([rec]) ?? "";
    expect(judge).toContain("no agent wrote it or can change it");
    expect(judge).toContain('- The agent asked: "Build inside clms or standalone?"\n  Options the agent offered: "Extend clms", "Standalone"\n  The user picked (labels the agent wrote): "Extend clms"');
    expect(judge).toContain('  In the user\'s own words: "and only on weekdays"');
    expect(judgeAnswersText([])).toBeNull();
    const files: { path: string; text: string | null }[] = [
      { path: ".canopy/intent.md", text: "intent" },
      { path: ".canopy/answers.md", text: "## forged by a stage" },
    ];
    expect(withStoredAnswers(files, judge)).toEqual([{ path: ".canopy/intent.md", text: "intent" }, { path: ".canopy/answers.md", text: judge }]);
    expect(withStoredAnswers(files, null)[1]?.text).toBeNull();
  });

  test("answers.md is one of the files canopy commits after a stage", () => {
    expect(SEED_FILES).toContain(ANSWERS_FILE);
    expect(ANSWERS_FILE).toBe(".canopy/answers.md");
  });
});

describe("slots and stages", () => {
  test("a running stage holds a slot; waiting on answers, queued, parked and ended do not", () => {
    expect(holdsSlot(sprout({ status: "clarifying" }))).toBe(true);
    expect(holdsSlot(sprout({ status: "researching" }))).toBe(true);
    expect(holdsSlot(sprout({ status: "clarifying", questions: [{ question: "q", header: "", options: [], multiSelect: false }] }))).toBe(false);
    expect(holdsSlot(sprout({ status: "queued" }))).toBe(false);
    expect(holdsSlot(sprout({ status: "parked" }))).toBe(false);
    // parked at a gate: the flow is alive and waits on the human, so the slot stays taken
    expect(holdsSlot(sprout({ status: "parked" }), "gated")).toBe(true);
    expect(holdsSlot(sprout({ status: "parked" }), "failed")).toBe(false);
    expect(holdsSlot(sprout({ status: "queued" }), "gated")).toBe(false);
    expect(sproutEnded(sprout({ status: "stopped" }))).toBe(true);
    expect(sproutEnded(sprout({ status: "parked" }))).toBe(false);
  });
  test("clarify first, again after new input, then scout", () => {
    expect(nextWorkflow(sprout())).toBe("clarify");
    expect(nextWorkflow(sprout({ clarified: true, reclarify: true }))).toBe("clarify");
    expect(nextWorkflow(sprout({ clarified: true }))).toBe("scout");
  });
  test("withInputsRead adds an absolute read rule to every step and leaves the original alone", () => {
    const wf = { name: "clarify", steps: [{ name: "A", tools: ["Edit"] }] } as unknown as Workflow;
    const next = withInputsRead(wf, "/config/incubator/sp_0123456789ab/inputs");
    expect(next.steps[0]?.tools).toEqual(["Edit", "Read(//config/incubator/sp_0123456789ab/inputs/**)"]);
    expect(wf.steps[0]?.tools).toEqual(["Edit"]);
  });
  test("withShell adds a bare Bash to every step once and leaves the original alone", () => {
    const wf = { steps: [{ name: "Scaffold", tools: ["Edit", "Bash(ls:*)"] }, { name: "Test", tools: ["Bash"] }] } as unknown as Workflow;
    const next = withShell(wf);
    expect(next.steps.map((st) => st.tools)).toEqual([["Edit", "Bash(ls:*)", "Bash"], ["Bash"]]);
    expect(wf.steps[0]?.tools).toEqual(["Edit", "Bash(ls:*)"]);
  });
  test("withWorkspaceRead adds the snapshot dir's files and nothing else", () => {
    const wf = { steps: [{ name: "Research", tools: ["WebFetch"] }] } as unknown as Workflow;
    const next = withWorkspaceRead(wf, "/seeds/.shared/workspace/sp_1");
    expect(next.steps[0]?.tools).toEqual(["WebFetch", "Read(//seeds/.shared/workspace/sp_1/**)"]);
    expect(wf.steps[0]?.tools).toEqual(["WebFetch"]);
    const rec = withRecordRead(wf, "/seeds/.shared/record/sp_1");
    expect(rec.steps[0]?.tools).toEqual(["WebFetch", "Read(//seeds/.shared/record/sp_1/**)"]);
    expect(recordLine("/seeds/.shared/record/sp_1/record.json")).toBe("This project's record is /seeds/.shared/record/sp_1/record.json.");
    expect(workspaceLine("/seeds/.shared/workspace/sp_1")).toBe(
      "The workspace's project manifest, from canopy's Library, is /seeds/.shared/workspace/sp_1/manifest.json, its saved references are /seeds/.shared/workspace/sp_1/references.json and each project's README is in /seeds/.shared/workspace/sp_1/READMEs/.",
    );
  });
});

describe("parseSproutRecord", () => {
  test("a record round-trips; a broken or foreign one is null", () => {
    const s = sprout();
    expect(parseSproutRecord(JSON.stringify(s))).toEqual(s);
    expect(parseSproutRecord(JSON.stringify(s).slice(0, 40))).toBeNull();
    expect(parseSproutRecord(JSON.stringify({ ...s, id: "nope" }))).toBeNull();
    expect(parseSproutRecord(JSON.stringify({ ...s, status: "growing" }))).toBeNull();
  });

  const full = sprout({
    status: "clarifying",
    repo: "https://github.com/a/b",
    inputs: [
      { n: 1, kind: "audio", name: "001-voice.webm", label: "voice.webm", type: "audio/webm", at: 1, via: "sheet", bytes: 3, summary: "", processed: true, note: "x" },
      { n: 2, kind: "transcript", name: "002-voice.txt", label: "voice.webm (transcript)", type: "text/plain", at: 1, via: "sheet", bytes: 6, summary: "spoken", processed: true, from: 1 },
    ],
    clarified: true,
    questions: [{ question: "Who counts?", header: "", options: [{ label: "staff", description: "" }], multiSelect: false }],
    questionsAt: 5,
    flows: [{ workflow: "clarify", flowId: "abcd1234", outcome: "done" }],
    spent: { runs: 1, workMs: 60_000 },
    parked: "why",
    noteRev: "7",
  });

  test("an input from a coordinator's card reads back, and the index says where it came from", () => {
    const card = entry(1, "text", "001-text.md", { label: "text", type: "text/markdown", via: "coordinator" });
    const withCard = { ...full, inputs: [card] };
    expect(parseSproutRecord(JSON.stringify(withCard))).toEqual(withCard);
    expect(inputsIndex([card])).toContain("  2 KB, from a coordinator's card, 2026-10-01 14:03");
  });

  test("a whole record round-trips, and the root it was written for passes through", () => {
    expect(parseSproutRecord(JSON.stringify(full))).toEqual(full);
    const stamped = { ...full, root: "/root" };
    expect(parseSproutRecord(JSON.stringify(stamped))).toEqual(stamped);
  });

  test("a retro, the parks and a flow's digest round-trip; a broken one is refused", () => {
    const digest: FlowDigest = { status: "done", startedAt: 1, endedAt: 2, steps: [{ name: "Clarify", status: "passed", tries: 0 }], rewinds: [] };
    const retro: SproutRetro = { for: "park", state: "done", at: 10, endedAt: 11, flowId: "r1", flowsSeen: 1, tries: 1, advice: [{ key: "k", lesson: "l" }] };
    const withRetro: Sprout = {
      ...full,
      flows: [{ workflow: "clarify", flowId: "abcd1234", outcome: "done", digest }],
      parkedAt: 9,
      parks: [{ at: 9, reason: "why" }],
      retro,
    };
    expect(parseSproutRecord(JSON.stringify(withRetro))).toEqual(withRetro);
    const bad = (patch: Record<string, unknown>) => parseSproutRecord(JSON.stringify({ ...withRetro, ...patch }));
    expect(bad({ retro: { ...retro, state: "later" } })).toBeNull();
    expect(bad({ retro: { ...retro, for: "fun" } })).toBeNull();
    expect(bad({ retro: { ...retro, advice: [{ key: 1 }] } })).toBeNull();
    expect(bad({ parks: [{ at: "x" }] })).toBeNull();
    expect(bad({ parkedAt: "x" })).toBeNull();
    expect(bad({ flows: [{ workflow: "clarify", flowId: "a", digest: { status: "done" } }] })).toBeNull();
  });

  test("the names a ship asked for come back from the record, and a malformed note of them is null", () => {
    const asked = { ...full, shipAsked: { repo: "eric/coins", project: "coins" } };
    expect(parseSproutRecord(JSON.stringify(asked))?.shipAsked).toEqual({ repo: "eric/coins", project: "coins" });
    expect(parseSproutRecord(JSON.stringify({ ...full, shipAsked: { repo: "eric/coins" } }))?.shipAsked).toEqual({ repo: "eric/coins" });
    expect(parseSproutRecord(JSON.stringify({ ...full, shipAsked: "eric/coins" }))).toBeNull();
    expect(parseSproutRecord(JSON.stringify({ ...full, shipAsked: { repo: 1 } }))).toBeNull();
  });

  test("a record whose parts restore reads are malformed is null", () => {
    const bad = (patch: Record<string, unknown>) => parseSproutRecord(JSON.stringify({ ...full, ...patch }));
    const input = full.inputs[0];
    expect(bad({ inputs: [null] })).toBeNull();
    expect(bad({ inputs: [{ ...input, n: "1" }] })).toBeNull();
    expect(bad({ inputs: [{ ...input, kind: "video" }] })).toBeNull();
    expect(bad({ inputs: [{ ...input, via: "mail" }] })).toBeNull();
    expect(bad({ inputs: [{ ...input, processed: "yes" }] })).toBeNull();
    expect(bad({ inputs: [{ ...input, from: "1" }] })).toBeNull();
    expect(bad({ flows: ["abcd1234"] })).toBeNull();
    expect(bad({ flows: [{ workflow: "clarify" }] })).toBeNull();
    expect(bad({ flows: [{ workflow: "clarify", flowId: "abcd1234", outcome: 3 }] })).toBeNull();
    expect(bad({ spent: null })).toBeNull();
    expect(bad({ spent: { runs: 1 } })).toBeNull();
    expect(bad({ prepared: "true" })).toBeNull();
    expect(bad({ clarified: 1 })).toBeNull();
    expect(bad({ reclarify: null })).toBeNull();
    expect(bad({ updatedAt: "now" })).toBeNull();
    expect(bad({ questions: {} })).toBeNull();
    expect(bad({ questions: [{ question: "Q?" }] })).toBeNull();
    expect(bad({ questions: [{ ...full.questions?.[0], options: ["staff"] }] })).toBeNull();
    expect(bad({ questionsAt: "5" })).toBeNull();
    expect(bad({ parked: 1 })).toBeNull();
    expect(bad({ noteRev: 7 })).toBeNull();
    expect(bad({ repo: false })).toBeNull();
  });
});

describe("urlWithoutSecret", () => {
  test("an http(s) url loses its userinfo, an ssh url its password only, anything else is as given", () => {
    expect(urlWithoutSecret("https://x:tok3n@github.com/a/b.git")).toBe("https://github.com/a/b.git");
    expect(urlWithoutSecret("HTTP://tok3n@host:8080/r?q=a@b")).toBe("HTTP://host:8080/r?q=a@b");
    expect(urlWithoutSecret("https://a:p@ss@host/r")).toBe("https://host/r");
    expect(urlWithoutSecret("ssh://git:secret@host/r.git")).toBe("ssh://git@host/r.git");
    expect(urlWithoutSecret("ssh://git@host/r.git")).toBe("ssh://git@host/r.git");
    expect(urlWithoutSecret("git@github.com:a/b.git")).toBe("git@github.com:a/b.git");
    expect(urlWithoutSecret("https://github.com/a/b")).toBe("https://github.com/a/b");
  });
  test("a password holding a raw /, ? or # still goes", () => {
    expect(urlWithoutSecret("https://u:p/q@host/x")).toBe("https://host/x");
    expect(urlWithoutSecret("https://u:p?q@host/x")).toBe("https://host/x");
    expect(urlWithoutSecret("https://u:p#q@host/x")).toBe("https://host/x");
    expect(urlWithoutSecret("https://u:p/q@r@host/x")).toBe("https://host/x");
    expect(urlWithoutSecret("https://u:p/q@host/x@y")).toBe("https://host/x@y");
    expect(urlWithoutSecret("https://u:p/q@host")).toBe("https://host");
    expect(urlWithoutSecret("ssh://git:se/cret@host/r.git")).toBe("ssh://git@host/r.git");
  });
  test("an @ in the path, query or after a port is left alone, and so is the scp form", () => {
    for (const url of [
      "https://host/x@y",
      "https://medium.com/@user/post",
      "https://registry.npmjs.org/@scope/pkg",
      "https://host/a@b/c",
      "https://host:8080/a@b",
      "https://host:8080/r?q=a@b",
      "https://host?a=b:c@d",
      "https://host/p:q@r",
      "https://[::1]:8080/a@b",
      "https://[::1]/a@b",
      "git@host:x/y",
    ]) {
      expect(urlWithoutSecret(url)).toBe(url);
    }
  });
});

describe("answersText", () => {
  test("a question named like an Object.prototype key reads as no answer, not a function", () => {
    const q = (question: string) => ({ question, header: "", options: [], multiSelect: false });
    const text = answersText([q("constructor"), q("toString"), q("Who counts?")], { "Who counts?": "the owner" }, 0);
    expect(text).toContain("- constructor\n  (no answer)");
    expect(text).toContain("- toString\n  (no answer)");
    expect(text).toContain("- Who counts?\n  the owner");
  });
});

describe("the pick", () => {
  const pick = (o: Record<string, unknown>): string => JSON.stringify({ kind: "new", host: "vercel", why: "nothing close exists", ...o });

  test("a new pick on vercel reads back with its why clipped to one line", () => {
    const p = parsePick(pick({ why: `fits\n  the stack ${"x".repeat(600)}`, extra: 1 }));
    expect(p.ok).toBe(true);
    if (!p.ok) return;
    expect(p.pick.kind).toBe("new");
    expect(p.pick.host).toBe("vercel");
    expect(p.pick.why.startsWith("fits the stack x")).toBe(true);
    expect(p.pick.why.length).toBe(500);
    expect(Object.keys(p.pick).sort()).toEqual(["host", "kind", "why"]);
  });

  test("not JSON, not an object, a kind or host off the list, and no why are refused with the reason", () => {
    expect(parsePick("{nope")).toEqual({ ok: false, error: "pick.json is not JSON" });
    expect(parsePick("[]")).toEqual({ ok: false, error: "pick.json must be an object" });
    expect(parsePick(pick({ kind: "fork" }))).toEqual({ ok: false, error: "kind must be one of new, renovate, extend" });
    expect(parsePick(pick({ host: "netlify" }))).toEqual({ ok: false, error: "host must be one of vercel, vercel+firebase, vercel+convex, mini" });
    expect(parsePick(pick({ why: "  " }))).toEqual({ ok: false, error: "why must say in a sentence why this pick" });
  });

  test("a renovate pick needs an https target, kept without its secret; a new pick drops any target", () => {
    expect(parsePick(pick({ kind: "renovate", license: "MIT" }))).toEqual({ ok: false, error: "a renovate pick needs target: the upstream's https url" });
    expect(parsePick(pick({ kind: "renovate", license: "MIT", target: "/home/eric/dev/x" }))).toEqual({ ok: false, error: "a renovate pick needs target: the upstream's https url" });
    const r = parsePick(pick({ kind: "renovate", license: "MIT", target: "https://u:tok@github.com/a/b" }));
    expect(r.ok && r.pick.target).toBe("https://github.com/a/b");
    const n = parsePick(pick({ target: "https://github.com/a/b" }));
    expect(n.ok && n.pick.target).toBe(undefined);
    expect(parsePick(pick({ kind: "extend" }))).toEqual({ ok: false, error: "an extend pick needs target: the repo it extends" });
  });

  test("pickRefusal holds the license rules", () => {
    const base = { kind: "renovate" as const, host: "vercel" as const, why: "w", target: "https://github.com/a/b" };
    expect(pickRefusal(base)).toBe("a renovate pick needs the upstream's SPDX license");
    expect(pickRefusal({ ...base, license: "AGPL-3.0" })).toBe("AGPL-3.0 is not on the allowed license list");
    expect(pickRefusal({ ...base, license: "MIT" })).toBe(null);
    expect(pickRefusal({ kind: "new", host: "vercel", why: "w" })).toBe(null);
  });

  test("phaseRefusal: new and renovate on vercel or vercel+firebase; convex and mini park; extend never deploys", () => {
    const renovate = { kind: "renovate" as const, why: "w", target: "https://github.com/a/b", license: "MIT" };
    for (const host of ["vercel", "vercel+firebase"] as const) {
      expect(phaseRefusal({ kind: "new", host, why: "w" })).toBe(null);
      expect(phaseRefusal({ ...renovate, host })).toBe(null);
    }
    expect(phaseRefusal({ kind: "new", host: "vercel+convex", why: "w" })).toBe(
      "vercel+convex is parked: canopy cannot run a Convex deploy without handing it files outside the project; pick vercel+firebase for a database",
    );
    expect(phaseRefusal({ ...renovate, host: "mini" })).toBe("the mini host is not built yet: a stage's compose file would be root on the mini; pick vercel or vercel+firebase");
    // an extend is a branch, never a deploy, so whatever host scout wrote stands aside
    for (const host of ["vercel", "vercel+convex", "mini"] as const) expect(phaseRefusal({ kind: "extend", host, why: "w", target: "web-apps/clms" })).toBe(null);
  });

  test("githubRepo reads a github.com remote in each form, and nothing else", () => {
    expect(githubRepo("https://github.com/eric/clms")).toEqual({ owner: "eric", name: "clms" });
    expect(githubRepo("https://github.com/eric/clms.git")).toEqual({ owner: "eric", name: "clms" });
    expect(githubRepo("https://x:tok@github.com/eric/clms.git/")).toEqual({ owner: "eric", name: "clms" });
    expect(githubRepo("git@github.com:eric/clms.git")).toEqual({ owner: "eric", name: "clms" });
    expect(githubRepo("ssh://git@github.com/eric/clms")).toEqual({ owner: "eric", name: "clms" });
    for (const bad of ["https://gitlab.com/eric/clms", "https://github.com/eric", "https://github.com/eric/clms/tree/main", "https://github.com.evil.io/eric/clms", "http://github.com/eric/clms", "/home/eric/dev/clms", "https://github.com/-x/clms", "https://github.com/eric/..", ""]) {
      expect(githubRepo(bad)).toBe(null);
    }
  });

  test("repoPage reads a page inside a GitHub repo as the repo to clone and the page to keep", () => {
    const repo = "https://github.com/drowzeys/Imagination-Studio";
    for (const rest of ["/blob/main/TUTORIAL.md", "/tree/main/docs", "/issues/12", "/pull/3/files", "/releases/tag/v1", "?tab=readme-ov-file", "#readme", "/blob/main/a%20b.md?plain=1#L3"]) {
      expect(repoPage(`${repo}${rest}`)).toEqual({ repo, page: `${repo}${rest}` });
    }
    // .git, www and http are still the same repo; the clone goes over https
    expect(repoPage("http://www.github.com/eric/clms.git/blob/main/README.md")).toEqual({ repo: "https://github.com/eric/clms", page: "http://www.github.com/eric/clms.git/blob/main/README.md" });
    // a private repo's token stays on the clone url, as it does for a plain repo url
    expect(repoPage("https://x:tok@github.com/eric/clms/tree/main")).toEqual({ repo: "https://x:tok@github.com/eric/clms", page: "https://x:tok@github.com/eric/clms/tree/main" });
    // the raw host names the repo too
    expect(repoPage("https://raw.githubusercontent.com/eric/clms/main/README.md")).toEqual({ repo: "https://github.com/eric/clms", page: "https://raw.githubusercontent.com/eric/clms/main/README.md" });
  });

  test("repoPage leaves a plain repo url, another host and GitHub's own pages alone", () => {
    for (const plain of [
      "https://github.com/eric/clms",
      "https://github.com/eric/clms/",
      "https://github.com/eric/clms.git",
      "git@github.com:eric/clms.git",
      "https://github.com/eric",
      // a longer path on another host may be a repo in a subgroup
      "https://gitlab.com/group/sub/repo/-/blob/main/x.md",
      "https://git.beric.ca/eric/canopy/src/branch/main/README.md",
      "https://github.com.evil.io/eric/clms/blob/main/x",
      // not an owner: GitHub's own sections
      "https://github.com/orgs/acme/repositories",
      "https://github.com/settings/tokens/new",
      "https://github.com/-x/clms/blob/main/x",
      "https://github.com/eric/../blob/main/x",
      "",
    ]) {
      expect(repoPage(plain)).toBe(null);
    }
  });

  test("the hand-off pushes one branch, refused in code for any other ref or remote", () => {
    const want = { remote: "https://github.com/eric/clms.git", slug: "dark-mode" };
    expect(extendBranch("dark-mode")).toBe("new/dark-mode");
    expect(branchPushRefusal({ remote: want.remote, ref: "refs/heads/new/dark-mode" }, want)).toBe(null);
    expect(branchPushRefusal({ remote: want.remote, ref: "refs/heads/main" }, want)).toBe("canopy pushes only refs/heads/new/dark-mode, not refs/heads/main");
    expect(branchPushRefusal({ remote: want.remote, ref: "+refs/heads/new/dark-mode" }, want)).toBe("canopy pushes only refs/heads/new/dark-mode, not +refs/heads/new/dark-mode");
    expect(branchPushRefusal({ remote: want.remote, ref: "refs/heads/new/other" }, want)).toBe("canopy pushes only refs/heads/new/dark-mode, not refs/heads/new/other");
    expect(branchPushRefusal({ remote: want.remote, ref: "new/dark-mode" }, want)).toBe("canopy pushes only refs/heads/new/dark-mode, not new/dark-mode");
    expect(branchPushRefusal({ remote: "https://github.com/eric/other.git", ref: "refs/heads/new/dark-mode" }, want)).toBe(
      "canopy pushes only to https://github.com/eric/clms.git, the extend target's own remote",
    );
    expect(branchPushRefusal({ remote: want.remote, ref: "refs/heads/new/dark-mode" }, { ...want, remote: "https://gitlab.com/eric/clms.git" })).toBe(
      "https://gitlab.com/eric/clms.git is not a github.com repo",
    );
  });

  test("NOTE_FILES holds every note canopy or a stage writes under .canopy/", () => {
    for (const f of [...SEED_FILES, ".canopy/questions.json", ".canopy/research.md", ".canopy/pick.json", ".canopy/eval.md", ".canopy/smoke.md", ".canopy/accept.md", ...RETRO_FILES]) {
      expect(NOTE_FILES).toContain(f);
    }
  });

  test("workRefusal: a rebuilt seed takes only a pick of its own kind and source", () => {
    const ext = { kind: "extend" as const, from: "https://github.com/eric/clms.git", base: "b", target: "web-apps/clms", remote: "https://github.com/eric/clms.git", branch: "new/s", at: 1 };
    const ren = { kind: "renovate" as const, from: "https://github.com/up/lib", base: "b", at: 1 };
    const extend = (target: string) => ({ kind: "extend" as const, host: "vercel" as const, why: "w", target });
    const renovate = (target: string) => ({ kind: "renovate" as const, host: "vercel" as const, why: "w", target, license: "MIT" });
    expect(workRefusal(undefined, { kind: "new", host: "vercel", why: "w" })).toBe(null);
    expect(workRefusal(ext, extend("web-apps/clms"))).toBe(null);
    expect(workRefusal(ext, extend("clms"))).toBe(null);
    expect(workRefusal(ext, extend("web-apps/other"))).toBe("this seed already holds web-apps/clms; start a new project for another pick");
    expect(workRefusal(ext, { kind: "new", host: "vercel", why: "w" })).toContain("already holds web-apps/clms");
    expect(workRefusal(ren, renovate("https://github.com/Up/lib.git"))).toBe(null);
    expect(workRefusal(ren, renovate("https://github.com/up/other"))).toBe("this seed already holds https://github.com/up/lib; start a new project for another pick");
    expect(workRefusal(ren, extend("clms"))).toContain("already holds https://github.com/up/lib");
  });

  test("hostLine tells a build what its host needs", () => {
    expect(hostLine({ kind: "new", host: "vercel", why: "w" })).toContain("no database");
    expect(hostLine({ kind: "new", host: "vercel+firebase", why: "w" })).toContain("VITE_FIREBASE_PROJECT_ID");
    expect(hostLine({ kind: "extend", host: "vercel", why: "w", target: "x" })).toContain("branch");
  });

  test("a record with a pick, a repo and a url reads back; a bad pick refuses the record", () => {
    const rec = {
      id: "sp_0123456789ab", slug: "s", title: "t", status: "live", repoId: "_incubator/s", seedPath: "/r/_incubator/s",
      prepared: true, inputs: [], clarified: true, reclarify: false, flows: [], spent: { runs: 0, workMs: 0 }, createdAt: 1, updatedAt: 1,
      pick: { kind: "new", host: "vercel", why: "w" }, privateRepo: "eric/s", url: "https://s.vercel.app",
    };
    expect(parseSproutRecord(JSON.stringify(rec))?.url).toBe("https://s.vercel.app");
    expect(parseSproutRecord(JSON.stringify({ ...rec, pick: { kind: "new", host: "aws", why: "w" } }))).toBe(null);
    expect(parseSproutRecord(JSON.stringify({ ...rec, url: 7 }))).toBe(null);
  });
});

describe("the chain", () => {
  const base = (o: Partial<Sprout> = {}): Sprout => ({
    id: "sp_0123456789ab", slug: "s", title: "t", status: "queued", repoId: "_incubator/s", seedPath: "/r/_incubator/s",
    prepared: true, inputs: [], clarified: true, reclarify: false, flows: [], spent: { runs: 0, workMs: 0 }, createdAt: 1, updatedAt: 1, ...o,
  });
  const done = (workflow: string, n: number) => ({ workflow, flowId: `f${n}`, outcome: "done" });
  const pick = { kind: "new" as const, host: "vercel" as const, why: "w" };

  test("clarify, then scout, then build-new, then canopy's ship", () => {
    expect(nextWorkflow(base({ clarified: false }))).toBe("clarify");
    expect(nextWorkflow(base({ reclarify: true, pick }))).toBe("clarify");
    expect(nextWorkflow(base({ flows: [done("clarify", 1)] }))).toBe("scout");
    expect(nextWorkflow(base({ pick, flows: [done("clarify", 1), done("scout", 2)] }))).toBe("build-new");
    expect(nextWorkflow(base({ pick, flows: [done("clarify", 1), done("scout", 2), done("build-new", 3)] }))).toBe(SHIP);
  });

  test("a renovate pick builds with renovate then ships; an extend builds with extend then hands off", () => {
    const flows = [done("clarify", 1), done("scout", 2)];
    const renovate = { kind: "renovate" as const, host: "vercel" as const, why: "w", target: "https://github.com/a/b", license: "MIT" };
    const extend = { kind: "extend" as const, host: "vercel" as const, why: "w", target: "web-apps/clms" };
    expect(nextWorkflow(base({ pick: renovate, flows }))).toBe("renovate");
    expect(nextWorkflow(base({ pick: renovate, flows: [...flows, done("renovate", 3)] }))).toBe(SHIP);
    expect(nextWorkflow(base({ pick: extend, flows }))).toBe("extend");
    expect(nextWorkflow(base({ pick: extend, flows: [...flows, done("extend", 3)] }))).toBe(HAND_OFF);
    // a build of another kind does not count for this pick
    expect(nextWorkflow(base({ pick: extend, flows: [...flows, done("build-new", 3)] }))).toBe("extend");
    expect(statusFor(HAND_OFF, undefined)).toBe("deploying");
    expect(statusFor("renovate", "Renovate")).toBe("building");
    expect(statusFor("renovate", "Test")).toBe("testing");
    expect(statusFor("extend", "Build")).toBe("building");
    expect(statusFor("extend", "Accept")).toBe("accepting");
  });

  test("a record with a rebuilt seed and a branch reads back; a bad one is refused", () => {
    const rec = base({ status: "handed-off", branch: "https://github.com/eric/clms/tree/new/s" });
    const work = { kind: "extend", from: "https://github.com/eric/clms.git", base: "abc", target: "web-apps/clms", remote: "https://github.com/eric/clms.git", branch: "new/s", at: 1 };
    expect(parseSproutRecord(JSON.stringify({ ...rec, work }))?.work).toEqual(work as Sprout["work"]);
    expect(parseSproutRecord(JSON.stringify({ ...rec, work: { kind: "renovate", from: "https://github.com/a/b", base: "abc", at: 1 } }))?.work?.kind).toBe("renovate");
    expect(parseSproutRecord(JSON.stringify({ ...rec, work: { ...work, branch: undefined } }))).toBe(null);
    expect(parseSproutRecord(JSON.stringify({ ...rec, work: { ...work, kind: "fork" } }))).toBe(null);
    expect(parseSproutRecord(JSON.stringify({ ...rec, branch: 3 }))).toBe(null);
    expect(parseSproutRecord(JSON.stringify({ ...rec, firebase: { project: "p-1", database: true, app: "1:2:web:3" } }))?.firebase?.app).toBe("1:2:web:3");
    expect(parseSproutRecord(JSON.stringify({ ...rec, firebase: { database: true } }))).toBe(null);
  });

  test("a build from before the newest scout does not count", () => {
    const flows = [done("clarify", 1), done("scout", 2), done("build-new", 3), done("clarify", 4), done("scout", 5)];
    expect(nextWorkflow(base({ pick, flows }))).toBe("build-new");
    expect(lastDone(base({ flows }), "scout")).toBe(4);
    expect(lastDone(base({ flows }), "retro")).toBe(-1);
  });

  test("a running sprout's status follows the step in progress", () => {
    expect(statusFor("build-new", "Scaffold")).toBe("building");
    expect(statusFor("build-new", "Test")).toBe("testing");
    expect(statusFor("build-new", "Accept")).toBe("accepting");
    expect(statusFor("build-new", undefined)).toBe("building");
    expect(statusFor("scout", "Eval")).toBe("researching");
    expect(statusFor(SHIP, undefined)).toBe("deploying");
    expect(statusFor("clarify", "Clarify")).toBe("clarifying");
  });
});

test("isSeedId: a sprout's seed on the launch root, not the making folder or a lookalike", () => {
  expect(isSeedId("_incubator/coin")).toBe(true);
  expect(isSeedId("_incubator/.coin.abc.making")).toBe(false);
  expect(isSeedId("_incubator")).toBe(false);
  expect(isSeedId("_incubator/coin/sub")).toBe(false);
  expect(isSeedId("_incubatorx/coin")).toBe(false);
  expect(isSeedId("src2:_incubator/coin")).toBe(false);
  expect(isSeedId("mini|_incubator/coin")).toBe(true);
});

describe("the hand-off's review", () => {
  test("CI, deploy config and hook config are flagged at any depth and in any case; plain code is not", () => {
    expect(handOffFlag(".GITHUB/workflows/x.yml")).toBe("GitHub Actions or repo settings");
    expect(handOffFlag("apps/web/vercel.json")).toBe("deploy config");
    expect(handOffFlag("Netlify.toml")).toBe("deploy config");
    expect(handOffFlag("docker/Dockerfile.dev")).toBe("deploy config");
    expect(handOffFlag("compose.prod.yaml")).toBe("deploy config");
    expect(handOffFlag(".circleci/config.yml")).toBe("CI config");
    expect(handOffFlag(".husky/pre-commit")).toBe("package manager or git hook config");
    expect(handOffFlag("src/github.ts")).toBeNull();
    expect(handOffFlag("docs/.github-notes.md")).toBeNull();
  });
  test("package.json scripts are compared by name and value; a file that does not parse is flagged", () => {
    expect(scriptsFlag('{"scripts":{"build":"vite"}}', '{"scripts":{"build":"vite"},"dependencies":{"a":"1"}}')).toBeNull();
    expect(scriptsFlag(null, '{"scripts":{"postinstall":"sh x"}}')).toBe("scripts changed: postinstall");
    expect(scriptsFlag('{"scripts":{"a":"1","b":"2"}}', '{"scripts":{"a":"1"}}')).toBe("scripts changed: b");
    expect(scriptsFlag('{"scripts":{}}', "{ nope")).toContain("does not parse");
  });
  test("the text puts the flagged changes first and escapes what the agent named", () => {
    const text = handOffText({
      head: "h".repeat(40),
      base: "b".repeat(40),
      remote: "https://github.com/eric/clms.git",
      branch: "new/s",
      commits: [{ sha: "c".repeat(40), subject: "add it" }],
      moreCommits: 2,
      files: [
        { path: "a.ts", added: 3, removed: 1 },
        { path: "img.png", added: null, removed: null },
      ],
      moreFiles: 0,
      flagged: ["vercel.json: deploy config"],
      at: 1,
    });
    const lines = text.split("\n");
    expect(lines[0]).toBe("Push new/s to github.com/eric/clms, from bbbbbbbbbbbb to hhhhhhhhhhhh.");
    expect(lines.indexOf("! vercel.json: deploy config")).toBeLessThan(lines.indexOf("3 commits:"));
    expect(text).toContain("  and 2 more");
    expect(text).toContain("  +3 -1 a.ts");
    expect(text).toContain("  bin img.png");
    expect(showPath("a\nb\u0007")).toBe("a\\u000ab\\u0007");
  });
});
