import {useEffect,useState} from 'react';
import {clientRequest} from './api';
import type {Status} from './types';

type Turn={id:string;prompt:string;status:string;text:string;phase?:string|null;error?:string;activity:{name:string;status:string}[]};
type Session={node_id:string;model:string;running:boolean;stopping:boolean;turns:Turn[]};
const endpoint='/local/orchestrator';
export function ClientOrchestrator({status,visible}:{status?:Status;visible:boolean}){
 const [open,setOpen]=useState(false),[project,setProject]=useState(''),[node,setNode]=useState(''),[model,setModel]=useState(''),[prompt,setPrompt]=useState('');
 const [session,setSession]=useState<Session>(),[error,setError]=useState(''),[pending,setPending]=useState(false);
 const projects=status?.projects.filter(p=>p.enabled&&!p.issue)??[];
 const selected=projects.find(p=>p.id===project);
 const nodes=[...(status?.api_connections??[]).filter(n=>selected?.api_grants?.includes(n.id)&&n.models?.length).map(n=>({id:n.id,name:n.name,models:n.models??[]})),
 ...(status?.webui_session?.node_id&&selected?.webui_work_grant===status.webui_session.node_id&&status.webui_session.work_models?.length?[{id:status.webui_session.node_id,name:'Open WebUI',models:status.webui_session.work_models}]:[])];
 const locked=Boolean(session?.node_id);
 const selectedNode=nodes.find(n=>n.id===node);
 useEffect(()=>{if(!project&&projects.length)setProject(projects[0].id);},[project,projects]);
 useEffect(()=>{
  if(!project||!visible||!open)return;
  let active=true;
  const read=async()=>{try{const next=await clientRequest<Session>(endpoint,{action:'read',project_id:project});if(active){setSession(next);if(next.node_id){setNode(next.node_id);setModel(next.model);}}}catch(e){if(active)setError(String(e));}};
  void read();const timer=setInterval(read,1000);return()=>{active=false;clearInterval(timer);};
 },[project,visible,open]);
 useEffect(()=>{if(!locked&&!nodes.some(n=>n.id===node)){setNode(nodes[0]?.id??'');setModel(nodes[0]?.models[0]??'');}},[locked,nodes,node]);
 async function act(action:Record<string,unknown>){
  setPending(true);setError('');
  try{const next=await clientRequest<Session>(endpoint,{...action,project_id:project});setSession(next);if(action.action==='start')setPrompt('');}
  catch(e){setError(String(e));}finally{setPending(false);}
 }
 return <details className="panel" open={open} onToggle={e=>setOpen(e.currentTarget.open)}>
  <summary><strong>Оркестратор Lyra</strong>{session?.running?' · выполняется':''}</summary>
  {open&&<div className="settings-info">
   <p className="secondary">Вместо Codex: модель использует скилл Lyra и MCP, делегирует работу в обычные чаты проекта. При нескольких слотах один резервируется для оркестратора, остальные доступны воркерам. При одном слоте он освобождается на время ожидания.</p>
   <label>Проект <select value={project} disabled={pending} onChange={e=>{setSession(undefined);setError('');setProject(e.target.value);}}><option value="">Выбери проект</option>{projects.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>
   <label>Нода <select value={node} disabled={locked||pending} onChange={e=>{setNode(e.target.value);setModel(nodes.find(n=>n.id===e.target.value)?.models[0]??'');}}><option value="">Выбери ноду</option>{nodes.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select></label>
   <label>Модель <select value={model} disabled={locked||pending} onChange={e=>setModel(e.target.value)}><option value="">Выбери модель</option>{selectedNode?.models.map(m=><option key={m} value={m}>{m}</option>)}</select></label>
   {error&&<p role="alert">{error}</p>}
   {session?.turns.map(t=><article key={t.id} className="settings-row"><div className="settings-info"><strong style={{whiteSpace:'pre-wrap'}}>{t.prompt}</strong><span className="secondary">{t.status}{t.phase?' · '+t.phase:''}</span>{t.activity.map((a,i)=><div key={i} className="secondary">{a.name} · {a.status}</div>)}<p style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{t.text}</p>{t.error&&<p role="alert">{t.error}</p>}</div></article>)}
   <textarea aria-label="Задача оркестратору" placeholder="Что нужно сделать в проекте?" value={prompt} onChange={e=>setPrompt(e.target.value)} disabled={session?.running||pending}/>
   <div className="settings-actions">
    {session?.running?<button type="button" disabled={pending||session.stopping} onClick={()=>void act({action:'stop'})}>{session.stopping?'Останавливается…':'Остановить оркестратора'}</button>:<button type="button" disabled={pending||!session||!selected||!node||!model||!prompt.trim()} onClick={()=>void act({action:'start',node_id:node,model,prompt,request_id:crypto.randomUUID()})}>Отправить</button>}
    {locked&&<button type="button" disabled={pending||session?.running} onClick={()=>{if(window.confirm('Очистить только диалог оркестратора? Чаты воркеров останутся.'))void act({action:'clear'});}}>Новый диалог</button>}
   </div>
   <small className="secondary">Диалог оркестратора хранится в памяти Client. Остановка не отменяет уже отправленные задачи. Их состояние видно в дереве проекта.</small>
  </div>}
 </details>;
}
