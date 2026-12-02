"use strict";
const status = $("viewer-status"), content = $("viewer-content");
const size = value => Number.isFinite(value) ? (value / (1024 ** 3)).toFixed(1) + " ГБ" : "—";
const memory = value => value ? size(value.used) + " / " + size(value.total) : "—";
function list(id, items, empty) {
  $(id).replaceChildren(...(Array.isArray(items) && items.length ? items : [empty]).map(text => {
    const li = document.createElement("li"); li.textContent = text; return li;
  }));
}
function metric(container, label, value, percent) {
  const name = document.createElement("span"); name.textContent = label;
  const output = document.createElement("output"); output.textContent = value;
  container.replaceChildren(name, output);
  if (Number.isFinite(percent)) {
    const bar = document.createElement("meter"); bar.min = 0; bar.max = 100;
    bar.value = Math.max(0, Math.min(100, percent)); bar.setAttribute("aria-label", label);
    container.append(bar);
  }
}
function ratio(value) { return Number.isFinite(value?.used) && Number.isFinite(value?.total) && value.total > 0 ? 100 * value.used / value.total : null; }
function render(data) {
  $("viewer-work").textContent = data.busy ? "В работе · " + data.active_tasks : "Свободно";
  const hardware = data.hardware || {};
  metric($("viewer-cpu"), "CPU", Number.isFinite(hardware.cpu_percent) ? hardware.cpu_percent.toFixed(0) + "%" : "—", hardware.cpu_percent);
  metric($("viewer-ram"), "RAM", memory(hardware.ram), ratio(hardware.ram));
  $("viewer-gpus").replaceChildren(...(hardware.gpus ?? []).map(gpu => {
    const card = document.createElement("div"); card.className = "gpu";
    const title = document.createElement("strong"); title.textContent = gpu.name || "GPU";
    const load = document.createElement("div"); load.className = "metric";
    const vram = document.createElement("div"); vram.className = "metric";
    metric(load, "GPU", Number.isFinite(gpu.load) ? gpu.load + "%" : "—", gpu.load);
    metric(vram, "VRAM", memory(gpu.vram), ratio(gpu.vram));
    card.append(title, load, vram); return card;
  }));
  list("viewer-ollama", data.ollama_models, "Нет доступных данных");
  list("viewer-strata", data.rustingstrata_cached_models, "Нет сохранённого каталога");
  list("viewer-projects", data.client_projects, "Нет доступных клиентских проектов");
  error(""); content.hidden = false; status.textContent = "Подключено"; status.dataset.state = "ready";
}
function unavailable(message) {
  content.hidden = true; status.textContent = "Недоступно"; status.dataset.state = "error"; error(message);
  for (const id of ["viewer-work", "viewer-cpu", "viewer-ram", "viewer-gpus", "viewer-ollama", "viewer-strata", "viewer-projects"]) $(id).replaceChildren();
}
async function refreshViewer() {
  try { render(await api("/local/viewer")); }
  catch (e) { unavailable(e.message); }
  setTimeout(refreshViewer, 2500);
}
refreshViewer();
