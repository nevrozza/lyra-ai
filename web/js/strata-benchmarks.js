import { benchmarkStages, renderCodeMode } from './benchmark-results.js';
import { element, get, importedModelLabel, memoryAmount, oneDecimal, whole } from './ui.js';

const endpoint = '/model/rustingstrata/benchmark';
const prefix = 'rustingstrata::';
export function createStrataBenchmarks(session) {
  const progress = get('strata-benchmark-progress');
  const tab = get('model-catalog');
  const quick = get('strata-benchmark-quick');
  const full = get('strata-benchmark-full');
  const stop = get('strata-benchmark-stop');
  const status = get('strata-benchmark-status');
  const error = get('strata-benchmark-error');
  const results = get('strata-benchmark-results');
  const description = get('strata-model-description');
  const codeMode = get('strata-model-code-mode');
  const savePreferences = get('strata-preferences-save');
  const context = get('strata-model-context');
  const saveContext = get('strata-model-context-save');
  let contextRecord;
  let contextSaving = false;
  let preferences;
  let savingPreferences = false;
  const dirty = () => preferences && (description.value !== preferences.description || codeMode.checked !== preferences.code_mode);
  let pending = false;
  let resultKey;
  let readId = 0;
  let inspectedModel;
  let localModels = [];
  let onSelection = () => {};
  function names() {
    const metrics = session.metrics;
    const live = (metrics?.inference_models ?? []).filter(model => model.startsWith(prefix));
    return metrics?.rustingstrata_catalog_online ? live : (metrics?.cached_rustingstrata_models ?? localModels);
  }

  function visible() {
    return tab.value === 'rustingstrata';
  }

  function showError(message) {
    error.textContent = message ?? '';
    error.hidden = !message;
  }

  async function request(path, body) {
    const response = await fetch(path, body ? {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    } : undefined);
    if (!response.ok) throw new Error((await response.text()) || `Ошибка HTTP ${response.status}`);
    if (!body) return response.json();
  }

  function renderResults(record) {
    const speed = record?.provider_performance;
    const rate = value => value == null ? '—' : `${oneDecimal.format(value)} ток/с`;
    const rows = speed ? [
      ['Дата замера', new Date(speed.measured_at_unix * 1000).toLocaleString('ru-RU')],
      ['Контекст', whole.format(speed.context_tokens)],
      ['Подготовка модели', speed.preparation_ms == null ? '—' : `${oneDecimal.format(speed.preparation_ms / 1000)} с${speed.reused_model ? ' · уже загружена' : ''}`],
      ['Токены на входе / выходе', `${whole.format(speed.input_tokens)} / ${whole.format(speed.output_tokens)}`],
      ['Префилл', rate(speed.prefill_tokens_per_second)],
      ['Генерация', rate(speed.generation_tokens_per_second)],
      ['Токены из кэша', speed.cached_input_tokens == null ? '—' : whole.format(speed.cached_input_tokens)],
      ['Прирост пиковой VRAM системы', speed.memory?.gpu_peak_delta_bytes == null ? '—' : memoryAmount(speed.memory.gpu_peak_delta_bytes)],
      ['Прирост пиковой RAM системы', speed.memory?.ram_peak_delta_bytes == null ? '—' : memoryAmount(speed.memory.ram_peak_delta_bytes)],
      ['Проверка Pi', record.pi_check === true ? 'Пройдена' : record.pi_check === false ? 'Не пройдена' : (record.pi_check_error || 'Нет результата')],
    ] : [['Замеров пока нет', '—']];
    results.replaceChildren(...rows.map(([label, value]) => {
      const row = element('tr', '');
      const title = element('th', label);
      title.scope = 'row';
      row.append(title, element('td', value));
      return row;
    }));
    renderCodeMode(record?.code_mode_benchmark, 'RustingStrata');
  }

  async function read(model) {
    const id = ++readId;
    if (preferences?.model !== model) {
      preferences = undefined;
      contextRecord = undefined;
      context.value = '';
      description.value = '';
      codeMode.checked = false;
      description.disabled = codeMode.disabled = savePreferences.disabled = true;
    }
    if (!model) {
      renderResults();
      return;
    }
    renderResults();
    try {
      const record = await request(`${endpoint}?model=${encodeURIComponent(model)}`);
      if (id === readId && visible()) {
        if (!dirty() || preferences?.model !== model) {
          preferences = { model, description: record.description ?? '', code_mode: Boolean(record.code_mode) };
          description.value = preferences.description;
          codeMode.checked = preferences.code_mode;
        }
        if (contextRecord?.model !== model || context.value === String(contextRecord.tokens ?? '')) {
          context.value = String(record.context_tokens ?? '');
        }
        contextRecord = { model, tokens: record.context_tokens ?? null };
        renderResults(record);
        renderPreferences();
      }
    } catch (failure) {
      if (id === readId) showError(failure.message);
    }
  }

  function renderPreferences() {
    const model = inspectedModel;
    const available = (session.metrics?.inference_models ?? []).includes(model);
    description.disabled = codeMode.disabled = savingPreferences || !available || !session.online ||
      session.closed || preferences?.model !== model;
    savePreferences.disabled = description.disabled || !dirty();
    context.disabled = contextSaving || !session.online || session.closed || contextRecord?.model !== model ||
      !model || Boolean(session.run?.benchmark_running || session.run?.delegated_model || session.run?.model_action);
    saveContext.disabled = context.disabled || context.value === String(contextRecord?.tokens ?? '');
  }

  function update() {
    if (!visible()) return;
    const run = session.run;
    const available = (session.metrics?.inference_models ?? []).filter(model => model.startsWith(prefix));
    const operation = run?.operation_model;
    const active = run?.benchmark_profile_running && operation?.startsWith(prefix);
    const models = names();
    const label = model => importedModelLabel(model, session.metrics?.inference_model_labels) ?? model.slice(prefix.length);
    if (!models.includes(inspectedModel)) inspectedModel = models[0];
    const model = inspectedModel;
    const unavailable = !available.includes(model);
    onSelection(models, model);
    renderPreferences();
    quick.disabled = full.disabled = pending || savingPreferences || contextSaving || unavailable || !session.online || session.closed ||
      Boolean(run?.benchmark_running || run?.delegated_model || run?.model_action);
    stop.hidden = !active;
    stop.disabled = pending || !active || !session.online || session.closed ||
      run?.benchmark_stop_requested || run?.benchmark_stage === 'saving';
    const trial = run?.benchmark_trial;
    get('strata-benchmark-name').textContent = model ? label(model) : 'RustingStrata';
    progress.hidden = !active;
    if (trial && active) {
      progress.max = trial[1];
      progress.value = trial[0];
    } else {
      progress.removeAttribute('value');
    }
    status.textContent = active
      ? run.benchmark_stop_requested ? 'Остановка после текущего замера…'
        : [operation !== model ? label(operation) : null, benchmarkStages[run.benchmark_stage], trial && `${trial[0]}/${trial[1]}`].filter(Boolean).join(' · ')
      : model && unavailable ? 'Запусти RustingStrata, чтобы выполнить новый замер.' : '';
    const failure = !active && operation === model ? run?.model_error : null;
    if (failure) showError(failure);
    const next = JSON.stringify([model, run?.benchmark_revision]);
    if (next !== resultKey) {
      resultKey = next;
      read(model);
    }
  }

  async function submit(path, body) {
    if (pending) return;
    pending = true;
    showError();
    update();
    try {
      await request(path, body);
    } catch (failure) {
      showError(failure.message);
    } finally {
      pending = false;
      update();
    }
  }

  context.addEventListener('change', renderPreferences);
  get('strata-model-context-form').addEventListener('submit', async event => {
    event.preventDefault();
    if (saveContext.disabled) return;
    const model = inspectedModel;
    const tokens = context.value ? Number(context.value) : null;
    contextSaving = true;
    showError();
    update();
    try {
      await request('/model/rustingstrata/context', { model, context_tokens: tokens });
      if (inspectedModel === model) contextRecord = { model, tokens };
      resultKey = undefined;
    } catch (failure) {
      showError(failure.message);
    } finally {
      contextSaving = false;
      update();
    }
  });
  description.addEventListener('input', renderPreferences);
  codeMode.addEventListener('change', renderPreferences);
  get('strata-preferences').addEventListener('submit', async event => {
    event.preventDefault();
    if (savePreferences.disabled) return;
    const model = inspectedModel;
    const next = { model, description: description.value, code_mode: codeMode.checked };
    savingPreferences = true;
    showError();
    update();
    try {
      await request('/model/rustingstrata/preferences', next);
      if (inspectedModel === model) preferences = next;
      resultKey = undefined;
    } catch (failure) {
      showError(failure.message);
    } finally {
      savingPreferences = false;
      update();
    }
  });
  quick.addEventListener('click', () => submit(endpoint, { model: inspectedModel, quick: true }));
  full.addEventListener('click', () => submit(endpoint, { model: inspectedModel, quick: false }));
  stop.addEventListener('click', () => submit(endpoint + '/stop', { model: session.run?.operation_model }));
  tab.addEventListener('change', () => {
    ++readId;
    resultKey = undefined;
    if (!visible()) return;
    renderResults();
    update();
  });
  return {
    update,
    setLocalModels(models) {
      localModels = models.map(model => prefix + model.name);
      update();
    },
    onSelection(callback) {
      onSelection = callback;
      update();
    },
    selectModel(name) {
      inspectedModel = prefix + name;
      showError();
      update();
    },
  };
}
