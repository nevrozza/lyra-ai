import {confirmAction} from '../components/confirm';
import {Switch} from '../components/Switch';
import {memo,useEffect,useState} from 'react';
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
const piPhases:Record<string,string>={validating:'Проверка Node.js',downloading_node:'Загрузка официального Node.js',resolving:'Разрешение зависимостей',installing:'Установка пакетов',verifying:'Проверка файлов',checking:'Проверка Pi в песочнице',publishing:'Активация версии',completed:'Установка завершена',failed:'Ошибка установки'};
export function ClientPiRuntime({status}:{status?:Status}){
 const runtime=status?.pi_runtime;
 const action=useClientAction('pi-runtime');
 const [nodeRoot,setNodeRoot]=useState('');
 const [version,setVersion]=useState('latest');
 const [custom,setCustom]=useState(false);
 const roots=runtime?.node_roots??[];
 const root=custom?nodeRoot:nodeRoot||roots[0]||'';
 const busy=action.pending||!!runtime?.install?.busy;
 const supported=runtime?.install_supported===true;
 async function install(){
  if(!root.trim()||!version.trim()||busy)return;
  if(!await confirmAction('Установить официальный Pi из npm? При выборе Homebrew на macOS Lyra скачает официальную сборку той же версии Node.js в свою приватную область. Текущие сессии сохранят свою версию.'))return;
  await action.perform('/local/pi-runtime/install',{node_root:root.trim(),version:version.trim()});
 }
 return <section className="panel"><header className="panel-header"><h2>Pi Runtime</h2><span className="client-status-pill" data-tone={runtime?.selected?'ready':undefined}>{runtime?.selected?'Готов':runtime?'Не установлен':'—'}</span></header>
  <div className="panel-body react-editor-body">
   <p className="secondary">Агентный цикл для Chat и Work выполняется на этом устройстве. Compute предоставляет только инференс.</p>
   <div className="client-runtime-summary">
    <div><span className="secondary">Активная версия</span><strong>{runtime?.generation??'Не установлена'}</strong></div>
    <div><span className="secondary">Песочница</span><strong>{runtime?.sandbox??'—'}</strong></div>
   </div>
   {runtime?.error&&<p className="settings-feedback" data-error="true">{runtime.error}</p>}
   {runtime&&!supported&&<p className="secondary">Автоматическая установка для этой платформы ещё недоступна.</p>}
   {supported&&<div className="client-runtime-install react-editor-body"><strong>{runtime?.selected?'Обновление Runtime':'Установка Runtime'}</strong>
    {roots.length>0&&<label>Node.js<select disabled={busy} value={custom?'custom':root} onChange={e=>{setCustom(e.target.value==='custom');setNodeRoot(e.target.value==='custom'?'':e.target.value);}}>{roots.map(path=><option key={path} value={path}>{path}</option>)}<option value="custom">Другая дистрибуция…</option></select></label>}
    {(custom||!roots.length)&&<label>Путь к Node.js<input disabled={busy} value={nodeRoot} onChange={e=>setNodeRoot(e.target.value)} placeholder={navigator.platform.toLowerCase().includes('win')?'C:\\Program Files\\nodejs':'/opt/homebrew/bin/node'} /></label>}
    <p className="secondary">Нужен доверенный Node.js с npm, вне папок проектов. На macOS можно вставить абсолютный путь из <code>which node</code>, каталог bin или корень дистрибуции. При выборе Homebrew Lyra скачает и проверит официальную сборку той же версии Node.js для Pi; системная установка не меняется.</p>
    <label>Версия Pi<input disabled={busy} value={version} onChange={e=>setVersion(e.target.value)} placeholder="latest или 1.2.3"/></label>
    <button disabled={!status||busy||!root.trim()||!version.trim()} onClick={()=>void install()}>{busy?'Устанавливается…':runtime?.selected?'Обновить Pi':'Установить Pi'}</button>
   </div>}
   {runtime?.install?.phase&&<div className="client-runtime-progress react-editor-body" role="status"><div className="client-item-title"><strong>{piPhases[runtime.install.phase]??runtime.install.phase}{runtime.install.busy?'…':''}</strong>{runtime.install.requested_version&&<code>{runtime.install.requested_version}</code>}</div>{runtime.install.busy&&<progress aria-label="Стадия установки Pi" max={7} value={Math.max(0,['validating','downloading_node','resolving','installing','verifying','checking','publishing'].indexOf(runtime.install.phase))}/>}<span className="secondary">{runtime.install.busy?'Выполняется проверка и защищённая установка. Активная версия меняется только после успеха.':runtime.install.phase==='completed'?'Новая версия готова к работе.':runtime.install.phase==='failed'?'Активная версия не заменена.':''}</span></div>}
   {(action.error||runtime?.install?.error)&&<p className="settings-feedback" data-error="true">{action.error||runtime?.install?.error}</p>}
  </div>
 </section>;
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
  </div></section>;
}
