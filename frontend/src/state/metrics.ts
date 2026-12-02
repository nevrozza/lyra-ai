import { useQuery } from '@tanstack/react-query';
import { readGlobal } from '../api/read';
import type { Metrics } from '../api/types';
import { useConnection } from './connections';
import { keys } from './query';

export function useMetrics() {
  const online = useConnection(state => state.online);
  return useQuery({
    queryKey: keys.metrics,
    queryFn: ({ signal }) => readGlobal<Metrics>('/metrics', signal),
    enabled: online,
    staleTime: 15_000,
    refetchInterval: 15_000,
    // React Query deduplicates the shared metrics request. No poll while
    // neither models nor system is mounted, and cached data renders immediately.
  });
}
