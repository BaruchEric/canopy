/** A `bun --preload` for the parity scripts: what the AI SDK would send to
 *  the Vercel AI Gateway goes to the stand-in `CANOPY_GATEWAY_URL` names
 *  (fake-gateway.ts) instead. jev.ts builds its gateway with no base URL, so
 *  the Bun server has no setting for this; canopy-server reads the same
 *  variable itself (rust/crates/canopy-server/src/jev.rs).
 *
 *  With this loaded nothing reaches the real gateway: a request to its host
 *  that the stand-in's base does not cover, or any at all while the
 *  variable is unset, is refused here. Every other request goes out as it
 *  was made. */

const REAL_BASE = "https://ai-gateway.vercel.sh/v4/ai";
const REAL_HOST = "ai-gateway.vercel.sh";
const standIn = (process.env["CANOPY_GATEWAY_URL"] ?? "").replace(/\/$/, "");

function urlOf(input: string | URL | Request): string {
  if (typeof input === "string") return input;
  return input instanceof URL ? input.href : input.url;
}

/** The stand-in's URL for a request to the real gateway, null for any other. */
function redirected(url: string): string | null {
  if (standIn !== "" && (url === REAL_BASE || url.startsWith(`${REAL_BASE}/`))) return standIn + url.slice(REAL_BASE.length);
  let host = "";
  try {
    host = new URL(url).hostname;
  } catch {
    return null;
  }
  if (host === REAL_HOST) throw new TypeError(`gateway-redirect: nothing here may reach ${REAL_HOST} (${url})`);
  return null;
}

const real = globalThis.fetch;
globalThis.fetch = Object.assign(async (input: string | URL | Request, init?: RequestInit): Promise<Response> => {
  // a refusal thrown here is the call's rejection, as a failed fetch is
  const to = redirected(urlOf(input));
  if (to === null) return real(input, init);
  return input instanceof Request ? real(new Request(to, input), init) : real(to, init);
}, real);
