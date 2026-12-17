"use strict";

const byId = id => document.getElementById(id);
const theme = new URLSearchParams(location.search).get("hosty_theme");
const scheme = matchMedia("(prefers-color-scheme: dark)");
function applyTheme() {
  document.documentElement.dataset.theme = ["light", "dark"].includes(theme)
    ? theme : scheme.matches ? "dark" : "light";
}
scheme.addEventListener("change", applyTheme);
applyTheme();

const dialog = byId("dialog");
let selected, toast, grant;
const provider=document.documentElement.dataset.provider;
const embedded = self !== top;
const key = provider + ".session";
if (embedded) {
  try { grant = sessionStorage.getItem(key); } catch { /* use memory */ }
}

function signedOut(message) {
  grant = undefined;
  try { sessionStorage.removeItem(key); } catch { /* no storage access */ }
  dismiss();
  byId("rows").replaceChildren();
  byId("panel").hidden = byId("logout").hidden = true;
  byId("status").textContent = message;
  byId("welcome").hidden = byId("signin").hidden = false;
}

async function request(path, method = "GET", data) {
  const headers = { "x-provider-request": "1" };
  if (grant) headers.authorization = "Bearer " + grant;
  if (data) headers["content-type"] = "application/json";
  const res = await fetch("/api/" + path, { method, headers, body: JSON.stringify(data), redirect: "error", cache: "no-store" });
  if (res.status === 401 || res.status === 403) {
    signedOut(res.status === 403 ? "Управление подключениями доступно администраторам." : "Войдите с правами администратора.");
    throw new Error(byId("status").textContent);
  }
  const value = await res.json().catch(() => null);
  if (!res.ok || !value) {
    const message = value?.error?.message ?? value?.message;
    throw new Error(typeof message === "string" ? message : "Не удалось выполнить запрос. Повторите попытку.");
  }
  return value;
}

function report(error) {
  const box = byId(dialog.open ? "validation" : byId("welcome").hidden ? "toast" : "status");
  box.textContent = error instanceof TypeError ? "Сервер недоступен. Проверьте подключение и повторите попытку." : error.message;
  box.hidden = false;
  if (box.id === "toast") {
    clearTimeout(toast);
    toast = setTimeout(() => { box.hidden = true; }, 5500);
  }
}

function base64Url(bytes) {
  return btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

// Core sign-in v2 with a fresh PKCE verifier and opener-bound response.
async function login() {
  const popup = open("about:blank", "_blank", "popup,width=540,height=720");
  if (!popup) throw new Error("Разрешите всплывающие окна для входа.");
  const state = Array.from(crypto.getRandomValues(new Uint8Array(32)),
    byte => byte.toString(16).padStart(2, "0")).join("");
  const codeVerifier = base64Url(crypto.getRandomValues(new Uint8Array(32)));
  let code;
  try {
    const { appId, protocol, coreOrigin } = await request("config");
    const trusted = new URL(coreOrigin);
    if (appId !== provider || protocol !== 2 || trusted.origin !== coreOrigin || !/^https?:$/.test(trusted.protocol)) {
      throw new Error("Неверные настройки авторизации Core.");
    }
    const form = popup.document.createElement("form");
    form.method = "POST";
    form.action = coreOrigin + "/api/apps/" + appId + "/sign-in-intent";
    const codeChallenge = base64Url(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(codeVerifier))));
    for (const [name, value] of Object.entries({
      state, codeChallenge, codeChallengeMethod: "S256", responseMode: "web_message",
      redirectUri: location.origin + "/?state=" + state,
    })) {
      const field = popup.document.createElement("input");
      Object.assign(field, { type: "hidden", name, value });
      form.append(field);
    }
    popup.document.body.append(form);
    code = await new Promise((resolve, reject) => {
      const deadline = Date.now() + 300000;
      function finish(value) {
        clearInterval(check);
        removeEventListener("message", receive);
        if (typeof value === "string" && value && value.length <= 4096) resolve(value);
        else reject(new Error("Вход не завершён."));
      }
      function receive(event) {
        if (event.source === popup && event.origin === coreOrigin &&
          event.data?.type === "hosty:app-auth-code" && event.data.state === state) {
          finish(event.data.error ? null : event.data.code);
        }
      }
      const check = setInterval(() => { if (popup.closed || Date.now() > deadline) finish(null); }, 500);
      addEventListener("message", receive);
      try { form.submit(); } catch { finish(null); }
    });
  } finally { popup.close(); }
  const session = await request("auth/exchange", "POST", { code, codeVerifier, embedded });
  if (embedded && session.accessToken) {
    grant = session.accessToken;
    try { sessionStorage.setItem(key, grant); } catch { /* use memory */ }
  }
  await refresh();
}

