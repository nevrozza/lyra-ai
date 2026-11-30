import { benchmarkStages, renderBenchmark } from './benchmark-results.js';
import { createContextSettings } from './context-settings.js';
import { modelResponseError, postModel, sameModelName } from './model-api.js';
import { createModelList } from './model-list.js';
import { duration, element, get, memoryAmount, whole, modelCatalogNames, providerModelLabel } from './ui.js';

const farFuture = 100 * 365 * 24 * 60 * 60 * 1000;

export function createModels(session, { refreshControls, requestMetrics }) {
  const catalogSelector = get('model-catalog');
  const ollamaStart = get('ollama-start');
  const ollamaStartControls = get('ollama-start-controls');
  const ollamaStartError = get('ollama-start-error');
  let startingOllama = false;
  ollamaStart.addEventListener('click', async () => {
    if (ollamaStart.disabled) return;
    startingOllama = true;
    ollamaStartError.hidden = true;
    refreshControls();
    try {
      const response = await fetch('/model/ollama/start', { method: 'POST' });
      if (!response.ok) throw new Error((await response.text()) || `Ошибка HTTP ${response.status}`);
    } catch (failure) {
      ollamaStartError.textContent = failure.message;
      ollamaStartError.hidden = false;
    } finally {
      startingOllama = false;
      requestMetrics();
      refreshControls();
    }
  });
  const pinModel = get('pin-model');
  const piCheckStatus = get('pi-check-status');
  const unloadModel = get('unload-model');
  const benchmarkStop = get('benchmark-stop');
  const profileRun = get('benchmark-profile-run');
  const quickRun = get('benchmark-quick-run');
  const codeModeComparison = get('benchmark-code-mode');
  const batchPicker = createBenchmarkPicker(session, () => displayedModel(), refreshControls);
  const description = get('model-description');
  const descriptionForm = get('model-description-form');
  const editDescription = get('edit-description');
  const cancelDescription = get('cancel-description');
  const saveDescription = get('save-description');
  let modelSubmitting;
  let modelRequestError = '';
  let inspectedModel;
  let observedModel;
  let benchmarkRecord;
  let benchmarkRead = 0;
  let descriptionSaving = false;
  let descriptionEditing = false;
  let descriptionEditId = 0;
  let stopSubmitting = false;
  const analysisText=get('benchmark-analysis-text'),analysisStatus=get('benchmark-analysis-status'),analysisSave=get('benchmark-analysis-save');
  let analysisRecord, analysisRevision, analysisDirty=false, analysisLoading=false, analysisRequest=0;
  const scenarioRun=get('benchmark-scenario-run');
  async function readAnalysis(adoptRevision=false){
    const ticket=++analysisRequest; analysisLoading=true; refreshControls();
    try{
      const response=await fetch('/model/benchmark/analysis');
      if(!response.ok)throw Error(await modelResponseError(response));
      const data=await response.json();
      if(ticket!==analysisRequest)return;
      analysisRecord=data;
      if(!analysisDirty){analysisText.value=data.markdown??''; analysisRevision=data.revision??data.current_revision;}
      if(adoptRevision){analysisRevision=data.current_revision;analysisDirty=true;}
      analysisStatus.textContent=analysisRevision!==data.current_revision?'Анализ устарел: результаты изменились. Проверь анализ и актуализируй версию.':data.stale&&!analysisDirty?'Анализ устарел':'Анализ относится к текущим результатам.';
    }catch(error){if(ticket===analysisRequest)analysisStatus.textContent=String(error.message??error);}
    finally{if(ticket===analysisRequest){analysisLoading=false;refreshControls();}}
  }
  analysisText.addEventListener('input',()=>{analysisDirty=true;refreshControls();});
  get('benchmark-analysis').addEventListener('toggle',()=>{if(get('benchmark-analysis').open)readAnalysis();});
  get('benchmark-analysis-refresh').addEventListener('click',()=>readAnalysis(true));
  analysisSave.addEventListener('click',async()=>{
    if(analysisSave.disabled)return;
    analysisLoading=true;refreshControls();
    try{
      const response=await fetch('/model/benchmark/analysis',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({markdown:analysisText.value,revision:analysisRevision})});
      if(!response.ok)throw Error(response.status===409?'Результаты изменились. Проверь анализ и актуализируй версию.':await modelResponseError(response));
      analysisDirty=false;await readAnalysis();
    }catch(error){analysisStatus.textContent=String(error.message??error);}
    finally{analysisLoading=false;refreshControls();}
  });
  get('benchmark-export').addEventListener('click',async()=>{
    try{
      const response=await fetch('/model/benchmark/export');
      if(!response.ok)throw Error(await modelResponseError(response));
      const data=await response.json();
      const url=URL.createObjectURL(new Blob([JSON.stringify(data,null,2)],{type:'application/json'}));
      const link=document.createElement('a');link.href=url;link.download='lyra-benchmarks.json';link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
    }catch(error){analysisStatus.textContent=String(error.message??error);}
  });
  scenarioRun.addEventListener('click',()=>{
    if(!scenarioRun.disabled)changeModel('benchmark-profile','/model/benchmark/scenarios',{scenarios:[get('benchmark-scenario').value]});
  });

  const roleSettings = createRoleSettings(session);
  const list = createModelList({ selectModel, statusFor: modelStatus });
  const settings = createContextSettings(session, {
    displayedModel, getRecord: () => benchmarkRecord, isMemoryChanging, refreshControls, requestMetrics,
  });

  function isMemoryChanging() {
    return Boolean(modelSubmitting || session.run?.model_action || session.run?.benchmark_running ||
      session.run?.delegated_model);
  }

  function isBlocked() {
    return session.closed || !session.run || !session.online ||
      modelSubmitting != null || session.run.model_action != null || session.run.benchmark_running ||
      session.run.delegated_model != null || settings.saving;
  }

  function renderControls() {
    const ollamaOnline = Array.isArray(session.metrics?.installed_models);
    ollamaStartControls.hidden = window.location.hostname !== '127.0.0.1' || ollamaOnline || session.closed;
    ollamaStart.disabled = startingOllama || !session.online;
    ollamaStart.textContent = startingOllama ? 'Ollama запускается…' : 'Запустить Ollama';
    if (ollamaOnline) ollamaStartError.hidden = true;
    const blocked = isBlocked();
    const installed = session.metrics?.installed_models?.includes(observedModel);
    pinModel.disabled = blocked || !installed || session.metrics?.models == null;
    unloadModel.disabled = blocked || !installed || !loadedModel(session.metrics?.models, observedModel);
    const benchmarkBlocked = blocked || !installed || session.metrics?.models == null;
    scenarioRun.disabled=benchmarkBlocked||benchmarkRecord?.code_mode_benchmark?.scenario!=='agent_suite_v4';
    analysisSave.disabled=session.closed||!session.online||analysisLoading||!analysisDirty||!analysisRecord||analysisRevision!==analysisRecord.current_revision;
    analysisText.disabled=analysisLoading||session.closed;
    get('benchmark-analysis-refresh').disabled=analysisLoading||!session.online;
    get('benchmark-export').disabled=!session.online;
    const batch = session.run?.benchmark_batch;
    const selected = batchPicker.render(blocked);
    profileRun.disabled = benchmarkBlocked || !selected.length || Boolean(session.metrics?.models?.some(entry =>
      (!entry.context_profile && !selected.some(name => sameModelName(entry.name, name))) ||
      Date.parse(entry.expires_at) - Date.now() > farFuture));
    quickRun.disabled = profileRun.disabled;
    const profiling = session.run?.benchmark_profile_running && !session.run?.operation_model?.startsWith('rustingstrata::');
    benchmarkStop.hidden = !profiling;
    benchmarkStop.disabled = session.closed || !session.online || !profiling || stopSubmitting ||
      session.run?.benchmark_stop_requested || (!batch?.active && session.run?.benchmark_stage === 'saving');
    renderBenchmarkBatch(batch, session.run);
    benchmarkStop.textContent = session.run?.benchmark_stop_requested || stopSubmitting ? 'Останавливаем…' : 'Остановить';
    const piCheck = benchmarkRecord?.pi_check;
    const checkingPi = profiling && session.run.operation_model === observedModel && session.run?.benchmark_stage === 'checking_pi';
    const piError = benchmarkRecord?.pi_check_error;
    piCheckStatus.hidden = !benchmarkRecord && !checkingPi;
    piCheckStatus.textContent = checkingPi ? 'Проверяем поддержку Pi…' :
      piCheck === true ? '✓ Поддержка Pi подтверждена' :
      piCheck === false ? '✕ Поддержка Pi не подтверждена' :
      piError ? '✕ Не удалось проверить Pi' : 'Поддержка Pi не проверена';
    piCheckStatus.dataset.state = checkingPi ? 'pending' : piCheck === true ? 'passed' :
      piCheck === false || piError ? 'failed' : 'pending';
    piCheckStatus.title = checkingPi ? '' : piError ?? '';
    const savedDescription = benchmarkRecord?.description ?? '';
    editDescription.textContent = savedDescription.trim() ? savedDescription : 'Добавить описание…';
    editDescription.dataset.empty = String(!savedDescription.trim());
    editDescription.setAttribute('aria-label', savedDescription.trim() ?
      `Редактировать описание модели: ${savedDescription}` : 'Добавить описание модели');
    editDescription.hidden = descriptionEditing;
    editDescription.disabled = session.closed || !session.online || !installed || !benchmarkRecord || descriptionSaving;
    descriptionForm.hidden = !descriptionEditing;
    description.readOnly = session.closed;
    description.disabled = !installed || !benchmarkRecord || descriptionSaving;
    const descriptionChanged = benchmarkRecord && description.value !== savedDescription;
    saveDescription.disabled = description.readOnly || description.disabled || !descriptionChanged ||
      !session.online;
    cancelDescription.disabled = descriptionSaving;
    settings.updateControls(blocked, installed);
    list.setDisabled(session.closed);
    roleSettings.update();
  }

  function catalogNames() {
    const metrics = session.metrics;
    return modelCatalogNames(metrics?.installed_models, metrics?.cached_ollama_models);
  }

  function displayedModel() {
    const names = catalogNames() ?? [];
    if (names.includes(inspectedModel)) return inspectedModel;
    return names.includes(session.run?.model) ? session.run.model : names[0];
  }

  pinModel.addEventListener('change', () => {
    const pinned = pinModel.checked;
    changeModel(pinned ? 'pin' : 'unpin', '/model/pin', { pinned });
  });

  unloadModel.addEventListener('click', () => changeModel('unload', '/model/unload'));
  catalogSelector.addEventListener('change', () => {
    if (catalogSelector.value === 'ollama') renderBenchmark(benchmarkRecord);
    renderModel(session.metrics?.models);
  });
  profileRun.addEventListener('click', () => {
    if (profileRun.disabled) return;
    // Selection only changes the list of models; Code Mode disclosure is visual.
    changeModel('benchmark-profile', '/model/benchmark/batch', { models: batchPicker.selected() });
  });
  quickRun.addEventListener('click', () => {
    if (quickRun.disabled) return;
    changeModel('benchmark-profile', '/model/benchmark/batch/quick', { models: batchPicker.selected() });
  });
  benchmarkStop.addEventListener('click', async () => {
    if (benchmarkStop.disabled) return;
    const model = session.run?.operation_model;
    const batch = session.run?.benchmark_batch?.active;
    stopSubmitting = true;
    modelRequestError = '';
    refreshControls();
    try {
      const response = await postModel(batch ? '/model/benchmark/batch/stop' : '/model/benchmark/stop', session.run?.model, undefined, batch ? undefined : model);
      if (!response.ok) throw new Error(modelResponseError(response));
    } catch (error) {
      if (session.run?.benchmark_profile_running) modelRequestError = error.message;
    } finally {
      stopSubmitting = false;
      renderModel(session.metrics?.models);
    }
  });

  editDescription.addEventListener('click', () => {
    if (editDescription.disabled) return;
    descriptionEditId++;
    descriptionEditing = true;
    description.value = benchmarkRecord?.description ?? '';
    refreshControls();
    description.focus();
  });

  function closeDescriptionEditor() {
    descriptionEditing = false;
    descriptionEditId++;
    description.value = benchmarkRecord?.description ?? '';
    refreshControls();
    editDescription.focus();
  }

  cancelDescription.addEventListener('click', () => {
    if (!descriptionSaving) closeDescriptionEditor();
  });
  descriptionForm.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !descriptionSaving) {
      event.preventDefault();
      closeDescriptionEditor();
    } else if (event.key === 'Enter' && (event.ctrlKey || event.metaKey) && !saveDescription.disabled) {
      event.preventDefault();
      descriptionForm.requestSubmit();
    }
  });
  description.addEventListener('input', refreshControls);
  descriptionForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    const model = displayedModel();
    if (!descriptionEditing || saveDescription.disabled || !model || !benchmarkRecord) return;
    const text = description.value;
    const editId = descriptionEditId;
    let saved = false;
    descriptionSaving = true;
    modelRequestError = '';
    renderModel(session.metrics?.models);
    try {
      const response = await postModel('/model/description', session.run?.model, { description: text }, model);
      if (!response.ok) throw new Error(modelResponseError(response));
      if (displayedModel() === model && benchmarkRecord) benchmarkRecord.description = text;
      saved = true;
    } catch (error) {
      if (displayedModel() === model) modelRequestError = `Описание не сохранено. ${error.message}`;
    } finally {
      descriptionSaving = false;
      const sameEditor = displayedModel() === model && descriptionEditId === editId;
      if (saved && sameEditor) {
        descriptionEditing = false;
        descriptionEditId++;
      }
      renderModel(session.metrics?.models);
      if (sameEditor) (saved ? editDescription : description).focus();
    }
  });

  async function readBenchmark(model, modelChanged) {
    const request = ++benchmarkRead;
    if (modelChanged) {
      codeModeComparison.open = false;
      benchmarkRecord = undefined;
      descriptionEditing = false;
      descriptionEditId++;
      description.value = '';
      settings.reset();
      if (catalogSelector.value === 'ollama') renderBenchmark(benchmarkRecord, model ? 'Загружаем результаты…' : 'Выбери модель в разделе «Модели».');
      refreshControls();
    }
    if (!model) return;
    try {
      const response = await fetch(`/model/benchmark?model=${encodeURIComponent(model)}`);
      if (!response.ok) throw new Error();
      const record = await response.json();
      if (request !== benchmarkRead) return;
      if (!descriptionEditing) description.value = record.description ?? '';
      settings.syncTokens(benchmarkRecord?.context_tokens, record.context_tokens);
      benchmarkRecord = record;
      settings.render();
      if (catalogSelector.value === 'ollama') renderBenchmark(benchmarkRecord);
      refreshControls();
    } catch {
      if (request === benchmarkRead) {
        if (catalogSelector.value === 'ollama') renderBenchmark(benchmarkRecord, 'Не удалось прочитать результаты.');
        refreshControls();
      }
    }
  }

  function selectModel(model) {
    inspectedModel = model;
    modelRequestError = '';
    renderModel(session.metrics?.models);
  }

  async function changeModel(action, path, payload) {
    const model = displayedModel();
    if (!model) return;
    modelSubmitting = { model, action };
    modelRequestError = '';
    renderModel(session.metrics?.models);
    try {
      const response = await postModel(path, session.run?.model, payload, model);
      if (!response.ok) throw new Error(modelResponseError(response));
    } catch (error) {
      modelSubmitting = undefined;
      settings.refreshMemoryWarning();
      if (displayedModel() === model) modelRequestError = error.message;
      renderModel(session.metrics?.models);
    }
  }

  function loadedModel(models, name) {
    const matches = models?.filter((model) => sameModelName(model.name, name));
    const desired = name === observedModel ? benchmarkRecord?.context_tokens : null;
    return matches?.find((model) => desired != null && model.context_length === desired) ?? matches?.[0];
  }

  function modelStatus(name, models) {
    const loaded = loadedModel(models, name);
    const isTaskModel = name === session.run?.model;
    const isOperationModel = name === session.run?.operation_model;
    const action = modelSubmitting && modelSubmitting.model === name ? modelSubmitting.action :
      isOperationModel ? session.run?.model_action : undefined;
    const benchmarking = action === 'benchmark-profile' ||
      (isOperationModel && session.run?.benchmark_running);
    const waiting = session.run?.benchmark_batch?.active && session.run.benchmark_batch.entries.some(entry => entry.model === name && entry.state === 'pending');
    const delegated = name != null &&
      Object.values(session.run?.delegations ?? {}).some(task => task.model === name);
    const aiAction = delegated && !session.closed ? 'request' : session.run?.ai_model_actions?.[name];
    const expiry = Date.parse(loaded?.expires_at);
    const remaining = expiry - Date.now();
    // Ollama represents indefinite retention with a deadline centuries ahead.
    const pinned = Boolean(loaded && (Number.isFinite(expiry) && expiry > 0 ? remaining > farFuture : isTaskModel && session.run?.pinned));
    let mode = 'idle';
    let label = 'Не загружена';
    if (session.closed) {
      label = 'Остановлена';
    } else if (benchmarking) {
      mode = 'running';
      label = 'Бенчмарк';
    } else if (waiting) {
      label = 'В очереди';
    } else if (delegated) {
      mode = 'running';
      label = 'Обработка запроса';
    } else if (models == null) {
      mode = 'unknown';
      label = models === null ? 'Нет связи' : 'Проверяем…';
    } else if (action === 'unload') {
      mode = 'loading';
      label = 'Выгружается';
    } else if (!loaded && (action === 'pin' || action === 'load')) {
      mode = 'loading';
      label = 'Загружается';
    } else if (loaded) {
      mode = 'resident';
      label = 'В памяти';
    }
    let detail = '';
    if (!session.closed && benchmarking) {
      detail = isOperationModel && session.run?.benchmark_stop_requested ? 'Остановка после текущего замера' :
        benchmarkStages[isOperationModel ? session.run?.benchmark_stage : undefined] ?? benchmarkStages.preparing;
    } else if (mode === 'resident' && !pinned && remaining > 0) {
      detail = `до выгрузки ≈ ${duration(remaining)}`;
    }
    return { loaded, mode, label, detail, pinned, benchmarking, action, aiAction };
  }

  function renderModel(models, benchmarkUpdated = false) {
    const names = catalogNames();
    const ollamaTab = catalogSelector.value === 'ollama';
    get('ollama-benchmarks').hidden = !ollamaTab;
    get('strata-benchmarks').hidden = ollamaTab;
    get('benchmark-scenario').parentElement.hidden = !ollamaTab;

    const model = displayedModel();
    const modelChanged = model !== observedModel;
    observedModel = model;
    if (modelChanged || benchmarkUpdated) readBenchmark(model, modelChanged);
    if (benchmarkUpdated && get('benchmark-analysis').open) readAnalysis();
    if (modelChanged || benchmarkUpdated) settings.readEstimate(model, modelChanged);
    list.render(names, models, observedModel, session.metrics?.installed_models);
    const hasModel = Boolean(names?.includes(model));
    get('selected-model').hidden = !hasModel;
    get('model-name').textContent = model ?? '';
    get('benchmark-model').textContent = model ?? 'Ollama';
    settings.render();
    const { loaded, action, benchmarking, pinned } = modelStatus(model, models);
    const checkingPi = model === session.run?.operation_model && session.run?.benchmark_stage === 'checking_pi';
    const checkingCodeMode = model === session.run?.operation_model && ['code_mode_off', 'code_mode_on', 'long_context'].includes(session.run?.benchmark_stage);
    const activeBatch = session.run?.benchmark_batch?.active;
    profileRun.textContent = activeBatch ? (session.run.benchmark_stop_requested ? 'Остановка очереди…' : 'Бенчмарк ' + (session.run.benchmark_batch.current + 1) + '/' + session.run.benchmark_batch.entries.length) : benchmarking ?
      (session.run?.benchmark_stop_requested ? 'Остановка бенчмарка…' : checkingPi ?
        'Проверка Pi…' : checkingCodeMode ? benchmarkStages[session.run.benchmark_stage] + (session.run.benchmark_trial ? ' · ' + session.run.benchmark_trial[0] + '/' + session.run.benchmark_trial[1] : '…') : 'Бенчмарк выполняется…') : 'Полный бенчмарк';
    profileRun.title = 'Последовательные холодные замеры. Незакреплённые выбранные модели и профили Lyra будут выгружены.';
    get('ollama').textContent = models === null ? 'Ollama недоступна' : 'Ollama';
    pinModel.checked = action === 'pin' || (action !== 'unpin' && pinned);
    const modelError = modelRequestError || (model === session.run?.operation_model ? session.run?.model_error : '');
    get('model-error').hidden = !modelError;
    get('model-error').textContent = modelError ?? '';
    get('model-details').hidden = !loaded;
    if (loaded) {
      get('context').textContent = loaded.context_length != null ? `${whole.format(loaded.context_length)} токенов` : '—';
      get('model-vram').textContent = loaded.size_vram != null ? memoryAmount(loaded.size_vram) : '—';
    }
    refreshControls();
  }

  return {
    render: renderModel,
    updateControls: renderControls,
    isMemoryChanging,
    acceptRun() { modelSubmitting = undefined; },
    showClosed() {
      get('context-memory-warning').hidden = true;
      list.render(catalogNames(), session.metrics?.models, observedModel, session.metrics?.installed_models);
    },
    tick() {
      list.refreshCountdown(catalogNames(), session.metrics?.models, observedModel, session.metrics?.installed_models);
    },
    refreshMemoryWarning: settings.refreshMemoryWarning,
    beginMemorySample: settings.beginSample,
    acceptMemorySample: settings.acceptSample,
  };
}

