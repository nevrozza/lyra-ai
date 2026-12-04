import {useEffect,useLayoutEffect,useRef,useState,type CSSProperties} from 'react';
import {useQueries,useQuery} from '@tanstack/react-query';
import {Dialog} from '../components/Dialog';
import {Chevron} from '../components/PanelCollapse';
import {ProjectTreeMenu} from '../components/ProjectTreeMenu';
import {TreeIcon} from '../components/ProjectTreeIcon';
import {clientRequest} from './api';
import {ApiError} from '../api/read';
import {clientQueries} from './state';
import {ModelSelect} from '../components/ModelSelect';
import {Markdown} from '../components/Markdown';
import {confirmAction} from '../components/confirm';
import {modelLabel} from '../state/model-label';
import type {Status} from './types';
import {projectTargets} from './project-targets';
import {CreateProjectDialog,ProjectSettingsDialog} from './Projects';

type Mode='chat'|'work';
type ToolActivity={name:string;phase:'generating'|'queued'|'executing'|'returned'};
type Selection={id:string;mode?:Mode};
type ChatRow=Selection&{name:string;turn_count:number;group_id?:string|null;status?:string|null};
type Group={id:string;name:string;parallel:boolean};
type Turn={mode:Mode;request_id:string;batch_id?:string;prompt:string;task_id?:string;remote_project_id?:number|null;node_id:string;model:string;status:string;text?:string|null;reasoning?:string;usage?:Record<string,number>|null;finish_reason?:string|null;error?:string|null;result_omitted?:boolean;progress?:{text:string;reasoning:string;truncated:boolean;phase?:string;tools?:ToolActivity[]}};
type ChatView={project_id:string;chat_id:string|null;chats:ChatRow[];groups?:Group[];turns:Turn[]};
type Draft={text:string;mode?:Mode;node?:string;model?:string;request?:{id:string;fingerprint:string};error?:string};
const empty:Draft={text:''};
const blocked=(t:Turn)=>['queued','running','stopping','unknown','attention'].includes(t.status);
const labels:Record<string,string>={queued:'В очереди',running:'Выполняется',completed:'Готово',unknown:'Исход неизвестен',attention:'Требует внимания',failed:'Ошибка',cancelled:'Отменено',blocked:'Заблокировано',stopping:'Останавливается…',incomplete:'Неполный ответ',interrupted:'Прервано'};
const workPhases:Record<string,string>={preparing:'Подготовка',preparing_provider:'Подготовка модели',connecting_workspace:'Подключение проекта',preparing_pi:'Подготовка Pi',starting_pi:'Запуск Pi',awaiting_provider:'Ожидание движка',awaiting_first_token:'Ожидание первого токена',generating:'Генерация',finishing:'Завершение'};
const toolPhases:Record<ToolActivity['phase'],string>={generating:'Формирует вызов',queued:'Ожидает исполнения',executing:'Выполняется',returned:'Ответ получен'};
const uuid=()=>crypto.randomUUID().replaceAll('-','');
type CreateTarget={project:string;kind:'chat'|'group';group?:string};
function stored<T>(key:string,fallback:T):T{try{const raw=localStorage.getItem('lyra.client.projects.'+key);return raw===null?fallback:JSON.parse(raw) as T;}catch{return fallback;}}
function store<T>(key:string,value:T){try{localStorage.setItem('lyra.client.projects.'+key,JSON.stringify(value));}catch{}}
function TreeStatus({chats}:{chats:ChatRow[]}){
 const states=chats.map(c=>c.status??'');
 const status=states.some(s=>['unknown','attention','failed','blocked','interrupted','incomplete'].includes(s))?'error':states.some(s=>['queued','running','stopping'].includes(s))?'busy':states.some(s=>s==='completed')?'done':'';
 return status?<span className="client-tree-state" data-state={status} role="img" aria-label={status==='error'?'Требует внимания':status==='busy'?'В работе':'Завершено'} title={status==='error'?'Требует внимания':status==='busy'?'В работе':'Завершено'}/>:null;
}
export function LocalProjectChats({status,visible,compact}:{status?:Status;visible:boolean;compact:boolean}){
 const [adding,setAdding]=useState(false),[settings,setSettings]=useState<string>();
 const settingsProject=status?.projects.find(p=>p.id===settings);
 const [projectId,setProject]=useState(''),[selected,setSelected]=useState<Record<string,Selection>>({});
 const [tree,setTree]=useState(()=>stored(compact?'compact-tree':'tree',!compact)),[creating,setCreating]=useState<CreateTarget>(),[name,setName]=useState('');
 const [projectDisclosure,setProjectDisclosure]=useState<Record<string,boolean>>(()=>stored('project-disclosure',{})),[groupDisclosure,setGroupDisclosure]=useState<Record<string,boolean>>(()=>stored('group-disclosure',{}));
 const [sidebarWidth,setSidebarWidth]=useState(()=>Math.max(180,Math.min(420,Number(stored('width',260))||260)));
 const [drafts,setDrafts]=useState<Record<string,Draft>>({}),[error,setError]=useState(''),[pending,setPending]=useState(false);
 const lock=useRef(false),createAttempt=useRef<{target:CreateTarget;name:string;id:string}|null>(null);
 const projects=status?.projects??[];
 const project=projects.find(p=>p.id===projectId)??projects[0];
 const id=project?.id??'',selection=selected[id],chatId=selection?.id??null;
 const key=['client-owner','project-chat',id,chatId];
 const query=useQuery({queryKey:key,queryFn:({signal})=>clientRequest<ChatView>('/local/project-chat',{action:'read',project_id:id,chat_id:chatId},signal),enabled:visible&&!!id,refetchInterval:q=>visible?(q.state.data?.turns.some(t=>(t.status==='running'||t.status==='stopping'))?500:1500):false,staleTime:0,retry:false});
 const data=query.isError?undefined:query.data;
 const projectOpen=(p:string)=>projectDisclosure[p]??p===id;
 const groupOpen=(p:string,g:string)=>groupDisclosure[p+'/'+g]??true;
 const treeQueries=useQueries({queries:projects.map(p=>({queryKey:['client-owner','project-chat',p.id,null],queryFn:({signal}:{signal:AbortSignal})=>clientRequest<ChatView>('/local/project-chat',{action:'read',project_id:p.id,chat_id:null},signal),enabled:visible&&tree&&p.id!==id&&projectOpen(p.id),refetchInterval:visible&&tree&&p.id!==id&&projectOpen(p.id)?2000:false as const,staleTime:0,retry:false}))});
 const toggleTree=()=>setTree(v=>{store(compact?'compact-tree':'tree',!v);return !v;});
 const setProjectOpen=(p:string,open:boolean)=>setProjectDisclosure(old=>{const next={...old,[p]:open};store('project-disclosure',next);return next;});
 const setGroupOpen=(p:string,g:string,open:boolean)=>setGroupDisclosure(old=>{const next={...old,[p+'/'+g]:open};store('group-disclosure',next);return next;});
 const resize=(width:number)=>{const next=Math.round(Math.max(180,Math.min(420,width)));setSidebarWidth(next);store('width',next);};
 const chat=data?.chats.find(c=>c.id===chatId);
 const turns=data?.turns??[];
 const groups=data?.groups??[];
 const group=groups.find(g=>g.id===chat?.group_id);
 const groupBusy=!!group&&!!data?.chats.some(c=>c.group_id===group.id&&['queued','running','stopping','unknown','attention'].includes(c.status??''));
 const draftKey=id+'/'+(chatId??'');
 const draft=drafts[draftKey]??empty;
 const mode=draft.mode??selection?.mode??'work';
 const patch=(change:Partial<Draft>)=>setDrafts(old=>({...old,[draftKey]:{...(old[draftKey]??empty),...change}}));
 const targets=projectTargets(status,id,mode).filter(n=>mode==='work'||n.textStream);
 const node=targets.find(n=>n.id===draft.node);
 const model=draft.model===undefined?node?.models[0]??'':node?.models.includes(draft.model)?draft.model:'';
 const busy=turns.some(blocked),active=turns.find(t=>t.mode==='chat'&&(t.status==='running'||t.status==='stopping'));
 const writable=!!chat&&!!project?.enabled&&!project.issue&&!!status?.workspace_access&&!!node&&!!model&&!busy&&!groupBusy&&!pending&&!query.isError;
 const viewport=useRef<HTMLDivElement>(null),follow=useRef(true);
 useEffect(()=>{if(data&&!chatId&&data.chats.length)setSelected(old=>({...old,[id]:{id:data.chats[0].id,mode:data.chats[0].mode}}));},[data,id,chatId]);
 useEffect(()=>{follow.current=true;},[draftKey]);
 useLayoutEffect(()=>{const el=viewport.current;if(el&&follow.current)el.scrollTop=el.scrollHeight;},[draftKey,turns.at(-1)?.text,turns.at(-1)?.reasoning,turns.at(-1)?.progress?.text,turns.at(-1)?.progress?.reasoning,turns.at(-1)?.progress?.tools,turns.at(-1)?.status,turns.length]);
 function selectProject(p:string){setProject(p);setProjectOpen(p,true);setError('');}
 function selectChat(p:string,c:Selection){setProject(p);setProjectOpen(p,true);setSelected(old=>({...old,[p]:c}));if(compact){setTree(false);store('compact-tree',false);}}
 function chatRow(p:string,c:ChatRow,index?:number){return <div key={c.id} className="react-chat-entry client-conversation-entry"><button type="button" className="react-chat-row" aria-pressed={id===p&&chatId===c.id} disabled={pending} onClick={()=>selectChat(p,c)}><span className="client-tree-label" title={c.name}><TreeIcon kind="chat"/><span>{index===undefined?'':index+1+'. '}{c.name}</span></span><TreeStatus chats={[c]}/></button></div>}
 function beginCreate(target:CreateTarget){
  if(createAttempt.current){setCreating(createAttempt.current.target);setName(createAttempt.current.name);setError('Исход предыдущего создания неизвестен. Повтори исходный запрос с тем же ID.');return;}
  setCreating(target);setName('');setError('');
 }
 async function create(){
  if(!creating||!name.trim()||lock.current)return;
  const target=creating,title=name.trim(),attempt=createAttempt.current;
  if(attempt&&(JSON.stringify(attempt.target)!==JSON.stringify(target)||attempt.name!==title)){setError('Сначала повтори предыдущее создание без изменений.');return;}
  const entryId=attempt?.id??uuid();createAttempt.current={target,name:title,id:entryId};
  lock.current=true;setPending(true);setError('');
  try{
   const body=target.kind==='group'?{action:'create_group',project_id:target.project,group_id:entryId,name:title}:{action:'create',project_id:target.project,chat_id:entryId,group_id:target.group??null,name:title};
   const result=await clientRequest<ChatView>('/local/project-chat',body);
   clientQueries.setQueryData(['client-owner','project-chat',target.project,target.kind==='chat'?entryId:null],result);
   await clientQueries.invalidateQueries({queryKey:['client-owner','project-chat',target.project]});
   createAttempt.current=null;selectProject(target.project);
   if(target.kind==='group'){setGroupOpen(target.project,entryId,true);}
   else{if(target.group)setGroupOpen(target.project,target.group,true);selectChat(target.project,{id:entryId});}
   setCreating(undefined);setName('');
  }catch(e){if(e instanceof ApiError&&e.status>=400&&e.status<500)createAttempt.current=null;setError(e instanceof Error?e.message:String(e));}
  finally{lock.current=false;setPending(false);}
 }
 async function send(){
  if(!writable||!chatId||!node||!draft.text.trim()||lock.current)return;
  const fields={project_id:id,chat_id:chatId,node_id:node.id,model,prompt:draft.text};
  const fingerprint=JSON.stringify({mode,...fields});
  if(draft.request&&draft.request.fingerprint!==fingerprint){patch({error:'Исход предыдущей отправки неизвестен. Повтори исходное сообщение с той же нодой и моделью или проверь историю.'});return;}
  lock.current=true;setPending(true);
  const request_id=draft.request?.id??uuid();
  try{
   if(node.kind!=='compute'&&!draft.request&&!await confirmAction(mode==='chat'?'Отправить сообщение, недавний текст диалога и глобальный AGENTS.md выбранному внешнему API? Файлы проекта не передаются автоматически.':'Отправить запрос, историю, глобальные инструкции, выбранные скиллы и необходимые данные проекта внешнему API? В режиме Work нода может изменять файлы.'))return;
   follow.current=true;patch({request:{id:request_id,fingerprint},error:undefined});
   const result=await clientRequest<ChatView>('/local/project-chat',{action:mode==='chat'?'send_text':'send',input:{...fields,request_id}});
   clientQueries.setQueryData(key,result);patch({text:'',request:undefined,error:undefined});
   void clientQueries.invalidateQueries({queryKey:['client-owner','status']});
  }catch(e){const rejected=e instanceof ApiError&&e.status>=400&&e.status<500;patch({request:rejected?undefined:{id:request_id,fingerprint},error:(e instanceof Error?e.message:String(e))+(rejected?'':' · Повтор исходного сообщения использует тот же ID.')});}
  finally{lock.current=false;setPending(false);void query.refetch();}
 }
 async function resolveWork(t:Turn){
  if(!t.task_id||lock.current)return;
  const cancel=t.status==='queued';
  if(!await confirmAction(cancel?'Отменить это сообщение в очереди?':'Проверил файлы проекта? Неопределённое исполнение будет закрыто без отката изменений.'))return;
  if(lock.current)return;
  lock.current=true;setPending(true);
  try{
   await clientRequest(cancel?'/local/client-queue/cancel':'/local/client-queue/abandon-api',{task_id:t.task_id});
   await clientQueries.invalidateQueries({queryKey:['client-owner','status']});
  }catch(e){patch({error:e instanceof Error?e.message:String(e)});}
  finally{lock.current=false;setPending(false);void query.refetch();}
 }
 async function stop(){
  if(!active||!chatId||lock.current)return;
  lock.current=true;setPending(true);
  try{
   const result=await clientRequest<ChatView>('/local/project-chat',{action:'stop_text',project_id:id,chat_id:chatId,request_id:active.request_id});
   clientQueries.setQueryData(key,result);
  }catch(e){patch({error:e instanceof Error?e.message:String(e)});}
  finally{lock.current=false;setPending(false);void query.refetch();}
 }
 // If an acknowledged response was lost, reconcile the local durable receipt
 // rather than requiring the user to resubmit an already accepted message.
 useEffect(()=>{if(draft.request&&turns.some(t=>t.request_id===draft.request?.id))patch({request:undefined,text:'',error:undefined});},[data,draft.request?.id]);
 return <><section className="panel client-chats">
  <header className="panel-header client-chats-header"><button type="button" className="unload client-tree-toggle" aria-expanded={tree} aria-controls="client-project-tree" title={tree?'Скрыть список проектов':'Показать список проектов'} onClick={toggleTree}><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/></svg>Проекты</button><span className="secondary client-current-chat">{project?.name??'Нет проектов'}{group?' / '+group.name:''}{chat?' / '+chat.name:''}</span></header>
  <div className="client-chat-layout client-conversation-layout" data-tree={tree} style={{'--client-project-sidebar-width':sidebarWidth+'px'} as CSSProperties}>
   {tree&&<aside id="client-project-tree" className="client-chat-tree client-conversation-tree" aria-label="Проекты, группы и чаты">
    <button type="button" className="unload client-new-project" disabled={!status||pending} onClick={()=>setAdding(true)}>＋ Новый проект</button>
    {projects.map((p,index)=>{
     const open=projectOpen(p.id),result=p.id===id?data:treeQueries[index]?.data;
     const chats=result?.chats??[],projectGroups=result?.groups??[];
     const treeError=p.id===id?query.error:treeQueries[index]?.error;
     return <section key={p.id} className="client-local-project">
      <div className="react-project-heading client-project-tree-row">
       <button type="button" className="react-project-toggle client-local-project-name" aria-expanded={open} title={p.name} onClick={()=>setProjectOpen(p.id,!open)}><span className="client-tree-label"><TreeIcon kind="project"/><span>{p.name}</span></span><TreeStatus chats={chats}/><Chevron/></button>
       <ProjectTreeMenu name={p.name} disabled={pending} onAdd={()=>beginCreate({project:p.id,kind:'chat'})}>
        <button type="button" disabled={pending} onClick={()=>beginCreate({project:p.id,kind:'chat'})}>Новый чат</button>
        <button type="button" disabled={pending} onClick={()=>beginCreate({project:p.id,kind:'group'})}>Новая группа</button>
        <button type="button" disabled={pending} onClick={()=>setSettings(p.id)}>Настройки проекта</button>
       </ProjectTreeMenu>
      </div>
      {open&&<div className="client-local-chat-list">
       {!p.enabled&&<small className="secondary">Доступ отключён</small>}
       {treeError?<small className="settings-feedback" data-error="true">{treeError.message}</small>:!result?<small className="secondary">Загрузка…</small>:<>
        {chats.filter(c=>!c.group_id).map(c=>chatRow(p.id,c))}
        {projectGroups.map(g=>{const members=chats.filter(c=>c.group_id===g.id),expanded=groupOpen(p.id,g.id);return <div className="client-conversation-group" key={g.id}>
         <div className="react-project-heading client-group-heading"><button type="button" className="react-project-toggle" aria-expanded={expanded} title={g.name} onClick={()=>setGroupOpen(p.id,g.id,!expanded)}><span className="client-tree-label"><TreeIcon kind="group"/><span>{g.name}</span></span><TreeStatus chats={members}/><Chevron/></button><ProjectTreeMenu name={g.name} disabled={pending} onAdd={()=>beginCreate({project:p.id,kind:'chat',group:g.id})}><button type="button" disabled={pending} onClick={()=>beginCreate({project:p.id,kind:'chat',group:g.id})}>Новый чат</button></ProjectTreeMenu></div>
         {expanded&&<div className="client-group-chats">{members.map((c,index)=>chatRow(p.id,c,index))}{!members.length&&<small className="secondary">Нет чатов</small>}</div>}
        </div>})}
        {!chats.length&&!projectGroups.length&&<small className="secondary">Нет чатов и групп</small>}
       </>}
      </div>}
     </section>
    })}
    {!projects.length&&<p className="secondary">Добавь проект на Client.</p>}
   </aside>}
   {tree&&!compact&&<div className="client-project-resizer" role="separator" aria-label="Ширина списка проектов" aria-orientation="vertical" aria-valuemin={180} aria-valuemax={420} aria-valuenow={sidebarWidth} tabIndex={0} title="Перетащить для изменения ширины"
    onPointerDown={e=>{if(e.button!==0||!e.isPrimary)return;e.preventDefault();e.currentTarget.setPointerCapture(e.pointerId);}}
    onPointerMove={e=>{if(e.currentTarget.hasPointerCapture(e.pointerId)){const parent=e.currentTarget.parentElement;if(parent)resize(e.clientX-parent.getBoundingClientRect().left);}}}
    onKeyDown={e=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(e.key)){e.preventDefault();resize(e.key==='Home'?180:e.key==='End'?420:sidebarWidth+(e.key==='ArrowLeft'?-10:10));}}} onDoubleClick={()=>resize(260)}/>}
   <article className="client-chat">
    {project&&<header className="client-chat-heading"><strong>{chat?.name??project.name}</strong><span className="secondary">{group?group.name+' · ':''}{chat?'История на Client':'Локальный проект'}</span></header>}
    <div className="react-messages client-chat-messages" ref={viewport} onScroll={e=>{const el=e.currentTarget;follow.current=el.scrollHeight-el.scrollTop-el.clientHeight<36;}}>
     {!project?<p className="secondary">Проекты доступны независимо от подключения нод.</p>:query.isError?<p className="settings-feedback" data-error="true">{query.error.message}</p>:query.isPending?<p className="secondary">Загружаем локальную историю…</p>:!chat?<p className="secondary">Создай или выбери чат проекта.</p>:!turns.length?<p className="secondary">Начни диалог. Для отправки выбери доступную ноду.</p>:turns.map(t=><div key={t.request_id} className="client-api-turn">
      <div className="react-message" data-role="user"><p className="react-message-text">{t.prompt}</p></div>
      <div className="react-message" data-role="assistant">
       <div className="client-item-title"><strong>{modelLabel(t.model,status?.execution_nodes?.find(n=>n.id===t.node_id)?.inference_model_labels)}</strong><span className="secondary">{t.mode==='chat'?'Chat':'Work'} · {labels[t.status]??t.status}</span></div>
       {t.progress&&<p className="secondary">Поток исполнения · {t.progress.phase?workPhases[t.progress.phase]??'Выполняется':'предварительный результат'}{t.progress.truncated?' · вывод ограничен':''}</p>}
       {t.mode==='work'&&!!t.progress?.tools?.length&&<div aria-label="Последние вызовы инструментов"><small className="secondary">Инструменты · последние вызовы</small>{t.progress.tools.map((tool,index)=><div className="client-item-title" key={index+":"+tool.name}><code>{tool.name}</code><span className="secondary">{toolPhases[tool.phase]}</span></div>)}</div>}
       {(t.progress?.reasoning||t.reasoning)&&<details><summary>Рассуждения</summary><pre className="react-message-text">{t.progress?.reasoning||t.reasoning}</pre></details>}
       {(t.progress?.text||t.text)&&<Markdown source={t.progress?.text||t.text||''}/>}
       {t.usage&&<span className="secondary">{t.usage.prompt_tokens??'—'} вход · {t.usage.completion_tokens??'—'} выход · {t.usage.total_tokens??'—'} всего</span>}
       {t.result_omitted&&<p className="secondary">Полный результат не поместился в сохранённую квитанцию.</p>}
       {!t.text&&!t.progress&&!t.error&&!t.result_omitted&&<p className="secondary">{t.status==='running'?(t.mode==='chat'?'Модель отвечает…':'Нода выполняет работу…'):t.status==='completed'?'Исполнение завершено без сохранённого текста.':labels[t.status]??t.status}</p>}
       {t.error&&<p className="settings-feedback" data-error="true">{t.error}</p>}
       {t.task_id&&t.status==='queued'&&<button type="button" className="unload" disabled={pending} onClick={()=>void resolveWork(t)}>Отменить сообщение</button>}
       {t.task_id&&(t.status==='unknown'||t.status==='attention')&&<button type="button" className="unload" disabled={pending} onClick={()=>void resolveWork(t)}>Закрыть после проверки файлов</button>}
      </div>
     </div>)}
    </div>
    {chat&&<form className="react-composer client-chat-composer" onSubmit={e=>{e.preventDefault();void send();}}>
     {draft.error&&<p className="settings-feedback" data-error="true">{draft.error}</p>}
     {!targets.length&&<p className="secondary">{mode==='chat'?'Нет разрешённых нод с поддержкой Chat. Обнови Compute или проверь подключение API.':'Нет доступных исполнителей для проекта.'} История остаётся на Client.</p>}
     {draft.node&&!node&&targets.length>0&&<p className="secondary">Выбранная нода недоступна. Выбери другого исполнителя вручную.</p>}
     {(busy||groupBusy)&&!active&&<p className="secondary">Заверши или сверяй предыдущее исполнение{group?' в группе':''}.</p>}
     <textarea aria-label="Сообщение" rows={3} disabled={pending} value={draft.text} maxLength={4000} placeholder="Что нужно сделать?" onChange={e=>patch({text:e.target.value})} onKeyDown={e=>{if(e.key==='Enter'&&!e.shiftKey&&!e.ctrlKey&&!e.altKey&&!e.metaKey&&!e.nativeEvent.isComposing){e.preventDefault();if(!e.repeat)void send();}}}/>
     <div className="react-composer-actions">
      <select aria-label="Режим сообщения" value={mode} disabled={pending||busy||groupBusy||!!draft.request} onChange={e=>patch({mode:e.target.value as Mode})}><option value="chat">Chat</option><option value="work">Work</option></select>
      <select aria-label="Нода" value={node?.id??''} disabled={!targets.length||pending||busy} onChange={e=>patch({node:e.target.value,model:undefined})}><option value="">{draft.node&&!node?'Выбранная нода недоступна':targets.length?'Выбери ноду':'Нет нод'}</option>{targets.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select>
      {node&&node.kind!=='compute'?<select aria-label="Модель" value={model} disabled={pending||busy} onChange={e=>patch({model:e.target.value})}>{node.models.map(m=><option key={m} value={m}>{m}</option>)}</select>:<ModelSelect models={node?.models??[]} labels={node?.labels} value={model} disabled={!node||pending||busy} onChange={v=>patch({model:v})}/>}
      {active?<button type="button" className="unload" disabled={pending||active.status==='stopping'} onClick={()=>void stop()}>{active.status==='stopping'?'Останавливается…':'Остановить'}</button>:<button type="submit" disabled={!writable||!draft.text.trim()}>Отправить</button>}
     </div>
    </form>}
   </article>
  </div>
 </section>{creating&&visible&&<Dialog title={creating.kind==='group'?'Новая группа':'Новый чат'} busy={pending} onClose={()=>{setCreating(undefined);setError('');}}><form className="react-editor-body" onSubmit={e=>{e.preventDefault();void create();}}><label>Название<input autoFocus aria-label="Название" maxLength={120} value={name} disabled={pending||!!createAttempt.current} onChange={e=>setName(e.target.value)}/></label>{error&&<p className="settings-feedback" data-error="true">{error}</p>}<div className="react-composer-actions"><button type="submit" disabled={pending||!name.trim()}>{createAttempt.current&&!pending?'Повторить запрос':'Создать'}</button><button type="button" className="unload" disabled={pending} onClick={()=>{setCreating(undefined);setError('');}}>Отмена</button></div></form></Dialog>}{adding&&visible&&<CreateProjectDialog onClose={()=>setAdding(false)} onCreated={id=>{selectProject(id);setAdding(false);}}/>}{settingsProject&&status&&visible&&<ProjectSettingsDialog key={settingsProject.id} status={status} project={settingsProject} onClose={()=>setSettings(undefined)}/>}</>;
}
