import type { ReactNode } from 'react';
import { ApiError } from '../api/read';

// Loading placeholders only appear on first read. Refresh failures must not
// destroy the previous view; an authorization failure is the exception.
export function QueryState({ data, error, pending, children }: {
  data: unknown; error: Error | null; pending: boolean; children: ReactNode;
}) {
  const denied = error instanceof ApiError && (error.status === 401 || error.status === 403 || error.status === 409);
  if (denied || (error && data == null))
    return <p className="settings-feedback" data-error="true" role="alert">{error.message}</p>;
  if (pending && data == null) return <div className="lyra-skeleton" role="status"><span className="secondary">Загружаем данные…</span><span aria-hidden="true"/><span aria-hidden="true"/><span aria-hidden="true"/></div>;
  return <>{error && <p className="secondary" role="status">Не удалось обновить данные. Показаны последние доступные.</p>}{children}</>;
}
