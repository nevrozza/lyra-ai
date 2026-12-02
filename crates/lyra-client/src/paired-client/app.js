"use strict";
function text(tag, value, className) {
  const node = document.createElement(tag); node.textContent = value;
  if (className) node.className = className; return node;
}
function action(label, fn, kind = "") {
  const button = text("button", label, "unload" + (kind ? " device-" + kind : ""));
  button.type = "button";
  button.onclick = async () => { button.disabled = true; try { await fn(); await refresh(); } catch (e) { error(e.message); } finally { button.disabled = false; } };
  return button;
}
const states = { not_paired: ["Нет сопряжения", "Укажи адрес ПК и проверь соединение."], connecting: ["Подключение", "Устанавливаем защищённое соединение."], syncing: ["Синхронизация", "Проверяем доступные проекты и runtime."], ready: ["Подключено", "Локальный MCP готов к работе."], reconnecting: ["Переподключение", "Восстанавливаем защищённое соединение."], credential_error: ["Ошибка сопряжения", "Сохранённое сопряжение недоступно. Забудь его на ноутбуке и отзови на ПК."], stopped: ["Остановлено", "Соединение остановлено. Проверь ошибку и перезапусти клиент."] };
let latest;
let addingProject = false;
let selectedView;
const shell = document.querySelector(".client-shell");
const views = new Set(["projects", "system", "connection", "overview"]);
function showView(view, remember = true) {
  if (!views.has(view)) return;
  selectedView = view;
  shell.dataset.clientView = view;
  for (const button of document.querySelectorAll("[data-client-tab]")) {
    button.setAttribute("aria-pressed", String(button.dataset.clientTab === view));
  }
  if (remember) { try { sessionStorage.setItem("lyra-client-view", view); } catch {} }
}
try {
  const saved = sessionStorage.getItem("lyra-client-view");
  if (views.has(saved)) showView(saved, false);
} catch {}
for (const button of document.querySelectorAll("[data-client-tab]")) button.onclick = () => showView(button.dataset.clientTab);
function empty(title, detail) {
  const card = text("div", "", "empty-state empty-state-compact");
  const mark = text("span", "—", "empty-state-icon");
  mark.setAttribute("aria-hidden", "true");
  const copy = text("div", "", "empty-state-copy");
  copy.append(text("strong", title), text("p", detail));
  card.append(mark, copy);
  return card;
}
function stateKind(transport) {
  return transport === "ready" ? "ready" :
    ["connecting", "syncing", "reconnecting"].includes(transport) ? "waiting" :
    ["credential_error", "stopped"].includes(transport) ? "error" : "offline";
}
let changingAccess = false;
let pairingAction = false;
let checkedEndpoint = "", checkedUntil = 0;
function requestedEndpoint() {
  const ip = $("pairing-ip").value.trim();
  const parts = ip.split(".");
  const port = Number($("pairing-port").value);
  if (parts.length !== 4 || parts.some(p => !/^(0|[1-9][0-9]{0,2})$/.test(p) || Number(p) > 255) ||
      !Number.isInteger(port) || port < 1 || port > 65535) return "";
  const [a,b] = parts.map(Number);
  if (!(ip === "127.0.0.1" || a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168))) return "";
  return ip + ":" + port;
}
function codeInput() {
  const raw = $("pairing-code").value.toUpperCase().replace(/[^A-HJ-NP-Z2-9]/g, "").slice(0, 6);
  return raw.length > 3 ? raw.slice(0, 3) + "-" + raw.slice(3) : raw;
}
function renderPairing() {
  const paired = !!latest?.compute_endpoint;
  const damaged = !!latest?.credential_error;
  const busy = pairingAction || changingAccess || !!latest?.pairing_busy;
  $("pairing").hidden = paired || damaged;
  $("compute-address").hidden = !paired;
  $("compute-address").textContent = latest?.compute_endpoint || "";
  const address = requestedEndpoint();
  const checked = Boolean(address && address === checkedEndpoint && Date.now() < checkedUntil && latest?.probed_endpoint === address);
  const locked = !latest || busy || !!latest?.failed_cleanup || damaged || paired;
  $("probe").disabled = locked || !address;
  $("pairing-ip").disabled = $("pairing-port").disabled = locked;
  $("pair-form").hidden = !checked;
  if (!paired && checkedEndpoint && Date.now() >= checkedUntil) {
    checkedEndpoint = ""; checkedUntil = 0;
    $("pairing-code").value = "";
    $("probe-result").textContent = "Проверка устарела. Проверь соединение ещё раз.";
    $("probe-result").dataset.state = "";
  }
  $("pairing-code").disabled = locked || !checked;
  $("pair").disabled = locked || !checked || !/^[A-HJ-NP-Z2-9]{3}-[A-HJ-NP-Z2-9]{3}$/.test(codeInput());
  $("paired-actions").hidden = !paired && !damaged;
  $("forget").textContent = damaged ? "Сбросить сопряжение" : "Забыть устройство";
  $("forget").disabled = !latest || busy || !!latest?.failed_cleanup;
  $("edit-endpoint").hidden = !paired;
  $("reconnect").hidden = !paired || damaged;
  $("reconnect").disabled = busy || !paired || damaged || !!latest?.failed_cleanup;
  $("edit-endpoint").disabled = busy || damaged || !!latest?.failed_cleanup;
  $("save-endpoint").disabled = busy || !paired || !!latest?.failed_cleanup;
  $("cancel-endpoint").disabled = busy;
  $("new-endpoint").disabled = busy;
  if (!paired) $("endpoint-form").hidden = true;
  const restore = paired && !latest?.access && !damaged && !latest?.failed_cleanup && !latest?.access_error;
  $("restore-access").hidden = !restore;
  $("restore-access").disabled = busy || !restore;
  $("repair-access").hidden = !latest?.access_error;
  $("repair-access").disabled = busy || !latest;
  $("access-state").textContent = latest?.failed_cleanup ? "Доступ заблокирован после ошибки завершения. Проверь локальные задачи и перезапусти клиент." :
    latest?.access_error ? "Состояние доступа повреждено." :
    restore ? "Сохранённый доступ заблокирован. Восстанови его только для доверенного ПК." :
    "Доступ ограничен зарегистрированными проектами. Отдельный проект можно отключить в списке.";
  $("show-token").disabled = !latest;
  $("add-project").disabled = !latest || addingProject;
}
function gib(bytes) {
  return Number.isFinite(bytes) && bytes >= 0 ? (bytes / 1073741824).toFixed(1) + " ГиБ" : "—";
}
function gauge(label, percent, description) {
  const box = text("div", "", "metric");
  box.append(text("span", label), text("output", description || (Number.isFinite(percent) ? Math.round(percent) + "%" : "—")));
  const bar = document.createElement("meter");
  bar.min = 0;
  bar.max = 100;
  if (Number.isFinite(percent)) bar.value = Math.max(0, Math.min(100, percent));
  else bar.hidden = true;
  bar.setAttribute("aria-label", label);
  box.append(bar);
  return box;
}
function memoryGauge(label, memory) {
  const valid = Number.isFinite(memory?.used) && Number.isFinite(memory?.total) && memory.total > 0;
  return gauge(label, valid ? 100 * memory.used / memory.total : null,
    valid ? gib(memory.used) + " / " + gib(memory.total) : "Нет данных");
}
function providerPanel(name, provider, isStrata) {
  const panel = text("div", "", "client-provider");
  const catalog = provider?.catalog;
  const online = Array.isArray(catalog?.names);
  const title = text("div", "", "client-item-title");
  title.append(text("strong", name), text("span", online ? "Доступен · " + catalog.total + " моделей" : "Каталог недоступен", "secondary"));
  panel.append(title);
  if (isStrata) {
    const run = provider?.residency;
    const label = run ? (run.loading ? "Загрузка модели" : run.model ? "Загружена: " + run.model : "Нет загруженной модели") : "Состояние модели неизвестно";
    panel.append(text("p", label + (run?.context_tokens ? " · контекст " + run.context_tokens.toLocaleString("ru-RU") : ""), "secondary"));
  } else {
    const loaded = provider?.loaded;
    if (Array.isArray(loaded) && loaded.length) {
      for (const model of loaded) {
        const description = "Загружена: " + model.name +
          (Number.isFinite(model.size_vram) ? " · VRAM " + gib(model.size_vram) : "") +
          (Number.isFinite(model.context_length) ? " · контекст " + model.context_length.toLocaleString("ru-RU") : "");
        panel.append(text("p", description, "secondary"));
      }
    } else panel.append(text("p", Array.isArray(loaded) ? "Нет загруженных моделей" : "Состояние моделей неизвестно", "secondary"));
  }
  if (online) {
    const list = text("div", "", "model-catalog");
    for (const model of catalog.names) list.append(text("code", model));
    if (!catalog.names.length) list.append(text("p", "Нет моделей", "secondary"));
    if (catalog.total > catalog.names.length) list.append(text("p", "Показано " + catalog.names.length + " из " + catalog.total, "secondary"));
    panel.append(list);
  }
  return panel;
}
let engineBusy = false;
function renderEngineControls(snapshot) {
  const available = !!snapshot?.engine_control && snapshot.busy === false && !engineBusy;
  $("engine-hint").textContent = !snapshot ? "Нет актуальной связи с ПК." :
    !snapshot.engine_control ? "Разреши управление движками в разделе «Устройства» на ПК." :
    snapshot.busy ? "Дождись завершения активной работы Lyra." :
    "Можно остановить только процесс, запущенный самой Lyra.";
  for (const button of document.querySelectorAll("#engine-actions button")) {
    const provider = button.dataset.engine === "ollama" ? snapshot?.ollama : snapshot?.rustingstrata;
    const online = Array.isArray(provider?.catalog?.names);
    button.disabled = !available || (button.dataset.action === "stop" ? provider?.managed !== true : online || provider?.managed !== false);
  }
}
for (const button of document.querySelectorAll("#engine-actions button")) {
  button.onclick = async () => {
    if (engineBusy || button.disabled) return;
    if (button.dataset.action === "stop" && !confirm("Остановить управляемый процесс движка на ПК?")) return;
    engineBusy = true; renderEngineControls(latest?.compute_status);
    $("engine-result").textContent = "Выполняется…";
    try {
      await api("/local/engine", {engine:button.dataset.engine, action:button.dataset.action});
      $("engine-result").textContent = "Запрос выполнен. Фактическое состояние появится в телеметрии.";
    } catch (e) {
      $("engine-result").textContent = e.message;
    } finally {
      engineBusy = false;
      await refresh();
      renderEngineControls(latest?.compute_status);
    }
  };
}
let renderedResources, renderedModels;
function renderResources(snapshot) {
  renderEngineControls(snapshot);
  // A changing CPU sample must not rebuild model lists or reset their focus.
  const providers = snapshot ? [snapshot.ollama, snapshot.rustingstrata] : null;
  const modelsKey = JSON.stringify(providers);
  const models = $("compute-models");
  if (renderedModels !== modelsKey) {
    const scroll = Array.from(models.querySelectorAll(".model-catalog"), list => list.scrollTop);
    models.replaceChildren();
    if (snapshot) models.append(providerPanel("Ollama", snapshot.ollama, false), providerPanel("RustingStrata", snapshot.rustingstrata, true));
    else models.append(empty("ПК не в сети", "Модели появятся после подключения."));
    models.querySelectorAll(".model-catalog").forEach((list, i) => { list.scrollTop = scroll[i] || 0; });
    renderedModels = modelsKey;
  }
  const serialized = JSON.stringify(snapshot ? [snapshot.hardware, snapshot.active_tasks] : null);
  if (serialized === renderedResources) return;
  const bars = $("resource-bars");
  bars.replaceChildren();
  if (!snapshot) {
    $("resource-state").textContent = "Нет актуальных данных от ПК.";
    bars.append(empty("Нет данных", "Ресурсы будут доступны после подключения к ПК."));
    renderedResources = serialized;
    return;
  }
  const hw = snapshot.hardware || {};
  $("resource-state").textContent = "Данные с ПК · активных исполнений: " + (snapshot.active_tasks ?? "—");
  const system = text("div", "", "system-host");
  system.append(gauge("CPU", hw.cpu_percent), memoryGauge("RAM", hw.ram));
  bars.append(system);
  for (const gpu of Array.isArray(hw.gpus) ? hw.gpus : []) {
    const card = text("div", "", "gpu");
    card.append(text("strong", gpu.name || "GPU"));
    card.append(gauge("Загрузка GPU", gpu.load, Number.isFinite(gpu.load) ? gpu.load + "%" + (Number.isFinite(gpu.temperature) ? " · " + gpu.temperature + " °C" : "") : "—"));
    card.append(memoryGauge("VRAM", gpu.vram));
    bars.append(card);
  }
  if (!Array.isArray(hw.gpus) || !hw.gpus.length) bars.append(text("p", "Данные GPU недоступны.", "secondary"));
  renderedResources = serialized;
}
// Keep row identity, focus and in-flight buttons while status is unchanged.
const renderedLists = new Map();
function renderList(id, value, render) {
  const serialized = JSON.stringify(value);
  if (renderedLists.get(id) === serialized) return;
  render($(id));
  renderedLists.set(id, serialized);
}
function renderStatus(state) {
  latest = state;
  const label = states[state.transport] || ["Недоступно", ""];
  $("connection").textContent = label[0];
  $("connection").dataset.state = stateKind(state.transport);
  if (!selectedView) showView(state.compute_endpoint ? "projects" : "connection", false);
  $("client-project-count").textContent = state.projects.length ? String(state.projects.length) : "";
  const pending = state.project_approvals.length + state.approvals.filter(request => !request.running).length;
  $("client-approval-count").textContent = String(pending);
  $("client-approval-count").hidden = !pending;
  $("detail").textContent = label[1];
  renderPairing();
  $("open-network-viewer").hidden = state.transport !== "ready" || !state.compute_status?.viewer_enabled;
  renderResources(state.compute_status);
  $("endpoint").textContent = state.endpoint;

  renderList("projects", [state.projects, state.synced], list => {
    list.replaceChildren();
    for (const project of state.projects) {
      const row = text("div", "", "client-item");
      const title = text("div", "", "client-item-title");
      title.append(text("strong", project.name), text("span", project.enabled ? "Разрешён" : "Отключён", "device-status"));
      title.lastChild.dataset.state = project.enabled ? "ready" : "offline";
      row.append(title, text("code", project.root), text("p", project.enabled && project.native_checks ? "Файлы · проверки с подтверждением" : "Доступ к файлам", "secondary"));
      const buttons = text("div", "", "device-actions");
      const id = state.synced[project.id];
      if (project.enabled) {
        row.append(text("p", project.issue ? "Папка недоступна · " + project.issue : id ? "Lyra project_id: " + id : "Ожидает синхронизации", "secondary"));
        if (project.issue) buttons.append(action("Проверить и включить", () => api("/local/projects", {root:project.root, native_checks:project.native_checks}), "primary"));
        buttons.append(action("Отключить", () => { if (confirm("Отключить проект? Текущая удалённая работа будет остановлена.")) return api("/local/projects/" + project.id + "/disable", {}); }, "danger"));
      } else {
        buttons.append(action("Включить", () => api("/local/projects", {root:project.root, native_checks:project.native_checks}), "primary"));
      }
      row.append(buttons); list.append(row);
    }
    if (!state.projects.length) list.append(empty("Нет проектов", "Создай проект через Codex или добавь существующую папку."));
  });
  renderList("project-approvals", state.project_approvals, requests => {
    requests.replaceChildren();
    for (const request of state.project_approvals) {
      const row = text("div", "", "client-item");
      row.append(text("strong", request.name || "Новый проект"), text("code", request.root), text("p", "Доступ на чтение и изменение файлов только в этой папке; нативные команды не разрешаются.", "secondary"));
      const buttons = text("div", "", "device-actions");
      buttons.append(action("Разрешить", () => api("/local/project-approvals/" + request.id, {allow:true}), "primary"), action("Отклонить", () => api("/local/project-approvals/" + request.id, {allow:false}), "danger"));
      row.append(buttons); requests.append(row);
    }
    if (!state.project_approvals.length) requests.append(empty("Нет запросов", "Новые запросы на папки появятся здесь."));
  });
  renderList("approvals", [state.approvals, state.approval_error], approvals => {
    approvals.replaceChildren();
    for (const request of state.approvals) {
      const row = text("div", "", "client-item");
      row.append(text("strong", request.running ? "Выполняется" : "Требуется подтверждение"), text("code", request.workspace), text("pre", request.command));
      const buttons = text("div", "", "device-actions");
      if (request.running) {
        if (!request.stopping) buttons.append(action("Остановить", () => api("/local/approvals/" + request.id + "/stop", {})));
      } else {
        buttons.append(action("Разрешить", () => api("/local/approvals/" + request.id, "allow"), "primary"), action("Отклонить", () => api("/local/approvals/" + request.id, "deny"), "danger"));
      }
      row.append(buttons); approvals.append(row);
    }
    if (!state.approvals.length) approvals.append(empty(state.approval_error ? "Ошибка подтверждений" : "Нет команд", state.approval_error || "Запросы на выполнение команд появятся здесь."));
  });
  error([state.error, state.access_error].filter(Boolean).join(" · "));
}
function unavailable() {
  latest = null;
  $("connection").textContent = "Недоступно";
  $("connection").dataset.state = "error";
  $("client-project-count").textContent = "";
  $("client-approval-count").hidden = true;
  $("detail").textContent = "Нет актуального состояния клиента.";
  renderPairing();
  $("open-network-viewer").hidden = true;
  $("config").textContent = "";
  $("config").hidden = true;
  $("hide-token").hidden = true;
  renderResources(null);
  for (const id of ["projects", "project-approvals", "approvals"]) {
    $(id).replaceChildren(text("p", "Нет актуальных данных.", "secondary"));
  }
  renderedLists.clear();
}
const refresh = statusPoll(renderStatus, unavailable);
$("restore-access").onclick = async () => {
  if ($("restore-access").disabled || !confirm("Разрешить этому сопряжённому ПК доступ к включённым проектам?")) return;
  changingAccess = true; renderPairing();
  try { await api("/local/access", { enabled: true }); }
  catch (e) { error(e.message); }
  finally { changingAccess = false; await refresh(); renderPairing(); }
};
$("repair-access").onclick = async () => {
  changingAccess = true; renderPairing();
  try { await api("/local/access", {enabled:false}); }
  catch(e) { error(e.message); }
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
  if (!latest || addingProject) return;
  addingProject = true;
  $("add-project").disabled = true;
  try {
    await api("/local/projects", {root:$("project-root").value.trim(), name:$("project-name").value.trim() || null, native_checks:$("project-checks").checked});
    event.target.reset(); $("client-add-project").open = false; await refresh();
  } catch (e) { error(e.message); }
  finally { addingProject = false; renderPairing(); }
};
for (const id of ["pairing-ip", "pairing-port"]) $(id).oninput = () => {
  checkedEndpoint = ""; checkedUntil = 0;
  $("pairing-code").value = ""; $("probe-result").textContent = "";
  $("probe-result").dataset.state = "";
  renderPairing();
};
$("probe-form").onsubmit = async event => {
  event.preventDefault();
  if ($("probe").disabled) return;
  const endpoint = requestedEndpoint();
  pairingAction = true; checkedEndpoint = ""; checkedUntil = 0;
  $("pairing-code").value = ""; $("probe-result").textContent = "Проверяем адрес…";
  $("probe-result").dataset.state = "waiting"; renderPairing();
  try {
    await api("/local/probe", {endpoint});
    checkedEndpoint = endpoint; checkedUntil = Date.now() + 300000;
    $("probe-result").textContent = "Lyra PC найден. Подтверди его кодом сопряжения.";
    $("probe-result").dataset.state = "ready";
    await refresh();
  } catch (e) { $("probe-result").textContent = e.message; $("probe-result").dataset.state = "error"; }
  finally { pairingAction = false; renderPairing(); if (!$("pair-form").hidden) $("pairing-code").focus(); }
};
$("pairing-code").oninput = () => { $("pairing-code").value = codeInput(); renderPairing(); };
$("pair-form").onsubmit = async event => {
  event.preventDefault();
  if ($("pair").disabled) return;
  const endpoint = requestedEndpoint(), code = codeInput();
  pairingAction = true; renderPairing();
  $("pairing-code").value = "";
  try { await api("/local/pair", {endpoint, code}); checkedEndpoint = ""; checkedUntil = 0; await refresh(); }
  catch(e) { error(e.message); }
  finally { pairingAction = false; renderPairing(); }
};
$("reconnect").onclick = async () => {
  if ($("reconnect").disabled) return;
  if (["ready", "syncing"].includes(latest?.transport) && !confirm("Переподключиться к ПК? Текущая удалённая работа будет остановлена.")) return;
  pairingAction = true; renderPairing();
  try { await api("/local/reconnect", {}); await refresh(); }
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
$("edit-endpoint").onclick = () => {
  $("new-endpoint").value = latest?.compute_endpoint || "";
  $("endpoint-result").textContent = "";
  $("endpoint-form").hidden = false;
  $("new-endpoint").focus();
};
$("cancel-endpoint").onclick = () => { $("endpoint-form").hidden = true; };
$("endpoint-form").onsubmit = async event => {
  event.preventDefault();
  if (pairingAction || $("save-endpoint").disabled) return;
  const endpoint = $("new-endpoint").value.trim();
  if (!endpoint || endpoint === latest?.compute_endpoint) {
    $("endpoint-form").hidden = true; return;
  }
  if (!confirm("Переподключиться к тому же ПК по новому адресу? Текущая сессия будет закрыта.")) return;
  pairingAction = true; renderPairing();
  $("endpoint-result").textContent = "Проверка прежнего сопряжения…";
  try {
    await api("/local/endpoint", {endpoint});
    $("endpoint-form").hidden = true;
    await refresh();
  } catch (e) { $("endpoint-result").textContent = e.message; }
  finally { pairingAction = false; renderPairing(); }
};
refresh();