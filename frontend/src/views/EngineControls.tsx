import { useState } from 'react';
import { ownerControls } from '../api/global';
import type { Metrics } from '../api/types';
import type { ModelActivity } from '../state/model-activity';
import { useModelMutation, useSetting } from '../state/model-data';
import { modelBusy } from './ModelDetails';
import { CollapsiblePanel } from '../components/PanelCollapse';
import { QueryState } from '../components/QueryState';
import { Switch } from '../components/Switch';

interface EngineSettings { executable: string | null; directory: string | null; context_tokens: number | null; backend?: string | null; threads?: number | null; extra_args?: string; performance_recovery?: boolean | null }
interface EngineView { settings: EngineSettings; detected_executable?: string; directory: string; status: string; url?: string; error?: string; log?: string }
interface Catalog { directory: string; models: { name:string; file:string; ollama_model?:string; size_bytes?:number; status:string; can_reconnect:boolean }[]; available: {name:string;size_bytes:number}[] }
const rs = '/model/rustingstrata';
export function EngineControls({provider,data,run}:{provider:'ollama'|'rs';data:Metrics;run?:ModelActivity}) {
  if(window.location.hostname!=='127.0.0.1') return null;
  return provider==='ollama'?<Ollama data={data} run={run}/>:<RustingStrata run={run}/>;
}
function Ollama({data,run}:{data:Metrics;run?:ModelActivity}) {
  const action=useModelMutation();
  const online=Array.isArray(data.installed_models), managed=data.ollama_managed, stopped=data.ollama_confirmed_stopped;
  const disabled=!ownerControls()||modelBusy(run)||action.pending;
  return <CollapsiblePanel name="ollama-engine" title="Ollama" className="strata-management" bodyClass="strata-management-body" actions={<span className="secondary">Движок</span>}>
    <div className="model-service-start"><div className="strata-engine-controls"><div className="strata-service-identity"><strong>Ollama</strong><span className="secondary" role="status">{online ? managed?'Движок запущен':'Запущен вне Lyra' : managed?'Запускается / API недоступен':stopped?'Движок остановлен':'Статус недоступен'}</span></div>
      {online||managed?<button type="button" className="unload" disabled={disabled||!managed} title={managed?'':'Внешний процесс нужно остановить самостоятельно'} onClick={()=>void action.perform('/model/ollama/stop')}>Остановить</button>:
        <button type="button" className="unload" disabled={disabled||!stopped} onClick={()=>void action.perform('/model/ollama/start')}>Запустить</button>}</div>
      {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </div></CollapsiblePanel>;
}
function RustingStrata({run}:{run?:ModelActivity}) {
  const query=useSetting<EngineView>('rs-engine',rs+'/engine',true,1500);
  const action=useModelMutation();
  const [draft,setDraft]=useState<Partial<EngineSettings>>({});
  const view=query.data;
  const current=view&&{...view.settings,context_tokens:view.settings.context_tokens??8192,...draft};
  const command=current&&[
    JSON.stringify(current.executable||view?.detected_executable||'rustingstrata'), 'serve', '--gpu',
    '--ctx', String(current.context_tokens), '--addr', view?.url?new URL(view.url).host:'127.0.0.1:<port>',
    '--models-dir', JSON.stringify(current.directory||view?.directory||''),
    ...(current.backend?['--backend',current.backend]:[]),
    ...(current.threads?['--threads',String(current.threads)]:[]), current.extra_args?.trim()||''
  ].filter(Boolean).join(' ');
  const active=view&&view.status!=='stopped';
  const dirty=current&&Object.keys(draft).length>0;
  const disabled=!ownerControls()||action.pending||modelBusy(run);
  async function pick(path:string,key:'directory'|'executable'){
    const result=await action.perform<string|null>(path,null);
    if(result.ok&&result.data)setDraft(old=>({...old,[key]:result.data}));
  }
  return <CollapsiblePanel name="strata-engine" title="RustingStrata" className="strata-management" bodyClass="strata-management-body" actions={<span className="secondary">Движок</span>}><QueryState data={view} pending={query.isPending} error={query.error}>
      {view&&current&&<>
        <div className="model-service-start"><div className="strata-engine-controls"><div className="strata-service-identity"><strong>RustingStrata</strong><span className="secondary" role="status">{view.status==='running'?'Движок запущен':view.status==='starting'?'Движок запускается…':view.status==='stopped'?'Движок остановлен':'Статус: '+view.status}</span></div>{active?<button type="button" className="unload" disabled={disabled} onClick={()=>void action.perform(rs+'/stop')}><EngineIcon stop/>Остановить</button>:
          <button type="button" className="unload" disabled={disabled||Boolean(dirty)||!(view.settings.executable||view.detected_executable)} onClick={()=>void action.perform(rs+'/start')}><EngineIcon/>Запустить</button>}
          {view.url&&/^https?:\/\//i.test(view.url)&&<a className="unload strata-open-link" href={view.url} target="_blank" rel="noopener noreferrer" title="Открыть веб-интерфейс RustingStrata"><span>Веб-интерфейс</span><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true"><path d="M13 5h6v6m0-6-9 9M19 13v5a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h5"/></svg></a>}</div>
        {view.error&&<p className="settings-feedback" data-error="true">{view.error} · {view.log}</p>}</div>
        <details className="strata-engine-settings strata-disclosure"><summary><span>Конфигурация сервера</span><span className="secondary strata-disclosure-value">{current.context_tokens?current.context_tokens/1024+'K':'—'}</span><span className="disclosure-chevron" aria-hidden="true"/></summary><form className="strata-import" onSubmit={async event=>{event.preventDefault();if((await action.perform(rs+'/settings',current)).ok){await query.refetch();setDraft({});}}}>
          <label htmlFor="compute-rs-executable">Исполняемый файл</label><div className="strata-path-input"><input id="compute-rs-executable" type="text" disabled={disabled||active} value={current.executable??''} placeholder={view.detected_executable??'Путь к rustingstrata.exe'} onChange={event=>setDraft(old=>({...old,executable:event.target.value||null}))}/>
          <button type="button" className="unload" disabled={disabled||active} aria-label="Выбрать исполняемый файл RustingStrata" onClick={()=>void pick(rs+'/pick-executable','executable')}>Выбрать…</button></div>
          <label htmlFor="compute-rs-directory">Папка моделей</label><div className="strata-path-input"><input id="compute-rs-directory" type="text" disabled={disabled||active} value={current.directory??''} placeholder={view.directory} onChange={event=>setDraft(old=>({...old,directory:event.target.value||null}))}/>
          <button type="button" className="unload" disabled={disabled||active} aria-label="Выбрать папку моделей RustingStrata" onClick={()=>void pick('/projects/pick-folder','directory')}>Выбрать…</button></div>
          <label htmlFor="compute-rs-context">Контекст сервера</label><select id="compute-rs-context" value={current.context_tokens??8192} disabled={disabled||active} onChange={event=>setDraft(old=>({...old,context_tokens:Number(event.target.value)}))}>{[...new Set([2048,4096,8192,16384,32768,65536,131072,current.context_tokens??8192])].sort((a,b)=>a-b).map(n=><option key={n} value={n}>{n/1024}K</option>)}</select>
          <p className="secondary">Стартовый контекст сервера. Контекст конкретной модели настраивается отдельно. Auto учитывает бенчмарки.</p>
          <label htmlFor="compute-rs-backend">GPU-бэкенд</label>
          <select id="compute-rs-backend" value={current.backend??''} disabled={disabled||active} onChange={event=>setDraft(old=>({...old,backend:event.target.value||null}))}>
            <option value="">По умолчанию RS</option><option value="cuda">CUDA</option><option value="vulkan">Vulkan</option><option value="hip">HIP</option>
          </select>
          <label htmlFor="compute-rs-threads">Потоки CPU</label>
          <input id="compute-rs-threads" type="number" min={1} max={1024} step={1} placeholder="По умолчанию RS" value={current.threads??''} disabled={disabled||active} onChange={event=>setDraft(old=>({...old,threads:event.target.value===''?null:Number(event.target.value)}))}/>
          <label>Автовосстановление скорости</label>
          <div><Switch label="Автоматическое восстановление производительности" checked={current.performance_recovery!==false} disabled={disabled||active} onChange={value=>setDraft(old=>({...old,performance_recovery:value}))}/><p className="secondary">При подтверждённом замедлении Compute может перезагрузить незакреплённую модель между запросами. Контекст и параметры сохраняются.</p></div>
          <details className="strata-disclosure rs-launch-advanced">
            <summary><span>Дополнительно</span><span className="secondary strata-disclosure-value">Аргументы запуска</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
            <div className="react-editor-body">
              <label htmlFor="compute-rs-command">Команда запуска</label>
              <pre id="compute-rs-command" className="rs-command-preview">{command}</pre>
              <label htmlFor="compute-rs-extra">Дополнительные аргументы</label>
              <textarea className="rs-command-editor" id="compute-rs-extra" rows={3} spellCheck={false} maxLength={4096} placeholder="--kv q8 --vram-margin 512 --think false" value={current.extra_args??''} disabled={disabled||active} onChange={event=>setDraft(old=>({...old,extra_args:event.target.value}))}/>
              <p className="secondary">Порт, каталог моделей и служебные параметры контролирует Lyra. Аргументы передаются непосредственно движку без оболочки. Для отключения Thinking по умолчанию укажи <code>--think false</code>; отдельные запросы могут переопределять этот параметр.</p>
              <button type="button" className="unload" disabled={disabled||active||!current.extra_args} onClick={()=>setDraft(old=>({...old,extra_args:''}))}>Очистить аргументы</button>
            </div>
          </details>
          {active&&<p className="secondary">Останови движок, чтобы изменить конфигурацию.</p>}
          <div className="description-actions" style={{gridColumn:'1 / -1'}}>
            <button className="unload" type="button" disabled={disabled||active||!dirty} onClick={()=>setDraft({})}>Отмена</button>
            <button className="unload" type="submit" disabled={disabled||active||!dirty||!(current.context_tokens&&current.context_tokens>0)}>Сохранить</button>
          </div>
        </form></details>
      </>}
      {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </QueryState><Files disabled={disabled}/></CollapsiblePanel>;
}
function Files({disabled}:{disabled:boolean}){
  const [open,setOpen]=useState(false);
  const [source,setSource]=useState('');
  const query=useSetting<Catalog>('rs-catalog',rs,open);
  const action=useModelMutation();
  const catalog=query.data;
  const busy=disabled||action.pending||!ownerControls();
  const links={missing:'Файл недоступен',changed:'Веса обновились',source_missing:'Модель отсутствует в Ollama'} as Record<string,string>;
  const linked=catalog?.models.filter(model=>model.ollama_model&&model.file)??[];
  return <details className="strata-files strata-disclosure" onToggle={event=>setOpen(event.currentTarget.open)}><summary><span>Подключённые веса</span><span className="secondary strata-disclosure-value">{catalog?linked.length:'—'}</span><span className="disclosure-chevron" aria-hidden="true"/></summary>{open&&<div className="strata-files-body">
    <QueryState data={catalog} pending={query.isPending} error={query.error}>
      {catalog&&<>
        <div className="strata-catalog-header"><code className="secondary">{catalog.directory}</code><button type="button" className="unload" disabled={query.isFetching} onClick={()=>void query.refetch()}>Обновить</button></div>
        <ul className="model-list strata-model-list">{linked.map(model=><li key={model.name}><div className="list-model-identity"><span className="list-model-name">{model.ollama_model}</span><small className="secondary">{model.size_bytes!=null?(model.size_bytes/2**30).toFixed(2)+' GiB · ':''}{links[model.status]??model.status}</small></div>
          <div className="strata-model-controls">{model.can_reconnect&&<button type="button" className="unload strata-file-action" disabled={busy} onClick={()=>void action.perform(rs+'/connect',{model:model.ollama_model})}>Переподключить</button>}
          <button type="button" className="unload strata-file-action strata-file-disconnect" disabled={busy} onClick={()=>void action.perform(rs+'/disconnect',{model:model.ollama_model})}>Отключить</button></div></li>)}</ul>
        {!linked.length&&<p className="secondary">Нет подключённых весов из Ollama.</p>}
        <form className="strata-import" onSubmit={async e=>{e.preventDefault();if(!busy&&catalog.available.some(m=>m.name===source)&&(await action.perform(rs+'/connect',{model:source})).ok){setSource('');await query.refetch();}}}>
          <label htmlFor="compute-rs-source">Подключить GGUF из Ollama</label><select id="compute-rs-source" required value={source} disabled={busy} onChange={event=>setSource(event.target.value)}><option value="">Выбрать GGUF-модель</option>
          {catalog.available.map(model=><option key={model.name} value={model.name}>{model.name} · {(model.size_bytes/2**30).toFixed(2)} GiB</option>)}</select>
          <button type="submit" className="unload" disabled={busy||!catalog.available.some(model=>model.name===source)}>Подключить</button></form>
      </>}
    </QueryState>{!catalog&&<button type="button" className="unload" disabled={query.isFetching} onClick={()=>void query.refetch()}>Обновить</button>}
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div>}</details>;
}

function EngineIcon({stop=false}:{stop?:boolean}){return <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{stop?<rect x="6" y="6" width="12" height="12" rx="2"/>:<path d="m8 5 12 7-12 7z"/>}</svg>}
