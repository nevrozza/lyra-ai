import { useState } from 'react';
import { ownerControls } from '../api/global';
import type { Metrics } from '../api/types';
import type { ModelActivity } from '../state/model-activity';
import { useModelMutation, useSetting } from '../state/model-data';
import { modelBusy } from './ModelDetails';
import { QueryState } from '../components/QueryState';

interface EngineSettings { executable: string | null; directory: string | null; context_tokens: number | null }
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
  return <section className="panel"><header className="panel-header"><h2>Ollama</h2><span className="secondary">Движок</span></header>
    <div className="panel-body react-editor-body">
      <p role="status">{online ? managed?'Движок запущен':'Запущен вне Lyra' : managed?'Запускается / API недоступен':stopped?'Движок остановлен':'Статус недоступен'}</p>
      {online||managed?<button type="button" className="unload" disabled={disabled||!managed} title={managed?'':'Внешний процесс нужно остановить самостоятельно'} onClick={()=>void action.perform('/model/ollama/stop')}>Остановить</button>:
        <button type="button" disabled={disabled||!stopped} onClick={()=>void action.perform('/model/ollama/start')}>Запустить</button>}
      {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </div></section>;
}
function RustingStrata({run}:{run?:ModelActivity}) {
  const query=useSetting<EngineView>('rs-engine',rs+'/engine',true,1500);
  const action=useModelMutation();
  const [draft,setDraft]=useState<Partial<EngineSettings>>({});
  const view=query.data;
  const current=view&&{...view.settings,context_tokens:view.settings.context_tokens??8192,...draft};
  const active=view&&view.status!=='stopped';
  const dirty=current&&Object.keys(draft).length>0;
  const disabled=!ownerControls()||action.pending||modelBusy(run);
  async function pick(path:string,key:'directory'|'executable'){
    const result=await action.perform<string|null>(path,null);
    if(result.ok&&result.data)setDraft(old=>({...old,[key]:result.data}));
  }
  return <section className="panel"><header className="panel-header"><h2>RustingStrata</h2><span className="secondary">Движок</span></header>
    <div className="panel-body react-editor-body"><QueryState data={view} pending={query.isPending} error={query.error}>
      {view&&current&&<>
        <p role="status">{view.status==='running'?'Движок запущен':view.status==='starting'?'Движок запускается…':'Движок остановлен'}</p>
        <div className="react-composer-actions">{active?<button type="button" className="unload" disabled={disabled} onClick={()=>void action.perform(rs+'/stop')}>Остановить</button>:
          <button type="button" disabled={disabled||Boolean(dirty)||!(view.settings.executable||view.detected_executable)} onClick={()=>void action.perform(rs+'/start')}>Запустить</button>}
          {view.url&&/^https?:\/\//i.test(view.url)&&<a href={view.url} target="_blank" rel="noopener noreferrer">Открыть в RustingStrata</a>}</div>
        {view.error&&<p className="settings-feedback" data-error="true">{view.error} · {view.log}</p>}
        <details><summary>Настройки движка</summary><form className="react-editor-body" onSubmit={async event=>{event.preventDefault();if((await action.perform(rs+'/settings',current)).ok){await query.refetch();setDraft({});}}}>
          <label>Исполняемый файл<input type="text" disabled={disabled||active} value={current.executable??''} placeholder={view.detected_executable??'Путь к rustingstrata.exe'} onChange={event=>setDraft(old=>({...old,executable:event.target.value||null}))}/></label>
          <button type="button" className="unload" disabled={disabled||active} onClick={()=>void pick(rs+'/pick-executable','executable')}>Выбрать файл…</button>
          <label>Каталог моделей<input type="text" disabled={disabled||active} value={current.directory??''} placeholder={view.directory} onChange={event=>setDraft(old=>({...old,directory:event.target.value||null}))}/></label>
          <button type="button" className="unload" disabled={disabled||active} onClick={()=>void pick('/projects/pick-folder','directory')}>Выбрать папку…</button>
          <label>Контекст по умолчанию<input type="number" min={1} value={current.context_tokens??8192} disabled={disabled||active} onChange={event=>setDraft(old=>({...old,context_tokens:Number(event.target.value)}))}/></label>
          <button type="submit" disabled={disabled||active||!dirty||!(current.context_tokens&&current.context_tokens>0)}>Сохранить</button>
        </form></details>
      </>}
      {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </QueryState><Files disabled={disabled}/></div></section>;
}
function Files({disabled}:{disabled:boolean}){
  const [open,setOpen]=useState(false);
  const [source,setSource]=useState('');
  const query=useSetting<Catalog>('rs-catalog',rs,open);
  const action=useModelMutation();
  const catalog=query.data;
  const busy=disabled||action.pending||!ownerControls();
  const links={missing:'Файл недоступен',changed:'Веса обновились',source_missing:'Модель отсутствует в Ollama'} as Record<string,string>;
  return <details onToggle={event=>setOpen(event.currentTarget.open)}><summary>Веса из Ollama</summary>{open&&<div className="react-editor-body">
    <QueryState data={catalog} pending={query.isPending} error={query.error}>
      {catalog&&<>
        <code>{catalog.directory}</code>
        <select value={source} disabled={busy} onChange={event=>setSource(event.target.value)}><option value="">Выбрать GGUF-модель</option>
          {catalog.available.map(model=><option key={model.name} value={model.name}>{model.name} · {(model.size_bytes/2**30).toFixed(2)} GiB</option>)}</select>
        <button type="button" disabled={busy||!catalog.available.some(model=>model.name===source)} onClick={async()=>{if((await action.perform(rs+'/connect',{model:source})).ok)setSource('');}}>Подключить</button>
        {catalog.models.filter(model=>model.ollama_model&&model.file).map(model=><div key={model.name} className="react-editor-body"><span>{model.ollama_model}</span><small className="secondary">{links[model.status]??''}</small>
          <div className="react-composer-actions">{model.can_reconnect&&<button type="button" className="unload" disabled={busy} onClick={()=>void action.perform(rs+'/connect',{model:model.ollama_model})}>Переподключить</button>}
          <button type="button" className="unload" disabled={busy} onClick={()=>void action.perform(rs+'/disconnect',{model:model.ollama_model})}>Отключить</button></div></div>)}
      </>}
    </QueryState><button type="button" className="unload" disabled={query.isFetching} onClick={()=>void query.refetch()}>Обновить</button>
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div>}</details>;
}
