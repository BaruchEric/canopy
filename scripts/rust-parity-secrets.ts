/**
 * A scratch secret store for scripts/rust-parity.sh's `secrets recover`
 * steps, made and read by the TypeScript. rust/crates/canopy-core/examples/
 * secretstore.rs is the same program in Rust: each makes the same store
 * (fresh keys, the same names, stamps, values and sinks) and reads a
 * recovered one the same way, so either side's recovery is read by both.
 * Every key here is made for the step and thrown away with its folder.
 *
 *   bun scripts/rust-parity-secrets.ts make <dir>
 *   bun scripts/rust-parity-secrets.ts check <dir> <keys-dir>
 *   bun scripts/rust-parity-secrets.ts wrap <identity-file> <out>
 *   bun scripts/rust-parity-secrets.ts unwrap <identity-file> <wrapped>
 *   bun scripts/rust-parity-secrets.ts mask <secrets.json>
 */
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { identityToRecipient } from "age-encryption";
import { newIdentity, newSigningKey, openValue, sealValue, signingKey, unwrapIdentity, wrapIdentity } from "../src/core/secretcrypt";
import { emptyFile, fileProblems, parseSecretFile, recipientKeys, recipientsFor, serializeFile, signFile, verifyFile } from "../src/core/secretfile";

const T1 = "2026-10-14T12:00:00.000Z";
const T2 = "2026-11-02T08:30:00.000Z";
const VALUES: Record<string, string> = {
  cf_token: "scratch-cf-0x5eed",
  gh_token: "scratch-gh-0x5eed",
  "plain.one": 'scratch ünïcode ✓ "quoted"\n',
};
const PASS = "scratch passphrase 1";

const line = async (file: string): Promise<string> =>
  (await readFile(file, "utf8")).split("\n").map((l) => l.trim()).find((l) => l.startsWith("AGE-SECRET-KEY-1")) ?? "";

async function make(dir: string): Promise<void> {
  const bg = await newIdentity();
  const mini = await newIdentity();
  const mac = await newIdentity();
  const wrong = await newIdentity();
  await mkdir(`${dir}/checkout`, { recursive: true });
  await writeFile(`${dir}/breakglass.txt`, `# created: 2026-10-14T12:00:00Z\n# public key: ${bg.recipient}\n${bg.identity}\n`);
  await writeFile(`${dir}/wrong.txt`, `# public key: ${wrong.recipient}\n${wrong.identity}\n`);
  await writeFile(`${dir}/mac.txt`, `${mac.identity}\n`);
  await writeFile(`${dir}/mini-old.txt`, `${mini.identity}\n`);
  await writeFile(`${dir}/values.json`, `${JSON.stringify(VALUES, null, 2)}\n`);
  const f = emptyFile({ mini: mini.recipient, mac: mac.recipient, breakglass: bg.recipient });
  f.seq = 4;
  f.sinks["dns"] = { machine: "mac", path: "/Users/e/dns/.env", format: "dotenv", keys: { CF_TOKEN: "cf_token" }, restart: "none" };
  f.sinks["pad"] = { machine: "gpd", path: "/home/e/pad/settings.json", format: "json", keys: { "gh.token": "gh_token" } };
  const meta: Record<string, { description: string; tags: string[]; rotated: string; allow: string[] }> = {
    cf_token: { description: "dns edits", tags: ["dns"], rotated: T1, allow: ["sink:dns"] },
    gh_token: { description: "", tags: [], rotated: T2, allow: ["sink:pad", `mcp:github#${"ab".repeat(32)}`] },
    "plain.one": { description: "no sink", tags: ["a", "b"], rotated: T2, allow: [] },
  };
  for (const [name, m] of Object.entries(meta)) {
    f.secrets[name] = { ...m, created: T1, to: [], value: "" };
  }
  for (const [name, m] of Object.entries(meta)) {
    const to = recipientsFor(f, name);
    const keyed = recipientKeys(f, to);
    if ("missing" in keyed) throw new Error(`no key for ${keyed.missing.join(", ")}`);
    f.secrets[name] = { ...m, created: T1, to, value: await sealValue(name, VALUES[name] ?? "", m.rotated, keyed.keys) };
  }
  const k = await newSigningKey();
  await writeFile(`${dir}/checkout/secrets.json`, serializeFile(await signFile(f, await signingKey(k.privateB64), "mini")));
}

