import { requestJson } from './api.js';
import { element, get, memoryAmount } from './ui.js';

const endpoint = '/model/rustingstrata';
const linkStatuses = {
  missing: 'Файл недоступен',
  changed: 'Веса обновились',
  source_missing: 'Модель отсутствует в каталоге Ollama',
};

function fetchJson(url, body, method = 'GET') {
  return requestJson(url, body ?? undefined, { method });
}

export function initRustingStrataModels(updateInferenceModels = () => {}, setLocalModels = () => {}) {
  const selector = get('model-catalog');
  const directory = get('strata-model-directory');
  const list = get('strata-model-list');
  const source = get('strata-ollama-source');
  const importButton = get('strata-model-connect');
  const refreshButton = get('strata-model-refresh');
  const status = get('strata-model-status');
  const error = get('strata-model-error');
  const filesSummary = get('strata-files-summary');
  let catalog;
  let busy = false;
  let refreshPending = false;
  const engine = initEngine(() => request(), updateInferenceModels);

  function modelRow(model) {
    const row = element('li', '');
    row.className = 'strata-model-row';
    const description = element('div', '');
    description.className = 'strata-model-description';
    const name = element('span', model.ollama_model ?? model.name);
    name.className = 'list-model-name';
    if (model.file) name.title = model.file;
    description.append(name);
    const details = [
      model.ollama_model && 'Веса из Ollama',
      model.size_bytes != null && memoryAmount(model.size_bytes),
      linkStatuses[model.status],
    ].filter(Boolean);
    if (details.length) {
      const note = element('small', details.join(' · '));
      note.className = 'secondary';
      description.append(note);
    }
    row.append(description);
    if (model.ollama_model && model.file) {
      const controls = element('div', '');
      controls.className = 'strata-model-controls';
      if (model.can_reconnect) controls.append(modelAction('Переподключить', 'connect', model.ollama_model));
      controls.append(modelAction('Отключить', 'disconnect', model.ollama_model));
      row.append(controls);
    }
    return row;
  }

  function modelAction(label, action, model) {
    const button = element('button', label);
    button.type = 'button';
    button.className = 'unload strata-file-action' + (action === 'disconnect' ? ' strata-file-disconnect' : '');
    button.disabled = busy;
    button.setAttribute('aria-label', `${label} ${model}`);
    button.addEventListener('click', () => request(action, model));
    return button;
  }

  function renderRows() {
    const files = (catalog?.models ?? []).filter(model => model.ollama_model && model.file);
    list.replaceChildren(...files.map(modelRow));
    list.hidden = files.length === 0;
    const warnings = files.some(model => linkStatuses[model.status]);
    filesSummary.textContent = !error.hidden ? 'Ошибка' : busy ? 'Обновление…' : !catalog ? '—' :
      String(files.length) + ' · подключено' + (warnings ? ' · есть замечания' : '');
    filesSummary.dataset.state = !error.hidden || warnings ? 'attention' : '';
  }

  function render() {
    const selected = source.value;
    directory.textContent = catalog?.directory ?? '';
    renderRows();
    const available = catalog?.available ?? [];
    const hint = available.length ? 'Выбрать модель Ollama' : 'Нет доступных GGUF-моделей Ollama';
    source.replaceChildren(
      new Option(hint, ''),
      ...available.map(model => new Option(`${model.name} · ${memoryAmount(model.size_bytes)}`, model.name)),
    );
    if (available.some(model => model.name === selected)) source.value = selected;
    source.disabled = busy || available.length === 0;
    importButton.disabled = busy || !source.value;
    refreshButton.disabled = busy;
  }

  async function request(action, model) {
    if (busy) {
      if (!action) refreshPending = true;
      return;
    }
    busy = true;
    refreshButton.disabled = true;
    source.disabled = true;
    importButton.disabled = true;
    for (const button of list.querySelectorAll('button')) button.disabled = true;
    error.hidden = true;
    status.textContent = action ? 'Обновляем подключение…' : 'Читаем каталог…';
    filesSummary.textContent = 'Обновление…';
    filesSummary.dataset.state = '';
    try {
      catalog = action
        ? await fetchJson(`${endpoint}/${action}`, { model }, 'POST')
        : await fetchJson(endpoint);
      setLocalModels(catalog.models);
      if (action) updateInferenceModels();
      status.textContent = action === 'connect' ? `Подключено: ${model}` :
        action === 'disconnect' ? `Отключено: ${model}` : '';
    } catch (failure) {
      status.textContent = '';
      error.textContent = failure.message;
      error.hidden = false;
    } finally {
      busy = false;
      render();
      if (refreshPending) {
        refreshPending = false;
        request();
      }
    }
  }

  function showCatalog() {
    const showSettings = selector.value === 'rustingstrata';
    get('strata-models').hidden = !showSettings;
    get('strata-engine-service').hidden = !showSettings;
    engine.setVisible(showSettings);
    // Both mode still needs the file catalog for model identity/labels.
    // Only the engine management UI and its polling are RS-exclusive.
    if (selector.value !== 'ollama') request();
  }

  selector.addEventListener('change', showCatalog);
  refreshButton.addEventListener('click', () => {
    request();
    engine.refresh();
  });
  source.addEventListener('change', () => { importButton.disabled = busy || !source.value; });
  get('strata-import').addEventListener('submit', event => {
    event.preventDefault();
    if (source.value) request('connect', source.value);
  });
  showCatalog();

}

