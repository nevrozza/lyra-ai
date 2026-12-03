import { useState, useEffect, useRef, useId, type ReactNode, type FormEvent } from 'react';
import type { Chat, Project } from '../api/types';
import type { Scope, ProjectWrite } from '../api/scope';
import { useProjectMutation } from '../state/project-mutation';
import { useUi } from '../state/ui';
import { useModelCatalog } from '../state/metrics';
import { ModelSelect } from '../components/ModelSelect';
import { useQuery } from '@tanstack/react-query';
import { ApiError, readScoped } from '../api/read';
import { keys } from '../state/query';
import { Markdown } from '../components/Markdown';

type Group = { id: number; name: string };
type Action = ReturnType<typeof useProjectMutation>;
function selectChat(scope: Scope, project: number, chat: number) {
  const owner = scope.kind === 'local' ? null : scope.device;
  if (useUi.getState().device === owner) useUi.getState().select(owner ?? 'local', { project, chat });
}
export function Dialog({ title, busy, onClose, children, className='' }: { title: string; busy: boolean; onClose(): void; children: ReactNode; className?:string }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => { ref.current?.showModal(); }, []);
  return <dialog className={'react-editor '+className} aria-label={title} ref={ref} onCancel={event => { event.preventDefault(); if (!busy) onClose(); }}>
    <header className="compute-dialog-header"><h2>{title}</h2><button className="compute-more" type="button" disabled={busy} aria-label="Закрыть" onClick={onClose}>×</button></header><div className="react-editor-body">{children}</div>
  </dialog>;
}
function Menu({ children }: { children: ReactNode }) {
  const id=useId();
  const menu=useRef<HTMLDivElement>(null);
  return <div className="react-project-action">
    <button type="button" className="compute-more" aria-label="Действия" title="Действия" popoverTarget={id}
      onClick={event=>{const box=event.currentTarget.getBoundingClientRect();const el=menu.current;if(el){el.style.left=Math.max(8,Math.min(box.right-200,innerWidth-208))+'px';el.style.top=Math.min(box.bottom+4,Math.max(8,innerHeight-280))+'px';}}}>⋯</button>
    <div id={id} ref={menu} popover="auto" className="react-project-action-menu" onClick={event=>{if((event.target as HTMLElement).closest('button:not(:disabled)'))menu.current?.hidePopover();}}>{children}</div>
  </div>;
}
function ErrorText({ action }: { action: Action }) {
  return action.error ? <p className="settings-feedback" data-error="true" role="alert">{action.error}</p> : null;
}
function EditorFooter({ action, valid, onClose }: { action: Action; valid: boolean; onClose(): void }) {
  return <footer><button type="button" className="unload" disabled={action.pending} onClick={onClose}>Отмена</button>
    <button type="submit" disabled={action.pending || !valid}>Сохранить</button></footer>;
}
type Props = { scope: Scope; project?: Project; writable: boolean; archiveView?: boolean };
export function ProjectActions({ scope, project, writable, archiveView = false }: Props) {
  const [editor, setEditor] = useState<'project' | 'chat' | 'task' | 'group'>();
  const action = useProjectMutation(scope);
  const disabled = !writable || action.pending;
  async function archive() {
    if (!project || scope.kind !== 'local' || !window.confirm(project.archived ? 'Восстановить проект?' : 'Архивировать проект?')) return;
    await action.perform('/projects/archive', { project_id: project.id, archived: !project.archived });
  }
  return <>
    {!project ? <button type="button" className="unload project-new" disabled={disabled} onClick={() => setEditor('project')}>＋ Новый проект</button> :
      <Menu>
        {!project.archived && !archiveView && <>
          <button type="button" disabled={disabled} onClick={() => setEditor('chat')}>Новый чат</button>
          <button type="button" disabled={disabled} onClick={() => setEditor('group')}>Новая группа</button>
          <button type="button" disabled={disabled} onClick={() => setEditor('task')}>Новая задача</button>
          {scope.kind === 'local' && <button type="button" disabled={disabled} onClick={() => setEditor('project')}>Настройки проекта</button>}
        </>}
        {scope.kind === 'local' && (!archiveView || project.archived) && <button type="button" disabled={disabled} onClick={() => void archive()}>{project.archived ? 'Восстановить' : 'Архивировать'}</button>}
        {archiveView && project.sessions.some(chat => chat.archived) && !project.archived && <>
          <button type="button" disabled={disabled} onClick={() => void action.perform('/projects/archive/restore-chats', { project_id: project.id })}>Восстановить все чаты</button>
          <button type="button" disabled={disabled} onClick={() => {
            if (window.confirm('Удалить все архивные чаты этого проекта навсегда?'))
              void action.perform('/projects/archive/delete', { project_id: project.id, archived_chats_only: true });
          }}>Удалить архивные чаты</button>
        </>}
        {scope.kind === 'local' && project.archived && <button type="button" disabled={disabled} onClick={() => {
          if (window.confirm('Удалить архивный проект и его историю навсегда?'))
            void action.perform('/projects/archive/delete', { project_id: project.id });
        }}>Удалить проект</button>}
        <ErrorText action={action}/>
      </Menu>}
    {editor === 'project' && <ProjectEditor scope={scope} project={project} close={() => setEditor(undefined)}/>}
    {project && (editor === 'chat' || editor === 'group') && <ChatEditor scope={scope} project={project} createGroup={editor === 'group'} close={() => setEditor(undefined)}/>}
    {project && editor === 'task' && <TaskEditor scope={scope} project={project} close={() => setEditor(undefined)}/>}
  </>;
}
export function ProjectChatActions({ scope, project, chat, writable }: { scope: Scope; project: Project; chat: Chat; writable: boolean }) {
  const [editing, setEditing] = useState(false);
  const action = useProjectMutation(scope);
  const disabled = !writable || action.pending || Boolean(project.archived);
  async function change(path: ProjectWrite, body: unknown, confirm: string) {
    if (window.confirm(confirm)) await action.perform(path, body);
  }
  const target = { project_id: project.id, project_session_id: chat.id };
  return <>
    <Menu>
      {!chat.archived && <button type="button" disabled={disabled} onClick={() => setEditing(true)}>Переименовать</button>}
      <button type="button" disabled={disabled} onClick={() => void change('/projects/archive', { ...target, archived: !chat.archived }, chat.archived ? 'Восстановить чат?' : 'Архивировать чат?')}>{chat.archived ? 'Восстановить' : 'Архивировать'}</button>
      {chat.archived && <button type="button" disabled={disabled} onClick={() => void change('/projects/archive/delete', target, 'Удалить архивный чат и его историю без возможности восстановления?')}>Удалить</button>}
      <ErrorText action={action}/>
    </Menu>
    {editing && <ChatEditor scope={scope} project={project} chat={chat} close={() => setEditing(false)}/>}
  </>;
}
export function ProjectGroupActions({ scope, project, group, writable, archiveView }: { scope: Scope; project: Project; group: Group; writable: boolean; archiveView: boolean }) {
  const [editor, setEditor] = useState<'chat' | 'task' | 'rename' | 'context'>();
  const action = useProjectMutation(scope);
  const disabled = !writable || action.pending || Boolean(project.archived);
  return <>
    <Menu>
      <button type="button" disabled={scope.kind === 'client' && !scope.epoch} onClick={() => setEditor('context')}>Общий контекст</button>
      {!archiveView && !project.archived && <>
        <button type="button" disabled={disabled} onClick={() => setEditor('chat')}>Новый чат</button>
        <button type="button" disabled={disabled} onClick={() => setEditor('task')}>Новая задача</button>
        <button type="button" disabled={disabled} onClick={() => setEditor('rename')}>Настройки группы</button>
      </>}
      {!project.archived && <button type="button" disabled={disabled} onClick={() => {
        if (window.confirm(archiveView ? 'Восстановить группу?' : 'Архивировать группу?'))
          void action.perform('/projects/archive', { project_id: project.id, group_id: group.id, archived: !archiveView });
      }}>{archiveView ? 'Восстановить' : 'Архивировать'}</button>}
      {archiveView && <button type="button" disabled={!writable || action.pending} onClick={() => {
        if (window.confirm('Удалить архивную группу навсегда?'))
          void action.perform('/projects/archive/delete', { project_id: project.id, group_id: group.id });
      }}>Удалить архивную группу</button>}
      <ErrorText action={action}/>
    </Menu>
    {editor === 'chat' && <ChatEditor scope={scope} project={project} group={group} close={() => setEditor(undefined)}/>}
    {editor === 'task' && <TaskEditor scope={scope} project={project} group={group} close={() => setEditor(undefined)}/>}
    {editor === 'rename' && <GroupEditor scope={scope} project={project} group={group} close={() => setEditor(undefined)}/>}
    {editor === 'context' && <GroupContext scope={scope} project={project} group={group} writable={writable && !archiveView && !project.archived} close={() => setEditor(undefined)}/>}
  </>;
}
function ProjectEditor({ scope, project, close }: { scope: Scope; project?: Project; close(): void }) {
  const [name, setName] = useState(project?.name ?? '');
  const [folders, setFolders] = useState(project?.folders ?? []);
  const action = useProjectMutation(scope);
  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!name.trim()) return;
    const saved = await action.perform<Project>('/projects', { id: project?.id, name: name.trim(), folders });
    if (saved) close();
  }
  async function pick() {
    const folder = await action.perform<string | null>('/projects/pick-folder', null);
    if (folder) setFolders(previous => previous.includes(folder) ? previous : [...previous, folder]);
  }
  return <Dialog title={project ? 'Настройки проекта' : 'Новый проект'} busy={action.pending} onClose={close}>
    <form onSubmit={event => void submit(event)}>
      <label>Название<input type="text" value={name} onChange={event => setName(event.target.value)}/></label>
      <div>{folders.map(folder => <div key={folder} className="react-composer-actions"><code>{folder}</code>
        <button type="button" className="unload" disabled={action.pending} onClick={() => setFolders(previous => previous.filter(path => path !== folder))}>Убрать</button></div>)}</div>
      <button type="button" className="unload" disabled={action.pending} onClick={() => void pick()}>Выбрать папку…</button>
      <ErrorText action={action}/><EditorFooter action={action} valid={Boolean(name.trim())} onClose={close}/>
    </form>
  </Dialog>;
}
function ChatEditor({ scope, project, chat, group, createGroup, close }: {
  scope: Scope; project: Project; chat?: Chat; group?: Group; createGroup?: boolean; close(): void;
}) {
  const [name, setName] = useState(chat?.name ?? '');
  const [groupName, setGroupName] = useState('');
  const [brief, setBrief] = useState('');
  const [mode, setMode] = useState<'chat' | 'work'>('work');
  const action = useProjectMutation(scope);
  const valid = Boolean(name.trim() && (!createGroup || groupName.trim()));
  async function submit(event: FormEvent) {
    event.preventDefault(); if (!valid) return;
    const result = await action.perform<Chat>(chat ? '/projects/sessions/settings' : '/projects/sessions', {
      project_id: project.id, name: name.trim(),
      ...(chat ? { project_session_id: chat.id } : {
        mode, ...(group ? { group_id: group.id } : {}),
        ...(createGroup ? { group_name: groupName.trim(), group_brief: brief } : {}),
      }),
    });
    if (result) { selectChat(scope, project.id, result.id); close(); }
  }
  return <Dialog title={chat ? 'Настройки чата' : createGroup ? 'Новая группа' : 'Новый чат'} busy={action.pending} onClose={close}>
    <form onSubmit={event => void submit(event)}>
      {createGroup && <><label>Название группы<input type="text" value={groupName} onChange={event => setGroupName(event.target.value)}/></label>
        <label>Общая цель<textarea value={brief} onChange={event => setBrief(event.target.value)}/></label></>}
      <label>Название чата<input type="text" value={name} onChange={event => setName(event.target.value)}/></label>
      {!chat && <label>Режим<select value={mode} onChange={event => setMode(event.target.value === 'chat' ? 'chat' : 'work')}><option value="work">Work</option><option value="chat">Chat</option></select></label>}
      <ErrorText action={action}/><EditorFooter action={action} valid={valid} onClose={close}/>
    </form>
  </Dialog>;
}
function GroupEditor({ scope, project, group, close }: { scope: Scope; project: Project; group: Group; close(): void }) {
  const [name, setName] = useState(group.name);
  const action = useProjectMutation(scope);
  return <Dialog title="Настройки группы" busy={action.pending} onClose={close}>
    <form onSubmit={async event => { event.preventDefault(); if (name.trim() && await action.perform('/projects/groups/settings', { project_id: project.id, group_id: group.id, name: name.trim() })) close(); }}>
      <label>Название<input type="text" value={name} onChange={event => setName(event.target.value)}/></label>
      <ErrorText action={action}/><EditorFooter action={action} valid={Boolean(name.trim())} onClose={close}/>
    </form>
  </Dialog>;
}
function TaskEditor({ scope, project, group, close }: { scope: Scope; project: Project; group?: Group; close(): void }) {
  const metrics = useModelCatalog();
  const [name, setName] = useState('');
  const [prompt, setPrompt] = useState('');
  const [selected, setModel] = useState('');
  const [parallel, setParallel] = useState(false);
  const batch = useRef<{ id: string; body: string } | null>(null);
  const action = useProjectMutation(scope);
  const models = metrics.data?.inference_models ?? [];
  const model = selected || models[0] || '';
  const valid = Boolean(name.trim() && prompt.trim() && models.includes(model));
  async function submit(event: FormEvent) {
    event.preventDefault(); if (!valid) return;
    const body = { project_id: project.id, ...(group ? { group_id: group.id } : {}), tasks: [{ name: name.trim(), prompt, model, parallel }] };
    const signature = JSON.stringify(body);
    if (batch.current && batch.current.body !== signature && !window.confirm('Проверь очередь перед созданием новой задачи. Продолжить?')) return;
    if (batch.current?.body !== signature) batch.current = { id: crypto.randomUUID(), body: signature };
    const tasks = await action.perform<{ project_session_id: number }[]>('/projects/tasks', { ...body, batch_id: batch.current.id });
    if (tasks?.[0]) { selectChat(scope, project.id, tasks[0].project_session_id); close(); }
  }
  return <Dialog title="Новая задача" busy={action.pending} onClose={close}>
    <form onSubmit={event => void submit(event)}>
      <label>Название<input type="text" value={name} onChange={event => setName(event.target.value)}/></label>
      <label>Задача<textarea value={prompt} onChange={event => setPrompt(event.target.value)}/></label>
      <ModelSelect models={models} labels={metrics.data?.inference_model_labels} value={model} onChange={setModel}/>
      <label><span><input type="checkbox" checked={parallel} onChange={event => setParallel(event.target.checked)}/> Параллельное выполнение</span></label>
      <ErrorText action={action}/><EditorFooter action={action} valid={valid} onClose={close}/>
    </form>
  </Dialog>;
}

