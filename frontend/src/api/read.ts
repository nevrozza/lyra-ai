import { scopedRead, type Scope } from './scope';

export class ApiError extends Error {
  constructor(public readonly status: number, message: string) { super(message); }
}
async function read<T>(path: string, headers: Record<string, string>, signal?: AbortSignal): Promise<T> {
  const response = await fetch(path, { headers, cache: 'no-store', redirect: 'error', signal });
  if (!response.ok) throw new ApiError(response.status, (await response.text()) || `HTTP ${response.status}`);
  return response.json() as Promise<T>;
}
export function readGlobal<T>(path: '/metrics' | '/ram' | '/local/status' | `/local/client-view?device_id=${string}`, signal?: AbortSignal) {
  return read<T>(path, {}, signal);
}
export function readScoped<T>(scope: Scope, path: string, signal?: AbortSignal) {
  const request = scopedRead(scope, path);
  return read<T>(request.path, request.headers, signal);
}
