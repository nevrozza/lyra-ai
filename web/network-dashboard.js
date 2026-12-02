"use strict";
const status = $("viewer-status"), content = $("viewer-content");
const size = value => Number.isFinite(value) ? (value / (1024 ** 3)).toFixed(1) + " ГБ" : "—";
const memory = value => value ? size(value.used) + " / " + size(value.total) : "—";
function list(id, items, empty) {
  $(id).replaceChildren(...(Array.isArray(items) && items.length ? items : [empty]).map(text => {
    const li = document.createElement("li"); li.textContent = text; return li;
  }));
}
function render(data) {
  $("viewer-work").textContent = data.busy ? "В работе · " + data.active_tasks : "Свободно";
  const hardware = data.hardware || {};
  $("viewer-cpu").textContent = "CPU · " + (hardware.cpu_percent == null ? "—" : hardware.cpu_percent.toFixed(0) + "%");
  $("viewer-ram").textContent = "RAM · " + memory(hardware.ram);
  $("viewer-gpus").replaceChildren(...(hardware.gpus ?? []).map(gpu => {
    const p = document.createElement("p");
    p.textContent = gpu.name + " · VRAM " + memory(gpu.vram) + (gpu.load == null ? "" : " · " + gpu.load + "%");
    return p;
  }));
  list("viewer-ollama", data.ollama_models, "Нет доступных данных");
  list("viewer-strata", data.rustingstrata_cached_models, "Нет сохранённого каталога");
  list("viewer-projects", data.client_projects, "Нет доступных клиентских проектов");
  error(""); content.hidden = false; status.textContent = "Подключено";
}
function unavailable(message) {
  content.hidden = true; status.textContent = "Недоступно"; error(message);
  for (const id of ["viewer-work", "viewer-cpu", "viewer-ram", "viewer-gpus", "viewer-ollama", "viewer-strata", "viewer-projects"]) $(id).replaceChildren();
}
async function refreshViewer() {
  try { render(await api("/local/viewer")); }
  catch (e) { unavailable(e.message); }
  setTimeout(refreshViewer, 2500);
}
refreshViewer();