// Keep selected models separate from the inspected model. Until the user
// customizes the picker, it follows the inspected model as before.
export function selectedBenchmarkModels(installed, current, custom) {
  return installed.filter(name => custom == null ? name === current : custom.has(name));
}

function createBenchmarkPicker(session, current, refresh) {
  const choices = get('benchmark-model-choices');
  const all = get('benchmark-select-all');
  const only = get('benchmark-select-current');
  let custom = null;
  let rows = new Map();
  const installed = () => session.metrics?.installed_models ?? [];
  const selected = () => selectedBenchmarkModels(installed(), current(), custom);
  all.addEventListener('click', () => { custom = new Set(installed()); refresh(); });
  only.addEventListener('click', () => { custom = null; refresh(); });
  function render(blocked) {
    const names = installed();
    if (session.metrics?.installed_models && custom != null) custom = new Set([...custom].filter(name => names.includes(name)));
    if (names.length !== rows.size || names.some((name, i) => name !== [...rows.keys()][i])) {
      rows = new Map(names.map(name => {
        const label = element('label', '');
        const input = element('input', '');
        input.type = 'checkbox';
        input.addEventListener('change', () => {
          const next = new Set(selected());
          if (input.checked) next.add(name); else next.delete(name);
          custom = next;
          refresh();
        });
        label.append(input, element('span', name));
        return [name, { label, input }];
      }));
      choices.replaceChildren(...[...rows.values()].map(row => row.label));
    }
    const namesSelected = selected();
    for (const [name, { input }] of rows) {
      input.checked = namesSelected.includes(name);
      input.disabled = blocked;
    }
    all.disabled = blocked || !names.length || namesSelected.length === names.length;
    only.disabled = blocked || !current() || custom == null;
    get('benchmark-selection-count').textContent = namesSelected.length + '/' + names.length;
    return namesSelected;
  }
  return { render, selected };
}

