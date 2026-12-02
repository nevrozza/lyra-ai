import { useQuery } from '@tanstack/react-query';
import { readGlobal } from '../api/read';
import type { Metrics } from '../api/types';
import { useConnection } from './connections';
import { keys } from './query';

function useMetricsQuery<T>(select: (data:Metrics)=>T) {
  const online = useConnection(state => state.online);
  return useQuery({
    queryKey: keys.metrics,
    select,
    queryFn: ({ signal }) => readGlobal<Metrics>('/metrics', signal),
    enabled: online,
    staleTime: 15_000,
    refetchInterval: 15_000,
    // React Query deduplicates the shared metrics request. No poll while
    // no interested view is mounted, and cached data renders immediately.
  });
}

const allMetrics=(data:Metrics)=>data;
const catalog=(data:Metrics)=>({inference_models:data.inference_models,inference_model_labels:data.inference_model_labels});
export function useMetrics(){return useMetricsQuery(allMetrics);}
export function useModelCatalog(){return useMetricsQuery(catalog);}
