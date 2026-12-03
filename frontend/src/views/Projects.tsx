import { useQuery } from '@tanstack/react-query';
import { Activity as ReactActivity, Fragment, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { ApiError, readScoped } from '../api/read';
import type { Catalog, Chat, Message, Project } from '../api/types';
import { chatKey, scopeKey, type Scope } from '../api/scope';
import { useConnection, usePairing, useProjectScope, useWritable } from '../state/connections';
import { keys } from '../state/query';
import { useUi } from '../state/ui';
import { QueryState } from '../components/QueryState';
import { Chevron } from '../components/PanelCollapse';
import { ChatComposer, LiveChat } from './ChatComposer';
import { ProjectActions, ProjectChatActions, ProjectGroupActions, GroupContextEntry } from './ProjectActions';
import { useCommandHost } from '../state/command-host';
import { useChatState,chatState,patchChat } from '../state/chat';
import { useShallow } from 'zustand/react/shallow';
import { Markdown } from '../components/Markdown';
import { TaskDetails, taskStatus } from './TaskDetails';
import { snapshotFor } from '../state/connections';
import { CompactPopover } from '../components/CompactPopover';
import { groupHistory, activityOpen } from '../state/history-layout';
import { CopyAction, MessageTime, MessageUsage, HistoryDisclosureContext, useHistoryDisclosure } from '../components/MessageMeta';
import { SavedTool } from '../components/ToolDetails';
import { nextMiniChat, defaultMiniChatSize, parseMiniChatSize, resizeMiniChat, type MiniChatSize, type MiniChatState } from '../state/mini-chat';
import type { View } from '../state/navigation';

export function Projects() {
  const pairing = usePairing();
  const view = useUi(state => state.view);
  const device = useUi(state => state.device);
  const chooseDevice = useUi(state => state.chooseDevice);
  const scope = useProjectScope();
  const availableDevice = pairing.data?.device_id;
  const [sidebarOpen,setSidebarOpen]=useState(()=>!matchMedia('(max-width: 720px)').matches);
  const revision=useUi(state=>state.layoutRevision);
  const seenReset=useRef(revision);
  useLayoutEffect(()=>{if(seenReset.current!==revision){seenReset.current=revision;setSidebarOpen(!matchMedia('(max-width: 720px)').matches);}},[revision]);
  useEffect(()=>{const media=matchMedia('(max-width: 720px)');const resize=()=>setSidebarOpen(!media.matches);const escape=(e:KeyboardEvent)=>{if(e.key==='Escape'&&media.matches&&!document.querySelector('dialog[open], :popover-open'))setSidebarOpen(false);};media.addEventListener('change',resize);document.addEventListener('keydown',escape);return()=>{media.removeEventListener('change',resize);document.removeEventListener('keydown',escape);};},[]);
  const activeCount=useConnection(state=>scope?Object.keys(snapshotFor(state,scope)?.delegations??{}).length:0);
  const header = <header className="panel-header"><h2>Проекты</h2>
      {(availableDevice||device)&&<select aria-label="Устройство проектов" value={device ?? 'local'}
        onChange={event => chooseDevice(event.target.value === 'local' ? null : event.target.value)}>
        <option value="local">Этот компьютер</option>
        {availableDevice && <option value={availableDevice}>{pairing.data?.device_name || 'Lyra Client'}</option>}
        {device && device !== availableDevice && <option value={device}>Прежний клиент · недоступен</option>}
      </select>}
      <button type="button" className="unload mobile-project-toggle" aria-expanded={sidebarOpen} aria-controls="compute-project-sidebar" onClick={()=>setSidebarOpen(open=>!open)}>Чаты и проекты</button>
      {activeCount>0&&<p className="secondary" role="status">Активные задачи: {activeCount}</p>}
    </header>;
  if (!scope) return view==='projects'||view==='overview' ? <section className="panel react-projects">{header}<div className="panel-body secondary">Клиент недоступен или сопряжение изменилось.</div></section> : null;
  return <ProjectScope key={JSON.stringify(scopeKey(scope))} scope={scope} view={view} header={header} sidebarOpen={sidebarOpen} onSelect={()=>{if(matchMedia('(max-width: 720px)').matches)setSidebarOpen(false);}}/>;
}

function groupChats(chats: Chat[]) {
  const groups = new Map<number, { name: string; chats: Chat[] }>();
  const ungrouped: Chat[] = [];
  for (const chat of chats) {
    if (!chat.group) ungrouped.push(chat);
    else {
      const group = groups.get(chat.group.id) ?? { name: chat.group.name, chats: [] };
      group.chats.push(chat);
      groups.set(chat.group.id, group);
    }
  }
  return { ungrouped, groups: [...groups.entries()] };
}

function ProjectScope({ scope,view,header,sidebarOpen,onSelect }: { scope: Scope;view:View;header:ReactNode;sidebarOpen:boolean;onSelect():void }) {
  const id = scope.kind === 'local' ? 'local' : scope.device;
  const online = useConnection(state => state.online);
  const writable = useWritable(scope);
  const offline = scope.kind === 'client' && !scope.epoch;
  const selected = useUi(state => state.selections[id]);
  const archived = useUi(state => state.archived[id] ?? false);
  const select = useUi(state => state.select);
  const showArchived = useUi(state => state.showArchived);
  const collapsed = useUi(state => state.collapsedProjects[id]);
  const toggleProject = useUi(state => state.toggleProject);
  const collapsedGroups=useUi(state=>state.collapsedGroups[id]);
  const toggleGroup=useUi(state=>state.toggleGroup);
  const catalog = useQuery({
    queryKey: keys.projects(scope),
    queryFn: ({ signal }) => readScoped<Catalog>(scope, '/projects', signal),
    enabled: scope.kind === 'client' || online,
    refetchInterval: offline ? 3_000 : false,
  });
  const projects = useMemo(() => (catalog.data?.projects ?? []).filter(project =>
    archived ? project.archived || project.sessions.some(chat => chat.archived) : !project.archived
  ), [catalog.data, archived]);
  const visibleChats = (project: Project) => project.sessions.filter(chat =>
    archived ? project.archived || chat.archived : !chat.archived);
  const project = projects.find(item => item.id === selected?.project) ?? projects.find(item => visibleChats(item).length) ?? projects[0];
  const chat = project && (visibleChats(project).find(item => item.id === selected?.chat) ?? visibleChats(project)[0]);
  const owner = chat && (chat.job ? chat : project?.sessions.find(item => item.job?.chat_session_id === chat.id));
  const pending = useChatState(state => Boolean(project && chat && state.chats[chatKey(scope,project.id,chat.id)]?.pending));
  const delegated = useConnection(state => Boolean(chat && Object.values(snapshotFor(state,scope)?.delegations??{}).some(task=>task.project_session_id===chat.id || task.project_session_id===owner?.id)));
  const denied = catalog.error instanceof ApiError && [401,403,409].includes(catalog.error.status);
  const hasChat = Boolean(project && chat && !denied);
  const active = hasChat && (pending || delegated || owner?.job?.status==='running' || owner?.job?.status==='queued');
  const [mini,setMini] = useState<MiniChatState>(()=>({view,mode:'auto'}));
  const presentation = nextMiniChat(mini,view,active);
  if(presentation!==mini)setMini(presentation);
  const floating = hasChat && (presentation.mode==='open'||presentation.mode==='minimized');
  const minimized = floating && presentation.mode==='minimized';
  const docked = view==='projects'||(view==='overview'&&presentation.mode==='auto');
  const visible = docked||floating;
  const showChat = visible&&!minimized;
  const section = useRef<HTMLElement>(null);
  const [miniSize,setMiniSize]=useState<MiniChatSize>(()=>{try{return parseMiniChatSize(localStorage.getItem('lyra.layout.mini-chat-size'));}catch{return defaultMiniChatSize;}});
  function commitMiniSize(size:MiniChatSize){setMiniSize(size);try{localStorage.setItem('lyra.layout.mini-chat-size',JSON.stringify(size));}catch{}}
  const navigate = useUi(state=>state.navigate);
  useLayoutEffect(()=>{
    const node=section.current;
    if(floating&&node&&!node.matches(':popover-open'))node.showPopover();
  },[floating]);
  function openMini(){
    setMini({view:'system',mode:'open'});
    navigate('system');
  }
  function changeMini(mode:MiniChatState['mode']){setMini({view,mode});}


  const chatButton = (project: Project, chat: Chat) =>
    <div key={chat.id} className="react-chat-entry">
      <button className="react-chat-row" type="button"
        aria-pressed={project.id === selectedProjectId && chat.id === selectedChatId}
        onClick={() => {select(id, { project: project.id, chat: chat.id });onSelect();}}>
        <span className="compute-tree-label" title={chat.name}><TreeIcon kind="chat"/>{chat.group?project.sessions.filter(s=>s.group?.id===chat.group?.id).sort((a,b)=>a.id-b.id).findIndex(s=>s.id===chat.id)+1+'. ':''}{chat.name}</span><TreeStatus scope={scope} project={project} chats={[chat]}/>
      </button>
      <ProjectChatActions scope={scope} project={project} chat={chat} writable={writable}/>
    </div>;
  const selectedProjectId = project?.id, selectedChatId = chat?.id;
  const [sidebarWidth,setSidebarWidth]=useState(()=>{try{const n=Number(localStorage.getItem('lyra.layout.project-sidebar'));return n>=180&&n<=420?n:260;}catch{return 260;}});
  const revision=useUi(state=>state.layoutRevision),seen=useRef(revision);
  useEffect(()=>{if(seen.current!==revision){seen.current=revision;setSidebarWidth(260);setMiniSize(defaultMiniChatSize);}},[revision]);
  function resize(value:number){const next=Math.round(Math.max(180,Math.min(420,value)));setSidebarWidth(next);try{localStorage.setItem('lyra.layout.project-sidebar',String(next));}catch{}}
  return <section ref={section} className="panel react-projects" hidden={!visible} popover={floating?'manual':undefined} data-mini-chat={floating?presentation.mode:undefined} style={floating?{'--mini-chat-width':miniSize.width+'px','--mini-chat-height':miniSize.height+'px'} as CSSProperties:undefined} aria-label={floating?'Мини-чат Lyra':undefined}>
    {floating ? <div className="lyra-mini-chat-bar">
      {!minimized&&<MiniChatResizeHandle onResize={setMiniSize} onCommit={commitMiniSize}/>}
      <div className="lyra-mini-chat-title"><strong title={chat?.name}>{minimized?chat?.name:'Мини-чат'}</strong><span className="secondary" role="status">{active?'В работе':'Чат открыт'}</span></div>
      <button type="button" className="unload lyra-mini-chat-action" aria-label={minimized?'Развернуть мини-чат':'Свернуть мини-чат'} title={minimized?'Развернуть':'Свернуть'} onClick={()=>changeMini(minimized?'open':'minimized')}>{minimized?'▴':'−'}</button>
      <button type="button" className="unload lyra-mini-chat-action" aria-label="Вернуться к проектам" title="Открыть полный чат" onClick={()=>navigate('projects')}>↗</button>
      <button type="button" className="unload lyra-mini-chat-action" aria-label="Закрыть мини-чат" title="Закрыть мини-чат (задача продолжится)" onClick={()=>changeMini('closed')}>×</button>
    </div> : header}
    <ReactActivity mode={showChat?'visible':'hidden'}>
    {offline && <p className="project-device-notice secondary" role="status">Клиент не в сети. Сохранённая история доступна для чтения.</p>}
    <QueryState data={catalog.data} pending={catalog.isPending} error={catalog.error}>
      <div className="react-project-grid" style={{'--project-sidebar-width':sidebarWidth+'px'} as CSSProperties} onPointerDown={event=>{if(sidebarOpen&&matchMedia('(max-width: 720px)').matches&&event.target instanceof Element&&event.target.closest('.react-chat')&&!event.target.closest('dialog, :popover-open'))onSelect();}}>
        <aside id="compute-project-sidebar" data-mobile-open={sidebarOpen} className="react-project-tree" aria-label="Проекты и чаты">
          {scope.kind === 'local' && !archived && <ProjectActions scope={scope} writable={writable}/>}

          {projects.map(project => {
            const { ungrouped, groups } = groupChats(visibleChats(project));
            const isCollapsed = collapsed?.includes(project.id) ?? false;
            const chats=visibleChats(project);
            return <Fragment key={project.id}><div className="react-project-heading"><button className="react-project-toggle" type="button" aria-expanded={!isCollapsed} onClick={()=>toggleProject(id,project.id)}><span className="compute-tree-label"><TreeIcon kind="project"/>{project.name}</span><Chevron className="project-group-chevron"/><TreeStatus scope={scope} project={project} chats={chats}/></button>
              <ProjectActions scope={scope} project={project} writable={writable} archiveView={archived}/></div>
              <div className="project-tree-branch" data-collapsed={isCollapsed} inert={isCollapsed} aria-hidden={isCollapsed}><div>
              {ungrouped.map(chat => chatButton(project, chat))}
              {groups.map(([groupId, group])=>{const groupKey=project.id+'/'+groupId,closed=collapsedGroups?.includes(groupKey)??false;return <div className="compute-group" key={groupId}>
                <div className="compute-group-heading"><button className="react-project-toggle" type="button" aria-expanded={!closed} title={group.name} onClick={()=>toggleGroup(id,groupKey)}><span className="compute-tree-label"><TreeIcon kind="group"/>{group.name}</span><Chevron className="project-group-chevron"/><TreeStatus scope={scope} project={project} chats={group.chats}/></button>
                <ProjectGroupActions scope={scope} project={project} group={{id:groupId,name:group.name}} writable={writable} archiveView={archived}/></div>
                <div className="project-tree-branch" data-collapsed={closed} inert={closed} aria-hidden={closed}><div className="compute-group-chats"><GroupContextEntry scope={scope} project={project} group={{id:groupId,name:group.name}} writable={writable&&!archived&&!project.archived}/>{group.chats.map(chat=>chatButton(project,chat))}</div></div>
              </div>})}
              </div></div>
            </Fragment>;
          })}
          {!projects.length && <p className="secondary">{archived?'Архив пуст.':'Рабочих проектов пока нет.'}</p>}
          <div className="project-filters lyra-project-archive"><button type="button" aria-pressed={!archived} onClick={()=>showArchived(id,false)}>Рабочие</button><button type="button" aria-pressed={archived} onClick={()=>showArchived(id,true)}>Архив</button></div>
        </aside>
        <div className="lyra-project-resizer lyra-layout-divider" title="Перетащить для изменения ширины; двойной щелчок — сброс" role="separator" aria-label="Ширина списка проектов" aria-orientation="vertical" aria-valuemin={180} aria-valuemax={420} aria-valuenow={sidebarWidth} tabIndex={0}
          onPointerDown={e=>{if(e.button!==0||!e.isPrimary)return;e.preventDefault();e.currentTarget.setPointerCapture(e.pointerId);}}
          onPointerMove={e=>{if(e.currentTarget.hasPointerCapture(e.pointerId)){const parent=e.currentTarget.parentElement;if(parent)resize(e.clientX-parent.getBoundingClientRect().left-8);}}}
          onKeyDown={e=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(e.key)){e.preventDefault();resize(e.key==='Home'?180:e.key==='End'?420:sidebarWidth+(e.key==='ArrowLeft'?-10:10));}}} onDoubleClick={()=>resize(260)}/>
        {project && chat ? <History key={JSON.stringify([...scopeKey(scope), project.id, chat.id])} scope={scope} project={project} chat={chat} visible={showChat} floating={floating} onFloat={docked&&hasChat?openMini:undefined}/> :
          <div className="react-chat"><p className="secondary">Выберите чат.</p></div>}
      </div>
    </QueryState>
    </ReactActivity>
  </section>;
}

