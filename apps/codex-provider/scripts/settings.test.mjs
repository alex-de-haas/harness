import assert from "node:assert/strict";
import { createHash, webcrypto } from "node:crypto";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

// Exercise the actual browser sign-in intent against the Core v2 wire contract.
// No account, external requests or running browser is needed for this test.
test("sign-in binds Core's 64-digit state, challenge, window and origin", async () => {
  const script = await readFile(new URL("../settings/settings.js", import.meta.url), "utf8");
  const origin = "https://provider.test";
  const coreOrigin = "https://core.test";
  const fields = {};
  const elements = new Map();
  const element = id => {
    if (!elements.has(id)) elements.set(id, { id, close() {}, replaceChildren() {}, append() {} });
    return elements.get(id);
  };
  let listener, exchange;
  const form = {
    append(field) { fields[field.name] = field.value; },
    submit() {
      const data = { type: "hosty:app-auth-code", code: "foreign", state: fields.state };
      listener({ source: popup, origin, data });
      listener({ source: {}, origin: coreOrigin, data });
      listener({ source: popup, origin: coreOrigin, data: { ...data, state: "wrong" } });
      listener({ source: popup, origin: coreOrigin, data: { ...data, code: "valid" } });
    },
  };
  const popup = {
    close() {},
    document: { createElement: tag => tag === "form" ? form : {}, body: { append() {} } },
  };
  const context = {
    TextEncoder, URL, URLSearchParams, btoa, crypto: webcrypto, location: { origin },
    setInterval, clearInterval, setTimeout, clearTimeout,
    document: { getElementById: element, documentElement: { dataset: {} }, createElement: () => ({}) },
    matchMedia: () => ({ addEventListener() {} }),
    addEventListener: (_, fn) => { listener = fn; },
    removeEventListener: () => {},
    open: () => popup, self: null, top: null,
    fetch: async (path, options) => {
      if (path === "/api/auth/exchange") exchange = JSON.parse(options.body);
      const data = path === "/api/config" ? { appId: "haas.codex-provider", coreOrigin, protocol: 2 } : { connections: [] };
      return { ok: true, status: 200, json: async () => data };
    },
  };
  runInNewContext(script, context);
  await element("signin").onclick();
  assert.equal(form.action, coreOrigin + "/api/apps/haas.codex-provider/sign-in-intent");
  assert.equal(form.method, "POST");
  assert.equal(fields.responseMode, "web_message");
  assert.match(fields.state, /^[a-f0-9]{64}$/);
  assert.equal(fields.redirectUri, origin + "/?state=" + fields.state);
  assert.equal(exchange.code, "valid");
  assert.equal(fields.codeChallengeMethod, "S256");
  assert.equal(fields.codeChallenge, createHash("sha256").update(exchange.codeVerifier).digest("base64url"));
});
