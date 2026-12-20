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

// Use the actual settings event handlers and capture only connection mutations.
async function connectionForm(item) {
  const script = await readFile(new URL("../settings/settings.js", import.meta.url), "utf8");
  const html = await readFile(new URL("../settings/index.html", import.meta.url), "utf8");
  const create = id => ({
    id, children: [], append(...els) { this.children.push(...els); },
    replaceChildren(...els) { this.children = els; },
    showModal() { this.open = true; }, close() { this.open = false; },
    setAttribute() {}, removeAttribute() {}, focus() {},
  });
  const fields = Object.fromEntries([...html.matchAll(/ id="([^"]+)"/g)].map(([, id]) => [id, create(id)]));
  fields.edit.reset = () => {
    fields.auth.value = "chatgpt";
    fields.agent.checked = true;
    fields.stt.checked = fields.tts.checked = fields.live.checked = false;
  };
  const writes = [];
  runInNewContext(script, {
    URLSearchParams, location: { search: "" }, self: null, top: null,
    matchMedia: () => ({ addEventListener() {} }),
    document: { documentElement: { dataset: {} }, getElementById: id => fields[id], createElement: create },
    setTimeout() {}, clearTimeout() {},
    fetch: async (path, { method, body }) => {
      if (method !== "GET") writes.push({ path, method, body: JSON.parse(body) });
      return { ok: true, status: 200, json: async () => ({ connections: item ? [item] : [] }) };
    },
  });
  await new Promise(setImmediate);
  const submit = async () => {
    fields.edit.onsubmit({ preventDefault() {} });
    await new Promise(setImmediate);
  };
  const select = mode => { fields.approvalMode.value = mode; fields.approvalMode.onchange(); };
  return { fields, writes, submit, select, row: fields.rows.children[0].children };
}

for (const auth of ["api", "chatgpt"]) {
  test(auth + " starts with user approvals and requires a separate confirmation for full access", async () => {
    const { fields, writes, submit, select } = await connectionForm();
    fields.add.onclick();
    fields.auth.value = auth;
    fields.auth.onchange();
    fields.name.value = "Test";
    fields.key.value = "test-only";
    assert.equal(fields.approvalMode.value, "user");
    select("full_access");
    assert.equal(fields.fullAccess.required, true);
    assert.match(fields.approvalHint.textContent, /сети/);
    await submit();
    assert.equal(writes.length, 0);
    assert.equal(fields.key.value, "test-only");
    fields.fullAccess.checked = true;
    select("user");
    select("full_access");
    assert.equal(fields.fullAccess.checked, false);
    fields.fullAccess.checked = true;
    await submit();
    assert.deepEqual(writes, [{ path: "/api/connections", method: "POST", body: {
      auth, ...(auth === "api" ? { apiKey: "test-only" } : {}),
      settings: { name: "Test", agent: true, stt: false, tts: false, live: false, approvalMode: "full_access" },
    } }]);
  });

  test(auth + " keeps auto review when renamed and confirms a change to full access", async () => {
    const item = { id: "c", ready: true, name: "Old", auth, agent: true, stt: false, tts: false, live: false, revision: "5", approvalMode: "auto_review" };
    const { fields, writes, row, submit, select } = await connectionForm(item);
    row.at(-1).children[0].onclick();
    assert.equal(fields.approvalMode.value, "auto_review");
    fields.name.value = "New";
    await submit();
    assert.deepEqual(writes[0], { path: "/api/connections/c", method: "PUT", body: {
      revision: "5", settings: { name: "New", agent: true, stt: false, tts: false, live: false, approvalMode: "auto_review" },
    } });
    fields.rows.children[0].children.at(-1).children[0].onclick();
    select("full_access");
    await submit();
    assert.equal(writes.length, 1);
    fields.fullAccess.checked = true;
    await submit();
    assert.equal(writes[1].body.settings.approvalMode, "full_access");
  });
}

test("the role matrix preserves full access on voice edits and confirms reactivation", async () => {
  const item = { id: "c", ready: true, name: "Test", auth: "api", agent: false, stt: true, tts: false, live: false, revision: "3", approvalMode: "full_access" };
  const { fields, writes, row, submit } = await connectionForm(item);
  const tts = row[3].children[0];
  tts.checked = true;
  await tts.onchange();
  assert.equal(writes[0].body.settings.approvalMode, "full_access");
  const agent = fields.rows.children[0].children[1].children[0];
  agent.checked = true;
  await agent.onchange();
  assert.equal(agent.checked, false);
  assert.equal(fields.dialog.open, true);
  assert.equal(fields.confirmAccess.hidden, false);
  await submit();
  assert.equal(writes.length, 1);
  fields.fullAccess.checked = true;
  await submit();
  assert.equal(writes[1].body.settings.agent, true);
  assert.equal(writes[1].body.settings.approvalMode, "full_access");
});

test("a new speech-only connection cannot keep a hidden full-access request", async () => {
  const { fields, writes, submit, select } = await connectionForm();
  fields.add.onclick();
  fields.auth.value = "api";
  fields.auth.onchange();
  fields.name.value = "Voice";
  fields.key.value = "test-only";
  select("full_access");
  fields.agent.checked = false;
  fields.agent.onchange();
  fields.stt.checked = true;
  assert.equal(fields.approval.hidden, true);
  assert.equal(fields.fullAccess.required, false);
  await submit();
  assert.equal(writes[0].body.settings.approvalMode, "user");
});
