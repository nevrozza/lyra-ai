import {useState} from 'react';
import {useClientAction} from './state';
import {confirmAction} from '../components/confirm';
import type {Status} from './types';
import {ApiChat} from './ApiChat';
import {NodeCard} from './NodeCard';

export function WebuiSession({status,onClose}:{status?:Status;onClose?():void}){
 const action=useClientAction('webui-session');
 const [origin,setOrigin]=useState(''),[selected,setSelected]=useState('');
 const [mode,setMode]=useState<'json'|'stream'|'tools'>('stream');
 const [showChat,setShowChat]=useState(false);
 const [context,setContext]=useState('');
 const s=status?.webui_session;
 const disabled=!s||action.pending||s.busy;
 const model=s?.models?.includes(selected)?selected:s?.models?.[0]??'';
 const d=s?.diagnostic;
 const tokens=Number(context||s?.pi_context_tokens||8192);
 const contextValid=Number.isInteger(tokens)&&tokens>=1024&&tokens<=1048576;
 const missingContext=s?.models?.filter(m=>s.model_context_tokens?.[m]==null)??[];
 const labels:Record<string,string>={running:'Выполняется',stopping:'Останавливается',passed:'Тест пройден',unexpected_text:'Ответ получен, но отличается от ожидаемого',incomplete:'Неполный ответ',failed:'Ошибка',cancelled:'Остановлено локально'};
 return <NodeCard name="Open WebUI" type="Вход через браузер · Tether" state={s?.chat_active||s?.project_active?'Генерация…':s?.busy?'Проверка…':s?.signed_in?(s.error?'Ошибка проверки':'Сессия сохранена'):s?.login_pending?'Ожидает входа':'Новое подключение'} address={s?.origin} expanded={!s?.signed_in} tone={s?.error?'error':s?.signed_in?'ready':undefined}>
  <p className="secondary">Нативный вход по протоколу Tether: браузер, SSO и PKCE. Без копирования пароля, cookies или API-ключа. После разрешения в настройках проекта нода доступна в общем режиме Chat. Для Work нужна успешная проверка tool calling конкретной модели и отдельное разрешение проекта.</p>
  {!s?.signed_in&&!s?.login_pending&&<form className="react-editor-body" onSubmit={e=>{e.preventDefault();if(!disabled&&origin.trim())void action.perform('/local/webui-session',{action:'start',origin:origin.trim()});}}>
   <label>Адрес сервера<input value={origin} onChange={e=>setOrigin(e.target.value)} placeholder="https://chat.example.com" maxLength={1024}/></label>
   <button type="submit" disabled={disabled||!origin.trim()}>Начать вход</button>
  </form>}
  {s?.login_pending&&<div className="react-editor-body">
   {s.login_url?<a href={s.login_url} target="_blank" rel="noopener noreferrer">Открыть страницу входа и подтвердить Lyra Client</a>:<p className="secondary">Создаётся запрос входа…</p>}
   <button type="button" className="unload" disabled={disabled} onClick={()=>void action.perform('/local/webui-session',{action:'cancel'})}>Отменить вход</button>
  </div>}
  {s?.signed_in&&<>
   <div className="client-webui-section react-editor-body"><div className="client-item-title"><strong>Каталог моделей</strong><span className="secondary">{s.models?.length??0} Chat · {s.work_models?.length??0} Work</span></div>
   {s.catalog_checked_at!=null&&<span className="secondary">Последний успешный каталог: {new Date(s.catalog_checked_at*1000).toLocaleString()}</span>}
   {s.models!==null&&<details className="client-model-list"><summary>Доступные модели</summary><div className="react-editor-body">{s.models.map(m=><div className="client-item-title" key={m}><code>{m}</code><span className="secondary">{(s.model_context_tokens?.[m]??s.pi_context_tokens??8192).toLocaleString()} ток. · {s.model_context_tokens?.[m]!=null?'Auto':'резерв'}{s.work_models?.includes(m)?' · Work ✓':''}</span></div>)}</div></details>}
   <button className="unload" disabled={disabled} onClick={()=>void action.perform('/local/webui-session',{action:'probe'})}>{s.models===null?'Получить модели':'Обновить каталог'}</button>
   </div>
   <details className="client-model-list"><summary>Управление сессией</summary><div className="react-editor-body"><p className="secondary">Токены хранятся локально. При проверке каталога сессия обновляется, если нужно.</p><div className="react-composer-actions">
    <button className="unload" disabled={disabled} onClick={async()=>{if(await confirmAction('Отозвать сессию на сервере и удалить локальные токены?'))void action.perform('/local/webui-session',{action:'revoke'});}}>Выйти</button>
    <button className="unload" disabled={disabled} onClick={async()=>{if(await confirmAction('Удалить токены только локально? Сессию на сервере нужно отдельно отозвать в настройках аккаунта.'))void action.perform('/local/webui-session',{action:'forget'});}}>Забыть локально</button>
   </div></div></details>
   {!!missingContext.length&&<details className="client-model-list"><summary>Резервный контекст · {missingContext.length} без данных</summary><div className="react-editor-body"><label>Контекст Pi (токены)<input type="number" min={1024} max={1048576} value={context||String(s.pi_context_tokens??8192)} onChange={e=>setContext(e.target.value)} disabled={disabled}/></label>
   <p className="secondary">Pi автоматически использует заявленное окно каждой модели для Chat и Work. Это значение применяется только там, где каталог не сообщает размер контекста.</p><button className="unload" disabled={disabled||!contextValid||tokens===(s.pi_context_tokens??8192)} onClick={()=>void action.perform("/local/webui-session",{action:"set_pi_context",tokens})}>Сохранить резерв</button></div></details>}
   <details className="client-diagnostic"><summary>Диагностика генерации</summary><div className="react-editor-body">
   <button className="unload" disabled={!s.models?.length&&!s.chat_active&&!showChat} onClick={()=>setShowChat(old=>!old)}>{showChat?'Скрыть чат':'Открыть чат'}</button>
   {showChat&&<ApiChat key={s.origin??'webui'} webui connection={{id:'webui-native',name:'Open WebUI',base_url:s.origin??'',protocol:'compatible',has_key:false,models:s.models,probing:false,execution_enabled:false,chat_active:s.chat_active,assignment_active:s.busy&&!s.chat_active}}/>}
   {!!s.models?.length&&<>
    <p className="secondary">{mode==='tools'?'Два запроса: модель должна вызвать безопасный тестовый инструмент Client и вернуть его случайный результат. Без файлов и истории проекта. Успех разрешает выбор этой модели в Work только при отдельном разрешении проекта. Результат Work сохраняется для текущей авторизованной сессии. Удалённые из каталога модели теряют подтверждение.':'Один запрос с фиксированным тестовым сообщением LYRA_OK. Без файлов, истории и инструментов.'} Проверка может расходовать лимит аккаунта.</p>
    <label>Модель<select value={model} disabled={disabled} onChange={e=>setSelected(e.target.value)}>{s.models.map(m=><option key={m} value={m}>{m}</option>)}</select></label>
    <label>Режим<select value={mode} disabled={disabled} onChange={e=>setMode(e.target.value as 'json'|'stream'|'tools')}><option value="stream">Streaming (SSE)</option><option value="json">Обычный ответ (JSON)</option><option value="tools">Вызов инструмента (Work)</option></select></label>
    <div className="react-composer-actions"><button className="unload" disabled={disabled||!model} onClick={()=>void action.perform('/local/webui-session',{action:'diagnose',model,mode})}>{mode==='tools'?'Проверить tool calling':'Проверить генерацию'}</button><button className="unload" disabled={disabled||!s.models.length} onClick={async()=>{if(await confirmAction('Последовательно проверить '+s.models!.length+' моделей в выбранном режиме? Это может расходовать лимит аккаунта.'))void action.perform('/local/webui-session',{action:'diagnose_all',mode});}}>Проверить все модели</button></div>
    {!!s.diagnostic_total&&<p className="secondary" role="status">Проверено {s.diagnostic_results?.length??0} из {s.diagnostic_total}</p>}
    {!!s.diagnostic_results?.length&&<div className="client-diagnostic-results">{s.diagnostic_results.map(result=><div key={result.model} className="client-item react-editor-body"><div className="client-item-title"><code>{result.model}</code><span className="secondary">{labels[result.status]??result.status} · {(result.elapsed_ms/1000).toFixed(2)} с</span></div>{result.error&&<p className="settings-feedback" data-error="true">{result.error}</p>}</div>)}</div>}
    {d&&<div className="client-webui-section react-editor-body">
     <strong>{d.mode==='tools'&&d.status==='passed'?'Вызов и возврат результата подтверждены':labels[d.status]??d.status}</strong><span className="secondary">{d.model} · {d.mode} · {(d.elapsed_ms/1000).toFixed(2)} с{d.first_text_ms!=null?' · первый текст '+(d.first_text_ms/1000).toFixed(2)+' с':''}</span>
     {d.text&&<pre className="react-message-text">{d.text}</pre>}
     {d.reasoning_chars>0&&<span className="secondary">Получено символов reasoning: {d.reasoning_chars}</span>}
     {d.usage&&<span className="secondary">Токены: {d.usage.prompt_tokens??'—'} вход · {d.usage.completion_tokens??'—'} выход · {d.usage.total_tokens??'—'} всего</span>}
     {d.finish_reason&&<span className="secondary">Завершение: {d.finish_reason}</span>}
     {d.error&&<p className="settings-feedback" data-error="true">{d.error}</p>}
     
    </div>}
    {s.busy&&!s.chat_active&&!s.project_active&&!!s.diagnostic_total&&(s.diagnostic_results?.length??0)<s.diagnostic_total&&<button className="unload" disabled={action.pending||d?.status==='stopping'} onClick={()=>void action.perform('/local/webui-session',{action:'stop_diagnostic'})}>Остановить проверку</button>}
   </>}
   </div></details>
  </>}
  {onClose&&!s?.signed_in&&!s?.login_pending&&<button type="button" className="unload" disabled={action.pending} onClick={onClose}>Отмена</button>}
  {(s?.error||action.error)&&<p className="settings-feedback" data-error="true">{s?.error||action.error}</p>}
 </NodeCard>;
}
