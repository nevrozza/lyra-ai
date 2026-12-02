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
  if (!isHistoryPath(path) && path !== '/dashboard/snapshot' && path !== '/sessions' && path !== '/commands')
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
