import {Fragment,useEffect,useLayoutEffect,useRef,useState,type CSSProperties} from 'react';
import {useQueries,useQuery} from '@tanstack/react-query';
import {Dialog} from '../components/Dialog';
import {GroupContextDialog} from './GroupContextDialog';
import {Chevron} from '../components/PanelCollapse';
import {ProjectTreeMenu} from '../components/ProjectTreeMenu';
import {TreeIcon,TreeStatusIcon} from '../components/ProjectTreeIcon';
import {clientRequest,clientWorkImage} from './api';
import {ApiError} from '../api/read';
import {clientQueries} from './state';
import {ActiveChatInput,ChatInputBox,ChatModeControl} from '../components/ChatInputBox';
import {Activity,HistoryMessage} from '../components/ChatHistory';
import {MessageUsage} from '../components/MessageMeta';
import {groupHistory} from '../state/history-layout';
import {workTimeline,type TimelineRow,type ToolPreview} from './work-timeline';
import {downloadWorkDiagnostics} from './work-diagnostics';
import {HistoryDisclosureContext} from '../components/MessageMeta';
import {LiveChatView,type WatchdogTiming} from '../components/LiveChatView';
import {CompactPopover} from '../components/CompactPopover';
import {ClientModelPicker} from './ClientModelPicker';
import {newestFirst,orderedTreeRoots,projectTreeState} from './project-queue';
import {confirmAction} from '../components/confirm';
import {modelLabel,thinkingModeLabel} from '../state/model-label';
import type {Status} from './types';
import {projectTargets,externalTargetReasons} from './project-targets';
import {externalChatConsentKey,hasExternalChatConsent,rememberExternalChatConsent} from './external-chat-consent';
import {CreateProjectDialog,ProjectSettingsDialog,McpChatApprovals} from './Projects';
import {WorkImages} from '../components/WorkImages';
import {GenerationCard,useGenerationReceipts} from './GenerationWidget';
import {PipelineCard,GenerationEntry,usePipelineRuns} from './PipelineWidget';
import type {WorkImageAsset,ImageScope} from '../api/types';
import {WorkAttachmentDraft} from './WorkAttachmentDraft';
import {checkAttachments,checkChatQuality,encodeAttachment,type DraftImage,type ChatImageQuality} from './work-attachments';

