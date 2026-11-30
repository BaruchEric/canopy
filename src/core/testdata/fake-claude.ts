/** A stand-in for `claude -p --input-format stream-json --output-format
 *  stream-json`, for the ClaudeDriver tests.
 *
 *  It speaks the part of the wire canopy uses: a `system` init carrying the
 *  session id, assistant and user messages with text, tool_use and
 *  tool_result blocks, `control_request`s for can_use_tool that wait for a
 *  `control_response`, a `control_cancel_request`, and a `result`. It exits
 *  when stdin closes. Everything canopy sends, and the argv, go to
 *  `FAKE_CLAUDE_LOG` one JSON object per line.
 *
 *  `FAKE_CLAUDE_MODE`:
 *    job   asks to run `git push` and `rm x` at once, takes the second back,
 *          and once the first is answered finishes with a result whose text
 *          is `env:$CANOPY_RUN`
 *    chat  answers every user message with a text and a result
 *    counted  the same, after a rate_limit_event that counts both windows:
 *          the 5-hour one at 62% with an hour left, the week at 40% with
 *          three days left, as of when it runs
 *    canopytool  calls canopy's own status tool, as probe P1 saw it, and ends
 *    die   writes "boom" to stderr and exits 3 before any result
 *    limited answers every user message with a synthetic usage-limit result
 *    limitdie writes a synthetic usage limit to stderr and exits 1
 *    ratelimited is limited with the CLI's rate_limit_event first: an
 *          allowed one that counts both windows, then a refusal of the
 *          five-hour window that resets at unix 1793026800
 *    async starts a background Agent and sends a result while it runs, then
 *          a permission request from inside the subagent; once that is
 *          answered, the task notification and the real result
 *    bgshell starts a background shell and ends its turn: a shell never
 *          holds a result
 *    quiet like async, but after the notification it sends nothing more
 *    stray like quiet, but one last subagent message (parent_tool_use_id
 *          set) comes after the task list empties: bookkeeping, not a turn
 *    subtodo like async, but the subagent makes a task of its own first,
 *          TaskCreate and its result both carrying parent_tool_use_id
 *    woke  like async, but the turn the subagent's end wakes asks to run
 *          `bun test` from the main thread before its real result
 *    lost  like async, but the subagent's end comes only as an empty
 *          background_tasks_changed, its task_notification lost
 *    notifyonly like async, but the subagent's end comes only as its
 *          task_notification, with no background_tasks_changed after it
 *    crash like async up to the early result, then writes "subagent lost"
 *          to stderr and exits 7 while the subagent still runs
 *    two   starts two background Agents; the first ends and the turn it
 *          wakes sends a second result while the other still runs, which
 *          then asks a permission; once answered it ends and the real
 *          result follows
 *    hang  says one word and then nothing, as a stalled turn does; the
 *          next user message (the stall watchdog's wrap-up) ends the turn
 *          with the result "wrapped up"
 *    latenudge says one word, then ends the turn on its own 150 ms later
 *          with the result "on my own"; a user message meanwhile is taken
 *          as the next turn once this one ends ("second"), as the CLI does
 *          with a message it did not take into the turn. A SIGTERM is
 *          logged as `{signal: "SIGTERM"}`.
 *    propose plan mode: makes a task, then calls ExitPlanMode. A deny of the
 *          first plan brings a second one, any other deny ends "declined".
 *          FAKE_CLAUDE_EMPTY_PLAN=1 sends a blank first plan, whose deny
 *          ends it.
 *          An allow brings the approval's tool result; the task update and
 *          the result "approved" follow once canopy's last
 *          set_permission_mode has been answered (a bypass refused for want
 *          of the launch flag waits for the fallback after it)
 *
 *    steer  a person's steering, as a probe of the real CLI showed it
 *          (2026-11-12): each turn echoes its message back when
 *          --replay-user-messages is on, says "working on: <message>" and
 *          ends FAKE_STEER_MS (300) later with the result "reply N"
 *          (turns after the first: FAKE_STEER_NEXT_MS, else the same). A
 *          message that comes while a turn runs is queued and runs as the
 *          next turn (a fresh init, its echo, its own result), or with
 *          FAKE_STEER_TAKE=mid is taken into the turn at once (echoed, and
 *          the result says "took" it). FAKE_STEER_SILENT=1 swallows such a
 *          message: never echoed, never run. An `interrupt` control request
 *          ends the running turn with the CLI's interrupt marker and an
 *          error_during_execution result. With FAKE_STEER_AGENT_MS the
 *          first turn starts a background Agent, which ends that long
 *          after (its task_notification and an empty task list); then
 *          FAKE_STEER_AGENT_END=wake starts a turn on its results when
 *          none runs, =exit exits 0, and anything else sends nothing more.
 *
 *  Host control requests (set_permission_mode) are answered the way the
 *  real CLI did (spec P3, P8): a bypass is refused without
 *  --allow-dangerously-skip-permissions. FAKE_CLAUDE_REFUSE_BYPASS=1 refuses
 *  a bypass anyway, FAKE_CLAUDE_REFUSE_MODE=1 refuses every other mode, and
 *  FAKE_CLAUDE_SILENT_MODE never answers: "wait" sends the result 500 ms
 *  after the request, "now" at once.
 *
 *  The background modes use the message shapes a probe of the real CLI
 *  showed (spec P5 and P7): task_started, task_notification and
 *  background_tasks_changed as system messages, and a subagent's own
 *  messages carrying parent_tool_use_id. */

