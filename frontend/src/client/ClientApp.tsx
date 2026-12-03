import {Activity,useEffect,useLayoutEffect,useRef,useState} from 'react';
import {Identity,NavIcon} from '../components/Navigation';
import {Feedback,Skeleton} from '../components/Feedback';
import {useStatus,currentStatus} from './state';
import {ClientConnection} from './Connection';
import {ClientApprovals,ClientProjects} from './Projects';
import {ClientWorkspace} from './Workspace';
import {ClientTaskQueue} from './ClientTaskQueue';
import {ClientSystemSettings,ClientMcp} from './Resources';
import {nodeSummary} from './node-summary';

const views=['projects','connection','queue','system','sidebar'] as const;
type View=typeof views[number];
const titles:Record<View,string>={projects:'Проекты',connection:'Ноды',queue:'Задачи',system:'Настройки',sidebar:'Боковая панель'};
const icons={projects:'projects',connection:'connection',queue:'tools',system:'system',sidebar:'sidebar'} as const;
function initial():View|undefined{
 if(new URLSearchParams(location.search).get('view')==='sidebar')return 'sidebar';
 try{const saved=sessionStorage.getItem('lyra-client-view');return saved==='overview'?'projects':views.find(v=>v===saved);}catch{return undefined;}
}
export function ClientApp({openViewer}:{openViewer(nodeId:string):void}){
 const query=useStatus(true),status=currentStatus(query),nodes=nodeSummary(status);
 const [selected,setSelected]=useState(initial);
 const view=selected??(status?.projects.length?'projects':'connection');
 const [manage,setManage]=useState(false);
 const tasks=status?.client_queue?.flatMap(b=>b.tasks)??[];
 const active=tasks.filter(t=>t.status==='running').length;
 const waiting=tasks.filter(t=>t.status==='queued').length;
 const attention=tasks.filter(t=>['unknown','attention'].includes(t.status)).length;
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
 const counts:Partial<Record<View,number>>={projects:approvals,connection:nodes.total,queue:active+waiting+attention};
 return <main className="shell client-shell react-dashboard client-redesign" data-client-view={view}>
  <header className="topbar client-header"><Identity client/>
   {compact&&<button className="unload client-sidebar-exit" onClick={()=>navigate('projects')} aria-label="Полный интерфейс" title="Полный интерфейс">↗</button>}
   <span className="runtime-state client-connection-status" role="status" data-state={nodes.online>0?'ready':status?'waiting':'error'}>{status?nodes.online+' / '+nodes.total+' нод онлайн':query.isPending?'Подключение…':'Недоступно'}</span>
  </header>
  <div className="client-app-grid">
   {!compact&&<nav className="client-main-nav" aria-label="Разделы Lyra Client">
    {views.map(item=><button type="button" key={item} aria-current={view===item?'page':undefined} onClick={()=>navigate(item)}><NavIcon view={icons[item]}/><span>{titles[item]}</span>{!!counts[item]&&<small>{counts[item]}</small>}</button>)}
   </nav>}
   <div className="react-content client-view-content">
    {(query.error||status?.access_error)&&<Feedback error message={query.error?.message||status?.access_error||'Нет связи'}/>}
    {query.isPending&&!status&&<Skeleton label="Подключаемся к Lyra Client…"/>}
    {!compact&&<header className="client-view-heading"><div><h2>{titles[view]}</h2><p className="secondary">{view==='projects'?'Рабочие пространства и диалоги':view==='connection'?'Вычислительные устройства и провайдеры':view==='queue'?'Выполнение и история назначений':'Параметры Client и интеграции'}</p></div>{view==='projects'&&<button className="unload" aria-expanded={manage} onClick={()=>setManage(v=>!v)}>{manage?'Скрыть настройки проектов':'Управление проектами'}</button>}</header>}
    {(workspaceVisible||visited.has('projects')||visited.has('sidebar'))&&<Activity mode={workspaceVisible?'visible':'hidden'}>
     {!compact&&manage&&<ClientProjects status={status}/>}
     <ClientWorkspace status={status} compact={compact} visible={workspaceVisible} onManage={()=>setManage(true)}/>
    </Activity>}
    {keep('connection')&&<Activity mode={view==='connection'?'visible':'hidden'}><ClientConnection status={status} openViewer={openViewer}/></Activity>}
    {keep('queue')&&<Activity mode={view==='queue'?'visible':'hidden'}><ClientTaskQueue status={status} standalone/></Activity>}
    <ClientApprovals status={status} visible={!workspaceVisible&&(approvals>0||Boolean(status?.approvals.some(a=>a.running)))}/>
    {keep('system')&&<Activity mode={view==='system'?'visible':'hidden'}><ClientSystemSettings status={status}/>{view==='system'&&<ClientMcp status={status}/>}</Activity>}
   </div>
  </div>
 </main>;
}
