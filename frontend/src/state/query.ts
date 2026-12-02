import { QueryClient, type InvalidateQueryFilters } from '@tanstack/react-query';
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
    mutations: { retry: false, networkMode: 'always', gcTime: 30_000 },
  },
});
export const keys = {
  metrics: ['global', 'metrics'] as const,
  pairing: ['global', 'pairing'] as const,
  scope: scopeKey,
  projects: (scope: Scope) => [...scopeKey(scope), 'projects'] as const,
  histories: (scope: Scope) => [...scopeKey(scope), 'history'] as const,
  history: (scope: Scope, project: number, chat: number) => [...scopeKey(scope), 'history', project, chat] as const,
  group: (scope: Scope, project: number, group: number) => [...scopeKey(scope), 'group', project, group] as const,
  snapshot: (scope: Scope) => [...scopeKey(scope), 'snapshot'] as const,
};

// Keep at most eight inactive chat histories in memory, even during a
// rapid tour of many projects. Active queries are never evicted.
queries.getQueryCache().subscribe(event => {
  if (event.type !== 'observerRemoved') return;
  const cache = queries.getQueryCache();
  for (const [type, limit] of [['history', 8], ['model-record', 6], ['context-estimate', 4], ['model-evidence', 4]] as const) {
    const inactive = cache.findAll({
      predicate: query => query.queryKey.includes(type) && query.getObserversCount() === 0,
    }).sort((a, b) => b.state.dataUpdatedAt - a.state.dataUpdatedAt);
    for (const query of inactive.slice(limit)) queries.removeQueries({ queryKey: query.queryKey, exact: true });
  }
});

interface PendingInvalidation {
  dirty: boolean;
  filters: InvalidateQueryFilters;
}
const invalidations = new Map<string, PendingInvalidation>();

// A burst of SSE revisions must not repeatedly cancel a large history read.
// Coalesce changes; if a newer revision arrived during an in-flight read,
// perform one trailing read. Inactive tabs are marked stale without fetching.
export function queueInvalidation(id: readonly unknown[], filters: InvalidateQueryFilters) {
  const key = JSON.stringify(id);
  const existing = invalidations.get(key);
  if (existing) { existing.dirty = true; return; }
  const job = { dirty: false, filters };
  invalidations.set(key, job);
  setTimeout(async () => {
    try {
      do {
        job.dirty = false;
        const inFlight = queries.isFetching(job.filters) > 0;
        await queries.invalidateQueries(job.filters, { cancelRefetch: false });
        if (inFlight) job.dirty = true;
      } while (job.dirty);
    } finally { invalidations.delete(key); }
  }, 100);
}
