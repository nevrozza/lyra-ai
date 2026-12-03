import { useState, useEffect, useRef, useId, type ReactNode, type FormEvent } from 'react';
import type { Chat, Project } from '../api/types';
import { chatKey, type Scope, type ProjectWrite } from '../api/scope';
import { useChatState } from '../state/chat';
import { snapshotFor,useConnection } from '../state/connections';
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
  useEffect(() => { const dialog=ref.current; if(!dialog)return; if(!dialog.open)dialog.showModal(); return()=>{if(dialog.open)dialog.close();}; }, []);
  return <dialog className={'react-editor '+className} aria-label={title} ref={ref} onCancel={event => { event.preventDefault(); if (!busy) onClose(); }}>
    <header className="compute-dialog-header"><h2>{title}</h2><button className="compute-more" type="button" disabled={busy} aria-label="Закрыть" onClick={onClose}>×</button></header><div className="react-editor-body">{children}</div>
  </dialog>;
}
function Menu({ children,name,onAdd,disabled=false }: { children: ReactNode;name:string;onAdd?:()=>void;disabled?:boolean }) {
  const id=useId();
  const menu=useRef<HTMLDivElement>(null);
  useEffect(()=>{
    const close=()=>{if(menu.current?.matches(':popover-open'))menu.current.hidePopover();};
    window.addEventListener('resize',close);document.addEventListener('scroll',close,true);
    return()=>{close();window.removeEventListener('resize',close);document.removeEventListener('scroll',close,true);};
  },[]);
  return <div className="react-project-action">
    {onAdd&&<button type="button" className="project-entry-add compute-more" title="Новый чат" aria-label={'Новый чат: '+name} disabled={disabled} onClick={onAdd}>+</button>}
    <button type="button" className="project-entry-more compute-more" aria-label="Действия" title={'Действия: '+name} aria-haspopup="true" aria-controls={id} popoverTarget={id}
      onClick={event=>{const el=menu.current;if(!el)return;const rect=event.currentTarget.getBoundingClientRect();requestAnimationFrame(()=>{if(!el.matches(':popover-open'))return;el.style.left=Math.max(8,Math.min(rect.right-el.offsetWidth,innerWidth-el.offsetWidth-8))+'px';el.style.top=Math.max(8,Math.min(rect.bottom+4,innerHeight-el.offsetHeight-8))+'px';el.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus({preventScroll:true});});}}>⋯</button>
    <div id={id} ref={menu} popover="auto" className="project-action-menu react-project-action-menu" onClick={event=>{if((event.target as HTMLElement).closest('button:not(:disabled)'))menu.current?.hidePopover();}}>{children}</div>
  </div>;
}
function useMembersBusy(scope:Scope,project:Project|undefined,members:Chat[]){
  const ids=new Set(members.flatMap(member=>[member.id,...project?.sessions.filter(s=>s.job?.chat_session_id===member.id||member.job?.chat_session_id===s.id).map(s=>s.id)??[]]));
  const queued=project?.sessions.some(member=>ids.has(member.id)&&['queued','running'].includes(member.job?.status??''));
  const running=useConnection(state=>Object.values(snapshotFor(state,scope)?.delegations??{}).some(task=>task.project_session_id!=null&&ids.has(task.project_session_id)));
  const sending=useChatState(state=>!!project&&[...ids].some(id=>Boolean(state.chats[chatKey(scope,project.id,id)]?.pending)));
  return Boolean(queued||running||sending);
}
function ErrorText({ action }: { action: Action }) {
  return action.error ? <p className="settings-feedback" data-error="true" role="alert">{action.error}</p> : null;
}
function EditorFooter({ action, valid, onClose,label='Сохранить' }: { action: Action; valid: boolean; onClose(): void;label?:string }) {
  return <footer className="project-controls project-dialog-actions"><button type="button" className="unload" disabled={action.pending} onClick={onClose}>Отмена</button>
    <button type="submit" disabled={action.pending || !valid}>{label}</button></footer>;
}
type Props = { scope: Scope; project?: Project; writable: boolean; archiveView?: boolean };
export function ProjectActions({ scope, project, writable, archiveView = false }: Props) {
  const [editor, setEditor] = useState<'project' | 'chat' | 'task' | 'group'>();
  const action = useProjectMutation(scope);
  const disabled = !writable || action.pending;
  const busy=useMembersBusy(scope,project,project?.sessions.filter(s=>!archiveView||project.archived||s.archived)??[]);
  async function archive() {
    if (!project || scope.kind !== 'local' || !window.confirm(project.archived ? 'Восстановить проект?' : 'Архивировать проект?')) return;
    await action.perform('/projects/archive', { project_id: project.id, archived: !project.archived });
  }
  return <>
    {!project ? <button type="button" className="unload project-new" disabled={disabled} onClick={() => setEditor('project')}>＋ Новый проект</button> :
      <Menu name={project.name} disabled={disabled} onAdd={!project.archived&&!archiveView?()=>setEditor('chat'):undefined}>
        {!project.archived && !archiveView && <>
          <button type="button" disabled={disabled} onClick={() => setEditor('chat')}>Новый чат</button>
          <button type="button" disabled={disabled} onClick={() => setEditor('group')}>Новая группа</button>
          <button type="button" disabled={disabled} onClick={() => setEditor('task')}>Новая задача</button>
          {scope.kind === 'local' && <button type="button" disabled={disabled} onClick={() => setEditor('project')}>Настройки проекта</button>}
        </>}
        {scope.kind === 'local' && (!archiveView || project.archived) && <button type="button" disabled={disabled||(!project.archived&&busy)} onClick={() => void archive()}>{project.archived ? 'Восстановить' : 'Архивировать'}</button>}
        {archiveView && project.sessions.some(chat => chat.archived) && !project.archived && <>
          <button type="button" disabled={disabled} onClick={() => void action.perform('/projects/archive/restore-chats', { project_id: project.id })}>Восстановить все чаты</button>
          <button type="button" className="project-delete-action" disabled={disabled||busy} onClick={() => {
            if (window.confirm('Удалить все архивные чаты этого проекта навсегда?'))
              void action.perform('/projects/archive/delete', { project_id: project.id, archived_chats_only: true });
          }}>Удалить архивные чаты</button>
        </>}
        {scope.kind === 'local' && project.archived && <button type="button" className="project-delete-action" disabled={disabled||busy} onClick={() => {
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
  const busy=useMembersBusy(scope,project,[chat]);
  return <>
    <Menu name={chat.name}>
      {!chat.archived && <button type="button" disabled={disabled||busy} onClick={() => setEditing(true)}>Настройки чата</button>}
      <button type="button" disabled={disabled||(!chat.archived&&busy)} onClick={() => void change('/projects/archive', { ...target, archived: !chat.archived }, chat.archived ? 'Восстановить чат?' : 'Архивировать чат?')}>{chat.archived ? 'Восстановить' : 'Архивировать'}</button>
      {chat.archived && <button type="button" className="project-delete-action" disabled={disabled||busy} onClick={() => void change('/projects/archive/delete', target, 'Удалить архивный чат и его историю без возможности восстановления?')}>Удалить</button>}
      <ErrorText action={action}/>
    </Menu>
    {editing && <ChatEditor scope={scope} project={project} chat={chat} close={() => setEditing(false)}/>}
  </>;
}
export function ProjectGroupActions({ scope, project, group, writable, archiveView }: { scope: Scope; project: Project; group: Group; writable: boolean; archiveView: boolean }) {
  const [editor, setEditor] = useState<'chat' | 'task' | 'rename' | 'context'>();
  const action = useProjectMutation(scope);
  const disabled = !writable || action.pending || Boolean(project.archived);
  const busy=useMembersBusy(scope,project,project.sessions.filter(s=>s.group?.id===group.id));
  return <>
    <Menu name={group.name} disabled={disabled} onAdd={!archiveView&&!project.archived?()=>setEditor('chat'):undefined}>
      <button type="button" disabled={scope.kind === 'client' && !scope.epoch} onClick={() => setEditor('context')}>Общий контекст</button>
      {!archiveView && !project.archived && <>
        <button type="button" disabled={disabled} onClick={() => setEditor('chat')}>Новый чат</button>
        <button type="button" disabled={disabled} onClick={() => setEditor('task')}>Новая задача</button>
        <button type="button" disabled={disabled} onClick={() => setEditor('rename')}>Настройки группы</button>
      </>}
      {!project.archived && <button type="button" disabled={disabled||(!archiveView&&busy)} onClick={() => {
        if (window.confirm(archiveView ? 'Восстановить группу?' : 'Архивировать группу?'))
          void action.perform('/projects/archive', { project_id: project.id, group_id: group.id, archived: !archiveView });
      }}>{archiveView ? 'Восстановить' : 'Архивировать'}</button>}
      {archiveView && <button type="button" className="project-delete-action" disabled={!writable || action.pending||busy} onClick={() => {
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
  return <Dialog title={project ? 'Настройки проекта' : 'Новый проект'} className="project-dialog" busy={action.pending} onClose={close}>
    <form className="project-form" onSubmit={event => void submit(event)}>
      <label>Название<input type="text" autoFocus required maxLength={120} value={name} onChange={event => setName(event.target.value)}/></label>
      <div className="project-folder-settings"><span>Рабочие папки</span><button type="button" className="unload" disabled={action.pending} onClick={() => void pick()}>Выбрать папку</button></div>
      {!folders.length&&<p className="secondary">Папку можно добавить позже. Первый чат сможет создавать файлы и папки во внутренней рабочей папке проекта.</p>}
      <ul className="compute-folder-list" aria-label="Рабочие папки">{folders.map(folder=><li key={folder}><code>{folder}</code><button type="button" className="unload" aria-label={'Убрать папку '+folder} disabled={action.pending} onClick={()=>setFolders(previous=>previous.filter(path=>path!==folder))}>Убрать</button></li>)}</ul>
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
  return <Dialog title={chat ? 'Настройки чата' : createGroup ? 'Новая группа' : 'Новый чат'} className="project-dialog" busy={action.pending} onClose={close}>
    <form className="project-form" onSubmit={event => void submit(event)}>
      <p className="project-dialog-target secondary">{project.name}{group?' / '+group.name:''}</p>
      {createGroup && <><label>Название группы<input type="text" autoFocus required maxLength={120} value={groupName} onChange={event => setGroupName(event.target.value)}/></label>
        <label>Общая цель<textarea rows={5} maxLength={8000} value={brief} onChange={event => setBrief(event.target.value)}/></label></>}
      <label>Название чата<input type="text" autoFocus={!createGroup} required maxLength={120} value={name} onChange={event => setName(event.target.value)}/></label>
      {!chat && <label>Режим<select value={mode} onChange={event => setMode(event.target.value === 'chat' ? 'chat' : 'work')}><option value="work">Work</option><option value="chat">Chat</option></select></label>}
      <ErrorText action={action}/><EditorFooter action={action} valid={valid} onClose={close} label={chat?'Сохранить':createGroup?'Создать группу':'Создать чат'}/>
    </form>
  </Dialog>;
}
function GroupEditor({ scope, project, group, close }: { scope: Scope; project: Project; group: Group; close(): void }) {
  const [name, setName] = useState(group.name);
  const action = useProjectMutation(scope);
  return <Dialog title="Настройки группы" className="project-dialog" busy={action.pending} onClose={close}>
    <form className="project-form" onSubmit={async event => { event.preventDefault(); if (name.trim() && await action.perform('/projects/groups/settings', { project_id: project.id, group_id: group.id, name: name.trim() })) close(); }}>
      <label>Название группы<input type="text" autoFocus required maxLength={120} value={name} onChange={event => setName(event.target.value)}/></label>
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
  return <Dialog title="Новая задача" className="project-dialog" busy={action.pending} onClose={close}>
    <form className="project-form" onSubmit={event => void submit(event)}>
      <p className="project-dialog-target secondary">{project.name}{group?' / '+group.name:''}</p>
      <label>Название<input type="text" autoFocus required maxLength={120} value={name} onChange={event => setName(event.target.value)}/></label>
      <label>Модель<ModelSelect models={models} labels={metrics.data?.inference_model_labels} value={model} onChange={setModel}/></label>
      <label>Что нужно сделать<textarea rows={5} maxLength={8000} required value={prompt} onChange={event => setPrompt(event.target.value)}/></label>
      <label className="pin"><span><input type="checkbox" checked={parallel} onChange={event => setParallel(event.target.checked)}/> Можно выполнять параллельно</span></label>
      <ErrorText action={action}/><EditorFooter action={action} valid={valid} onClose={close} label="В очередь"/>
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
  return <Dialog title={group.name + ' · CONTEXT.md'} className="project-dialog group-context-dialog" busy={action.pending} onClose={dismiss}>
    {doc.isPending && <p className="secondary">Загружаем контекст…</p>}
    {doc.error && <p className="settings-feedback" data-error="true">{doc.error.message}</p>}
    {doc.data && !denied && <form className="project-form" onSubmit={event => void save(event)}>
      <p className="secondary">Общая цель и ограничения передаются всем агентам группы. Результаты чатов добавляются автоматически.</p>
      <label>Общая цель и ограничения (Markdown)<textarea rows={5} maxLength={8000} readOnly={!editable} value={value} onChange={event => {
        const brief = event.target.value;
        setDraft(current => ({ brief, base: current?.base ?? doc.data!.brief, revision: current?.revision ?? doc.data!.brief_revision }));
      }}/></label>
      {conflict && <p className="settings-feedback" data-error="true">Общая цель изменилась в другом окне. Скопируй черновик и обнови контекст.</p>}
      <h4>Общий контекст группы</h4><div className="group-context-preview"><Markdown source={doc.data.markdown}/></div>
      <footer>
        <button type="button" className="unload" disabled={action.pending} onClick={() => void reload()}>Обновить</button>
        <button type="button" className="unload" onClick={download}>Скачать MD</button>
        <button type="submit" disabled={!editable || !changed || Boolean(conflict)}>Сохранить</button>
      </footer>
    </form>}
    <ErrorText action={action}/><button type="button" className="unload" disabled={action.pending} onClick={dismiss}>Закрыть</button>
  </Dialog>;
}

export function GroupContextEntry({scope,project,group,writable}:{scope:Scope;project:Project;group:Group;writable:boolean}){
 const [open,setOpen]=useState(false);
 return <><button type="button" className="group-context-entry" title="Общий контекст группы" disabled={scope.kind==='client'&&!scope.epoch} onClick={()=>setOpen(true)}>CONTEXT.md</button>{open&&<GroupContext scope={scope} project={project} group={group} writable={writable} close={()=>setOpen(false)}/>}</>;
}
