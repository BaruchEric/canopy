import { describe, expect, test } from "bun:test";
import {
  RANGER_DEFAULTS,
  RANGER_QUIET,
  WAKE_NUDGE_GRACE,
  WAKE_NUDGE_MAX,
  WAKE_NUDGE_RETRY,
  canNudgeWake,
  freshDue,
  isQuiet,
  normalizeRanger,
  parseWake,
  patchRanger,
  rangerArgv,
  rangerBrief,
  rangerExtra,
  rangerHandle,
  rangerHello,
  readWake,
  TRUST_RE,
  wakeLine,
  wakeUnread,
} from "./ranger";
import { DEFAULT_AGENT, type RangerWake } from "./types";

const at = (iso: string): number => new Date(`${iso}Z`).getTime();

describe("settings", () => {
  test("normalize keeps what reads and defaults the rest", () => {
    expect(normalizeRanger(undefined)).toEqual(RANGER_DEFAULTS);
    expect(normalizeRanger({ on: true, profile: "review", handle: "ranger-mac", telegram: true, fresh: { daily: null, maxMb: 40 }, home: "root" })).toEqual({
      on: true,
      profile: "review",
      handle: "ranger-mac",
      telegram: true,
      fresh: { daily: null, maxMb: 40 },
      home: "root",
    });
    // a folder of its own unless root is asked for
    expect(normalizeRanger({ home: "elsewhere" }).home).toBe("own");
    expect(normalizeRanger({ on: "yes", profile: "Bad Name", handle: "@x", fresh: { daily: "4am", maxMb: -1 } })).toEqual(RANGER_DEFAULTS);
  });

  test("a patch changes only what it names, and refuses what does not read", () => {
    const on = patchRanger(RANGER_DEFAULTS, { on: true, fresh: { maxMb: null } });
    expect(on).toEqual({ ...RANGER_DEFAULTS, on: true, fresh: { daily: "04:00", maxMb: null } });
    expect(patchRanger(RANGER_DEFAULTS, { handle: "ranger" })).toMatchObject({ handle: null });
    expect(typeof patchRanger(RANGER_DEFAULTS, { on: 1 })).toBe("string");
    expect(typeof patchRanger(RANGER_DEFAULTS, { handle: "Not OK" })).toBe("string");
    expect(typeof patchRanger(RANGER_DEFAULTS, { fresh: { daily: "25:00" } })).toBe("string");
    expect(typeof patchRanger(RANGER_DEFAULTS, [])).toBe("string");
    expect(patchRanger(RANGER_DEFAULTS, { home: "root" })).toMatchObject({ home: "root" });
    expect(typeof patchRanger(RANGER_DEFAULTS, { home: "/tmp" })).toBe("string");
    expect(rangerHandle(RANGER_DEFAULTS)).toBe("ranger");
    expect(rangerHandle({ ...RANGER_DEFAULTS, handle: "ranger-mac" })).toBe("ranger-mac");
  });
});