async function check(dir: string, keys: string): Promise<void> {
  const parsed = parseSecretFile(await readFile(`${dir}/checkout/secrets.json`, "utf8"));
  if ("error" in parsed) {
    console.log(`does not parse: ${parsed.error}`);
    return;
  }
  const f = parsed.file;
  const fresh = await line(`${keys}/mini.age`);
  const pub = (await readFile(`${keys}/signing.pub`, "utf8")).trim();
  const values = JSON.parse(await readFile(`${dir}/values.json`, "utf8")) as Record<string, string>;
  const who: [string, string][] = [
    ["new mini", fresh],
    ["breakglass", await line(`${dir}/breakglass.txt`)],
    ["mac", await line(`${dir}/mac.txt`)],
    ["old mini", await line(`${dir}/mini-old.txt`)],
  ];
  console.log(`seq ${f.seq}, signed by ${f.signature?.by ?? "nobody"}`);
  console.log(`signature: ${(await verifyFile(f, pub)) ? "verifies" : "does not verify"} with signing.pub`);
  console.log(`keys: ${Object.keys(f.keys).join(", ")}`);
  console.log(`the mini key is mini.age's: ${f.keys["mini"] === (await identityToRecipient(fresh)) ? "yes" : "no"}`);
  console.log(`problems: ${fileProblems(f).join("; ") || "none"}`);
  for (const [name, e] of Object.entries(f.secrets)) {
    const parts: string[] = [];
    for (const [label, id] of who) {
      try {
        const v = await openValue(e.value, id, { name, rotated: e.rotated });
        parts.push(`${label} opens it (${v === values[name] ? "the value sealed" : "another value"})`);
      } catch {
        parts.push(`${label} does not`);
      }
    }
    console.log(`${name}: to ${e.to.join(", ")}; ${parts.join("; ")}`);
  }
}

async function wrap(identityFile: string, out: string): Promise<void> {
  await writeFile(out, await wrapIdentity(await line(identityFile), PASS, 10));
}

async function unwrap(identityFile: string, wrapped: string): Promise<void> {
  const text = await readFile(wrapped, "utf8");
  const id = await unwrapIdentity(text, PASS);
  console.log(`unwraps to the identity in ${identityFile.split("/").pop()}: ${id === (await line(identityFile)) ? "yes" : "no"}`);
  console.log(`with another passphrase: ${await unwrapIdentity(text, "not it").catch((e: Error) => e.message)}`);
}

/** The file with what each recovery makes anew held to its length: the new
 *  mini recipient, the signature, and every armored value's base64. */
async function mask(file: string): Promise<void> {
  const text = await readFile(file, "utf8");
  const x = (s: string) => "x".repeat(s.length);
  process.stdout.write(
    text
      .replace(/("mini": ")(age1[02-9ac-hj-np-z]{58})"/, (_m, a: string, r: string) => `${a}${x(r)}"`)
      .replace(/("sig": ")([A-Za-z0-9+/=]+)"/, (_m, a: string, s: string) => `${a}${x(s)}"`)
      .replace(/\\n([A-Za-z0-9+/=]{1,64})(?=\\n)/g, (_m, b: string) => `\\n${x(b)}`),
  );
}

const [cmd, a = "", b = ""] = process.argv.slice(2);
if (cmd === "make") await make(a);
else if (cmd === "check") await check(a, b);
else if (cmd === "wrap") await wrap(a, b);
else if (cmd === "unwrap") await unwrap(a, b);
else if (cmd === "mask") await mask(a);
else {
  console.error("usage: rust-parity-secrets.ts make|check|wrap|unwrap|mask ...");
  process.exit(2);
}
