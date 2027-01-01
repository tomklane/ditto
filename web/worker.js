// Shows the DITTO index to people who signed in through Cloudflare Access, and to nobody else.
// It can only read. DITTO uploads the index through Cloudflare's own API, not through here.
// DITTO puts the page in front of this as three texts: PAGE, SCRIPT and STYLE.

const HEADERS = {
  "cache-control": "no-store",
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "x-robots-tag": "noindex, nofollow",
  "x-frame-options": "DENY",
  "strict-transport-security": "max-age=31536000",
  "content-security-policy":
    "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; " +
    "base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
};

const reply = (body, status, type) =>
  new Response(body, { status, headers: { ...HEADERS, "content-type": type } });
const no = (status, text) => reply(text, status, "text/plain; charset=utf-8");

let keys = new Map();
let keysAt = 0;

async function keyFor(team, kid) {
  const age = Date.now() - keysAt;
  // Cloudflare changes its keys every few weeks. An unknown one is looked up at most twice a minute.
  if (age > 3600e3 || (!keys.has(kid) && age > 30e3)) {
    const r = await fetch(`${team}/cdn-cgi/access/certs`);
    if (!r.ok) throw new Error("no keys");
    const found = new Map();
    for (const k of (await r.json()).keys) {
      if (k.kty !== "RSA") continue;
      found.set(
        k.kid,
        await crypto.subtle.importKey(
          "jwk",
          { kty: k.kty, n: k.n, e: k.e, alg: "RS256", ext: true },
          { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
          false,
          ["verify"],
        ),
      );
    }
    keys = found;
    keysAt = Date.now();
  }
  return keys.get(kid);
}

const bytes = (s) =>
  Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
const json = (s) => JSON.parse(new TextDecoder().decode(bytes(s)));

// Who signed in, or null. Checked here as well, in case the sign-in in front is ever turned off.
async function visitor(request, env) {
  if (!env.TEAM || !env.AUD) return null;
  const parts = (request.headers.get("cf-access-jwt-assertion") || "").split(".");
  if (parts.length !== 3) return null;
  try {
    const head = json(parts[0]);
    if (head.alg !== "RS256" || !head.kid) return null;
    const key = await keyFor(env.TEAM, head.kid);
    if (!key) return null;
    const signed = new TextEncoder().encode(`${parts[0]}.${parts[1]}`);
    if (!(await crypto.subtle.verify("RSASSA-PKCS1-v1_5", key, bytes(parts[2]), signed))) return null;
    const c = json(parts[1]);
    const now = Date.now() / 1000;
    const aud = Array.isArray(c.aud) ? c.aud : [c.aud];
    if (c.iss !== env.TEAM || !aud.includes(env.AUD)) return null;
    if (!(c.exp > now) || (c.nbf && c.nbf > now + 60)) return null;
    return c.email || null;
  } catch {
    return null;
  }
}

export default {
  async fetch(request, env) {
    if (!(await visitor(request, env))) return no(403, "Sign in to see this index.");
    if (request.method !== "GET") return no(405, "This index can only be read.");
    const path = new URL(request.url).pathname;
    if (path === "/") return reply(PAGE, 200, "text/html; charset=utf-8");
    if (path === "/page.js") return reply(SCRIPT, 200, "text/javascript; charset=utf-8");
    if (path === "/page.css") return reply(STYLE, 200, "text/css; charset=utf-8");
    const m = path.match(/^\/data\/(now|[0-9a-f]{16,64}-\d{1,3})$/);
    if (!m) return no(404, "There's nothing here.");
    const data = await env.INDEX.get(m[1], "stream");
    if (!data) return no(404, "Nothing was uploaded yet.");
    return reply(data, 200, m[1] === "now" ? "application/json" : "application/octet-stream");
  },
};
