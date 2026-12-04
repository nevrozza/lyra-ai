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
  throw new Error('Проекты клиента доступны только в Lyra Client');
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
  throw new Error('Проекты клиента доступны только в Lyra Client');
}
export function chatKey(scope: Scope, project: number, chat: number) {
  // Drafts/receipts survive reconnect of the same enrollment, but never mix devices.
  return JSON.stringify([scope.kind === 'local' ? 'local' : scope.device, project, chat]);
}