describe("rangerArgv", () => {
  const base = { session: "35adf21d-777e-428a-aec9-639404e23258", briefFile: "/config/ranger/brief.md", telegram: false };

  test("a new conversation, never yolo, with its name and brief", () => {
    const argv = rangerArgv({ ...base, settings: { ...DEFAULT_AGENT, model: "opus", effort: "high" }, first: true });
    expect(argv).toEqual(["claude", "--model", "opus", "--effort", "high", "--name", "ranger", "--append-system-prompt-file", "/config/ranger/brief.md", "--session-id", base.session]);
    expect(argv).not.toContain("--dangerously-skip-permissions");
  });

  test("a resume, and Telegram when it owns the bot", () => {
    const argv = rangerArgv({ ...base, settings: DEFAULT_AGENT, first: false, telegram: true });
    expect(argv.slice(-2)).toEqual(["--resume", base.session]);
    expect(argv).toContain("--channels");
    expect(argv[argv.indexOf("--channels") + 1]).toBe("plugin:telegram@claude-plugins-official");
    expect(JSON.parse(argv[argv.indexOf("--settings") + 1] ?? "")).toEqual({ enabledPlugins: { "telegram@claude-plugins-official": true } });
  });

  test("the opening prompt goes last, and never reads as a subcommand", () => {
    const argv = rangerArgv({ ...base, settings: DEFAULT_AGENT, first: false, hello: rangerHello("resume") });
    expect(argv.at(-1)).toStartWith("[canopy] canopy started you again");
    expect(argv.slice(-3, -1)).toEqual(["--resume", base.session]);
    expect(rangerHello("new")).toContain("first conversation");
    expect(rangerHello("fresh")).toContain("brief names the last one");
    expect(rangerHello("wake")).toStartWith("[canopy] a wake arrived while you were idle.");
    expect(rangerHello("wake")).toContain('otherwise answer "ready" and wait.');
  });

  test("in a folder of its own, the scan root comes in ahead of --name", () => {
    const argv = rangerArgv({ ...base, settings: { ...DEFAULT_AGENT, extra: "--add-dir /x" }, first: true, addDir: "/home/eric/dev" });
    expect(argv.slice(1, 7)).toEqual(["--add-dir", "/x", "--add-dir", "/home/eric/dev", "--name", "ranger"]);
  });

  test("extra flags lose whatever skips permissions or fights canopy's own", () => {
    expect(rangerExtra("--verbose --dangerously-skip-permissions --permission-mode bypassPermissions --resume abc -c --add-dir /x")).toEqual(["--verbose", "--add-dir", "/x"]);
    expect(rangerExtra("--permission-mode acceptEdits --permission-mode=bypassPermissions --session-id=1 --name x")).toEqual(["--permission-mode", "acceptEdits"]);
    expect(rangerExtra("--settings '{\"a\":1}' --channels plugin:x -p")).toEqual([]);
  });
});

describe("rangerBrief", () => {
  const vars = { backend: "mini", handle: "ranger", root: "/home/eric/dev", home: "/config/ranger/home", previous: null, telegram: false, harnessShare: null };

  test("fills the slots and keeps a block only when its var is set", () => {
    expect(rangerBrief("{{home}} beside {{root}}", vars)).toBe("/config/ranger/home beside /home/eric/dev");
    const t = "You are {{handle}} on {{backend}} in {{root}}.\n\n{{#previous}}Before: {{previous}}{{/previous}}\n\n{{#telegram}}Telegram too.{{/telegram}}\n{{nope}}";
    expect(rangerBrief(t, vars)).toBe("You are ranger on mini in /home/eric/dev.\n\n{{nope}}");
    expect(rangerBrief(t, { ...vars, previous: "/t/a.jsonl", telegram: true })).toBe("You are ranger on mini in /home/eric/dev.\n\nBefore: /t/a.jsonl\n\nTelegram too.\n{{nope}}");
  });

  test("the harness share block stays only with a figure", () => {
    const t = "{{#harnessShare}}Share: {{harnessShare}}{{/harnessShare}}";
    expect(rangerBrief(t, vars)).toBe("");
    expect(rangerBrief(t, { ...vars, harnessShare: "34%, over the 25% line" })).toBe("Share: 34%, over the 25% line");
  });
});

describe("fresh conversations", () => {
  const fresh = { daily: "04:00", maxMb: 25 };

  test("due once the daily hour has passed since the conversation began", () => {
    expect(freshDue({ now: at("2026-10-10T08:00"), fresh, sessionAt: at("2026-10-10T03:00"), bytes: 10 })).toBe("daily");
    expect(freshDue({ now: at("2026-10-10T08:00"), fresh, sessionAt: at("2026-10-10T05:00"), bytes: 10 })).toBeNull();
    expect(freshDue({ now: at("2026-10-10T03:00"), fresh, sessionAt: at("2026-10-09T05:00"), bytes: 10 })).toBeNull();
    expect(freshDue({ now: at("2026-10-10T08:00"), fresh: { daily: null, maxMb: 25 }, sessionAt: at("2026-10-01T00:00"), bytes: 10 })).toBeNull();
  });

  test("due once the transcript passes its size", () => {
    expect(freshDue({ now: at("2026-10-10T08:00"), fresh, sessionAt: at("2026-10-10T05:00"), bytes: 26 * 1024 * 1024 })).toBe("size");
    expect(freshDue({ now: at("2026-10-10T08:00"), fresh: { daily: null, maxMb: null }, sessionAt: undefined, bytes: 1e12 })).toBeNull();
  });

  test("quiet: an idle card, and nothing out of or into the pane for a while", () => {
    const now = at("2026-10-10T08:00");
    const long = now - 11 * 60_000;
    const idle = { state: "idle" as const, waiting: null };
    expect(isQuiet({ now, card: idle, lastOutput: long, lastInput: long })).toBe(true);
    expect(isQuiet({ now, card: undefined, lastOutput: long, lastInput: undefined })).toBe(true);
    // Claude's minute-at-the-prompt notice is idle; a permission is not
    expect(isQuiet({ now, card: { state: "waiting", waiting: "your turn" }, lastOutput: long, lastInput: long })).toBe(true);
    expect(isQuiet({ now, card: { state: "waiting", waiting: "permission" }, lastOutput: long, lastInput: long })).toBe(false);
    expect(isQuiet({ now, card: { state: "working", waiting: null }, lastOutput: long, lastInput: long })).toBe(false);
    expect(isQuiet({ now, card: idle, lastOutput: now - 60_000, lastInput: long })).toBe(false);
    expect(isQuiet({ now, card: idle, lastOutput: long, lastInput: now - 60_000 })).toBe(false);
  });

  test("the trust dialog is recognised", () => {
    expect(TRUST_RE.test(" ❯ No, exit\n   Yes, I trust this folder")).toBe(true);
    expect(TRUST_RE.test("This session hasn't worked here before. Is this a directory you created or one you trust?\n ❯ No, exit\n   Yes, add it")).toBe(true);
    expect(TRUST_RE.test("❯ Try \"how does <filepath> work?\"")).toBe(false);
  });
});

