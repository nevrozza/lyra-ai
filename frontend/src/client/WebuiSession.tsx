import {useState} from 'react';
import {useClientAction} from './state';
import {confirmAction} from '../components/confirm';
import type {Status} from './types';

export function WebuiSession({status}:{status?:Status}){
 const action=useClientAction('webui-session');
 const [origin,setOrigin]=useState('');
 const s=status?.webui_session;
 const disabled=!s||action.pending||s.busy;
 return <section className="client-item react-editor-body">
  <div className="client-item-title"><strong>Open WebUI · вход через браузер</strong><span className="secondary">{s?.signed_in?'Сессия сохранена':s?.login_pending?'Ожидает входа':'Не подключено'}</span></div>
  <p className="secondary">Нативный вход по протоколу Tether: браузер, SSO и PKCE. Без копирования пароля, cookies или API-ключа. Пока только авторизация и проверка каталога; задачи не отправляются.</p>
  {s?.origin&&<code>{s.origin}</code>}
  {!s?.signed_in&&!s?.login_pending&&<form className="react-editor-body" onSubmit={e=>{e.preventDefault();if(!disabled&&origin.trim())void action.perform('/local/webui-session',{action:'start',origin:origin.trim()});}}>
   <label>Адрес сервера<input value={origin} onChange={e=>setOrigin(e.target.value)} placeholder="https://ai.aero.ru" maxLength={1024}/></label>
   <button type="submit" disabled={disabled||!origin.trim()}>Начать вход</button>
  </form>}
  {s?.login_pending&&<div className="react-editor-body">
   {s.login_url?<a href={s.login_url} target="_blank" rel="noopener noreferrer">Открыть страницу входа и подтвердить Lyra Client</a>:<p className="secondary">Создаётся запрос входа…</p>}
   <button type="button" className="unload" disabled={disabled} onClick={()=>void action.perform('/local/webui-session',{action:'cancel'})}>Отменить вход</button>
  </div>}
  {s?.signed_in&&<>
   <p className="secondary">Токены хранятся локально. При проверке каталога сессия обновляется, если нужно.</p>
   <div className="react-composer-actions">
    <button disabled={disabled} onClick={()=>void action.perform('/local/webui-session',{action:'probe'})}>Проверить сессию и модели</button>
    <button className="unload" disabled={disabled} onClick={async()=>{if(await confirmAction('Отозвать сессию на сервере и удалить локальные токены?'))void action.perform('/local/webui-session',{action:'revoke'});}}>Выйти</button>
    <button className="unload" disabled={disabled} onClick={async()=>{if(await confirmAction('Удалить токены только локально? Сессию на сервере нужно отдельно отозвать в настройках аккаунта.'))void action.perform('/local/webui-session',{action:'forget'});}}>Забыть локально</button>
   </div>
   {s.models!==null&&<details><summary>Доступные модели ({s.models.length})</summary><div className="react-editor-body">{s.models.map(m=><code key={m}>{m}</code>)}</div></details>}
  </>}
  {(s?.error||action.error)&&<p className="settings-feedback" data-error="true">{s?.error||action.error}</p>}
 </section>;
}