import { appendFileSync } from "node:fs";

const log = process.env["FAKE_CLAUDE_LOG"];
const mode = process.env["FAKE_CLAUDE_MODE"] ?? "job";
const record = (m: unknown): void => {
  if (log) appendFileSync(log, JSON.stringify(m) + "\n");
};
const out = (m: unknown): void => {
  process.stdout.write(JSON.stringify(m) + "\n");
};
const sys = (subtype: string, extra: Record<string, unknown>) => out({ type: "system", subtype, session_id: "sess-1", ...extra });
const tasks = (list: { task_id: string; task_type: string }[]) => sys("background_tasks_changed", { tasks: list });

record({ argv: process.argv.slice(2) });
// latenudge logs the stop it expects, then dies as a SIGTERM death would.
// Only there: a handler runs on the event loop, after any stdin already
// read, and the other modes count on the kill cutting them off at once.
if (mode === "latenudge") {
  process.once("SIGTERM", () => {
    record({ signal: "SIGTERM" });
    process.exit(143);
  });
}
// the CLI's command list, less one built-in canopy offers (security-review)
out({ type: "system", subtype: "init", session_id: "sess-1", cwd: process.cwd(), slash_commands: ["compact", "clear", "init", "code-review", "simplify", "model", "rename"], ...(process.env["FAKE_CLAUDE_MCP"] ? { mcp_servers: JSON.parse(process.env["FAKE_CLAUDE_MCP"]) } : {}) });

let turns = 0;
/** latenudge: whether the first turn ended on its own, and whether a
 *  message came in before it did */
let ownTurnEnded = false;
let queued = false;
let secondTurn = false;
/** the modes that start one background Agent and send a result while it runs */
const ASYNC = new Set(["async", "quiet", "stray", "subtodo", "woke", "lost", "notifyonly", "crash"]);
const bash = (id: string, command: string) =>
  out({
    type: "control_request",
    request_id: id,
    request: { subtype: "can_use_tool", tool_name: "Bash", input: { command }, tool_use_id: `tu-${id}` },
  });

const result = (text: string) =>
  out({ type: "result", subtype: "success", is_error: false, result: text, num_turns: 2, total_cost_usd: 0.02, duration_ms: 4, session_id: "sess-1" });
const toolResult = (id: string, text: string) =>
  out({ type: "user", session_id: "sess-1", message: { role: "user", content: [{ type: "tool_result", tool_use_id: id, content: [{ type: "text", text }], is_error: false }] } });
const exitPlan = (id: string, plan: string, use: string) =>
  out({ type: "control_request", request_id: id, request: { subtype: "can_use_tool", tool_name: "ExitPlanMode", input: { plan }, tool_use_id: use } });

/** propose: the build after an approved plan, which the real CLI starts on its own */
function build(): void {
  out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "tool_use", id: "tu1", name: "TaskUpdate", input: { taskId: "1", status: "completed" } }] } });
  toolResult("tu1", "Updated task #1 status");
  result("approved");
}

