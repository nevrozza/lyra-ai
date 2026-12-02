import { QueryClient } from '@tanstack/react-query';
import { scopeKey, type Scope } from '../api/scope';
import { ApiError } from '../api/read';

export const queries = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: Infinity,
      gcTime: 5 * 60_000,
      refetchOnWindowFocus: false,
      retry: (count, error) => count < 1 && !(error instanceof ApiError && error.status < 500),
    },
    mutations: { retry: false },
  },
});
export const keys = {
  metrics: ['global', 'metrics'] as const,
  pairing: ['global', 'pairing'] as const,
  scope: scopeKey,
  projects: (scope: Scope) => [...scopeKey(scope), 'projects'] as const,
  histories: (scope: Scope) => [...scopeKey(scope), 'history'] as const,
  history: (scope: Scope, project: number, chat: number) => [...scopeKey(scope), 'history', project, chat] as const,
  snapshot: (scope: Scope) => [...scopeKey(scope), 'snapshot'] as const,
};

// Keep at most eight inactive chat histories in memory, even during a
// rapid tour of many projects. Active queries are never evicted.
queries.getQueryCache().subscribe(event => {
  if (event.type !== 'observerRemoved') return;
  const inactive = queries.getQueryCache().findAll({
    predicate: query => query.queryKey.includes('history') && query.getObserversCount() === 0,
  }).sort((a, b) => b.state.dataUpdatedAt - a.state.dataUpdatedAt);
  for (const query of inactive.slice(8)) queries.removeQueries({ queryKey: query.queryKey, exact: true });
});
