import {confirmAction} from '../components/confirm';
import {memo,useEffect,useState} from 'react';
import {clientRequest} from './api';
import {useClientAction} from './state';
import type {Status,Provider} from './types';
import type {Memory} from '../api/types';
import {modelLabel} from '../state/model-label';
const gib=(n?:number|null)=>n==null?'—':(n/2**30).toFixed(1)+' GiB';
export function Gauge({name,value,detail}:{name:string;value?:number|null;detail?:string}){
  return <div className="metric"><span>{name}</span><output>{detail??(value==null?'—':Math.round(value)+'%')}</output>{value!=null&&<meter min={0} max={100} value={Math.max(0,Math.min(100,value))} aria-label={name}/>}</div>;
}
export function MemoryGauge({name,memory}:{name:string;memory?:Memory|null}){return <Gauge name={name} value={memory&&memory.total>0?memory.used/memory.total*100:null} detail={memory?gib(memory.used)+' / '+gib(memory.total):'Нет данных'}/>;}
export const ProviderPanel=memo(function ProviderPanel({name,provider,rs,labels}:{name:string;provider?:Provider;rs:boolean;labels?:Record<string,string>}){
  return <div className="client-provider"><strong>{name}</strong><p className="secondary">{provider?.catalog?'Доступен · '+provider.catalog.total+' моделей':'Каталог недоступен'}</p>
    {rs?<p className="secondary">{provider?.residency?.loading?'Загружается':provider?.residency?.model?'Загружена: '+modelLabel(provider.residency.model,labels):provider?.residency?'Нет загруженной модели':'Состояние неизвестно'}</p>:<>{provider?.loaded?.map(model=><p className="secondary" key={model.name}>Загружена: {modelLabel(model.name,labels)} · VRAM {gib(model.size_vram)} · контекст {model.context_length??'—'}</p>)}{!provider?.loaded?.length&&<p className="secondary">{provider?.loaded?'Нет загруженных моделей':'Состояние неизвестно'}</p>}</>}
    {provider?.catalog&&<div className="model-catalog">{provider.catalog.names.map(model=><code key={model} title={model}>{modelLabel(model,labels)}</code>)}{provider.catalog.total>provider.catalog.names.length&&<p className="secondary">Показано {provider.catalog.names.length} из {provider.catalog.total}</p>}</div>}
  </div>;
});
export function ClientResources({status,openViewer}:{status?:Status;openViewer():void}){
  const action=useClientAction('engines');
  const compute=status?.transport==='ready'?status.compute_status:undefined;
  const hw=compute?.hardware;
  const blocked=!compute?.engine_control||compute.busy!==false||action.pending;
  return <div className="react-model-side"><section className="panel"><header className="panel-header"><h2>Ресурсы Compute</h2><span className="secondary">{compute?'Удалённые метрики':'Нет связи'}</span></header><div className="panel-body react-editor-body">
    {!compute?<p className="secondary">Нет актуальных данных от ПК.</p>:<>
      <p className="secondary">Активных исполнений: {compute.active_tasks}</p>
      <Gauge name="CPU" value={hw?.cpu_percent}/><MemoryGauge name="RAM" memory={hw?.ram}/>
      {hw?.gpus?.map((gpu,index)=><div className="gpu" key={gpu.name+index}><strong>{gpu.name}</strong><Gauge name="GPU" value={gpu.load} detail={gpu.load==null?'—':Math.round(gpu.load)+'%'+(gpu.temperature!=null?' · '+gpu.temperature+' °C':'')}/><MemoryGauge name="VRAM" memory={gpu.vram}/></div>)}
      {compute.viewer_enabled&&<button className="unload" onClick={openViewer}>Сетевой дашборд</button>}
    </>}
  </div></section><section className="panel"><header className="panel-header"><h2>Модели и движки</h2></header><div className="panel-body react-editor-body">
    <p className="secondary">{!compute?'Нет связи с ПК.':!compute.engine_control?'Разреши управление движками на ПК.':compute.busy?'Дождись завершения работы.':'Можно остановить только процесс, запущенный Lyra.'}</p>
    {([{key:'ollama',name:'Ollama',provider:compute?.ollama},{key:'rusting_strata',name:'RustingStrata',provider:compute?.rustingstrata}] as const).map(item=><div key={item.key} className="react-editor-body">
      <ProviderPanel name={item.name} provider={item.provider} rs={item.key==='rusting_strata'} labels={compute?.inference_model_labels}/>
      <div className="react-composer-actions"><button disabled={blocked||!!item.provider?.catalog||item.provider?.managed!==false} onClick={()=>void action.perform('/local/engine',{engine:item.key,action:'start'})}>Запустить</button><button className="unload" disabled={blocked||item.provider?.managed!==true} onClick={async()=>{if(await confirmAction('Остановить управляемый процесс движка на ПК?'))void action.perform('/local/engine',{engine:item.key,action:'stop'});}}>Остановить</button></div></div>)}
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div></section></div>;
}
export function ClientMcp({status}:{status?:Status}){
  const [config,setConfig]=useState('');
  const [error,setError]=useState('');
  const [pending,setPending]=useState(false);
  useEffect(()=>{if(!status)setConfig('');},[Boolean(status)]);
  async function reveal(){
    if(!status||pending)return;setPending(true);setError('');
    try{const data=await clientRequest<{token:string}>('/local/token',{});setConfig('LYRA_CLIENT_TOKEN='+data.token+'\n\n[mcp_servers.lyra]\nurl = "'+status.endpoint+'"\nbearer_token_env_var = "LYRA_CLIENT_TOKEN"');}
    catch(e){setError(e instanceof Error?e.message:String(e));}finally{setPending(false);}
  }
  return <section className="panel"><header className="panel-header"><h2>Локальный MCP</h2></header><div className="panel-body react-editor-body"><code>{status?.endpoint??'—'}</code><p className="secondary">HTTP MCP для Codex. Токен хранится в переменной LYRA_CLIENT_TOKEN.</p>
    {status&&config?<><pre className="react-message-text">{config}</pre><button className="unload" onClick={()=>setConfig('')}>Скрыть</button></>:<button className="unload" disabled={!status||pending} onClick={()=>void reveal()}>Показать настройки Codex</button>}
    {error&&<p className="settings-feedback" data-error="true">{error}</p>}
  </div></section>;
}
