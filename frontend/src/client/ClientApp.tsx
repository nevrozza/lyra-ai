import {Activity,useEffect,useLayoutEffect,useRef,useState} from 'react';
import {Identity,NavIcon} from '../components/Navigation';
import {Feedback,Skeleton} from '../components/Feedback';
import {useStatus,currentStatus} from './state';
import {ClientConnection} from './Connection';
import {ClientApprovals} from './Projects';
import {ClientWorkspace} from './Workspace';
import {ClientOrchestrator} from './Orchestrator';
import {ClientWorkspaceAccess,ClientMcp,ClientPiRuntime,ClientCodeMode,ClientVisionModels} from './Resources';
import {ClientLauncher} from './Launcher';
import {nodeSummary} from './node-summary';
import {projectQueueAttention} from './project-queue';
import {Skills} from '../views/Skills';
import {McpServers} from '../views/McpServers';
import {AgentToolRequests,useAgentToolRequests} from '../components/AgentToolRequests';
import {Dialog} from '../components/Dialog';

const views=['projects','orchestrator','connection','agents','system'] as const;
type View=typeof views[number]|'sidebar';
const titles:Record<View,string>={projects:'Проекты',orchestrator:'Оркестратор',connection:'Ноды',agents:'Агенты',system:'Настройки',sidebar:'Боковая панель'};
const icons={projects:'projects',orchestrator:'orchestrator',connection:'connection',agents:'tools',system:'system'} as const;
function initial():View|undefined{
 if(new URLSearchParams(location.search).get('view')==='sidebar')return 'sidebar';
 try{const saved=sessionStorage.getItem('lyra-client-view');return saved==='overview'||saved==='queue'||saved==='sidebar'?'projects':views.find(v=>v===saved);}catch{return undefined;}
}
export function ClientApp({openViewer}:{openViewer(nodeId:string):void}){
 const query=useStatus(),status=currentStatus(query),nodes=nodeSummary(status);
 const [selected,setSelected]=useState(initial);
 const view=selected??(status?.projects.length?'projects':'connection');
 const [agentView,setAgentView]=useState<'skills'|'mcp'>('skills');
 const [approvalCenter,setApprovalCenter]=useState(false);
 const extensionRequests=useAgentToolRequests();
 const pendingExtensions=extensionRequests.isError?[]:extensionRequests.data?.data??[];
 const skillRequests=pendingExtensions.filter(r=>!r.tool.includes('mcp_server')).length;
 const mcpRequests=pendingExtensions.length-skillRequests;
 const attention=projectQueueAttention(status?.client_queue??[]);
 const approvals=(status?.project_approvals.length??0)+(status?.approvals.filter(item=>!item.running).length??0);
 const [visited,setVisited]=useState<Set<View>>(()=>new Set([view]));
 const positions=useRef(new Map<View,number>()),previous=useRef(view);
 useEffect(()=>{if(!selected&&status)setSelected(status.projects.length?'projects':'connection');},[status,selected]);
 useEffect(()=>setVisited(old=>old.has(view)?old:new Set([...old,view])),[view]);
 useLayoutEffect(()=>{if(previous.current!==view){previous.current=view;window.scrollTo({top:positions.current.get(view)??0,behavior:'instant'});}},[view]);
 useEffect(()=>{const save=()=>positions.current.set(previous.current,window.scrollY);window.addEventListener('scroll',save,{passive:true});return()=>window.removeEventListener('scroll',save);},[]);
 function navigate(next:typeof views[number]){if(selected==='sidebar')return;setSelected(next);try{sessionStorage.setItem('lyra-client-view',next);}catch{}}
 const keep=(item:View)=>view===item||visited.has(item);
 const compact=view==='sidebar',workspaceVisible=view==='projects'||compact;
 const counts:Partial<Record<View,number>>={projects:approvals+attention,connection:nodes.total,agents:pendingExtensions.length};
 return <main className="shell client-shell react-dashboard client-redesign" data-client-view={view}>
  <header className="topbar client-header"><Identity client/>
   <span className="runtime-state client-connection-status" role="status" data-state={nodes.online>0?'ready':status?'waiting':'error'}>{status?nodes.online+' / '+nodes.total+' нод онлайн':query.isPending?'Подключение…':'Недоступно'}</span>
   <button type="button" className="unload client-approval-center-button" aria-label={'Подтверждения · '+(approvals+pendingExtensions.length)} title="Центр подтверждений" onClick={()=>setApprovalCenter(true)}><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M18 8a6 6 0 0 0-12 0c0 7-3 7-3 9h18c0-2-3-2-3-9M10 21h4"/></svg>{approvals+pendingExtensions.length>0&&<span className="client-approval-count">{approvals+pendingExtensions.length}</span>}</button>
  </header>
  {approvalCenter&&<Dialog title="Подтверждения" busy={false} onClose={()=>setApprovalCenter(false)} className="client-approval-center-dialog">
   <AgentToolRequests kind="all"/>
   <ClientApprovals status={status} visible={!!(approvals||status?.approvals.length||status?.approval_error)} compact/>
   {(!status||query.isError)&&<p className="settings-feedback" data-error="true">Client недоступен. Подтверждения не могут быть отправлены.</p>}
  </Dialog>}
  <div className="client-app-grid">
   {!compact&&<nav className="client-main-nav" aria-label="Разделы Lyra Client">
    {views.map(item=><button type="button" key={item} aria-current={view===item?'page':undefined} onClick={()=>navigate(item)}><NavIcon view={icons[item]}/><span>{titles[item]}</span>{!!counts[item]&&<small>{counts[item]}</small>}</button>)}
   </nav>}
   <div className="react-content client-view-content">
    {(query.error||status?.access_error)&&<Feedback error message={query.error?.message||status?.access_error||'Нет связи'}/>}
    {query.isPending&&!status&&<Skeleton label="Подключаемся к Lyra Client…"/>}
    {!compact&&view!=='projects'&&view!=='orchestrator'&&<header className="client-view-heading"><div><h2>{titles[view]}</h2><p className="secondary">{view==='connection'?'Вычислительные устройства и провайдеры':view==='agents'?'Глобальные инструкции, инструменты, скиллы, роли и MCP':'Параметры Client и интеграции'}</p></div></header>}
    {(workspaceVisible||visited.has('projects')||visited.has('sidebar'))&&<Activity mode={workspaceVisible?'visible':'hidden'}>
     <ClientWorkspace status={status} compact={compact} visible={workspaceVisible}/>
    </Activity>}
    {keep('orchestrator')&&<Activity mode={view==='orchestrator'?'visible':'hidden'}><ClientOrchestrator status={status} visible={view==='orchestrator'} onProjects={()=>navigate('projects')} onNodes={()=>navigate('connection')}/></Activity>}
    {keep('connection')&&<Activity mode={view==='connection'?'visible':'hidden'}><ClientConnection status={status} openViewer={openViewer}/></Activity>}
    <ClientApprovals status={status} visible={!workspaceVisible&&(approvals>0||Boolean(status?.approvals.some(a=>a.running)))}/>
    {view==='agents'&&<><ClientCodeMode status={status}/><ClientVisionModels status={status}/><nav className="client-subnav" aria-label="Разделы агентов"><button type="button" className="unload" aria-pressed={agentView==='skills'} onClick={()=>setAgentView('skills')}>Скиллы{skillRequests>0&&' · '+skillRequests}</button><button type="button" className="unload" aria-pressed={agentView==='mcp'} onClick={()=>setAgentView('mcp')}>MCP{mcpRequests>0&&' · '+mcpRequests}</button></nav><Activity mode={agentView==='skills'?'visible':'hidden'}><Skills/></Activity><Activity mode={agentView==='mcp'?'visible':'hidden'}><McpServers/></Activity></>}
    {keep('system')&&<Activity mode={view==='system'?'visible':'hidden'}><ClientMcp status={status}/><ClientWorkspaceAccess status={status}/><ClientPiRuntime status={status}/><ClientLauncher status={status}/></Activity>}
   </div>
  </div>
 </main>;
}
