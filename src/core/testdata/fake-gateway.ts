/** A stand-in for the Vercel AI Gateway's decision-model endpoint, for the
 *  parity scripts (scripts/rust-flow-parity.sh, rust-landing-parity.sh and
 *  rust-server-parity.sh). No parity step may ask the real gateway, so each
 *  server under comparison is pointed at one of these: canopy-server by
 *  `CANOPY_GATEWAY_URL`, the Bun server by the preload gateway-redirect.ts.
 *
 *  It listens on 127.0.0.1 on the port `FAKE_GATEWAY_PORT` names (a free
 *  one when that is unset or 0) and prints its base URL,
 *  `http://127.0.0.1:<port>/v4/ai`, as its first line. Every request is
 *  appended to `FAKE_GATEWAY_LOG` as one JSON object a line: the method,
 *  the path, the headers the SDK sets (authorization, content-type and
 *  every `ai-` header, in the order of their names) and the body as its
 *  bytes arrived. Two servers that sent the same requests leave the same
 *  log.
 *
 *  It answers a question set so that canopy's decision goes ahead: the
 *  first option of a choice question at 0.9 with the rest shared between
 *  the others, `evidence` at 0.9 and every other boolean at 0.03. A
 *  directive anywhere in the state text changes that:
 *
 *    [jev:<option>]        choose that option of the choice question
 *    [jev:<id>=<number>]   that boolean question's probability
 *    [jev:down]            500 with a typed error body
 *    [jev:garbage]         200 with a body that is no JSON */

import { appendFileSync } from "node:fs";

const logPath = process.env["FAKE_GATEWAY_LOG"];
const port = Number(process.env["FAKE_GATEWAY_PORT"] ?? "0");

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** The state a request carries: the text of its state parts. */
function stateOf(body: unknown): string {
  if (!isRecord(body) || !Array.isArray(body["stateParts"])) return "";
  const parts: unknown[] = body["stateParts"];
  return parts.map((p) => (isRecord(p) && typeof p["text"] === "string" ? p["text"] : "")).join("\n");
}

function directives(state: string): string[] {
  return [...state.matchAll(/\[jev:([^\]]+)\]/g)].map((m) => m[1] ?? "");
}

function answer(body: unknown): { status: number; text: string } {
  const said = directives(stateOf(body));
  if (said.includes("down")) {
    return { status: 500, text: JSON.stringify({ error: { message: "the stand-in gateway is down", type: "internal_server_error" } }) };
  }
  if (said.includes("garbage")) return { status: 200, text: "not json" };
  const questions = isRecord(body) && isRecord(body["questions"]) ? body["questions"] : {};
  const answers: Record<string, unknown> = {};
  for (const [id, question] of Object.entries(questions)) {
    if (!isRecord(question)) continue;
    if (question["type"] === "choice") {
      const options = isRecord(question["criteria"]) ? Object.keys(question["criteria"]) : [];
      const choice = options.find((o) => said.includes(o)) ?? options[0] ?? "";
      const others = options.length > 1 ? 0.1 / (options.length - 1) : 0;
      const probabilities = Object.fromEntries(options.map((o) => [o, o === choice ? 1 - others * (options.length - 1) : others]));
      answers[id] = { type: "choice", choice, probabilities };
    } else {
      const set = said.find((d) => d.startsWith(`${id}=`));
      const probability = set === undefined ? (id === "evidence" ? 0.9 : 0.03) : Number(set.slice(id.length + 1));
      answers[id] = { type: "boolean", probability };
    }
  }
  return { status: 200, text: JSON.stringify({ answers }) };
}

const server = Bun.serve({
  hostname: "127.0.0.1",
  port,
  async fetch(req) {
    const text = await req.text();
    const headers: Record<string, string> = {};
    for (const name of [...req.headers.keys()].sort()) {
      if (name === "authorization" || name === "content-type" || name.startsWith("ai-")) headers[name] = req.headers.get(name) ?? "";
    }
    if (logPath) {
      appendFileSync(logPath, `${JSON.stringify({ method: req.method, path: new URL(req.url).pathname, headers, body: text })}\n`);
    }
    let body: unknown = null;
    try {
      body = JSON.parse(text);
    } catch {
      body = null;
    }
    const a = answer(body);
    return new Response(a.text, { status: a.status, headers: { "content-type": "application/json" } });
  },
});
process.stdout.write(`http://127.0.0.1:${server.port}/v4/ai\n`);
