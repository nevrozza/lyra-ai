import {useState} from 'react';
import {useClientAction} from './state';
import {confirmAction} from '../components/confirm';
import type {Status,ApiProtocol,ApiConnection,ApiModelSettings} from './types';
import {ApiChat} from './ApiChat';
import {NodeCard} from './NodeCard';
import {ConcurrencySettings} from './ConcurrencySettings';

function ModelSettingsForm({connection:p,model,disabled}:{connection:ApiConnection;model:string;disabled:boolean}){
 const action=useClientAction('api-node-'+p.id);
 const stored:ApiModelSettings=Object.prototype.hasOwnProperty.call(p.model_settings??{},model)?p.model_settings![model]:{};
 const initial=()=>({context:stored.context_tokens==null?'':String(stored.context_tokens),mode:stored.selector?(stored.selector.field?'custom':'omit'):'default',field:stored.selector?.field||'model',value:JSON.stringify(stored.selector?.field?stored.selector.value:model)??'',parameters:JSON.stringify(stored.parameters??{},null,2)??'{}'});
 const [draft,setDraft]=useState<ReturnType<typeof initial>>();
 const [validation,setValidation]=useState('');
 const fields=draft??initial();
 const patch=(key:keyof typeof fields,value:string)=>{setValidation('');setDraft(old=>({...(old??initial()),[key]:value}));};
 const compatible=p.protocol!=='openai';
 const busy=disabled||action.pending;
 async function save(){
  if(busy)return;
  try{
   const settings:ApiModelSettings={};
   if(fields.context.trim()){
    const n=Number(fields.context);
    if(!Number.isInteger(n)||n<1024||n>1048576)throw new Error('Контекст модели должен быть от 1024 до 1048576 токенов.');
    settings.context_tokens=n;
   }
   if(compatible){
    if(fields.mode==='custom'){
     const field=fields.field.trim();
     if(!/^[A-Za-z0-9_-]{1,128}$/.test(field))throw new Error('Укажи корректное имя поля JSON.');
     let value:unknown;try{value=JSON.parse(fields.value);}catch{throw new Error('Значение должно быть JSON: строка в кавычках, число, true, false или null.');}
     if(value!==null&&typeof value!=='string'&&typeof value!=='number'&&typeof value!=='boolean')throw new Error('Значение поля выбора должно быть скалярным JSON.');
     settings.selector={field,value};
    }else if(fields.mode==='omit'){settings.selector={field:'',value:null};}
    let parameters:unknown;try{parameters=JSON.parse(fields.parameters);}catch{throw new Error('Дополнительные параметры должны быть корректным JSON-объектом.');}
    if(!parameters||typeof parameters!=='object'||Array.isArray(parameters))throw new Error('Дополнительные параметры должны быть JSON-объектом.');
    settings.parameters=parameters as Record<string,unknown>;
   }
   setValidation('');
   if((await action.perform('/local/api-connections/model-settings',{id:p.id,model,settings})).ok)setDraft(undefined);
  }catch(e){setValidation(e instanceof Error?e.message:String(e));}
 }
 return <form className="react-editor-body" onSubmit={e=>{e.preventDefault();void save();}}>
  <label>Контекст Pi для модели<input type="number" min={1024} max={1048576} step={1024} value={fields.context} placeholder={String(p.pi_context_tokens??8192)} disabled={busy} onChange={e=>patch('context',e.target.value)}/></label>
  <p className="secondary">Пусто — использовать общий контекст подключения.</p>
  {compatible&&<>
   <label>Выбор модели в запросе<select value={fields.mode} disabled={busy} onChange={e=>patch('mode',e.target.value)}><option value="default">Стандартное поле model</option><option value="custom">Своё поле или значение</option><option value="omit">Не отправлять поле model</option></select></label>
   {fields.mode==='default'&&<code>{JSON.stringify({model})}</code>}
   {fields.mode==='custom'&&<>
    <label>Имя поля JSON<input value={fields.field} maxLength={128} placeholder="model" disabled={busy} onChange={e=>patch('field',e.target.value)}/></label>
    <label>Значение (JSON)<input value={fields.value} maxLength={16384} placeholder='"vendor/model"' disabled={busy} onChange={e=>patch('value',e.target.value)}/></label>
    <p className="secondary">Локальный Model ID остаётся прежним. Поле model заменяется выбранным полем и значением.</p>
   </>}
   <label>Дополнительные параметры (JSON)<textarea rows={5} value={fields.parameters} maxLength={16384} disabled={busy} onChange={e=>patch('parameters',e.target.value)}/></label>
   <p className="secondary">Например: {JSON.stringify({temperature:0.2,reasoning_effort:'high'})}. Значения отправляются как JSON, без преобразования в строки. Не указывай ключи и секреты: настройки входят в обычный экспорт. История, инструменты и транспорт защищены.</p>
  </>}
  <div className="react-composer-actions"><button disabled={busy||draft===undefined} type="submit">Сохранить параметры</button><button type="button" className="unload" disabled={busy||Object.keys(stored).length===0} onClick={async()=>{if((await action.perform('/local/api-connections/model-settings',{id:p.id,model,settings:{}})).ok){setDraft(undefined);setValidation('');}}}>Сбросить параметры</button></div>
  {(validation||action.error)&&<p className="settings-feedback" data-error="true">{validation||action.error}</p>}
 </form>;
}
function ApiModels({connection:p,disabled}:{connection:ApiConnection;disabled:boolean}){
 const [selected,setSelected]=useState('');
 const models=p.models??[];
 const model=models.includes(selected)?selected:models[0];
 return <details><summary>Модели ({models.length})</summary><div className="react-editor-body">
  {model?<><label>Модель<select value={model} onChange={e=>setSelected(e.target.value)}>{models.map(id=><option key={id} value={id}>{id}</option>)}</select></label><ModelSettingsForm key={model} connection={p} model={model} disabled={disabled}/></>:<p className="secondary">Получи модели или добавь их вручную.</p>}
 </div></details>;
}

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
    {<div className="react-editor-body"><label>Контекст Pi по умолчанию (токены)<input type="number" min={1024} max={1048576} step={1024} value={context} onChange={e=>setContext(e.target.value)} disabled={disabled||p.assignment_active||p.chat_active||p.probing}/></label>
    <p className="secondary">Локальная настройка окна контекста. Укажи поддерживаемое моделью значение; API не сообщает его автоматически.</p>
    <button className="unload" disabled={disabled||p.assignment_active||p.chat_active||p.probing||!contextValid||tokens===(p.pi_context_tokens??8192)} onClick={()=>void action.perform('/local/api-connections/pi-context',{id:p.id,tokens})}>Сохранить контекст</button></div>}
    <ConcurrencySettings max={p.max_slots??1} active={p.active_slots??Number(!!p.assignment_active||!!p.chat_active)} free={p.free_slots} cooldown={p.cooldown_seconds} disabled={disabled||p.probing||!!p.assignment_active||!!p.chat_active} onSave={max_slots=>action.perform('/local/api-connections/concurrency',{id:p.id,max_slots})}/>
    {chatId===p.id&&<ApiChat key={p.id} connection={p} status={status}/>}
    {p.models!==null&&<ApiModels connection={p} disabled={!!modelsBusy||!!p.needs_key}/> }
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
