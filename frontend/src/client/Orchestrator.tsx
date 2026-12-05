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
import {WorkAttachmentDraft} from './WorkAttachmentDraft';
import {checkAttachments,encodeAttachment,type DraftImage} from './work-attachments';
import {WorkImages} from '../components/WorkImages';
import type {WorkImageAsset} from '../api/types';
import './orchestrator.css';

type Turn={image_attachments?:WorkImageAsset[];id:string;node_id?:string;model?:string;prompt:string;status:string;text:string;phase?:string|null;error?:string;activity:{name:string;status:string}[]};
type Session={node_id:string;model:string;running:boolean;stopping:boolean;turns:Turn[]};
const endpoint='/local/orchestrator';
type ChatRow={id:string;title:string;model:string;updated_at:number;running:boolean;status?:string};
const listKey=(project:string)=>['client-owner','orchestrator-list',project];
const key=(project:string,chat:string)=>['client-owner','orchestrator',project,chat];
const read=(project:string,chat:string,signal:AbortSignal)=>clientRequest<Session>(endpoint,{action:'read',project_id:project,chat_id:chat},signal);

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

function ProjectConversation({status,project,chat,visible,draft,setDraft,onProjects,onNodes,onNew,onDeleted}:{status?:Status;project:string;chat:string;visible:boolean;draft:string;setDraft(value:string):void;onProjects():void;onNodes():void;onNew():void;onDeleted():void}){
 const query=useQuery({queryKey:key(project,chat),queryFn:({signal})=>read(project,chat,signal),enabled:visible&&!!project,refetchInterval:q=>visible?(q.state.data?.running?500:2500):false,staleTime:0,retry:false});
 const session=query.data,locked=Boolean(session?.node_id),running=Boolean(session?.running);
 const targets=projectTargets(status,project,'work').filter(n=>n.kind!=='compute');
 const unavailable=externalTargetReasons(status,project,'work');
 const [choice,setChoice]=useState<{node:string;model:string}>();
 // An explicit choice wins only while idle. Keep a missing previous
 // model visible as unavailable; never silently send to another provider.
 const last=locked?{node:session!.node_id,model:session!.model}:undefined;
 const selectedModel=running?last:choice??last;
 const node=selectedModel?.node??targets[0]?.id??'';
 const model=selectedModel?.model??targets[0]?.models[0]??'';
 const nodeLabel=targets.find(n=>n.id===node)?.name??status?.execution_nodes?.find(n=>n.id===node)?.name??node;
 const schedule=status?.execution_nodes?.find(n=>n.id===node)?.schedule;
 const [error,setError]=useState(''),[pending,setPending]=useState(false);
 const [images,setImages]=useState<DraftImage[]>([]);
 const busy=useRef(false),request=useRef<{prompt:string;node:string;model:string;id:string;imageIds:string}|undefined>(undefined);
 const scroll=useRef<HTMLDivElement>(null),pinned=useRef(true);
 const [jump,setJump]=useState(false);
 const current=running?session?.turns.at(-1):undefined;
 const liveLabel=current?.phase==='mcp'&&!session?.stopping?toolLabel(current.activity.at(-1)?.name??'MCP'):orchestratorPhase(current?.phase,session?.stopping);
 const selected=status?.projects.find(p=>p.id===project);
 const eligible=targets.some(t=>t.id===node&&t.models.includes(model));
 const prompt=draft.trim()?draft:images.length?'Проанализируй вложенные изображения.':'';
 const canSend=!!(visible&&selected&&status?.workspace_access&&session&&!query.isError&&!running&&!pending&&eligible&&prompt);
 function bottom(){if(scroll.current)scroll.current.scrollTop=scroll.current.scrollHeight;pinned.current=true;setJump(false);}
 useLayoutEffect(()=>{if(visible&&pinned.current)bottom();},[session,visible]);
 function edit(value:string){setDraft(value);if(request.current?.prompt!==value)request.current=undefined;}
 function addImages(files:File[]){
  if(!files.length||running||pending||busy.current||request.current)return;
  const next=[...images,...files.map(file=>({id:crypto.randomUUID(),file}))];
  const issue=checkAttachments(next.map(image=>image.file));
  if(issue){setError(issue);return;}
  setImages(next);setError('');
 }
 async function act(action:Record<string,unknown>){
  if(busy.current)return;
  busy.current=true;setPending(true);setError('');
  await clientQueries.cancelQueries({queryKey:key(project,chat),exact:true});
  try{
   const encoded=action.action==='start'?await Promise.all(images.map(image=>encodeAttachment(image.file))):[];
   const next=await clientRequest<Session>(encoded.length?'/local/orchestrator-send-images':endpoint,{...action,project_id:project,chat_id:chat,...(encoded.length?{images:encoded}:{})});
   clientQueries.setQueryData(key(project,chat),next);
   if(action.action==='start'){setDraft('');setImages([]);request.current=undefined;setChoice(undefined);bottom();}
   if(action.action==='clear'){request.current=undefined;setChoice(undefined);setDraft('');setImages([]);onDeleted();}
  }catch(e){setError(e instanceof Error?e.message:String(e));}
  finally{busy.current=false;setPending(false);void clientQueries.invalidateQueries({queryKey:key(project,chat),exact:true});void clientQueries.invalidateQueries({queryKey:listKey(project),exact:true});}
 }
 // Preserve the request ID across an ambiguous failed submission. The
 // server deduplicates it; never automatically create a second turn.
 function send(){
  if(!canSend||busy.current)return;
  const old=request.current;
  const imageIds=images.map(image=>image.id).join(',');
  const id=old&&old.prompt===prompt&&old.node===node&&old.model===model&&old.imageIds===imageIds?old.id:crypto.randomUUID();
  request.current={prompt,node,model,id,imageIds};
  void act({action:'start',node_id:node,model,prompt,request_id:id});
 }
 // A successful submission whose HTTP response was lost is discoverable
 // on the next status read, so clear the acknowledged draft only.
 useEffect(()=>{
  const r=request.current;
  if(r&&session?.turns.some(t=>t.id===r.id)){
   if(prompt===r.prompt&&images.map(image=>image.id).join(',')===r.imageIds){setDraft('');setImages([]);}
   request.current=undefined;setChoice(undefined);setError('');
  }
 },[session,prompt,images,setDraft]);
 return <section className="orc-chat react-chat" aria-label="Диалог оркестратора">
  <header className="orc-header"><div className="orc-header-main"><span className="orc-eyebrow">Рабочее пространство</span><h2>{selected?.name??'Проект'}</h2><span className="orc-subtitle">{running?liveLabel:locked?'Диалог оркестратора':'Новый диалог'}{locked&&nodeLabel?' · '+nodeLabel:''}</span></div>
   <div className="orc-header-actions"><button type="button" className="orc-quiet" onClick={onProjects}>Чаты проекта <span aria-hidden="true">↗</span></button><button type="button" className="orc-icon-button" aria-label="Новый диалог" title="Новый диалог" onClick={onNew}><svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/><rect x="3" y="3" width="18" height="18" rx="4"/></svg></button>{locked&&<button type="button" className="orc-icon-button" aria-label="Удалить диалог" title="Удалить диалог" disabled={running||pending||query.isError} onClick={()=>{if(window.confirm('Удалить этот диалог оркестратора? Чаты воркеров останутся.'))void act({action:'clear'});}}>×</button>}</div>
  </header>
  <div className="orc-reading">
   <div className="orc-messages react-messages" ref={scroll} onScroll={e=>{const el=e.currentTarget;pinned.current=el.scrollHeight-el.scrollTop-el.clientHeight<80;setJump(!pinned.current);}}>
    {!session&&!query.isError&&<div className="orc-loading">Загружаем диалог…</div>}
    {session&&!session.turns.length&&<Welcome project={selected?.name??'проекте'} onChoose={edit}/>}
    {session?.turns.map(t=><div className="orc-turn" key={t.id}>
     <HistoryMessage id={t.id+':user'} message={{role:'user',text:t.prompt}}/>
     {!!t.image_attachments?.length&&<div className="work-user-images"><WorkImages scope={{project_id:project,orchestrator_chat_id:chat,request_id:t.id}} assets={t.image_attachments}/></div>}
     <div className="orc-answer"><div className="orc-answer-head"><span className="orc-mini-mark" aria-hidden="true">✦</span><strong>Lyra</strong><small>{modelLabel(t.model??session.model)}</small></div>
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
   {!running&&!eligible&&session&&!query.isError&&<div className="orc-notice">{locked?'Выбранная модель сейчас недоступна. Выбери другую модель в поле ввода — история сохранится.':'Нет доступных API / Open WebUI моделей с разрешением на Work.'} <button type="button" onClick={onNodes}>Ноды</button></div>}
   <form className="react-composer" onSubmit={e=>{e.preventDefault();send();}}
    onPaste={e=>{if(running||pending||request.current)return;const files=Array.from(e.clipboardData.files);if(files.length){e.preventDefault();addImages(files);}}}
    onDragOver={e=>{if(e.dataTransfer.types.includes('Files')){e.preventDefault();e.dataTransfer.dropEffect=running||pending||request.current?'none':'copy';}}}
    onDrop={e=>{if(e.dataTransfer.types.includes('Files')){e.preventDefault();addImages(Array.from(e.dataTransfer.files));}}}>
    {!running&&<WorkAttachmentDraft images={images} disabled={pending||!!request.current} onAdd={addImages} onRemove={id=>{setImages(old=>old.filter(image=>image.id!==id));setError('');}}/>}
    {!running&&images.length>0&&<p className="secondary">Оригиналы будут доступны воркерам. Оркестратор с включённым Vision сможет запросить оригинал; крупные изображения и отдельные области лучше делегировать.</p>}
    {running?<ActiveChatInput disabled={pending||session?.stopping||query.isError} stopLabel="Остановить оркестратора" onStop={()=>void act({action:'stop'})}><span className="orc-pulse"/><span>{liveLabel}</span></ActiveChatInput>:
      <ChatInputBox value={draft} maxLength={16000} disabled={pending||!session||query.isError} placeholder="Поставь задачу оркестратору…" onChange={edit} onSend={send} showSend canSend={canSend} controls={
       <ClientModelPicker targets={targets} unavailable={unavailable} nodeId={node} model={model} disabled={pending||query.isError} onChange={(n,m)=>{setChoice({node:n,model:m});}} onSettings={onProjects}/>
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
 const [chosen,setChosen]=useState<Record<string,string>>({});
 const [visited,setVisited]=useState<Record<string,string>>({});
 const project=projects.find(p=>p.id===selected)?.id??projects[0]?.id??'';
 const list=useQuery({queryKey:listKey(project),queryFn:({signal})=>clientRequest<{chats:ChatRow[]}>(endpoint,{action:'list',project_id:project},signal),enabled:visible&&!!project,refetchInterval:visible?2000:false,staleTime:0,retry:false});
 const rows=list.data?.chats??[];
 const chat=chosen[project]??rows[0]?.id??'';
 useEffect(()=>{if(project&&list.isSuccess&&!chat)setChosen(old=>({...old,[project]:crypto.randomUUID()}));},[project,list.isSuccess,chat]);
 useEffect(()=>{if(project&&chat)setVisited(old=>old[chat]===project?old:{...old,[chat]:project});},[project,chat]);
 function select(id:string){setSelected(id);try{sessionStorage.setItem('lyra-orchestrator-project',id);}catch{}}
 function selectChat(id:string){setChosen(old=>({...old,[project]:id}));}
 function newChat(){selectChat(crypto.randomUUID());}
 function deleted(id:string){setVisited(old=>{const next={...old};delete next[id];return next;});setChosen(old=>old[project]===id?{...old,[project]:crypto.randomUUID()}:old);}
 const mounted=chat?{...visited,[chat]:project}:visited;
 return <div className="panel orc-shell client-chat-surface">
  <aside className="orc-sidebar"><div className="orc-side-heading"><strong>Оркестратор</strong><span>Проект</span></div>
   <select aria-label="Проект оркестратора" value={project} onChange={e=>select(e.target.value)}>{projects.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select>
   <button className="orc-new-chat" type="button" disabled={!project||list.isError} onClick={newChat}>＋ Новый чат</button>
   <span className="orc-history-heading">История чатов</span>
   <nav aria-label="История оркестратора">
    {chat&&!rows.some(r=>r.id===chat)&&<button type="button" className="orc-project" aria-pressed="true" onClick={()=>selectChat(chat)}><TreeIcon kind="chat"/><span>Новый диалог</span></button>}
    {rows.map(row=><button type="button" className="orc-project orc-history-row" key={row.id} aria-pressed={row.id===chat} onClick={()=>selectChat(row.id)} title={row.title}><TreeIcon kind="chat"/><span>{row.title}</span>{row.running&&<i className="orc-pulse"/>}</button>)}
   </nav>
   {list.isError&&<p className="secondary">Не удалось загрузить историю. <button type="button" onClick={()=>void list.refetch()}>Повторить</button></p>}
   {!projects.length&&<p className="secondary">Нет активных проектов.</p>}
   <div className="orc-side-foot"><span className="orc-mini-mark" aria-hidden="true">✦</span><div><strong>Lyra MCP</strong><small>История хранится на этом Client</small></div></div>
  </aside>
  {project&&chat?Object.entries(mounted).filter(([,p])=>projects.some(x=>x.id===p)).map(([id,p])=><Activity key={id} mode={id===chat&&p===project?'visible':'hidden'}><ProjectConversation status={status} project={p} chat={id} visible={visible&&id===chat&&p===project} draft={drafts[id]??''} setDraft={value=>setDrafts(old=>({...old,[id]:value}))} onProjects={onProjects} onNodes={onNodes} onNew={newChat} onDeleted={()=>deleted(id)}/></Activity>):<div className="orc-welcome orc-no-project"><h2>{project?'Загружаем историю…':'Выбери рабочий проект'}</h2><p>{project?'Выбери диалог или начни новый.':'Оркестратор работает с существующими проектами и их разрешениями.'}</p>{!project&&<button type="button" onClick={onProjects}>Открыть проекты</button>}</div>}
 </div>;
}
