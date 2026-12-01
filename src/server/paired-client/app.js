"use strict";
const fragment = location.hash.slice(1);
if (fragment) {
  sessionStorage.setItem("lyra-owner-token", fragment);
  history.replaceState(null, "", "/");
}
const token = sessionStorage.getItem("lyra-owner-token");
const $ = id => document.getElementById(id);
const errors = $("error");
function error(message) { errors.textContent = message; errors.hidden = !message; }
async function api(path, body) {
  if (!token) throw new Error("Открой ссылку владельца, выведенную при запуске Lyra Client.");
  const headers = { Authorization: "Bearer " + token };
  const options = { headers, cache: "no-store" };
  if (body !== undefined) {
    options.method = "POST"; headers["Content-Type"] = "application/json"; options.body = JSON.stringify(body);
  }
  const response = await fetch(path, options);
  if (!response.ok) throw new Error(response.status === 401 ? "Ссылка владельца устарела. Открой новую ссылку из терминала." : await response.text() || "Ошибка клиента");
  return response.status === 204 ? null : response.json();
}
function text(tag, value, className) {
  const node = document.createElement(tag); node.textContent = value;
  if (className) node.className = className; return node;
}
function action(label, fn) {
  const button = text("button", label);
  button.onclick = async () => { button.disabled = true; try { await fn(); await refresh(); } catch (e) { error(e.message); } finally { button.disabled = false; } };
  return button;
}
const states = { not_paired: ["Нет сопряжения", "Создай код в Lyra Compute на ПК и вставь сюда."], connecting: ["Подключение", "Устанавливаем защищённое соединение."], syncing: ["Синхронизация", "Проверяем доступные проекты и runtime."], ready: ["Подключено", "Локальный MCP готов к работе."], reconnecting: ["Переподключение", "Восстанавливаем защищённое соединение."], stopped: ["Остановлено", "Соединение остановлено. Проверь ошибку и перезапусти клиент."] };
let latest;
let refreshing = false;
let changingAccess = false;
let pairingAction = false;
function renderPairing() {
  const paired = !!latest?.compute_endpoint;
  const busy = pairingAction || !!latest?.pairing_busy;
  $("pairing").hidden = paired;
  $("compute-address").hidden = !paired;
  $("compute-address").textContent = latest?.compute_endpoint || "";
  $("pair").disabled = !latest || busy || !!latest.failed_cleanup || !$("pairing-bundle").value.trim();
  $("forget").hidden = !paired;
  $("forget").disabled = busy || !!latest?.failed_cleanup;
  if (!changingAccess) $("access").disabled = !paired || busy || !!latest?.failed_cleanup;
}
async function refresh() {
  if (refreshing) return;
  refreshing = true;
  try {
    const state = await api("/local/status");
    latest = state;
    const label = states[state.transport] || ["Недоступно", ""];
    $("connection").textContent = label[0];
    $("connection").dataset.state = state.transport;
    $("detail").textContent = label[1];
    if (!changingAccess) $("access").checked = state.access;
    renderPairing();
    $("endpoint").textContent = state.endpoint;
    const list = $("projects"); list.replaceChildren();
    for (const project of state.projects) {
      const row = text("div", "", "item");
      row.append(text("strong", project.name), text("code", project.root), text("small", project.enabled ? (project.native_checks ? "Файлы · проверки с подтверждением" : "Файлы") : "Отключён"));
      const id = state.synced[project.id];
      if (project.enabled) {
        row.append(text("small", id ? "Lyra project_id: " + id : "Ожидает синхронизации"));
        row.append(action("Отключить", () => { if (confirm("Отключить проект? Текущая удалённая работа будет остановлена.")) return api("/local/projects/" + project.id + "/disable", {}); }));
      } else {
        row.append(action("Включить", () => api("/local/projects", {root:project.root, native_checks:project.native_checks})));
      }
      list.append(row);
    }
    if (!state.projects.length) list.append(text("p", "Нет добавленных проектов.", "hint"));
    const requests = $("project-approvals"); requests.replaceChildren();
    for (const request of state.project_approvals) {
      const row = text("div", "", "item");
      row.append(text("strong", request.name || "Новый проект"), text("code", request.root), text("small", "Доступ на чтение и изменение файлов только в этой папке; нативные команды не разрешаются."));
      const buttons = text("div", "", "buttons");
      buttons.append(action("Разрешить", () => api("/local/project-approvals/" + request.id, {allow:true})), action("Отклонить", () => api("/local/project-approvals/" + request.id, {allow:false})));
      row.append(buttons); requests.append(row);
    }
    if (!state.project_approvals.length) requests.append(text("p", "Нет ожидающих запросов.", "hint"));
    const approvals = $("approvals"); approvals.replaceChildren();
    for (const request of state.approvals) {
      const row = text("div", "", "item");
      row.append(text("strong", request.running ? "Выполняется" : "Требуется подтверждение"), text("code", request.workspace), text("pre", request.command));
      const buttons = text("div", "", "buttons");
      if (request.running) {
        if (!request.stopping) buttons.append(action("Остановить", () => api("/local/approvals/" + request.id + "/stop", {})));
      } else {
        buttons.append(action("Разрешить", () => api("/local/approvals/" + request.id, "allow")), action("Отклонить", () => api("/local/approvals/" + request.id, "deny")));
      }
      row.append(buttons); approvals.append(row);
    }
    if (!state.approvals.length) approvals.append(text("p", "Нет ожидающих запросов.", "hint"));
    error(state.error || "");
  } catch (e) { error(e.message); } finally { refreshing = false; }
}
$("access").onchange = async () => {
  changingAccess = true; $("access").disabled = true;
  try { await api("/local/access", { enabled: $("access").checked }); }
  catch (e) { error(e.message); }
  finally { changingAccess = false; await refresh(); renderPairing(); }
};
$("show-token").onclick = async () => {
  try {
    const data = await api("/local/token", {});
    const url = latest ? latest.endpoint : $("endpoint").textContent;
    $("config").textContent = "LYRA_CLIENT_TOKEN=" + data.token + "\n\n[mcp_servers.lyra]\nurl = \"" + url + "\"\nbearer_token_env_var = \"LYRA_CLIENT_TOKEN\"";
    $("config").hidden = false; $("hide-token").hidden = false;
  } catch (e) { error(e.message); }
};
$("hide-token").onclick = () => { $("config").textContent = ""; $("config").hidden = true; $("hide-token").hidden = true; };
$("project-form").onsubmit = async event => {
  event.preventDefault();
  $("add-project").disabled = true;
  try {
    await api("/local/projects", {root:$("project-root").value.trim(), name:$("project-name").value.trim() || null, native_checks:$("project-checks").checked});
    event.target.reset(); await refresh();
  } catch (e) { error(e.message); }
  finally { $("add-project").disabled = false; }
};
$("pairing-bundle").oninput = renderPairing;
$("pair").onclick = async () => {
  pairingAction = true; renderPairing();
  const bundle = $("pairing-bundle").value.trim();
  $("pairing-bundle").value = "";
  try { await api("/local/pair", {bundle}); await refresh(); }
  catch(e) { error(e.message); }
  finally { pairingAction = false; renderPairing(); }
};
$("forget").onclick = async () => {
  if (!confirm("Забыть вычислительный ПК? Текущая работа будет остановлена. Старое сопряжение нужно отозвать также на самом ПК.")) return;
  pairingAction = true; renderPairing();
  try { await api("/local/forget", {}); await refresh(); }
  catch(e) { error(e.message); }
  finally { pairingAction = false; renderPairing(); }
};
refresh(); setInterval(refresh, 2000);