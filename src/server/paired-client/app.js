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
const states = { not_paired: ["Нет сопряжения", "Создай код в Lyra Compute на ПК и вставь сюда."], connecting: ["Подключение", "Устанавливаем защищённое соединение."], syncing: ["Синхронизация", "Проверяем доступные проекты и runtime."], ready: ["Подключено", "Локальный MCP готов к работе."], reconnecting: ["Переподключение", "Восстанавливаем защищённое соединение."], credential_error: ["Ошибка сопряжения", "Сохранённое сопряжение недоступно. Забудь его на ноутбуке и отзови на ПК."], stopped: ["Остановлено", "Соединение остановлено. Проверь ошибку и перезапусти клиент."] };
let latest;
let refreshing = false;
let changingAccess = false;
let pairingAction = false;
function renderPairing() {
  const paired = !!latest?.compute_endpoint;
  const damaged = !!latest?.credential_error;
  const busy = pairingAction || changingAccess || !!latest?.pairing_busy;
  $("pairing").hidden = paired || damaged;
  $("compute-address").hidden = !paired;
  $("compute-address").textContent = latest?.compute_endpoint || "";
  $("pair").disabled = !latest || busy || !!latest.failed_cleanup || damaged || !$("pairing-bundle").value.trim();
  $("paired-actions").hidden = !paired && !damaged;
  $("forget").textContent = damaged ? "Сбросить сопряжение" : "Забыть устройство";
  $("forget").disabled = busy || !!latest?.failed_cleanup;
  $("edit-endpoint").hidden = !paired;
  $("edit-endpoint").disabled = busy || damaged || !!latest?.failed_cleanup;
  $("save-endpoint").disabled = busy || !paired || !!latest?.failed_cleanup;
  $("cancel-endpoint").disabled = busy;
  $("new-endpoint").disabled = busy;
  if (!paired) $("endpoint-form").hidden = true;
  if (!changingAccess) $("access").disabled = !paired || busy || damaged || !!latest?.failed_cleanup || !!latest?.access_error;
  $("repair-access").hidden = !latest?.access_error && !latest?.failed_cleanup;
  $("repair-access").disabled = busy || !latest;
}
function gib(bytes) {
  return Number.isFinite(bytes) && bytes >= 0 ? (bytes / 1073741824).toFixed(1) + " ГиБ" : "—";
}
function gauge(label, percent, description) {
  const box = text("div", "", "resource-gauge");
  const heading = text("div", "", "resource-heading");
  heading.append(text("strong", label), text("span", description || (Number.isFinite(percent) ? Math.round(percent) + "%" : "—")));
  box.append(heading);
  const bar = document.createElement("progress");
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
  const panel = text("div", "", "provider-panel");
  const catalog = provider?.catalog;
  const online = Array.isArray(catalog?.names);
  const title = text("div", "", "resource-heading");
  title.append(text("strong", name), text("span", online ? "Доступен · " + catalog.total + " моделей" : "Каталог недоступен", "hint"));
  panel.append(title);
  if (isStrata) {
    const run = provider?.residency;
    const label = run ? (run.loading ? "Загрузка модели" : run.model ? "Загружена: " + run.model : "Нет загруженной модели") : "Состояние модели неизвестно";
    panel.append(text("p", label + (run?.context_tokens ? " · контекст " + run.context_tokens.toLocaleString("ru-RU") : ""), "hint"));
  } else {
    const loaded = provider?.loaded;
    if (Array.isArray(loaded) && loaded.length) {
      for (const model of loaded) {
        const description = "Загружена: " + model.name +
          (Number.isFinite(model.size_vram) ? " · VRAM " + gib(model.size_vram) : "") +
          (Number.isFinite(model.context_length) ? " · контекст " + model.context_length.toLocaleString("ru-RU") : "");
        panel.append(text("p", description, "hint"));
      }
    } else panel.append(text("p", Array.isArray(loaded) ? "Нет загруженных моделей" : "Состояние моделей неизвестно", "hint"));
  }
  if (online) {
    const list = text("div", "", "model-catalog");
    for (const model of catalog.names) list.append(text("code", model));
    if (!catalog.names.length) list.append(text("p", "Нет моделей", "hint"));
    if (catalog.total > catalog.names.length) list.append(text("p", "Показано " + catalog.names.length + " из " + catalog.total, "hint"));
    panel.append(list);
  }
  return panel;
}
let engineBusy = false;
function renderEngineControls(snapshot) {
  const available = !!snapshot?.engine_control && snapshot.busy === false && !engineBusy;
  $("engine-hint").textContent = !snapshot ? "Нет актуальной связи с ПК." :
    !snapshot.engine_control ? "Разреши управление движками на ПК в Lyra Compute." :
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
let renderedResources;
function renderResources(snapshot) {
  renderEngineControls(snapshot);
  const serialized = JSON.stringify(snapshot ?? null);
  if (serialized === renderedResources) return;
  const bars = $("resource-bars"), models = $("compute-models");
  const scroll = Array.from(models.querySelectorAll(".model-catalog"), list => list.scrollTop);
  bars.replaceChildren(); models.replaceChildren();
  if (!snapshot) {
    $("resource-state").textContent = "Нет актуальных данных от ПК.";
    models.append(text("p", "Каталог появится после подключения.", "hint"));
    renderedResources = serialized;
    return;
  }
  const hw = snapshot.hardware || {};
  $("resource-state").textContent = "Данные с ПК · активных исполнений: " + (snapshot.active_tasks ?? "—");
  bars.append(gauge("CPU", hw.cpu_percent), memoryGauge("RAM", hw.ram));
  for (const gpu of Array.isArray(hw.gpus) ? hw.gpus : []) {
    const card = text("div", "", "gpu-resource");
    card.append(text("strong", gpu.name || "GPU"));
    card.append(gauge("Загрузка GPU", gpu.load, Number.isFinite(gpu.load) ? gpu.load + "%" + (Number.isFinite(gpu.temperature) ? " · " + gpu.temperature + " °C" : "") : "—"));
    card.append(memoryGauge("VRAM", gpu.vram));
    bars.append(card);
  }
  if (!Array.isArray(hw.gpus) || !hw.gpus.length) bars.append(text("p", "Данные GPU недоступны.", "hint"));
  models.append(providerPanel("Ollama", snapshot.ollama, false), providerPanel("RustingStrata", snapshot.rustingstrata, true));
  models.querySelectorAll(".model-catalog").forEach((list, i) => { list.scrollTop = scroll[i] || 0; });
  renderedResources = serialized;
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
    renderResources(state.compute_status);
    $("endpoint").textContent = state.endpoint;
    const list = $("projects"); list.replaceChildren();
    for (const project of state.projects) {
      const row = text("div", "", "item");
      row.append(text("strong", project.name), text("code", project.root), text("small", project.enabled ? (project.native_checks ? "Файлы · проверки с подтверждением" : "Файлы") : "Отключён"));
      const id = state.synced[project.id];
      if (project.enabled) {
        row.append(text("small", project.issue ? "Папка недоступна · " + project.issue : id ? "Lyra project_id: " + id : "Ожидает синхронизации"));
        if (project.issue) row.append(action("Проверить и включить", () => api("/local/projects", {root:project.root, native_checks:project.native_checks})));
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
    if (!state.approvals.length) approvals.append(text("p", state.approval_error || "Нет ожидающих запросов.", "hint"));
    error([state.error, state.access_error].filter(Boolean).join(" · "));
  } catch (e) { latest = null; renderPairing(); renderResources(null); error(e.message); } finally { refreshing = false; }
}
$("access").onchange = async () => {
  changingAccess = true; $("access").disabled = true;
  try { await api("/local/access", { enabled: $("access").checked }); }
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
refresh(); setInterval(refresh, 2000);