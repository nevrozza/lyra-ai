import { createPortal } from 'react-dom';
import { ModelSelect } from '../components/ModelSelect';
import { ThinkingControl } from '../components/ThinkingControl';
import { LiveToolPreview } from '../components/ToolDetails';
import { useEffect, useLayoutEffect, useRef, useState, memo } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { useIsMutating } from '@tanstack/react-query';
import { chatKey, type Scope } from '../api/scope';
import type { Chat, Project, Delegation } from '../api/types';
import { snapshotFor, useConnection, useWritable } from '../state/connections';
import { useChat, chatState, patchChat, sendChat, stopChat } from '../state/chat';
import { useModelCatalog } from '../state/metrics';
import { useUi } from '../state/ui';
import { useProjectMutation } from '../state/project-mutation';
import { contextLabel } from '../state/task-details';
import { TerminalControl } from './CommandApproval';

const phases: Record<string, string> = {
  preparing: 'Подготавливаем задачу…', preparing_provider: 'Подготавливаем движок и модель…',
  connecting_workspace: 'Подключаем папку клиента…', preparing_pi: 'Подготавливаем окружение Pi…',
  starting_pi: 'Запускаем Pi…', awaiting_provider: 'Ожидаем запрос Pi к движку…',
  awaiting_first_token: 'Ожидаем первый токен · загрузка модели или обработка контекста…',
  generating: 'Модель отвечает…', finishing: 'Завершаем сессию…',
};
function activeChat(delegations: Record<string, Delegation> | undefined, chat: Chat, owner?: Chat) {
  return Object.entries(delegations ?? {}).find(([, task]) =>
    task.project_session_id === chat.id || task.project_session_id === owner?.id);
}
export function LiveChat({ scope, chat, owner, onUpdate }: {
  scope: Scope; chat: Chat; owner?: Chat; onUpdate(): void;
}) {
  const activeId=useConnection(state=>activeChat(snapshotFor(state,scope)?.delegations,chat,owner)?.[0]);
  const active = useConnection(state=>activeChat(snapshotFor(state,scope)?.delegations,chat,owner)?.[1]);
  const callback = useRef(onUpdate);
  const [clock,setClock]=useState(Date.now);
  const [observed,setObserved]=useState<{id:string|undefined;phase:string|undefined;since:number}>({id:undefined,phase:undefined,since:Date.now()});
  useEffect(()=>{if(activeId===undefined)return;const start=Date.now();setObserved({id:activeId,phase:active?.phase,since:start});setClock(start);const timer=setInterval(()=>setClock(Date.now()),1000);return()=>clearInterval(timer);},[activeId,active?.phase]);
  callback.current = onUpdate;
  useEffect(() => callback.current(), [active?.thinking, active?.live_tools, active?.phase]);
  if (!active) return null;
  return <section className="react-live-chat" aria-label="Выполнение задачи">
    <p className="secondary compute-live-status" role="status"><span className="project-spinner" aria-hidden="true"/>{phases[active.phase] ?? 'Выполняем задачу…'} · {active.model.replace(/^rustingstrata::/,'')}{observed.id===activeId&&observed.phase===active.phase&&<span className="lyra-elapsed"> · {Math.max(0,Math.floor((clock-observed.since)/1000))} с наблюдения</span>}</p>
    <details className="lyra-phase-details"><summary>Состояние выполнения</summary>
      {!!active.phase_history?.length&&<ol className="lyra-phase-history">{active.phase_history.map((item,index)=><li key={index}><span>{phases[item.phase]??item.phase}</span><output>{(item.elapsed_ms/1000).toLocaleString('ru-RU',{maximumFractionDigits:2})} с</output></li>)}<li data-current="true"><span>{phases[active.phase]??active.phase}</span><output>Сейчас</output></li></ol>}
      {active.phase_history?.length? <p className="secondary">Завершённые этапы измерены на Compute.</p>:null}
      {active.context_selection&&<div className="lyra-context-explanation"><strong>Контекст · {active.context_selection.tokens.toLocaleString('ru-RU')} токенов</strong><p className="secondary">{active.context_selection.source==='manual'?'Задан явно':active.context_selection.source==='measured'?'По измеренным профилям':active.context_selection.source==='estimated'?'По оценке памяти':active.context_selection.source==='active'||active.context_selection.source==='pinned'?'Повторное использование окна':active.context_selection.source}</p><p className="secondary">{active.context_selection.reason}</p></div>}
      {owner?.job?.model_reason&&<div className="lyra-context-explanation"><strong>Почему эта модель</strong><p className="secondary">{owner.job.model_reason}</p></div>}<p className="secondary">{active.phase==='awaiting_first_token'?'Движок принял запрос. Модель может загружаться или обрабатывать контекст.':active.phase==='awaiting_provider'?'Pi запущен, ожидается запрос к движку.':phases[active.phase]??active.phase}</p><p className="secondary">Движок: {active.model.startsWith('rustingstrata::')?'RustingStrata':active.model.toLowerCase()==='auto'?'Auto':'Ollama'} · файлы: {scope.kind==='local'?'Compute':'Lyra Client'}</p></details>
    {active.thinking?.trim()&&<LiveThinking key={activeId} model={active.model} text={active.thinking}/>}
    {!!active.live_tools?.length&&<details className="lyra-live-tools" open={active.live_tools.length===1}><summary>Вызовы инструментов · {active.live_tools.length}</summary><div className="project-live-tools" aria-label="Текущие вызовы инструментов">{active.live_tools.map(tool => <LiveToolPreview key={activeId+':'+tool.id} tool={tool}/>)}</div></details>}
  </section>;
}
const LiveThinking=memo(function LiveThinking({model,text}:{model:string;text:string}){
  const [open,setOpen]=useState(false);
  return <details className="project-thinking" open={open} onToggle={e=>setOpen(e.currentTarget.open)}><summary>Размышления · {model.replace(/^rustingstrata::/,'')}</summary>{open&&<p>{text}</p>}</details>;
});
export function ChatComposer({ scope, project, chat, owner, modeHost }: { scope: Scope; project: Project; chat: Chat; owner?: Chat;modeHost?:HTMLDivElement|null }) {
  const key = chatKey(scope, project.id, chat.id);
  const ui = useChat(key);
  const inputRef=useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(()=>{const node=inputRef.current;if(!node||CSS.supports('field-sizing','content'))return;node.style.height='auto';node.style.height=Math.min(node.scrollHeight,Math.max(36,window.innerHeight*.25))+'px';},[ui.draft]);
  const run = useConnection(useShallow(state=>{
    const snapshot=snapshotFor(state,scope);
    const active=activeChat(snapshot?.delegations,chat,owner);
    return {model:snapshot?.model,activeId:active?.[0],sessionId:active?.[1].project_session_id,
      stopping:active?.[1].stopping,notice:active?.[1].context_notice??snapshot?.chat_context?.[chat.id]??(owner?snapshot?.chat_context?.[owner.id]:undefined),
      saveError:owner?snapshot?.task_save_errors?.[owner.id]:undefined};
  }));
  const writable = useWritable(scope);
  const metrics = useModelCatalog();
  const action = useProjectMutation(scope);
  const active = run.activeId!==undefined ? [run.activeId,{project_session_id:run.sessionId??null,stopping:run.stopping}] as const : undefined;
  const models = metrics.data?.inference_models ?? [];
  const model = ui.model ?? owner?.job?.model ?? (run?.model && models.includes(run.model) ? run.model : models[0] ?? '');
  const recovery = ['context_full', 'output_limit', 'interrupted'].includes(owner?.job?.status ?? '');
  const queued = owner?.job?.status === 'queued';
  const busy = Boolean(active || ui.pending || queued || owner?.job?.status === 'running');
  const disabled = !writable || busy || action.pending;
  const {notice,saveError}=run;
  const thinkingPending = useIsMutating({mutationKey:['global','model-mutation','thinking']}) > 0;
  const canSend = !thinkingPending && !disabled && !recovery && Boolean(model && models.includes(model) && ui.draft.trim());
  const canStop = writable && !ui.stopping && !active?.[1].stopping && !action.pending;
  function submit() {
    if (!canSend) return;
    void sendChat(scope, { project_id: project.id, project_session_id: chat.id, mode: chat.mode, model, prompt: ui.draft });
  }
  async function retry() {
    if (!owner || !recovery || disabled || !ui.draft.trim()) return;
    const draft = ui.draft;
    const result = await action.perform<{ chat_session_id?: number; project_session_id: number }>('/projects/tasks/retry', {
      project_id: project.id, project_session_id: owner.id, fresh_chat: true, prompt: draft.trim(),
    });
    if (result) {
      // Only clear the submitted draft if it was not edited in the meantime.
      if (chatState(key).draft === draft) patchChat(key, { draft: '' });
      const device = scope.kind === 'local' ? null : scope.device;
      if (useUi.getState().device === device) useUi.getState().select(device ?? 'local', { project: project.id, chat: result.chat_session_id ?? result.project_session_id });
    }
  }
  if (project.archived || chat.archived) return null;
  const modeControl=<div className="project-filters project-mode" role="group" aria-label="Режим чата">{(['chat','work'] as const).map(mode=><button key={mode} type="button" title={mode==='chat'?'Разговор без инструментов':'Работа с папками проекта и командами'} disabled={disabled||recovery} aria-pressed={chat.mode===mode} onClick={()=>{if(mode!==chat.mode)void action.perform('/projects/sessions/mode',{project_id:project.id,project_session_id:chat.id,mode});}}>{mode==='chat'?'Chat':'Work'}</button>)}</div>;
  return <form className="react-composer" onSubmit={event => { event.preventDefault(); submit(); }}>
    {notice && <p className="secondary" role="status">{contextLabel(notice)}</p>}
    {saveError && <p className="settings-feedback" data-error="true" role="alert">Модель завершила работу, но результат не сохранён: {saveError}</p>}
    {ui.notice && <p className="settings-feedback" data-error={String(Boolean(ui.error))} role="status">{ui.notice}</p>}
    {action.error && <p className="settings-feedback" data-error="true" role="alert">{action.error}</p>}
    {ui.pending && !active && <p className="secondary" role="status">Запрос отправлен · ожидаем подтверждение Lyra…</p>}
    <div className="compute-composer-box"><textarea ref={inputRef} aria-label="Сообщение" value={ui.draft} readOnly={!writable} rows={1}
      placeholder={!writable ? 'Только чтение' : recovery ? 'Опиши оставшуюся работу…' : chat.mode === 'work' ? 'Задача для Lyra…' : 'Спроси модель…'}
      onChange={event => patchChat(key, { draft: event.target.value })}
      onKeyDown={event => {
        if (event.key === 'Enter' && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey &&
            !event.nativeEvent.isComposing && event.keyCode !== 229) {
          event.preventDefault(); if (!event.repeat) submit();
        }
      }}/>{!active&&!queued&&!recovery&&<button type="submit" className="compute-send" aria-label="Отправить" title="Отправить (Enter)" disabled={!canSend}><svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M12 19V5m-7 7 7-7 7 7"/></svg></button>}</div>
    <div className="react-composer-actions">
      {modeHost?createPortal(modeControl,modeHost):modeControl}
      <div className="project-model-controls"><ModelSelect compact models={models} labels={metrics.data?.inference_model_labels} value={model}
        disabled={disabled || recovery} onChange={value => patchChat(key, { model: value })}/>
      <ThinkingControl model={model} disabled={disabled || recovery || !models.includes(model)}/></div>
      {scope.kind==='local'&&<TerminalControl/>}
      <div className="react-composer-submit">
        {recovery && !active && <button type="button" disabled={disabled || !ui.draft.trim()} onClick={() => void retry()}>Продолжить в новом чате</button>}
        {active ? <button type="button" disabled={!canStop} onClick={() => void stopChat(scope, key, [active[0],active[1]])}>{ui.stopping || active[1].stopping ? 'Останавливаем…' : 'Остановить'}</button> :
          (queued || recovery) && owner ? <button type="button" className="unload" disabled={!canStop || Boolean(ui.pending)}
            onClick={() => void action.perform('/projects/tasks/cancel', { project_id: project.id, project_session_id: owner.id })}>Отменить задачу</button> :
            null}
      </div>
    </div>
  </form>;
}