function MiniChatResizeHandle({onResize,onCommit}:{onResize:(size:MiniChatSize)=>void;onCommit:(size:MiniChatSize)=>void}){
  const drag=useRef<{pointer:number;x:number;y:number;start:MiniChatSize;latest:MiniChatSize|null}|null>(null);
  function bounds(button:HTMLButtonElement){
    const rect=button.closest('.react-projects')?.getBoundingClientRect();
    return rect?{size:{width:rect.width,height:rect.height},available:{width:rect.right-16,height:rect.bottom-16}}:null;
  }
  return <button type="button" className="lyra-mini-chat-resize" aria-label="Изменить размер мини-чата стрелками; Home — сбросить" title="Потяни за угол, чтобы изменить размер. Двойной щелчок — сброс."
    onPointerDown={event=>{
      if(event.button!==0||!event.isPrimary)return;
      const b=bounds(event.currentTarget);if(!b)return;
      event.preventDefault();
      drag.current={pointer:event.pointerId,x:event.clientX,y:event.clientY,start:b.size,latest:null};
      event.currentTarget.setPointerCapture(event.pointerId);
    }}
    onPointerMove={event=>{
      const d=drag.current,b=bounds(event.currentTarget);
      if(!d||d.pointer!==event.pointerId||!b||!event.currentTarget.hasPointerCapture(event.pointerId))return;
      if(!d.latest&&event.clientX===d.x&&event.clientY===d.y)return;
      d.latest=resizeMiniChat(d.start,event.clientX-d.x,event.clientY-d.y,b.available);
      onResize(d.latest);
    }}
    onLostPointerCapture={event=>{
      const d=drag.current;if(!d||d.pointer!==event.pointerId)return;
      drag.current=null;if(d.latest)onCommit(d.latest);
    }}
    onDoubleClick={()=>onCommit(defaultMiniChatSize)}
    onKeyDown={event=>{
      const b=bounds(event.currentTarget);if(!b)return;
      if(event.key==='Home'){event.preventDefault();onCommit(defaultMiniChatSize);return;}
      if(!['ArrowLeft','ArrowRight','ArrowUp','ArrowDown'].includes(event.key))return;
      event.preventDefault();
      const step=event.shiftKey?40:10;
      onCommit(resizeMiniChat(b.size,event.key==='ArrowLeft'?-step:event.key==='ArrowRight'?step:0,event.key==='ArrowUp'?-step:event.key==='ArrowDown'?step:0,b.available));
    }}>
    <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true"><path d="M3 11 11 3M3 6l3-3M3 15 15 3"/></svg>
  </button>;
}

