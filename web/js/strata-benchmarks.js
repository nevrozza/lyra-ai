import { benchmarkStages, renderCodeMode } from './benchmark-results.js';
import { element, get, importedModelLabel, memoryAmount, oneDecimal, whole } from './ui.js';

const endpoint = '/model/rustingstrata/benchmark';
const prefix = 'rustingstrata::';
export function createStrataBenchmarks(session) {
  const progress = get('strata-benchmark-progress');
  const tab = get('model-catalog');
  const selector = get('strata-benchmark-model');
  const quick = get('strata-benchmark-quick');
  const full = get('strata-benchmark-full');
  const stop = get('strata-benchmark-stop');
  const status = get('strata-benchmark-status');
  const error = get('strata-benchmark-error');
  const results = get('strata-benchmark-results');
  const description = get('strata-model-description');
  const codeMode = get('strata-model-code-mode');
  const savePreferences = get('strata-preferences-save');
  let preferences;
  let savingPreferences = false;
  const dirty = () => preferences && (description.value !== preferences.description || codeMode.checked !== preferences.code_mode);
  let savedModels = [];
  let listing = false;
  let pending = false;
  let choices;
  let resultKey;
  let readId = 0;
  let inspectedModel;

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

  async function loadModels() {
    if (!visible() || listing) return;
    listing = true;
    try {
      savedModels = await request(endpoint + '/models');
      update();
    } catch (failure) {
      showError(failure.message);
    } finally {
      listing = false;
    }
  }

  function renderResults(record) {
    const speed = record?.provider_performance;
    const rate = value => value == null ? '—' : `${oneDecimal.format(value)} ток/с`;
    const rows = speed ? [
      ['Дата замера', new Date(speed.measured_at_unix * 1000).toLocaleString('ru-RU')],
      ['Контекст', whole.format(speed.context_tokens)],
      ['Токены на входе / выходе', `${whole.format(speed.input_tokens)} / ${whole.format(speed.output_tokens)}`],
      ['Префилл', rate(speed.prefill_tokens_per_second)],
      ['Генерация', rate(speed.generation_tokens_per_second)],
      ['Токены из кэша', speed.cached_input_tokens == null ? '—' : whole.format(speed.cached_input_tokens)],
      ['Прирост пиковой VRAM системы', speed.memory?.gpu_peak_delta_bytes == null ? '—' : memoryAmount(speed.memory.gpu_peak_delta_bytes)],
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
      description.value = '';
      codeMode.checked = false;
      description.disabled = codeMode.disabled = savePreferences.disabled = true;
    }
    if (!model) {
      renderResults();
      return;
    }
    try {
      const record = await request(`${endpoint}?model=${encodeURIComponent(model)}`);
      if (id === readId && visible()) {
        if ((record.provider_performance || record.code_mode_benchmark) && !savedModels.includes(model)) {
          savedModels.push(model);
        }
        if (!dirty() || preferences?.model !== model) {
          preferences = { model, description: record.description ?? '', code_mode: Boolean(record.code_mode) };
          description.value = preferences.description;
          codeMode.checked = preferences.code_mode;
        }
        renderResults(record);
        renderPreferences();
      }
    } catch (failure) {
      if (id === readId) showError(failure.message);
    }
  }

  function renderPreferences() {
    const model = selector.value;
    const available = (session.metrics?.inference_models ?? []).includes(model);
    description.disabled = codeMode.disabled = savingPreferences || !available || !session.online ||
      session.closed || preferences?.model !== model;
    savePreferences.disabled = description.disabled || !dirty();
  }

  function update() {
    if (!visible()) return;
    const run = session.run;
    const available = (session.metrics?.inference_models ?? []).filter(model => model.startsWith(prefix));
    const operation = run?.operation_model;
    const active = run?.benchmark_profile_running && operation?.startsWith(prefix);
    const models = [...new Set([...available, ...savedModels, ...(inspectedModel ? [inspectedModel] : []), ...(active ? [operation] : [])])];
    const label = model => importedModelLabel(model, session.metrics?.inference_model_labels) ?? model.slice(prefix.length);
    const key = JSON.stringify(models.map(model => [model, label(model)]));
    if (key !== choices) {
      const previous = selector.value;
      selector.replaceChildren(...(models.length
        ? models.map(model => new Option(label(model), model))
        : [new Option('Нет моделей RustingStrata', '')]));
      if (models.includes(previous)) selector.value = previous;
      choices = key;
    }
    if (active) selector.value = operation;
    else if (inspectedModel) selector.value = inspectedModel;
    const model = selector.value;
    const unavailable = !available.includes(model);
    selector.disabled = pending || savingPreferences || active || !models.length;
    renderPreferences();
    quick.disabled = full.disabled = pending || unavailable || !session.online || session.closed ||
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
        : [benchmarkStages[run.benchmark_stage], trial && `${trial[0]}/${trial[1]}`].filter(Boolean).join(' · ')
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

  description.addEventListener('input', renderPreferences);
  codeMode.addEventListener('change', renderPreferences);
  get('strata-preferences').addEventListener('submit', async event => {
    event.preventDefault();
    if (savePreferences.disabled) return;
    const model = selector.value;
    const next = { model, description: description.value, code_mode: codeMode.checked };
    savingPreferences = true;
    showError();
    update();
    try {
      await request('/model/rustingstrata/preferences', next);
      if (selector.value === model) preferences = next;
      resultKey = undefined;
    } catch (failure) {
      showError(failure.message);
    } finally {
      savingPreferences = false;
      update();
    }
  });
  quick.addEventListener('click', () => submit(endpoint, { model: selector.value, quick: true }));
  full.addEventListener('click', () => submit(endpoint, { model: selector.value, quick: false }));
  stop.addEventListener('click', () => submit(endpoint + '/stop', { model: selector.value }));
  selector.addEventListener('change', () => { inspectedModel = selector.value; showError(); update(); });
  tab.addEventListener('change', () => {
    ++readId;
    resultKey = undefined;
    if (!visible()) return;
    renderResults();
    loadModels();
    update();
  });
  if (visible()) loadModels();
  return {
    update,
    selectModel(name) {
      inspectedModel = prefix + name;
      showError();
      update();
    },
  };
}
