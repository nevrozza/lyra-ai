import { useModelDraft } from '../state/model-drafts';
import {confirmAction} from '../components/confirm';
import { actionRequest, isRs, modelPrefix, sameModel } from '../api/model-paths';
import { canControlModels, ownerControls } from '../api/global';
import type { Metrics } from '../api/types';
import type { ModelActivity } from '../state/model-activity';
import { useEstimate, useModelMutation, useModelRecord, type StrataLoadOptions } from '../state/model-data';
import { QueryState } from '../components/QueryState';
import { Switch } from '../components/Switch';
import { usePanelCollapse } from '../components/PanelCollapse';

const presets = [2048, 4096, 8192, 16384, 32768, 65536, 131072];
const mem = (n?: number) => n == null ? '—' : (n / 2 ** 30).toFixed(2) + ' GiB';
export function modelBusy(run?: ModelActivity) {
  return !run || run.closed || Boolean(run.model_action || run.benchmark_running || run.delegated_model || Object.keys(run.delegations).length);
}
export function loadedModel(name: string, data: Metrics) {
  if (isRs(name)) {
    const rs = data.rustingstrata_residency;
    return rs?.model === name ? { context_length: rs.context_tokens, pinned: rs.pinned, size_vram: undefined } : undefined;
  }
  const model = data.models?.find(item => sameModel(name, item.name));
  return model ? { ...model, pinned: Date.parse(model.expires_at ?? '') - Date.now() > 100 * 365 * 86400_000 } : undefined;
}
export function modelLive(name: string, data: Metrics) {
  return isRs(name) ? data.rustingstrata_catalog_online && data.inference_models.includes(name) : Boolean(data.installed_models?.includes(name));
}
export function ModelDetails({ name, data, run }: { name: string; data: Metrics; run?: ModelActivity }) {
  const record = useModelRecord(name);
  const action = useModelMutation();
  const {draft,patch}=useModelDraft(name);
  const {context,alias,editingName=false,strataOptions}=draft;
  const contextDisclosure=usePanelCollapse('model-context',!isRs(name)),contextOpen=!contextDisclosure.collapsed;
  const setContext=(context:number|null|undefined)=>patch({context});
  const setAlias=(alias:string|undefined)=>patch({alias});
  const setEditingName=(editingName:boolean)=>patch({editingName});
  const estimate = useEstimate(name, contextOpen);
  const rs = isRs(name), residency = data.rustingstrata_residency;
  const loaded = loadedModel(name, data);
  const busy = modelBusy(run) || action.pending;
  const installed = modelLive(name, data);
  const blocked = !canControlModels() || busy || !installed;
  const engineBlocked = rs ? !residency || residency.loading || residency.busy > 0 : data.models == null;
  const otherPinned = rs && residency?.pinned && residency.model !== name;
  const saved = record.data;
  const savedOptions = saved?.strata_load_options ?? {};
  const options = strataOptions ?? savedOptions;
  const optionsDirty = rs && (Object.keys(options).length !== Object.keys(savedOptions).length || (Object.keys(options) as (keyof StrataLoadOptions)[]).some(key=>options[key]!==savedOptions[key]));
  const tokens = context === undefined ? saved?.context_tokens ?? null : context;
  const values = [null,...[...new Set([...presets,...(tokens?[tokens]:[]),...(saved?.context_tokens?[saved.context_tokens]:[])])].sort((a,b)=>a-b)];
  const contextLabel=(value:number|null)=>value==null?'Авто'+(estimate.data?.auto_context_tokens?' · '+estimate.data.auto_context_tokens.toLocaleString('ru-RU'):''):value.toLocaleString('ru-RU')+' токенов';
  const memory = optionsDirty ? undefined : tokens == null ? estimate.data?.auto_memory : estimate.data?.memory_by_context?.[tokens];
  const aliasValue = Object.hasOwn(data.model_aliases ?? {}, name) ? data.model_aliases![name] : '';
  async function control(kind: 'load' | 'unload' | 'pin' | 'unpin') {
    if (kind === 'unload' && rs && !await confirmAction('Выгрузка перезапустит RustingStrata и освободит все его модели. Продолжить?')) return;
    const request = actionRequest(name, kind);
    await action.perform(request.path, request.body, name);
  }
  async function saveContext() {
    const body = { context_tokens: tokens, ...(rs ? { model: name, ...(optionsDirty ? {load_options:options} : {}) } : {}) };
    if ((await action.perform(modelPrefix(name) + '/context', body, name)).ok) patch({context:undefined,strataOptions:undefined});
  }
  async function calibrate() {
    if (!await confirmAction('Запустить нативную калибровку RustingStrata? MTP и чанк этой модели будут сброшены на калиброванные значения после успешного завершения. Прежние замеры Auto потребуют повторного бенчмарка.')) return;
    await action.perform('/model/rustingstrata/action',{model:name,action:'calibrate'},name);
  }
  const running=run?.operation_model===name&&run.model_action;
  const calibrating=running==='calibrate';
  const calibrationBlocked=blocked||engineBlocked||Boolean(residency?.pinned)||Boolean(residency?.model&&residency.model!==name)||optionsDirty||tokens!==(saved?.context_tokens??null)||Boolean(savedOptions.draft_model)||Number(savedOptions.parallel??1)>1||!saved;
  const observedCalibration=residency?.model===name?residency:undefined;
  const state=calibrating||running==='load'||running==='pin'||(rs&&residency?.model===name&&residency.loading)?'loading':loaded?'resident':installed?'idle':'unknown';
  const display=data.inference_model_labels?.[name]||name.replace(/^rustingstrata::/,'');
  const dirty=editingName||context!==undefined||optionsDirty;
  async function saveName(value:string){
    if((await action.perform('/model/display-name',{model:name,display_name:value.trim()},name)).ok){setAlias(undefined);setEditingName(false);}
  }
  return <section id="selected-model" className="react-model-detail compute-selected-model">
    <div className="model-name-row"><strong className="model-name">{display}</strong>{dirty&&<span className="secondary lyra-draft-label">Черновик</span>}<button type="button" className="unload" disabled={!canControlModels()||action.pending} onClick={()=>{setAlias(aliasValue);setEditingName(true);}} aria-label="Редактировать имя модели" title="Редактировать имя модели"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true"><path d="m14 5 5 5M4 20l5-1L20 8l-5-5L4 14z"/></svg> Имя</button></div>
    {editingName&&<form className="compute-alias-form react-editor-body" onSubmit={event=>{event.preventDefault();void saveName(alias??'');}}>
      <label>Отображаемое имя<input autoFocus type="text" maxLength={80} value={alias??aliasValue} onChange={event=>setAlias(event.target.value)}/></label>
      <small className="secondary">{name.replace(/^rustingstrata::/,'')}</small>
      <div className="description-actions"><button type="submit" className="unload" disabled={!canControlModels()||action.pending||alias===aliasValue}>Сохранить</button><button type="button" className="unload" disabled={!canControlModels()||action.pending||!aliasValue} onClick={()=>void saveName('')}>Сбросить</button><button type="button" className="unload" onClick={()=>{setAlias(undefined);setEditingName(false);}}>Отмена</button></div>
    </form>}
    <QueryState data={saved} pending={record.isPending} error={record.error}>
      {loaded&&<dl className="facts"><div><dt>Контекст</dt><dd>{loaded.context_length??'—'}</dd></div><div><dt>{rs?'VRAM раннера':'VRAM раннера по Ollama'}</dt><dd>{mem(loaded.size_vram)}</dd></div></dl>}
      {saved&&<><details className="context-settings-details lyra-persistent-details" open={contextOpen} onToggle={event=>{if(event.currentTarget.open!==contextOpen)contextDisclosure.setCollapsed(!event.currentTarget.open);}}>
        <summary><span>Размер контекста</span><span className="context-summary-value" data-unavailable={saved.context_tokens==null&&!!estimate.data?.auto_context_reason&&!estimate.data?.auto_context_tokens}>{saved.context_tokens==null&&estimate.data?.auto_context_reason&&!estimate.data.auto_context_tokens?'Авто недоступен':contextLabel(saved.context_tokens??null)}</span></summary>
        <form className="context-settings" onSubmit={event=>{event.preventDefault();void saveContext();}}>
          <label htmlFor="compute-context-size">Размер контекста</label><output htmlFor="compute-context-size">{contextLabel(tokens)}</output>
          <input id="compute-context-size" type="range" min={0} max={values.length-1} step={1} value={values.indexOf(tokens)} aria-valuetext={contextLabel(tokens)} disabled={blocked} onChange={event=>setContext(values[Number(event.target.value)])}/>
          <p className="secondary">{tokens==null?estimate.data?.auto_context_reason??'Окно уточняется при запуске.':'Размер применяется при следующей загрузке.'}{memory&&' · '+(memory.source==='measured'?'Замер':'Оценка')+' ≈ '+mem(memory.total_bytes_excluding_unknown_kv)+' VRAM / '+mem(memory.required_ram_bytes)+' RAM'+(!memory.kv_included?' · без KV-кэша':'')}</p>
          {memory&&(memory.runtime_rejected||(memory.vram_shortfall_bytes??0)>0||(memory.ram_shortfall_bytes??0)>0)&&<p className="memory-warning">Выбранное окно может не поместиться в доступную память.</p>}
          {rs&&<StrataModelOptions value={options} disabled={blocked||Boolean(residency?.pinned)} onChange={value=>patch({strataOptions:value})}/>}
           {optionsDirty&&<p className="memory-warning">После изменения параметров загрузки предыдущие замеры памяти могут стать неактуальны. Если Auto недоступен, запусти бенчмарк или выбери контекст вручную.</p>}
           {rs?<div className="description-actions" style={{gridColumn:'1 / -1'}}>
             <button type="button" className="unload" disabled={blocked||(!optionsDirty&&tokens===(saved.context_tokens??null))} onClick={()=>patch({context:undefined,strataOptions:undefined})}>Отмена</button>
             <button type="submit" className="unload" disabled={blocked||(optionsDirty&&Boolean(residency?.pinned))||(!optionsDirty&&tokens===(saved.context_tokens??null))}>Сохранить</button>
           </div>:<button type="submit" className="unload" disabled={blocked||tokens===(saved.context_tokens??null)}>Применить</button>}
        </form>
      </details><div className="model-code-mode-setting">
        <span className="secondary">Code Mode настраивается глобально в Lyra Client → Агенты. Модель сама решает, использовать ли инструмент.</span>
      </div></>}
    </QueryState>
    {rs&&ownerControls()&&<section className="model-memory">
      <div className="model-memory-heading"><h3>Калибровка RustingStrata</h3><span className="secondary" role="status">{calibrating?'Калибровка выполняется…':observedCalibration?.calibrated===true?'Калибровка найдена':observedCalibration?.calibrated===false?'Не откалибрована':'Статус после загрузки'}</span></div>
      {observedCalibration?.backend&&<dl className="facts"><div><dt>Фактический GPU-бэкенд</dt><dd>{observedCalibration.backend.toUpperCase()}</dd></div>{observedCalibration.calibrated===true&&<><div><dt>Активный чанк</dt><dd>{observedCalibration.calibration_chunk??'—'}</dd></div><div><dt>Активный MTP</dt><dd>{observedCalibration.calibration_mtp??'—'}</dd></div></>}</dl>}
      <p className="secondary">Движок подбирает параметры под сохранённый контекст и KV. Пока выполняется калибровка, другие задачи Compute недоступны. После калибровки повтори бенчмарк для Auto.</p>
      {(savedOptions.mtp!==undefined||savedOptions.chunk!==undefined)&&<p className="memory-warning">Ручные MTP и чанк будут сброшены после успешной калибровки.</p>}
      {Boolean(savedOptions.draft_model)||Number(savedOptions.parallel??1)>1?<p className="memory-warning">Для калибровки отключи внешнюю draft-модель и оставь один слот.</p>:null}
      <div className="model-memory-actions"><button type="button" className="unload" disabled={calibrationBlocked} onClick={()=>void calibrate()}>{calibrating?'Калибровка…':observedCalibration?.calibrated===true?'Калибровать повторно':'Калибровать модель'}</button></div>
    </section>}
    <section className="model-memory"><div className="model-memory-heading"><h3>Память модели</h3><span className="model-memory-status secondary"><span className="model-dot" data-state={state} aria-hidden="true"/>{calibrating?'Калибруется':state==='loading'?'Загружается':loaded?'В памяти':installed?'Не загружена':'Нет связи'}</span></div>
      <Switch label="Держать в памяти" checked={Boolean(loaded?.pinned)} disabled={blocked||engineBlocked||Boolean(otherPinned)} onChange={value=>void control(value?'pin':'unpin')}/>
      <div className="model-memory-actions">{(['load','unload'] as const).map(kind=><button key={kind} className={'unload memory-'+kind+((kind==='load'&&!loaded)||(kind==='unload'&&loaded)?' memory-primary':'')} type="button" disabled={blocked||engineBlocked||(kind==='load'?Boolean(otherPinned)||Boolean(loaded):!loaded||(rs&&!residency?.supports_unload))} onClick={()=>void control(kind)}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="4" y="13" width="16" height="7" rx="2"/><path d={kind==='load'?'M12 3v10m-4-4 4 4 4-4M7 17h1':'M12 13V3m-4 4 4-4 4 4M7 17h1'}/></svg><span>{kind==='load'?'Загрузить':'Выгрузить'}</span></button>)}</div>
      {rs&&<p className="secondary">Выгрузка перезапускает RustingStrata и освобождает память всех его моделей.</p>}
    </section>
    {run?.operation_model===name&&run.model_error&&<p className="settings-feedback" data-error="true">{run.model_error}</p>}
    {action.error&&<p className="settings-feedback" data-error="true" role="alert">{action.error}</p>}
  </section>;
}

