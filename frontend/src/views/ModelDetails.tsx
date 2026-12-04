import { useModelDraft } from '../state/model-drafts';
import {confirmAction} from '../components/confirm';
import { actionRequest, isRs, modelPrefix, sameModel } from '../api/model-paths';
import { canControlModels } from '../api/global';
import type { Metrics } from '../api/types';
import type { ModelActivity } from '../state/model-activity';
import { useEstimate, useModelMutation, useModelRecord } from '../state/model-data';
import { QueryState } from '../components/QueryState';
import { Switch } from '../components/Switch';
import { ThinkingControl } from '../components/ThinkingControl';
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
  const {context,description,alias,editingName=false,editingDescription=false}=draft;
  const contextDisclosure=usePanelCollapse('model-context',true),contextOpen=!contextDisclosure.collapsed;
  const setContext=(context:number|null|undefined)=>patch({context});
  const setDescription=(description:string|undefined)=>patch({description});
  const setAlias=(alias:string|undefined)=>patch({alias});
  const setEditingName=(editingName:boolean)=>patch({editingName});
  const setEditingDescription=(editingDescription:boolean)=>patch({editingDescription});
  const estimate = useEstimate(name, contextOpen);
  const rs = isRs(name), residency = data.rustingstrata_residency;
  const loaded = loadedModel(name, data);
  const busy = modelBusy(run) || action.pending;
  const installed = modelLive(name, data);
  const blocked = !canControlModels() || busy || !installed;
  const engineBlocked = rs ? !residency || residency.loading || residency.busy > 0 : data.models == null;
  const otherPinned = rs && residency?.pinned && residency.model !== name;
  const saved = record.data;
  const tokens = context === undefined ? saved?.context_tokens ?? null : context;
  const values = [null,...[...new Set([...presets,...(tokens?[tokens]:[]),...(saved?.context_tokens?[saved.context_tokens]:[])])].sort((a,b)=>a-b)];
  const contextLabel=(value:number|null)=>value==null?'Авто'+(estimate.data?.auto_context_tokens?' · '+estimate.data.auto_context_tokens.toLocaleString('ru-RU'):''):value.toLocaleString('ru-RU')+' токенов';
  const memory = tokens == null ? estimate.data?.auto_memory : estimate.data?.memory_by_context?.[tokens];
  const aliasValue = Object.hasOwn(data.model_aliases ?? {}, name) ? data.model_aliases![name] : '';
  async function control(kind: 'load' | 'unload' | 'pin' | 'unpin') {
    if (kind === 'unload' && rs && !await confirmAction('Выгрузка перезапустит RustingStrata и освободит все его модели. Продолжить?')) return;
    const request = actionRequest(name, kind);
    await action.perform(request.path, request.body, name);
  }
  async function saveContext() {
    const body = { context_tokens: tokens, ...(rs ? { model: name } : {}) };
    if ((await action.perform(modelPrefix(name) + '/context', body, name)).ok) setContext(undefined);
  }
  const running=run?.operation_model===name&&run.model_action;
  const state=running==='load'||running==='pin'||(rs&&residency?.model===name&&residency.loading)?'loading':loaded?'resident':installed?'idle':'unknown';
  const display=data.inference_model_labels?.[name]||name.replace(/^rustingstrata::/,'');
  const dirty=editingName||editingDescription||context!==undefined;
  async function saveName(value:string){
    if((await action.perform('/model/display-name',{model:name,display_name:value.trim()},name)).ok){setAlias(undefined);setEditingName(false);}
  }
  async function saveDescription(){
    if((await action.perform(rs?modelPrefix(name)+'/preferences':'/model/description',rs?{model:name,description}:{description},name)).ok){setDescription(undefined);setEditingDescription(false);}
  }
  return <section id="selected-model" className="react-model-detail compute-selected-model">
    <div className="model-name-row"><strong className="model-name">{display}</strong>{dirty&&<span className="secondary lyra-draft-label">Черновик</span>}<button type="button" className="unload" disabled={!canControlModels()||action.pending} onClick={()=>{setAlias(aliasValue);setEditingName(true);}} aria-label="Редактировать имя модели" title="Редактировать имя модели"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true"><path d="m14 5 5 5M4 20l5-1L20 8l-5-5L4 14z"/></svg> Имя</button></div>
    {editingName&&<form className="compute-alias-form react-editor-body" onSubmit={event=>{event.preventDefault();void saveName(alias??'');}}>
      <label>Отображаемое имя<input autoFocus type="text" maxLength={80} value={alias??aliasValue} onChange={event=>setAlias(event.target.value)}/></label>
      <small className="secondary">{name.replace(/^rustingstrata::/,'')}</small>
      <div className="description-actions"><button type="submit" className="unload" disabled={!canControlModels()||action.pending||alias===aliasValue}>Сохранить</button><button type="button" className="unload" disabled={!canControlModels()||action.pending||!aliasValue} onClick={()=>void saveName('')}>Сбросить</button><button type="button" className="unload" onClick={()=>{setAlias(undefined);setEditingName(false);}}>Отмена</button></div>
    </form>}
    <QueryState data={saved} pending={record.isPending} error={record.error}>
      {saved&&<>{editingDescription?<form className="compute-description-form" onSubmit={event=>{event.preventDefault();void saveDescription();}}>
        <textarea aria-label="Описание модели" autoFocus rows={3} value={description??saved.description??''} maxLength={2000} onChange={event=>setDescription(event.target.value)}/>
        <div className="description-actions"><button type="submit" className="unload" disabled={!canControlModels()||!installed||action.pending||description==null||description===(saved.description??'')}>Сохранить</button><button type="button" className="unload" onClick={()=>{setDescription(undefined);setEditingDescription(false);}}>Отмена</button></div>
      </form>:<button type="button" className="model-description-text" data-empty={!saved.description} aria-label="Редактировать описание модели" title="Нажмите, чтобы редактировать описание" disabled={!canControlModels()||!installed||action.pending} onClick={()=>{setDescription(saved.description??'');setEditingDescription(true);}}>{saved.description||'Добавить описание…'} <span className="lyra-edit-mark" aria-hidden="true">✎</span></button>}</>}
      {loaded&&<dl className="facts"><div><dt>Контекст</dt><dd>{loaded.context_length??'—'}</dd></div><div><dt>{rs?'VRAM раннера':'VRAM раннера по Ollama'}</dt><dd>{mem(loaded.size_vram)}</dd></div></dl>}
      {saved&&<><details className="context-settings-details lyra-persistent-details" open={contextOpen} onToggle={event=>{if(event.currentTarget.open!==contextOpen)contextDisclosure.setCollapsed(!event.currentTarget.open);}}>
        <summary><span>Размер контекста</span><span className="context-summary-value" data-unavailable={saved.context_tokens==null&&!!estimate.data?.auto_context_reason&&!estimate.data?.auto_context_tokens}>{saved.context_tokens==null&&estimate.data?.auto_context_reason&&!estimate.data.auto_context_tokens?'Авто недоступен':contextLabel(saved.context_tokens??null)}</span></summary>
        <form className="context-settings" onSubmit={event=>{event.preventDefault();void saveContext();}}>
          <label htmlFor="compute-context-size">Размер контекста</label><output htmlFor="compute-context-size">{contextLabel(tokens)}</output>
          <input id="compute-context-size" type="range" min={0} max={values.length-1} step={1} value={values.indexOf(tokens)} aria-valuetext={contextLabel(tokens)} disabled={blocked} onChange={event=>setContext(values[Number(event.target.value)])}/>
          <p className="secondary">{tokens==null?estimate.data?.auto_context_reason??'Окно уточняется при запуске.':'Размер применяется при следующей загрузке.'}{memory&&' · '+(memory.source==='measured'?'Замер':'Оценка')+' ≈ '+mem(memory.total_bytes_excluding_unknown_kv)+' VRAM / '+mem(memory.required_ram_bytes)+' RAM'+(!memory.kv_included?' · без KV-кэша':'')}</p>
          {memory&&(memory.runtime_rejected||(memory.vram_shortfall_bytes??0)>0||(memory.ram_shortfall_bytes??0)>0)&&<p className="memory-warning">Выбранное окно может не поместиться в доступную память.</p>}
          <button type="submit" className="unload" disabled={blocked||tokens===(saved.context_tokens??null)}>Применить</button>
        </form>
      </details><div className="model-code-mode-setting">
        <Switch label="Code Mode" help="Группирует и фильтрует вызовы инструментов в локальном Work. Обычные инструменты остаются доступны. Применяется со следующего запуска." checked={Boolean(saved.code_mode)} disabled={blocked} onChange={value=>void action.perform(rs?modelPrefix(name)+'/preferences':'/model/code-mode',rs?{model:name,code_mode:value}:{enabled:value},name)}/>
      </div><ThinkingControl model={name} disabled={blocked}/></>}
    </QueryState>
    <section className="model-memory"><div className="model-memory-heading"><h3>Память модели</h3><span className="model-memory-status secondary"><span className="model-dot" data-state={state} aria-hidden="true"/>{state==='loading'?'Загружается':loaded?'В памяти':installed?'Не загружена':'Нет связи'}</span></div>
      <Switch label="Держать в памяти" checked={Boolean(loaded?.pinned)} disabled={blocked||engineBlocked||Boolean(otherPinned)} onChange={value=>void control(value?'pin':'unpin')}/>
      <div className="model-memory-actions">{(['load','unload'] as const).map(kind=><button key={kind} className={'unload memory-'+kind+((kind==='load'&&!loaded)||(kind==='unload'&&loaded)?' memory-primary':'')} type="button" disabled={blocked||engineBlocked||(kind==='load'?Boolean(otherPinned)||Boolean(loaded):!loaded||(rs&&!residency?.supports_unload))} onClick={()=>void control(kind)}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="4" y="13" width="16" height="7" rx="2"/><path d={kind==='load'?'M12 3v10m-4-4 4 4 4-4M7 17h1':'M12 13V3m-4 4 4-4 4 4M7 17h1'}/></svg><span>{kind==='load'?'Загрузить':'Выгрузить'}</span></button>)}</div>
      {rs&&<p className="secondary">Выгрузка перезапускает RustingStrata и освобождает память всех его моделей.</p>}
    </section>
    {run?.operation_model===name&&run.model_error&&<p className="settings-feedback" data-error="true">{run.model_error}</p>}
    {action.error&&<p className="settings-feedback" data-error="true" role="alert">{action.error}</p>}
  </section>;
}