/** A control request from canopy: set_permission_mode, answered as the real
 *  CLI did. */
function onHostRequest(m: Record<string, unknown>): void {
  const r = (m["request"] ?? {}) as Record<string, unknown>;
  // a model for the turns that follow (FR-077), answered as the real CLI
  // did: with the model the alias resolved to, or an error
  if (r["subtype"] === "set_model") {
    if (process.env["FAKE_CLAUDE_REFUSE_MODEL"] === "1") out({ type: "control_response", response: { subtype: "error", request_id: m["request_id"], error: "no such model" } });
    else out({ type: "control_response", response: { subtype: "success", request_id: m["request_id"], response: { model: `claude-${String(r["model"])}-5-5` } } });
    return;
  }
  const silent = process.env["FAKE_CLAUDE_SILENT_MODE"];
  if (r["subtype"] === "set_permission_mode" && silent) {
    if (silent === "now") build();
    else setTimeout(build, 500);
    return;
  }
  // spec P8: bypass needs the launch flag, and the refusal names why
  const bypassBlocked =
    r["mode"] === "bypassPermissions" &&
    (!process.argv.includes("--allow-dangerously-skip-permissions") || process.env["FAKE_CLAUDE_REFUSE_BYPASS"] === "1");
  if (r["subtype"] === "set_permission_mode" && bypassBlocked) {
    out({ type: "control_response", response: { subtype: "error", request_id: m["request_id"], error: "Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions", error_code: "bypass_not_launched" } });
    // canopy falls back to acceptEdits: the build waits for that answer
    return;
  }
  if (r["subtype"] === "set_permission_mode" && process.env["FAKE_CLAUDE_REFUSE_MODE"] !== "1") {
    out({ type: "control_response", response: { subtype: "success", request_id: m["request_id"], response: { mode: r["mode"] } } });
    out({ type: "system", subtype: "status", permissionMode: r["mode"], session_id: "sess-1" });
  } else {
    out({ type: "control_response", response: { subtype: "error", request_id: m["request_id"], error: "refused" } });
  }
  if (mode === "propose" && r["subtype"] === "set_permission_mode") build();
}

