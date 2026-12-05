import {useEffect,useState} from 'react';
import {computeEndpoint,defaultPort} from '../state/endpoint';
import {confirmAction} from '../components/confirm';
import {useClientAction} from './state';
import {Gauge,MemoryGauge,ProviderPanel} from './Resources';
import type {ComputeSlot} from './types';
import {NodeCard} from './NodeCard';

export function ComputerSlot({slot,close,openViewer,initialEndpoint}:{slot:ComputeSlot;close?():void;openViewer?():void;initialEndpoint?:string}){
 const engineAction=useClientAction('node-engines-'+slot.slot);
 const action=useClientAction('compute-slot-'+slot.slot),path='/local/compute-slots/'+slot.slot;
 const [ip,setIp]=useState(initialEndpoint?.split(':')[0]??''),[port,setPort]=useState(initialEndpoint?.split(':')[1]??String(defaultPort)),[code,setCode]=useState('');
 const [checked,setChecked]=useState<{endpoint:string;until:number}>(),[now,setNow]=useState(Date.now);
 const [relocate,setRelocate]=useState<string>();
 const address=computeEndpoint(ip.trim(),port),paired=Boolean(slot.compute_endpoint);
 const locked=action.pending||slot.pairing_busy||slot.failed_cleanup;
 const verified=!!checked&&checked.endpoint===address&&checked.until>now&&slot.probed_endpoint===address;
 useEffect(()=>{if(!checked)return;const timer=setInterval(()=>setNow(Date.now()),1000);return()=>clearInterval(timer);},[checked]);
 useEffect(()=>{if(paired||slot.credential_error||checked&&checked.until<=now){setChecked(undefined);setCode('');}},[paired,slot.credential_error,checked,now]);
 function reset(){setChecked(undefined);setCode('');}
 async function probe(){reset();const result=await action.perform(path,{action:'probe',endpoint:address});if(result.ok){const time=Date.now();setNow(time);setChecked({endpoint:address,until:time+300000});}}
 async function pair(){if(!verified||!checked||checked.until<=Date.now()||locked||!/^[A-HJ-NP-Z2-9]{3}-[A-HJ-NP-Z2-9]{3}$/.test(code))return;const submitted=code;setCode('');if((await action.perform(path,{action:'pair',endpoint:address,code:submitted})).ok)reset();}
 const compute=slot.online?slot.compute_status:undefined;
 return <NodeCard name={paired?'Compute · '+(slot.slot+1):'Новый Compute'} type="Lyra Compute" state={slot.failed_cleanup?'Требует перезапуска':slot.pairing_busy?'Подключение…':slot.credential_error?'Ошибка сопряжения':slot.online?'В сети':paired?'Не в сети':'Новое подключение'} address={slot.compute_endpoint} expanded={!paired} tone={slot.failed_cleanup||slot.credential_error?'error':slot.online?'ready':undefined}>
  {paired&&<>
   <div className="react-composer-actions"><button className="unload" disabled={locked||slot.credential_error} onClick={async()=>{if(!slot.online||await confirmAction('Переподключиться? Работа на этой ноде может быть остановлена.'))void action.perform(path,{action:'reconnect'});}}>Переподключиться</button><button className="unload" disabled={locked||slot.credential_error} onClick={()=>setRelocate(slot.compute_endpoint??'')}>Изменить адрес</button></div>
   {relocate!==undefined&&<form className="react-editor-body" onSubmit={async e=>{e.preventDefault();const [host,p]=relocate.trim().split(':');if(locked||!computeEndpoint(host,p)||!await confirmAction('Переподключиться к этой ноде по новому адресу?'))return;if((await action.perform(path,{action:'relocate',endpoint:relocate.trim()})).ok)setRelocate(undefined);}}><label>Новый адрес<input value={relocate} onChange={e=>setRelocate(e.target.value)}/></label><div className="react-composer-actions"><button disabled={locked}>Сохранить</button><button type="button" className="unload" onClick={()=>setRelocate(undefined)}>Отмена</button></div></form>}
   {compute&&<><div className="client-compute-section react-editor-body"><div className="client-item-title"><strong>Ресурсы</strong><span className="secondary">{compute.busy?'Вычисление…':'Готов'}</span></div><div className="client-resource-grid"><Gauge name="CPU" value={compute.hardware?.cpu_percent}/><MemoryGauge name="RAM" memory={compute.hardware?.ram}/>{compute.hardware?.gpus?.map((gpu,i)=><div className="client-gpu-metrics" key={i}><strong>{gpu.name}</strong><Gauge name="GPU" value={gpu.load} detail={(gpu.load==null?'—':Math.round(gpu.load)+'%')+(gpu.temperature==null?'':' · '+gpu.temperature+' °C')}/><MemoryGauge name="VRAM" memory={gpu.vram}/></div>)}</div></div><div className="client-compute-section react-editor-body"><strong>Движки и модели</strong><p className="secondary">Параллельность: 1 поток на парное соединение Client. Ограничения памяти и движков проверяются на Compute.</p>{([{key:'ollama',name:'Ollama',provider:compute.ollama},{key:'rusting_strata',name:'RustingStrata',provider:compute.rustingstrata}] as const).map(item=><div key={item.key} className="client-compute-provider react-editor-body">
    <ProviderPanel name={item.name} provider={item.provider} rs={item.key==='rusting_strata'} labels={compute.inference_model_labels}/>
    <div className="react-composer-actions"><button className="unload" disabled={locked||engineAction.pending||!slot.node_id||!compute.engine_control||compute.busy||!!item.provider?.catalog||item.provider?.managed!==false} onClick={()=>void engineAction.perform('/local/engine',{node_id:slot.node_id,engine:item.key,action:'start'})}>Запустить</button><button className="unload" disabled={locked||engineAction.pending||!slot.node_id||!compute.engine_control||compute.busy||item.provider?.managed!==true} onClick={async()=>{if(await confirmAction('Остановить управляемый процесс этой ноды?'))void engineAction.perform('/local/engine',{node_id:slot.node_id,engine:item.key,action:'stop'});}}>Остановить</button></div>
    </div>)}{engineAction.error&&<p className="settings-feedback" data-error="true">{engineAction.error}</p>}</div>{compute.viewer_enabled&&openViewer&&<button className="unload" onClick={openViewer}>Сетевой дашборд</button>}</>}
  </>}
  {!paired&&!slot.credential_error&&<>
   <form className="react-editor-body" onSubmit={e=>{e.preventDefault();if(!locked&&address)void probe();}}><label>IP-адрес<input value={ip} disabled={locked} onChange={e=>{setIp(e.target.value);reset();}} placeholder="192.168.1.11"/></label><label>Порт<input type="number" min={1} max={65535} value={port} disabled={locked} onChange={e=>{setPort(e.target.value);reset();}}/></label><button disabled={locked||!address}>{verified?'Проверить повторно':'Проверить соединение'}</button></form>
   {verified&&<form className="react-editor-body" onSubmit={e=>{e.preventDefault();void pair();}}><label>Код с вычислительного ПК<input autoComplete="off" spellCheck={false} value={code} disabled={locked} onChange={e=>{const next=e.target.value.toUpperCase().replace(/[^A-HJ-NP-Z2-9]/g,'').slice(0,6);setCode(next.length>3?next.slice(0,3)+'-'+next.slice(3):next);}} placeholder="XXX-XXX"/></label><button disabled={locked||!/^[A-HJ-NP-Z2-9]{3}-[A-HJ-NP-Z2-9]{3}$/.test(code)}>Подключить</button></form>}
   {close&&<button className="unload" disabled={locked} onClick={close}>Отмена</button>}
  </>}
  {(paired||slot.credential_error)&&<button className="unload" disabled={locked} onClick={async()=>{if(await confirmAction('Забыть эту ноду? Текущая работа может быть остановлена. Отзови старое сопряжение также на ПК.'))void action.perform(path,{action:'forget'});}}>Удалить подключение</button>}
  {(action.error||slot.error)&&<p className="settings-feedback" data-error="true" role="alert">{action.error||slot.error}</p>}
 </NodeCard>;
}
