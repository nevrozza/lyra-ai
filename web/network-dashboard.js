const get = id => document.getElementById(id);
const fragment = location.hash.slice(1);
if (/^[A-Za-z0-9_-]{43}$/.test(fragment)) {
  sessionStorage.setItem('lyra-network-viewer-key', fragment);
  history.replaceState(null, '', '/');
}
const token = sessionStorage.getItem('lyra-network-viewer-key');
const status = get('viewer-status'), content = get('viewer-content');
const size = value => Number.isFinite(value) ? (value / (1024 ** 3)).toFixed(1) + ' ГБ' : '—';
const memory = value => value ? size(value.used) + ' / ' + size(value.total) : '—';
function list(id, items, empty) {
  const node = get(id);
  node.replaceChildren(...(Array.isArray(items) && items.length ? items : [empty]).map(text => {
    const li = document.createElement('li');
    li.textContent = text; return li;
  }));
}
function render(data) {
  get('viewer-work').textContent = data.busy ? 'В работе · ' + data.active_tasks : 'Свободно';
  const hardware = data.hardware;
  get('viewer-cpu').textContent = 'CPU · ' + (hardware.cpu_percent == null ? '—' : hardware.cpu_percent.toFixed(0) + '%');
  get('viewer-ram').textContent = 'RAM · ' + memory(hardware.ram);
  get('viewer-gpus').replaceChildren(...hardware.gpus.map(gpu => {
    const p = document.createElement('p');
    p.textContent = gpu.name + ' · VRAM ' + memory(gpu.vram) + (gpu.load == null ? '' : ' · ' + gpu.load + '%');
    return p;
  }));
  list('viewer-ollama', data.ollama_models, 'Нет доступных данных');
  list('viewer-strata', data.rustingstrata_cached_models, 'Нет сохранённого каталога');
  list('viewer-projects', data.client_projects, 'Нет доступных клиентских проектов');
  content.hidden = false; status.textContent = 'Подключено';
}
async function refresh() {
  if (!token) { status.textContent = 'Открой приватную ссылку, созданную владельцем ПК.'; return; }
  try {
    const response = await fetch('/api/status', { headers: { Authorization: 'Bearer ' + token }, cache: 'no-store', redirect: 'error' });
    if (response.status === 401) {
      sessionStorage.removeItem('lyra-network-viewer-key'); content.hidden = true;
      status.textContent = 'Ключ отозван. Запроси новую ссылку.'; return;
    }
    if (!response.ok) throw new Error('Панель временно недоступна');
    render(await response.json());
  } catch {
    content.hidden = true; status.textContent = 'Нет связи с Compute';
  }
  setTimeout(refresh, 4000);
}
refresh();
