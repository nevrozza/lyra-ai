import { ApiError } from './read';
import { globalWritePath } from './model-paths';
import { useConnection } from '../state/connections';

export async function readModel<T>(path: string, signal?: AbortSignal): Promise<T> {
  if (!path.startsWith('/model/') && path !== '/model/rustingstrata' && path !== '/local/engine-startup')
    throw new Error('Unsupported global read');
  const response = await fetch(path, { cache: 'no-store', redirect: 'error', signal });
  if (!response.ok) throw new ApiError(response.status, (await response.text()) || `HTTP ${response.status}`);
  return response.json() as Promise<T>;
}
export function canControlModels() {
  return !import.meta.env.DEV && useConnection.getState().online;
}
export function ownerControls() {
  return canControlModels() && window.location.hostname === '127.0.0.1';
}
export async function writeGlobal<T = void>(path: string, body?: unknown, target?: string): Promise<T> {
  globalWritePath(path);
  if (!canControlModels()) throw new ApiError(403, 'Управление недоступно');
  const selected = useConnection.getState().local?.model ?? '';
  const headers: Record<string, string> = {};
  if (path.startsWith('/model/')) {
    headers['X-Lyra-Model'] = selected;
    if (target && target !== selected) headers['X-Lyra-Target-Model'] = target;
  }
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const response = await fetch(path, { method: 'POST', headers, redirect: 'error', cache: 'no-store',
    body: body === undefined ? undefined : JSON.stringify(body) });
  if (!response.ok) throw new ApiError(response.status, (await response.text()) || `HTTP ${response.status}`);
  if (response.status === 204 || response.status === 202 || response.headers.get('content-length') === '0') return undefined as T;
  const text = await response.text();
  return (text ? JSON.parse(text) : undefined) as T;
}
