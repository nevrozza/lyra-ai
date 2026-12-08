import { useMemo, useRef, useState, useEffect, type CSSProperties } from 'react';
import type { Metrics } from '../api/types';
import type { ModelActivity } from '../state/model-activity';
import { useModelActivity } from '../state/use-model-activity';
import { useMetrics } from '../state/metrics';
import { useUi } from '../state/ui';
import { QueryState } from '../components/QueryState';
import { ModelDetails, loadedModel } from './ModelDetails';
import { isRs, sameModel } from '../api/model-paths';
import { useMutationState } from '@tanstack/react-query';
import {useModelRecord} from '../state/model-data';
import { BenchmarkQueue } from './BenchmarkQueue';
import { EngineControls } from './EngineControls';
import { RoutingSettings, useRouting, useRoles } from './RoutingSettings';

function modelState(name: string, data: Metrics, run?: ModelActivity, pending?: string) {
  const rs = isRs(name);
  const resident = data.rustingstrata_residency;
  const loaded = rs ? resident?.model === name : data.models?.some(model => sameModel(model.name, name));
  const active = Object.values(run?.delegations ?? {}).filter(task => task.model === name);
  const action = pending ?? (run?.operation_model === name ? run.model_action : null);
  if (run?.benchmark_running && run.operation_model === name) return ['running', 'Бенчмарк'];
  if (run?.benchmark_batch?.active && run.benchmark_batch.entries.some(entry => entry.model === name && entry.state === 'pending')) return ['idle', 'В очереди'];
  if (action === 'calibrate') return ['running', 'Калибровка'];
  if (action === 'unload') return ['loading', 'Выгружается'];
  if ((action === 'load' || action === 'pin') && !loaded ||
      (rs && resident?.loading && resident.model === name) ||
      (!loaded && active.some(task => task.phase === (rs ? 'preparing_provider' : 'awaiting_first_token'))))
    return ['loading', 'Загружается'];
  if (active.some(task => task.phase === 'generating')) return ['running', 'Обработка запроса'];
  if (active.some(task => task.phase === 'awaiting_first_token')) return ['running', 'Ожидает первый токен'];
  if (active.length) return ['running', 'Подготовка запроса'];
  if (loaded) return ['resident', 'В памяти'];
  if (rs ? !data.rustingstrata_catalog_online : !Array.isArray(data.installed_models)) return ['unknown', 'Нет связи'];
  return ['idle', 'Не загружена'];
}

