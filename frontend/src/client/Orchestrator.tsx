import {Activity,useEffect,useLayoutEffect,useRef,useState} from 'react';
import {useQuery} from '@tanstack/react-query';
import {clientRequest} from './api';
import {clientQueries} from './state';
import type {Status} from './types';
import {projectTargets,externalTargetReasons} from './project-targets';
import {ClientModelPicker} from './ClientModelPicker';
import {ChatInputBox,ActiveChatInput} from '../components/ChatInputBox';
import {HistoryMessage} from '../components/ChatHistory';
import {modelLabel} from '../state/model-label';
import {TreeIcon} from '../components/ProjectTreeIcon';
import {orchestratorPhase,toolLabel,toolStatus} from './orchestrator-labels';
import './orchestrator.css';

type Turn={id:string;prompt:string;status:string;text:string;phase?:string|null;error?:string;activity:{name:string;status:string}[]};
type Session={node_id:string;model:string;running:boolean;stopping:boolean;turns:Turn[]};
const endpoint='/local/orchestrator';
const key=(project:string)=>['client-owner','orchestrator',project];
const read=(project:string,signal:AbortSignal)=>clientRequest<Session>(endpoint,{action:'read',project_id:project},signal);

function ToolActivity({turn}:{turn:Turn}){
 const [manual,setManual]=useState<boolean>();
 const active=turn.status==='running',running=turn.activity.filter(a=>a.status==='running').length,errors=turn.activity.filter(a=>a.status==='error').length;
 const open=manual??active;
 if(!turn.activity.length)return null;
 return <details className="orc-activity" open={open}>
  <summary onClick={e=>{e.preventDefault();setManual(!open);}}><span>Действия MCP <small>{turn.activity.length}</small></span><span className="secondary">{running?(active?'В работе':'Прервано'):errors?'Ошибок: '+errors:'Завершено'}</span></summary>
  {open&&<div className="orc-tool-list">{turn.activity.map((a,i)=><div className="orc-tool" key={i}><span className="orc-tool-dot" data-state={a.status==='running'&&!active?'interrupted':a.status}/><span title={a.name}>{toolLabel(a.name)}</span><small>{toolStatus(a.status,active)}</small></div>)}</div>}
 </details>;
}
function Welcome({project,onChoose}:{project:string;onChoose(text:string):void}){
 return <div className="orc-welcome">
  <div className="orc-mark" aria-hidden="true"><svg viewBox="0 0 40 40" width="38" height="38" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round"><path d="M20 5v8m0 14v8M5 20h8m14 0h8M9 9l5.5 5.5m11 11L31 31M31 9l-5.5 5.5m-11 11L9 31"/><path d="M20 11c0 6 3 9 9 9-6 0-9 3-9 9 0-6-3-9-9-9 6 0 9-3 9-9Z" fill="currentColor" stroke="none"/></svg></div>
  <h2>Что сделаем в {project}?</h2>
  <p>Поставь задачу. Оркестратор спланирует работу, распределит её между доступными моделями и проверит результат.</p>
  <div className="orc-suggestions">{[
   ['Разработать функцию','Помоги спланировать и реализовать новую функцию: '],
   ['Проверить проект','Проведи ревью проекта, делегируй проверки и собери список приоритетных проблем.'],
   ['Продолжить работу','Изучи существующие чаты и результаты проекта. Продолжи оставшуюся работу без повторного запуска завершённых задач.']
  ].map(([label,prompt])=><button type="button" key={label} onClick={()=>onChoose(prompt)}>{label}<span aria-hidden="true">↗</span></button>)}</div>
 </div>;
}

