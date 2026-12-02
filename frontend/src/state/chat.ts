import { create } from 'zustand';
import { ApiError, readScoped } from '../api/read';
import { writeProject } from '../api/write';
import { chatKey, type Scope } from '../api/scope';
import type { Message } from '../api/types';
import { keys, queries, queueInvalidation } from './query';
import { outcomeUnknown, requestFor, sameRequest, type ChatRequest } from './chat-request';

interface ChatUi {
  draft: string;
  model?: string;
  pending?: ChatRequest;
  started?: number;
  uncertain?: ChatRequest;
  notice?: string;
  error?: boolean;
  stopping?: boolean;
}
const empty: ChatUi = { draft: '' };
interface ChatStore {
  chats: Record<string, ChatUi | undefined>;
}
export const useChatState = create<ChatStore>(() => ({ chats: {} }));
export function chatState(key: string) { return useChatState.getState().chats[key] ?? empty; }
export function useChat(key: string) { return useChatState(state => state.chats[key] ?? empty); }
export function patchChat(key: string, patch: Partial<ChatUi>) {
  useChatState.setState(state => ({ chats: { ...state.chats, [key]: { ...(state.chats[key] ?? empty), ...patch } } }));
}
export function clearRevokedChats(device: string | null | undefined) {
  useChatState.setState(state => {
    const retained = Object.entries(state.chats).filter(([key]) => {
      const owner = JSON.parse(key)[0];
      return owner === 'local' || owner === device;
    });
    return retained.length === Object.keys(state.chats).length ? state : { chats: Object.fromEntries(retained) };
  });
}
export async function sendChat(scope: Scope, next: Omit<ChatRequest, 'request_id'>) {
  const key = chatKey(scope, next.project_id, next.project_session_id);
  const old = chatState(key);
  if (old.pending || !next.prompt.trim()) return;
  if (old.uncertain && !sameRequest(old.uncertain, next) &&
      !window.confirm('Результат предыдущего запроса неизвестен. Проверь историю и файлы перед запуском новой задачи. Отправить новый запрос?')) return;
  const payload = requestFor(old.uncertain, next, () => crypto.randomUUID());
  patchChat(key, { pending: payload, started: Date.now(), draft: '', uncertain: undefined, notice: undefined, error: false });
  let restore = false, ambiguous = false, notice: string | undefined;
  try {
    const reply = await writeProject<{ structuredContent?: { stop_reason?: string; truncated?: boolean } }>(scope, '/projects/run', payload);
    restore = reply.structuredContent?.stop_reason === 'cancelled_by_user';
    if (restore) notice = 'Остановлено пользователем.';
    else if (reply.structuredContent?.truncated) notice = 'Ответ достиг лимита генерации.';
  } catch (error) {
    restore = true;
    ambiguous = outcomeUnknown(error instanceof ApiError ? error.status : undefined);
    notice = (error instanceof Error ? error.message : String(error)) +
      (ambiguous ? ' Повтори тот же запрос для проверки сохранённого результата. Не запускай новую задачу без проверки истории и файлов.' : '');
  } finally {
    const historyKey = keys.history(scope, next.project_id, next.project_session_id);
    // Refresh the original scope even if another tab is now visible. Never
    // insert the response into a new epoch or a different device.
    let saved: Message[] | undefined;
    if (restore && !ambiguous && chatState(key).pending === payload) {
      try {
        saved = await readScoped<Message[]>(scope, `/projects/${next.project_id}/sessions/${next.project_session_id}`, AbortSignal.timeout(6000));
      } catch { /* authoritative refresh may be unavailable */ }
    }
    const current = chatState(key);
    if (current.pending !== payload) return; // enrollment revoked or replaced
    // Do not seed an old epoch's cache with a late response. Only invalidate.
    queueInvalidation(historyKey, { queryKey: historyKey, exact: true });
    const catalogKey = keys.projects(scope);
    queueInvalidation(catalogKey, { queryKey: catalogKey });
    const recorded = saved?.some(message => message.request_id === payload.request_id);
    patchChat(key, {
      pending: undefined, started: undefined,
      uncertain: ambiguous ? payload : undefined, notice, error: Boolean(restore && notice !== 'Остановлено пользователем.'),
      draft: restore && !current.draft && (ambiguous || !recorded) ? payload.prompt : current.draft,
    });
  }
}
const stopTokens = new Map<string, symbol>();
export async function stopChat(scope: Scope, key: string, delegation: [string, { project_session_id: number | null }]) {
  if (chatState(key).stopping || delegation[1].project_session_id == null) return;
  const token = Symbol('stop');
  stopTokens.set(key, token);
  patchChat(key, { stopping: true });
  try {
    await writeProject<void>(scope, '/projects/run/stop', {
      delegation_id: Number(delegation[0]), project_session_id: delegation[1].project_session_id,
    });
  } catch (error) {
    if (!(error instanceof ApiError && error.status === 404) && stopTokens.get(key) === token && useChatState.getState().chats[key])
      patchChat(key, { notice: error instanceof Error ? error.message : String(error), error: true });
  } finally {
    if (stopTokens.get(key) === token) {
      stopTokens.delete(key);
      if (useChatState.getState().chats[key]) patchChat(key, { stopping: false });
    }
  }
}

queries.getQueryCache().subscribe(event => {
  if (event.type !== 'updated' || event.query.queryKey[0] !== 'global' ||
      event.query.queryKey[1] !== 'pairing' || event.query.state.status !== 'success') return;
  const pairing = event.query.state.data as { device_id?: string | null } | undefined;
  if (pairing) clearRevokedChats(pairing.device_id);
});