function useBenchmarkWidth(){
  const [width,setWidth]=useState(()=>{try{const saved=Number(localStorage.getItem('lyra.compute.benchmark.width'));return saved>=30&&saved<=65?saved:43;}catch{return 43;}});
  const ref=useRef<HTMLDivElement>(null);
  const revision=useUi(state=>state.layoutRevision);
  const seenReset=useRef(revision);
  useEffect(()=>{if(seenReset.current!==revision){seenReset.current=revision;setWidth(43);}},[revision]);
  function change(value:number){const next=Math.max(30,Math.min(65,value));setWidth(next);try{localStorage.setItem('lyra.compute.benchmark.width',String(next));}catch{}}
  return {ref,width,change};
}
export function Models() {
  const layout=useBenchmarkWidth();
  const metrics = useMetrics();
  const run = useModelActivity();
  const routing = useRouting();
  const roles=useRoles(routing.mode);
  const selected = useUi(state => state.inspectedModels[routing.mode]);
  const select = useUi(state => state.selectModel);
  const actions = useMutationState({ filters: { mutationKey: ['global','model-mutation','control'], status: 'pending' },
    select: mutation => mutation.state.variables as { path: string; target?: string; body?: { action?: string; pinned?: boolean } } | undefined });
  const pendingAction = (name: string) => {
    const action = actions.find(item => item?.target === name);
    if (!action) return undefined;
    if (action.path === '/model/rustingstrata/action') return action.body?.action;
    if (action.path === '/model/pin') return action.body?.pinned ? 'pin' : 'unpin';
    if (action.path === '/model/load') return 'load';
    if (action.path === '/model/unload') return 'unload';
    return undefined;
  };
  const provider = routing.mode === 'rustingstrata' ? 'rs' : routing.mode;
  const setProvider = (value: 'both' | 'ollama' | 'rs') => routing.change(value === 'rs' ? 'rustingstrata' : value);
  const data = metrics.data;
  const sections = useMemo(() => {
    if (!data) return [];
    const ollama = data.installed_models ?? data.cached_ollama_models ?? [];
    const rs = data.rustingstrata_catalog_online ? data.inference_models.filter(isRs) : data.cached_rustingstrata_models ?? [];
    return [
      { id: 'ollama', title: 'Ollama', names: ollama, live: data.installed_models !== null },
      { id: 'rs', title: 'RustingStrata', names: rs, live: data.rustingstrata_catalog_online },
    ].filter(section => provider === 'both' || section.id === provider);
  }, [data, provider]);
  const inspected = sections.some(section => selected && section.names.includes(selected)) ? selected : sections[0]?.names[0] ?? sections.find(section => section.names.length)?.names[0];
  const record=useModelRecord(inspected??'');
  const fixed=record.data?.fixed_comparison;
  const speed=fixed?.protocol==='benchmark_v5_fixed_4k'&&fixed.status==='complete'?fixed.summary?.warm_observed_decode_tokens_per_second?.median:undefined;
  return <div className="react-model-workspace compute-model-layout" ref={layout.ref} style={{'--benchmark-share':layout.width/100} as CSSProperties}><div className="react-model-side"><section className="panel react-models models-panel" id="models-panel">
    <header className="panel-header"><h2>Модели</h2>
      <div className="react-segments" id="model-catalog-switch">{(['both', 'ollama', 'rs'] as const).map(item =>
        <button type="button" key={item} aria-pressed={provider === item} disabled={routing.pending || !routing.editable} onClick={() => void setProvider(item)}>
          {item === 'both' ? 'Оба' : item === 'rs' ? 'RS' : 'Ollama'}
        </button>)}</div>
    </header>
    <div className="panel-body">
      {routing.error && <p className="settings-feedback" data-error="true">{routing.error}</p>}
      <QueryState data={data} pending={metrics.isPending} error={metrics.error}>
        {data && sections.map(section => <div key={section.id} className="react-model-section">
          <div className="model-list-section"><span>{section.title}</span><span className="secondary">{section.live ? section.names.length : section.names.length?'':'Нет связи'}</span></div>
          <ul className="model-list">{section.names.map(name => {
            const [mode, label] = modelState(name, data, run, pendingAction(name));
            const resident=loadedModel(name,data);
            const displayName = Object.hasOwn(data.inference_model_labels ?? {}, name) ? data.inference_model_labels![name] : (isRs(name) ? name.slice('rustingstrata::'.length) : name);
            return <li key={name} data-resident={Boolean(resident)}><button type="button" aria-pressed={name === inspected} onClick={() => select(routing.mode, name)}>
              <span className="list-model-identity"><span className="list-model-name">{displayName}</span>{roles.data?.strategy==='single'?(roles.data.single===name&&<span className="list-model-roles">Основная</span>):roles.data&&(['low','medium','high'] as const).some(role=>roles.data?.[role]===name)&&<span className="list-model-roles">{(['low','medium','high'] as const).filter(role=>roles.data?.[role]===name).map(role=>role[0].toUpperCase()+role.slice(1)).join(' · ')}</span>}</span>
              <span className="list-model-status"><span className="list-model-state"><span className="model-dot" data-state={mode} aria-hidden="true"/>{label}{resident?.pinned&&<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-label="Закреплена"><path d="m8 3 8 0-1 6 4 4H5l4-4-1-6m4 10v8"/></svg>}</span>{resident?.context_length!=null&&<span className="list-model-detail">{resident?.context_length?.toLocaleString('ru-RU')} токенов</span>}{resident?.size_vram!=null&&<span className="list-model-detail">{(resident.size_vram/2**30).toFixed(1)} GiB VRAM</span>}{name===inspected&&speed!=null&&Number.isFinite(speed)&&<span className="list-model-detail">{speed.toFixed(1)} т/с · V5 4K</span>}</span>
            </button></li>;
          })}</ul>
          {!section.names.length && <p className="secondary">Нет моделей.</p>}
        </div>)}
      </QueryState>
    </div>
    {data && inspected && <ModelDetails key={inspected} name={inspected} data={data} run={run}/>}
  </section>
    {data && <RoutingSettings key={routing.mode} data={data} mode={routing.mode}/>}
    {data && provider==='both'&&<section className="panel"><header className="panel-header"><h2>Движки</h2></header><div className="panel-body react-editor-body"><div className="lyra-engine-summary"><span>Ollama</span><strong>{data.installed_models!==null?'В сети':'Недоступен'}</strong></div><div className="lyra-engine-summary"><span>RustingStrata</span><strong>{data.rustingstrata_catalog_online?'В сети':'Недоступен'}</strong></div></div></section>}
    {data && provider !== 'both' && <EngineControls key={provider} provider={provider} data={data} run={run}/>}
  </div>
  <div className="compute-benchmark-resizer lyra-layout-divider" title="Перетащить для изменения ширины; двойной щелчок — сброс" role="separator" aria-label="Ширина бенчмарка" aria-orientation="vertical" aria-valuemin={30} aria-valuemax={65} aria-valuenow={Math.round(layout.width)} tabIndex={0}
    onPointerDown={event=>{if(event.button!==0||!event.isPrimary)return;event.preventDefault();event.currentTarget.setPointerCapture(event.pointerId);}}
    onPointerMove={event=>{if(!event.currentTarget.hasPointerCapture(event.pointerId))return;const bounds=layout.ref.current?.getBoundingClientRect();if(bounds&&bounds.width>16)layout.change((bounds.right-event.clientX-8)/(bounds.width-16)*100);}}
    onKeyDown={event=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(event.key)){event.preventDefault();layout.change(event.key==='Home'?30:event.key==='End'?65:layout.width+(event.key==='ArrowLeft'?2:-2));}}}
    onDoubleClick={()=>layout.change(43)}/>
  <div className="react-model-side">
    {data && <BenchmarkQueue data={data} run={run} mode={routing.mode} names={sections.flatMap(section => section.names)} inspected={inspected ?? undefined}/>}
  </div></div>;
}