function onUser(m?: Record<string, unknown>): void {
  turns += 1;
  if (mode === "compare") {
    const content = ((m?.["message"] ?? {}) as Record<string, unknown>)["content"];
    const text = typeof content === "string" ? content : "";
    if (text.startsWith("Compare the ready branches")) {
      const branches = [...text.matchAll(/^## (.+)$/gm)].map((x) => x[1] ?? "").filter(Boolean);
      const ranking = process.env["FAKE_COMPARE_ORDER"] === "prompt" ? branches : [...branches].sort();
      const why = Object.fromEntries(ranking.map((b) => [b, "This branch is sound."]));
      result(`<<<compare\n${JSON.stringify({ ranking, why })}\n>>>\nSound work.`);
    } else {
      result(`done:${process.env["CANOPY_RUN"] ?? ""}`);
    }
    return;
  }
  if (mode === "die") {
    process.stderr.write("boom\n");
    process.exit(3);
  }
  if (mode === "limitdie") {
    process.stderr.write("You've hit your limit · resets 3pm\n");
    process.exit(1);
  }
  if (mode === "ratelimited") {
    out({ type: "rate_limit_event", rate_limit_info: { status: "allowed", resetsAt: 1793000000, rateLimitType: "five_hour", unifiedWindows: { five_hour: { utilization: 0.97, resetsAt: 1793000000, status: "allowed" }, seven_day: { utilization: 0.4, resetsAt: 1793400000, status: "allowed" } } }, session_id: "sess-1" });
    out({ type: "rate_limit_event", rate_limit_info: { status: "rejected", resetsAt: 1793026800, rateLimitType: "five_hour" }, session_id: "sess-1" });
  }
  if (mode === "limited" || mode === "ratelimited") {
    out({ type: "result", subtype: "success", is_error: true, result: "You've hit your limit · resets 3pm", num_turns: 1, total_cost_usd: 0, duration_ms: 2, session_id: "sess-1" });
    return;
  }
  if (mode === "hang") {
    if (turns === 1) {
      out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "text", text: "looking" }] } });
      return;
    }
    out({ type: "result", subtype: "success", is_error: false, result: "wrapped up", num_turns: 1, total_cost_usd: 0, duration_ms: 1, session_id: "sess-1" });
    return;
  }
  if (mode === "latenudge") {
    // the next turn takes its time, as a turn that edits and commits does,
    // and the process ends with it rather than at stdin's end
    const second = () => {
      secondTurn = true;
      out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "text", text: "second" }] } });
      setTimeout(() => {
        result("second");
        process.exit(0);
      }, 1500);
    };
    if (turns === 1) {
      out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "text", text: "looking" }] } });
      setTimeout(() => {
        ownTurnEnded = true;
        result("on my own");
        if (queued) second();
      }, 150);
      return;
    }
    if (ownTurnEnded) second();
    else queued = true;
    return;
  }
  if (mode === "counted") {
    const now = Math.floor(Date.now() / 1000);
    const five = { utilization: 0.62, resetsAt: now + 3600, status: "allowed" };
    out({ type: "rate_limit_event", rate_limit_info: { status: "allowed", resetsAt: five.resetsAt, rateLimitType: "five_hour", isUsingOverage: false, unifiedWindows: { five_hour: five, seven_day: { utilization: 0.4, resetsAt: now + 3 * 86400, status: "allowed" } } }, session_id: "sess-1" });
  }
  if (mode === "chat" || mode === "counted") {
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "text", text: `reply ${turns}` }] } });
    out({ type: "result", subtype: "success", is_error: false, result: `reply ${turns}`, num_turns: 1, total_cost_usd: 0.01, duration_ms: 3, session_id: "sess-1" });
    return;
  }
  if (mode === "propose") {
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "tool_use", id: "tc1", name: "TaskCreate", input: { subject: "Read the code", activeForm: "Reading the code" } }] } });
    toolResult("tc1", "Task #1 created successfully: Read the code");
    exitPlan("req-p1", process.env["FAKE_CLAUDE_EMPTY_PLAN"] === "1" ? "  " : "# Plan\n1. add it", "ep1");
    return;
  }
  if (mode === "two") {
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [
      { type: "tool_use", id: "ag1", name: "Agent", input: { description: "read math.ts", subagent_type: "Explore", prompt: "read it" } },
      { type: "tool_use", id: "ag2", name: "Agent", input: { description: "read log", subagent_type: "Explore", prompt: "read the log" } },
    ] } });
    tasks([{ task_id: "t-ag", task_type: "local_agent" }, { task_id: "t-ag2", task_type: "local_agent" }]);
    sys("task_started", { task_id: "t-ag", tool_use_id: "ag1", task_type: "local_agent", is_backgrounded: true });
    sys("task_started", { task_id: "t-ag2", tool_use_id: "ag2", task_type: "local_agent", is_backgrounded: true });
    out({ type: "result", subtype: "success", is_error: false, result: "early", num_turns: 1, total_cost_usd: 0.01, duration_ms: 1, session_id: "sess-1" });
    // the first subagent ends; the turn it wakes ends while the second runs on
    sys("task_notification", { task_id: "t-ag", tool_use_id: "ag1", status: "completed" });
    tasks([{ task_id: "t-ag2", task_type: "local_agent" }]);
    sys("init", { cwd: process.cwd() });
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "text", text: "One back." }] } });
    out({ type: "result", subtype: "success", is_error: false, result: "middle", num_turns: 2, total_cost_usd: 0.02, duration_ms: 2, session_id: "sess-1" });
    out({ type: "assistant", session_id: "sess-1", parent_tool_use_id: "ag2", message: { role: "assistant", content: [{ type: "tool_use", id: "sub1", name: "Bash", input: { command: "git log" } }] } });
    out({ type: "control_request", request_id: "req-a", request: { subtype: "can_use_tool", tool_name: "Bash", input: { command: "git log" }, tool_use_id: "sub1" } });
    return;
  }
  if (ASYNC.has(mode)) {
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "tool_use", id: "ag1", name: "Agent", input: { description: "read math.ts", subagent_type: "Explore", prompt: "read it" } }] } });
    tasks([{ task_id: "t-ag", task_type: "local_agent" }]);
    sys("task_started", { task_id: "t-ag", tool_use_id: "ag1", task_type: "local_agent", is_backgrounded: true });
    out({ type: "user", session_id: "sess-1", message: { role: "user", content: [{ type: "tool_result", tool_use_id: "ag1", content: [{ type: "text", text: "Async agent launched successfully." }], is_error: false }] } });
    // the early result (spec P5): the main thread's turn ended, the subagent's did not
    out({ type: "result", subtype: "success", is_error: false, result: "early", num_turns: 1, total_cost_usd: 0.01, duration_ms: 1, session_id: "sess-1" });
    if (mode === "crash") {
      process.stderr.write("subagent lost\n");
      process.exit(7);
    }
    if (mode === "subtodo") {
      out({ type: "assistant", session_id: "sess-1", parent_tool_use_id: "ag1", message: { role: "assistant", content: [{ type: "tool_use", id: "st1", name: "TaskCreate", input: { subject: "Read the log", activeForm: "Reading the log" } }] } });
      out({ type: "user", session_id: "sess-1", parent_tool_use_id: "ag1", message: { role: "user", content: [{ type: "tool_result", tool_use_id: "st1", content: [{ type: "text", text: "Task #1 created successfully: Read the log" }], is_error: false }] } });
    }
    out({ type: "assistant", session_id: "sess-1", parent_tool_use_id: "ag1", message: { role: "assistant", content: [{ type: "tool_use", id: "sub1", name: "Bash", input: { command: "git log" } }] } });
    out({ type: "control_request", request_id: "req-a", request: { subtype: "can_use_tool", tool_name: "Bash", input: { command: "git log" }, tool_use_id: "sub1" } });
    return;
  }
  if (mode === "canopytool") {
    // the call probe P1 saw, once the model has loaded the deferred tool
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "tool_use", id: "mc1", name: "mcp__canopy__canopy_status", input: {} }] } });
    out({ type: "user", session_id: "sess-1", message: { role: "user", content: [{ type: "tool_result", tool_use_id: "mc1", content: [{ type: "text", text: "app  main" }], is_error: false }] } });
    out({ type: "result", subtype: "success", is_error: false, result: "read the board", num_turns: 1, total_cost_usd: 0.01, duration_ms: 1, session_id: "sess-1" });
    return;
  }
  if (mode === "bgshell") {
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "tool_use", id: "sh1", name: "Bash", input: { command: "bun run dev", run_in_background: true } }] } });
    tasks([{ task_id: "t-sh", task_type: "local_bash" }]);
    sys("task_started", { task_id: "t-sh", tool_use_id: "sh1", task_type: "local_bash", is_backgrounded: true });
    out({ type: "result", subtype: "success", is_error: false, result: "server up", num_turns: 1, total_cost_usd: 0.01, duration_ms: 1, session_id: "sess-1" });
    return;
  }
  out({
    type: "assistant",
    session_id: "sess-1",
    message: {
      role: "assistant",
      content: [
        { type: "text", text: "Looking." },
        { type: "tool_use", id: "tu1", name: "Bash", input: { command: "git status" } },
        { type: "tool_use", id: "tu2", name: "Write", input: { file_path: "src/a.ts", content: "x" } },
      ],
    },
  });
  bash("req-1", "git push");
  bash("req-2", "rm x");
  out({ type: "control_cancel_request", request_id: "req-2" });
}

