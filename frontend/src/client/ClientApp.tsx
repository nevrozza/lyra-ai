import {Activity,useEffect,useLayoutEffect,useRef,useState} from 'react';
import {Identity,NavIcon} from '../components/Navigation';
import {Feedback,Skeleton} from '../components/Feedback';
import {useStatus,currentStatus} from './state';
import {ClientConnection} from './Connection';
import {ClientApprovals,ClientProjects} from './Projects';
import {ClientWorkspace} from './Workspace';
import {ClientWorkspaceAccess,ClientMcp,ClientPiRuntime} from './Resources';
import {nodeSummary} from './node-summary';
import {projectQueueAttention} from './project-queue';
import {Skills} from '../views/Skills';
import {McpServers} from '../views/McpServers';

const views=['projects','connection','agents','system'] as const;
type View=typeof views[number]|'sidebar';
const titles:Record<View,string>={projects:'Проекты',connection:'Ноды',agents:'Агенты',system:'Настройки',sidebar:'Боковая панель'};
const icons={projects:'projects',connection:'connection',agents:'tools',system:'system'} as const;
function initial():View|undefined{
 if(new URLSearchParams(location.search).get('view')==='sidebar')return 'sidebar';
 try{const saved=sessionStorage.getItem('lyra-client-view');return saved==='overview'||saved==='queue'||saved==='sidebar'?'projects':views.find(v=>v===saved);}catch{return undefined;}
}
export function ClientApp({openViewer}:{openViewer(nodeId:string):void}){
 const query=useStatus(true),status=currentStatus(query),nodes=nodeSummary(status);
 const [selected,setSelected]=useState(initial);
 const view=selected??(status?.projects.length?'projects':'connection');
 const [manage,setManage]=useState(false);
 const [agentView,setAgentView]=useState<'skills'|'mcp'>('skills');
 const attention=projectQueueAttention(status?.client_queue??[]);
 const approvals=(status?.project_approvals.length??0)+(status?.approvals.filter(item=>!item.running).length??0);
 const [visited,setVisited]=useState<Set<View>>(()=>new Set([view]));
 const positions=useRef(new Map<View,number>()),previous=useRef(view);
 useEffect(()=>{if(!selected&&status)setSelected(status.projects.length?'projects':'connection');},[status,selected]);
 useEffect(()=>setVisited(old=>old.has(view)?old:new Set([...old,view])),[view]);
 useLayoutEffect(()=>{if(previous.current!==view){previous.current=view;window.scrollTo({top:positions.current.get(view)??0,behavior:'instant'});}},[view]);
 useEffect(()=>{const save=()=>positions.current.set(previous.current,window.scrollY);window.addEventListener('scroll',save,{passive:true});return()=>window.removeEventListener('scroll',save);},[]);
 function navigate(next:View){setSelected(next);try{sessionStorage.setItem('lyra-client-view',next);const url=new URL(location.href);if(next==='sidebar')url.searchParams.set('view','sidebar');else url.searchParams.delete('view');history.replaceState(null,'',url.pathname+url.search+url.hash);}catch{}}
 const keep=(item:View)=>view===item||visited.has(item);
 const compact=view==='sidebar',workspaceVisible=view==='projects'||compact;
 const counts:Partial<Record<View,number>>={projects:approvals+attention,connection:nodes.total};
 return <main className="shell client-shell react-dashboard client-redesign" data-client-view={view}>
  <header className="topbar client-header"><Identity client/>
   <span className="runtime-state client-connection-status" role="status" data-state={nodes.online>0?'ready':status?'waiting':'error'}>{status?nodes.online+' / '+nodes.total+' нод онлайн':query.isPending?'Подключение…':'Недоступно'}</span>
   <button className="unload client-layout-toggle" onClick={()=>navigate(compact?'projects':'sidebar')} aria-label={compact?'Полный интерфейс':'Боковая панель'} title={compact?'Полный интерфейс':'Боковая панель'} aria-pressed={compact}><NavIcon view="sidebar"/></button>
  </header>
  <div className="client-app-grid">
   {!compact&&<nav className="client-main-nav" aria-label="Разделы Lyra Client">
    {views.map(item=><button type="button" key={item} aria-current={view===item?'page':undefined} onClick={()=>navigate(item)}><NavIcon view={icons[item]}/><span>{titles[item]}</span>{!!counts[item]&&<small>{counts[item]}</small>}</button>)}
   </nav>}
   <div className="react-content client-view-content">
    {(query.error||status?.access_error)&&<Feedback error message={query.error?.message||status?.access_error||'Нет связи'}/>}
    {query.isPending&&!status&&<Skeleton label="Подключаемся к Lyra Client…"/>}
    {!compact&&<header className="client-view-heading"><div><h2>{titles[view]}</h2><p className="secondary">{view==='projects'?'Рабочие пространства и диалоги':view==='connection'?'Вычислительные устройства и провайдеры':view==='agents'?'Глобальные инструкции, скиллы, роли и MCP':'Параметры Client и интеграции'}</p></div>{view==='projects'&&<button className="unload" aria-expanded={manage} onClick={()=>setManage(v=>!v)}>{manage?'Скрыть настройки проектов':'Управление проектами'}</button>}</header>}
    {(workspaceVisible||visited.has('projects')||visited.has('sidebar'))&&<Activity mode={workspaceVisible?'visible':'hidden'}>
     {!compact&&manage&&<><ClientWorkspaceAccess status={status}/><ClientProjects status={status}/></>}
     <ClientWorkspace status={status} compact={compact} visible={workspaceVisible} onManage={()=>setManage(true)}/>
    </Activity>}
    {keep('connection')&&<Activity mode={view==='connection'?'visible':'hidden'}><ClientConnection status={status} openViewer={openViewer}/></Activity>}
    <ClientApprovals status={status} visible={!workspaceVisible&&(approvals>0||Boolean(status?.approvals.some(a=>a.running)))}/>
    {view==='agents'&&<><nav className="client-subnav" aria-label="Разделы агентов"><button type="button" className="unload" aria-pressed={agentView==='skills'} onClick={()=>setAgentView('skills')}>Скиллы</button><button type="button" className="unload" aria-pressed={agentView==='mcp'} onClick={()=>setAgentView('mcp')}>MCP</button></nav><Activity mode={agentView==='skills'?'visible':'hidden'}><Skills/></Activity><Activity mode={agentView==='mcp'?'visible':'hidden'}><McpServers/></Activity></>}
    {keep('system')&&<Activity mode={view==='system'?'visible':'hidden'}><ClientPiRuntime status={status}/>{view==='system'&&<ClientMcp status={status}/>}</Activity>}
   </div>
  </div>
 </main>;
}