describe("wakes", () => {
  const now = at("2026-10-10T08:30");

  test("one of a time, a cron line or a run", () => {
    expect(readWake({ prompt: "check the deploy", when: "in 30m" }, "ranger", "0000000a", now)).toEqual({ id: "0000000a", by: "ranger", prompt: "check the deploy", created: now, at: now + 1_800_000, next: now + 1_800_000 });
    expect(readWake({ prompt: "morning", cron: "0 8 * * *" }, "eric", "0000000b", now)).toMatchObject({ cron: "0 8 * * *", next: at("2026-10-11T08:00") });
    expect(readWake({ prompt: "look", run: "r-12" }, "ranger", "0000000c", now)).toMatchObject({ run: "r-12" });
    expect(readWake({ prompt: "x", at: now + 5 }, "ranger", "0000000d", now)).toMatchObject({ at: now + 5 });
  });

  test("refuses a wake with none, two, a bad time or no prompt", () => {
    expect(readWake({ prompt: "x", cron: `0 ${"1,".repeat(60)}2 * * *` }, "eric", "0000000e", now)).toContain("at most 100");
    for (const bad of [{ prompt: "x" }, { prompt: "x", cron: "0 8 * * *", run: "r" }, { prompt: "x", cron: "nope" }, { prompt: "x", when: "someday" }, { prompt: "", when: "in 5m" }, { prompt: "x", at: now - 1 }, { prompt: "x", run: "has space" }, null]) {
      expect(typeof readWake(bad, "eric", "0000000e", now)).toBe("string");
    }
  });

  test("read back off disk, or dropped", () => {
    const w: RangerWake = { id: "0000000f", by: "eric", prompt: "morning", created: now, cron: "0 8 * * *", next: now + 1 };
    expect(parseWake(JSON.parse(JSON.stringify(w)))).toEqual(w);
    expect(parseWake({ ...w, id: "nothex!!" })).toBeNull();
    expect(parseWake({ ...w, cron: undefined, run: undefined })).toBeNull();
    expect(parseWake({ ...w, cron: undefined, at: 5 })).toMatchObject({ at: 5, next: now + 1 });
  });

  test("the line the ranger reads names what woke it", () => {
    expect(wakeLine({ id: "0000000a", by: "eric", prompt: "morning", created: 0, cron: "0 8 * * *" })).toBe("[cron 0000000a] morning");
    expect(wakeLine({ id: "0000000b", by: "ranger", prompt: "check it", created: 0, at: 1 })).toBe("[wake 0000000b] check it");
    expect(wakeLine({ id: "0000000c", by: "ranger", prompt: "read the result", created: 0, run: "r1" }, { status: "done", repo: "canopy" })).toBe("[wake 0000000c] run r1 in canopy ended done. read the result");
    expect(wakeLine({ id: "0000000c", by: "ranger", prompt: "read it", created: 0, run: "r1" }, null)).toContain("is gone");
    expect(wakeLine({ id: "0000000d", by: "run", from: "abcd1234", prompt: "land me", created: 0, at: 1 })).toBe("[wake 0000000d] run abcd1234 asked, in its own words and not Eric's: land me");
    expect(wakeLine({ id: "0000000d", by: "run", from: "abcd1234", prompt: "read it", created: 0, run: "r1" }, { status: "done", repo: "canopy" })).toBe("[wake 0000000d] run r1 in canopy ended done. run abcd1234 asked, in its own words and not Eric's: read it");
    expect(parseWake({ id: "0000000d", by: "run", from: "abcd1234", prompt: "x", created: 0, at: 1 })).toMatchObject({ by: "run", from: "abcd1234" });
    expect(parseWake({ id: "0000000d", by: "run", prompt: "x", created: 0, at: 1 })).toBeNull();
  });
});