const batchLabels = { pending: 'В очереди', running: 'Выполняется', finished: 'Завершён', failed: 'Ошибка', stopped: 'Остановлен', skipped: 'Пропущен' };
function renderBenchmarkBatch(batch, run) {
  const panel = get('benchmark-batch');
  panel.hidden = !batch;
  if (!batch) return;
  const entries = batch.entries ?? [];
  const finished = entries.filter(entry => !['pending', 'running'].includes(entry.state)).length;
  const completed = entries.filter(entry => entry.state === 'finished').length;
  const progress = get('benchmark-batch-progress');
  progress.textContent = batch.active
    ? (run.benchmark_stop_requested ? 'Останавливаем очередь · ' : 'Модель ') + (batch.current + 1) + '/' + entries.length +
      ' · ' + (benchmarkStages[run.benchmark_stage] ?? 'Подготовка') + (run.benchmark_trial ? ' · ' + run.benchmark_trial[0] + '/' + run.benchmark_trial[1] : '')
    : 'Очередь завершена · ' + completed + '/' + entries.length + ' замеров';
  const meter = get('benchmark-batch-meter');
  meter.max = Math.max(1, entries.length);
  meter.value = finished;
  get('benchmark-batch-entries').replaceChildren(...entries.map(entry => {
    const row = element('li', '');
    row.dataset.state = entry.state;
    const name = element('span', entry.model);
    const status = element('span', batchLabels[entry.state] ?? entry.state);
    row.append(name, status);
    if (entry.error) {
      const error = element('small', entry.error);
      row.append(error);
    }
    return row;
  }));
}