function onResponse(m: Record<string, unknown>): void {
  const response = (m["response"] ?? {}) as Record<string, unknown>;
  if (mode === "propose") {
    const id = response["request_id"];
    const behavior = ((response["response"] ?? {}) as Record<string, unknown>)["behavior"];
    if (behavior === "allow" && (id === "req-p1" || id === "req-p2")) {
      // spec P2; the build waits for canopy's mode switch
      toolResult(id === "req-p1" ? "ep1" : "ep2", "User has approved your plan. You can now start coding.");
    } else if (behavior === "deny" && id === "req-p1" && process.env["FAKE_CLAUDE_EMPTY_PLAN"] !== "1") {
      exitPlan("req-p2", "# Plan v2\n1. add it\n2. test it", "ep2");
    } else if (behavior === "deny") {
      result("declined");
    }
    return;
  }
  if (mode === "woke" && response["request_id"] === "req-m") {
    out({ type: "user", session_id: "sess-1", message: { role: "user", content: [{ type: "tool_result", tool_use_id: "m1", content: [{ type: "text", text: "12 pass" }], is_error: false }] } });
    out({ type: "result", subtype: "success", is_error: false, result: "final", num_turns: 3, total_cost_usd: 0.05, duration_ms: 9, session_id: "sess-1" });
    return;
  }
  if ((ASYNC.has(mode) || mode === "two") && response["request_id"] === "req-a") {
    const two = mode === "two";
    out({ type: "user", session_id: "sess-1", parent_tool_use_id: two ? "ag2" : "ag1", message: { role: "user", content: [{ type: "tool_result", tool_use_id: "sub1", content: [{ type: "text", text: "abc123 first" }], is_error: false }] } });
    if (mode !== "lost") sys("task_notification", { task_id: two ? "t-ag2" : "t-ag", tool_use_id: two ? "ag2" : "ag1", status: "completed" });
    if (mode !== "notifyonly") tasks([]);
    if (mode === "quiet") return;
    if (mode === "stray") {
      out({ type: "assistant", session_id: "sess-1", parent_tool_use_id: "ag1", message: { role: "assistant", content: [{ type: "text", text: "late word" }] } });
      return;
    }
    if (mode === "woke") {
      // the fresh init and the main thread's own turn (spec P5)
      sys("init", { cwd: process.cwd() });
      out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "tool_use", id: "m1", name: "Bash", input: { command: "bun test" } }] } });
      out({ type: "control_request", request_id: "req-m", request: { subtype: "can_use_tool", tool_name: "Bash", input: { command: "bun test" }, tool_use_id: "m1" } });
      return;
    }
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "text", text: "All read." }] } });
    out({ type: "result", subtype: "success", is_error: false, result: "final", num_turns: 3, total_cost_usd: 0.05, duration_ms: 9, session_id: "sess-1" });
    return;
  }
  if (response["request_id"] !== "req-1") return;
  out({
    type: "user",
    session_id: "sess-1",
    message: { role: "user", content: [{ type: "tool_result", tool_use_id: "tu1", content: [{ type: "text", text: "clean" }], is_error: false }] },
  });
  toolResult("tu2", "written");
  out({
    type: "result",
    subtype: "success",
    is_error: false,
    result: `env:${process.env["CANOPY_RUN"] ?? ""}`,
    num_turns: 2,
    total_cost_usd: 0.12,
    duration_ms: 5,
    // a later session id is not the run's
    session_id: "sess-2",
  });
}