// Small in-memory UI preference cache, independent from message data.
const chatPositions = new Map<string, { top: number; follow: boolean }>();
function rememberPosition(key: string, top: number, follow: boolean) {
  chatPositions.delete(key);
  chatPositions.set(key, { top, follow });
  if (chatPositions.size > 100) chatPositions.delete(chatPositions.keys().next().value!);
}

function History({ scope, project, chat, visible, floating, onFloat }: { scope: Scope; project: Project; chat: Chat; visible:boolean; floating:boolean; onFloat?:()=>void }) {
  const online = useConnection(state => state.online);
  const history = useQuery({
    queryKey: keys.history(scope, project.id, chat.id),
    queryFn: ({ signal }) => readScoped<Message[]>(scope, `/projects/${project.id}/sessions/${chat.id}`, signal),
    enabled: scope.kind === 'client' || online,
    refetchInterval: scope.kind === 'client' && !scope.epoch ? 3_000 : false,
    gcTime: 120_000,
  });
  const key = chatKey(scope,project.id,chat.id);
  const writable=useWritable(scope);
  const reuse=useCallback((text:string)=>{
    const draft=chatState(key).draft;
    if(draft.trim()&&draft!==text&&!window.confirm('Заменить текущий черновик этим сообщением?'))return;
    patchChat(key,{draft:text});
    viewport.current?.closest('.react-chat')?.querySelector<HTMLTextAreaElement>('textarea[aria-label="Сообщение"]')?.focus();
  },[key]);
  const ui = useChatState(useShallow(state=>({pending:state.chats[key]?.pending,started:state.chats[key]?.started})));
  const owner = chat.job ? chat : project.sessions.find(item => item.job?.chat_session_id === chat.id);
  const working=useConnection(state=>Object.values(snapshotFor(state,scope)?.delegations??{}).some(task=>task.project_session_id===chat.id||(owner&&task.project_session_id===owner.id)));
  const blocks=useMemo(()=>groupHistory(history.data??[]),[history.data]);
  const viewport = useRef<HTMLDivElement>(null);
  const [modeHost,setModeHost]=useState<HTMLDivElement|null>(null);
  const ownHost=useRef<HTMLDivElement|null>(null);
  const commandHost=useCallback((element:HTMLDivElement|null)=>{
    if(element&&visible&&scope.kind==='local'){
      ownHost.current=element;
      useCommandHost.setState({host:{element,project:project.id,chat:chat.id,task:owner?.id}});
    }else if(ownHost.current){
      if(useCommandHost.getState().host?.element===ownHost.current)useCommandHost.setState({host:null});
      ownHost.current=null;
    }
  },[scope.kind,project.id,chat.id,owner?.id,visible]);
  const scrollKey = JSON.stringify([scope.kind === 'local' ? 'local' : scope.device, project.id, chat.id]);
  const restored = useRef(false);
  const follow = useRef(chatPositions.get(scrollKey)?.follow ?? true);
  const [following,setFollowing]=useState(follow.current);
  useLayoutEffect(() => {
    const node = viewport.current;
    if (!node || !history.data) return;
    if (!restored.current) {
      restored.current = true;
      const saved = chatPositions.get(scrollKey);
      node.scrollTop = saved && !saved.follow ? saved.top : node.scrollHeight;
    } else if (follow.current) node.scrollTop = node.scrollHeight;
  }, [history.data, ui.pending, scrollKey, floating, visible]);
  useLayoutEffect(()=>{
    const node=viewport.current;
    if(!node||!visible)return;
    const observer=new ResizeObserver(()=>{if(follow.current&&node.clientHeight)node.scrollTop=node.scrollHeight;});
    observer.observe(node);
    return ()=>observer.disconnect();
  },[visible,Boolean(history.data)]);

  return <article className="react-chat">
    <ProjectHeader scope={scope} project={project} chat={chat} owner={owner} modeRef={setModeHost} onFloat={onFloat}/>
    <div className="compute-reading-wrap"><QueryState data={history.data} pending={history.isPending} error={history.error}>
      <div className="react-messages" ref={viewport} onScroll={event => {
        const node = event.currentTarget;
        if(!node.clientHeight)return;
        follow.current = node.scrollHeight - node.clientHeight - node.scrollTop < 36;
        setFollowing(follow.current);
        rememberPosition(scrollKey, node.scrollTop, follow.current);
      }}>
        <HistoryDisclosureContext.Provider value={key}>{blocks.map(block=>block.kind==='activity'?<Activity key={block.key} id={block.key} entries={block.entries} working={working}/>:<HistoryMessage key={block.key} id={block.key} message={block.message} reuse={writable&&!project.archived&&!chat.archived?reuse:undefined}/>)}</HistoryDisclosureContext.Provider>
        {ui.pending && !history.data?.some(message => message.request_id === ui.pending?.request_id) &&
          <HistoryMessage id={'pending:'+ui.pending.request_id} message={{ role: 'user', text: ui.pending.prompt, model: ui.pending.model, timestamp: ui.started }}/>}
        {history.data?.length === 0 && !ui.pending && <div className="compute-chat-empty"><span className="empty-state-icon" aria-hidden="true"><svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round"><path d="M20 11a8 8 0 0 1-8 8H5l1-4a8 8 0 1 1 14-4Z"/></svg></span><p className="secondary">{project.archived||chat.archived?'В этом чате нет сохранённых сообщений.':'Начни разговор — напиши сообщение ниже.'}</p></div>}
        {scope.kind==='local'&&<div className="command-chat-host compute-command-host" ref={commandHost}/>}
        <LiveChat scope={scope} chat={chat} owner={owner} onUpdate={() => {
          if (follow.current && viewport.current) viewport.current.scrollTop = viewport.current.scrollHeight;
        }}/>
      </div>
    </QueryState>{!following&&<button type="button" className="unload project-scroll-bottom" aria-label="К последним сообщениям" title="К последним сообщениям" onClick={()=>{follow.current=true;setFollowing(true);if(viewport.current)viewport.current.scrollTop=viewport.current.scrollHeight;}}>↓</button>}</div>
    {owner?.job&&<TaskDetails job={owner.job}/>}
    {(project.archived||chat.archived)&&<p className="secondary project-feedback compute-archive-notice">Чат в архиве · только чтение.</p>}
    <ChatComposer scope={scope} project={project} chat={chat} owner={owner} modeHost={modeHost}/>
  </article>;
}

const Thinking=memo(function Thinking({message,id}:{message:Message;id:string}){
  const [open,setOpen]=useHistoryDisclosure(id,false);
  return <details className="project-thinking" open={open} onToggle={e=>setOpen(e.currentTarget.open)}><summary>{message.model?'Размышления · '+message.model.replace(/^rustingstrata::/,''):'Размышления модели'}</summary>{open&&<><p>{message.thinking}</p>{!message.text?.trim()&&<MessageUsage message={message}/>}</>}</details>;
});
const Activity=memo(function Activity({id,entries,working}:{id:string;entries:Message[];working:boolean}){
  const [manual,setManual]=useHistoryDisclosure(id);
  const open=activityOpen(working,manual);
  const tools=entries.flatMap(m=>m.tool?[m.tool]:[]);
  const pending=tools.filter(t=>t.status==='pending').length,errors=tools.filter(t=>t.status==='error').length;
  return <section className="react-message compute-activity" data-role="activity"><details className="project-activity" open={open}>
    <summary onClick={event=>{event.preventDefault();setManual(!open);}}><span className="project-activity-label">Действия · {entries.length}</span><span className="project-activity-status" data-error={errors>0}>{[pending?'В работе: '+pending:'',errors?'Ошибки: '+errors:'',!pending&&!errors?tools.length+' инструментов':''].filter(Boolean).join(' · ')}</span></summary>
    {open&&<div className="project-activity-rows">{entries.map((message,index)=>message.tool?<SavedTool key={message.tool.id} message={message}/>:<Thinking key={'thinking:'+index} id={id+':thinking:'+(message.timestamp??index)} message={message}/>)}</div>}
  </details></section>;
});
const HistoryMessage = memo(function HistoryMessage({ message,id,reuse }: { message: Message;id:string;reuse?:(text:string)=>void }) {
  if(message.tool)return <section className="react-message compute-activity" data-role="tool"><SavedTool message={message}/></section>;
  if(message.role==='assistant'&&!message.text?.trim()&&message.thinking)return <section className="react-message compute-activity" data-role="thinking"><Thinking id={id+':thinking'} message={message}/></section>;
  const author=message.role==='assistant'?(message.model?.replace(/^rustingstrata::/,'')||'Lyra'):message.origin==='orchestrator'?'Оркестратор':message.origin==='lyra'?'Lyra · Следующий шаг':'';
  return <section className="react-message compute-history-message" data-role={message.role} data-origin={message.origin}>
    <MessageTime message={message}/>{author&&<strong className="compute-message-author">{author}</strong>}
    {message.thinking&&<Thinking id={id+':thinking'} message={message}/>}
    {message.text&&(message.role==='assistant'||message.role==='user'?<Markdown source={message.text}/>:<p className="react-message-text">{message.text}</p>)}
    {message.role==='assistant'&&message.text&&<MessageUsage message={message}/>}
    {message.text&&(message.role==='assistant'||message.role==='user')&&<div className="compute-message-actions"><CopyAction text={message.text} label="Копировать сообщение"/>{message.role==='user'&&reuse&&<button type="button" className="copy-action" title="Повторить в поле ввода" aria-label="Повторить в поле ввода" onClick={()=>reuse(message.text!)}><svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M3 9h12a6 6 0 0 1 0 12M3 9l5-5M3 9l5 5"/></svg></button>}</div>}
  </section>;
});

function ProjectHeader({scope,project,chat,owner,modeRef,onFloat}:{scope:Scope;project:Project;chat:Chat;owner?:Chat;modeRef:(node:HTMLDivElement|null)=>void;onFloat?:()=>void}){
  const model=useConnection(state=>Object.values(snapshotFor(state,scope)?.delegations??{}).find(task=>task.project_session_id===chat.id||(owner&&task.project_session_id===owner.id))?.model);
  const paths=[...new Set([...(chat.folder?[chat.folder]:[]),...project.folders])];
  return <header className="project-selection"><div className="project-heading"><h3>{chat.name}</h3>
    <div className="project-header-meta"><span>{project.name}{chat.group&&' / '+chat.group.name}</span><span className="lyra-workspace-location" title="Где находятся файлы проекта">{scope.kind==='local'?'Файлы: Compute':'Файлы: Lyra Client'}</span>
      {owner?.job&&<span className="project-job-status">{taskStatus(owner.job)}</span>}
      {(model||owner?.job?.model)&&<span className="project-working-model" data-active={!!model}><span className="project-working-dot" aria-hidden="true"/>{(model||owner?.job?.model)?.replace(/^rustingstrata::/,'')}</span>}
      {!!(paths.length||owner?.job?.after?.length)&&<CompactPopover label="Рабочие папки и зависимости" width={340} className="compute-workspace-button" button={<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>}>
        {()=> <><p className="secondary">Рабочие папки</p>{paths.map(path=><code className="compute-workspace-path" key={path}>{path}</code>)}{!!owner?.job?.after?.length&&<p className="secondary">Зависимости: {owner.job.after.join(', ')}</p>}</>}
      </CompactPopover>}
    </div></div><div className="project-controls compute-mode-host" ref={modeRef}/>{onFloat&&<button type="button" className="unload lyra-mini-chat-action" aria-label="Открыть мини-чат" title="Открыть чат поверх мониторинга" onClick={onFloat}><svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="3" y="3" width="18" height="18" rx="3"/><rect x="11" y="11" width="7" height="7" rx="1"/></svg></button>}</header>;
}

function TreeStatus({scope,project,chats}:{scope:Scope;project:Project;chats:Chat[]}){
 const owners=chats.map(chat=>({chat,owner:chat.job?chat:project.sessions.find(s=>s.job?.chat_session_id===chat.id)}));
 const sending=useChatState(state=>chats.some(chat=>!!state.chats[chatKey(scope,project.id,chat.id)]?.pending));
 const status=useConnection(state=>{const snap=snapshotFor(state,scope);const tasks=Object.values(snap?.delegations??{});
 const states=owners.map(({chat,owner})=>{const job=owner?.job?.status;if(job==='running'||job==='queued'||tasks.some(task=>task.project_session_id===chat.id||task.project_session_id===owner?.id))return 'busy';if(['failed','blocked','interrupted','context_full','output_limit'].includes(job??'')||(!owner&&snap?.chat_errors?.includes(chat.id)))return 'error';if(job==='completed'||(!owner&&snap?.chat_completed?.includes(chat.id)))return 'done';return '';});
 return states.includes('busy')?'busy':states.includes('error')?'error':states.length&&states.every(value=>value==='done')?'done':'';});
 const value=sending?'busy':status;if(!value)return null;const label=value==='busy'?'В работе или в очереди':value==='error'?'Ошибка или требуется действие':'Успешно завершено';
 return <span className={'project-tree-status compute-tree-status '+(value==='busy'?'project-spinner':value==='error'?'project-tree-error':'project-tree-done')} data-state={value} role="img" aria-label={label} title={label}>{value==='error'?'×':value==='done'?'✓':''}</span>;
}

function TreeIcon({kind}:{kind:'project'|'group'|'chat'}){return <svg className="compute-tree-icon" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" aria-hidden="true">{kind==='project'?<path d="M3 6h7l2 2h9v12H3z"/>:kind==='group'?<><rect x="5" y="5" width="14" height="14" rx="3"/><path d="M9 10h6M9 14h6"/></>:<path d="M4 4h16v13H9l-5 4z"/>}</svg>}