const strataNumberFields = [
  {key:'cache_ram', label:'Кэш диалогов в RAM, МиБ', min:0, max:1048576, hint:'0 — без кэша'},
  {key:'vram_margin', label:'Резерв VRAM, МиБ', min:0, max:1048576, hint:'Свободная память видеокарты'},
  {key:'mtp', label:'MTP · токенов за шаг', min:0, max:8, hint:'0 — отключить'},
  {key:'chunk', label:'Чанк prefill, токенов', min:0, max:1048576, hint:'Размер блока обработки промпта'},
  {key:'threads', label:'Потоки CPU', min:1, max:1024, hint:'Число потоков для экспертов этой модели · RS 1.6+'},
  {key:'parallel', label:'Параллельные слоты RS', min:1, max:255, hint:'Не изменяет очередь Lyra'},
  {key:'auto_unload', label:'Автовыгрузка, секунд', min:0, max:31536000, hint:'0 — никогда; несовместимо с удержанием'}
] as const;
function StrataModelOptions({value,disabled,onChange}:{value:StrataLoadOptions;disabled:boolean;onChange:(value:StrataLoadOptions)=>void}) {
  const count=Object.keys(value).length;
  function set(key:keyof StrataLoadOptions,next:string|number|undefined){
    const changed={...value};
    if(next===undefined||next==='')delete changed[key];else changed[key]=next;
    onChange(changed);
  }
  const conflict=Number(value.parallel??1)>1&&(Number(value.mtp??0)>0||Boolean(value.draft_model));
  const partialHost=typeof value.kv_host==='string'&&/^\d+$/.test(value.kv_host);
  return <details className="rs-model-options strata-disclosure">
    <summary><span>Дополнительно</span><span className="secondary strata-disclosure-value">{count?count+' переопределено':'По умолчанию RS'}</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
    <div className="rs-model-options-body">
      <p className="secondary">Параметры только этой модели. Пустое поле оставляет настройку сервера RustingStrata. Изменения применяются при следующей загрузке.</p>
      <div className="rs-option-row">
        <label htmlFor="rs-opt-kv">Формат KV-кэша<small>Точность и объём памяти</small></label>
        <select id="rs-opt-kv" disabled={disabled} value={value.kv??''} onChange={e=>set('kv',e.target.value)}>
          <option value="">По умолчанию</option>{['f16','q8','q4','q2','turbo4','turbo4-3','turbo4-2','turbo3','turbo2','turbo3-2'].map(kv=><option key={kv} value={kv}>{kv}</option>)}
        </select>
      </div>
      <div className="rs-option-row">
        <label htmlFor="rs-opt-kv-host">Размещение KV-кэша<small>Активный KV, не кэш диалогов · CUDA/HIP · RS 1.7+</small></label>
        <select id="rs-opt-kv-host" disabled={disabled} value={partialHost?'partial':value.kv_host??''} onChange={e=>set('kv_host',e.target.value==='partial'?'0':e.target.value)}>
          <option value="">По умолчанию RS</option><option value="off">В видеопамяти (VRAM)</option><option value="all">В оперативной памяти (RAM)</option><option value="partial">Частично в RAM</option>
        </select>
      </div>
      {partialHost&&<div className="rs-option-row">
        <label htmlFor="rs-opt-kv-host-block">KV в RAM с блока<small>0 — все слои, номера блоков с нуля</small></label>
        <input id="rs-opt-kv-host-block" type="number" min={0} max={4294967295} step={1} disabled={disabled} value={value.kv_host} onChange={e=>set('kv_host',e.target.value||'0')}/>
      </div>}
      {strataNumberFields.map(({key,label,min,max,hint})=><div key={key} className="rs-option-row">
        <label htmlFor={'rs-opt-'+key}>{label}<small>{hint}</small></label>
        <input id={'rs-opt-'+key} type="number" disabled={disabled} min={min} max={max} step={1} placeholder="По умолчанию" value={value[key]??''} onChange={e=>set(key,e.target.value===''?undefined:Number(e.target.value))}/>
      </div>)}
      <div className="rs-option-row">
        <label htmlFor="rs-opt-device">GPU<small>Индексы через запятую, например 0,1</small></label>
        <input id="rs-opt-device" type="text" disabled={disabled} value={value.device??''} placeholder="По умолчанию" maxLength={128} pattern="[0-9]+( *, *[0-9]+)*" onChange={e=>set('device',e.target.value)}/>
      </div>
      <div className="rs-option-row">
        <label htmlFor="rs-opt-draft">Внешняя draft-модель<small>DFlash / DFlash2 / совместимая модель · локальный файл или папка</small></label>
        <input id="rs-opt-draft" type="text" disabled={disabled} value={value.draft_model??''} placeholder="По умолчанию · встроенный MTP" onChange={e=>set('draft_model',e.target.value)}/>
      </div>
      <p className="secondary">Перенос KV в RAM и внешняя draft-модель меняют параметры запуска RS. Lyra перезапустит движок при следующей загрузке, только если это необходимо. Для DFlash нужен совместимый checkpoint; MTP задаёт глубину спекуляции.</p>
      {conflict&&<p className="settings-feedback" data-error="true" role="alert">MTP и внешнюю draft-модель нельзя использовать с несколькими слотами RS.</p>}
      <div className="rs-option-footer"><small className="secondary">Thinking управляется из Lyra Client для каждого запроса.</small><button type="button" className="unload" disabled={disabled||!count} onClick={()=>onChange({})}>Сбросить</button></div>
    </div>
  </details>;
}
