import {useEffect,useState} from 'react';
import {ComputerSlot} from './AdditionalComputers';
import {ApiNode,AddApiNode} from './ApiConnections';
import {WebuiSession} from './WebuiSession';
import type {Status} from './types';

type Kind='compute'|'openai'|'compatible'|'webui';
const occupied=(slot:NonNullable<Status['compute_nodes']>[number])=>Boolean(slot.compute_endpoint||slot.credential_error||slot.failed_cleanup||slot.pairing_busy);
export function ClientConnection({status,openViewer}:{status?:Status;openViewer(nodeId:string):void}){
 const [adding,setAdding]=useState<Kind>(),[slotId,setSlotId]=useState<number>();
 const slots=status?.compute_nodes??[];
 const used=slots.filter(occupied);
 const free=slots.find(slot=>!occupied(slot));
 const apis=status?.api_connections??[];
 const webui=status?.webui_session;
 const webuiAdded=Boolean(webui?.signed_in||webui?.login_pending);
 const active=slots.find(slot=>slot.slot===slotId);
 function close(){setAdding(undefined);setSlotId(undefined);}
 useEffect(()=>{if(adding==='compute'&&active?.compute_endpoint){setAdding(undefined);setSlotId(undefined);}},[adding,active?.compute_endpoint]);
 useEffect(()=>{if(adding==='webui'&&webui?.signed_in)setAdding(undefined);},[adding,webui?.signed_in]);
 return <section className="panel"><header className="panel-header"><h2>Ноды</h2><span className="secondary">{status?used.length+apis.length+Number(webuiAdded):'—'}</span><button disabled={!status||!!adding} onClick={()=>setAdding('compute')}>+ Добавить</button></header>
  <div className="panel-body react-editor-body">
   {!status?<p className="secondary">Нет актуальных данных.</p>:<>
    {used.filter(slot=>slot.slot!==slotId).map(slot=><ComputerSlot key={slot.slot} slot={slot} openViewer={slot.node_id?()=>openViewer(slot.node_id!):undefined}/>)}
    {apis.map(connection=><ApiNode key={connection.id} connection={connection} status={status}/>)}
    {webuiAdded&&<WebuiSession key="webui" status={status} onClose={adding==='webui'?close:undefined}/>}
    {!used.length&&!apis.length&&!webuiAdded&&!adding&&<p className="secondary">Нет подключённых нод.</p>}
    {adding&&<section className="client-item react-editor-body">
      <label>Тип ноды<select value={adding} disabled={slotId!==undefined||webui?.login_pending} onChange={e=>setAdding(e.target.value as Kind)}>
       <option value="compute">Lyra Compute</option>
       <option value="openai">OpenAI</option>
       <option value="compatible">OpenAI-compatible</option>
       <option value="webui" disabled={webuiAdded&&adding!=='webui'}>Open WebUI / Tether</option>
      </select></label>
      {adding==='compute'&&(active?<ComputerSlot key={active.slot} slot={active} close={close} openViewer={active.node_id?()=>openViewer(active.node_id!):undefined}/>:<><button disabled={!free} onClick={()=>setSlotId(free?.slot)}>Подключить Compute</button>{!free&&<p className="secondary">Все слоты Compute заняты.</p>}</>)}
      {(adding==='openai'||adding==='compatible')&&<AddApiNode key={adding} status={status} protocol={adding} onClose={close}/>}
      {adding==='webui'&&!webuiAdded&&<WebuiSession status={status} onClose={close}/>}
      {adding==='compute'&&slotId===undefined&&<button className="unload" onClick={close}>Отмена</button>}
    </section>}
   </>}
  </div>
 </section>;
}
