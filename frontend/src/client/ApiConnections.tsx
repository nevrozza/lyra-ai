import {useState} from 'react';
import {useClientAction} from './state';
import {confirmAction} from '../components/confirm';
import type {Status,ApiProtocol,ApiConnection} from './types';
import {ApiChat} from './ApiChat';
import {NodeCard} from './NodeCard';
import {ConcurrencySettings} from './ConcurrencySettings';

export function ApiNode({connection:p,status}:{connection:ApiConnection;status:Status}){
 const action=useClientAction('api-node-'+p.id);
 const [chatId,setChatId]=useState<string>();
 const [editKey,setEditKey]=useState(false),[newKey,setNewKey]=useState('');
 const [context,setContext]=useState(String(p.pi_context_tokens??8192));
 const [manualDraft,setManualDraft]=useState<string>();
 const manual=(p.manual_models??[]).length>0;
 const modelText=manualDraft??(p.manual_models??[]).join('\n');
 const manualIds=[...new Set(modelText.split(/\r?\n/).map(x=>x.trim()).filter(Boolean))].sort();
 const modelsBusy=action.pending||p.probing||p.assignment_active||p.chat_active;
 const validManual=manualIds.length<=1000&&manualIds.every(x=>new TextEncoder().encode(x).length<=512&&!/[\x00-\x1f\x7f-\x9f]/.test(x));
 const tokens=Number(context);
 const contextValid=Number.isInteger(tokens)&&tokens>=1024&&tokens<=1048576;
 const disabled=action.pending;
 return <NodeCard name={p.name} type={p.protocol==='openai'?'OpenAI · Responses API':'OpenAI-compatible · Chat Completions'} state={p.assignment_active?'Задача оркестратора…':p.chat_active?'Генерация…':p.probing?'Проверка…':p.needs_key?'Требуется API-ключ':manual?'Модели вручную · не проверены':p.models===null?'Не проверено':p.models.length+' моделей'} address={p.base_url}>
    {p.needs_key&&<p className="secondary">Профиль перенесён без ключа. Введи новый ключ перед получением моделей.</p>}
    <div className="react-composer-actions"><button disabled={disabled||p.needs_key||p.probing||p.assignment_active||p.chat_active||manual} onClick={()=>void action.perform('/local/api-connections/probe',{id:p.id})}>Получить модели</button><button disabled={disabled||(!p.models?.length&&!p.chat_active&&chatId!==p.id)} onClick={()=>setChatId(old=>old===p.id?undefined:p.id)}>{chatId===p.id?'Скрыть чат':'Чат'}</button><button className="unload" disabled={disabled||p.probing||p.chat_active||p.assignment_active} onClick={async()=>{if(await confirmAction('Удалить подключение и сохранённый ключ?'))void action.perform('/local/api-connections/remove',{id:p.id});}}>Удалить</button></div>
    <button className="unload" disabled={disabled||p.probing||p.assignment_active||p.chat_active} onClick={()=>{setNewKey('');setEditKey(v=>!v);}}>{editKey?'Отмена':p.needs_key?'Ввести API-ключ':'Изменить API-ключ'}</button>
    {editKey&&<form className="react-editor-body" onSubmit={async ev=>{ev.preventDefault();if(disabled||!newKey.trim()&&p.protocol==='openai')return;const key=newKey;setNewKey('');if((await action.perform('/local/api-connections/key',{id:p.id,api_key:key})).ok)setEditKey(false);}}><label>Новый ключ<input type="password" autoComplete="new-password" maxLength={2048} value={newKey} onChange={ev=>setNewKey(ev.target.value)}/></label><p className="secondary">После изменения получи модели заново, если используешь автоматический список. Ручной список сохраняется. Пустое значение удаляет ключ у compatible API.</p><button disabled={disabled||p.protocol==='openai'&&!newKey.trim()}>Сохранить ключ</button></form>}
    {p.protocol!=='openai'&&<details open={manualDraft!==undefined||manual||p.models===null}><summary>Модели вручную</summary><form className="react-editor-body" onSubmit={async e=>{e.preventDefault();if(modelsBusy||!validManual)return;if((await action.perform('/local/api-connections/manual-models',{id:p.id,models:manualIds})).ok)setManualDraft(undefined);}}>
     <label>Model ID (по одному на строку)<textarea rows={3} value={modelText} onChange={e=>setManualDraft(e.target.value)} disabled={modelsBusy} placeholder="vendor/model-name" maxLength={513000}/></label>
     <p className="secondary">Ручной список заменяет автоматический. Запрос /models не нужен; доступность и поддержку инструментов проверь в чате. Очисти список и сохрани, чтобы вернуться к автоматическому получению моделей.</p>
     <button disabled={modelsBusy||!validManual||JSON.stringify(manualIds)===JSON.stringify(p.manual_models??[])}>Сохранить список</button>
    </form></details>}
    {<div className="react-editor-body"><label>Контекст Pi (токены)<input type="number" min={1024} max={1048576} step={1024} value={context} onChange={e=>setContext(e.target.value)} disabled={disabled||p.assignment_active||p.chat_active||p.probing}/></label>
    <p className="secondary">Локальная настройка окна контекста. Укажи поддерживаемое моделью значение; API не сообщает его автоматически.</p>
    <button className="unload" disabled={disabled||p.assignment_active||p.chat_active||p.probing||!contextValid||tokens===(p.pi_context_tokens??8192)} onClick={()=>void action.perform('/local/api-connections/pi-context',{id:p.id,tokens})}>Сохранить контекст</button></div>}
    <ConcurrencySettings max={p.max_slots??1} active={p.active_slots??Number(!!p.assignment_active||!!p.chat_active)} free={p.free_slots} cooldown={p.cooldown_seconds} disabled={disabled||p.probing||!!p.assignment_active||!!p.chat_active} onSave={max_slots=>action.perform('/local/api-connections/concurrency',{id:p.id,max_slots})}/>
    {chatId===p.id&&<ApiChat key={p.id} connection={p} status={status}/>}
    {p.models!==null&&<details><summary>Модели ({p.models.length})</summary><div className="react-editor-body">{p.models.map(id=><code key={id}>{id}</code>)}</div></details>}
   {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </NodeCard>;
}

export function AddApiNode({status,protocol,onClose}:{status:Status;protocol:ApiProtocol;onClose():void}){
 const action=useClientAction('add-api-node');
 const [name,setName]=useState(''),[base,setBase]=useState(''),[key,setKey]=useState('');
 const disabled=!status||action.pending;
 return <NodeCard name="Новое подключение" type={protocol==='openai'?'OpenAI':'OpenAI-compatible'} state="Настройка" expanded>
 <form className="react-editor-body" onSubmit={async e=>{e.preventDefault();if(disabled||!name.trim()||(protocol==='openai'?!key.trim():!base.trim()))return;const payload={name:name.trim(),protocol,base_url:protocol==='openai'?'':base.trim(),api_key:key};setKey('');if((await action.perform('/local/api-connections',payload)).ok){onClose();}}}>
    <label>Название<input value={name} onChange={e=>setName(e.target.value)} maxLength={120}/></label>
    
    {protocol==='openai'?<code>https://api.openai.com/v1</code>:<label>Base URL<input value={base} onChange={e=>setBase(e.target.value)} placeholder="https://api.example.com/v1" maxLength={1024}/></label>}
    <label>API-ключ {protocol==='compatible'?'(если требуется)':''}<input type="password" autoComplete="new-password" value={key} onChange={e=>setKey(e.target.value)} maxLength={2048}/></label>
    <button disabled={disabled||!name.trim()||(protocol==='openai'?!key.trim():!base.trim())} type="submit">Добавить</button>
   <button type="button" className="unload" disabled={action.pending} onClick={onClose}>Отмена</button>{action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}</form>
 </NodeCard>;
}
