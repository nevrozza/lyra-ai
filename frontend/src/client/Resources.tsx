import {confirmAction} from '../components/confirm';
import {Switch} from '../components/Switch';
import {CollapsiblePanel,PersistentDetails} from '../components/PanelCollapse';
import {memo,useEffect,useState} from 'react';
import {useQuery} from '@tanstack/react-query';
import {CopyAction,formatExecutionDuration} from '../components/MessageMeta';
import {clientRequest} from './api';
import {useClientAction,useStatus} from './state';
import type {Status,Provider} from './types';
import type {Memory} from '../api/types';
import {modelLabel} from '../state/model-label';
const gib=(n?:number|null)=>n==null?'—':(n/2**30).toFixed(1)+' GiB';
export function Gauge({name,value,detail}:{name:string;value?:number|null;detail?:string}){
  return <div className="metric"><span>{name}</span><output>{detail??(value==null?'—':Math.round(value)+'%')}</output>{value!=null&&<meter min={0} max={100} value={Math.max(0,Math.min(100,value))} aria-label={name}/>}</div>;
}
export function MemoryGauge({name,memory}:{name:string;memory?:Memory|null}){return <Gauge name={name} value={memory&&memory.total>0?memory.used/memory.total*100:null} detail={memory?gib(memory.used)+' / '+gib(memory.total):'Нет данных'}/>;}
export const ProviderPanel=memo(function ProviderPanel({name,provider,rs,labels}:{name:string;provider?:Provider;rs:boolean;labels?:Record<string,string>}){
  return <div className="client-provider"><strong>{name}</strong><p className="secondary">{provider?.catalog?'Доступен · '+provider.catalog.total+' моделей':'Каталог недоступен'}</p>
    {rs?<p className="secondary">{provider?.residency?.loading?'Загружается':provider?.residency?.model?'Загружена: '+modelLabel(provider.residency.model,labels):provider?.residency?'Нет загруженной модели':'Состояние неизвестно'}</p>:<>{provider?.loaded?.map(model=><p className="secondary" key={model.name}>Загружена: {modelLabel(model.name,labels)} · VRAM {gib(model.size_vram)} · контекст {model.context_length??'—'}</p>)}{!provider?.loaded?.length&&<p className="secondary">{provider?.loaded?'Нет загруженных моделей':'Состояние неизвестно'}</p>}</>}
    {provider?.catalog&&<details className="client-model-list"><summary>Каталог моделей ({provider.catalog.total})</summary><div className="model-catalog">{provider.catalog.names.map(model=><code key={model} title={model}>{modelLabel(model,labels)}</code>)}{provider.catalog.total>provider.catalog.names.length&&<p className="secondary">Показано {provider.catalog.names.length} из {provider.catalog.total}</p>}</div></details>}
  </div>;
});
// The global safety gate is Client-wide, not a feature of a particular node.
// Keep its real controls accessible without an empty access panel in Nodes.
export function ClientWorkspaceAccess({status,compact=false}:{status?:Status;compact?:boolean}){
 const action=useClientAction('workspace-safety');
 const disabled=!status||action.pending||(!status.workspace_access&&status.compute_nodes?.some(n=>n.pairing_busy||n.failed_cleanup));
 if(compact&&!status?.access_error)return <div className="client-work-paused"><span>Работа с проектами приостановлена.</span><button className="unload" disabled={disabled} onClick={async()=>{if(await confirmAction('Возобновить работу согласно ранее выданным разрешениям?'))void action.perform('/local/access',{enabled:true});}}>Возобновить</button>{action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}</div>;
 return <div className="panel panel-body react-editor-body">
  {status?.access_error?<><p className="settings-feedback" data-error="true">{status.access_error}</p><button disabled={action.pending} onClick={()=>void action.perform('/local/access',{enabled:false})}>Сбросить состояние</button></>:status&&<>
   <Switch label="Разрешить работу с проектами" checked={!!status.workspace_access} disabled={disabled} help="Общий защитный переключатель Client. Разрешения каждой ноды по-прежнему проверяются отдельно." onChange={async enabled=>{if(await confirmAction(enabled?'Разрешить работу согласно выданным разрешениям?':'Остановить текущие рабочие сессии всех проектов?'))void action.perform('/local/access',{enabled});}}/>
  </>}
  {status?.compute_nodes?.some(n=>n.failed_cleanup)&&<p className="settings-feedback" data-error="true">Ошибка завершения рабочей сессии. Проверь проект и перезапусти Client.</p>}
  {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
 </div>;
}
export function ClientVisionModels({status}:{status?:Status}){
 const action=useClientAction('agent-vision-model');
 const query=useStatus();
 const [refreshing,setRefreshing]=useState(false),[refreshError,setRefreshError]=useState('');
 const nodes=status?.execution_nodes??[];
 const enabledByNode=new Map<string,Set<string>>();
 for(const [id,model] of status?.vision_models??[]){
  let models=enabledByNode.get(id);
  if(!models){models=new Set<string>();enabledByNode.set(id,models);}
  models.add(model);
 }
 async function refresh(){
  if(refreshing||action.pending)return;
  setRefreshing(true);setRefreshError('');
  const errors:string[]=[];
  try{
   const fresh=await query.refetch();
   if(fresh.isError)throw fresh.error;
   const snapshot=fresh.data;
   const jobs:{name:string;run:()=>Promise<unknown>}[]=[];
   for(const api of snapshot?.api_connections??[]){
    if(api.needs_key||api.probing||api.assignment_active||api.chat_active||api.manual_models?.length)continue;
    jobs.push({name:api.name,run:()=>clientRequest('/local/api-connections/probe',{id:api.id})});
   }
   const webui=snapshot?.webui_session;
   if(webui?.signed_in&&!webui.busy&&!webui.project_active&&!webui.chat_active){
    jobs.push({name:'Open WebUI',run:()=>clientRequest('/local/webui-session',{action:'probe'})});
   }
   await Promise.all(jobs.map(async job=>{
    try{await job.run();}catch(e){errors.push(job.name+': '+(e instanceof Error?e.message:String(e)));}
   }));
   if(jobs.length){
    const updated=await query.refetch();
    if(updated.isError)throw updated.error;
   }
  }catch(e){errors.push(e instanceof Error?e.message:String(e));}
  finally{setRefreshError(errors.join(' · '));setRefreshing(false);}
 }
 return <CollapsiblePanel name="client-vision-models" title="Поддержка изображений у моделей" className="client-vision-panel" bodyClass="react-editor-body" actions={<button type="button" className="unload" disabled={refreshing||action.pending} onClick={()=>void refresh()}>{refreshing?'Обновление…':'Обновить'}</button>}>
  {!status?<p className="secondary">Каталог нод недоступен.</p>:!nodes.length?<p className="secondary">Нет подключённых нод.</p>:<>
   <p className="secondary">Включай Vision только у моделей с поддержкой входных изображений. Изменения действуют со следующего запуска Work.</p>
   {nodes.map(node=>{
    const models=[...new Set(node.models??[])];
    const enabled=enabledByNode.get(node.id);
    return <PersistentDetails key={node.id} name={'client-vision-node:'+node.id} className="client-model-list client-vision-node">
     <summary><span className="client-vision-node-name">{node.name}</span><span className="secondary">{models.filter(model=>enabled?.has(model)).length} / {models.length}</span></summary>
     {models.length?<div className="client-vision-models">
      <div className="client-vision-column-label secondary">Vision</div>
      {models.map(model=><Switch key={model} label={modelLabel(model,node.inference_model_labels)} checked={enabled?.has(model)===true} disabled={refreshing||action.pending||status.vision_models===undefined} onChange={value=>void action.perform('/local/agents/vision-model',{node_id:node.id,model,enabled:value})}/>)}
     </div>:<p className="secondary">Нет доступных моделей Work.</p>}
    </PersistentDetails>;
   })}
  </>}
  {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  {refreshError&&<p className="settings-feedback" data-error="true">{refreshError}</p>}
 </CollapsiblePanel>;
}
export function ClientCodeMode({status}:{status?:Status}){
 const action=useClientAction('agent-code-mode');
 return <div className="panel panel-body react-editor-body">
  <Switch label="Code Mode" checked={status?.code_mode_enabled===true} disabled={action.pending||status?.code_mode_enabled===undefined} onChange={enabled=>void action.perform('/local/agents/code-mode',{enabled})} help="Пакетное чтение и фильтрация файлов в изолированном JavaScript. Глобально для всех моделей в новых запусках Work. Обычные инструменты остаются доступны. Chat и Review не изменяются."/>
  {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
 </div>;
}
const piPhases:Record<string,string>={validating:'Подготовка',checking_node:'Проверка Node.js LTS',downloading_node:'Загрузка Node.js LTS',resolving:'Разрешение зависимостей',installing:'Установка пакетов',verifying:'Проверка файлов',checking:'Проверка Pi в песочнице',publishing:'Активация версии',completed:'Установка завершена',failed:'Ошибка установки'};
export function ClientPiRuntime({status}:{status?:Status}){
 const runtime=status?.pi_runtime;
 const action=useClientAction('pi-runtime');
 const busy=action.pending||!!runtime?.install?.busy;
 const supported=runtime?.install_supported===true;
 async function install(){
  if(busy)return;
  if(!await confirmAction('Проверить и установить официальные обновления Pi и Node.js LTS? Текущие сессии сохранят свои версии.'))return;
  await action.perform('/local/pi-runtime/install',{});
 }
 return <CollapsiblePanel name="client-pi-runtime" title="Pi Runtime" bodyClass="react-editor-body" actions={<span className="client-status-pill" data-tone={runtime?.selected&&!busy?'ready':undefined}>{busy?'Устанавливается…':runtime?.install?.error||runtime?.error?'Ошибка':runtime?.selected?'Готов':runtime?'Не установлен':'—'}</span>}>
   <p className="secondary">Агентный цикл для Chat и Work выполняется на этом устройстве. Compute предоставляет только инференс.</p>
   <div className="client-runtime-summary">
    <div><span className="secondary">Pi Coding Agent</span><strong>{runtime?.generation?.match(/^pi-(\d+\.\d+\.\d+)-/)?.[1]??runtime?.generation??'Не установлен'}</strong></div>
    <div><span className="secondary">Node.js LTS · управляется Lyra</span><strong>{runtime?.node_version??(runtime?.selected?'Прежний runtime':'Не установлен')}</strong></div>
    <div><span className="secondary">Песочница</span><strong>{runtime?.sandbox??'—'}</strong></div>
   </div>
   {runtime?.error&&<p className="settings-feedback" data-error="true">{runtime.error}</p>}
   {runtime&&!supported&&<p className="secondary">Автоматическая установка для этой платформы ещё недоступна.</p>}
   {supported&&<div className="client-runtime-install react-editor-body"><strong>{runtime?.selected?'Обновление Runtime':'Установка Runtime'}</strong>
    <p className="secondary">Lyra сама устанавливает официальные Pi и Node.js LTS в portable runtime. Системный Node.js не нужен. Уже загруженная версия Node.js используется повторно.</p>
    <button disabled={!status||busy} onClick={()=>void install()}>{busy?'Устанавливается…':runtime?.selected?'Проверить обновления':'Установить Pi'}</button>
   </div>}
   {runtime?.install?.phase&&<div className="client-runtime-progress react-editor-body" role="status"><div className="client-item-title"><strong>{piPhases[runtime.install.phase]??runtime.install.phase}{runtime.install.busy?'…':''}</strong>{runtime.install.requested_version&&<code>{runtime.install.requested_version}</code>}</div>{runtime.install.busy&&<progress aria-label="Стадия установки Pi" max={8} value={Math.max(0,['validating','checking_node','downloading_node','resolving','installing','verifying','checking','publishing'].indexOf(runtime.install.phase))}/>}<span className="secondary">{runtime.install.busy?'Выполняется проверка и защищённая установка. Активная версия меняется только после успеха.':runtime.install.phase==='completed'?'Runtime актуален и готов к работе.':runtime.install.phase==='failed'?'Активная версия не заменена.':''}</span></div>}
   {(action.error||runtime?.install?.error)&&<p className="settings-feedback" data-error="true">{action.error||runtime?.install?.error}</p>}
 </CollapsiblePanel>;
}
type McpWaitRow={id:number;tool:string;project_id:string;group_id:string;chat_id:string;message_id:string;started_at_ms:number;finished_at_ms:number|null;elapsed_ms:number;timeout_seconds:number|null;outcome:string;calls_in_journal:number};
type McpWaitJournal={active:McpWaitRow[];recent:McpWaitRow[];untracked:number;history_limit:number};
const waitLabels:Record<string,string>={waiting:'Ожидание',settled:'Ожидание завершено',attention:'Требуется действие',timeout:'Таймаут ожидания',request_dropped:'Запрос прерван',error:'Ошибка вызова'};
const waitDate=(ms:number)=>new Date(ms).toLocaleTimeString('ru-RU',{hour:'2-digit',minute:'2-digit',second:'2-digit'});
function McpWaitDiagnostics({available}:{available:boolean}){
 const [open,setOpen]=useState(false);
 const query=useQuery({queryKey:['client-owner','mcp-waits'],enabled:open&&available,queryFn:({signal})=>clientRequest<McpWaitJournal>('/local/mcp-waits',undefined,signal),refetchInterval:open&&available?1000:false,retry:false,gcTime:0});
 const data=available&&!query.isError?query.data:undefined;
 function row(wait:McpWaitRow){
  const target=wait.group_id||[wait.chat_id,wait.message_id].filter(Boolean).join(' / ');
  return <div key={wait.id} className="client-mcp-wait-row">
   <div className="client-mcp-wait-heading"><code>{wait.tool}</code><span className="client-mcp-wait-state" data-outcome={wait.outcome}>{waitLabels[wait.outcome]??wait.outcome}</span></div>
   <div className="secondary client-mcp-wait-target" title={wait.project_id+' / '+target}>Проект: {wait.project_id||'—'} · {wait.group_id?'Группа':'Чат / сообщение'}: {target||'—'}</div>
   <div className="client-mcp-wait-metrics"><span>Начало <strong>{waitDate(wait.started_at_ms)}</strong></span>{wait.finished_at_ms!=null&&<span>Конец <strong>{waitDate(wait.finished_at_ms)}</strong></span>}<span>Прошло <strong>{formatExecutionDuration(wait.elapsed_ms)}</strong></span><span>Таймаут <strong>{wait.timeout_seconds==null?'—':wait.timeout_seconds+' с'}</strong></span><span>Вызовов в журнале <strong>{wait.calls_in_journal}</strong></span></div>
  </div>;
 }
 return <details className="client-mcp-waits" open={open} onToggle={e=>setOpen(e.currentTarget.open)}>
  <summary>Диагностика ожиданий MCP{data?' · '+data.active.length+' активных':''}</summary>
  {open&&<div className="client-mcp-waits-body">
   <p className="secondary">Показывает вызовы await_chat_group и await_chat_message на стороне Client. Запрос прерван — сервер прекратил его обработку до результата; причина не всегда известна. Завершение вызова не подтверждает доставку ответа оркестратору. Журнал хранится в памяти до перезапуска, без промптов, ответов и токенов авторизации.</p>
   {!available?<p className="secondary">Client недоступен.</p>:query.isError?<p className="settings-feedback" data-error="true">{query.error.message}</p>:!data?<p className="secondary">Загрузка…</p>:<>
    <div className="client-mcp-wait-heading"><strong>Активные · {data.active.length}</strong><CopyAction text={JSON.stringify(data,null,2)} label="Скопировать диагностику MCP"/></div>
    {data.untracked>0&&<p className="secondary">Пропущено вызовов из-за лимита активных записей: {data.untracked}</p>}
    {data.active.length?data.active.map(row):<p className="secondary">Активных ожиданий нет.</p>}
    <strong>Последние вызовы · {data.recent.length} из {data.history_limit}</strong>
    {data.recent.length?<div className="client-mcp-wait-history">{data.recent.map(row)}</div>:<p className="secondary">Журнал пока пуст.</p>}
   </>}
  </div>}
 </details>;
}
export function ClientMcp({status}:{status?:Status}){
  const [config,setConfig]=useState('');
  const [error,setError]=useState('');
  const [pending,setPending]=useState(false);
  const [copyState,setCopyState]=useState<'idle'|'copied'|'failed'>('idle');
  const sidebarUrl=new URL('/?view=sidebar',location.origin).href;
  useEffect(()=>{
    if(copyState!=='copied')return;
    const timeout=window.setTimeout(()=>setCopyState('idle'),1800);
    return()=>window.clearTimeout(timeout);
  },[copyState]);
  async function copySidebar(){
    try{await navigator.clipboard.writeText(sidebarUrl);setCopyState('copied');}
    catch{setCopyState('failed');}
  }
  useEffect(()=>{if(!status)setConfig('');},[Boolean(status)]);
  async function reveal(){
    if(!status||pending)return;setPending(true);setError('');
    try{const data=await clientRequest<{token:string}>('/local/token',{});setConfig('LYRA_CLIENT_TOKEN='+data.token+'\n\n[mcp_servers.lyra]\nurl = "'+status.endpoint+'"\nbearer_token_env_var = "LYRA_CLIENT_TOKEN"\ntool_timeout_sec = 3600');}
    catch(e){setError(e instanceof Error?e.message:String(e));}finally{setPending(false);}
  }
  return <section className="panel"><header className="panel-header"><h2>Локальный MCP</h2></header><div className="panel-body react-editor-body"><code>{status?.endpoint??'—'}</code><p className="secondary">HTTP MCP с Bearer-авторизацией. Токен хранится в переменной LYRA_CLIENT_TOKEN. Для длительных вызовов (enqueue/await) рекомендуемый таймаут MCP-клиента — 3600 секунд; название параметра зависит от клиента.</p>
    {status&&config&&<pre className="react-message-text">{config}</pre>}
    <div className="react-composer-actions client-mcp-actions">
      {status&&config?<button className="unload" onClick={()=>setConfig('')}>Скрыть</button>:<button className="unload" disabled={!status||pending} onClick={()=>void reveal()}>Показать настройки подключения</button>}
      <button type="button" className="unload client-sidebar-copy" onClick={()=>void copySidebar()} title="Скопировать адрес компактного интерфейса проектов и чатов"><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{copyState==='copied'?<path d="m5 12 4 4L19 6"/>:<><rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></>}</svg><span role="status">{copyState==='copied'?'Ссылка скопирована':'Скопировать ссылку на боковую панель'}</span></button>
    </div>
    {copyState==='failed'&&<label className="secondary">Не удалось скопировать автоматически. Скопируй адрес вручную:<input aria-label="Адрес боковой панели" readOnly value={sidebarUrl} onFocus={e=>e.currentTarget.select()}/></label>}
    {error&&<p className="settings-feedback" data-error="true">{error}</p>}
    <McpWaitDiagnostics available={!!status}/>
  </div></section>;
}