function initEngine(refreshCatalog, updateInferenceModels) {
  const status = get('strata-engine-status');
  const start = get('strata-engine-start');
  const stop = get('strata-engine-stop');
  const open = get('strata-engine-open');
  const error = get('strata-engine-error');
  const settingsLock = get('strata-settings-lock');
  const config = get('strata-engine-settings');
  const configSummary = get('strata-config-summary');
  const executable = get('strata-executable');
  const directory = get('strata-directory-setting');
  const contextTokens = get('strata-context-tokens');
  const pickDirectory = get('strata-pick-directory');
  const pickExecutable = get('strata-pick-executable');
  const save = get('strata-settings-save');
  let view;
  let visible = false;
  let pending = false;
  let timer;

  function values() {
    return { executable: executable.value.trim() || null, directory: directory.value.trim() || null, context_tokens: Number(contextTokens.value) };
  }

  function render() {
    const active = view && view.status !== 'stopped';
    const configured = view?.settings.executable || view?.detected_executable;
    const draft = values();
    const changed = view &&
      (draft.executable !== view.settings.executable || draft.directory !== view.settings.directory || draft.context_tokens !== (view.settings.context_tokens ?? 8192));
    status.dataset.state = view?.status ?? 'unknown';
    status.textContent = view?.status === 'running' ? 'Движок запущен' :
      view?.status === 'starting' ? 'Движок запускается…' :
        view ? (configured ? 'Движок остановлен' : 'Укажи путь к движку') :
          pending ? 'Проверяем движок…' : 'Статус недоступен';
    start.hidden = Boolean(active);
    start.disabled = pending || !configured || changed;
    stop.hidden = !active;
    stop.disabled = pending;
    open.hidden = !view?.url;
    if (view?.url) open.href = view.url;
    else open.removeAttribute('href');
    executable.disabled = directory.disabled = contextTokens.disabled = pickDirectory.disabled = pickExecutable.disabled = pending || !view || active;
    save.disabled = pending || !changed || active;
    settingsLock.hidden = !active;
    configSummary.textContent = !view ? '—' : !configured ? 'Нужен путь' : changed ? 'Не сохранено' : active ? 'Только чтение' : ((view.settings.context_tokens ?? 8192) / 1024) + 'K';
    configSummary.dataset.state = view && (!configured || changed) ? 'attention' : '';
  }

  async function request(action = 'engine', body) {
    if (pending) return;
    clearTimeout(timer);
    pending = true;
    if (action !== 'engine') error.hidden = true;
    render();
    try {
      const next = await fetchJson(`${endpoint}/${action}`, body, action === 'engine' ? 'GET' : 'POST');
      if (view?.status !== next.status || view?.url !== next.url) updateInferenceModels();
      if (!view || action === 'settings') {
        executable.value = next.settings.executable ?? '';
        directory.value = next.settings.directory ?? '';
        contextTokens.value = String(next.settings.context_tokens ?? 8192);
      }
      const firstRead = !view;
      view = next;
      // Default closed for configured installations; expose setup if required.
      if (firstRead && !next.settings.executable && !next.detected_executable) config.open = true;
      executable.placeholder = next.detected_executable ?? 'Полный путь к rustingstrata.exe';
      directory.placeholder = next.directory;
      if (action === 'settings') refreshCatalog();
      error.textContent = next.error ? `${next.error} Журнал: ${next.log}` : '';
      error.hidden = !next.error;
    } catch (failure) {
      error.textContent = failure.message;
      error.hidden = false;
    } finally {
      pending = false;
      render();
      if (visible && view && view.status !== 'stopped') {
        timer = setTimeout(() => request(), 1500);
      }
    }
  }

  start.addEventListener('click', () => request('start'));
  stop.addEventListener('click', () => request('stop'));
  executable.addEventListener('input', render);
  directory.addEventListener('input', render);
  contextTokens.addEventListener('change', render);
  get('strata-settings-form').addEventListener('submit', event => {
    event.preventDefault();
    if (!save.disabled) request('settings', values());
  });
  async function pickPath(url, input) {
    if (pending) return;
    pending = true;
    error.hidden = true;
    render();
    try {
      const path = await fetchJson(url, null, 'POST');
      if (path) input.value = path;
    } catch (failure) {
      error.textContent = failure.message;
      error.hidden = false;
    } finally {
      pending = false;
      render();
    }
  }
  pickDirectory.addEventListener('click', () => pickPath('/projects/pick-folder', directory));
  pickExecutable.addEventListener('click', () => pickPath(`${endpoint}/pick-executable`, executable));
  return {
    setVisible(show) {
      visible = show;
      if (show) request();
      else clearTimeout(timer);
    },
    refresh() {
      if (visible) request();
    },
  };
}
