import { ModelSelect } from '../components/ModelSelect';
import { ThinkingControl } from '../components/ThinkingControl';
import { useEffect, useRef } from 'react';
import { useIsMutating } from '@tanstack/react-query';
import { chatKey, type Scope } from '../api/scope';
import type { Chat, Project, Delegation } from '../api/types';
import { useScopedSnapshot, useWritable } from '../state/connections';
import { useChat, chatState, patchChat, sendChat, stopChat } from '../state/chat';
import { useMetrics } from '../state/metrics';
import { useUi } from '../state/ui';
import { useProjectMutation } from '../state/project-mutation';
import { contextLabel } from '../state/task-details';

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
  const run = useScopedSnapshot(scope);
  const active = activeChat(run?.delegations, chat, owner)?.[1];
  const callback = useRef(onUpdate);
  callback.current = onUpdate;
  useEffect(() => callback.current(), [active?.thinking, active?.live_tools, active?.phase]);
  if (!active) return null;
  return <section className="react-live-chat" aria-label="Выполнение задачи">
    <p className="secondary" role="status">{phases[active.phase] ?? 'Выполняем задачу…'} · {active.model}</p>
    {active.thinking && <details className="project-thinking"><summary>Размышления модели</summary>
      <p className="react-message-text">{active.thinking}</p></details>}
    {active.live_tools?.map(tool => <details key={tool.id} className="project-tool">
      <summary>{tool.name} {tool.target && '· ' + tool.target} · {tool.phase === 'generating' ? 'Генерация аргументов' : tool.phase === 'queued' ? 'Ожидает выполнения' : 'Выполнение'}</summary>
      <p className="secondary">{tool.argument_bytes} байт{tool.generation_ms != null && ' · ' + (tool.generation_ms / 1000).toFixed(1) + ' с'}</p>
      {tool.preview && <pre className="react-message-text">{tool.preview}</pre>}
      {tool.preview_truncated && <p className="secondary">Предпросмотр сокращён.</p>}
    </details>)}
  </section>;
}
export function ChatComposer({ scope, project, chat, owner }: { scope: Scope; project: Project; chat: Chat; owner?: Chat }) {
  const key = chatKey(scope, project.id, chat.id);
  const ui = useChat(key);
  const run = useScopedSnapshot(scope);
  const writable = useWritable(scope);
  const metrics = useMetrics();
  const action = useProjectMutation(scope);
  const active = activeChat(run?.delegations, chat, owner);
  const models = metrics.data?.inference_models ?? [];
  const model = ui.model ?? owner?.job?.model ?? (run?.model && models.includes(run.model) ? run.model : models[0] ?? '');
  const recovery = ['context_full', 'output_limit', 'interrupted'].includes(owner?.job?.status ?? '');
  const queued = owner?.job?.status === 'queued';
  const busy = Boolean(active || ui.pending || queued || owner?.job?.status === 'running');
  const disabled = !writable || busy || action.pending;
  const notice = active?.[1].context_notice ?? run?.chat_context?.[chat.id] ?? (owner ? run?.chat_context?.[owner.id] : undefined);
  const saveError = owner && run?.task_save_errors?.[owner.id];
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
  return <form className="react-composer" onSubmit={event => { event.preventDefault(); submit(); }}>
    {notice && <p className="secondary" role="status">{contextLabel(notice)}</p>}
    {saveError && <p className="settings-feedback" data-error="true" role="alert">Модель завершила работу, но результат не сохранён: {saveError}</p>}
    {ui.notice && <p className="settings-feedback" data-error={String(Boolean(ui.error))} role="status">{ui.notice}</p>}
    {action.error && <p className="settings-feedback" data-error="true" role="alert">{action.error}</p>}
    {ui.pending && !active && <p className="secondary" role="status">Запрос отправлен · ожидаем подтверждение Lyra…</p>}
    <textarea aria-label="Сообщение" value={ui.draft} readOnly={!writable} rows={3}
      placeholder={!writable ? 'Только чтение' : recovery ? 'Опиши оставшуюся работу…' : chat.mode === 'work' ? 'Задача для Lyra…' : 'Спроси модель…'}
      onChange={event => patchChat(key, { draft: event.target.value })}
      onKeyDown={event => {
        if (event.key === 'Enter' && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey &&
            !event.nativeEvent.isComposing && event.keyCode !== 229) {
          event.preventDefault(); if (!event.repeat) submit();
        }
      }}/>
    <div className="react-composer-actions">
      <div className="react-segments">{(['chat', 'work'] as const).map(mode => <button key={mode} type="button" disabled={disabled || recovery}
        aria-pressed={chat.mode === mode} onClick={() => { if (mode !== chat.mode) void action.perform('/projects/sessions/mode', { project_id: project.id, project_session_id: chat.id, mode }); }}>
        {mode === 'chat' ? 'Chat' : 'Work'}</button>)}</div>
      <ModelSelect models={models} labels={metrics.data?.inference_model_labels} value={model}
        disabled={disabled || recovery} onChange={value => patchChat(key, { model: value })}/>
      <ThinkingControl model={model} disabled={disabled || recovery || !models.includes(model)}/>
      <div className="react-composer-submit">
        {recovery && !active && <button type="button" disabled={disabled || !ui.draft.trim()} onClick={() => void retry()}>Продолжить в новом чате</button>}
        {active ? <button type="button" disabled={!canStop} onClick={() => void stopChat(scope, key, active)}>{ui.stopping || active[1].stopping ? 'Останавливаем…' : 'Остановить'}</button> :
          (queued || recovery) && owner ? <button type="button" className="unload" disabled={!canStop || Boolean(ui.pending)}
            onClick={() => void action.perform('/projects/tasks/cancel', { project_id: project.id, project_session_id: owner.id })}>Отменить задачу</button> :
            <button type="submit" disabled={!canSend}>Отправить</button>}
      </div>
    </div>
  </form>;
}
