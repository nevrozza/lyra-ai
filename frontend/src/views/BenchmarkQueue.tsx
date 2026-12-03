import { useState, useRef, useEffect } from 'react';
import { useQuery } from '@tanstack/react-query';
import type { Metrics } from '../api/types';
import type { ModelActivity } from '../state/model-activity';
import { analysisPath, isRs, type RoutingMode } from '../api/model-paths';
import { canControlModels, readModel } from '../api/global';
import { useModelMutation, useModelRecord } from '../state/model-data';
import { BenchmarkResults } from './BenchmarkResults';
import { BenchmarkComparison } from './BenchmarkComparison';
import { modelBusy, modelLive } from './ModelDetails';
import { benchmarkMemoryBlocked, moveModel, selectedModels } from '../state/benchmark-order';
import { useUi } from '../state/ui';
import { useConnection } from '../state/connections';
import { Dialog } from '../components/Dialog';
import { Markdown } from '../components/Markdown';
import { QueryState } from '../components/QueryState';

const storageKey = 'lyra.benchmark-selection.v5';
function readOrder(): Partial<Record<RoutingMode, string[]>> {
  try {
    const raw = JSON.parse(localStorage.getItem(storageKey) ?? '{}');
    return Object.fromEntries(['both', 'ollama', 'rustingstrata'].filter(mode => Array.isArray(raw?.[mode]))
      .map(mode => [mode, [...new Set<string>(raw[mode].filter((value: unknown) => typeof value === 'string'))]]));
  } catch { return {}; }
}
const stages: Record<string, string> = { preparing: 'Подготовка', checking_pi: 'Проверка Pi', code_mode_off: 'Code Mode: OFF', code_mode_on: 'Code Mode: ON', long_context: 'Длинный контекст', loading_and_prefill: 'Загрузка и промпт', prefill: 'Обработка промпта', generating: 'Генерация', measuring_memory: 'Замер памяти', saving: 'Сохранение' };
const states: Record<string, string> = { pending: 'В очереди', running: 'Выполняется', finished: 'Завершён', failed: 'Ошибка', stopped: 'Остановлен', skipped: 'Пропущен' };
export function BenchmarkQueue({ data, run, mode, names, inspected }: { data: Metrics; run?: ModelActivity; mode: RoutingMode; names: string[]; inspected?: string }) {
  const [orders, setOrders] = useState(readOrder);
  const [collapsed,setCollapsed]=useState(()=>{try{return localStorage.getItem('lyra.compute.benchmark.collapsed')==='true';}catch{return false;}});
  const revision=useUi(state=>state.layoutRevision);
  const seenReset=useRef(revision);
  useEffect(()=>{if(seenReset.current!==revision){seenReset.current=revision;setCollapsed(false);}},[revision]);
  function toggle(){const next=!collapsed;setCollapsed(next);try{localStorage.setItem('lyra.compute.benchmark.collapsed',String(next));}catch{}}
  const selected = selectedModels(names, inspected, orders[mode]);
  const action = useModelMutation();
  const stop = useModelMutation('benchmark-stop');
  const blocked = !canControlModels() || modelBusy(run) || action.pending;
  const reason = blocked ? 'Дождись завершения текущей операции.' :
    !selected.length ? 'Выбери хотя бы одну модель.' :
    selected.some(name => !modelLive(name, data)) ? 'Одна из моделей недоступна.' :
    benchmarkMemoryBlocked(data, selected) ? 'Проверь оба движка: выгрузи закреплённые и посторонние модели.' : '';
  function choose(order?: string[]) {
    const next = { ...orders, [mode]: order };
    setOrders(next);
    try { localStorage.setItem(storageKey, JSON.stringify(next)); } catch {}
  }
  async function halt() {
    if (run?.benchmark_batch?.active) await stop.perform('/model/benchmark/ordered/stop');
    else if (run?.operation_model) {
      const model = run.operation_model;
      await stop.perform(isRs(model) ? '/model/rustingstrata/benchmark/stop' : '/model/benchmark/stop', isRs(model) ? { model } : undefined, model);
    }
  }
  const batch = run?.benchmark_batch;
  const [dragged,setDragged]=useState<string>();
  const choices=[...selected,...names.filter(name=>!selected.includes(name))];
  const [started,setStarted]=useState<number>();
  const [clock,setClock]=useState(Date.now);
  useEffect(()=>{if(!run?.benchmark_running){setStarted(undefined);return;}const now=Date.now();setStarted(now);setClock(now);const timer=setInterval(()=>setClock(Date.now()),1000);return()=>clearInterval(timer);},[run?.benchmark_running]);
  const label = (name: string) => data.inference_model_labels?.[name] ?? name.replace(/^rustingstrata::/, '');
  return <section id="benchmark-panel" className="panel compute-benchmark model-benchmark" data-collapsed={collapsed}>
    <header className="panel-header"><h2>Бенчмарк</h2><span className="secondary">{selected.length}/{names.length}</span><button type="button" className="compute-more" aria-expanded={!collapsed} aria-label={collapsed?'Развернуть бенчмарк':'Свернуть бенчмарк'} onClick={toggle}>{collapsed?'▸':'▾'}</button></header>
    <div className="panel-body react-editor-body" hidden={collapsed}>
      <Analysis key={mode} mode={mode}/>
      {!collapsed&&<BenchmarkComparison names={names} data={data}/>}
      {inspected&&<p className="benchmark-model-name">{label(inspected)}</p>}
      <details className="benchmark-model-selection"><summary><span>Модели для замера</span><span className="code-mode-label">{selected.length}</span></summary>
        <div className="benchmark-selection-body"><div className="benchmark-selection-actions">
          <button type="button" className="unload" disabled={blocked} onClick={() => choose([...new Set([...selected, ...names.filter(name => modelLive(name, data))])])}>Все</button>
          <button type="button" className="unload" disabled={blocked} onClick={() => choose(undefined)}>Только текущая</button>
        </div>
        <div className="benchmark-model-choices" role="group" aria-label="Модели для последовательного бенчмарка">{choices.map(name => { const i = selected.indexOf(name); return <div key={name} className="benchmark-choice-row" data-selected={i>=0} data-dragged={dragged===name} draggable={!blocked&&i>=0} onDragStart={e=>{if(blocked||i<0)return;setDragged(name);e.dataTransfer.effectAllowed='move';e.dataTransfer.setData('text/plain',name);}} onDragEnd={()=>setDragged(undefined)} onDragOver={e=>{if(!blocked&&dragged&&i>=0){e.preventDefault();e.dataTransfer.dropEffect='move';}}} onDrop={e=>{e.preventDefault();if(!blocked&&dragged&&i>=0&&selected.includes(dragged)&&dragged!==name){const next=selected.filter(n=>n!==dragged);next.splice(i,0,dragged);choose(next);}setDragged(undefined);}}>
          <label><input type="checkbox" checked={i >= 0} disabled={blocked || (i < 0 && !modelLive(name, data))} onChange={event => choose(event.target.checked ? [...selected, name] : selected.filter(item => item !== name))}/>
            <span className="benchmark-choice-number">{i >= 0 ? i + 1 : ''}</span><span>{label(name)}{i>=0&&<small className="secondary lyra-queue-engine">{isRs(name)?'RS':'Ollama'}</small>}</span></label>
          {i >= 0 && <><button type="button" className="benchmark-order-button" aria-label={'Раньше: ' + label(name)} disabled={blocked || i === 0} onClick={() => choose(moveModel(selected, name, -1))}>↑</button>
            <button type="button" className="benchmark-order-button" aria-label={'Позже: ' + label(name)} disabled={blocked || i === selected.length - 1} onClick={() => choose(moveModel(selected, name, 1))}>↓</button></>}
        </div>; })}</div><p className="secondary">Выбранные модели показаны в фактическом порядке запуска. Перетащи строку или используй стрелки. Закреплённые модели и посторонние раннеры нужно выгрузить заранее.</p></div>
      </details>
      <div className="model-actions benchmark-actions">
        <button type="button" className="unload" disabled={Boolean(reason)} onClick={() => void action.perform('/model/benchmark/ordered', { models: selected, quick: false }, inspected)}>Полный</button>
        <button type="button" className="unload" disabled={Boolean(reason)} onClick={() => void action.perform('/model/benchmark/ordered', { models: selected, quick: true }, inspected)}>Быстрый</button>
        {run?.benchmark_profile_running && <button type="button" className="unload" disabled={!canControlModels() || stop.pending || run.benchmark_stop_requested || (!batch?.active && run.benchmark_stage === 'saving')} onClick={() => void halt()}>{stop.pending || run.benchmark_stop_requested ? 'Останавливаем…' : 'Остановить'}</button>}
      </div>
      {reason && !run?.benchmark_running && <p className="secondary">{reason}</p>}
      {(action.error || stop.error) && <p className="settings-feedback" data-error="true">{action.error || stop.error}</p>}
      {batch && <div className="react-editor-body">
        <p role="status">{batch.active ? `Модель ${batch.current + 1}/${batch.entries.length} · ${stages[run?.benchmark_stage ?? ''] ?? 'Подготовка'}` : 'Очередь завершена'}{run?.benchmark_trial && ` · ${run.benchmark_trial[0]}/${run.benchmark_trial[1]}`}{batch.active&&started!=null&&` · наблюдаем ${Math.floor((clock-started)/1000)} с`}</p>
        {batch.active&&run?.benchmark_trial&&run.benchmark_trial[1]>0&&<div className="lyra-trial-progress"><span className="secondary">Текущий тест · {run.benchmark_trial[0]}/{run.benchmark_trial[1]}</span><progress value={Math.max(0,run.benchmark_trial[0]-1)} max={run.benchmark_trial[1]}/></div>}
        <progress value={batch.entries.filter(entry => !['pending','running'].includes(entry.state)).length} max={Math.max(1,batch.entries.length)}/>
        {batch.entries.map(entry => <div key={entry.model} className="react-batch-entry"><span>{label(entry.model)}</span><span className="secondary">{states[entry.state] ?? entry.state}</span>{entry.error && <small>{entry.error}</small>}</div>)}
      </div>}
      {!collapsed&&inspected&&<ModelResults key={inspected} name={inspected} blocked={blocked}/>}
    </div>
  </section>;
}
function ModelResults({name,blocked}:{name:string;blocked:boolean}){
  const record=useModelRecord(name);
  return <QueryState data={record.data} pending={record.isPending} error={record.error}>{record.data&&<BenchmarkResults record={record.data} name={name} blocked={blocked}/>}</QueryState>;
}
function Export({ provider }: { provider: 'ollama' | 'rustingstrata' }) {
  const [error,setError] = useState('');
  const [pending,setPending] = useState(false);
  const online = useConnection(state => state.online);
  async function download() {
    setPending(true); setError('');
    try {
      const data = await readModel<unknown>((provider === 'ollama' ? '/model/benchmark' : '/model/rustingstrata/benchmark') + '/export');
      const url = URL.createObjectURL(new Blob([JSON.stringify(data,null,2)], { type:'application/json' }));
      const anchor = document.createElement('a'); anchor.href=url; anchor.download=provider==='ollama'?'lyra-benchmarks.json':'lyra-benchmarks-rustingstrata.json'; anchor.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
    finally { setPending(false); }
  }
  return <><button type="button" className="unload" disabled={!online || pending} onClick={() => void download()}>Экспорт {provider === 'ollama' ? 'Ollama' : 'RS'}</button>{error && <span className="secondary">{error}</span>}</>;
}
interface AnalysisRecord { markdown?: string; revision?: string; current_revision: string }
function Analysis({ mode }: { mode: RoutingMode }) {
  const [open,setOpen] = useState(false);
  const [draft,setDraft] = useState<{ text: string; revision: string }>();
  const [preview,setPreview] = useState(false);
  const online = useConnection(state => state.online);
  const action = useModelMutation('analysis');
  const query = useQuery({ queryKey:['global','benchmark-analysis',mode], enabled:open && online,
    queryFn:({signal})=>readModel<AnalysisRecord>(analysisPath(mode),signal) });
  const text = draft?.text ?? query.data?.markdown ?? '';
  const revision = draft?.revision ?? query.data?.revision ?? query.data?.current_revision;
  const stale = Boolean(query.data && revision !== query.data.current_revision);
  function dismiss(){if(!draft||window.confirm('Закрыть редактор? Несохранённые изменения будут потеряны.')){setOpen(false);setDraft(undefined);}}
  return <><div className="agents-card settings-row benchmark-analysis-card"><div className="agents-card-identity"><span className="empty-state-icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6M8 13h8m-8 4h8"/></svg></span><div className="settings-info"><strong>Общий анализ моделей</strong><p>Сводка результатов бенчмарков</p></div></div><button className="unload" type="button" disabled={!online} onClick={()=>setOpen(true)}>Открыть</button></div>
    {open&&<Dialog title="Общий анализ моделей" className="agents-dialog" busy={action.pending} onClose={dismiss}>
    <QueryState data={query.data} pending={query.isPending} error={query.error}>
      {query.data && <div className="react-editor-body">
        <div className="agents-tabs"><button type="button" className="unload" aria-pressed={!preview} onClick={()=>setPreview(false)}>Редактор</button><button type="button" className="unload" aria-pressed={preview} onClick={()=>setPreview(true)}>Предпросмотр</button></div>
        {preview ? <Markdown source={text}/> : <textarea rows={18} maxLength={65536} aria-label="Общий анализ моделей" spellCheck={false} value={text} onChange={event=>setDraft({text:event.target.value,revision:revision!})}/>}
        {stale && <p className="secondary">Результаты изменились. Проверь анализ перед сохранением.</p>}
        <div className="benchmark-analysis-dialog-actions">
          <button type="button" className="unload" disabled={!online || action.pending} onClick={async()=>{const result=await query.refetch(); if(result.data) setDraft({text,revision:result.data.current_revision});}}>Актуализировать версию</button>
          {mode!=='rustingstrata'&&<Export provider="ollama"/>}{mode!=='ollama'&&<Export provider="rustingstrata"/>}<span className="analysis-actions-spacer"/>
          <button type="button" className="unload" disabled={action.pending} onClick={dismiss}>Закрыть</button>
          <button type="button" disabled={!canControlModels() || !draft || stale || action.pending} onClick={async()=>{if((await action.perform(analysisPath(mode),{markdown:text,revision})).ok) {await query.refetch();setDraft(undefined);}}}>Сохранить</button>
        </div>
        {action.error && <p className="settings-feedback" data-error="true">{action.error}</p>}
      </div>}
    </QueryState></Dialog>}
  </>;
}
