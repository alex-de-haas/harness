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
const roles = { agent: "Агент", stt: "Диктовка", tts: "Озвучивание", live: "Live" };
const approvalHints = {
  user: "Вы увидите запрос, только если Codex потребуется разрешение на команду.",
  auto_review: "Отдельный агент Codex проверит запрос и решит, разрешить ли команду.",
  full_access: "Команды выполняются без подтверждения с правами службы Codex Provider. Агент получает доступ к сети и может читать, изменять и удалять все доступные службе файлы. Правила MCP в Core сохраняются.",
};
let selected, waiting, timer, toast, grant;
const embedded = self !== top;
const key = "haas.codex.session";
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
  const headers = { "x-codex-request": "1" };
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
    if (appId !== "haas.codex-provider" || protocol !== 2 || trusted.origin !== coreOrigin || !/^https?:$/.test(trusted.protocol)) {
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

function settings(item) {
  const { name, agent, stt, tts, live, approvalMode } = item;
  return { name, agent, stt, tts, live, approvalMode };
}

function row(item) {
  const row = element("div", "", "grid");
  const caption = element("div");
  const label = item.auth === "api" ? "OpenAI API" : "ChatGPT";
  const status = { pending: "Ожидает входа", failed: "Вход не завершён", deleting: "Требуется повтор удаления" };
  const state = item.ready ? "Подключено" : status[item.status] ?? "Нет данных для входа";
  const detail = element("small", label + " · ");
  detail.append(element("span", state, item.ready ? "ready" : "wait"));
  caption.append(element("strong", item.name), detail);
  if (item.agent && item.approvalMode === "full_access") {
    caption.append(element("small", "Команды без подтверждения · Полный доступ", "access"));
  }
  row.append(caption);
  for (const [role, title] of Object.entries(roles)) {
    const field = element("label", "", "toggle");
    const control = element("input");
    control.type = "checkbox";
    control.checked = item[role];
    control.disabled = !item.ready || (role !== "agent" && item.auth !== "api");
    control.setAttribute("aria-label", title + " · " + item.name);
    control.onchange = async () => {
      if (role === "agent" && control.checked && item.approvalMode === "full_access") {
        control.checked = false;
        show(item, false, true);
        return;
      }
      row.inert = true;
      const next = { ...settings(item), [role]: control.checked };
      try {
        await request("connections/" + item.id, "PUT", { revision: item.revision, settings: next });
        await refresh();
      } catch (error) {
        control.checked = item[role];
        report(error);
      } finally { row.inert = false; }
    };
    field.append(control, element("span", title));
    row.append(field);
  }
  const actions = element("div", "", "actions");
  if (item.ready) {
    const edit = element("button", "Изменить");
    edit.onclick = () => show(item);
    actions.append(edit);
  }
  const remove = element("button", "Удалить", "danger");
  remove.onclick = () => show(item, true);
  actions.append(remove);
  row.append(actions);
  return row;
}

async function refresh() {
  const { connections } = await request("connections");
  byId("rows").replaceChildren(...connections.map(row));
  if (!connections.length) byId("rows").append(element("p", "Подключений пока нет. Добавьте аккаунт ChatGPT или ключ OpenAI API."));
  byId("count").textContent = connections.length;
  byId("welcome").hidden = true;
  byId("panel").hidden = byId("logout").hidden = false;
  return connections;
}

function dismiss() {
  clearTimeout(timer);
  waiting = selected = undefined;
  byId("key").value = "";
  byId("code").textContent = "";
  byId("url").removeAttribute("href");
  dialog.close();
}

function needsConfirmation() {
  return byId("agent").checked && byId("approvalMode").value === "full_access" &&
    !(selected?.agent && selected.approvalMode === "full_access");
}

function approvalChanged() {
  const mode = byId("approvalMode").value;
  const confirm = needsConfirmation();
  byId("approval").hidden = !byId("agent").checked;
  byId("approvalHint").textContent = approvalHints[mode];
  byId("approvalHint").className = mode === "full_access" ? "danger" : "";
  byId("confirmAccess").hidden = !confirm;
  byId("fullAccess").checked = false;
  byId("fullAccess").required = confirm;
}

function authChanged() {
  const chat = byId("auth").value === "chatgpt";
  byId("keyField").hidden = chat || !!selected;
  byId("key").required = !byId("keyField").hidden;
  for (const role of ["stt", "tts", "live"]) {
    byId(role).disabled = chat;
    if (chat) byId(role).checked = false;
  }
  byId("hint").textContent = chat ? "Вход по коду устройства. Голосовые функции доступны с ключом API." : "Использование OpenAI API оплачивается отдельно от подписки ChatGPT.";
  byId("save").textContent = selected ? "Сохранить" : chat ? "Получить код" : "Добавить";
  approvalChanged();
}

function show(item, deleting = false, enableAgent = false) {
  selected = item;
  byId("edit").reset();
  byId("heading").textContent = deleting ? "Удалить подключение?" : item ? "Настройки подключения" : "Новое подключение";
  byId("device").hidden = byId("validation").hidden = true;
  byId("edit").hidden = byId("save").hidden = deleting;
  byId("delete").hidden = byId("warning").hidden = !deleting;
  byId("auth").disabled = !!item;
  if (deleting) {
    byId("warning").textContent = "Будут удалены данные входа и локальные сессии «" + item.name + "». История чатов в Harness сохранится.";
  } else {
    if (item) {
      for (const id of ["name", "auth"]) byId(id).value = item[id];
      for (const id in roles) byId(id).checked = item[id];
    }
    if (enableAgent) byId("agent").checked = true;
    byId("approvalMode").value = item?.approvalMode ?? "user";
    authChanged();
  }
  dialog.showModal();
  if (!deleting) byId("name").focus();
}

async function poll(id) {
  if (waiting !== id) return;
  try {
    const items = await refresh();
    if (waiting !== id) return;
    const item = items.find(item => item.id === id);
    if (item?.status !== "pending") {
      dismiss();
      if (!item?.ready) report(new Error("Вход не завершён. Добавьте подключение ещё раз."));
      return;
    }
  } catch (error) { report(error); }
  if (waiting === id) timer = setTimeout(() => poll(id), 2500);
}

async function action(callback) {
  if (dialog.inert) return;
  dialog.inert = true;
  byId("validation").hidden = true;
  try { await callback(); } catch (error) { report(error); }
  finally { dialog.inert = false; }
}

byId("edit").onsubmit = event => {
  event.preventDefault();
  action(async () => {
    const next = { name: byId("name").value.trim() };
    if (!next.name) throw new Error("Введите название подключения.");
    for (const id in roles) next[id] = byId(id).checked;
    if (needsConfirmation() && !byId("fullAccess").checked) {
      throw new Error("Подтвердите полный доступ или выберите другой режим.");
    }
    next.approvalMode = next.agent ? byId("approvalMode").value : selected?.approvalMode ?? "user";
    if (selected) {
      await request("connections/" + selected.id, "PUT", { revision: selected.revision, settings: next });
    } else {
      const auth = byId("auth").value;
      const apiKey = auth === "api" ? byId("key").value.trim() : undefined;
      byId("key").value = "";
      const result = await request("connections", "POST", { auth, apiKey, settings: next });
      if (result.login) {
        waiting = result.id;
        byId("edit").hidden = byId("save").hidden = true;
        byId("device").hidden = false;
        byId("heading").textContent = "Вход в ChatGPT";
        byId("code").textContent = result.login.userCode;
        byId("url").href = result.login.verificationUrl;
        timer = setTimeout(() => poll(result.id), 1500);
        return;
      }
    }
    dismiss();
    await refresh();
  });
};
byId("delete").onclick = () => action(async () => {
  await request("connections/" + selected.id, "DELETE", { revision: selected.revision });
  dismiss();
  await refresh();
});
function cancel() {
  action(async () => {
    if (waiting) {
      clearTimeout(timer);
      await request("connections/" + waiting, "DELETE", { revision: "1", pendingOnly: true });
      dismiss();
      await refresh();
    } else dismiss();
  });
}
dialog.oncancel = event => { event.preventDefault(); cancel(); };
byId("cancel").onclick = cancel;
byId("auth").onchange = authChanged;
byId("agent").onchange = byId("approvalMode").onchange = approvalChanged;
byId("add").onclick = () => show();
byId("signin").onclick = async () => {
  byId("signin").disabled = true;
  try { await login(); } catch (error) { report(error); }
  finally { byId("signin").disabled = false; }
};
byId("logout").onclick = async () => {
  try {
    await request("auth/logout", "POST");
    signedOut("Вы вышли из Codex Provider.");
  } catch (error) { report(error); }
};
refresh().catch(error => {
  report(error);
  byId("signin").hidden = false;
});
