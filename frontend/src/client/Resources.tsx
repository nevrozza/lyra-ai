import {confirmAction} from '../components/confirm';
import {Switch} from '../components/Switch';
import {CollapsiblePanel} from '../components/PanelCollapse';
import {memo,useEffect,useState} from 'react';
import {useQuery} from '@tanstack/react-query';
import {CopyAction,formatExecutionDuration} from '../components/MessageMeta';
import {clientRequest} from './api';
import {useClientAction} from './state';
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
function ClientVisionModels({status}:{status?:Status}){
 const action=useClientAction('agent-vision-model');
 const [nodeId,setNode]=useState(''),[modelId,setModel]=useState('');
 const nodes=(status?.execution_nodes??[]).filter(n=>!!n.models?.length);
 const node=nodes.find(n=>n.id===nodeId)??nodes[0];
 const models=node?.models??[];
 const model=models.includes(modelId)?modelId:models[0];
 const enabled=!!node&&!!model&&status?.vision_models?.some(([id,tag])=>id===node.id&&tag===model)===true;
 return <details className="client-model-list"><summary>Поддержка изображений у моделей</summary>
  <div className="react-editor-body">
   <p className="secondary">Включай только для моделей, реально поддерживающих входные изображения. Настройка действует для выбранной ноды и модели, начиная со следующего запуска Work.</p>
   {node&&model?<><label>Нода<select value={node.id} onChange={e=>{setNode(e.target.value);setModel('');}}>{nodes.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select></label>
   <label>Модель<select value={model} onChange={e=>setModel(e.target.value)}>{models.map(tag=><option key={tag} value={tag}>{modelLabel(tag,node.inference_model_labels)}</option>)}</select></label>
   <Switch label="Входные изображения (Vision)" checked={enabled} disabled={action.pending||status?.vision_models===undefined} onChange={value=>void action.perform('/local/agents/vision-model',{node_id:node.id,model,enabled:value})}/></>:<p className="secondary">Нет доступных моделей в каталоге нод.</p>}
   {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div>
 </details>;
}
type ComfyConfig={enabled:boolean;port:number};
type ComfyProbe={version:string;ram_total:number;ram_free:number;queue_remaining:number;devices:{name:string;type:string;vram_total:number;vram_free:number}[]};
function ClientComfyConnection(){
 const [open,setOpen]=useState(false),[port,setPort]=useState('8188'),[enabled,setEnabled]=useState(false),[pending,setPending]=useState(false),[error,setError]=useState(''),[info,setInfo]=useState<ComfyProbe>();
 const query=useQuery({queryKey:['client-comfy-config'],queryFn:()=>clientRequest<ComfyConfig>('/local/settings/comfyui'),enabled:open,retry:false,refetchOnWindowFocus:false});
 useEffect(()=>{if(query.data){setPort(String(query.data.port));setEnabled(query.data.enabled);setInfo(undefined);}},[query.data]);
 const number=Number(port),valid=/^\d+$/.test(port)&&Number.isInteger(number)&&number>0&&number<=65535;
 const dirty=!!query.data&&(number!==query.data.port||enabled!==query.data.enabled);
 async function save(){
  setPending(true);setError('');setInfo(undefined);
  try{await clientRequest<ComfyConfig>('/local/settings/comfyui',{enabled,port:number});await query.refetch();}
  catch(e){setError(e instanceof Error?e.message:String(e));}finally{setPending(false);}
 }
 async function probe(){
  setPending(true);setError('');setInfo(undefined);
  try{setInfo(await clientRequest<ComfyProbe>('/local/settings/comfyui/probe',{}));}
  catch(e){setError(e instanceof Error?e.message:String(e));}finally{setPending(false);}
 }
 return <details className="client-model-list" onToggle={e=>setOpen(e.currentTarget.open)}><summary>ComfyUI</summary>
  <div className="react-editor-body">
   <p className="secondary">Подключение к уже запущенному ComfyUI на компьютере Client. Пока только диагностика, без генерации.</p>
   <Switch label="Подключить ComfyUI" checked={enabled} disabled={pending||!query.data} onChange={setEnabled}/>
   <label>Порт 127.0.0.1<input type="number" min={1} max={65535} value={port} disabled={pending||!query.data} onChange={e=>setPort(e.target.value)}/></label>
   <button type="button" disabled={pending||!valid||!dirty} onClick={()=>void save()}>Сохранить</button>
   <button type="button" disabled={pending||dirty||!query.data?.enabled} onClick={()=>void probe()}>{pending?'Проверка…':'Проверить подключение'}</button>
   {query.isError&&<p className="settings-feedback" data-error="true">{String(query.error)}</p>}
   {error&&<p className="settings-feedback" data-error="true">{error}</p>}
   {info&&<div className="react-editor-body"><strong>ComfyUI {info.version} · доступен</strong><p className="secondary">Задач в очереди: {info.queue_remaining}</p><MemoryGauge name="RAM" memory={{total:info.ram_total,used:info.ram_total-info.ram_free}}/>{info.devices.map((device,i)=><MemoryGauge key={i} name={device.name} memory={{total:device.vram_total,used:device.vram_total-device.vram_free}}/>)}</div>}
  </div>
 </details>;
}
export function ClientCodeMode({status}:{status?:Status}){
 const action=useClientAction('agent-code-mode');
 return <section className="panel"><header className="panel-header"><h2>Инструменты агентов</h2></header><div className="panel-body react-editor-body">
  <Switch label="Code Mode" checked={status?.code_mode_enabled===true} disabled={action.pending||status?.code_mode_enabled===undefined} onChange={enabled=>void action.perform('/local/agents/code-mode',{enabled})} help="Глобально для всех моделей в Work: Compute, API и Open WebUI. Модель сама решает, когда использовать инструмент."/>
  <p className="secondary">Пакетное чтение и фильтрация файлов в изолированном JavaScript. Обычные инструменты остаются доступны. Chat и Review не изменяются. Настройка применяется к новым запускам Work.</p>
  <ClientVisionModels status={status}/>
  <ClientComfyConnection/>
  {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
 </div></section>;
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
