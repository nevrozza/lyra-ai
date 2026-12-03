import {useState} from 'react';
import {useClientAction} from './state';
import {confirmAction} from '../components/confirm';
import type {Status,ApiProtocol} from './types';
import {ApiChat} from './ApiChat';
import {WebuiSession} from './WebuiSession';

export function ApiConnections({status}:{status?:Status}){
 const action=useClientAction('api-connections');
 const [name,setName]=useState(''),[base,setBase]=useState(''),[key,setKey]=useState('');
 const [protocol,setProtocol]=useState<ApiProtocol>('openai');
 const profiles=status?.api_connections??[];
 const [chatId,setChatId]=useState<string>();
 const disabled=!status||action.pending;
 return <details className="panel client-workspace-disclosure">
  <summary><span>Внешние API</span><span className="secondary">{profiles.length} подключений</span></summary>
  <div className="panel-body react-editor-body">
   <p className="secondary">OpenAI Responses API и OpenAI-compatible Chat Completions. Список моделей и текстовый чат работают на Client. Доступ к проектам разрешается отдельно. Разрешённые подключения доступны оркестратору через общую очередь.</p>
   {profiles.map(p=><div className="client-item" key={p.id}>
    <div className="client-item-title"><strong>{p.name}</strong><span className="secondary">{p.assignment_active?'Задача оркестратора…':p.chat_active?'Генерация…':p.probing?'Проверка…':p.models===null?'Не проверено':p.models.length+' моделей'}</span></div>
    <span className="secondary">{p.protocol==='openai'?'OpenAI · Responses API':'OpenAI-compatible · Chat Completions'}</span><code>{p.base_url}</code><p className="secondary">{p.has_key?'Ключ сохранён локально':'Без API-ключа'}</p>
    <div className="react-composer-actions"><button disabled={disabled||p.probing||p.assignment_active} onClick={()=>void action.perform('/local/api-connections/probe',{id:p.id})}>Получить модели</button><button disabled={disabled||(!p.models?.length&&!p.chat_active&&chatId!==p.id)} onClick={()=>setChatId(old=>old===p.id?undefined:p.id)}>{chatId===p.id?'Скрыть чат':'Чат'}</button><button className="unload" disabled={disabled||p.probing||p.chat_active||p.assignment_active} onClick={async()=>{if(await confirmAction('Удалить подключение и сохранённый ключ?'))void action.perform('/local/api-connections/remove',{id:p.id});}}>Удалить</button></div>
    {chatId===p.id&&<ApiChat key={p.id} connection={p} status={status}/>}
    {p.models!==null&&<details><summary>Модели ({p.models.length})</summary><div className="react-editor-body">{p.models.map(id=><code key={id}>{id}</code>)}</div></details>}
   </div>)}
   <WebuiSession status={status}/>
   <details><summary>Добавить API</summary><form className="react-editor-body" onSubmit={async e=>{e.preventDefault();if(disabled||!name.trim()||(protocol==='openai'?!key.trim():!base.trim()))return;const payload={name:name.trim(),protocol,base_url:protocol==='openai'?'':base.trim(),api_key:key};setKey('');if((await action.perform('/local/api-connections',payload)).ok){setName('');setBase('');}}}>
    <label>Название<input value={name} onChange={e=>setName(e.target.value)} maxLength={120}/></label>
    <label>Тип API<select value={protocol} onChange={e=>{setProtocol(e.target.value as ApiProtocol);setKey('');}}><option value="openai">OpenAI (Responses API)</option><option value="compatible">OpenAI-compatible (Chat Completions)</option></select></label>
    {protocol==='openai'?<code>https://api.openai.com/v1</code>:<label>Base URL<input value={base} onChange={e=>setBase(e.target.value)} placeholder="https://api.example.com/v1" maxLength={1024}/></label>}
    <label>API-ключ {protocol==='compatible'?'(если требуется)':''}<input type="password" autoComplete="new-password" value={key} onChange={e=>setKey(e.target.value)} maxLength={2048}/></label>
    <button disabled={disabled||!name.trim()||(protocol==='openai'?!key.trim():!base.trim())} type="submit">Добавить</button>
   </form></details>
   {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div>
 </details>;
}