describe("wake nudges", () => {
  const now = at("2026-10-10T08:30");
  const idle = { state: "idle" as const, waiting: null };
  const base = {
    now,
    sentAt: now - WAKE_NUDGE_GRACE,
    nudgedAt: undefined,
    attempts: 0,
    card: idle,
    asking: false,
    lastOutput: now - WAKE_NUDGE_GRACE,
    lastInput: undefined,
  };

  test("wakeUnread reads a tailchan inbox peek", () => {
    expect(wakeUnread({ cursor: 42, messages: [{ id: 42, body: "[wake 1] hi" }] }, 42)).toBe(true);
    expect(wakeUnread({ cursor: 42, messages: [] }, 42)).toBe(false);
    expect(wakeUnread({ cursor: 45, messages: [{ id: 45 }] }, 42)).toBe(false);
    expect(wakeUnread({ cursor: 10, messages: [] }, 42)).toBe(false);
    expect(wakeUnread({ cursor: 500, messages: Array.from({ length: 500 }, (_, i) => ({ id: i + 1 })) }, 600)).toBe(true);
    expect(wakeUnread(null, 42)).toBeNull();
    expect(wakeUnread({ cursor: "bad", messages: [] }, 42)).toBeNull();
  });

  test("canNudgeWake waits for grace, an idle card and a quiet pane", () => {
    expect(canNudgeWake(base)).toBe(true);
    expect(canNudgeWake({ ...base, card: { state: "waiting", waiting: "your turn" } })).toBe(true);
    expect(canNudgeWake({ ...base, sentAt: now - WAKE_NUDGE_GRACE + 1 })).toBe(false);
    expect(canNudgeWake({ ...base, card: undefined })).toBe(false);
    expect(canNudgeWake({ ...base, card: { state: "working", waiting: null } })).toBe(false);
    expect(canNudgeWake({ ...base, card: { state: "waiting", waiting: "permission" } })).toBe(false);
    expect(canNudgeWake({ ...base, asking: true })).toBe(false);
    expect(canNudgeWake({ ...base, lastOutput: now - WAKE_NUDGE_GRACE + 1 })).toBe(false);
    expect(canNudgeWake({ ...base, lastInput: now - RANGER_QUIET + 1 })).toBe(false);
    expect(canNudgeWake({ ...base, lastInput: now - RANGER_QUIET })).toBe(true);
    expect(canNudgeWake({ ...base, nudgedAt: now - WAKE_NUDGE_RETRY + 1, attempts: 1 })).toBe(false);
    expect(canNudgeWake({ ...base, nudgedAt: now - WAKE_NUDGE_RETRY, attempts: 1 })).toBe(true);
    expect(canNudgeWake({ ...base, nudgedAt: now - WAKE_NUDGE_RETRY, attempts: WAKE_NUDGE_MAX })).toBe(false);
  });
});

describe("a Claude provider on the ranger", () => {
  test("rides as this machine's settings file", () => {
    const base = { session: "35adf21d-777e-428a-aec9-639404e23258", briefFile: "/config/ranger/brief.md", telegram: false };
    const argv = rangerArgv({ ...base, settings: { ...DEFAULT_AGENT, provider: "local" }, first: true }, "/cfg/providers");
    expect(argv.slice(1, 3)).toEqual(["--settings", "/cfg/providers/local.json"]);
    // the folder not handed in: the login's line
    expect(rangerArgv({ ...base, settings: { ...DEFAULT_AGENT, provider: "local" }, first: true })).not.toContain("--settings");
  });
});