/* ---------- steer mode ---------- */

const replays = process.argv.includes("--replay-user-messages");
let steerBusy = false;
let steerTurns = 0;
let steerEof = false;
let steerTimer: ReturnType<typeof setTimeout> | null = null;
const steerQueue: string[] = [];
let steerTook: string[] = [];
const echo = (text: string) => {
  if (replays) out({ type: "user", session_id: "sess-1", message: { role: "user", content: text }, isReplay: true });
};

/** a turn; one the CLI starts on its own (a subagent's end) echoes nothing */
function steerStart(text: string, sent = true): void {
  steerBusy = true;
  steerTurns += 1;
  if (steerTurns > 1) sys("init", { cwd: process.cwd() });
  if (sent) echo(text);
  out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "text", text: `working on: ${text}` }] } });
  if (steerTurns === 1 && process.env["FAKE_STEER_AGENT_MS"]) steerAgent(Number(process.env["FAKE_STEER_AGENT_MS"]));
  const ms = (steerTurns > 1 ? process.env["FAKE_STEER_NEXT_MS"] : undefined) ?? process.env["FAKE_STEER_MS"] ?? 300;
  steerTimer = setTimeout(() => steerEnd(false), Number(ms));
}

/** a background Agent that ends `ms` later, as the async modes' does */
function steerAgent(ms: number): void {
  out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "tool_use", id: "ag1", name: "Agent", input: { description: "read math.ts", subagent_type: "Explore", prompt: "read it" } }] } });
  tasks([{ task_id: "t-ag", task_type: "local_agent" }]);
  sys("task_started", { task_id: "t-ag", tool_use_id: "ag1", task_type: "local_agent", is_backgrounded: true });
  toolResult("ag1", "Async agent launched successfully.");
  setTimeout(() => {
    sys("task_notification", { task_id: "t-ag", tool_use_id: "ag1", status: "completed" });
    tasks([]);
    const end = process.env["FAKE_STEER_AGENT_END"];
    if (end === "exit") process.exit(0);
    if (end === "wake" && !steerBusy) steerStart("the subagent's results", false);
  }, ms);
}

