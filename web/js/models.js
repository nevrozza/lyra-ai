import { requestJson } from './api.js';
import { renderMarkdown } from './markdown.js';
import { benchmarkStages, renderBenchmark } from './benchmark-results.js';
import { createContextSettings } from './context-settings.js';
import { createResourceSettings } from './resource-settings.js';
import { modelResponseError, postModel, sameModelName } from './model-api.js';
import { createModelList } from './model-list.js';
import { duration, element, get, memoryAmount, whole, modelCatalogNames, providerModelLabel, importedModelLabel } from './ui.js';

const farFuture = 100 * 365 * 24 * 60 * 60 * 1000;

export function createModels(session, { requestMetrics }) {
  // Model-local edits must not re-render unrelated chat/settings panels.
  const refreshControls = renderControls;
  const catalogSelector = get('model-catalog');
  const mode = () => catalogSelector.value;
  const engineFor = name => isStrataModel(name) ? 'rustingstrata' : 'ollama';
  const strata = () => engineFor(displayedModel()) === 'rustingstrata' || (!displayedModel() && mode() === 'rustingstrata');
  const providerName = () => strata() ? 'RustingStrata' : 'Ollama';
  const isStrataModel = name => name?.startsWith('rustingstrata::');
  const labelFor = name => importedModelLabel(name, session.metrics?.inference_model_labels) ?? (isStrataModel(name) ? name.slice('rustingstrata::'.length) : name);
  const benchmarkPath = () => strata() ? '/model/rustingstrata/benchmark' : '/model/benchmark';
  const analysisPath = () => mode() === 'both' ? '/model/benchmark/both' : mode() === 'rustingstrata' ? '/model/rustingstrata/benchmark' : '/model/benchmark';
  const profileLabel = () => mode() === 'both' ? 'Ollama + RS' : mode() === 'rustingstrata' ? 'RustingStrata' : 'Ollama';
  const strataPost = (path, payload) => postModel('/model/rustingstrata/' + path, session.run?.model, payload);
  const errorFor = async (response, model) => isStrataModel(model)
    ? (await response.text() || modelResponseError(response, 'RustingStrata')) : modelResponseError(response);
  let localModels;
  const resources = createResourceSettings(session, () => displayedModel(), () => {
    settings.readEstimate(displayedModel(), false);
    requestMetrics();
  });
  const switchButtons = [...get('model-catalog-switch').querySelectorAll('button')];
  const ollamaStart = get('ollama-start');
  const ollamaStartControls = get('ollama-start-controls');
  const ollamaStartError = get('ollama-start-error');
  const ollamaStop = get('ollama-stop');
  const ollamaEngineStatus = get('ollama-engine-status');
  const startup = createEngineStartupSettings();
  let ollamaPending = null;
  async function changeOllama(action) {
    if (ollamaPending || (action === 'start' ? ollamaStart.disabled : ollamaStop.disabled)) return;
    ollamaPending = action;
    ollamaStartError.hidden = true;
    refreshControls();
    try {
      const response = await fetch('/model/ollama/' + action, { method: 'POST' });
      if (!response.ok) throw new Error((await response.text()) || `Ошибка HTTP ${response.status}`);
    } catch (failure) {
      ollamaStartError.textContent = failure.message;
      ollamaStartError.hidden = false;
    } finally {
      ollamaPending = null;
      requestMetrics();
      refreshControls();
    }
  }
  ollamaStart.addEventListener('click', () => changeOllama('start'));
  ollamaStop.addEventListener('click', () => changeOllama('stop'));
  const pinModel = get('pin-model');
  const piCheckStatus = get('pi-check-status');
  const unloadModel = get('unload-model');
  const loadModel = get('load-model');
  const benchmarkStop = get('benchmark-stop');
  const profileRun = get('benchmark-profile-run');
  const quickRun = get('benchmark-quick-run');
  const codeModeComparison = get('benchmark-code-mode');
  const batchPicker = createBenchmarkPicker(() => displayedModel(), refreshControls, catalogNames, labelFor, mode, name => engineLive(engineFor(name))?.includes(name) === true);
  const description = get('model-description');
  const descriptionForm = get('model-description-form');
  const editDescription = get('edit-description');
  const cancelDescription = get('cancel-description');
  const saveDescription = get('save-description');
  let modelSubmitting;
  let actionRequestPending = false;
  let modelRequestError = '';
  const inspectedModels = new Map();
  let observedModel;
  let observedProvider;
  let benchmarkRecord;
  let benchmarkRead = 0;
  const editAlias = get('edit-model-alias');
  const aliasForm = get('model-alias-form');
  const aliasInput = get('model-alias');
  const aliasOriginal = get('model-alias-original');
  const aliasError = get('model-alias-error');
  const aliasSave = get('save-model-alias');
  const aliasReset = get('reset-model-alias');
  const aliasCancel = get('cancel-model-alias');
  let aliasEditing;
  let aliasSaving = false;
  const savedAlias = model => session.metrics?.model_aliases?.[model] ?? '';

  function closeAlias() {
    aliasEditing = undefined;
    aliasForm.hidden = true;
    aliasError.hidden = true;
  }

  editAlias.addEventListener('click', () => {
    if (editAlias.disabled) return;
    aliasEditing = displayedModel();
    aliasInput.value = savedAlias(aliasEditing);
    aliasOriginal.textContent = aliasEditing;
    aliasError.hidden = true;
    refreshControls();
    aliasInput.focus();
    aliasInput.select();
  });
  aliasCancel.addEventListener('click', () => { closeAlias(); refreshControls(); editAlias.focus(); });
  aliasInput.addEventListener('input', refreshControls);
  aliasForm.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !aliasSaving) { event.preventDefault(); aliasCancel.click(); }
  });
  async function writeAlias(value) {
    const model = aliasEditing;
    if (!model || aliasSaving || !session.online || session.closed) return;
    aliasSaving = true;
    aliasError.hidden = true;
    refreshControls();
    try {
      const response = await fetch('/model/display-name', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ model, display_name: value }),
      });
      if (!response.ok) throw new Error(modelResponseError(response, providerName()));
      if (aliasEditing === model) closeAlias();
      requestMetrics();
    } catch (error) {
      if (aliasEditing === model) {
        aliasError.textContent = error.message;
        aliasError.hidden = false;
      }
    } finally {
      aliasSaving = false;
      refreshControls();
    }
  }
  aliasForm.addEventListener('submit', event => {
    event.preventDefault();
    if (!aliasSave.disabled) void writeAlias(aliasInput.value);
  });
  aliasReset.addEventListener('click', () => { if (!aliasReset.disabled) void writeAlias(''); });

  let descriptionSaving = false;
  let descriptionEditing = false;
  let descriptionEditId = 0;
  let stopSubmitting = false;
  const analysisText=get('benchmark-analysis-text'),analysisStatus=get('benchmark-analysis-status'),analysisSave=get('benchmark-analysis-save');
  const analysisDialog = get('benchmark-analysis-dialog');
  const analysisOpen = get('benchmark-analysis-open');
  const analysisClose = get('benchmark-analysis-close');
  const analysisPreview = get('benchmark-analysis-preview');
  const analysisEditTab = get('benchmark-analysis-edit-tab');
  const analysisPreviewTab = get('benchmark-analysis-preview-tab');
  let previewingAnalysis = false;
  const analysisStates = new Map();
  const analysisState = () => {
    const key = catalogSelector.value;
    if (!analysisStates.has(key)) analysisStates.set(key, { text: '', dirty: false, loading: false, ticket: 0, status: 'Загружаем…' });
    return analysisStates.get(key);
  };
  const scenarioRun=get('benchmark-scenario-run');
  function switchAnalysisTab(preview) {
    previewingAnalysis = preview;
    analysisText.hidden = preview;
    analysisPreview.hidden = !preview;
    analysisEditTab.setAttribute('aria-pressed', String(!preview));
    analysisPreviewTab.setAttribute('aria-pressed', String(preview));
    if (preview) analysisPreview.replaceChildren(renderMarkdown(analysisText.value || 'Анализ пока отсутствует.'));
    else analysisPreview.replaceChildren();
  }
  function showAnalysis() {
    const state = analysisState();
    if (analysisText.value !== state.text) analysisText.value = state.text;
    analysisStatus.textContent = state.status;
    get('benchmark-analysis-provider').textContent = profileLabel();
    if (previewingAnalysis && analysisDialog.open) switchAnalysisTab(true);
  }
  function switchAnalysis() {
    showAnalysis();
    if (analysisDialog.open && !analysisState().loading) readAnalysis();
  }
  async function readAnalysis(adoptRevision = false) {
    const state = analysisState(), path = analysisPath() + '/analysis';
    if (state.loading) return;
    const ticket = ++state.ticket;
    state.loading = true;
    refreshControls();
    try {
      const response = await fetch(path);
      if (!response.ok) throw Error(await response.text() || 'Не удалось прочитать анализ.');
      const data = await response.json();
      if (ticket !== state.ticket) return;
      state.record = data;
      if (!state.dirty) {
        state.text = data.markdown ?? '';
        state.revision = data.revision ?? data.current_revision;
      }
      if (adoptRevision) { state.revision = data.current_revision; state.dirty = true; }
      state.status = state.revision !== data.current_revision ? 'Анализ устарел: результаты изменились. Проверь анализ и актуализируй версию.' : 'Анализ относится к текущим результатам.';
    } catch (error) { if (ticket === state.ticket) state.status = String(error.message ?? error); }
    finally {
      if (ticket === state.ticket) { state.loading = false; if (state === analysisState()) { showAnalysis(); refreshControls(); } }
    }
  }
  analysisText.addEventListener('input', () => {
    const state = analysisState(); state.dirty = true; state.text = analysisText.value; refreshControls();
  });
  analysisOpen.addEventListener('click', () => {
    if (analysisOpen.disabled) return;
    switchAnalysisTab(false);
    showAnalysis();
    analysisDialog.showModal();
    readAnalysis();
  });
  analysisClose.addEventListener('click', () => analysisDialog.close());
  analysisEditTab.addEventListener('click', () => switchAnalysisTab(false));
  analysisPreviewTab.addEventListener('click', () => switchAnalysisTab(true));
  analysisDialog.addEventListener('close', () => switchAnalysisTab(false));
  get('benchmark-analysis-refresh').addEventListener('click', () => readAnalysis(true));
  analysisSave.addEventListener('click', async () => {
    if (analysisSave.disabled) return;
    const state = analysisState(), path = analysisPath() + '/analysis';
    const ticket = ++state.ticket;
    state.loading = true; refreshControls();
    try {
      const response = await fetch(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ markdown: state.text, revision: state.revision }) });
      if (!response.ok) throw Error(response.status === 409 ? 'Результаты изменились. Проверь анализ и актуализируй версию.' : await response.text());
      if (ticket !== state.ticket) return;
      state.dirty = false;
      state.status = 'Анализ сохранён.';
      if (state === analysisState()) {
        state.loading = false;
        await readAnalysis();
      }
    } catch (error) { if (ticket === state.ticket) state.status = String(error.message ?? error); }
    finally { if (ticket === state.ticket) { state.loading = false; if (state === analysisState()) { showAnalysis(); refreshControls(); } } }
  });
  for (const [id,path,filename] of [
    ['benchmark-export-ollama','/model/benchmark/export','lyra-benchmarks.json'],
    ['benchmark-export-rs','/model/rustingstrata/benchmark/export','lyra-benchmarks-rustingstrata.json'],
  ]) get(id).addEventListener('click', async () => {
    const state = analysisState();
    try {
      const response = await fetch(path);
      if (!response.ok) throw Error(await response.text());
      const data = await response.json();
      const url = URL.createObjectURL(new Blob([JSON.stringify(data,null,2)],{type:'application/json'}));
      const link=document.createElement('a');link.href=url;link.download=filename;link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
    } catch(error) { state.status=String(error.message??error); if (state === analysisState()) showAnalysis(); }
  });
  scenarioRun.addEventListener('click',()=>{
    if(!scenarioRun.disabled)changeModel('benchmark-profile','/model/benchmark/scenarios',{scenarios:[get('benchmark-scenario').value]});
  });

  const roleSettings = createRoleSettings(session, () => renderList(session.metrics?.models), catalogSelector, switchButtons);
  const list = createModelList({ selectModel, statusFor: modelStatus, labelFor, rolesFor: name => roleSettings.rolesFor(name) });
  const settings = createContextSettings(session, {
    displayedModel, getRecord: () => benchmarkRecord, isMemoryChanging, refreshControls, requestMetrics,
  });

  function isMemoryChanging() {
    return Boolean(actionRequestPending || modelSubmitting || session.run?.model_action || session.run?.benchmark_running ||
      session.run?.delegated_model);
  }

  function isBlocked() {
    return session.closed || !session.run || !session.online ||
      actionRequestPending || modelSubmitting != null || session.run.model_action != null || session.run.benchmark_running ||
      session.run.delegated_model != null || settings.saving;
  }

  function renderControls() {
    const ollamaOnline = Array.isArray(session.metrics?.installed_models);
    const local = window.location.hostname === '127.0.0.1';
    const managed = session.metrics?.ollama_managed === true;
    const stopped = session.metrics?.ollama_confirmed_stopped === true;
    const blocked = isBlocked();
    ollamaStartControls.hidden = mode() !== 'ollama' || !local || session.closed;
    ollamaEngineStatus.textContent = ollamaPending === 'stop' ? 'Движок останавливается…' :
      ollamaPending === 'start' ? 'Движок запускается…' : ollamaOnline ?
        (managed ? 'Движок запущен' : 'Запущен вне Lyra') : managed ?
        'Запускается / API недоступен' : stopped ? 'Движок остановлен' : 'Статус недоступен';
    ollamaStart.hidden = ollamaOnline || managed || ollamaPending === 'stop';
    ollamaStop.hidden = !managed && !ollamaOnline && ollamaPending !== 'stop';
    ollamaStart.disabled = Boolean(ollamaPending || blocked || !stopped);
    ollamaStop.disabled = Boolean(ollamaPending || blocked || !managed);
    ollamaStop.title = managed ? '' : 'Останови внешний процесс Ollama самостоятельно.';
    ollamaStart.textContent = ollamaPending === 'start' ? 'Запускается…' : 'Запустить';
    ollamaStop.textContent = ollamaPending === 'stop' ? 'Останавливается…' : 'Остановить';
    startup.update(local && session.online && !session.closed);
    resources.update(blocked);
    const installed = liveCatalog()?.includes(observedModel);
    const resident = session.metrics?.rustingstrata_residency;
    const loaded = loadedModel(session.metrics?.models, observedModel);
    const engineBlocked = strata() ? !resident || resident.loading || resident.busy > 0 : session.metrics?.models == null;
    const otherPinned = strata() && resident?.pinned && resident.model !== observedModel;
    pinModel.disabled = Boolean(blocked || !installed || engineBlocked || otherPinned);
    loadModel.disabled = Boolean(pinModel.disabled || loaded);
    unloadModel.disabled = Boolean(blocked || !installed || engineBlocked || !loaded || (strata() && !resident?.supports_unload));
    unloadModel.title = strata() ? 'Перезапустит весь движок RustingStrata и выгрузит все его модели из памяти.' : '';
    const memoryView = modelStatus(observedModel, session.metrics?.models);
    const memoryStatus = get('model-memory-status');
    memoryStatus.querySelector('.model-dot').dataset.state = memoryView.mode;
    const memoryLabel = get('model-memory-label');
    if (memoryLabel.textContent !== memoryView.label) memoryLabel.textContent = memoryView.label;
    get('model-memory-note').hidden = !strata() || !loaded;
    loadModel.classList.toggle('memory-primary', !loaded);
    unloadModel.classList.toggle('memory-primary', Boolean(loaded));
    const benchmarkBlocked = blocked || !installed || engineBlocked;
    scenarioRun.disabled=benchmarkBlocked||benchmarkRecord?.code_mode_benchmark?.scenario!=='agent_suite_v4';
    scenarioRun.title = 'Повтор выбранного сценария при совместимой конфигурации модели';
    const analysis = analysisState();
    analysisSave.disabled=session.closed||!session.online||analysis.loading||!analysis.dirty||!analysis.record||analysis.revision!==analysis.record.current_revision;
    analysisOpen.disabled=session.closed||!session.online;
    analysisText.disabled=analysis.loading||session.closed;
    get('benchmark-analysis-refresh').disabled=analysis.loading||!session.online;
    get('benchmark-export-ollama').disabled=!session.online;
    get('benchmark-export-rs').disabled=!session.online;
    get('benchmark-export-ollama').hidden=mode()==='rustingstrata';
    get('benchmark-export-rs').hidden=mode()==='ollama';
    const batch = session.run?.benchmark_batch;
    const selected = batchPicker.render(blocked);
    const unavailable = selected.some(name => !engineLive(engineFor(name))?.includes(name));
    const unsafeOllama = session.metrics?.models == null ? !session.metrics?.ollama_confirmed_stopped : session.metrics.models.some(entry =>
      (!entry.context_profile && !selected.some(name => !isStrataModel(name) && sameModelName(entry.name, name))) ||
      Date.parse(entry.expires_at) - Date.now() > farFuture);
    const unsafeStrata = !resident ? !session.metrics?.rustingstrata_confirmed_stopped : Boolean(resident.pinned || resident.loading || resident.busy ||
      (resident.model && !selected.includes(resident.model)));
    const benchmarkReason = !session.online ? 'Нет связи с Lyra' : blocked ? 'Дождись завершения текущей операции' :
      !selected.length ? 'Выбери хотя бы одну модель' : unavailable ? 'Одна из выбранных моделей недоступна' :
      unsafeOllama || unsafeStrata ? 'Проверь оба движка: выгрузи закреплённые и посторонние модели' : '';
    profileRun.disabled = Boolean(benchmarkReason);
    quickRun.disabled = profileRun.disabled;
    profileRun.title = quickRun.title = benchmarkReason || 'Запустить замер выбранных моделей';
    const reasonNode = get('benchmark-block-reason');
    reasonNode.hidden = !profileRun.disabled || !benchmarkReason || Boolean(session.run?.benchmark_running);
    if (reasonNode.textContent !== benchmarkReason) reasonNode.textContent = benchmarkReason;
    loadModel.title = pinModel.disabled ? (otherPinned ? 'Другая модель закреплена' : benchmarkReason || 'Загрузка недоступна') : loaded ? 'Модель уже загружена' : 'Загрузить модель';
    const profiling = session.run?.benchmark_profile_running;
    // Keep the active stop control available even after switching engine tabs.
    benchmarkStop.hidden = !profiling;
    benchmarkStop.disabled = session.closed || !session.online || !profiling || stopSubmitting ||
      session.run?.benchmark_stop_requested || (!batch?.active && session.run?.benchmark_stage === 'saving');
    renderBenchmarkBatch(batch, session.run, labelFor);
    benchmarkStop.textContent = session.run?.benchmark_stop_requested || stopSubmitting ? 'Останавливаем…' : 'Остановить';
    const piCheck = benchmarkRecord?.pi_check;
    const checkingPi = profiling && session.run.operation_model === observedModel && session.run?.benchmark_stage === 'checking_pi';
    const piError = benchmarkRecord?.pi_check_error;
    const toolsUnsupported = /tools are not supported|tool calling is not supported/i.test(piError ?? '');
    const piTimeout = /превысила \d+ секунд/i.test(piError ?? '');
    piCheckStatus.hidden = !benchmarkRecord && !checkingPi;
    piCheckStatus.textContent = checkingPi ? 'Проверяем поддержку Pi…' :
      piCheck === true ? '✓ Поддержка Pi подтверждена' :
      toolsUnsupported ? '✕ Движок не поддерживает tools для этой модели' :
      piCheck === false ? '✕ Поддержка Pi не подтверждена' :
      piTimeout ? 'Проверка Pi: превышено время ожидания' :
      piError ? '✕ Не удалось проверить Pi' : 'Поддержка Pi не проверена';
    piCheckStatus.dataset.state = checkingPi ? 'pending' : piCheck === true ? 'passed' :
      piCheck === false || piError ? 'failed' : 'pending';
    piCheckStatus.title = checkingPi ? '' : piError ?? '';
    get('benchmark-pi-detail').textContent=piCheckStatus.textContent;
    get('benchmark-pi-detail').dataset.state=piCheckStatus.dataset.state;
    get('benchmark-pi-error').textContent=checkingPi?'':piError??'';
    const aliasKnown = (isStrataModel(observedModel)
      ? session.metrics?.cached_rustingstrata_models : session.metrics?.cached_ollama_models)?.includes(observedModel);
    const canAlias = Boolean(session.online && !session.closed && aliasKnown);
    editAlias.disabled = !canAlias || aliasSaving;
    editAlias.hidden = Boolean(aliasEditing);
    aliasForm.hidden = !aliasEditing;
    aliasInput.disabled = !canAlias || aliasSaving;
    aliasSave.disabled = aliasInput.disabled || aliasInput.value.trim() === savedAlias(aliasEditing);
    aliasReset.disabled = aliasInput.disabled || !savedAlias(aliasEditing);
    aliasCancel.disabled = aliasSaving;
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

  function engineLive(engine) {
    const metrics = session.metrics;
    if (engine === 'ollama') return metrics?.installed_models;
    if (!metrics) return undefined;
    return metrics.rustingstrata_catalog_online
      ? (metrics.inference_models ?? []).filter(isStrataModel) : null;
  }

  function engineNames(engine) {
    const metrics = session.metrics;
    return modelCatalogNames(engineLive(engine), engine === 'rustingstrata' ? (metrics?.cached_rustingstrata_models ?? localModels) : metrics?.cached_ollama_models);
  }

  function liveCatalog() {
    return engineLive(strata() ? 'rustingstrata' : 'ollama');
  }

  function catalogNames() {
    if (mode() !== 'both') return engineNames(mode());
    return [...(engineNames('ollama') ?? []), ...(engineNames('rustingstrata') ?? [])];
  }

  function listLive() {
    if (mode() !== 'both') return engineLive(mode());
    const live = [engineLive('ollama'), engineLive('rustingstrata')];
    if (live.some(Array.isArray)) return live.flatMap(names => names ?? []);
    return live.some(names => names === undefined) ? undefined : null;
  }

  function listSections() {
    return mode() === 'both' ? ['ollama', 'rustingstrata'].map(engine => ({
      title: engine === 'ollama' ? 'Ollama' : 'RustingStrata',
      names: engineNames(engine) ?? [],
      live: engineLive(engine),
    })) : undefined;
  }

  function renderList(models) {
    list.render(catalogNames(), models, observedModel, listLive(), profileLabel(), listSections());
  }

  function displayedModel() {
    const names = catalogNames() ?? [];
    const inspected = inspectedModels.get(catalogSelector.value);
    if (names.includes(inspected)) return inspected;
    return names.includes(session.run?.model) ? session.run.model : names[0];
  }

  pinModel.addEventListener('change', () => {
    const pinned = pinModel.checked;
    changeModel(pinned ? 'pin' : 'unpin', '/model/pin', { pinned });
  });

  loadModel.addEventListener('click', () => { if (!loadModel.disabled) changeModel('load', '/model/load'); });
  unloadModel.addEventListener('click', () => { if (!unloadModel.disabled) changeModel('unload', '/model/unload'); });
  catalogSelector.addEventListener('change', () => {
    for (const button of switchButtons) button.setAttribute('aria-pressed', String(button.dataset.provider === catalogSelector.value));
    modelRequestError = '';
    switchAnalysis();
    renderModel(session.metrics?.models);
  });
  profileRun.addEventListener('click', () => {
    if (profileRun.disabled) return;
    changeModel('benchmark-profile', '/model/benchmark/ordered', { models: batchPicker.selected(), quick: false });
  });
  quickRun.addEventListener('click', () => {
    if (quickRun.disabled) return;
    changeModel('benchmark-profile', '/model/benchmark/ordered', { models: batchPicker.selected(), quick: true });
  });
  benchmarkStop.addEventListener('click', async () => {
    if (benchmarkStop.disabled) return;
    const model = session.run?.operation_model;
    const batch = session.run?.benchmark_batch?.active;
    stopSubmitting = true;
    modelRequestError = '';
    refreshControls();
    try {
      const response = batch ? await postModel('/model/benchmark/ordered/stop', session.run?.model)
        : isStrataModel(model) ? await strataPost('benchmark/stop', { model })
        : await postModel('/model/benchmark/stop', session.run?.model, undefined, model);
      if (!response.ok) throw new Error(await errorFor(response, model));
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
      const response = isStrataModel(model) ? await strataPost('preferences', { model, description: text })
        : await postModel('/model/description', session.run?.model, { description: text }, model);
      if (!response.ok) throw new Error(await errorFor(response, model));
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
      closeAlias();
      codeModeComparison.open = false;
      benchmarkRecord = undefined;
      descriptionEditing = false;
      descriptionEditId++;
      description.value = '';
      settings.reset();
      renderBenchmark(benchmarkRecord, model ? 'Загружаем результаты…' : 'Выбери модель в разделе «Модели».', providerName());
      refreshControls();
    }
    if (!model) return;
    try {
      const response = await fetch(`${benchmarkPath()}?model=${encodeURIComponent(model)}`);
      if (!response.ok) throw new Error();
      const record = await response.json();
      if (request !== benchmarkRead || displayedModel() !== model) return;
      if (!descriptionEditing) description.value = record.description ?? '';
      settings.syncTokens(benchmarkRecord?.context_tokens, record.context_tokens);
      benchmarkRecord = record;
      settings.render();
      renderBenchmark(benchmarkRecord, undefined, providerName());
      refreshControls();
    } catch {
      if (request === benchmarkRead) {
        renderBenchmark(benchmarkRecord, 'Не удалось прочитать результаты.', providerName());
        refreshControls();
      }
    }
  }

  function selectModel(model) {
    inspectedModels.set(catalogSelector.value, model);
    modelRequestError = '';
    renderModel(session.metrics?.models);
  }

  async function changeModel(action, path, payload) {
    const model = displayedModel();
    if (!model || isBlocked()) return;
    actionRequestPending = true;
    modelSubmitting = { model, action };
    modelRequestError = '';
    renderModel(session.metrics?.models);
    try {
      const response = isStrataModel(model) && ['load', 'pin', 'unpin', 'unload'].includes(action)
        ? await strataPost('action', { model, action })
        : await postModel(path, session.run?.model, payload, model);
      if (!response.ok) throw new Error(path === '/model/benchmark/ordered' ? ((await response.text()) || modelResponseError(response)) : await errorFor(response, model));
      if (isStrataModel(model) && action === 'unload') {
        modelSubmitting = undefined;
        requestMetrics();
      }
    } catch (error) {
      modelSubmitting = undefined;
      settings.refreshMemoryWarning();
      if (displayedModel() === model) modelRequestError = error.message;
    } finally {
      actionRequestPending = false;
      renderModel(session.metrics?.models);
    }
  }

  function loadedModel(models, name) {
    if (isStrataModel(name)) {
      const resident = session.metrics?.rustingstrata_residency;
      return resident?.model === name ? { context_length: resident.context_tokens, pinned: resident.pinned } : undefined;
    }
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
    const delegations = name == null ? [] :
      Object.values(session.run?.delegations ?? {}).filter(task => task.model === name);
    const delegated = delegations.length > 0;
    const resident = session.metrics?.rustingstrata_residency;
    const loading = isModelLoading({ name, loaded, action, resident, delegations });
    const aiAction = delegated && !session.closed ? 'request' : session.run?.ai_model_actions?.[name];
    const expiry = Date.parse(loaded?.expires_at);
    const remaining = expiry - Date.now();
    // Ollama represents indefinite retention with a deadline centuries ahead.
    const pinned = Boolean(loaded && (isStrataModel(name) ? loaded.pinned : Number.isFinite(expiry) && expiry > 0 ? remaining > farFuture : isTaskModel && session.run?.pinned));
    let mode = 'idle';
    let label = 'Не загружена';
    if (session.closed) {
      label = 'Остановлена';
    } else if (benchmarking) {
      mode = 'running';
      label = 'Бенчмарк';
    } else if (waiting) {
      label = 'В очереди';
    } else if (loading) {
      mode = 'loading';
      label = 'Загружается';
    } else if (delegated) {
      mode = 'running';
      label = delegations.some(task => task.phase === 'generating') ? 'Обработка запроса' :
        delegations.some(task => task.phase === 'awaiting_first_token') ? 'Ожидает первый токен' : 'Подготовка запроса';
    } else if (isStrataModel(name) ? !session.metrics?.rustingstrata_catalog_online || !session.metrics?.rustingstrata_residency : models == null) {
      mode = 'unknown';
      label = session.metrics ? 'Нет связи' : 'Проверяем…';
    } else if (action === 'unload') {
      mode = 'loading';
      label = 'Выгружается';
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

    const model = displayedModel();
    const modelChanged = model !== observedModel || observedProvider !== catalogSelector.value;
    observedModel = model;
    observedProvider = catalogSelector.value;
    if (modelChanged || benchmarkUpdated) {
      readBenchmark(model, modelChanged);
      resources.refreshVisible(modelChanged);
    }
    if (benchmarkUpdated && analysisDialog.open && !analysisState().loading) readAnalysis();
    if (modelChanged || benchmarkUpdated) settings.readEstimate(model, modelChanged);
    renderList(models);
    const hasModel = Boolean(names?.includes(model));
    get('selected-model').hidden = !hasModel;
    get('model-name').textContent = labelFor(model) ?? '';
    get('model-name').title = model ?? '';
    get('benchmark-model').textContent = labelFor(model) ?? providerName();
    get('benchmark-model').title = model ?? '';
    get('benchmark-details-model').textContent = get('benchmark-model').textContent;
    settings.render();
    const { loaded, action, benchmarking, pinned } = modelStatus(model, models);
    const checkingPi = model === session.run?.operation_model && session.run?.benchmark_stage === 'checking_pi';
    const checkingCodeMode = model === session.run?.operation_model && ['code_mode_off', 'code_mode_on', 'long_context'].includes(session.run?.benchmark_stage);
    const activeBatch = session.run?.benchmark_batch?.active;
    profileRun.textContent = activeBatch ? (session.run.benchmark_stop_requested ? 'Остановка очереди…' : 'Бенчмарк ' + (session.run.benchmark_batch.current + 1) + '/' + session.run.benchmark_batch.entries.length) : benchmarking ?
      (session.run?.benchmark_stop_requested ? 'Остановка бенчмарка…' : checkingPi ?
        'Проверка Pi…' : checkingCodeMode ? benchmarkStages[session.run.benchmark_stage] + (session.run.benchmark_trial ? ' · ' + session.run.benchmark_trial[0] + '/' + session.run.benchmark_trial[1] : '…') : 'Бенчмарк выполняется…') : 'Полный';
    profileRun.title = strata() ? 'Последовательные холодные замеры контекста с перезапуском RustingStrata.' : 'Последовательные холодные замеры. Незакреплённые выбранные модели и профили Lyra будут выгружены.';
    quickRun.title = 'Фиксированный тест 4K, профиль контекста и проверка Pi';
    get('benchmark-selection-note').textContent = 'Цифры — порядок запуска. Сними выбор и выбери модель снова, чтобы переместить её в конец. Стрелки меняют порядок без отдельного списка. Оба движка проверяются и очищаются между моделями.';
    get('ollama').textContent = models === null ? 'Ollama недоступна' : 'Ollama';
    pinModel.checked = action === 'pin' || (action !== 'unpin' && pinned);
    const modelError = modelRequestError || (model === session.run?.operation_model ? session.run?.model_error : '');
    get('model-error').hidden = !modelError;
    get('model-error').textContent = modelError ?? '';
    get('model-details').hidden = !loaded;
    get('model-vram-label').textContent = strata() ? 'VRAM раннера' : 'VRAM раннера по Ollama';
    if (loaded) {
      get('context').textContent = loaded.context_length != null ? `${whole.format(loaded.context_length)} токенов` : '—';
      get('model-vram').textContent = loaded.size_vram != null ? memoryAmount(loaded.size_vram) : '—';
      get('model-vram').title = strata() ? 'RustingStrata не сообщает отдельный объём VRAM раннера.' : '';
    }
    refreshControls();
  }

  return {
    render: renderModel,
    setLocalModels(models) { localModels = models.map(model => 'rustingstrata::' + model.name); renderModel(session.metrics?.models); },
    updateControls: renderControls,
    isMemoryChanging,
    acceptRun(next) {
      if (!modelSubmitting) return;
      if (next?.model_action || next?.benchmark_running || next?.metrics_revision !== session.run?.metrics_revision || next?.closed) modelSubmitting = undefined;
    },
    showClosed() {
      get('context-memory-warning').hidden = true;
      renderList(session.metrics?.models);
    },
    tick() {
      list.refreshCountdown(catalogNames(), session.metrics?.models, observedModel, listLive(), profileLabel(), listSections());
    },
    refreshMemoryWarning: settings.refreshMemoryWarning,
    beginMemorySample: settings.beginSample,
    acceptMemorySample: settings.acceptSample,
  };
}


// Cold Ollama requests load on first inference, while RS prepares its
// runner before Pi starts. Keep warm requests and startup phases distinct.
export function isModelLoading({ name, loaded, action, resident, delegations = [] }) {
  const strata = name?.startsWith('rustingstrata::');
  return Boolean((!loaded && (action === 'pin' || action === 'load')) ||
    (strata && resident?.loading && resident.model === name) ||
    (!loaded && delegations.some(task => strata ?
      task.phase === 'preparing_provider' : task.phase === 'awaiting_first_token')));
}

function createEngineStartupSettings() {
  const panel = get('engine-startup-settings');
  const summary = get('engine-startup-summary');
  const feedback = get('engine-startup-feedback');
  const ollama = get('startup-ollama'), rs = get('startup-rs');
  let saved, online = false, pending = false;
  function render() {
    panel.hidden = !online;
    ollama.disabled = rs.disabled = !online || pending || !saved;
    if (saved && !pending) {
      ollama.checked = saved.ollama;
      rs.checked = saved.rustingstrata;
    }
    summary.textContent = saved ? [saved.ollama && 'Ollama', saved.rustingstrata && 'RS'].filter(Boolean).join(' + ') || 'Нет' : '—';
  }
  async function request(next) {
    if (pending || !online) return;
    pending = true; feedback.hidden = true; render();
    try {
      saved = await requestJson('/local/engine-startup', next);
    } catch (error) {
      feedback.textContent = error.message;
      feedback.hidden = false;
    } finally { pending = false; render(); }
  }
  const save = () => request({ ollama: ollama.checked, rustingstrata: rs.checked });
  ollama.addEventListener('change', save);
  rs.addEventListener('change', save);
  panel.addEventListener('toggle', () => { if (panel.open && !saved) request(); });
  return { update(next) {
    if (online === next) return;
    online = next;
    if (online) request();
    render();
  }};
}

// Keep selected models separate from the inspected model. Until the user
// customizes the picker, it follows the inspected model as before.
export function selectedBenchmarkModels(installed, current, custom) {
  return custom == null ? installed.filter(name => name === current) :
    [...new Set(custom)].filter(name => installed.includes(name));
}

export function moveBenchmarkModel(order, name, delta) {
  const next = [...order];
  const index = next.indexOf(name);
  if (index >= 0 && index + delta >= 0 && index + delta < next.length) {
    [next[index], next[index + delta]] = [next[index + delta], next[index]];
  }
  return next;
}

function createBenchmarkPicker(current, refresh, catalogNames, labelFor, profile, available) {
  const choices = get('benchmark-model-choices');
  const all = get('benchmark-select-all');
  const only = get('benchmark-select-current');
  const storageKey = 'lyra.benchmark-selection.v5';
  let selections = {};
  try {
    const stored = JSON.parse(localStorage.getItem(storageKey) ?? '{}');
    for (const mode of ['both', 'ollama', 'rustingstrata']) {
      if (Array.isArray(stored?.[mode])) selections[mode] = [...new Set(stored[mode].filter(name => typeof name === 'string'))];
    }
  } catch { /* selection is still usable in memory */ }
  const custom = () => selections[profile()] ?? null;
  const setCustom = value => {
    if (value == null) delete selections[profile()];
    else selections[profile()] = [...value];
    try { localStorage.setItem(storageKey, JSON.stringify(selections)); } catch {}
  };
  let rows = new Map(), structure;
  const installed = () => catalogNames() ?? [];
  const selected = () => selectedBenchmarkModels(installed(), current(), custom());
  all.addEventListener('click', () => { setCustom([...new Set([...selected(), ...installed().filter(available)])]); refresh(); });
  only.addEventListener('click', () => { setCustom(null); refresh(); });
  function render(blocked) {
    const names = installed();
    const key = JSON.stringify([profile(), names]);
    if (structure !== key) {
      structure = key;
      rows = new Map(names.map(name => {
        const row = element('div', '');
        row.className = 'benchmark-choice-row';
        const label = element('label', '');
        const input = element('input', '');
        input.type = 'checkbox';
        const number = element('span', '');
        number.className = 'benchmark-choice-number';
        number.setAttribute('aria-hidden', 'true');
        const text = element('span', labelFor(name));
        const up = element('button', '↑'), down = element('button', '↓');
        for (const [button, delta] of [[up, -1], [down, 1]]) {
          button.type = 'button';
          button.className = 'benchmark-order-button';
          button.setAttribute('aria-label', (delta < 0 ? 'Раньше: ' : 'Позже: ') + labelFor(name));
          button.addEventListener('click', () => { setCustom(moveBenchmarkModel(selected(), name, delta)); refresh(); });
        }
        input.addEventListener('change', () => {
          const next = selected().filter(item => item !== name);
          if (input.checked) next.push(name);
          setCustom(next);
          refresh();
        });
        label.append(input, number, text);
        row.append(label, up, down);
        return [name, { row, input, number, text, up, down }];
      }));
      if (profile() === 'both') {
        choices.replaceChildren(...['ollama', 'rustingstrata'].flatMap(engine => {
          const heading = element('div', engine === 'ollama' ? 'Ollama' : 'RustingStrata');
          heading.className = 'benchmark-choice-heading';
          return [heading, ...names.filter(name => name.startsWith('rustingstrata::') === (engine === 'rustingstrata')).map(name => rows.get(name).row)];
        }));
      } else {
        choices.replaceChildren(...[...rows.values()].map(row => row.row));
      }
    }
    const namesSelected = selected();
    for (const [name, { input, number, text, up, down }] of rows) {
      const index = namesSelected.indexOf(name);
      text.textContent = labelFor(name);
      number.textContent = index < 0 ? '' : String(index + 1);
      input.checked = index >= 0;
      input.disabled = blocked || (!input.checked && !available(name));
      up.hidden = down.hidden = index < 0;
      up.disabled = blocked || index <= 0;
      down.disabled = blocked || index < 0 || index === namesSelected.length - 1;
    }
    all.disabled = blocked || !names.some(name => available(name) && !namesSelected.includes(name));
    only.disabled = blocked || !current() || custom() == null;
    get('benchmark-selection-count').textContent = namesSelected.length + '/' + names.length;
    return namesSelected;
  }
  return { render, selected };
}

const batchLabels = { pending: 'В очереди', running: 'Выполняется', finished: 'Завершён', failed: 'Ошибка', stopped: 'Остановлен', skipped: 'Пропущен' };
function renderBenchmarkBatch(batch, run, labelFor) {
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
    const name = element('span', labelFor(entry.model));
    const status = element('span', batchLabels[entry.state] ?? entry.state);
    row.append(name, status);
    if (entry.error) {
      const error = element('small', entry.error);
      row.append(error);
    }
    return row;
  }));
}

