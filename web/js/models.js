import { renderMarkdown } from './markdown.js';
import { benchmarkStages, renderBenchmark } from './benchmark-results.js';
import { createContextSettings } from './context-settings.js';
import { modelResponseError, postModel, sameModelName } from './model-api.js';
import { createModelList } from './model-list.js';
import { duration, element, get, memoryAmount, oneDecimal, whole, modelCatalogNames, providerModelLabel, importedModelLabel } from './ui.js';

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
    ollamaStartControls.hidden = mode() === 'rustingstrata' || window.location.hostname !== '127.0.0.1' || ollamaOnline || session.closed;
    ollamaStart.disabled = startingOllama || !session.online;
    ollamaStart.textContent = startingOllama ? 'Ollama запускается…' : 'Запустить Ollama';
    if (ollamaOnline) ollamaStartError.hidden = true;
    const blocked = isBlocked();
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
    const delegated = name != null &&
      Object.values(session.run?.delegations ?? {}).some(task => task.model === name);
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
    } else if (delegated) {
      mode = 'running';
      label = 'Обработка запроса';
    } else if (isStrataModel(name) ? !session.metrics?.rustingstrata_catalog_online || !session.metrics?.rustingstrata_residency : models == null) {
      mode = 'unknown';
      label = session.metrics ? 'Нет связи' : 'Проверяем…';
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
  let saved;
  let draft;
  let busy = false;
  let online = false;
  let optionsKey;
  let modeLoaded = false;
  const mode = () => catalogSelector.value;
  const rolesPath = () => '/model/intelligence?mode=' + encodeURIComponent(mode());
  function applyMode(value) {
    if (value !== mode()) {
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
      saved = await response.json();
      draft = { ...saved };
      onSaved();
      feedback.textContent = '';
    } catch {
      feedback.textContent = 'Не удалось загрузить уровни интеллекта моделей.';
      get('model-roles').open = true;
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
        saved = await roles.json();
        draft = { ...saved };
        onSaved();
        feedback.textContent = '';
      } catch (error) {
        feedback.textContent = error.message || 'Не удалось переключить профиль.';
        get('model-roles').open = true;
      } finally {
        busy = false;
        render();
      }
    });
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
      const response = await fetch(rolesPath(), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(draft),
      });
      if (!response.ok) throw new Error(await response.text());
      saved = await response.json();
      draft = { ...saved };
      onSaved();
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