function element(tag, text, className = "") {
  const el = document.createElement(tag);
  el.className = className;
  if (text) el.textContent = text;
  return el;
}


const ollama = provider === "haas.ollama-provider";
const approval = () => byId("approvalMode")?.value ?? "user";
function dismiss() {
  byId("secret").value = "";
  dialog.close();
}
function updateForm() {
  const anonymous = byId("auth").value === "none";
  byId("secretLabel").hidden = anonymous;
  byId("secret").required = !selected && !anonymous;
  byId("hint").textContent = ollama
    ? "Указывайте адрес сервера без /api. Для передачи ключа за пределы этого компьютера требуется HTTPS."
    : byId("auth").value === "claude-token"
      ? "Получите токен командой claude setup-token. Секрет хранится в Core."
      : "Вставьте ключ Anthropic API. Секрет хранится в Core.";
  if (!ollama) {
    const confirm = approval() === "full_access" && selected?.approvalMode !== "full_access";
    byId("confirmLabel").hidden = !confirm;
    byId("confirm").required = confirm;
    if (!confirm) byId("confirm").checked = false;
  }
}
function show(item) {
  selected = item;
  byId("edit").reset();
  byId("validation").hidden = true;
  byId("heading").textContent = selected ? "Изменить подключение" : "Новое подключение";
  byId("delete").hidden = !selected;
  byId("credentials").hidden = Boolean(selected);
  byId("name").value = item?.name ?? "";
  if (ollama) byId("endpoint").disabled = Boolean(selected);
  else byId("approvalMode").value = item?.approvalMode ?? "user";
  updateForm();
  dialog.showModal();
  byId("name").focus();
}
function row(item) {
  const div = element("div", "", "connection");
  const info = element("div");
  const mode = item.approvalMode === "full_access" ? "Полный доступ" : "С подтверждением";
  const method = item.auth === "api-key" ? "API" : "Claude Code";
  const detail = ollama ? item.endpoint : method + " · " + mode;
  info.append(element("strong", item.name), element("small", item.ready ? detail : "Не найден секрет в Core"));
  const button = element("button", "Изменить");
  button.onclick = () => show(item);
  div.append(info, button);
  return div;
}
async function refresh() {
  const data = await request("connections");
  byId("count").textContent = data.connections.length;
  const rows = data.connections.map(row);
  byId("rows").replaceChildren(...(rows.length ? rows : [element("p", "Подключений пока нет.", "empty")]));
  byId("welcome").hidden = true;
  byId("panel").hidden = byId("logout").hidden = false;
}
async function submit(deleting) {
  const form = byId("edit");
  if (form.dataset.busy) return;
  form.dataset.busy = "true";
  const item = selected;
  const data = { name: byId("name").value.trim(), approvalMode: approval(),
    confirmFullAccess: byId("confirm")?.checked ?? false };
  try {
    if (item) {
      await request("connections/" + encodeURIComponent(item.id), deleting ? "DELETE" : "PUT",
        { ...(deleting ? {} : data), revision: item.revision });
    } else {
      data.auth = byId("auth").value;
      if (ollama) data.endpoint = byId("endpoint").value;
      if (data.auth !== "none") data.apiKey = byId("secret").value.trim();
      await request("connections", "POST", data);
    }
    dismiss();
    await refresh();
  } catch (error) { report(error); }
  finally { delete form.dataset.busy; }
}
byId("edit").onsubmit = event => { event.preventDefault(); submit(false); };
byId("delete").onclick = () => {
  if (selected && confirm("Удалить подключение «" + selected.name + "» и его данные авторизации?")) submit(true);
};
byId("auth").onchange = updateForm;
if (!ollama) byId("approvalMode").onchange = updateForm;
byId("add").onclick = () => show();
byId("cancel").onclick = dismiss;
dialog.onclose = () => { byId("secret").value = ""; };
byId("signin").onclick = async () => {
  byId("signin").disabled = true;
  try { await login(); } catch (error) { report(error); }
  finally { byId("signin").disabled = false; }
};
byId("logout").onclick = async () => {
  try {
    await request("auth/logout", "POST");
    signedOut("Вы вышли из приложения.");
  } catch (error) { report(error); }
};
refresh().catch(error => {
  report(error);
  byId("signin").hidden = false;
});
