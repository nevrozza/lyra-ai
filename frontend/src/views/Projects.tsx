import { useQuery } from '@tanstack/react-query';
import { Fragment, memo, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { readScoped } from '../api/read';
import type { Catalog, Chat, Message, Project } from '../api/types';
import { chatKey, scopeKey, type Scope } from '../api/scope';
import { useConnection, usePairing, useProjectScope, useWritable } from '../state/connections';
import { keys } from '../state/query';
import { useUi } from '../state/ui';
import { QueryState } from '../components/QueryState';
import { ChatComposer, LiveChat } from './ChatComposer';
import { ProjectActions, ProjectChatActions, ProjectGroupActions } from './ProjectActions';
import { useChatState } from '../state/chat';
import { useShallow } from 'zustand/react/shallow';
import { Markdown } from '../components/Markdown';
import { TaskDetails, taskStatus } from './TaskDetails';
import { snapshotFor } from '../state/connections';
import { SavedTool } from '../components/ToolDetails';

export function Projects() {
  const pairing = usePairing();
  const device = useUi(state => state.device);
  const chooseDevice = useUi(state => state.chooseDevice);
  const scope = useProjectScope();
  const availableDevice = pairing.data?.device_id;
  return <section className="panel react-projects">
    <header className="panel-header"><h2>Проекты</h2>
      <select aria-label="Устройство проектов" value={device ?? 'local'}
        onChange={event => chooseDevice(event.target.value === 'local' ? null : event.target.value)}>
        <option value="local">Этот компьютер</option>
        {availableDevice && <option value={availableDevice}>{pairing.data?.device_name || 'Lyra Client'}</option>}
        {device && device !== availableDevice && <option value={device}>Прежний клиент · недоступен</option>}
      </select>
    </header>
    {!scope ? <div className="panel-body secondary">Клиент недоступен или сопряжение изменилось.</div> :
      <ProjectScope key={JSON.stringify(scopeKey(scope))} scope={scope}/>}
  </section>;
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

function ProjectScope({ scope }: { scope: Scope }) {
  const id = scope.kind === 'local' ? 'local' : scope.device;
  const online = useConnection(state => state.online);
  const writable = useWritable(scope);
  const errors = useConnection(state => snapshotFor(state,scope)?.chat_errors);
  const completed = useConnection(state => snapshotFor(state,scope)?.chat_completed);
  const offline = scope.kind === 'client' && !scope.epoch;
  const selected = useUi(state => state.selections[id]);
  const archived = useUi(state => state.archived[id] ?? false);
  const select = useUi(state => state.select);
  const showArchived = useUi(state => state.showArchived);
  const collapsed = useUi(state => state.collapsedProjects[id]);
  const toggleProject = useUi(state => state.toggleProject);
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

  const chatButton = (project: Project, chat: Chat) =>
    <div key={chat.id} className="react-chat-entry">
      <button className="react-chat-row" type="button"
        aria-pressed={project.id === selectedProjectId && chat.id === selectedChatId}
        onClick={() => select(id, { project: project.id, chat: chat.id })}>
        <span title={chat.name}>{chat.name}</span>{chat.job ? <small className="secondary">{taskStatus(chat.job)}</small> : errors?.includes(chat.id) ? <small className="secondary">Ошибка</small> : completed?.includes(chat.id) ? <small className="secondary">Готово</small> : null}
      </button>
      <ProjectChatActions scope={scope} project={project} chat={chat} writable={writable}/>
    </div>;
  const selectedProjectId = project?.id, selectedChatId = chat?.id;
  return <>
    {offline && <p className="project-device-notice secondary" role="status">Клиент не в сети. Сохранённая история доступна для чтения.</p>}
    <QueryState data={catalog.data} pending={catalog.isPending} error={catalog.error}>
      <div className="react-project-grid">
        <aside className="react-project-tree" aria-label="Проекты и чаты">
          {scope.kind === 'local' && !archived && <ProjectActions scope={scope} writable={writable}/>}
          <div className="project-filters">
            <button type="button" aria-pressed={!archived} onClick={() => showArchived(id, false)}>Рабочие</button>
            <button type="button" aria-pressed={archived} onClick={() => showArchived(id, true)}>Архив</button>
          </div>
          {projects.map(project => {
            const { ungrouped, groups } = groupChats(visibleChats(project));
            const isCollapsed = collapsed?.includes(project.id) ?? false;
            return <Fragment key={project.id}><div className="react-project-heading"><button className="react-project-toggle" type="button" aria-expanded={!isCollapsed} onClick={()=>toggleProject(id,project.id)}><span aria-hidden="true">{isCollapsed?'▸':'▾'}</span><span>{project.name}</span></button>
              <ProjectActions scope={scope} project={project} writable={writable} archiveView={archived}/></div>
              {!isCollapsed&&ungrouped.map(chat => chatButton(project, chat))}
              {!isCollapsed&&groups.map(([groupId, group]) => <div className="compute-group" key={groupId}>
                <details open><summary title={group.name}>{group.name}</summary><div className="compute-group-chats">{group.chats.map(chat => chatButton(project, chat))}</div></details>
                <div className="compute-group-actions"><ProjectGroupActions scope={scope} project={project} group={{ id: groupId, name: group.name }} writable={writable} archiveView={archived}/></div>
              </div>)}
            </Fragment>;
          })}
          {!projects.length && <p className="secondary">Нет проектов.</p>}
        </aside>
        {project && chat ? <History key={JSON.stringify([...scopeKey(scope), project.id, chat.id])} scope={scope} project={project} chat={chat}/> :
          <div className="react-chat"><p className="secondary">Выберите чат.</p></div>}
      </div>
    </QueryState>
  </>;
}

// Small in-memory UI preference cache, independent from message data.
const chatPositions = new Map<string, { top: number; follow: boolean }>();
function rememberPosition(key: string, top: number, follow: boolean) {
  chatPositions.delete(key);
  chatPositions.set(key, { top, follow });
  if (chatPositions.size > 100) chatPositions.delete(chatPositions.keys().next().value!);
}

function History({ scope, project, chat }: { scope: Scope; project: Project; chat: Chat }) {
  const online = useConnection(state => state.online);
  const history = useQuery({
    queryKey: keys.history(scope, project.id, chat.id),
    queryFn: ({ signal }) => readScoped<Message[]>(scope, `/projects/${project.id}/sessions/${chat.id}`, signal),
    enabled: scope.kind === 'client' || online,
    refetchInterval: scope.kind === 'client' && !scope.epoch ? 3_000 : false,
    gcTime: 120_000,
  });
  const key = chatKey(scope,project.id,chat.id);
  const ui = useChatState(useShallow(state=>({pending:state.chats[key]?.pending,started:state.chats[key]?.started})));
  const owner = chat.job ? chat : project.sessions.find(item => item.job?.chat_session_id === chat.id);
  const viewport = useRef<HTMLDivElement>(null);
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
  }, [history.data, ui.pending, scrollKey]);

  return <article className="react-chat">
    <header><span className="secondary">{project.name}{chat.group && ' / ' + chat.group.name}</span><h2>{chat.name}</h2></header>
    {owner?.job && <TaskDetails job={owner.job}/>}
    <div className="compute-reading-wrap"><QueryState data={history.data} pending={history.isPending} error={history.error}>
      <div className="react-messages" ref={viewport} onScroll={event => {
        const node = event.currentTarget;
        follow.current = node.scrollHeight - node.clientHeight - node.scrollTop < 36;
        setFollowing(follow.current);
        rememberPosition(scrollKey, node.scrollTop, follow.current);
      }}>
        {history.data?.map((message, index) => <HistoryMessage
          key={message.tool?.id ?? `${message.timestamp ?? ''}:${message.role}:${index}`} message={message}/>)}
        {ui.pending && !history.data?.some(message => message.request_id === ui.pending?.request_id) &&
          <HistoryMessage message={{ role: 'user', text: ui.pending.prompt, model: ui.pending.model, timestamp: ui.started }}/>}
        {history.data?.length === 0 && !ui.pending && <p className="secondary">История пуста.</p>}
        <LiveChat scope={scope} chat={chat} owner={owner} onUpdate={() => {
          if (follow.current && viewport.current) viewport.current.scrollTop = viewport.current.scrollHeight;
        }}/>
      </div>
    </QueryState>{!following&&<button type="button" className="unload project-scroll-bottom" aria-label="К последним сообщениям" title="К последним сообщениям" onClick={()=>{follow.current=true;setFollowing(true);if(viewport.current)viewport.current.scrollTop=viewport.current.scrollHeight;}}>↓</button>}</div>
    <ChatComposer scope={scope} project={project} chat={chat} owner={owner}/>
  </article>;
}

const HistoryMessage = memo(function HistoryMessage({ message }: { message: Message }) {
  const [expanded, setExpanded] = useState(false);
  if (message.tool) return <SavedTool tool={message.tool} text={message.text}/>;
  const author=message.role==='user'?(message.origin==='orchestrator'?'Оркестратор':message.origin==='lyra'?'Lyra':'Вы'):
    message.role==='assistant'?message.model||'Модель':message.role;
  return <section className="react-message" data-role={message.role} data-origin={message.origin}>
    <span className="secondary">{author}{message.timestamp!=null&&' · '+new Date(message.timestamp).toLocaleTimeString('ru-RU',{hour:'2-digit',minute:'2-digit'})}</span>
    {message.thinking && <details className="project-thinking" onToggle={event => setExpanded(event.currentTarget.open)}>
      <summary>Размышления</summary>{expanded && <p className="react-message-text">{message.thinking}</p>}
    </details>}
    {message.text && <Markdown source={message.text}/>}
    {message.usage && <p className="secondary">{message.usage.input_tokens ?? '—'} вход · {message.usage.output_tokens ?? '—'} выход</p>}
  </section>;
});