function ProjectConversation({status,project,visible,draft,setDraft,onProjects,onNodes}:{status?:Status;project:string;visible:boolean;draft:string;setDraft(value:string):void;onProjects():void;onNodes():void}){
 const query=useQuery({queryKey:key(project),queryFn:({signal})=>read(project,signal),enabled:visible&&!!project,refetchInterval:q=>visible?(q.state.data?.running?500:2500):false,staleTime:0,retry:false});
 const session=query.data,locked=Boolean(session?.node_id),running=Boolean(session?.running);
 const targets=projectTargets(status,project,'work').filter(n=>n.kind!=='compute');
 const unavailable=externalTargetReasons(status,project,'work');
 const [choice,setChoice]=useState<{node:string;model:string}>();
 const target=targets.find(n=>choice!=null&&n.id===choice.node&&n.models.includes(choice.model))??targets[0];
 const node=locked?session!.node_id:target?.id??'';
 const model=locked?session!.model:target?(choice!=null&&target.id===choice.node&&target.models.includes(choice.model)?choice.model:target.models[0]):'';
 const nodeLabel=targets.find(n=>n.id===node)?.name??status?.execution_nodes?.find(n=>n.id===node)?.name??node;
 const schedule=status?.execution_nodes?.find(n=>n.id===node)?.schedule;
 const [error,setError]=useState(''),[pending,setPending]=useState(false);
 const busy=useRef(false),request=useRef<{prompt:string;node:string;model:string;id:string}|undefined>(undefined);
 const scroll=useRef<HTMLDivElement>(null),pinned=useRef(true);
 const [jump,setJump]=useState(false);
 const current=running?session?.turns.at(-1):undefined;
 const liveLabel=current?.phase==='mcp'&&!session?.stopping?toolLabel(current.activity.at(-1)?.name??'MCP'):orchestratorPhase(current?.phase,session?.stopping);
 const selected=status?.projects.find(p=>p.id===project);
 const eligible=targets.some(t=>t.id===node&&t.models.includes(model));
 const canSend=!!(visible&&selected&&status?.workspace_access&&session&&!query.isError&&!running&&!pending&&eligible&&draft.trim());
 function bottom(){if(scroll.current)scroll.current.scrollTop=scroll.current.scrollHeight;pinned.current=true;setJump(false);}
 useLayoutEffect(()=>{if(visible&&pinned.current)bottom();},[session,visible]);
 function edit(value:string){setDraft(value);if(request.current?.prompt!==value)request.current=undefined;}
 async function act(action:Record<string,unknown>){
  if(busy.current)return;
  busy.current=true;setPending(true);setError('');
  await clientQueries.cancelQueries({queryKey:key(project),exact:true});
  try{
   const next=await clientRequest<Session>(endpoint,{...action,project_id:project});
   clientQueries.setQueryData(key(project),next);
   if(action.action==='start'){setDraft('');request.current=undefined;bottom();}
   if(action.action==='clear'){request.current=undefined;setChoice(undefined);bottom();}
  }catch(e){setError(e instanceof Error?e.message:String(e));}
  finally{busy.current=false;setPending(false);void clientQueries.invalidateQueries({queryKey:key(project),exact:true});}
 }
 // Preserve the request ID across an ambiguous failed submission. The
 // server deduplicates it; never automatically create a second turn.
 function send(){
  if(!canSend||busy.current)return;
  const old=request.current;
  const id=old&&old.prompt===draft&&old.node===node&&old.model===model?old.id:crypto.randomUUID();
  request.current={prompt:draft,node,model,id};
  void act({action:'start',node_id:node,model,prompt:draft,request_id:id});
 }
 // A successful submission whose HTTP response was lost is discoverable
 // on the next status read, so clear the acknowledged draft only.
 useEffect(()=>{
  const r=request.current;
  if(r&&session?.turns.some(t=>t.id===r.id)){
   if(draft===r.prompt)setDraft('');
   request.current=undefined;setError('');
  }
 },[session,draft,setDraft]);
 return <section className="orc-chat react-chat" aria-label="Диалог оркестратора">
  <header className="orc-header"><div className="orc-header-main"><span className="orc-eyebrow">Рабочее пространство</span><h2>{selected?.name??'Проект'}</h2><span className="orc-subtitle">{running?liveLabel:locked?'Диалог оркестратора':'Новый диалог'}{locked&&nodeLabel?' · '+nodeLabel:''}</span></div>
   <div className="orc-header-actions"><button type="button" className="orc-quiet" onClick={onProjects}>Чаты проекта <span aria-hidden="true">↗</span></button><button type="button" className="orc-icon-button" aria-label="Новый диалог" title="Новый диалог" disabled={!locked||running||pending||query.isError} onClick={()=>{if(window.confirm('Начать новый диалог? История оркестратора будет очищена, чаты воркеров сохранятся.'))void act({action:'clear'});}}><svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/><rect x="3" y="3" width="18" height="18" rx="4"/></svg></button></div>
  </header>
  <div className="orc-reading">
   <div className="orc-messages react-messages" ref={scroll} onScroll={e=>{const el=e.currentTarget;pinned.current=el.scrollHeight-el.scrollTop-el.clientHeight<80;setJump(!pinned.current);}}>
    {!session&&!query.isError&&<div className="orc-loading">Загружаем диалог…</div>}
    {session&&!session.turns.length&&<Welcome project={selected?.name??'проекте'} onChoose={edit}/>}
    {session?.turns.map(t=><div className="orc-turn" key={t.id}>
     <HistoryMessage id={t.id+':user'} message={{role:'user',text:t.prompt}}/>
     <div className="orc-answer"><div className="orc-answer-head"><span className="orc-mini-mark" aria-hidden="true">✦</span><strong>Lyra</strong><small>{modelLabel(session.model)}</small></div>
      <ToolActivity turn={t}/>
      {t.text&&<HistoryMessage id={t.id+':assistant'} message={{role:'assistant',text:t.text}}/>}
      {t.status==='running'&&<div className="orc-live" role="status"><span className="orc-pulse"/>{t.phase==='mcp'&&!session.stopping?toolLabel(t.activity.at(-1)?.name??'MCP'):orchestratorPhase(t.phase,session.stopping)}</div>}
      {t.status==='cancelled'&&<div className="orc-notice">Оркестратор остановлен. Уже запущенные воркеры не отменены.</div>}
      {t.status==='failed'&&<div className="orc-notice" data-error="true" role="alert">{t.error??'Не удалось завершить запрос'}</div>}
     </div>
    </div>)}
   </div>
   {jump&&<button type="button" className="orc-jump" onClick={bottom} aria-label="К последнему сообщению" title="К последнему сообщению">↓</button>}
  </div>
  <div className="orc-bottom">
   {query.isError&&<div className="orc-notice" data-error="true" role="alert">Не удалось обновить диалог. <button type="button" onClick={()=>void query.refetch()}>Повторить</button></div>}
   {error&&<div className="orc-notice" data-error="true" role="alert">{error}</div>}
   {!running&&!eligible&&session&&!query.isError&&<div className="orc-notice">{locked?'Выбранная модель сейчас недоступна. Новый диалог позволит сменить модель.':'Нет доступных API / Open WebUI моделей с разрешением на Work.'} <button type="button" onClick={onNodes}>Ноды</button></div>}
   <form className="react-composer" onSubmit={e=>{e.preventDefault();send();}}>
    {running?<ActiveChatInput disabled={pending||session?.stopping||query.isError} stopLabel="Остановить оркестратора" onStop={()=>void act({action:'stop'})}><span className="orc-pulse"/><span>{liveLabel}</span></ActiveChatInput>:
      <ChatInputBox value={draft} maxLength={16000} disabled={pending||!session||query.isError} placeholder="Поставь задачу оркестратору…" onChange={edit} onSend={send} showSend canSend={canSend} controls={
       locked?<span className="orc-locked-model" title={model}>{modelLabel(model)}</span>:<ClientModelPicker targets={targets} unavailable={unavailable} nodeId={node} model={model} disabled={pending||query.isError} onChange={(n,m)=>{setChoice({node:n,model:m});request.current=undefined;}} onSettings={onProjects}/>
      }/>}
    <div className="orc-composer-meta"><span>{schedule?.max_slots!=null? <><span className="orc-slot-icon" aria-hidden="true">{Array.from({length:Math.min(8,schedule.max_slots)},(_,i)=><i key={i} data-used={i<(schedule.active_slots??0)}/>)}</span>{schedule.free_slots??0} из {schedule.max_slots} слотов свободно</>: 'Lyra · MCP'}</span><span>{running?'Воркеры остаются в чатах проекта':'Enter — отправить · Shift+Enter — новая строка'}</span></div>
   </form>
  </div>
 </section>;
}
export function ClientOrchestrator({status,visible,onProjects,onNodes}:{status?:Status;visible:boolean;onProjects():void;onNodes():void}){
 const projects=status?.projects.filter(p=>p.enabled&&!p.issue)??[];
 const [selected,setSelected]=useState(()=>{try{return sessionStorage.getItem('lyra-orchestrator-project')??'';}catch{return '';}});
 const [drafts,setDrafts]=useState<Record<string,string>>({});
 const project=projects.find(p=>p.id===selected)?.id??projects[0]?.id??'';
 const [visited,setVisited]=useState<Set<string>>(()=>new Set());
 useEffect(()=>{if(project)setVisited(old=>old.has(project)?old:new Set([...old,project]));},[project]);
 function select(id:string){setSelected(id);try{sessionStorage.setItem('lyra-orchestrator-project',id);}catch{}}
 return <div className="panel orc-shell client-chat-surface">
  <aside className="orc-sidebar"><div className="orc-side-heading"><strong>Оркестратор</strong><span>Проекты</span></div><nav aria-label="Проекты оркестратора">{projects.map(p=><button type="button" className="orc-project" key={p.id} aria-pressed={p.id===project} onClick={()=>select(p.id)}><TreeIcon kind="project"/><span>{p.name}</span></button>)}</nav>{!projects.length&&<p className="secondary">Нет активных проектов.</p>}<div className="orc-side-foot"><span className="orc-mini-mark" aria-hidden="true">✦</span><div><strong>Lyra MCP</strong><small>Без Codex · история в памяти Client</small></div></div></aside>
  {project?projects.filter(p=>p.id===project||visited.has(p.id)).map(p=><Activity key={p.id} mode={p.id===project?'visible':'hidden'}><ProjectConversation status={status} project={p.id} visible={visible&&p.id===project} draft={drafts[p.id]??''} setDraft={value=>setDrafts(old=>({...old,[p.id]:value}))} onProjects={onProjects} onNodes={onNodes}/></Activity>):<div className="orc-welcome orc-no-project"><h2>Выбери рабочий проект</h2><p>Оркестратор работает с существующими проектами и их разрешениями.</p><button type="button" onClick={onProjects}>Открыть проекты</button></div>}
 </div>;
}