interface GroupDocument {
  name: string;
  brief: string;
  brief_revision: number;
  markdown: string;
  editable: boolean;
}
function GroupContext({ scope, project, group, writable, close }: {
  scope: Scope; project: Project; group: Group; writable: boolean; close(): void;
}) {
  const key = keys.group(scope, project.id, group.id);
  const doc = useQuery({
    queryKey: key,
    queryFn: ({ signal }) => readScoped<GroupDocument>(scope, `/projects/${project.id}/groups/${group.id}/context`, signal),
    staleTime: 0,
  });
  const action = useProjectMutation(scope);
  const [draft, setDraft] = useState<{ brief: string; base: string; revision: number }>();
  const changed = draft != null && draft.brief !== draft.base;
  const conflict = changed && doc.data != null && draft.revision !== doc.data.brief_revision;
  const value = draft?.brief ?? doc.data?.brief ?? '';
  const denied = doc.error instanceof ApiError && [401, 403, 409].includes(doc.error.status);
  const editable = writable && !denied && doc.data?.editable && !action.pending;
  function dismiss() {
    if (!changed || window.confirm('Закрыть без сохранения общей цели?')) close();
  }
  async function save(event: FormEvent) {
    event.preventDefault();
    if (!draft || !changed || conflict || !editable) return;
    const updated = await action.perform<GroupDocument>('/projects/groups/context', {
      project_id: project.id, group_id: group.id, brief: draft.brief, brief_revision: draft.revision,
    });
    if (updated) {
      // Invalidation reads the authoritative revision from the same scope.
      setDraft(undefined);
    }
  }
  async function reload() {
    if (changed && !window.confirm('Сбросить черновик общей цели?')) return;
    setDraft(undefined); await doc.refetch();
  }
  function download() {
    if (!doc.data) return;
    const url = URL.createObjectURL(new Blob([doc.data.markdown], { type: 'text/markdown;charset=utf-8' }));
    const anchor = document.createElement('a'); anchor.href = url; anchor.download = 'CONTEXT.md'; anchor.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
  return <Dialog title={group.name + ' · CONTEXT.md'} busy={action.pending} onClose={dismiss}>
    {doc.isPending && <p className="secondary">Загружаем контекст…</p>}
    {doc.error && <p className="settings-feedback" data-error="true">{doc.error.message}</p>}
    {doc.data && !denied && <form onSubmit={event => void save(event)}>
      <label>Общая цель<textarea readOnly={!editable} value={value} onChange={event => {
        const brief = event.target.value;
        setDraft(current => ({ brief, base: current?.base ?? doc.data!.brief, revision: current?.revision ?? doc.data!.brief_revision }));
      }}/></label>
      {conflict && <p className="settings-feedback" data-error="true">Общая цель изменилась в другом окне. Скопируй черновик и обнови контекст.</p>}
      <Markdown source={doc.data.markdown}/>
      <footer>
        <button type="button" className="unload" disabled={action.pending} onClick={() => void reload()}>Обновить</button>
        <button type="button" className="unload" onClick={download}>Скачать MD</button>
        <button type="submit" disabled={!editable || !changed || Boolean(conflict)}>Сохранить</button>
      </footer>
    </form>}
    <ErrorText action={action}/><button type="button" className="unload" disabled={action.pending} onClick={dismiss}>Закрыть</button>
  </Dialog>;
}
