import {Activity,useEffect,useLayoutEffect,useRef,useState} from 'react';
import {Identity,Navigation} from '../components/Navigation';
import {Feedback,Skeleton} from '../components/Feedback';
import {useStatus,currentStatus} from './state';
import {ClientConnection} from './Connection';
import {ClientApprovals} from './Projects';
import {ClientWorkspace} from './Workspace';
import {ClientResources,ClientMcp} from './Resources';
const views=['projects','system','connection','overview','sidebar'] as const;
type View=typeof views[number];
const titles:Record<View,string>={projects:'Проекты',system:'Система',connection:'Подключение',overview:'Обзор',sidebar:'Боковая панель'};
const states:Record<string,string>={not_paired:'Нет сопряжения',connecting:'Подключение',syncing:'Синхронизация',ready:'Подключено',reconnecting:'Переподключение',credential_error:'Ошибка сопряжения',stopped:'Остановлено'};
function initial():View|undefined{if(new URLSearchParams(location.search).get('view')==='sidebar')return 'sidebar';try{const saved=sessionStorage.getItem('lyra-client-view');return views.find(v=>v===saved);}catch{return undefined;}}
export function ClientApp({openViewer}:{openViewer():void}){
  const query=useStatus(true);
  const status=currentStatus(query);
  const [selected,setSelected]=useState(initial);
  const view=selected??(status?.compute_endpoint?'projects':'connection');
  useEffect(()=>{if(!selected&&status)setSelected(status.compute_endpoint?'projects':'connection');},[status,selected]);
  function navigate(next:View){setSelected(next);try{sessionStorage.setItem('lyra-client-view',next);const url=new URL(location.href);if(next==='sidebar')url.searchParams.set('view','sidebar');else url.searchParams.delete('view');history.replaceState(null,'',url.pathname+url.search+url.hash);}catch{}}
  const [visited,setVisited]=useState<Set<View>>(()=>new Set([view]));
  useEffect(()=>setVisited(old=>old.has(view)?old:new Set([...old,view])),[view]);
  const positions=useRef(new Map<View,number>()),previous=useRef(view);
  useLayoutEffect(()=>{if(previous.current!==view){previous.current=view;window.scrollTo({top:positions.current.get(view)??0,behavior:'instant'});}},[view]);
  useEffect(()=>{const save=()=>positions.current.set(previous.current,window.scrollY);window.addEventListener('scroll',save,{passive:true});return()=>window.removeEventListener('scroll',save);},[]);
  const shown=(item:View)=>view===item||view==='overview';
  const keep=(item:View)=>shown(item)||visited.has(item)||visited.has('overview');
  const workspaceVisible=view==='projects'||view==='sidebar'||view==='overview';
  const approvals=(status?.project_approvals.length??0)+(status?.approvals.filter(item=>!item.running).length??0);
  return <main className="shell client-shell react-dashboard" data-client-view={view}>
    <header className="topbar client-header"><Identity client/>
      {view==='sidebar'?<button className="unload client-sidebar-exit" onClick={()=>navigate('projects')} title="Полный интерфейс" aria-label="Полный интерфейс">↗</button>:<Navigation items={views} labels={titles} selected={view} onSelect={navigate} client counts={{projects:approvals}}/>}
      <span className="runtime-state client-connection-status" role="status" data-state={status?.transport==='ready'?'ready':status?'waiting':'error'}>{status?states[status.transport]??status.transport:query.isPending?'Подключение…':'Недоступно'}</span>
    </header>
    {(query.error||status?.error||status?.access_error)&&<Feedback error message={query.error?.message||status?.error||status?.access_error||'Нет связи'}/>}
    <div className="react-content">
      {query.isPending&&!status&&<Skeleton label="Подключаемся к Lyra Client…"/>}
      {keep('connection')&&<Activity mode={shown('connection')?'visible':'hidden'}><ClientConnection status={status}/></Activity>}
      {(workspaceVisible||visited.has('projects')||visited.has('sidebar')||visited.has('overview'))&&<Activity mode={workspaceVisible?'visible':'hidden'}><ClientWorkspace status={status} compact={view==='sidebar'} visible={workspaceVisible}/></Activity>}
      <ClientApprovals status={status} visible={!workspaceVisible&&(approvals>0||Boolean(status?.approvals.some(a=>a.running)))}/>
      {keep('system')&&<Activity mode={shown('system')?'visible':'hidden'}><ClientResources status={status} openViewer={openViewer}/></Activity>}
      {(view==='connection'||view==='system'||view==='overview')&&<ClientMcp status={status}/>}
    </div>
  </main>;
}
