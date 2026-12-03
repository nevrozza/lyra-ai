import {useEffect,useState} from 'react';
import {ComputerSlot} from './AdditionalComputers';
import {ApiNode,AddApiNode} from './ApiConnections';
import {WebuiSession} from './WebuiSession';
import type {Status} from './types';
import {occupied,nodeSummary} from './node-summary';

type Kind='choose'|'compute'|'openai'|'compatible'|'webui';
const kinds=[{id:'compute',name:'Lyra Compute',detail:'ПК · Ollama / RustingStrata'},{id:'openai',name:'OpenAI',detail:'Responses API'},{id:'compatible',name:'OpenAI-compatible',detail:'Chat Completions · свой сервер'},{id:'webui',name:'Open WebUI',detail:'Браузерный вход · Tether'}] as const;
export function ClientConnection({status,openViewer}:{status?:Status;openViewer(nodeId:string):void}){
 const [adding,setAdding]=useState<Kind>(),[slotId,setSlotId]=useState<number>();
 const slots=status?.compute_nodes??[];
 const {compute:used,api:apis,native:webuiAdded,total,online}=nodeSummary(status);
 const free=slots.find(slot=>!occupied(slot)),webui=status?.webui_session;
 const active=slots.find(slot=>slot.slot===slotId);
 function close(){setAdding(undefined);setSlotId(undefined);}
 function choose(kind:Kind){if(kind==='compute'){if(!free)return;setSlotId(free.slot);}setAdding(kind);}
 useEffect(()=>{if(adding==='compute'&&active?.compute_endpoint){setAdding(undefined);setSlotId(undefined);}},[adding,active?.compute_endpoint]);
 useEffect(()=>{if(adding==='webui'&&webui?.signed_in)setAdding(undefined);},[adding,webui?.signed_in]);
 return <section className="client-nodes">
  <div className="client-section-toolbar"><span className="secondary">{status?online+' из '+total+' онлайн':'Нет актуальных данных'}</span><button disabled={!status||!!adding} onClick={()=>setAdding('choose')}>+ Добавить</button></div>
  {status&&<>
   {adding==='choose'&&<section className="panel client-add-node"><header className="panel-header"><h3>Тип подключения</h3><button className="unload" onClick={close}>Отмена</button></header><div className="panel-body client-node-types">
    {kinds.map(k=><button key={k.id} className="unload" disabled={k.id==='compute'&&!free||k.id==='webui'&&webuiAdded} onClick={()=>choose(k.id)}><strong>{k.name}</strong><span className="secondary">{k.detail}</span></button>)}
   </div></section>}
   {adding==='compute'&&active&&<ComputerSlot key={'add:'+active.slot} slot={active} close={close}/>}
   {(adding==='openai'||adding==='compatible')&&<AddApiNode key={adding} status={status} protocol={adding} onClose={close}/>}
   {(webuiAdded||adding==='webui')&&<WebuiSession key="webui" status={status} onClose={adding==='webui'?close:undefined}/>}
   {used.filter(slot=>slot.slot!==slotId).map(slot=><ComputerSlot key={slot.slot} slot={slot} openViewer={slot.node_id?()=>openViewer(slot.node_id!):undefined}/>)}
   {apis.map(connection=><ApiNode key={connection.id} connection={connection} status={status}/>)}
   {!total&&!adding&&<section className="panel client-empty"><div className="panel-body"><h3>Добавь первую ноду</h3><p className="secondary">Подключи свой компьютер или внешний API.</p><button onClick={()=>setAdding('choose')}>Добавить ноду</button></div></section>}
  </>}
 </section>;
}