function steerEnd(interrupted: boolean): void {
  steerBusy = false;
  steerTimer = null;
  const cost = 0.01 * steerTurns;
  if (interrupted) {
    out({ type: "user", session_id: "sess-1", message: { role: "user", content: [{ type: "text", text: "[Request interrupted by user for tool use]" }] } });
    out({ type: "result", subtype: "error_during_execution", is_error: true, terminal_reason: "aborted_tools", errors: ["[ede_diagnostic] result_type=user last_content_type=n/a stop_reason=tool_use"], num_turns: 1, total_cost_usd: cost, duration_ms: 2, session_id: "sess-1" });
  } else {
    const text = `reply ${steerTurns}${steerTook.length ? ` (took ${steerTook.join(", ")})` : ""}`;
    out({ type: "assistant", session_id: "sess-1", message: { role: "assistant", content: [{ type: "text", text }] } });
    out({ type: "result", subtype: "success", is_error: false, result: text, num_turns: 1, total_cost_usd: cost, duration_ms: 3, session_id: "sess-1" });
  }
  steerTook = [];
  const next = steerQueue.shift();
  // busy from now, as the CLI is: a message that comes before the queued
  // turn starts queues behind it rather than starting a turn of its own
  if (next !== undefined) {
    steerBusy = true;
    setTimeout(() => steerStart(next), 20);
  }
  else if (steerEof) process.exit(0);
}

function steerUser(m: Record<string, unknown>): void {
  const content = ((m["message"] ?? {}) as Record<string, unknown>)["content"];
  const text = typeof content === "string" ? content : "";
  if (!steerBusy) return steerStart(text);
  if (process.env["FAKE_STEER_SILENT"] === "1") return;
  if (process.env["FAKE_STEER_TAKE"] === "mid") {
    echo(text);
    steerTook.push(text);
    return;
  }
  steerQueue.push(text);
}

function steerControl(m: Record<string, unknown>): void {
  const r = (m["request"] ?? {}) as Record<string, unknown>;
  if (r["subtype"] !== "interrupt") {
    out({ type: "control_response", response: { subtype: "error", request_id: m["request_id"], error: "not in steer mode" } });
    return;
  }
  out({ type: "control_response", response: { subtype: "success", request_id: m["request_id"], response: { still_queued: [] } } });
  if (!steerBusy) return;
  if (steerTimer) clearTimeout(steerTimer);
  steerEnd(true);
}

const dec = new TextDecoder();
let buf = "";
for await (const chunk of Bun.stdin.stream()) {
  buf += dec.decode(chunk, { stream: true });
  let nl = buf.indexOf("\n");
  while (nl !== -1) {
    const line = buf.slice(0, nl).trim();
    buf = buf.slice(nl + 1);
    nl = buf.indexOf("\n");
    if (!line) continue;
    const m = JSON.parse(line) as Record<string, unknown>;
    record(m);
    if (mode === "steer") {
      if (m["type"] === "user") steerUser(m);
      else if (m["type"] === "control_request") steerControl(m);
      continue;
    }
    if (m["type"] === "user") onUser(m);
    else if (m["type"] === "control_response") onResponse(m);
    else if (m["type"] === "control_request") onHostRequest(m);
  }
}
record({ eof: true });
// steer mode finishes the turn it runs, and the one queued behind it, first
if (mode === "steer") {
  steerEof = true;
  if (steerBusy || steerQueue.length > 0) await new Promise(() => {});
}
// latenudge's next turn ends the process itself, as the CLI finishes a turn before it exits on stdin's end
if (!secondTurn) process.exit(0);
