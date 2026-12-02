import { ApiError } from './read';
import { scopedWrite, type ProjectWrite, type Scope } from './scope';
import { canWrite } from '../state/connections';

// No mutation retries, no global fetch override, and no epoch substitution.
// Long chat requests may outlive a view; do not attach component AbortSignals.
export async function writeProject<T>(scope: Scope, path: ProjectWrite, body: unknown): Promise<T> {
  const request = scopedWrite(scope, path, body);
  if (!canWrite(scope)) throw new ApiError(403, 'Область проекта недоступна для записи');
  const response = await fetch(request.path, {
    method: 'POST', redirect: 'error', cache: 'no-store',
    headers: { ...request.headers, 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (!response.ok) throw new ApiError(response.status, (await response.text()) || `HTTP ${response.status}`);
  if (response.status === 204) return undefined as T;
  const text = await response.text();
  return (text ? JSON.parse(text) : undefined) as T;
}
