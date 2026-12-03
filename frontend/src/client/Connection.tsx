import {confirmAction} from '../components/confirm';
import {useState,useEffect} from 'react';
import {endpoint,defaultPort} from '../state/endpoint';
import {useClientAction} from './state';
import type {Status} from './types';
import {AdditionalComputers} from './AdditionalComputers';
function pairingCode(value:string){const code=value.toUpperCase().replace(/[^A-HJ-NP-Z2-9]/g,'').slice(0,6);return code.length>3?code.slice(0,3)+'-'+code.slice(3):code;}
export function ClientConnection({status}:{status?:Status}){
  const action=useClientAction('pairing');
  const [ip,setIp]=useState(''),[port,setPort]=useState(String(defaultPort)),[code,setCode]=useState('');
  const [checked,setChecked]=useState<{endpoint:string;until:number}>();
  const [relocate,setRelocate]=useState<string>();
  const [now,setNow]=useState(Date.now);
  const address=endpoint(ip.trim(),port);
  const paired=Boolean(status?.compute_endpoint);
  const locked=!status||action.pending||status.pairing_busy||status.failed_cleanup;
  const verified=!!checked&&checked.endpoint===address&&checked.until>now&&status?.probed_endpoint===address;
  useEffect(()=>{if(!checked)return;setNow(Date.now());const timer=setInterval(()=>setNow(Date.now()),1000);return()=>clearInterval(timer);},[checked]);
  useEffect(()=>{if(!status||paired||status.credential_error||checked&&checked.until<=now){setChecked(undefined);setCode('');}},[Boolean(status),paired,status?.credential_error,checked,now]);
  function change(){setChecked(undefined);setCode('');}
  async function probe(){
    setChecked(undefined);setCode('');
    const result=await action.perform('/local/probe',{endpoint:address});
    if(result.ok){const time=Date.now();setNow(time);setChecked({endpoint:address,until:time+300000});}
  }
  return <><section className="panel"><header className="panel-header"><h2>Основной Compute</h2></header><div className="panel-body react-editor-body">
    <p className="secondary">Текущий исполнитель проектов и задач. Настройки моделей и движков хранятся на самом ПК.</p>
    {status?.execution_nodes?.filter(node=>node.slot===0||node.slot===undefined).map(node=><div key={node.id} className="client-item"><div className="client-item-title"><strong>{node.name}</strong><span className="secondary">{node.status==='ready'?'Подключена':'Не в сети'}</span></div><code>{node.endpoint}</code><span className="secondary">{node.providers.join(' · ')}</span></div>)}
    {!paired&&!status?.credential_error&&<>
      <div className="lyra-pairing-steps" aria-label="Этапы сопряжения"><span data-active={!verified}>1 · Проверка адреса</span><span data-active={verified}>2 · Код сопряжения</span></div>
      <form className="react-editor-body" onSubmit={e=>{e.preventDefault();if(!locked&&address)void probe();}}>
        <strong>1. Адрес компьютера</strong>
        <label>IP-адрес Compute<input type="text" value={ip} disabled={locked} onChange={e=>{setIp(e.target.value);change();}} placeholder="192.168.1.10"/></label>
        <label>Порт<input type="number" min={1} max={65535} value={port} disabled={locked} onChange={e=>{setPort(e.target.value);change();}}/></label>
        <button type="submit" disabled={locked||!address}>{action.pending&&!verified?'Проверяем…':verified?'Проверить повторно':'Проверить соединение'}</button>{verified&&<p className="secondary" role="status">Соединение подтверждено. Код можно ввести в течение {Math.max(0,Math.ceil((checked!.until-now)/1000))} с.</p>}
      </form>
      {verified&&<form className="react-editor-body" onSubmit={async e=>{e.preventDefault();if(locked||!verified||!checked||checked.until<=Date.now()||!/^[A-HJ-NP-Z2-9]{3}-[A-HJ-NP-Z2-9]{3}$/.test(code))return;const submitted=code;setCode('');if((await action.perform('/local/pair',{endpoint:address,code:submitted})).ok)setChecked(undefined);}}>
        <strong>2. Код сопряжения</strong><p className="secondary">Создай код на вычислительном ПК и введи его здесь.</p>
        <input aria-label="Код сопряжения" type="text" value={code} autoComplete="off" spellCheck={false} disabled={locked} onChange={e=>setCode(pairingCode(e.target.value))} placeholder="XXX-XXX"/>
        <button type="submit" disabled={locked||!/^[A-HJ-NP-Z2-9]{3}-[A-HJ-NP-Z2-9]{3}$/.test(code)}>Подключиться</button></form>}
    </>}
    {(paired||status?.credential_error)&&<div className="react-composer-actions">
      {paired&&!status?.credential_error&&<><button disabled={locked} onClick={async()=>{if(!['ready','syncing'].includes(status?.transport??'')||await confirmAction('Переподключиться? Текущая удалённая работа будет остановлена.'))void action.perform('/local/reconnect',{});}}>Переподключиться</button><button className="unload" disabled={locked} onClick={()=>setRelocate(status?.compute_endpoint??'')}>Изменить адрес</button></>}
      <button className="unload" disabled={locked} onClick={async()=>{if(await confirmAction('Забыть ПК? Текущая работа будет остановлена. Старое сопряжение нужно отозвать также на ПК.'))void action.perform('/local/forget',{});}}>{status?.credential_error?'Сбросить сопряжение':'Забыть устройство'}</button>
    </div>}
    {paired&&relocate!==undefined&&<form className="react-editor-body" onSubmit={async e=>{e.preventDefault();const [host,port]=relocate.trim().split(':');if(!endpoint(host,port)||locked||!await confirmAction('Переподключиться к тому же ПК по новому адресу?'))return;if((await action.perform('/local/endpoint',{endpoint:relocate.trim()})).ok)setRelocate(undefined);}}>
      <label>Новый адрес<input type="text" value={relocate} onChange={e=>setRelocate(e.target.value)}/></label>
      <button type="submit" disabled={locked}>Подключиться</button><button type="button" className="unload" disabled={locked} onClick={()=>setRelocate(undefined)}>Отмена</button></form>}
    <hr/><strong>Доступ к файлам</strong>
    <p className="secondary">{status?.failed_cleanup?'Доступ заблокирован после ошибки завершения. Проверь локальные задачи и перезапусти клиент.':status?.access_error?'Состояние доступа повреждено.':'Доступ ограничен зарегистрированными проектами.'}</p>
    {status&&!status.workspace_access&&!status.credential_error&&!status.access_error&&!status.failed_cleanup&&<button disabled={locked} onClick={async()=>{if(await confirmAction('Разрешить доступ к включённым проектам основному ПК и явно разрешённым дополнительным нодам?'))void action.perform('/local/access',{enabled:true});}}>Восстановить доступ</button>}
    {status?.workspace_access&&<button className="unload" disabled={locked} onClick={async()=>{if(await confirmAction('Отключить доступ всех вычислительных нод к файлам?'))void action.perform('/local/access',{enabled:false});}}>Отключить доступ</button>}
    {status?.access_error&&<button className="unload" disabled={!status||action.pending} onClick={()=>void action.perform('/local/access',{enabled:false})}>Сбросить повреждённое состояние доступа</button>}
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div></section><AdditionalComputers status={status}/></>;
}
