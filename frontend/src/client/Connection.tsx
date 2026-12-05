import {useEffect,useState} from 'react';
import {useClientAction} from './state';
import {ComputerSlot} from './AdditionalComputers';
import {ApiNode,AddApiNode} from './ApiConnections';
import {WebuiSession} from './WebuiSession';
import type {Status} from './types';
import {occupied,nodeSummary} from './node-summary';

type Kind='choose'|'compute'|'openai'|'compatible'|'webui';
const kinds=[{id:'compute',name:'Lyra Compute',detail:'ПК · Ollama / RustingStrata'},{id:'openai',name:'OpenAI',detail:'Responses API'},{id:'compatible',name:'OpenAI-compatible',detail:'Chat Completions · свой сервер'},{id:'webui',name:'Open WebUI',detail:'Браузерный вход · Tether'}] as const;
export function ClientConnection({status,openViewer}:{status?:Status;openViewer(nodeId:string):void}){
 const [adding,setAdding]=useState<Kind>(),[slotId,setSlotId]=useState<number>();
 const [suggested,setSuggested]=useState<string>();
 const hintAction=useClientAction('connection-hints');
 const slots=status?.compute_nodes??[];
 const {compute:used,api:apis,native:webuiAdded,total,online}=nodeSummary(status);
 const free=slots.find(slot=>!occupied(slot)),webui=status?.webui_session;
 const active=slots.find(slot=>slot.slot===slotId);
 function close(){setAdding(undefined);setSlotId(undefined);setSuggested(undefined);}
 function choose(kind:Kind,endpoint?:string){setSuggested(endpoint);if(kind==='compute'){if(!free)return;setSlotId(free.slot);}setAdding(kind);}
 useEffect(()=>{if(adding==='compute'&&active?.compute_endpoint){setAdding(undefined);setSlotId(undefined);}},[adding,active?.compute_endpoint]);
 useEffect(()=>{if(adding==='webui'&&webui?.signed_in)setAdding(undefined);},[adding,webui?.signed_in]);
 return <section className="client-nodes">
  <div className="client-section-toolbar"><span className="secondary">{status?online+' из '+total+' онлайн':'Нет актуальных данных'}</span><button disabled={!status||!!adding} onClick={()=>setAdding('choose')}>+ Добавить</button></div>
  {status&&<>
   {adding==='choose'&&<section className="panel client-add-node"><header className="panel-header"><h3>Тип подключения</h3><button className="unload" onClick={close}>Отмена</button></header><div className="panel-body client-node-types">
    {kinds.map(k=><button key={k.id} className="unload" disabled={k.id==='compute'&&!free||k.id==='webui'&&webuiAdded} onClick={()=>choose(k.id)}><strong>{k.name}</strong><span className="secondary">{k.detail}</span></button>)}
   </div></section>}
   {adding==='compute'&&active&&<ComputerSlot key={'add:'+active.slot} slot={active} close={close} initialEndpoint={suggested}/>}
   {(adding==='openai'||adding==='compatible')&&<AddApiNode key={adding} status={status} protocol={adding} onClose={close}/>}
   {(webuiAdded||adding==='webui')&&<WebuiSession key="webui" status={status} onClose={adding==='webui'?close:undefined} initialOrigin={suggested}/>}
   {!adding&&status.connection_hints?.compute.filter(endpoint=>!used.some(slot=>slot.compute_endpoint===endpoint)).map(endpoint=><section className="panel" key={endpoint}><div className="panel-body react-editor-body"><strong>Импортированный Compute · {endpoint}</strong><p className="secondary">Нужно новое сопряжение. Старые токены и разрешения не перенесены.</p><div className="react-composer-actions"><button disabled={!free||hintAction.pending} onClick={()=>choose('compute',endpoint)}>Подключить</button><button className="unload" disabled={hintAction.pending} onClick={()=>void hintAction.perform('/local/connection-hints',{action:'dismiss_compute',endpoint})}>Убрать</button></div></div></section>)}
   {!adding&&!webuiAdded&&status.connection_hints?.webui&&<section className="panel"><div className="panel-body react-editor-body"><strong>Импортированный Open WebUI · {status.connection_hints.webui.origin}</strong><div className="react-composer-actions"><button onClick={()=>choose('webui',status.connection_hints?.webui?.origin)}>Войти</button><button className="unload" disabled={hintAction.pending} onClick={()=>void hintAction.perform('/local/connection-hints',{action:'dismiss_webui'})}>Убрать</button></div></div></section>}
   {!adding&&webuiAdded&&status.connection_hints?.webui&&status.connection_hints.webui.origin!==webui?.origin&&<section className="panel"><div className="panel-body react-editor-body"><strong>Импортированный Open WebUI · {status.connection_hints.webui.origin}</strong><p className="secondary">Настройки сохранены. Для входа на этот сервер сначала заверши текущую сессию.</p><button className="unload" disabled={hintAction.pending} onClick={()=>void hintAction.perform('/local/connection-hints',{action:'dismiss_webui'})}>Убрать</button></div></section>}
   {hintAction.error&&<p className="settings-feedback" data-error="true">{hintAction.error}</p>}
   {used.filter(slot=>slot.slot!==slotId).map(slot=><ComputerSlot key={slot.slot} slot={slot} openViewer={slot.node_id?()=>openViewer(slot.node_id!):undefined}/>)}
   {apis.map(connection=><ApiNode key={connection.id} connection={connection} status={status}/>)}
   {!total&&!adding&&!status.connection_hints?.compute.length&&!status.connection_hints?.webui&&<section className="panel client-empty"><div className="panel-body"><h3>Добавь первую ноду</h3><p className="secondary">Подключи свой компьютер или внешний API.</p></div></section>}
  </>}
 </section>;
}
