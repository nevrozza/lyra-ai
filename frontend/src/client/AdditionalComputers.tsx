import {useEffect,useState} from 'react';
import {endpoint,defaultPort} from '../state/endpoint';
import {confirmAction} from '../components/confirm';
import {useClientAction} from './state';
import {Gauge,MemoryGauge,ProviderPanel} from './Resources';
import type {ComputeSlot,Status} from './types';

function ComputerSlot({slot,close}:{slot:ComputeSlot;close?():void}){
 const action=useClientAction('compute-slot-'+slot.slot),path='/local/compute-slots/'+slot.slot;
 const [ip,setIp]=useState(''),[port,setPort]=useState(String(defaultPort)),[code,setCode]=useState('');
 const [checked,setChecked]=useState<{endpoint:string;until:number}>(),[now,setNow]=useState(Date.now);
 const [relocate,setRelocate]=useState<string>();
 const address=endpoint(ip.trim(),port),paired=Boolean(slot.compute_endpoint);
 const locked=action.pending||slot.pairing_busy||slot.failed_cleanup;
 const verified=!!checked&&checked.endpoint===address&&checked.until>now&&slot.probed_endpoint===address;
 useEffect(()=>{if(!checked)return;const timer=setInterval(()=>setNow(Date.now()),1000);return()=>clearInterval(timer);},[checked]);
 useEffect(()=>{if(paired||slot.credential_error||checked&&checked.until<=now){setChecked(undefined);setCode('');}},[paired,slot.credential_error,checked,now]);
 function reset(){setChecked(undefined);setCode('');}
 async function probe(){reset();const result=await action.perform(path,{action:'probe',endpoint:address});if(result.ok){const time=Date.now();setNow(time);setChecked({endpoint:address,until:time+300000});}}
 async function pair(){if(!verified||!checked||checked.until<=Date.now()||locked||!/^[A-HJ-NP-Z2-9]{3}-[A-HJ-NP-Z2-9]{3}$/.test(code))return;const submitted=code;setCode('');if((await action.perform(path,{action:'pair',endpoint:address,code:submitted})).ok)reset();}
 const compute=slot.online?slot.compute_status:undefined;
 return <div className="client-item react-editor-body">
  <div className="client-item-title"><strong>Compute · {slot.slot+1}</strong><span className="secondary">{slot.online?'Подключён':paired?'Не в сети':'Новое подключение'}</span></div>
  {paired&&<><code>{slot.compute_endpoint}</code><p className="secondary">Доступ к рабочим папкам выдаётся отдельно в настройках проектов. Без разрешения доступен только просмотр моделей и настроек.</p>
   <div className="react-composer-actions"><button disabled={locked||slot.credential_error} onClick={()=>void action.perform(path,{action:'reconnect'})}>Переподключиться</button><button className="unload" disabled={locked||slot.credential_error} onClick={()=>setRelocate(slot.compute_endpoint??'')}>Изменить адрес</button></div>
   {relocate!==undefined&&<form className="react-editor-body" onSubmit={async e=>{e.preventDefault();const [host,p]=relocate.trim().split(':');if(locked||!endpoint(host,p))return;if((await action.perform(path,{action:'relocate',endpoint:relocate.trim()})).ok)setRelocate(undefined);}}><label>Новый адрес<input value={relocate} onChange={e=>setRelocate(e.target.value)}/></label><div className="react-composer-actions"><button disabled={locked}>Сохранить</button><button type="button" className="unload" onClick={()=>setRelocate(undefined)}>Отмена</button></div></form>}
   {compute&&<details><summary>Ресурсы и модели</summary><div className="react-editor-body"><Gauge name="CPU" value={compute.hardware?.cpu_percent}/><MemoryGauge name="RAM" memory={compute.hardware?.ram}/>{compute.hardware?.gpus?.map((gpu,i)=><div key={i}><strong>{gpu.name}</strong><Gauge name="GPU" value={gpu.load}/><MemoryGauge name="VRAM" memory={gpu.vram}/></div>)}<ProviderPanel name="Ollama" provider={compute.ollama} rs={false} labels={compute.inference_model_labels}/><ProviderPanel name="RustingStrata" provider={compute.rustingstrata} rs labels={compute.inference_model_labels}/></div></details>}
  </>}
  {!paired&&!slot.credential_error&&<>
   <form className="react-editor-body" onSubmit={e=>{e.preventDefault();if(!locked&&address)void probe();}}><label>IP-адрес<input value={ip} disabled={locked} onChange={e=>{setIp(e.target.value);reset();}} placeholder="192.168.1.11"/></label><label>Порт<input type="number" min={1} max={65535} value={port} disabled={locked} onChange={e=>{setPort(e.target.value);reset();}}/></label><button disabled={locked||!address}>{verified?'Проверить повторно':'Проверить соединение'}</button></form>
   {verified&&<form className="react-editor-body" onSubmit={e=>{e.preventDefault();void pair();}}><label>Код с вычислительного ПК<input autoComplete="off" spellCheck={false} value={code} disabled={locked} onChange={e=>{const next=e.target.value.toUpperCase().replace(/[^A-HJ-NP-Z2-9]/g,'').slice(0,6);setCode(next.length>3?next.slice(0,3)+'-'+next.slice(3):next);}} placeholder="XXX-XXX"/></label><button disabled={locked||!/^[A-HJ-NP-Z2-9]{3}-[A-HJ-NP-Z2-9]{3}$/.test(code)}>Подключить</button></form>}
   {close&&<button className="unload" disabled={locked} onClick={close}>Отмена</button>}
  </>}
  {(paired||slot.credential_error)&&<button className="unload" disabled={locked} onClick={async()=>{if(await confirmAction('Забыть этот компьютер? Отзови старое сопряжение также на ПК.'))void action.perform(path,{action:'forget'});}}>Забыть ПК</button>}
  {(action.error||slot.error)&&<p className="settings-feedback" data-error="true" role="alert">{action.error||slot.error}</p>}
 </div>;
}
export function AdditionalComputers({status}:{status?:Status}){
 const [adding,setAdding]=useState<number>();
 const slots=status?.compute_slots??[];
 const used=slots.filter(s=>s.compute_endpoint||s.credential_error||s.failed_cleanup||s.pairing_busy);
 const free=slots.find(s=>!used.some(u=>u.slot===s.slot));
 const active=slots.find(s=>s.slot===adding);
 useEffect(()=>{if(active?.compute_endpoint)setAdding(undefined);},[active?.compute_endpoint]);
 return <section className="panel"><header className="panel-header"><h2>Дополнительные ПК</h2><span className="secondary">{used.length} / {slots.length}</span></header><div className="panel-body react-editor-body">
  <p className="secondary">Подключай другие Compute для мониторинга и делегирования задач через Client. Разрешай доступ только к выбранным проектам.</p>
  {used.filter(s=>s.slot!==adding).map(slot=><ComputerSlot key={slot.slot} slot={slot}/>)}
  {active&&<ComputerSlot key={active.slot} slot={active} close={()=>setAdding(undefined)}/>}
  {!active&&<button disabled={!free} onClick={()=>setAdding(free?.slot)}>+ Подключить ПК</button>}
 </div></section>;
}
