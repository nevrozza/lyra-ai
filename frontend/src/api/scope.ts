// The project authorization domain is explicit on every request. Global
// engine/system reads never use the client scope or replace window.fetch.
export type Scope =
  | { kind: 'local' }
  | { kind: 'client'; device: string; epoch: string | null };

export const localScope: Scope = { kind: 'local' };
export function validDevice(value: unknown): value is string {
  return typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
}
export function scopeKey(scope: Scope) {
  return scope.kind === 'local' ? ['local'] as const
    : ['client', scope.device, scope.epoch ?? 'offline'] as const;
}
export function isHistoryPath(path: string) {
  return path === '/projects' || /^\/projects\/\d+\/sessions\/\d+$/.test(path);
}
export function scopedRead(scope: Scope, path: string): { path: string; headers: Record<string, string> } {
  if (!isHistoryPath(path) && !/^\/projects\/\d+\/groups\/\d+\/context$/.test(path) && path !== '/dashboard/snapshot' && !/^\/sessions(?:\?selected=\d+)?$/.test(path) && path !== '/commands')
    throw new Error('Unsupported project-scoped read');
  if (scope.kind === 'local') {
    if (path === '/dashboard/snapshot') throw new Error('Local snapshots use SSE');
    return { path, headers: {} };
  }
  if (!validDevice(scope.device)) throw new Error('Invalid enrollment');
  if (scope.epoch) return {
    path: '/client-api' + path,
    headers: { 'X-Lyra-Dashboard-Epoch': scope.epoch },
  };
  if (!isHistoryPath(path)) throw new Error('Клиент не в сети');
  return {
    path: '/local/client-history' + path,
    headers: { 'X-Lyra-Dashboard-Device': scope.device },
  };
}

const projectWrites = new Set([
  '/projects', '/projects/pick-folder', '/projects/run', '/projects/run/stop',
  '/projects/sessions', '/projects/sessions/settings', '/projects/sessions/mode',
  '/projects/tasks', '/projects/tasks/retry', '/projects/tasks/cancel',
  '/projects/archive', '/projects/archive/delete', '/projects/archive/restore-chats',
  '/projects/groups/context', '/projects/groups/settings', '/projects/node-duties',
]);
export type ProjectWrite = 
  | '/projects' | '/projects/pick-folder' | '/projects/run' | '/projects/run/stop'
  | '/projects/sessions' | '/projects/sessions/settings' | '/projects/sessions/mode'
  | '/projects/tasks' | '/projects/tasks/retry' | '/projects/tasks/cancel'
  | '/projects/archive' | '/projects/archive/delete' | '/projects/archive/restore-chats'
  | '/projects/groups/context' | '/projects/groups/settings' | '/projects/node-duties';

export function scopedWrite(scope: Scope, path: ProjectWrite, body: unknown) {
  if (!projectWrites.has(path)) throw new Error('Unsupported project mutation');
  if (scope.kind === 'local') return { path, headers: {} as Record<string, string> };
  if (!validDevice(scope.device) || !scope.epoch) throw new Error('Клиент не в сети');
  if (path === '/projects' || path === '/projects/pick-folder')
    throw new Error('Регистрация проектов доступна только в Lyra Client');
  if (path === '/projects/archive' || path === '/projects/archive/delete') {
    const target = body as { project_session_id?: number; group_id?: number; archived_chats_only?: boolean } | null;
    if (!target?.project_session_id && !target?.group_id &&
        !(path === '/projects/archive/delete' && target?.archived_chats_only))
      throw new Error('Нельзя изменить зарегистрированный проект клиента');
  }
  return { path: '/client-api' + path, headers: { 'X-Lyra-Dashboard-Epoch': scope.epoch } };
}
export function chatKey(scope: Scope, project: number, chat: number) {
  // Drafts/receipts survive reconnect of the same enrollment, but never mix devices.
  return JSON.stringify([scope.kind === 'local' ? 'local' : scope.device, project, chat]);
}
