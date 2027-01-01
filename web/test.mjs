// Runs the program DITTO uploads in Cloudflare's own simulator, and tries to get in.
//   DITTO_SAVE_WORKER=worker.js cargo test --test online
//   npm i --no-save miniflare@4 && node web/test.mjs worker.js
import { Miniflare, Response } from "miniflare";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

const TEAM = "https://team.cloudflareaccess.com";
const AUD = "a".repeat(64);
const RSA = { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" };
const [real, other] = await Promise.all([0, 1].map(() => crypto.subtle.generateKey(RSA, true, ["sign", "verify"])));
const jwk = { ...(await crypto.subtle.exportKey("jwk", real.publicKey)), kid: "k1", use: "sig" };
let asked = 0;
const mf = (bindings) => new Miniflare({
  modules: [{ type: "ESModule", path: "worker.js", contents: readFileSync(process.argv[2], "utf8") }],
  modulesRoot: "/",
  compatibilityDate: "2026-06-01",
  kvNamespaces: ["INDEX"],
  bindings,
  outboundService(r) {
    asked++;
    assert.equal(r.url, `${TEAM}/cdn-cgi/access/certs`);
    return Response.json({ keys: [jwk] });
  },
});
const b64 = (x) => Buffer.from(typeof x === "string" ? x : JSON.stringify(x)).toString("base64url");
const now = Math.floor(Date.now() / 1000);
async function token(claims = {}, head = {}, key = real) {
  const h = b64({ alg: "RS256", kid: "k1", ...head });
  const c = b64({ iss: TEAM, aud: [AUD], exp: now + 600, nbf: now - 5, email: "me@example.com", ...claims });
  const s = await crypto.subtle.sign(RSA.name, key.privateKey, new TextEncoder().encode(`${h}.${c}`));
  return `${h}.${c}.${Buffer.from(s).toString("base64url")}`;
}

const m = mf({ TEAM, AUD });
const go = (path, t, method = "GET", extra = {}) =>
  m.dispatchFetch(`https://x.workers.dev${path}`, { method, headers: { ...(t && { "cf-access-jwt-assertion": t }), ...extra } });
const kv = await m.getKVNamespace("INDEX");
const id = "0123456789abcdef0123456789abcdef";
await kv.put("now", "{\"v\":1}");
await kv.put(`${id}-0`, "zipped");
await kv.put("private", "never");

const good = await token();
const [h, c, s] = good.split(".");
const wrong = {
  nothing: null,
  rubbish: "a.b.c",
  "another key": await token({}, {}, other),
  "an unknown key": await token({}, { kid: "k2" }),
  "out of date": await token({ exp: now - 1 }),
  "no end": await token({ exp: undefined }),
  "not yet": await token({ nbf: now + 900 }),
  "for another page": await token({ aud: ["b".repeat(64)] }),
  "from another team": await token({ iss: "https://evil.cloudflareaccess.com" }),
  "no email": await token({ email: undefined }),
  "no signature": `${b64({ alg: "none", kid: "k1" })}.${c}.`,
  "another signature type": `${b64({ alg: "HS256", kid: "k1" })}.${c}.${s}`,
  "changed afterwards": `${h}.${b64({ iss: TEAM, aud: [AUD], exp: now + 600, email: "x@example.com" })}.${s}`,
};
for (const [what, t] of Object.entries(wrong)) {
  for (const p of ["/", "/page.js", "/data/now", `/data/${id}-0`]) {
    const r = await go(p, t);
    assert.equal(r.status, 403, `${what}: ${p}`);
    assert.equal(await r.text(), "Sign in to see this index.");
  }
}
// A name in a header or a cookie is not a sign-in.
assert.equal((await go("/", null, "GET", { "cf-access-authenticated-user-email": "me@example.com", cookie: `CF_Authorization=${good}` })).status, 403);

for (const [p, type] of [["/", "text/html"], ["/page.js", "text/javascript"], ["/page.css", "text/css"], ["/data/now", "application/json"], [`/data/${id}-0`, "application/octet-stream"]]) {
  const r = await go(p, good);
  assert.equal(r.status, 200, p);
  assert.ok(r.headers.get("content-type").startsWith(type));
  assert.equal(r.headers.get("cache-control"), "no-store");
  assert.ok(r.headers.get("content-security-policy").includes("default-src 'none'"));
  await r.arrayBuffer();
}
for (const p of ["/data/private", "/data/../private", "/data/", "/private", `/data/${id}-9`, "/data/now%2f"]) {
  const r = await go(p, good);
  assert.equal(r.status, 404, p);
  await r.text();
}
for (const w of ["POST", "PUT", "DELETE", "PATCH"]) assert.equal((await go("/data/now", good, w)).status, 405);
assert.ok(asked <= 2, `keys were fetched ${asked} times`);
await m.dispose();

// Without its settings, it lets nobody in.
for (const b of [{}, { TEAM }, { AUD }]) {
  const e = mf(b);
  const r = await e.dispatchFetch("https://x.workers.dev/", { headers: { "cf-access-jwt-assertion": good } });
  assert.equal(r.status, 403);
  await r.text();
  await e.dispose();
}
console.log("Only people who signed in can read the index, and nobody can change it.");
