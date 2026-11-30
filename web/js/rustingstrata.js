import { element, get, memoryAmount, importedModelLabel } from './ui.js';

const endpoint = '/model/rustingstrata';
const linkStatuses = {
  missing: 'Файл недоступен',
  changed: 'Веса обновились',
  source_missing: 'Модель отсутствует в каталоге Ollama',
};

async function fetchJson(url, body, method = 'GET') {
  const response = await fetch(url, {
    method,
    ...(body && {
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    }),
  });
  if (!response.ok) throw new Error((await response.text()) || `Ошибка HTTP ${response.status}`);
  return response.json();
}

export function initRustingStrataModels(updateInferenceModels = () => {}, selectBenchmarkModel = () => {}, setLocalModels = () => {}, labels = () => ({}), session = {}) {
  const selector = get('model-catalog');
  const directory = get('strata-model-directory');
  const list = get('strata-model-list');
  const empty = get('strata-model-empty');
  const source = get('strata-ollama-source');
  const importButton = get('strata-model-connect');
  const refreshButton = get('strata-model-refresh');
  const status = get('strata-model-status');
  const error = get('strata-model-error');
  let catalog;
  let visibleModels = [];
  let selectedModel;
  let renderedLabels;
  let busy = false;
  let refreshPending = false;
  let actionPending = false;
  const engine = initEngine(() => request(), updateInferenceModels);

  function modelRow(model) {
    const row = element('li', '');
    row.className = 'strata-model-row';
    const description = element('div', '');
    description.className = 'strata-model-description';
    const name = element('button', model.ollama_model ?? importedModelLabel('rustingstrata::' + model.name, labels()) ?? model.name);
    name.type = 'button';
    name.disabled = busy;
    name.addEventListener('click', () => selectBenchmarkModel(model.name));
    name.className = 'list-model-name';
    if (model.file) name.title = model.file;
    name.setAttribute('aria-pressed', String(selectedModel === 'rustingstrata::' + model.name));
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
    button.disabled = busy;
    button.setAttribute('aria-label', `${label} ${model}`);
    button.addEventListener('click', () => request(action, model));
    return button;
  }

  const load = get('strata-model-load');
  const unload = get('strata-model-unload');
  const pin = get('strata-model-pin');
  const residencyStatus = get('strata-residency-status');
  const residencyError = get('strata-residency-error');

  function renderResidency() {
    const resident = session.metrics?.rustingstrata_residency;
    const run = session.run;
    const selected = selectedModel;
    get('strata-residency-controls').hidden = !selected;
    const loaded = Boolean(selected && resident?.model === selected);
    const blocked = actionPending || busy || !session.online || session.closed || !run ||
      !resident || resident.loading || resident.busy > 0 || run.model_action || run.benchmark_running ||
      run.delegated_model || !(session.metrics?.inference_models ?? []).includes(selected);
    residencyStatus.textContent = loaded ? `В памяти · ${resident.context_tokens} токенов` : 'Не загружена';
    if (!resident) residencyStatus.textContent = 'Нет данных';
    pin.checked = loaded && resident.pinned;
    load.disabled = Boolean(blocked || loaded || resident?.pinned);
    pin.disabled = Boolean(blocked || (resident?.pinned && !loaded));
    unload.disabled = Boolean(blocked || !loaded || !resident?.supports_unload);
    if (run?.model_action === 'unload' && run.operation_model === selected) {
      residencyStatus.textContent = 'Перезапуск RustingStrata…';
    }
  }

  async function changeResidency(action) {
    const model = selectedModel;
    if (!model || actionPending) return;
    actionPending = true;
    residencyError.hidden = true;
    renderResidency();
    try {
      const response = await fetch(endpoint + '/action', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ model, action }),
      });
      if (!response.ok) throw new Error((await response.text()) || `Ошибка HTTP ${response.status}`);
      updateInferenceModels();
    } catch (failure) {
      residencyError.textContent = failure.message;
      residencyError.hidden = false;
    } finally {
      actionPending = false;
      renderResidency();
    }
  }
  load.addEventListener('click', () => { if (!load.disabled) changeResidency('load'); });
  unload.addEventListener('click', () => { if (!unload.disabled) changeResidency('unload'); });
  pin.addEventListener('change', () => { if (!pin.disabled) changeResidency(pin.checked ? 'pin' : 'unpin'); });

  function renderRows() {
    const local = new Map((catalog?.models ?? []).map(model => ['rustingstrata::' + model.name, model]));
    list.replaceChildren(...visibleModels.map(id => modelRow(local.get(id) ?? {name: id.slice('rustingstrata::'.length)})));
    empty.hidden = visibleModels.length > 0 || !catalog;
    renderResidency();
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
    const selected = selector.value === 'rustingstrata';
    get('ollama-models').hidden = selected;
    get('strata-models').hidden = !selected;
    engine.setVisible(selected);
    if (selected) request();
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
  return {
    update: renderResidency,
    setSelection(models, selected) {
      const labelKey = JSON.stringify(models.map(id => labels()?.[id]));
      if (selectedModel === selected && JSON.stringify(visibleModels) === JSON.stringify(models) && renderedLabels === labelKey) return;
      renderedLabels = labelKey;
      visibleModels = models;
      selectedModel = selected;
      renderRows();
    },
  };
}

function initEngine(refreshCatalog, updateInferenceModels) {
  const status = get('strata-engine-status');
  const start = get('strata-engine-start');
  const stop = get('strata-engine-stop');
  const open = get('strata-engine-open');
  const error = get('strata-engine-error');
  const settings = get('strata-engine-settings');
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
    status.textContent = view?.status === 'running' ? 'RustingStrata запущена' :
      view?.status === 'starting' ? 'RustingStrata запускается…' :
        view ? (configured ? 'RustingStrata остановлена' : 'Укажи путь к RustingStrata') :
          pending ? 'Проверяем RustingStrata…' : 'Статус RustingStrata недоступен';
    start.hidden = Boolean(active);
    start.disabled = pending || !configured || changed;
    stop.hidden = !active;
    stop.disabled = pending;
    open.hidden = !view?.url;
    if (view?.url) open.href = view.url;
    else open.removeAttribute('href');
    executable.disabled = directory.disabled = contextTokens.disabled = pickDirectory.disabled = pickExecutable.disabled = pending || !view || active;
    save.disabled = pending || !changed || active;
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
      if (!view && !next.settings.executable && !next.detected_executable) settings.open = true;
      view = next;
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
