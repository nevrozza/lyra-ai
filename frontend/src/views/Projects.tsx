import { useQuery } from '@tanstack/react-query';
import { Fragment, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { readScoped } from '../api/read';
import type { Catalog, Chat, Message, Project } from '../api/types';
import { scopeKey, type Scope } from '../api/scope';
import { useConnection, usePairing, useProjectScope } from '../state/connections';
import { keys } from '../state/query';
import { useUi } from '../state/ui';
import { QueryState } from '../components/QueryState';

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
      <ProjectScope key={scope.kind === 'local' ? 'local' : scope.device} scope={scope}/>}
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
  const offline = scope.kind === 'client' && !scope.epoch;
  const selected = useUi(state => state.selections[id]);
  const archived = useUi(state => state.archived[id] ?? false);
  const select = useUi(state => state.select);
  const showArchived = useUi(state => state.showArchived);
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
    <button className="react-chat-row" type="button" key={chat.id}
      aria-pressed={project.id === selectedProjectId && chat.id === selectedChatId}
      onClick={() => select(id, { project: project.id, chat: chat.id })}>
      <span>{chat.name}</span>{chat.job && <small className="secondary">{chat.job.status}</small>}
    </button>;
  const selectedProjectId = project?.id, selectedChatId = chat?.id;
  return <>
    {offline && <p className="project-device-notice secondary" role="status">Клиент не в сети. Сохранённая история доступна для чтения.</p>}
    <QueryState data={catalog.data} pending={catalog.isPending} error={catalog.error}>
      <div className="react-project-grid">
        <aside className="react-project-tree">
          <div className="project-filters">
            <button type="button" aria-pressed={!archived} onClick={() => showArchived(id, false)}>Рабочие</button>
            <button type="button" aria-pressed={archived} onClick={() => showArchived(id, true)}>Архив</button>
          </div>
          {projects.map(project => {
            const { ungrouped, groups } = groupChats(visibleChats(project));
            return <Fragment key={project.id}><h3>{project.name}</h3>
              {ungrouped.map(chat => chatButton(project, chat))}
              {groups.map(([groupId, group]) => <details key={groupId} open>
                <summary>{group.name}</summary>{group.chats.map(chat => chatButton(project, chat))}
              </details>)}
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
  const viewport = useRef<HTMLDivElement>(null);
  const scrollKey = JSON.stringify([scope.kind === 'local' ? 'local' : scope.device, project.id, chat.id]);
  const restored = useRef(false);
  const follow = useRef(chatPositions.get(scrollKey)?.follow ?? true);
  useLayoutEffect(() => {
    const node = viewport.current;
    if (!node || !history.data) return;
    if (!restored.current) {
      restored.current = true;
      const saved = chatPositions.get(scrollKey);
      node.scrollTop = saved && !saved.follow ? saved.top : node.scrollHeight;
    } else if (follow.current) node.scrollTop = node.scrollHeight;
  }, [history.data, scrollKey]);

  return <article className="react-chat">
    <header><span className="secondary">{project.name}{chat.group && ' / ' + chat.group.name}</span><h2>{chat.name}</h2></header>
    <QueryState data={history.data} pending={history.isPending} error={history.error}>
      <div className="react-messages" ref={viewport} onScroll={event => {
        const node = event.currentTarget;
        follow.current = node.scrollHeight - node.clientHeight - node.scrollTop < 36;
        rememberPosition(scrollKey, node.scrollTop, follow.current);
      }}>
        {history.data?.map((message, index) => <HistoryMessage
          key={message.tool?.id ?? `${message.timestamp ?? ''}:${message.role}:${index}`} message={message}/>)}
        {history.data?.length === 0 && <p className="secondary">История пуста.</p>}
      </div>
    </QueryState>
  </article>;
}

function HistoryMessage({ message }: { message: Message }) {
  const [expanded, setExpanded] = useState(false);
  if (message.tool) return <details className="project-tool" onToggle={event => setExpanded(event.currentTarget.open)}>
    <summary>{message.tool.name} {message.tool.target ?? ''} · {message.tool.status}</summary>
    {expanded && <p className="react-message-text">{message.text}</p>}
  </details>;
  return <section className="react-message" data-role={message.role}>
    <span className="secondary">{message.role === 'user' ? 'Вы' : message.role === 'assistant' ? message.model || 'Модель' : message.role}</span>
    {message.thinking && <details className="project-thinking" onToggle={event => setExpanded(event.currentTarget.open)}>
      <summary>Размышления</summary>{expanded && <p className="react-message-text">{message.thinking}</p>}
    </details>}
    {message.text && <p className="react-message-text">{message.text}</p>}
  </section>;
}
