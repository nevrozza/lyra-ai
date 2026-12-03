import {Activity,useEffect,useState} from 'react';
import {useStatus,currentStatus} from './state';
import {ClientConnection} from './Connection';
import {ClientProjects,ClientApprovals} from './Projects';
import {ClientResources,ClientMcp} from './Resources';
const views=['projects','system','connection','overview'] as const;
type View=typeof views[number];
const titles:Record<View,string>={projects:'Проекты',system:'Система',connection:'Подключение',overview:'Обзор'};
const states:Record<string,string>={not_paired:'Нет сопряжения',connecting:'Подключение',syncing:'Синхронизация',ready:'Подключено',reconnecting:'Переподключение',credential_error:'Ошибка сопряжения',stopped:'Остановлено'};
function initial():View|undefined{try{const saved=sessionStorage.getItem('lyra-client-view');return views.find(v=>v===saved);}catch{return undefined;}}
export function ClientApp({openViewer}:{openViewer():void}){
  const query=useStatus(true);
  const status=currentStatus(query);
  const [selected,setSelected]=useState(initial);
  const view=selected??(status?.compute_endpoint?'projects':'connection');
  useEffect(()=>{if(!selected&&status)setSelected(status.compute_endpoint?'projects':'connection');},[status,selected]);
  function navigate(next:View){setSelected(next);try{sessionStorage.setItem('lyra-client-view',next);}catch{}}
  const [visited,setVisited]=useState<Set<View>>(()=>new Set([view]));
  useEffect(()=>setVisited(old=>old.has(view)?old:new Set([...old,view])),[view]);
  const shown=(item:View)=>view===item||view==='overview';
  const keep=(item:View)=>shown(item)||visited.has(item)||visited.has('overview');
  const approvals=(status?.project_approvals.length??0)+(status?.approvals.filter(item=>!item.running).length??0);
  return <main className="shell client-shell react-dashboard" data-client-view={view}>
    <header className="topbar client-header"><h1 className="identity">Lyra<svg className="identity-star" viewBox="32 11 23 23" aria-hidden="true"><path d="M43.5 11C44.8 18.9 47 21.2 54.4 22.5C47 23.8 44.8 26.1 43.5 34C42.2 26.1 40 23.8 32.6 22.5C40 21.2 42.2 18.9 43.5 11Z" fill="currentColor"/></svg><span className="client-word">Client</span></h1>
      <nav className="dashboard-navigation client-navigation" aria-label="Разделы Lyra Client">{views.map(item=><button key={item} aria-pressed={item===view} onClick={()=>navigate(item)}><span aria-hidden="true" className="lyra-client-nav-icon">{item==='projects'?'▱':item==='system'?'▦':item==='connection'?'↔':'▥'}</span>{titles[item]}{item==='projects'&&approvals>0&&<span className="client-count">{approvals}</span>}</button>)}</nav>
      <span className="runtime-state client-connection-status" role="status" data-state={status?.transport==='ready'?'ready':status?'waiting':'error'}>{status?states[status.transport]??status.transport:query.isPending?'Подключение…':'Недоступно'}</span>
    </header>
    {(query.error||status?.error||status?.access_error)&&<p className="settings-feedback" data-error="true" role="alert">{query.error?.message||status?.error||status?.access_error}</p>}
    <div className="react-content">
      {keep('connection')&&<Activity mode={shown('connection')?'visible':'hidden'}><ClientConnection status={status}/></Activity>}
      {keep('projects')&&<Activity mode={shown('projects')?'visible':'hidden'}><ClientProjects status={status}/></Activity>}
      <ClientApprovals status={status} visible={view==='projects'||view==='overview'||approvals>0||Boolean(status?.approvals.some(a=>a.running))}/>
      {keep('system')&&<Activity mode={shown('system')?'visible':'hidden'}><ClientResources status={status} openViewer={openViewer}/></Activity>}
      {(view==='connection'||view==='system'||view==='overview')&&<ClientMcp status={status}/>}
    </div>
  </main>;
}