function createRoleSettings(session, onSaved, catalogSelector, switchButtons) {
  const form = get('model-roles-form');
  const fields = [...form.querySelectorAll('select')];
  const button = get('save-model-roles');
  const feedback = get('model-roles-feedback');
  const rolesSummary = get('model-roles-summary');
  const routingError = get('model-routing-error');
  function routingMessage(text = '') {
    routingError.textContent = text;
    routingError.hidden = !text;
  }
  let saved;
  let draft;
  let busy = false;
  let online = false;
  let optionsKey;
  let modeLoaded = false;
  const roleDrafts = new Map();
  const mode = () => catalogSelector.value;
  function rememberDraft() {
    if (!saved || !draft) return;
    const changes = Object.fromEntries(fields.filter(field => draft[field.name] !== saved[field.name])
      .map(field => [field.name, draft[field.name]]));
    if (Object.keys(changes).length) roleDrafts.set(mode(), changes);
    else roleDrafts.delete(mode());
  }
  function acceptRoles(next) {
    saved = next;
    draft = { ...saved, ...roleDrafts.get(mode()) };
    rememberDraft();
    onSaved();
  }
  const rolesPath = () => '/model/intelligence?mode=' + encodeURIComponent(mode());
  function applyMode(value) {
    if (value !== mode()) {
      rememberDraft();
      saved = undefined;
      draft = undefined;
      optionsKey = undefined;
      catalogSelector.value = value;
      catalogSelector.dispatchEvent(new Event('change'));
    }
    for (const button of switchButtons) button.setAttribute('aria-pressed', String(button.dataset.provider === value));
  }

  function render() {
    const metrics = session.metrics;
    const live = metrics?.inference_models ?? [];
    const ollama = modelCatalogNames(metrics?.installed_models, metrics?.cached_ollama_models) ?? [];
    const strata = modelCatalogNames(metrics?.rustingstrata_catalog_online ? live.filter(name => name.startsWith('rustingstrata::')) : null, metrics?.cached_rustingstrata_models) ?? [];
    const installed = [...new Set([...ollama, ...strata, ...live])].filter(name =>
      mode() === 'both' || name.startsWith('rustingstrata::') === (mode() === 'rustingstrata'));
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
    for (const button of switchButtons) button.disabled = !online || busy || !modeLoaded;
    for (const field of fields) field.disabled = !online || busy || !draft;
    const dirty = Boolean(draft && saved && fields.some(field => draft[field.name] !== saved[field.name]));
    button.disabled = !online || busy || !draft || !dirty;
    const configured = saved ? fields.filter(field => saved[field.name]).length : null;
    get('model-roles-provider').textContent = mode() === 'both' ? 'Ollama + RS' : mode() === 'rustingstrata' ? 'RustingStrata' : 'Ollama';
    rolesSummary.textContent = dirty ? 'Есть изменения' : configured == null ? '—' :
      configured === 0 ? 'Авто' : configured + ' из ' + fields.length;
    rolesSummary.title = saved ? fields.map(field => field.name + ': ' + (saved[field.name] ? label(saved[field.name]) : 'Авто')).join('\n') : '';
  }

  async function refresh() {
    if (busy) return;
    busy = true;
    render();
    try {
      const profile = await fetch('/model/routing');
      if (!profile.ok) throw new Error('Не удалось загрузить профиль маршрутизации.');
      applyMode(await profile.json());
      modeLoaded = true;
      const response = await fetch(rolesPath());
      if (!response.ok) throw new Error();
      acceptRoles(await response.json());
      feedback.textContent = '';
      routingMessage();
    } catch {
      feedback.textContent = 'Не удалось загрузить уровни интеллекта моделей.';
      routingMessage(feedback.textContent);
    } finally {
      busy = false;
      render();
    }
  }

  for (const switchButton of switchButtons) {
    switchButton.addEventListener('click', async () => {
      if (switchButton.disabled || switchButton.dataset.provider === mode()) return;
      busy = true;
      render();
      try {
        const response = await fetch('/model/routing', {
          method: 'POST', headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ mode: switchButton.dataset.provider }),
        });
        if (!response.ok) throw new Error(await response.text());
        applyMode(await response.json());
        const roles = await fetch(rolesPath());
        if (!roles.ok) throw new Error('Не удалось загрузить уровни выбранного профиля.');
        acceptRoles(await roles.json());
        feedback.textContent = '';
        routingMessage();
      } catch (error) {
        feedback.textContent = error.message || 'Не удалось переключить профиль.';
        routingMessage(feedback.textContent);
      } finally {
        busy = false;
        render();
      }
    });
  }

  for (const field of fields) {
    field.addEventListener('change', () => {
      draft[field.name] = field.value || null;
      rememberDraft();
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
      const response = await fetch(rolesPath(), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(draft),
      });
      if (!response.ok) throw new Error(await response.text());
      const next = await response.json();
      roleDrafts.delete(mode());
      acceptRoles(next);
      feedback.textContent = 'Уровни сохранены.';
    } catch (error) {
      feedback.textContent = error.message || 'Не удалось сохранить уровни интеллекта моделей.';
    } finally {
      busy = false;
      render();
    }
  });

  return {
    rolesFor(name) {
      return ['low', 'medium', 'high'].filter(role => saved?.[role] === name).map(role => role[0].toUpperCase() + role.slice(1));
    },
    update() {
      const connected = session.online && !session.closed;
      const reconnected = connected && !online;
      online = connected;
      if (reconnected) refresh();
      else render();
    },
  };
}
