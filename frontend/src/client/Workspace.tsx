import {useEffect,useLayoutEffect,useMemo,useRef,useState,type ReactNode} from 'react';
import {useQuery} from '@tanstack/react-query';
import {clientRequest} from './api';
import {clientQueries} from './state';
import {ClientProjects,ClientApprovals} from './Projects';
import {Gauge,MemoryGauge} from './Resources';
import type {Status} from './types';
import type {Chat,Project,Message,Delegation,ExecutionNode} from '../api/types';
import {ClientNodeDuties} from './NodeDuties';
import {ClientTaskQueue} from './ClientTaskQueue';
import {LocalProjectChats} from './LocalProjectChats';
import {Activity,HistoryMessage} from '../components/ChatHistory';
import {HistoryDisclosureContext} from '../components/MessageMeta';
import {LiveChatView} from '../components/LiveChatView';
import {TaskDetails,taskStatus} from '../views/TaskDetails';
import {ModelSelect} from '../components/ModelSelect';
import {confirmAction} from '../components/confirm';
import {groupHistory} from '../state/history-layout';
import {requestFor,outcomeUnknown,type ChatRequest} from '../state/chat-request';
import {ApiError} from '../api/read';
import {modelLabel} from '../state/model-label';

type Selection={project:number;chat:number};
interface ChatView {projects:Project[];execution_nodes?:ExecutionNode[];delegations:Record<string,Delegation>;history:Message[]|null;project_id:number|null;session_id:number|null}
type Action={action:'read';project_id?:number;session_id?:number}|{action:'create';project_id:number;name:string;mode:'chat'|'work'}|({action:'send';session_id:number}&Omit<ChatRequest,'project_session_id'>)|{action:'stop';project_id:number;session_id:number;delegation_id:number};
const call=<T,>(epoch:string,action:Action,signal?:AbortSignal)=>clientRequest<T>('/local/chat',{epoch,action},signal);
const activeFor=(project:Project,chat:Chat,delegations:Record<string,Delegation>)=>{
 const owner=chat.job?chat:project.sessions.find(item=>item.job?.chat_session_id===chat.id);
 return {owner,active:Object.entries(delegations).find(([,task])=>task.project_session_id===chat.id||task.project_session_id===owner?.id)};
};
function Monitor({status}:{status?:Status}){
 const online=(status?.compute_nodes??[]).filter(n=>n.online&&n.compute_status);
 const [open,setOpen]=useState(()=>{try{return localStorage.getItem('lyra.client.monitor')==='true';}catch{return false;}});
 const pct=(n?:number|null)=>n==null?'—':Math.round(n)+'%';
 return <details className="panel client-workspace-disclosure" open={open} onToggle={event=>{const next=event.currentTarget.open;setOpen(next);try{localStorage.setItem('lyra.client.monitor',String(next));}catch{}}}>
  <summary><span>Мониторинг</span><span className="secondary">{online.length?online.length+' ПК · '+online.reduce((sum,n)=>sum+(n.compute_status?.active_tasks??0),0)+' задач':'Нет связи с ПК'}</span></summary>
  <div className="client-monitor-body">
   {!online.length&&<p className="secondary">Нет актуальных метрик.</p>}
   {online.map(node=>{
    const compute=node.compute_status!,hw=compute.hardware;
    const loaded=[...(compute.ollama?.loaded??[]).map(model=>model.name),...(compute.rustingstrata?.residency?.model?[compute.rustingstrata.residency.model]:[])];
    return <section className="client-monitor-node" key={node.slot}>
     <strong>Compute · {node.slot+1}</strong><Gauge name="CPU" value={hw?.cpu_percent}/><MemoryGauge name="RAM" memory={hw?.ram}/>
     {hw?.gpus?.map((gpu,i)=><div className="client-monitor-gpu" key={gpu.name+i}><strong>{gpu.name}</strong><Gauge name="GPU" value={gpu.load} detail={pct(gpu.load)+(gpu.temperature==null?'':' · '+gpu.temperature+' °C')}/><MemoryGauge name="VRAM" memory={gpu.vram}/></div>)}
     {loaded.length>0&&<div className="client-loaded"><strong>Модели в памяти</strong>{loaded.map((name,i)=><span key={i}>{modelLabel(name,compute.inference_model_labels)}</span>)}</div>}
     {compute.rustingstrata?.residency?.loading&&<span className="secondary">RustingStrata загружает модель…</span>}
    </section>;
   })}
  </div>
 </details>;
}
export function ClientWorkspace({status,compact,visible,showQueue,onManage}:{status?:Status;compact:boolean;visible:boolean;showQueue:boolean;onManage():void}){
 const epoch=status?.transport==='ready'&&status.access?status.chat_epoch:undefined;
 const [legacyOpen,setLegacyOpen]=useState(false);
 const approvals=Boolean(status?.project_approvals.length||status?.approvals.length||status?.approval_error);
 const permissions=<ClientApprovals status={status} visible={visible&&approvals} compact={compact}/>;
 return <div className="client-workspace" data-compact={compact}>
  {compact&&<Monitor status={status}/>}
  <LocalProjectChats status={status} compact={compact} visible={visible} showQueue={showQueue&&!compact} onManage={onManage}/>
  {permissions}
  <details className="panel client-workspace-disclosure" onToggle={e=>setLegacyOpen(e.currentTarget.open)}><summary><span>Старые чаты Compute</span><span className="secondary">Совместимость</span></summary>{legacyOpen&&(epoch?<Chats key={epoch} epoch={epoch} status={status!} compact={compact} visible={visible} permissions={null} showQueue={false} onManage={onManage}/>:<div className="panel-body secondary">Для старой истории подключи исходный Compute. Новые чаты и проекты хранятся на Client.</div>)}</details>
  {compact&&<details className="panel client-workspace-disclosure"><summary><span>Проекты на клиенте</span><span className="secondary">{status?.projects.length??'—'}</span></summary><ClientProjects status={status}/></details>}
 </div>;
}
interface Draft {text:string;model?:string;pending?:ChatRequest;uncertain?:ChatRequest;notice?:string;stopping?:boolean}
const emptyDraft:Draft={text:''};
function Chats({epoch,status,compact,visible,permissions,showQueue,onManage}:{epoch:string;status:Status;compact:boolean;visible:boolean;permissions:ReactNode;showQueue:boolean;onManage():void}){
 const [selected,setSelected]=useState<Selection|null>(null);
 const [tree,setTree]=useState(()=>!compact);
 const [archive,setArchive]=useState(false);
 const [editingDuties,setEditingDuties]=useState<number>();
 const [drafts,setDrafts]=useState<Record<string,Draft>>({});
 const draftRef=useRef(drafts);
 function patch(key:string,change:Partial<Draft>){const next={...draftRef.current,[key]:{...(draftRef.current[key]??emptyDraft),...change}};draftRef.current=next;setDrafts(next);}
 const query=useQuery({queryKey:['client-owner','chats',epoch,selected?.project??null,selected?.chat??null],queryFn:({signal})=>call<ChatView>(epoch,{action:'read',project_id:selected?.project,session_id:selected?.chat},signal),enabled:visible,refetchInterval:query=>visible?(Object.keys(query.state.data?.delegations??{}).length?1000:2500):false,staleTime:0,gcTime:0,placeholderData:previous=>previous,retry:false});
 const data=query.isError?undefined:query.data;
 const dutiesProject=data?.projects.find(p=>p.id===editingDuties&&!p.archived);
 const localDutyProject=status.projects.find(p=>p.id===dutiesProject?.client_project_id&&p.enabled);
 const nodes=status.execution_nodes??[];
 const projects=(data?.projects??[]).filter(project=>archive?project.archived||project.sessions.some(chat=>chat.archived):!project.archived);
 const chats=(project:Project)=>project.sessions.filter(chat=>archive?project.archived||chat.archived:!chat.archived);
 const project=projects.find(p=>p.id===selected?.project),chat=project&&chats(project).find(c=>c.id===selected?.chat);
 const match=!!data&&data.project_id===project?.id&&data.session_id===chat?.id;
 const messages=match?data?.history??[]:[];
 const {owner,active}=project&&chat?activeFor(project,chat,data?.delegations??{}):{owner:undefined,active:undefined};
 const key=project&&chat?project.id+'/'+chat.id:'';
 const ui=drafts[key]??emptyDraft;
 const blocks=useMemo(()=>groupHistory(messages),[messages]);
 const viewport=useRef<HTMLDivElement>(null),follow=useRef(true);
 const [creating,setCreating]=useState<number|null>(null),[newName,setNewName]=useState(''),[newMode,setNewMode]=useState<'chat'|'work'>('work'),[createError,setCreateError]=useState(''),[createPending,setCreatePending]=useState(false);
 const models=[...new Set([...(status.compute_status?.ollama?.catalog?.names??[]),...(status.compute_status?.rustingstrata?.catalog?.names??[]).map(name=>name.startsWith('rustingstrata::')?name:'rustingstrata::'+name)])];
 const labels=status.compute_status?.inference_model_labels;
 const model=ui.model??owner?.job?.model??models[0]??'';
 const busy=!!(active||ui.pending||['queued','running'].includes(owner?.job?.status??''));
 const recovery=['context_full','output_limit','interrupted'].includes(owner?.job?.status??'');
 const writable=match&&!project?.archived&&!chat?.archived&&!query.isError&&!recovery;
 const refresh=()=>clientQueries.invalidateQueries({queryKey:['client-owner','chats',epoch]});
 useEffect(()=>{if(!data||query.isPlaceholderData)return;if(project&&chat)return;const candidates=projects.flatMap(p=>chats(p).map(c=>({p,c,active:!!activeFor(p,c,data.delegations).active})));const first=candidates.find(x=>x.active)??candidates[0];if(first)setSelected({project:first.p.id,chat:first.c.id});else if(selected)setSelected(null);},[data,query.isPlaceholderData,archive,selected?.project,selected?.chat]);
 useEffect(()=>{if(query.error instanceof ApiError&&query.error.status===404&&selected)setSelected(null);},[query.error,selected]);
 useEffect(()=>{follow.current=true;},[key]);
 function scroll(){if(follow.current&&viewport.current)viewport.current.scrollTop=viewport.current.scrollHeight;}
 useLayoutEffect(scroll,[messages,active?.[1].thinking,active?.[1].live_text,active?.[1].live_tools,key,visible]);
 function select(p:Project,c:Chat){follow.current=true;setSelected({project:p.id,chat:c.id});if(compact)setTree(false);}
 async function create(){if(creating===null||createPending||!newName.trim())return;setCreatePending(true);setCreateError('');
  try{const result=await call<Chat>(epoch,{action:'create',project_id:creating,name:newName.trim(),mode:newMode});setSelected({project:creating,chat:result.id});setCreating(null);setNewName('');if(compact)setTree(false);await refresh();}
  catch(error){setCreateError(error instanceof Error?error.message:String(error));}finally{setCreatePending(false);}
 }
 async function send(){
  if(!project||!chat||!writable||busy||!ui.text.trim()||!models.includes(model)||draftRef.current[key]?.pending)return;
  const next={project_id:project.id,project_session_id:chat.id,model,mode:chat.mode,prompt:ui.text};
  if(ui.uncertain&&(ui.uncertain.prompt!==next.prompt||ui.uncertain.model!==next.model||ui.uncertain.mode!==next.mode)&&!await confirmAction('Исход предыдущего запроса неизвестен. Проверь историю и файлы перед отправкой нового запроса.'))return;
  const payload=requestFor(ui.uncertain,next,()=>crypto.randomUUID());
  patch(key,{pending:payload,uncertain:undefined,notice:undefined,text:''});
  try{await call(epoch,{action:'send',project_id:payload.project_id,session_id:payload.project_session_id,model:payload.model,mode:payload.mode,prompt:payload.prompt,request_id:payload.request_id});patch(key,{pending:undefined});}
  catch(error){const unknown=outcomeUnknown(error instanceof ApiError?error.status:undefined);patch(key,{pending:undefined,uncertain:unknown?payload:undefined,text:draftRef.current[key]?.text||payload.prompt,notice:(error instanceof Error?error.message:String(error))+(unknown?' · Исход неизвестен. Проверь историю и файлы; повтор того же запроса использует прежний ID.':'')});}
  finally{await refresh();}
 }
 async function stop(){
  if(!project||!active||!active[1].project_session_id||ui.stopping||active[1].stopping)return;
  patch(key,{stopping:true});try{await call(epoch,{action:'stop',project_id:project.id,session_id:active[1].project_session_id,delegation_id:Number(active[0])});}
  catch(error){patch(key,{notice:error instanceof Error?error.message:String(error)});}finally{patch(key,{stopping:false});await refresh();}
 }
 return <><section className="panel client-chats">
  <header className="panel-header client-chats-header"><button className="unload client-tree-toggle" aria-expanded={tree} onClick={()=>setTree(old=>!old)}><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true"><path d="M4 6h16M4 12h16M4 18h16"/></svg> Чаты</button><span className="secondary client-current-chat" title={chat?.name}>{chat?.name??'Выбери чат'}</span></header>
  {query.isError&&<p className="settings-feedback client-chat-error" data-error="true" role="alert">{query.error.message}</p>}
  {query.isPending&&!data&&<p className="secondary client-chat-error">Загружаем чаты…</p>}
  <div className="client-chat-layout" data-tree={tree}>
   {tree&&<aside className="client-chat-tree" aria-label="Проекты и чаты">
    <div className="client-tree-toolbar"><strong>Проекты</strong>{!compact&&<button className="unload" title="Управление проектами" aria-label="Управление проектами" onClick={onManage}>+</button>}</div><div className="react-segments"><button aria-pressed={!archive} onClick={()=>setArchive(false)}>Рабочие</button><button aria-pressed={archive} onClick={()=>setArchive(true)}>Архив</button></div>
    {projects.map(p=><details key={p.id} className="client-tree-project" open><summary>{p.name}</summary>
     {chats(p).map(c=>{const state=activeFor(p,c,data?.delegations??{});return <button key={c.id} type="button" className="react-chat-row" aria-pressed={selected?.project===p.id&&selected?.chat===c.id} onClick={()=>select(p,c)}><span>{c.group?c.group.name+' / ':''}{c.name}</span>{state.active?<span className="project-spinner" aria-label="В работе"/>:state.owner?.job?<small>{taskStatus(state.owner.job)}</small>:null}</button>;})}
     {!archive&&!!nodes.length&&!!p.client_project_id&&<button type="button" className="unload client-new-chat" onClick={()=>setEditingDuties(p.id)}>Обязанности нод</button>}
     {!archive&&<button type="button" className="unload client-new-chat" onClick={()=>{setCreating(p.id);setNewName('');setCreateError('');}}>+ Новый чат</button>}
     {creating===p.id&&<form className="client-new-chat-form" onSubmit={e=>{e.preventDefault();void create();}}><input aria-label="Название чата" type="text" value={newName} maxLength={120} onChange={e=>setNewName(e.target.value)}/><select aria-label="Режим нового чата" value={newMode} onChange={e=>setNewMode(e.target.value as 'chat'|'work')}><option value="work">Work</option><option value="chat">Chat</option></select><div className="react-composer-actions"><button disabled={createPending||!newName.trim()}>Создать</button><button type="button" className="unload" disabled={createPending} onClick={()=>setCreating(null)}>Отмена</button></div>{createError&&<p className="settings-feedback" data-error="true">{createError}</p>}</form>}
    </details>)}
    {!projects.length&&<p className="secondary">{archive?'Архив пуст.':'Нет синхронизированных проектов.'}</p>}
   </aside>}
   <article className="client-chat">
    {project&&chat&&<header className="client-chat-heading"><strong>{chat.name}</strong><span className="secondary">{project.name} · {chat.mode==='work'?'Work':'Chat'}</span></header>}
    <div className="react-messages client-chat-messages" ref={viewport} onScroll={e=>{const node=e.currentTarget;follow.current=node.scrollHeight-node.scrollTop-node.clientHeight<36;}}>
     {project&&chat&&match?<HistoryDisclosureContext.Provider value={'client:'+epoch+':'+key}>
       {blocks.map(block=>block.kind==='activity'?<Activity key={block.key} id={block.key} entries={block.entries} working={busy} labels={labels}/>:<HistoryMessage key={block.key} id={block.key} message={block.message} labels={labels}/>)}
       {ui.pending&&!messages.some(m=>m.request_id===ui.pending?.request_id)&&<HistoryMessage id={'pending:'+ui.pending.request_id} message={{role:'user',text:ui.pending.prompt}}/>}
       {!messages.length&&!ui.pending&&!active&&<p className="secondary">В этом чате пока нет сообщений.</p>}
       <LiveChatView activeId={active?.[0]} active={active?.[1]} owner={owner} location="Lyra Client" onUpdate={scroll} labels={labels}/>
     </HistoryDisclosureContext.Provider>:<p className="secondary">{chat?'Загружаем историю…':'Выбери проект и чат.'}</p>}
    </div>
    {permissions}
    {owner?.job&&match&&<TaskDetails job={owner.job} labels={labels}/>}
    {project&&chat&&!project.archived&&!chat.archived&&<form className="react-composer client-chat-composer" onSubmit={e=>{e.preventDefault();void send();}}>
     {ui.notice&&<p className="settings-feedback" data-error="true" role="alert">{ui.notice}</p>}
     {ui.pending&&!active&&<p className="secondary" role="status">Запрос отправлен · ожидаем Compute…</p>}
     {recovery&&<p className="secondary">Для продолжения прерванной задачи используй оркестратор.</p>}
     <textarea aria-label="Сообщение" rows={2} placeholder="Что нужно сделать?" value={ui.text} onChange={e=>patch(key,{text:e.target.value})} onKeyDown={e=>{if(e.key==='Enter'&&!e.shiftKey&&!e.ctrlKey&&!e.altKey&&!e.metaKey&&!e.nativeEvent.isComposing){e.preventDefault();if(!e.repeat)void send();}}}/>
     <div className="react-composer-actions"><ModelSelect models={models} labels={labels} value={model} disabled={busy||!writable} onChange={value=>patch(key,{model:value})}/>
      {active?<button type="button" className="unload" disabled={ui.stopping||active[1].stopping} onClick={()=>void stop()}>{ui.stopping?'Останавливаем…':'Остановить'}</button>:<button type="submit" disabled={!writable||busy||!ui.text.trim()||!models.includes(model)}>Отправить</button>}</div>
    </form>}
   </article>
  </div>
  {localDutyProject&&!!nodes.length&&<ClientNodeDuties key={localDutyProject.id} project={localDutyProject} status={status} onClose={()=>setEditingDuties(undefined)}/>}
 </section>{showQueue&&project?.client_project_id&&<ClientTaskQueue key={project.client_project_id} status={status} projectId={project.client_project_id}/>}</>;
}