function createRoleSettings(session) {
  const form = get('model-roles-form');
  const fields = [...form.querySelectorAll('select')];
  const button = get('save-model-roles');
  const feedback = get('model-roles-feedback');
  let saved;
  let draft;
  let busy = false;
  let online = false;
  let optionsKey;

  function render() {
    const metrics = session.metrics;
    const live = metrics?.inference_models ?? [];
    const ollama = modelCatalogNames(metrics?.installed_models, metrics?.cached_ollama_models) ?? [];
    const strata = modelCatalogNames(metrics?.rustingstrata_catalog_online ? live.filter(name => name.startsWith('rustingstrata::')) : null, metrics?.cached_rustingstrata_models) ?? [];
    const installed = [...new Set([...ollama, ...strata, ...live])];
    const label = name => providerModelLabel(name, metrics?.inference_model_labels);
    const key = JSON.stringify([installed.map(name => [name, label(name)]), draft]);
    if (key !== optionsKey) {
      optionsKey = key;
      for (const field of fields) {
        const value = draft?.[field.name];
        const options = [new Option('Авто', ''), ...installed.map(name => new Option(label(name), name))];
        if (value && !installed.includes(value)) options.push(new Option(label(value), value));
        field.replaceChildren(...options);
        field.value = value ?? '';
      }
    }
    for (const field of fields) field.disabled = !online || busy || !draft;
    button.disabled = !online || busy || !draft || fields.every(field => draft[field.name] === saved[field.name]);
  }

  async function refresh() {
    if (busy) return;
    busy = true;
    render();
    try {
      const response = await fetch('/model/intelligence');
      if (!response.ok) throw new Error();
      saved = await response.json();
      draft = { ...saved };
      feedback.textContent = '';
    } catch {
      feedback.textContent = 'Не удалось загрузить уровни интеллекта моделей.';
    } finally {
      busy = false;
      render();
    }
  }

  for (const field of fields) {
    field.addEventListener('change', () => {
      draft[field.name] = field.value || null;
      feedback.textContent = '';
      render();
    });
  }

  form.addEventListener('submit', async event => {
    event.preventDefault();
    if (button.disabled) return;
    busy = true;
    render();
    try {
      const response = await fetch('/model/intelligence', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(draft),
      });
      if (!response.ok) throw new Error(await response.text());
      saved = await response.json();
      draft = { ...saved };
      feedback.textContent = 'Уровни сохранены.';
    } catch (error) {
      feedback.textContent = error.message || 'Не удалось сохранить уровни интеллекта моделей.';
    } finally {
      busy = false;
      render();
    }
  });

  return {
    update() {
      const connected = session.online && !session.closed;
      const reconnected = connected && !online;
      online = connected;
      if (reconnected) refresh();
      else render();
    },
  };
}
