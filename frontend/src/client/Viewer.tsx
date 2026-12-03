import { useQuery } from '@tanstack/react-query';
import { clientRequest } from './api';
import type { Compute } from './types';
import { Gauge, MemoryGauge } from './Resources';
import {modelLabel} from '../state/model-label';

interface ViewerStatus {
  hardware?: Compute['hardware'];
  inference_model_labels?:Record<string,string>|null;
  active_tasks: number;
  busy: boolean;
  ollama_models?: string[] | null;
  rustingstrata_cached_models?: string[] | null;
  client_projects?: string[] | null;
}
function Names({title,names,empty,labels,models=false}:{title:string;names?:string[]|null;empty:string;labels?:Record<string,string>|null;models?:boolean}){
  return <section className="client-provider"><h3>{title}</h3>
    {names?.length?<ul className="client-model-list">{names.map((name,i)=><li key={i+':'+name} title={models?name:undefined}>{models?modelLabel(name,labels):name}</li>)}</ul>:<p className="secondary">{empty}</p>}
  </section>;
}
export function Viewer({back,nodeId}:{back():void;nodeId?:string}){
  const query=useQuery({queryKey:['client-owner','viewer',nodeId],queryFn:({signal})=>{if(!nodeId)throw new Error('Выбери ноду на экране Ноды');return clientRequest<ViewerStatus>('/local/viewer/'+nodeId,undefined,AbortSignal.any([signal,AbortSignal.timeout(6000)]));},
    staleTime:0,refetchInterval:2500,retry:false,gcTime:0});
  // Revocation and transport failures immediately hide the prior snapshot.
  const data=query.isError?undefined:query.data;
  const hw=data?.hardware;
  return <main className="shell client-shell react-dashboard client-viewer">
    <header className="topbar client-header"><h1 className="identity">Lyra <span className="client-word">Client</span></h1>
      <div className="topbar-status"><span className="runtime-state" role="status" data-state={data?'ready':query.isError?'error':'waiting'}>{data?'Подключено':query.isError?'Недоступно':'Подключение…'}</span><button className="unload client-back" onClick={back}>← К клиенту</button></div>
    </header>
    {query.error&&<p className="settings-feedback" data-error="true" role="alert">{query.error.message}</p>}
    {data&&<div className="client-viewer-grid">
      <section className="panel"><header className="panel-header"><h2>Система</h2></header><div className="panel-body react-editor-body">
        <p>{data.busy?'В работе · '+data.active_tasks:'Свободно'}</p><Gauge name="CPU" value={hw?.cpu_percent}/><MemoryGauge name="RAM" memory={hw?.ram}/>
        {hw?.gpus?.map((gpu,i)=><div className="gpu" key={gpu.name+i}><strong>{gpu.name}</strong><Gauge name="GPU" value={gpu.load}/><MemoryGauge name="VRAM" memory={gpu.vram}/></div>)}
      </div></section>
      <section className="panel"><header className="panel-header"><h2>Модели</h2></header><div className="panel-body react-editor-body"><Names title="Ollama" names={data.ollama_models} models labels={data.inference_model_labels} empty="Нет доступных данных"/><Names title="RustingStrata" names={data.rustingstrata_cached_models} models labels={data.inference_model_labels} empty="Нет сохранённого каталога"/></div></section>
      <section className="panel"><header className="panel-header"><h2>Проекты клиента</h2></header><div className="panel-body"><Names title="Доступные проекты" names={data.client_projects} empty="Нет доступных клиентских проектов"/></div></section>
    </div>}
  </main>;
}