function createResourceSettings(session, displayedModel, onChanged) {
  const panel=get('resource-settings'), form=get('resource-settings-form'), feedback=get('resource-feedback');
  const vram=get('resource-vram'), ram=get('resource-ram'), hybrid=get('resource-hybrid');
  const collect=get('resource-collect'), apply=get('resource-apply'), fields=[vram,ram,hybrid,collect,apply];
  const save=get('resource-save'), reload=get('resource-reload'), exportAll=get('resource-export'), resetAll=get('resource-reset');
  const runtimeDialog=get('benchmark-details-dialog'), runtimeTab=document.querySelector('[data-benchmark-tab="runtime"]');
  const runtimeRefresh=get('runtime-refresh'), runtimeExport=get('runtime-export'), runtimeReset=get('runtime-reset');
  const runtimeStatus=get('runtime-status'), results=get('runtime-results'), summary=get('runtime-summary'), observations=get('runtime-observations');
  let saved, loading=false, saving=false, blocked=true, online=false, runtimeTicket=0;
  const draft=()=>({vram_percent:Number(vram.value),ram_percent:Number(ram.value),hybrid:hybrid.checked,
    collect_runtime:collect.checked,apply_runtime:apply.checked});
  const mem=value=>Number.isFinite(value)?memoryAmount(value):'—';
  const maximum=(values)=>values.filter(Number.isFinite).reduce((max,value)=>max==null?value:Math.max(max,value),null);
  function render() {
    const values=draft();
    get('resource-vram-value').textContent=values.vram_percent+'%';
    get('resource-ram-value').textContent=values.ram_percent+'%';
    const gpus=session.metrics?.gpus??[];
    get('resource-vram-capacity').textContent=gpus.filter(g=>g.vram?.total).map(g=>g.name+': '+mem(Math.floor(g.vram.total*values.vram_percent/100))+' из '+mem(g.vram.total)).join(' · ');
    const memory=session.metrics?.ram;
    get('resource-ram-capacity').textContent=memory?.total?'До '+mem(Math.floor(memory.total*values.ram_percent/100))+' из '+mem(memory.total)+' (до резерва ОС)':'';
    const disabled=!online||blocked||loading||saving||!saved;
    for(const field of fields)field.disabled=disabled;
    const dirty = Boolean(saved && JSON.stringify(values)!==JSON.stringify(saved));
    save.disabled=disabled||!dirty;
    get('resource-settings-summary').textContent = dirty ? 'Есть изменения' :
      saved ? 'VRAM '+saved.vram_percent+'% · RAM '+saved.ram_percent+'%' : '—';
    reload.disabled=!online||loading||saving;
    exportAll.disabled=!online;
    resetAll.disabled=!online||blocked||saving;
    runtimeRefresh.disabled=!online||!displayedModel();
    runtimeExport.disabled=!online||!displayedModel();
    runtimeReset.disabled=!online||blocked||!displayedModel();
  }
  function applySaved(data) {
    saved=data;
    vram.value=String(data.vram_percent);ram.value=String(data.ram_percent);
    hybrid.checked=data.hybrid;collect.checked=data.collect_runtime;apply.checked=data.apply_runtime;
  }
  async function load() {
    if(loading||saving||!online)return;
    loading=true;render();
    try {
      const response=await fetch('/model/resources');
      if(!response.ok)throw Error('HTTP '+response.status);
      applySaved(await response.json());feedback.textContent='';
    }catch(error){feedback.textContent='Не удалось загрузить настройки. '+error.message;panel.open=true;}
    finally{loading=false;render();}
  }
  for(const field of fields)field.addEventListener('input',render);
  panel.addEventListener('toggle',()=>{if(panel.open&&!saved)load();});
  reload.addEventListener('click',load);
  form.addEventListener('submit',async event=>{
    event.preventDefault();if(save.disabled)return;
    saving=true;render();
    try{
      const response=await fetch('/model/resources',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(draft())});
      if(!response.ok)throw Error(await response.text()||'HTTP '+response.status);
      applySaved(await response.json());feedback.textContent='Настройки сохранены.';onChanged();
    }catch(error){feedback.textContent=error.message;}
    finally{saving=false;render();}
  });
  const qualityStatus=get('quality-status'),qualitySummary=get('quality-summary'),qualityCategories=get('quality-categories'),qualityRecent=get('quality-recent');
  const categoryLabels={mechanical:'Механические правки',implementation:'Реализация',bug_fix:'Исправление ошибок',refactor:'Рефакторинг',review:'Ревью',other:'Другое'};
  const complexityLabels={trivial:'Тривиальная',simple:'Простая',moderate:'Средняя',complex:'Сложная',unknown:'Не указана'};
  const verdictLabels={accepted:'Принято',needs_changes:'Нужны правки',rejected:'Отклонено',not_comparable:'Не оценивается'};
  const fraction=(n,d)=>d?whole.format(n??0)+' / '+whole.format(d)+' ('+oneDecimal.format(100*(n??0)/d)+'%)':'—';
  function renderQuality(data,model){
    qualitySummary.replaceChildren();qualityCategories.replaceChildren();qualityRecent.replaceChildren();
    const s=data.models?.[model];
    qualityStatus.textContent=s?'Наблюдения по сохранённому тегу модели; сложность задаётся при делегировании. Время — от начала задачи до принятия локальным ревью, включая ожидание и доработки.':'Пока нет записанных задач.';
    if(!s)return;
    for(const [title,value] of [
      ['Задач в выборке',s.tasks],
      ['Первое локальное ревью',fraction(s.first_review_accepted,s.reviewed)],
      ['Принято сразу, без перезапуска',fraction(s.accepted_without_root_retry,s.reviewed)],
      ['Принято после правок',s.accepted_after_changes],
      ['Остались замечания',s.review_changes_unresolved],
      ['Без валидного ревью',s.technical_or_unconfirmed],
      ['Несопоставимые задачи',s.excluded_from_review_quality],
      ['Доработки завершены',s.correction_completed+' / '+s.correction_steps],
      ['Смена исполнителя',s.changed_executor],
      ['Среднее до принятия',s.accepted_time_samples?duration(s.accepted_time_total_ms/s.accepted_time_samples):'—'],
      ['Оценка оркестратора',fraction(s.orchestrator_accepted,s.orchestrator_rated)],
      ['Оценка пользователя',fraction(s.user_accepted,s.user_rated)],
      ['Проверки оркестратора (отчёт)',s.orchestrator_checks_passed+' пройдено / '+s.orchestrator_checks_failed+' не пройдено'],
      ['Проверки пользователя (отчёт)',s.user_checks_passed+' пройдено / '+s.user_checks_failed+' не пройдено']
    ]){
      const node=element('div','');node.className='benchmark-overview-card';
      node.append(element('span',title),element('strong',String(value)));qualitySummary.append(node);
    }
    const statuses={completed:'Завершено',failed:'Ошибка',oom_reported:'OOM (по сообщению)',cancelled:'Отмена',interrupted:'Прервано',context_full:'Переполнение контекста',output_limit:'Лимит вывода',blocked:'Заблокировано',other:'Другое'};
    const counts=Object.entries(s.root_attempt_outcomes??s.root_outcomes??{}).map(([k,n])=>(statuses[k]??k)+': '+n);
    if(counts.length)qualityStatus.textContent+=' Попытки исполнителя: '+counts.join(' · ')+'.';
    if(s.review_runs_without_verdict)qualityStatus.textContent+=' Ревью без валидного вердикта: '+s.review_runs_without_verdict+'.';
    for(const row of data.by_category??[]){
      const p=row.summary,tr=element('tr','');
      tr.append(element('th',(categoryLabels[row.category]??row.category)+' / '+(complexityLabels[row.complexity]??row.complexity)),
        element('td',String(p.tasks)),element('td',fraction(p.first_review_accepted,p.reviewed)),
        element('td',String(p.accepted_after_changes)),element('td',String(p.review_changes_unresolved)),element('td',String(p.technical_or_unconfirmed)+(p.excluded_from_review_quality?' · исключено: '+p.excluded_from_review_quality:'')));
      qualityCategories.append(tr);
    }
    for(const row of data.recent??[]){
      const node=element('div','');node.className='runtime-observation';
      node.append(element('strong','Проект #'+row.project_id+' · задача #'+row.root_id+' · '+(categoryLabels[row.classification?.category]??'Другое')),
        element('small',(statuses[row.status]??row.status)+' · '+new Date(row.started_at_ms).toLocaleString('ru-RU')+' · попыток: '+row.root_attempts),
        element('small','Первое / последнее ревью: '+(verdictLabels[row.first_review]??'—')+' / '+(verdictLabels[row.latest_review]??'—')+' · фиксов: '+row.correction_steps),
        element('small','Ревьюеры: '+(row.reviewers?.join(', ')||'—')+' · исполнители правок: '+(row.fix_models?.join(', ')||'—')),
        element('small','Оркестратор: '+(verdictLabels[row.orchestrator?.verdict]??'—')+' · пользователь: '+(verdictLabels[row.user?.verdict]??'—')));
      for(const [name,feedback] of [['Оркестратор',row.orchestrator],['Пользователь',row.user]]){
        if(feedback?.checks)node.append(element('small',name+' · проверки: '+feedback.checks+(feedback.check_evidence?' · '+feedback.check_evidence:'')));
      }
      if(row.status==='completed'){
        const checkDetails=element('details','');
        const check=element('select','');check.setAttribute('aria-label','Результат фактических проверок');
        const checkLabels={'':'Не указывать',passed:'Пройдены',failed:'Не пройдены',not_run:'Не запускались'};
        for(const [value,label] of Object.entries(checkLabels)){const option=element('option',label);option.value=value;check.append(option);}
        check.value=row.user?.checks??'';
        const evidence=element('input','');evidence.type='text';evidence.maxLength=500;evidence.placeholder='Какая проверка и результат (без секретов)';
        evidence.value=row.user?.check_evidence??'';
        const toggleEvidence=()=>{evidence.hidden=!['passed','failed'].includes(check.value);};
        check.addEventListener('change',toggleEvidence);toggleEvidence();
        checkDetails.append(element('summary','Указать результаты проверок (необязательно)'),check,evidence);node.append(checkDetails);
        const actions=element('div','');actions.className='model-actions';
        for(const [verdict,label] of Object.entries(verdictLabels)){
          const button=element('button',label);button.type='button';button.className='unload';
          button.setAttribute('aria-pressed',String(row.user?.verdict===verdict));
          if(verdict==='not_comparable')button.title='Исключить из статистики качества, например при изменении требований или недостоверной оценке. История выполнения сохранится.';
          button.addEventListener('click',async()=>{
            const checks=check.value||null,check_evidence=evidence.hidden?null:evidence.value.trim();
            if(['passed','failed'].includes(checks)&&!check_evidence){qualityStatus.textContent='Укажите фактически выполненную проверку и результат.';evidence.focus();return;}
            if(!window.confirm('Записать вашу оценку результата задачи #'+row.root_id+': '+label+'?'))return;
            for(const b of actions.querySelectorAll('button'))b.disabled=true;
            try{
              const response=await fetch('/model/delegation-quality/feedback',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({project_id:row.project_id,root_id:row.root_id,verdict,checks,check_evidence})});
              if(!response.ok)throw Error(await response.text()||'HTTP '+response.status);
              if(model===displayedModel())readRuntime();
            }catch(error){qualityStatus.textContent=error.message;for(const b of actions.querySelectorAll('button'))b.disabled=false;}
          });
          actions.append(button);
        }
        node.append(actions);
      }
      qualityRecent.append(node);
    }
  }
  async function readQuality(model,ticket){
    qualityStatus.textContent='Загружаем оценки…';
    qualitySummary.replaceChildren();qualityCategories.replaceChildren();qualityRecent.replaceChildren();
    try{
      const response=await fetch('/model/delegation-quality?model='+encodeURIComponent(model));
      if(!response.ok)throw Error('HTTP '+response.status);
      const data=await response.json();
      if(ticket===runtimeTicket&&model===displayedModel())renderQuality(data,model);
    }catch(error){if(ticket===runtimeTicket)qualityStatus.textContent='Не удалось загрузить оценки: '+error.message;}
  }
  function renderRuntime(data) {
    results.replaceChildren();observations.replaceChildren();summary.replaceChildren();
    const runs=data.reduce((n,p)=>n+p.runs,0), success=data.reduce((n,p)=>n+p.successful,0), oom=data.reduce((n,p)=>n+p.oom,0);
    const attributable=data.reduce((n,p)=>n+p.observations.filter(o=>o.runner_gpu_bytes!=null&&o.observed_context_tokens===p.key.context_tokens&&!p.key.concurrent).length,0);
    for(const [title,value] of [['Задач',runs],['Завершено без ошибки',runs?(100*success/runs).toFixed(1)+'%':'—'],['OOM',oom],['Наблюдений раннера',attributable]]) {
      const node=element('div','');node.className='benchmark-overview-card';
      node.append(element('span',title),element('strong',String(value)));summary.append(node);
    }
    const sorted=[...data].sort((a,b)=>a.key.context_tokens-b.key.context_tokens||b.last_seen-a.last_seen);
    for(const p of sorted) {
      const k=p.key, recent=p.observations??[];
      const measured=recent.filter(o=>Number.isFinite(o.effective_output_tokens_per_second));
      const rate=measured.length?(measured.reduce((n,o)=>n+o.effective_output_tokens_per_second,0)/measured.length).toFixed(1):'—';
      const tr=element('tr','');
      const config=element('th',whole.format(k.context_tokens));config.scope='row';
      config.append(element('small',(k.concurrent?'Параллельно':'Одиночный')+' · '+(k.code_mode?'Code ON':'Code OFF')+' · thinking '+(k.thinking??'auto')+' · '+(k.identity?.slice(0,8)??'identity неизвестна')));
      tr.append(config,element('td',p.runs+' / '+p.successful),element('td',String(p.oom)),
        element('td',mem(maximum(recent.map(o=>o.runner_gpu_bytes)))+' / '+mem(maximum(recent.map(o=>o.runner_ram_bytes)))),
        element('td',mem(maximum(recent.map(o=>o.system_gpu_peak_bytes)))+' / '+mem(maximum(recent.map(o=>o.system_ram_peak_bytes)))),
        element('td',rate));
      results.append(tr);
    }
    const recent=data.flatMap(p=>(p.observations??[]).map(o=>({o,k:p.key}))).sort((a,b)=>b.o.at-a.o.at).slice(0,20);
    const statusLabels={completed:'Завершено',failed:'Ошибка',cancelled:'Остановлено',oom_reported:'Ошибка памяти (по ответу движка)'};
    for(const {o,k} of recent){
      const node=element('div','');node.className='runtime-observation';
      node.append(element('strong',statusLabels[o.status]??o.status),element('span',whole.format(k.context_tokens)+' · '+new Date(o.at*1000).toLocaleString('ru-RU')),
        element('small','Время: '+duration(o.elapsed_ms)+' · сэмплов: '+o.samples+' · вход пик: '+(o.peak_input_tokens??'—')+' · выход: '+(o.output_tokens??'—')),
        element('small','Бюджет на старте VRAM / RAM: '+mem(o.start_gpu_budget)+' / '+mem(o.start_ram_budget)));
      observations.append(node);
    }
    runtimeStatus.textContent=data.length?'Сохранено до 20 наблюдений на конфигурацию. Неизвестные значения не подменяются нулями.':'Пока нет завершённых задач для этой модели.';
  }
  function runtimeForecastMessage(message) {
    const row=element('tr',''), cell=element('td',message);
    cell.colSpan=3;row.append(cell);return row;
  }
  async function readRuntime() {
    const model=displayedModel(), ticket=++runtimeTicket;
    if(!model){renderRuntime([]);renderQuality({},model);return;}
    void readQuality(model,ticket);
    runtimeStatus.textContent='Загружаем статистику…';
    get('runtime-forecast').replaceChildren();
    try{
      const response=await fetch('/model/runtime-profiles?model='+encodeURIComponent(model));
      if(!response.ok)throw Error('HTTP '+response.status);
      const data=await response.json();
      if(ticket!==runtimeTicket||model!==displayedModel())return;
      renderRuntime(data);
      try {
        const response=await fetch('/model/context/estimate?model='+encodeURIComponent(model));
        if(!response.ok)throw Error('HTTP '+response.status);
        const estimate=await response.json();
        if(ticket!==runtimeTicket||model!==displayedModel())return;
        const forecast=get('runtime-forecast');
        forecast.replaceChildren();
        const candidates=Object.entries(estimate.memory_by_context??{}).filter(([,p])=>p.source==='measured');
        if (!candidates.length) {
          const message = estimate.auto_context_source === 'pinned'
            ? 'Auto использует закреплённый контекст: ' + whole.format(estimate.auto_context_tokens) + ' токенов. Прогноз новой загрузки недоступен.'
            : 'Нет доступного прогноза по совместимым измерениям.' + (estimate.auto_context_reason ? ' ' + estimate.auto_context_reason : '');
          forecast.append(runtimeForecastMessage(message));
        }
        for(const [tokens,p] of candidates.sort((a,b)=>Number(a[0])-Number(b[0]))) {
          const selected=Number(tokens)===estimate.auto_context_tokens;
          const decision=selected?'Выбран Auto':p.runtime_rejected?'Недавняя ошибка памяти':p.speed_approved===false?'Скорость не одобрена':
            p.vram_shortfall_bytes>0?'Не хватает VRAM':p.ram_shortfall_bytes>0?'Не хватает RAM':'Не выбран (контекст, лимиты или профиль)';
          const row=element('tr','');
          const label=element('td',decision+(p.runtime_adjusted?' · учтена статистика':''));
          row.append(element('th',whole.format(Number(tokens))),element('td',mem(p.total_bytes_excluding_unknown_kv)+' / '+mem(p.required_ram_bytes)),label);
          forecast.append(row);
        }
      } catch {
        if(ticket===runtimeTicket)get('runtime-forecast').replaceChildren(runtimeForecastMessage('Прогноз недоступен.'));
      }
    }catch(error){if(ticket===runtimeTicket){runtimeStatus.textContent='Не удалось загрузить статистику. '+error.message;}}
  }
  async function download(model) {
    try{
      const response=await fetch('/model/runtime-profiles'+(model?'?model='+encodeURIComponent(model):''));
      if(!response.ok)throw Error('HTTP '+response.status);
      const profiles=await response.json();
      const qualityResponse=await fetch('/model/delegation-quality'+(model?'?model='+encodeURIComponent(model):''));
      if(!qualityResponse.ok)throw Error('HTTP '+qualityResponse.status);
      const blob=new Blob([JSON.stringify({runtime_profiles:profiles,delegation_quality:await qualityResponse.json()},null,2)],{type:'application/json'});
      const url=URL.createObjectURL(blob), link=document.createElement('a');
      link.href=url;link.download=model?'lyra-runtime-model.json':'lyra-runtime-profiles.json';link.click();URL.revokeObjectURL(url);
    }catch(error){(model?runtimeStatus:feedback).textContent=error.message;}
  }
  async function reset(model) {
    if(!window.confirm(model?'Очистить статистику ресурсов и качества этой модели?':'Очистить всю накопленную статистику ресурсов и качества?'))return;
    try{
      const response=await fetch('/model/runtime-profiles/reset',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({model:model??null})});
      if(!response.ok)throw Error(await response.text()||'HTTP '+response.status);
      feedback.textContent='Статистика очищена.';onChanged();
      if(runtimeDialog.open)readRuntime();
    }catch(error){(model?runtimeStatus:feedback).textContent=error.message;}
  }
  exportAll.addEventListener('click',()=>download(null));
  resetAll.addEventListener('click',()=>reset(null));
  runtimeRefresh.addEventListener('click',readRuntime);
  runtimeExport.addEventListener('click',()=>download(displayedModel()));
  runtimeReset.addEventListener('click',()=>reset(displayedModel()));
  runtimeTab.addEventListener('click',readRuntime);
  get('benchmark-details-open').addEventListener('click',()=>{if(runtimeTab.getAttribute('aria-pressed')==='true')readRuntime();});
  return {
    update(isBlocked){
      blocked=isBlocked;
      const next=session.online&&!session.closed;
      if(next&&!online){online=next;load();}else online=next;
      render();
    },
    refreshVisible(changed){
      if(changed){runtimeTicket++;results.replaceChildren();summary.replaceChildren();observations.replaceChildren();get('runtime-forecast').replaceChildren();qualitySummary.replaceChildren();qualityCategories.replaceChildren();qualityRecent.replaceChildren();qualityStatus.textContent='';runtimeStatus.textContent='';}
      if(runtimeDialog.open&&runtimeTab.getAttribute('aria-pressed')==='true')readRuntime();
    },
  };
}