type Mode='chat'|'work';
type ToolActivity={name:string;phase:'generating'|'queued'|'executing'|'returned'};
type Selection={id:string;mode?:Mode};
type ChatRow=Selection&{creation_order?:number;archived?:boolean;name:string;turn_count:number;group_id?:string|null;status?:string|null};
type Group={creation_order?:number;id:string;name:string;parallel:boolean;archived?:boolean};
type ApprovalReceipt={id:string;actor:'owner'|'orchestrator';decision:'allow'|'deny'|'escalate';server:string;tool:string;recorded_at:number};
type DependencyBlocker={task_id:string;name:string;status:'failed'|'cancelled'|'blocked';chat_id?:string|null;direct:boolean};
type Turn={dependency_blockers?:DependencyBlocker[];sequence?:number;approval_receipts?:ApprovalReceipt[];image_attachments?:WorkImageAsset[];image_quality?:ChatImageQuality;mode:Mode;request_id:string;batch_id?:string;prompt:string;task_id?:string;remote_project_id?:number|null;node_id:string;model:string;thinking_mode?:string|null;status:string;phase?:string|null;watchdog?:WatchdogTiming|null;text?:string|null;reasoning?:string;usage?:Record<string,number>|null;finish_reason?:string|null;error?:string|null;result_omitted?:boolean;history_error?:string|null;ui_partial_text?:string;ui_partial_reasoning?:string;duration_ms?:number|null;summary_pending?:boolean;finish_task_accepted?:boolean;ui_summary?:{text?:string;error?:string;truncated?:boolean}|null;ui_tools?:TimelineRow[];progress?:{text:string;reasoning:string;truncated:boolean;phase?:string;watchdog?:WatchdogTiming|null;tools?:ToolActivity[];ui_tools?:TimelineRow[]}};
type ChatView={project_id:string;chat_id:string|null;chats:ChatRow[];groups?:Group[];turns:Turn[]};
type Draft={text:string;images?:DraftImage[];imageQuality?:ChatImageQuality;mode?:Mode;node?:string;model?:string;thinking?:string;request?:{id:string;fingerprint:string};error?:string};
const empty:Draft={text:''};
type ThinkingInfo={options:(boolean|string)[];default?:boolean|string|null;capability?:string;residual_reasoning?:boolean};
const modeName=(value:boolean|string)=>typeof value==='boolean'?(value?'on':'off'):value;
const blocked=(t:Turn)=>['queued','running','stopping','unknown','attention'].includes(t.status);
const labels:Record<string,string>={queued:'В очереди',running:'Выполняется',completed:'Готово',unknown:'Исход неизвестен',attention:'Требует внимания',failed:'Ошибка',cancelled:'Отменено',blocked:'Заблокировано',stopping:'Останавливается…',incomplete:'Неполный ответ',interrupted:'Прервано'};
const uuid=()=>crypto.randomUUID().replaceAll('-','');
type CreateTarget={project:string;kind:'chat'|'group';group?:string};
function stored<T>(key:string,fallback:T):T{try{const raw=localStorage.getItem('lyra.client.projects.'+key);return raw===null?fallback:JSON.parse(raw) as T;}catch{return fallback;}}
function store<T>(key:string,value:T){try{localStorage.setItem('lyra.client.projects.'+key,JSON.stringify(value));}catch{}}
function ApprovalIndicator({count}:{count:number}){
 return count>0?<span className="client-tree-approval" role="img" aria-label={'Ожидают подтверждения: '+count} title={'Ожидают подтверждения: '+count}><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><circle cx="8" cy="8" r="6"/><path d="M8 4.5v4"/><circle cx="8" cy="11.5" r=".7" fill="currentColor" stroke="none"/></svg></span>:null;
}
function TreeStatus({chats,expanded=false}:{chats:ChatRow[];expanded?:boolean}){
 const status=projectTreeState(chats.map(c=>c.status??''),expanded);
 return <TreeStatusIcon status={status}/>;
}
export function LocalProjectChats({status,visible,compact,onInlineApprovals}:{status?:Status;visible:boolean;compact:boolean;onInlineApprovals:(ids:string[])=>void}){
 const [adding,setAdding]=useState(false),[settings,setSettings]=useState<string>();
 const [contextGroup,setContextGroup]=useState<{project:string;id:string;name:string;readOnly:boolean}>();
 const [archiveView,setArchiveView]=useState(()=>stored('archive',false)),[archiveError,setArchiveError]=useState('');
 const settingsProject=status?.projects.find(p=>p.id===settings);
 const [projectId,setProject]=useState(''),[selected,setSelected]=useState<Record<string,Selection>>({});
 const [tree,setTree]=useState(()=>stored(compact?'compact-tree':'tree',!compact)),[creating,setCreating]=useState<CreateTarget>(),[name,setName]=useState('');
 const [projectDisclosure,setProjectDisclosure]=useState<Record<string,boolean>>(()=>stored('project-disclosure',{})),[groupDisclosure,setGroupDisclosure]=useState<Record<string,boolean>>(()=>stored('group-disclosure',{}));
 const [sidebarWidth,setSidebarWidth]=useState(()=>Math.max(180,Math.min(420,Number(stored('width',260))||260)));
 const [drafts,setDrafts]=useState<Record<string,Draft>>({}),[error,setError]=useState(''),[pending,setPending]=useState(false);
 const [stoppingRequest,setStoppingRequest]=useState<string>();
 const lock=useRef(false),createAttempt=useRef<{target:CreateTarget;name:string;id:string}|null>(null);
 const [knownProjects,setKnownProjects]=useState<Status['projects']>(status?.projects??[]);
 useEffect(()=>{if(status)setKnownProjects(status.projects);},[status?.projects]);
 const allProjects=status?.projects??knownProjects;
 // Map approval identity through the active queue, never through model names or chat order.
 const pendingApprovalRows=(status?.approvals??[]).filter(a=>!a.running&&a.approval_stage!=='orchestrator');
 const pendingTaskChats=new Map<string,string>();
 for(const batch of status?.client_queue??[])for(const task of batch.tasks){
  if(task.chat_id)pendingTaskChats.set(JSON.stringify([batch.client_project_id,task.id]),task.chat_id);
 }
 const projectApprovals=(p:string)=>pendingApprovalRows.filter(a=>a.project_id===p);
 const chatApprovalCount=(p:string,c:string)=>projectApprovals(p).filter(a=>a.task_id&&pendingTaskChats.get(JSON.stringify([p,a.task_id]))===c).length;
 const groupApprovalCount=(p:string,g:string,members:ChatRow[])=>projectApprovals(p).filter(a=>a.group_id===g||a.task_id&&members.some(c=>pendingTaskChats.get(JSON.stringify([p,a.task_id]))===c.id)).length;
 const activeProject=allProjects.find(p=>p.enabled&&p.id===projectId)?.id??newestFirst(allProjects).find(p=>p.enabled)?.id;
 const treeQueries=useQueries({queries:allProjects.map(p=>({queryKey:['client-owner','project-chat',p.id,null],queryFn:({signal}:{signal:AbortSignal})=>clientRequest<ChatView>('/local/project-chat',{action:'read',project_id:p.id,chat_id:null},signal),enabled:visible&&(archiveView||p.id===activeProject||tree&&p.enabled),refetchInterval:visible&&(archiveView||p.id===activeProject||tree&&p.enabled)?2000:false as const,staleTime:0,retry:false}))});
 const summary=(p:string)=>treeQueries[allProjects.findIndex(row=>row.id===p)];
 function visibleRows(p:Status['projects'][number],result:ChatView|undefined){
  const groups=result?.groups??[],chats=result?.chats??[];
  const archived=(c:ChatRow)=>!p.enabled||!!c.archived||!!groups.find(g=>g.id===c.group_id)?.archived;
  const filtered=chats.filter(c=>archived(c)===archiveView);
  return {chats:filtered,groups:groups.filter(g=>(!p.enabled||!!g.archived)===archiveView||filtered.some(c=>c.group_id===g.id))};
 }
 const projects=newestFirst(allProjects.filter(p=>{
  if(!archiveView)return p.enabled;
  if(!p.enabled)return true;
  const result=summary(p.id)?.data;
  return !result||visibleRows(p,result).chats.length>0||visibleRows(p,result).groups.length>0;
 }));
 const project=projects.find(p=>p.id===projectId)??projects[0];
 const id=project?.id??'',selection=selected[id];
 const projectSummary=summary(id)?.data;
 const candidates=project?visibleRows(project,projectSummary).chats:[];
 const chatId=projectSummary?(candidates.find(c=>c.id===selection?.id)?.id??candidates[0]?.id??null):(selection?.id??null);
 const key=['client-owner','project-chat',id,chatId];
 const query=useQuery({queryKey:key,queryFn:({signal})=>clientRequest<ChatView>('/local/project-chat',{action:'read',project_id:id,chat_id:chatId},signal),enabled:visible&&!!id,refetchInterval:q=>visible?(q.state.data?.turns.some(t=>(t.status==='running'||t.status==='stopping'||t.summary_pending))?500:1500):false,staleTime:0,retry:false});
 const data=query.data;
 const projectOpen=(p:string)=>projectDisclosure[p]??p===id;
 const groupOpen=(p:string,g:string)=>groupDisclosure[p+'/'+g]??true;
 const toggleTree=()=>setTree(v=>{store(compact?'compact-tree':'tree',!v);return !v;});
 const setProjectOpen=(p:string,open:boolean)=>setProjectDisclosure(old=>{const next={...old,[p]:open};store('project-disclosure',next);return next;});
 const setGroupOpen=(p:string,g:string,open:boolean)=>setGroupDisclosure(old=>{const next={...old,[p+'/'+g]:open};store('group-disclosure',next);return next;});
 const resize=(width:number)=>{const next=Math.round(Math.max(180,Math.min(420,width)));setSidebarWidth(next);store('width',next);};
 const chat=data?.chats.find(c=>c.id===chatId);
 const turns=data?.turns??[];
 const generation=useGenerationReceipts(id,chatId,visible&&!!chat);
 const allGenerationRows=generation.data??[];
 const pipelines=usePipelineRuns(id,chatId,visible&&!!chat);
 const pipelineRows=pipelines.data??[];
 const pipelineJobs=new Set(pipelineRows.flatMap(run=>run.steps.flatMap(step=>[...(step.previous_jobs??[]),...(step.job_id?[step.job_id]:[]),...(step.generation_versions??[]).map(v=>v.job_id)])));
 const generationRows=allGenerationRows.filter(r=>!r.pipeline_run_id&&!pipelineJobs.has(r.scope.job_id));
 const [generationDraft,setGenerationDraft]=useState<string>();
 const showGenerationDraft=generationDraft===id+'/'+chatId;
 const generationReadOnly=archiveView||!project?.enabled||!!chat?.archived;
 const position=(anchor:number)=>{let pos=-1;for(let i=0;i<turns.length;i++){if((turns[i].sequence??0)<=anchor)pos=i;}return pos;};
 // Legacy receipts remain readable in their original form, interleaved by
 // creation time with native generation chains. Never replay or rewrite history.
 const generationCards=(index:number)=>[
  ...pipelineRows.filter(r=>position(r.after_sequence??0)===index).map(run=>({id:run.scope.job_id,created:run.created_ms,element:<PipelineCard key={run.scope.job_id} run={run} receipts={allGenerationRows} status={status} readOnly={generationReadOnly||!!group?.archived||!status?.workspace_access||!!project?.issue}/>})),
  ...generationRows.filter(r=>position(r.after_sequence??0)===index).map(receipt=>({id:receipt.scope.job_id,created:receipt.created_ms,element:<GenerationCard key={receipt.scope.job_id} receipt={receipt} status={status} readOnly={generationReadOnly||!!group?.archived||!status?.workspace_access||!!project?.issue}/>})),
 ].sort((a,b)=>a.created-b.created||a.id.localeCompare(b.id)).map(r=>r.element);
 const inlineApprovals=visible&&!archiveView&&!query.isError&&chat&&data?.chat_id===chatId
  ?(status?.approvals??[]).filter(a=>a.backend==='mcp'&&a.project_id===id&&!!a.task_id&&turns.some(t=>t.mode==='work'&&t.task_id===a.task_id&&(t.status==='running'||t.status==='stopping')))
  :[];
 const terminalApprovalIds=visible&&!generationReadOnly&&!query.isError&&status?.workspace_access&&!project?.issue&&chat&&data?.chat_id===chatId&&!data.groups?.find(g=>g.id===chat.group_id)?.archived
  ?status.approvals.filter(a=>!a.running&&a.backend!=='mcp'&&a.project_id===id&&pipelineRows.some(run=>run.steps.some(step=>step.kind==='terminal'&&step.job_id===a.task_id))).map(a=>a.id):[];
 const inlineApprovalKey=JSON.stringify([...inlineApprovals.map(a=>a.id),...terminalApprovalIds]);
 useEffect(()=>{onInlineApprovals(JSON.parse(inlineApprovalKey));return()=>onInlineApprovals([]);},[inlineApprovalKey,onInlineApprovals]);
 const groups=data?.groups??[];
 const group=groups.find(g=>g.id===chat?.group_id);
 const groupBusy=!!group&&!!data?.chats.some(c=>c.group_id===group.id&&['queued','running','stopping','unknown','attention'].includes(c.status??''));
 const draftKey=id+'/'+(chatId??'');
 const draft=drafts[draftKey]??empty;
 const mode=draft.mode??chat?.mode??selection?.mode??'work';
 const images=draft.images??[];
 const imageQuality=draft.imageQuality??'preview';
 const prompt=draft.text.trim()?draft.text:images.length?'Посмотри на вложенные изображения.':'';
 const patch=(change:Partial<Draft>)=>setDrafts(old=>({...old,[draftKey]:{...(old[draftKey]??empty),...change}}));
 const targets=projectTargets(status,id,mode).filter(n=>mode==='work'||n.textStream);
 const node=targets.find(n=>n.id===draft.node);
 const unavailableTargets=externalTargetReasons(status,id,mode);
 const model=draft.model===undefined?node?.models[0]??'':node?.models.includes(draft.model)?draft.model:'';
 const visionEnabled=!!node&&!!model&&status?.vision_models?.some(([n,m])=>n===node.id&&m===model)===true;
 const qualityError=mode==='chat'?checkChatQuality(images.map(image=>image.file),imageQuality):undefined;
 const attachmentReady=mode==='work'||!images.length||visionEnabled&&!qualityError;
 const thinkingQuery=useQuery({queryKey:['client-owner','model-thinking',id,node?.id,model],enabled:visible&&node?.kind==='compute'&&!!model,queryFn:({signal})=>clientRequest<ThinkingInfo>('/local/model-thinking',{project_id:id,node_id:node!.id,model},signal),staleTime:60000,retry:false});
 const thinkingOptions=node?.kind==='compute'?(thinkingQuery.data?.options??[]).map(modeName):[];
 const residualThinking=thinkingQuery.data?.residual_reasoning===true;
 const thinkingLabel=(value:string)=>residualThinking&&value==='none'?'none · минимум':value;
 const defaultThinking=thinkingQuery.data?.default;
 const thinking=thinkingOptions.includes(draft.thinking??'')?draft.thinking:defaultThinking!=null&&thinkingOptions.includes(modeName(defaultThinking))?modeName(defaultThinking):undefined;
 const thinkingReady=node?.kind!=='compute'||(thinkingQuery.isSuccess&&(!thinkingOptions.length||!!thinking));
 const reporting=turns.find(t=>t.summary_pending);
 const busy=turns.some(blocked)||!!reporting,active=turns.find(t=>t.mode==='chat'&&(t.status==='running'||t.status==='stopping'));
 const execution=turns.find(t=>t.status==='running'||t.status==='stopping')??turns.find(blocked)??reporting;
 const stoppingComposer=!!execution&&!execution.summary_pending&&(execution.status==='stopping'||(stoppingRequest===execution.request_id&&['queued','running'].includes(execution.status)));
 const executionNode=status?.execution_nodes?.find(n=>n.id===execution?.node_id);
 const executingTools=execution?(execution.progress?.ui_tools??execution.ui_tools??[]).filter((tool):tool is ToolPreview=>'name' in tool&&tool.phase==='executing'):[];
 const executionThinking=execution?thinkingModeLabel(execution.node_id,execution.thinking_mode):undefined;
 const writable=!archiveView&&!chat?.archived&&!group?.archived&&!!chat&&!!project?.enabled&&!project.issue&&!!status?.workspace_access&&!!node&&!!model&&!busy&&!groupBusy&&!pending&&!query.isError;
 const viewport=useRef<HTMLDivElement>(null),messageList=useRef<HTMLDivElement>(null),follow=useRef(true);
 const [following,setFollowing]=useState(true);

 useLayoutEffect(()=>{follow.current=true;setFollowing(true);const el=viewport.current;if(el)el.scrollTop=el.scrollHeight;},[draftKey]);
 useLayoutEffect(()=>{
  const el=viewport.current,content=messageList.current;
  if(!el||!content||!visible)return;
  const observer=new ResizeObserver(()=>{if(follow.current&&el.clientHeight&&el.scrollHeight-el.scrollTop-el.clientHeight>1)el.scrollTop=el.scrollHeight;});
  observer.observe(el);observer.observe(content);
  return()=>observer.disconnect();
 },[visible,draftKey]);
 function selectProject(p:string){setProject(p);setProjectOpen(p,true);setError('');}
 function selectChat(p:string,c:Selection){setProject(p);setProjectOpen(p,true);setSelected(old=>({...old,[p]:c}));if(compact){setTree(false);store('compact-tree',false);}}
 async function changeArchive(p:string,action:'archive'|'restore'|'delete',target:{group_id?:string;chat_id?:string;children_only?:boolean}={}){
  if(!status||lock.current)return;
  const kind=target.children_only?'архивные чаты и группы':target.chat_id?'чат':target.group_id?'группу':'проект';
  if(action!=='archive'){
   const question=action==='delete'?'Удалить '+kind+' и историю без возможности восстановления? Рабочие файлы проекта не удаляются.':'Восстановить '+kind+'?';
   if(!await confirmAction(question))return;
  }
  if(lock.current)return;
  lock.current=true;setPending(true);setArchiveError('');
  try{
   await clientRequest('/local/project-archive',{project_id:p,action,...target});
   await Promise.all([clientQueries.invalidateQueries({queryKey:['client-owner','status']}),clientQueries.invalidateQueries({queryKey:['client-owner','project-chat',p]})]);
  }catch(e){setArchiveError(e instanceof Error?e.message:String(e));}
  finally{lock.current=false;setPending(false);}
 }
 function chatRow(p:string,c:ChatRow,index?:number){
  const project=allProjects.find(row=>row.id===p),g=summary(p)?.data?.groups?.find(g=>g.id===c.group_id);
  const inherited=!project?.enabled||!!g?.archived;
  return <div key={c.id} className="react-chat-entry client-conversation-entry"><button type="button" className="react-chat-row" aria-pressed={id===p&&chatId===c.id} disabled={pending} onClick={()=>selectChat(p,c)}><span className="client-tree-label" title={c.name}><TreeIcon kind="chat"/><span>{index===undefined?'':index+1+'. '}{c.name}</span></span>{chatApprovalCount(p,c.id)>0?<ApprovalIndicator count={chatApprovalCount(p,c.id)}/>:<TreeStatus chats={[c]}/>}</button>
   <ProjectTreeMenu name={c.name} disabled={!status||pending}>
    {!archiveView&&<button type="button" disabled={pending} onClick={()=>void changeArchive(p,'archive',{chat_id:c.id})}>Архивировать</button>}
    {archiveView&&!inherited&&<button type="button" disabled={pending} onClick={()=>void changeArchive(p,'restore',{chat_id:c.id})}>Восстановить</button>}
    {archiveView&&<button type="button" className="project-delete-action" disabled={pending} onClick={()=>void changeArchive(p,'delete',{chat_id:c.id})}>Удалить</button>}
   </ProjectTreeMenu>
  </div>
 }
 function beginCreate(target:CreateTarget){
  if(createAttempt.current){setCreating(createAttempt.current.target);setName(createAttempt.current.name);setError('Исход предыдущего создания неизвестен. Повтори исходный запрос с тем же ID.');return;}
  setCreating(target);setName('');setError('');
 }
 async function create(){
  if(!status||!creating||!name.trim()||lock.current)return;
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
 function addImages(files:File[]){
  if(!files.length||pending||busy||groupBusy||draft.request||lock.current)return;
  appendImages(files);
 }
 function appendImages(files:File[]){
  // Functional update prevents rapid paste/drop events from losing files.
  const additions=files.map(file=>({id:uuid(),file}));
  setDrafts(old=>{
   const current=old[draftKey]??empty;
   if(current.request)return old;
   const next=[...(current.images??[]),...additions];
   const error=checkAttachments(next.map(image=>image.file));
   return {...old,[draftKey]:error?{...current,error}:{...current,images:next,error:undefined}};
  });
 }
 async function reattach(scope:ImageScope,assets:WorkImageAsset[]){
  if(pending||busy||groupBusy||draft.request||lock.current||archiveView)return;
  if(images.length+assets.length>4||images.reduce((sum,image)=>sum+image.file.size,0)+assets.reduce((sum,asset)=>sum+asset.byte_size,0)>32*1024*1024){patch({error:'Можно прикрепить до 4 изображений суммарным размером до 32 МиБ.'});return;}
  lock.current=true;setPending(true);
  try{
   const signal=new AbortController().signal;
   const files=await Promise.all(assets.map(async(asset,index)=>{
    const blob=await clientWorkImage(scope,asset,signal);
    return new File([blob],'image-'+(index+1)+'.'+asset.mime_type.split('/')[1],{type:asset.mime_type});
   }));
   appendImages(files);
  }catch(e){patch({error:e instanceof Error?e.message:String(e)});}
  finally{lock.current=false;setPending(false);}
 }
 async function send(){
  if(!writable||!chatId||!node||!prompt||lock.current||!thinkingReady||!attachmentReady)return;
  const fields={project_id:id,chat_id:chatId,node_id:node.id,model,prompt,...(thinking?{thinking}:{})};
  const fingerprint=JSON.stringify({mode,...fields,images:images.map(image=>image.id),...(mode==='chat'&&images.length?{quality:imageQuality}:{})});
  if(draft.request&&draft.request.fingerprint!==fingerprint){patch({error:'Исход предыдущей отправки неизвестен. Повтори исходное сообщение с той же нодой и моделью или проверь историю.'});return;}
  lock.current=true;setPending(true);
  const request_id=draft.request?.id??uuid();
  try{
   if(node.kind!=='compute'&&!draft.request){
    const consent=externalChatConsentKey(status,id,chatId,node,mode);
    if(!hasExternalChatConsent(consent)){
     const disclosure=mode==='chat'?'Сообщения, прикреплённые изображения выбранного качества, недавний текст диалога и глобальный AGENTS.md будут передаваться выбранному внешнему API. Файлы проекта не передаются автоматически.':'Запросы, история, глобальные инструкции, выбранные скиллы, необходимые данные проекта и прикреплённые изображения будут передаваться внешнему API. В режиме Work нода может изменять файлы.';
     const scope=consent?'\n\nПодтверждение запомнится для этого чата, подключения и режима.':'\n\nПодтверждение действует только на эту отправку: адрес подключения не определён.';
     if(!await confirmAction(disclosure+'\n\nРазрешить отправку в '+node.name+'?'+scope))return;
     rememberExternalChatConsent(consent);
    }
   }
   const encoded=await Promise.all(images.map(image=>encodeAttachment(image.file)));
   follow.current=true;setFollowing(true);patch({request:{id:request_id,fingerprint},error:undefined});
   const result=encoded.length?await clientRequest<ChatView>(mode==='chat'?'/local/chat-send-images':'/local/work-send-images',{input:{...fields,request_id},images:encoded,...(mode==='chat'?{quality:imageQuality}:{})}):await clientRequest<ChatView>('/local/project-chat',{action:mode==='chat'?'send_text':'send',input:{...fields,request_id}});
   clientQueries.setQueryData(key,result);patch({text:'',images:[],request:undefined,error:undefined});
   void clientQueries.invalidateQueries({queryKey:['client-owner','status']});
  }catch(e){const rejected=e instanceof ApiError&&e.status>=400&&e.status<500;patch({request:rejected?undefined:{id:request_id,fingerprint},error:(e instanceof Error?e.message:String(e))+(rejected?'':' · Повтор исходного сообщения использует тот же ID.')});}
  finally{lock.current=false;setPending(false);void query.refetch();}
 }
 async function resolveWork(t:Turn){
  if(!status||query.isError||!t.task_id||lock.current||!['queued','running','unknown','attention'].includes(t.status))return;
  const cancel=t.status==='queued'||t.status==='running';
  if(!cancel&&!await confirmAction('Проверил файлы проекта, внешние эффекты инструментов и остановку запущенных процессов? Неопределённое исполнение будет закрыто без отката изменений. Затем можно продолжить этот чат новым сообщением, не повторяя неизвестную операцию.'))return;
  if(lock.current)return;
  lock.current=true;setPending(true);
  if(cancel)setStoppingRequest(t.request_id);
  try{
   await clientRequest(cancel?'/local/client-queue/cancel':'/local/client-queue/abandon-api',{task_id:t.task_id});
   await clientQueries.invalidateQueries({queryKey:['client-owner','status']});
  }catch(e){if(cancel)setStoppingRequest(undefined);patch({error:e instanceof Error?e.message:String(e)});}
  finally{lock.current=false;setPending(false);void query.refetch();}
 }
 async function stop(){
  if(!status||query.isError||!active||!chatId||lock.current)return;
  lock.current=true;setPending(true);setStoppingRequest(active.request_id);
  try{
   const result=await clientRequest<ChatView>('/local/project-chat',{action:'stop_text',project_id:id,chat_id:chatId,request_id:active.request_id});
   clientQueries.setQueryData(key,result);
  }catch(e){setStoppingRequest(undefined);patch({error:e instanceof Error?e.message:String(e)});}
  finally{lock.current=false;setPending(false);void query.refetch();}
 }
 // If an acknowledged response was lost, reconcile the local durable receipt
 // rather than requiring the user to resubmit an already accepted message.
 useEffect(()=>{if(draft.request&&turns.some(t=>t.request_id===draft.request?.id))patch({request:undefined,text:'',error:undefined});},[data,draft.request?.id]);
 const generationButton=chat&&!showGenerationDraft?<button type="button" className="unload" disabled={!status?.workspace_access||!!project?.issue||!!chat.archived||!!group?.archived||query.isError} onClick={()=>{setGenerationDraft(id+'/'+chatId);follow.current=true;setFollowing(true);}}><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m12 3 2.4 6.6L21 12l-6.6 2.4L12 21l-2.4-6.6L3 12l6.6-2.4L12 3Z"/></svg><span>Генерация</span></button>:null;
 return <><section className="panel client-chats client-chat-surface">
  <header className="panel-header client-chats-header"><button type="button" className="unload client-tree-toggle" aria-expanded={tree} aria-controls="client-project-tree" title={tree?'Скрыть список проектов':'Показать список проектов'} onClick={toggleTree}><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/></svg>Проекты</button><span className="secondary client-current-chat" title={[project?.name,group?.name,chat?.name].filter(Boolean).join(' / ')}>{project?.name??'Нет проектов'}{group?' / '+group.name:''}{chat&&<> / <strong>{chat.name}</strong></>}</span>{query.isError&&data&&<span className="client-chat-stale" role="status" title="Обновление недоступно · сохранённая история" aria-label="Обновление недоступно · сохранённая история"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M12 7v5m0 4h.01"/></svg></span>}{project&&<CompactPopover label="Рабочие папки" width={340} className="compute-workspace-button" button={<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>}>{()=> <><p className="secondary">Рабочая папка · Lyra Client</p><code className="compute-workspace-path">{project.root}</code></>}</CompactPopover>}{chat&&<button type="button" className="unload" disabled={!turns.some(t=>t.mode==='work')} title="Скачать JSON с таймингами и токенами, без текста и аргументов" onClick={()=>downloadWorkDiagnostics(turns)}>Диагностика ↓</button>}{chat&&!archiveView&&<ChatModeControl mode={mode} disabled={!status||query.isError||pending||busy||groupBusy||!!draft.request} onChange={mode=>patch({mode})}/>}</header>
  <div className="client-chat-layout client-conversation-layout" data-tree={tree} style={{'--client-project-sidebar-width':sidebarWidth+'px'} as CSSProperties}>
   {tree&&<aside id="client-project-tree" className="client-chat-tree client-conversation-tree" aria-label="Проекты, группы и чаты">
    {!archiveView&&<button type="button" className="unload client-new-project" disabled={!status||pending} onClick={()=>setAdding(true)}>＋ Новый проект</button>}
    {projects.map(p=>{
     const open=projectOpen(p.id),result=summary(p.id)?.data??(p.id===id?data:undefined);
     const {chats,groups:projectGroups}=visibleRows(p,result);
     const treeError=summary(p.id)?.error;
     return <section key={p.id} className="client-local-project">
      <div className="react-project-heading client-project-tree-row">
       <button type="button" className="react-project-toggle client-local-project-name" aria-expanded={open} title={p.name} onClick={()=>setProjectOpen(p.id,!open)}><span className="client-tree-label"><TreeIcon kind="project"/><span>{p.name}</span></span>{!open&&projectApprovals(p.id).length>0?<ApprovalIndicator count={projectApprovals(p.id).length}/>:<TreeStatus chats={chats} expanded={open}/>}<Chevron/></button>
       <ProjectTreeMenu name={p.name} disabled={!status||pending} onAdd={!archiveView?()=>beginCreate({project:p.id,kind:'chat'}):undefined}>
        {!archiveView?<><button type="button" disabled={pending} onClick={()=>beginCreate({project:p.id,kind:'chat'})}>Новый чат</button>
        <button type="button" disabled={pending} onClick={()=>beginCreate({project:p.id,kind:'group'})}>Новая группа</button>
        <button type="button" disabled={pending} onClick={()=>setSettings(p.id)}>Настройки проекта</button>
        <button type="button" disabled={pending} onClick={()=>void changeArchive(p.id,'archive')}>Архивировать</button></>:<>
        <button type="button" disabled={pending} onClick={()=>void changeArchive(p.id,'restore',p.enabled?{children_only:true}:{})}>{p.enabled?'Восстановить все чаты':'Восстановить'}</button>
        <button type="button" className="project-delete-action" disabled={pending} onClick={()=>void changeArchive(p.id,'delete',p.enabled?{children_only:true}:{})}>{p.enabled?'Удалить архивные чаты':'Удалить'}</button></>}
       </ProjectTreeMenu>
      </div>
      {open&&<div className="client-local-chat-list">
       {treeError&&!result?<small className="settings-feedback" data-error="true">{treeError.message}</small>:!result?<small className="secondary">Загрузка…</small>:<>
        {orderedTreeRoots(chats,projectGroups).map(root=>{if(root.kind==='chat')return chatRow(p.id,root.chat);const g=root.group,members=chats.filter(c=>c.group_id===g.id),expanded=groupOpen(p.id,g.id);return <div className="client-conversation-group" key={g.id}>
         <div className="react-project-heading client-group-heading"><button type="button" className="react-project-toggle" aria-expanded={expanded} title={g.name} onClick={()=>setGroupOpen(p.id,g.id,!expanded)}><span className="client-tree-label"><TreeIcon kind="group"/><span>{g.name}</span></span>{!expanded&&groupApprovalCount(p.id,g.id,members)>0?<ApprovalIndicator count={groupApprovalCount(p.id,g.id,members)}/>:<TreeStatus chats={members} expanded={expanded}/>}<Chevron/></button>
         <ProjectTreeMenu name={g.name} disabled={!status||pending} onAdd={!archiveView?()=>beginCreate({project:p.id,kind:'chat',group:g.id}):undefined}>
          <button type="button" onClick={()=>setContextGroup({project:p.id,id:g.id,name:g.name,readOnly:!p.enabled||!!g.archived})}>CONTEXT.md</button>
          {!archiveView?<><button type="button" disabled={pending} onClick={()=>beginCreate({project:p.id,kind:'chat',group:g.id})}>Новый чат</button><button type="button" disabled={pending} onClick={()=>void changeArchive(p.id,'archive',{group_id:g.id})}>Архивировать</button></>:<>
          {p.enabled&&<button type="button" disabled={pending} onClick={()=>void changeArchive(p.id,'restore',{group_id:g.id,children_only:!g.archived})}>Восстановить</button>}
          <button type="button" className="project-delete-action" disabled={pending} onClick={()=>void changeArchive(p.id,'delete',{group_id:g.id,children_only:p.enabled&&!g.archived})}>Удалить</button></>}
         </ProjectTreeMenu></div>
         {expanded&&<div className="client-group-chats">{members.map((c,index)=>chatRow(p.id,c,index))}{!members.length&&<small className="secondary">Нет чатов</small>}</div>}
        </div>})}
        {!chats.length&&!projectGroups.length&&<small className="secondary">Нет чатов и групп</small>}
       </>}
      </div>}
     </section>
    })}
    {!projects.length&&<p className="secondary">{archiveView?'Архив пуст.':'Рабочих проектов пока нет.'}</p>}
    <div className="project-filters lyra-project-archive"><button type="button" aria-pressed={!archiveView} disabled={pending} onClick={()=>{setArchiveView(false);store('archive',false);setArchiveError('');}}>Рабочие</button><button type="button" aria-pressed={archiveView} disabled={pending} onClick={()=>{setArchiveView(true);store('archive',true);setArchiveError('');}}>Архив</button></div>
    {archiveError&&<p className="settings-feedback" data-error="true" role="alert">{archiveError}</p>}
   </aside>}
   {tree&&!compact&&<div className="client-project-resizer" role="separator" aria-label="Ширина списка проектов" aria-orientation="vertical" aria-valuemin={180} aria-valuemax={420} aria-valuenow={sidebarWidth} tabIndex={0} title="Перетащить для изменения ширины"
    onPointerDown={e=>{if(e.button!==0||!e.isPrimary)return;e.preventDefault();e.currentTarget.setPointerCapture(e.pointerId);}}
    onPointerMove={e=>{if(e.currentTarget.hasPointerCapture(e.pointerId)){const parent=e.currentTarget.parentElement;if(parent)resize(e.clientX-parent.getBoundingClientRect().left);}}}
    onKeyDown={e=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(e.key)){e.preventDefault();resize(e.key==='Home'?180:e.key==='End'?420:sidebarWidth+(e.key==='ArrowLeft'?-10:10));}}} onDoubleClick={()=>resize(260)}/>}
   <article className="react-chat client-project-conversation">
     <div className="compute-reading-wrap">
     <div className="react-messages" data-following={following} ref={viewport} onScroll={e=>{const el=e.currentTarget;if(!el.clientHeight)return;follow.current=el.scrollHeight-el.scrollTop-el.clientHeight<36;setFollowing(follow.current);}}>
      <div className="client-message-list" ref={messageList}><HistoryDisclosureContext.Provider value={'client:'+draftKey}>
      {generationCards(-1)}
      {!project?<p className="secondary">Проекты доступны независимо от подключения нод.</p>:query.isError&&!data?<p className="settings-feedback" data-error="true">{query.error.message}</p>:query.isPending?<p className="secondary">Загружаем локальную историю…</p>:!chat||(!turns.length&&!generationRows.length&&!pipelineRows.length&&!showGenerationDraft)?<div className="compute-chat-empty"><span className="empty-state-icon" aria-hidden="true"><svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round"><path d="M20 11a8 8 0 0 1-8 8H5l1-4a8 8 0 1 1 14-4Z"/></svg></span><p className="secondary">{chat?'В этом чате пока нет сообщений.':'Создай или выбери чат проекта.'}</p></div>:turns.map((t,turnIndex)=>{
       const live=t.status==='running'||t.status==='stopping'||!!t.summary_pending;
       const traces=(live?t.progress?.ui_tools??t.ui_tools??[]:t.ui_tools??[]).filter(row=>row.kind!=='inference');
       const ordered=traces.some(row=>row.kind!==undefined&&row.kind!=='recovery');
       const finishIndex=traces.findIndex(row=>'name' in row&&row.name==='finish_task'&&row.status==='ok');
       const reportInTimeline=finishIndex>=0&&traces.slice(finishIndex+1).some(row=>row.kind==='text'&&!!row.body?.trim());
       const reportText=t.ui_summary?.text?.trim()||t.text||'';
       const showReportFallback=!live&&!!reportText&&(!ordered||(!!t.finish_task_accepted&&!reportInTimeline));
       const n=status?.execution_nodes?.find(n=>n.id===t.node_id);
       const labelsForModel=n?.inference_model_labels;
       const usage=t.usage?{input_tokens:t.usage.prompt_tokens,output_tokens:t.usage.completion_tokens}:undefined;
       const rows=ordered?traces:traces.filter(row=>row.kind==='recovery'||('name' in row&&(!live||row.phase==='returned')));
       const timeline=workTimeline(rows,t.model,t.request_id,live,undefined,t.task_id?{project_id:id,task_id:t.task_id}:undefined);
       const blocks=groupHistory(timeline.entries,true);
       const fallbackLiveTools=traces.filter((row):row is ToolPreview=>'name' in row&&row.phase!=='returned');
       const liveTools=ordered?undefined:fallbackLiveTools.length?fallbackLiveTools:t.progress?.tools?.map((tool,index)=>({id:t.request_id+':'+index,name:tool.name,target:'',phase:tool.phase,argument_bytes:0}));
       const imageScope:ImageScope|undefined=t.mode==='chat'&&chatId?{project_id:id,chat_id:chatId,request_id:t.request_id}:t.task_id?{project_id:id,task_id:t.task_id}:undefined;
       return <Fragment key={t.request_id}>
        <HistoryMessage id={t.request_id+':user'} message={{role:'user',text:t.prompt}}/>
        {!!t.image_attachments?.length&&imageScope&&<div className="work-user-images"><WorkImages scope={imageScope} assets={t.image_attachments}/>{t.image_quality&&<p className="secondary">Запрошенное качество: {t.image_quality}</p>}{!archiveView&&<button type="button" className="unload" disabled={pending||busy||groupBusy||!!draft.request} onClick={()=>void reattach(imageScope,t.image_attachments!)}>Прикрепить снова</button>}</div>}
        {blocks.map(block=>block.kind==='activity'?<Activity key={block.key} id={t.request_id+':'+block.key} entries={block.entries} working={live} labels={labelsForModel} liveTools={timeline.liveTools}/>:<HistoryMessage key={block.key} id={t.request_id+':'+block.key} message={block.message} labels={labelsForModel} liveTool={block.message.tool?timeline.liveTools[block.message.tool.id]:undefined}/>)}
        {live?<LiveChatView part="content" activeId={t.request_id} active={{model:t.model,phase:t.progress?.phase??t.phase??(t.progress?.text||t.progress?.reasoning||t.text||t.reasoning?'generating':''),thinking:ordered?undefined:t.progress?.reasoning||t.reasoning,live_text:ordered?undefined:t.progress?.text||(t.summary_pending?undefined:t.text)||undefined,live_tools:liveTools}} location="Lyra Client" labels={labelsForModel} providerLabel={n?.kind==='api'||n?.kind==='webui'?n.name:undefined} metadataOnly={!traces.length} onUpdate={()=>{}}/>:
         (showReportFallback||(!ordered&&!!t.reasoning))&&<HistoryMessage id={t.request_id+':assistant'} message={{role:'assistant',text:reportText,thinking:t.reasoning,model:t.model}} labels={labelsForModel}/>}
        {live&&t.task_id&&<McpChatApprovals status={status} requests={inlineApprovals.filter(a=>a.task_id===t.task_id)}/>}
        {!!t.approval_receipts?.length&&<div className="client-approval-receipts" aria-label="Решения по MCP">
         {t.approval_receipts.map((receipt,index)=><div className="client-approval-receipt" key={receipt.id+':'+index} data-decision={receipt.decision}>
          <span className="client-approval-receipt-icon" aria-hidden="true">{receipt.decision==='allow'?'✓':receipt.decision==='deny'?'×':'↗'}</span>
          <div><strong>{receipt.decision==='allow'?'Вызов разрешён':receipt.decision==='deny'?'Вызов отклонён':receipt.decision==='escalate'?'Передан пользователю':'Решение записано'}</strong><span className="secondary">MCP · {receipt.server} · {receipt.tool} · {receipt.actor==='owner'?'Пользователь':'Оркестратор'}</span></div>
          <time className="secondary" dateTime={Number.isFinite(receipt.recorded_at)&&Math.abs(receipt.recorded_at)<=8640000000000?new Date(receipt.recorded_at*1000).toISOString():undefined}>{Number.isFinite(receipt.recorded_at)?new Date(receipt.recorded_at*1000).toLocaleTimeString('ru-RU',{hour:'2-digit',minute:'2-digit'}):''}</time>
         </div>)}
        </div>}
        {!live&&(t.ui_partial_text||t.ui_partial_reasoning)&&<HistoryMessage id={t.request_id+':interrupted-output'} message={{role:'assistant',text:t.ui_partial_text??'',thinking:t.ui_partial_reasoning,model:t.model}} labels={labelsForModel}/>}
        {t.history_error&&<p className="settings-feedback" data-error="true">Не удалось сохранить или прочитать историю выполнения: {t.history_error}</p>}
        {(!live||t.summary_pending)&&(usage||t.duration_ms!=null)&&<MessageUsage message={{role:'assistant',text:'',usage}} durationMs={t.duration_ms??undefined}/>}
        {t.ui_summary?.error&&<p className="settings-feedback" data-error="true">Задача закрыта; дополнительный отчёт не получен: {t.ui_summary.error}</p>}
        {((!live&&t.status!=='completed'&&t.error&&!(chat&&!archiveView&&!stoppingComposer&&execution?.request_id===t.request_id))||t.result_omitted )&&<div className="react-message compute-history-message" data-role="assistant">
         {!live&&t.error&&!(chat&&!archiveView&&!stoppingComposer&&execution?.request_id===t.request_id)&&<p className="secondary">{modelLabel(t.model,labelsForModel)} · {labels[t.status]??t.status}</p>}
         {t.result_omitted&&<p className="secondary">Полный результат не поместился в сохранённую квитанцию.</p>}
         {!live&&t.error&&!(chat&&!archiveView&&!stoppingComposer&&execution?.request_id===t.request_id)&&<p className="settings-feedback" data-error="true">{t.status==='blocked'?'Задача не запускалась: не завершена предыдущая задача.':t.error}</p>}
          {t.status==='blocked'&&<>
           {!!t.dependency_blockers?.length&&<div className="react-editor-body">
            {t.dependency_blockers.map(dependency=>{
             const target=data?.chats.find(c=>c.id===dependency.chat_id);
             const targetGroup=groups.find(g=>g.id===target?.group_id);
             const targetArchived=!!target?.archived||!!targetGroup?.archived||!project?.enabled;
             const canOpen=!!target&&target.id!==chatId&&targetArchived===archiveView;
             return <div key={dependency.task_id} className="client-item">
              <strong>{dependency.name}</strong>
              <span className="secondary">{labels[dependency.status]}{!dependency.direct?' · причина по цепочке зависимостей':''}</span>
              {canOpen&&target&&<button type="button" className="unload" disabled={pending} onClick={()=>selectChat(id,target)}>Открыть чат</button>}
             </div>;
            })}
           </div>}
           <p className="secondary">Проверь и заверши задачи, от которых зависит эта проверка. Затем попроси оркестратора создать новое назначение. Заблокированная задача не будет повторена автоматически.</p>
          </>}
        </div>}
        {generationCards(turnIndex)}
       </Fragment>;
      })}
      {chat&&pipelines.isError&&<p className="settings-feedback" data-error="true">Генерации: {pipelines.error.message}</p>}
      {chat&&generation.isError&&<p className="settings-feedback" data-error="true">История генераций: {generation.error.message} <button type="button" className="unload" onClick={()=>void generation.refetch()}>Повторить</button></p>}
      {chat&&showGenerationDraft&&!generationReadOnly&&<GenerationEntry key={draftKey} project={id} chat={chat.id} status={status} disabled={!!group?.archived||!!project?.issue||!status?.workspace_access||query.isError} onClose={()=>setGenerationDraft(undefined)}/>}
      </HistoryDisclosureContext.Provider></div>
     </div>
     {!following&&<button type="button" className="unload project-scroll-bottom" aria-label="К последним сообщениям" title="К последним сообщениям" onClick={()=>{follow.current=true;setFollowing(true);if(viewport.current)viewport.current.scrollTop=viewport.current.scrollHeight;}}>↓</button>}
    </div>
     {archiveView&&chat&&<p className="compute-archive-notice secondary">Архивный чат · только чтение</p>}
    {chat&&!archiveView&&<form className="react-composer" onSubmit={e=>{e.preventDefault();void send();}}
     onPaste={e=>{if(pending||busy||groupBusy||draft.request)return;const files=Array.from(e.clipboardData.files);if(files.length){e.preventDefault();addImages(files);}}}
     onDragOver={e=>{if(e.dataTransfer.types.includes('Files')){e.preventDefault();e.dataTransfer.dropEffect=pending||busy||groupBusy||draft.request?'none':'copy';}}}
     onDrop={e=>{if(e.dataTransfer.types.includes('Files')){e.preventDefault();addImages(Array.from(e.dataTransfer.files));}}}>
     {execution&&!stoppingComposer&&generationButton&&<div className="work-attachment-actions">{generationButton}</div>}
     {draft.error&&<p className="settings-feedback" data-error="true" role="alert">{draft.error}</p>}
     {execution&&!stoppingComposer?<ActiveChatInput disabled={!status||query.isError||pending||execution.status==='stopping'||(execution.mode==='work'&&execution.status==='running'&&execution.remote_project_id!=null)}
       onStop={active?.request_id===execution.request_id?()=>void stop():execution.task_id&&execution.mode==='work'&&['queued','running','stopping'].includes(execution.status)?()=>void resolveWork(execution):undefined}
       stopLabel={execution.status==='queued'?'Отменить сообщение в очереди':'Остановить выполнение (применённые изменения не откатываются)'}>
       {execution.summary_pending?<p className="secondary" role="status"><span className="project-spinner" aria-hidden="true"/> Формируем итог · {modelLabel(execution.model,executionNode?.inference_model_labels)}{executionThinking&&' · '+executionThinking}</p>:execution.status==='running'||execution.status==='stopping'?<LiveChatView part="status" activeId={execution.request_id} active={{model:execution.model,thinkingModeLabel:executionThinking,live_tools:executingTools.length?executingTools:execution.progress?.tools?.filter(tool=>tool.phase==='executing').map((tool,index)=>({id:execution.request_id+':status:'+index,name:tool.name,target:'',phase:tool.phase,argument_bytes:0})),watchdog:execution.status==='running'?(execution.progress?.watchdog??execution.watchdog):undefined,phase:execution.status==='stopping'?'stopping':execution.progress?.phase??execution.phase??(execution.progress?.text||execution.progress?.reasoning||execution.text||execution.reasoning?'generating':'')}} location="Lyra Client" labels={executionNode?.inference_model_labels} providerLabel={executionNode?.kind==='api'||executionNode?.kind==='webui'?executionNode.name:undefined} onUpdate={()=>{}}/>:<p className="secondary" role="status"><TreeStatus chats={[{id:execution.request_id,name:'',turn_count:0,status:execution.status}]}/>{labels[execution.status]??execution.status} · {modelLabel(execution.model,executionNode?.inference_model_labels)}{executionThinking&&' · '+executionThinking}</p>}
      {execution.error&&<p className="settings-feedback" data-error="true">{execution.error}</p>}
       {execution.task_id&&(execution.status==='unknown'||execution.status==='attention')&&<button type="button" className="unload" disabled={!status||query.isError||pending} onClick={()=>void resolveWork(execution)}>Продолжить чат после проверки</button>}
     </ActiveChatInput>:<>
     {stoppingComposer&&<p className="secondary" role="status">Останавливаем выполнение… {executionThinking&&executionThinking+' · '}Отправка станет доступна после завершения остановки.</p>}
     {!targets.length&&<p className="secondary">{mode==='chat'?'Нет разрешённых нод с поддержкой Chat.':'Нет доступных исполнителей для проекта.'} История остаётся на Client.</p>}
     {draft.node&&!node&&targets.length>0&&<p className="secondary">Выбранная нода недоступна. Выбери другого исполнителя вручную.</p>}
     {<WorkAttachmentDraft actions={generationButton} images={images} disabled={pending||busy||groupBusy||!!draft.request} onAdd={addImages} onRemove={imageId=>patch({images:images.filter(image=>image.id!==imageId),error:undefined})}/>}
     {mode==='chat'&&images.length>0&&<label className="work-attachment-quality">Качество для модели <select value={imageQuality} disabled={pending||busy||groupBusy||!!draft.request} onChange={e=>patch({imageQuality:e.target.value as ChatImageQuality})}><option value="preview">Preview · 1280 px</option><option value="high">High · 2560 px</option><option value="original">Original · без сжатия</option></select></label>}
     {qualityError&&<p className="settings-feedback" data-error="true">{qualityError}</p>}
     {mode==='chat'&&images.length>0&&!visionEnabled&&<p className="secondary">Включи Vision для выбранной модели или выбери мультимодальную модель.</p>}
     {mode==='work'&&images.length>0&&node&&model&&!status?.vision_models?.some(([n,m])=>n===node.id&&m===model)&&<p className="secondary">Для выбранной модели не включён Vision. Изображения сохранятся, но модель не увидит пиксели.</p>}
     <ChatInputBox value={draft.text} maxLength={4000} disabled={pending&&!stoppingComposer} placeholder={mode==='work'?'Задача для Lyra…':'Спроси модель…'} onChange={text=>patch({text})} onSend={()=>void send()} showSend={stoppingComposer||(!busy&&!groupBusy)} canSend={writable&&thinkingReady&&!!prompt&&attachmentReady} controls={<div className="client-composer-model"><ClientModelPicker targets={targets} unavailable={unavailableTargets} nodeId={node?.id} model={model} disabled={!status||query.isError||pending||busy||groupBusy||!!draft.request} onChange={(node,model)=>patch({node,model,thinking:undefined})} onSettings={()=>setSettings(id)}/>
       {!!thinkingOptions.length&&<CompactPopover label="Thinking" width={240} disabled={pending||busy||groupBusy||!!draft.request} button={<span>Thinking · {thinking?thinkingLabel(thinking):'Выбрать'}</span>}>{close=><div className="terminal-options">{residualThinking&&<p className="secondary">Даже none не отключает размышления полностью. Модель может сохранять короткий thinking при вызове инструментов.</p>}{thinkingOptions.map(value=><button type="button" key={value} aria-pressed={value===thinking} onClick={()=>{patch({thinking:value});close();}}><span>{thinkingLabel(value)}</span><span className="terminal-check" aria-hidden="true">✓</span></button>)}</div>}</CompactPopover>}
       {node?.kind==='compute'&&thinkingQuery.isError&&<button type="button" className="unload" onClick={()=>void thinkingQuery.refetch()}>Thinking: повторить проверку</button>}</div>}/>
     </>}
     </form>}
   </article>
  </div>
 </section>{contextGroup&&visible&&<GroupContextDialog key={contextGroup.project+":"+contextGroup.id} projectId={contextGroup.project} groupId={contextGroup.id} name={contextGroup.name} readOnly={contextGroup.readOnly} onClose={()=>setContextGroup(undefined)}/>}{creating&&visible&&<Dialog title={creating.kind==='group'?'Новая группа':'Новый чат'} busy={pending} onClose={()=>{setCreating(undefined);setError('');}}><form className="react-editor-body" onSubmit={e=>{e.preventDefault();void create();}}><label>Название<input autoFocus aria-label="Название" maxLength={120} value={name} disabled={pending||!!createAttempt.current} onChange={e=>setName(e.target.value)}/></label>{error&&<p className="settings-feedback" data-error="true">{error}</p>}<div className="react-composer-actions"><button type="submit" disabled={pending||!name.trim()}>{createAttempt.current&&!pending?'Повторить запрос':'Создать'}</button><button type="button" className="unload" disabled={pending} onClick={()=>{setCreating(undefined);setError('');}}>Отмена</button></div></form></Dialog>}{adding&&visible&&<CreateProjectDialog onClose={()=>setAdding(false)} onCreated={id=>{selectProject(id);setAdding(false);}}/>}{settingsProject&&status&&visible&&<ProjectSettingsDialog key={settingsProject.id} status={status} project={settingsProject} onClose={()=>setSettings(undefined)}/>}</>;
}
