import { useQuery, useMutation, useIsMutating } from '@tanstack/react-query';
import { useConnection } from './connections';
import { readModel, writeGlobal } from '../api/global';
import { benchmarkPath } from '../api/model-paths';
import { keys, queries, queueInvalidation } from './query';
import { useState } from 'react';

export const recordKey = (name: string) => ['global', 'model-record', name] as const;
export const estimateKey = (name: string) => ['global', 'context-estimate', name] as const;
export const settingsKey = (name: string) => ['global', 'settings', name] as const;
export type StrataLoadOptions = Partial<Record<'kv'|'cache_ram'|'vram_margin'|'mtp'|'chunk'|'parallel'|'device'|'auto_unload'|'threads'|'kv_host'|'draft_model',string|number>>;
export interface BenchmarkRecord {
  strata_load_options?: StrataLoadOptions;
  description?: string;
  code_mode?: boolean;
  context_tokens?: number | null;
  pi_check?: boolean | null;
  pi_check_error?: string;
  memory_profile?: { points: MemoryPoint[]; stopped_reason?: string };
  provider_profile?: { points: ProviderPoint[]; stopped_reason?: string };
  provider_performance?: ProviderSample;
  fixed_comparison?: FixedComparison;
  code_mode_benchmark?: AgentReport;
  native_long_context?: { protocol: string; measured_at_unix: number; context_tokens: number; context_source: string; points: LongPoint[]; stopped_reason?: string };
}
export interface Aggregate {mean?:number;median?:number;min?:number;max?:number;samples?:number}
export interface FixedComparison {
  protocol?:string;status?:string;summary?:Record<string,Aggregate|undefined>;measured_at_unix?:number;
  expected_repeats?:number;error?:string;samples?:{cold?:{reasoning_seen?:boolean};warm?:{reasoning_seen?:boolean}}[];
}
export interface Trial {
  passed?:boolean;elapsed_ms?:number;observed_context_tokens?:number;checks_passed?:number;checks_total?:number;
  error?:string;failure_kind?:string;answer_preview?:string;answer_format?:string;
  usage?:Record<string,number|undefined>;memory?:{gpu_peak_delta_bytes?:number;ram_peak_delta_bytes?:number};
}
export interface LongPoint extends Trial {
  target_percent:number;actual_percent?:number;fill_verified?:boolean;input_tokens?:number;
  prefill_tokens_per_second?:number;generation_tokens_per_second?:number;prefill_ms?:number;generation_ms?:number;attempts?:number;
}
export interface AgentReport {
  scenario?:string;recommendation?:string;expected_pairs?:number;stopped_reason?:string;context_tokens?:number;context_source?:string;
  measured_at_unix?:number;environment?:{benchmark_protocol?:string;thinking?:unknown;prompt_revision?:string};
  off?:Trial;on?:Trial;trials?:{scenario:string;repeat:number;off?:Trial;on?:Trial}[];
  review_samples?:Trial[];long_context_profile?:LongPoint[];long_context?:Trial;long_context_skip_reason?:string;
  scenario_recommendations?:Record<string,string>;
}
export interface MemoryPoint {
  measured_at?:string;
  context_tokens: number; measured_context_tokens?: number; generated_tokens?: number;
  generated_tokens_per_second?: number; prompt_tokens_per_second?: number;
  profile_gpu_bytes?: number; profile_ram_bytes?: number; load_ms?: number;
  cold_isolated?: boolean; was_loaded?: boolean; generation_slowdown_percent?: number | null;
  profile_failure_reason?: string; profile_fill?: { input_tokens?: number; output_tokens?: number; error?: string };
}
export interface ProviderSample {
  context_tokens: number; output_tokens?: number; generation_tokens_per_second?: number;
  prefill_tokens_per_second?: number; preparation_ms?: number; measured_at_unix?:number; input_tokens?:number; cached_input_tokens?:number; reused_model?:boolean; memory?: { ram_peak_delta_bytes?: number;gpu_peak_delta_bytes?:number };
}
export interface ProviderPoint { sample: ProviderSample; speed_probe?: ProviderSample; verified_gpu_bytes?: number }
interface EstimateMemory {
  source?: string; total_bytes_excluding_unknown_kv?: number; best_gpu_vram_available_bytes?: number;
  required_ram_bytes?: number; ram_available_bytes?: number; kv_included?: boolean;
  vram_shortfall_bytes?: number; ram_shortfall_bytes?: number; runtime_rejected?: boolean;
  runtime_adjusted?:boolean;speed_approved?:boolean;
}
export interface ContextEstimate {
  auto_context_tokens?: number | null; auto_context_source?: string; auto_context_reason?: string;
  auto_memory?: EstimateMemory; memory_by_context?: Record<string, EstimateMemory>;
}
export function useModelRecord(name: string) {
  const online = useConnection(state => state.online);
  return useQuery({ queryKey: recordKey(name), enabled: online && Boolean(name), gcTime: 180_000,
    queryFn: ({ signal }) => readModel<BenchmarkRecord>(benchmarkPath(name) + '?model=' + encodeURIComponent(name), signal) });
}
export function useEstimate(name: string, enabled: boolean) {
  const online = useConnection(state => state.online);
  return useQuery({ queryKey: estimateKey(name), enabled: online && enabled && Boolean(name),
    staleTime: 30_000, queryFn: ({ signal }) => readModel<ContextEstimate>('/model/context/estimate?model=' + encodeURIComponent(name), signal) });
}
export function useSetting<T>(name: string, path: string, enabled = true, interval: number | false = false) {
  const online = useConnection(state => state.online);
  return useQuery({ queryKey: settingsKey(name), enabled: online && enabled,
    queryFn: ({ signal }) => readModel<T>(path, signal), refetchInterval: interval });
}
export function useModelMutation(channel = 'control') {
  const key = ['global', 'model-mutation', channel];
  const pending = useIsMutating({ mutationKey: key }) > 0;
  const [error, setError] = useState('');
  const mutation = useMutation({
    mutationKey: key, retry: false,
    mutationFn: ({ path, body, target }: { path: string; body?: unknown; target?: string }) => writeGlobal<unknown>(path, body, target),
    onSettled: (_data, _error, input) => {
      queueInvalidation(keys.metrics, { queryKey: keys.metrics });
      if (input.target) {
        queueInvalidation(recordKey(input.target), { queryKey: recordKey(input.target) });
        queueInvalidation(estimateKey(input.target), { queryKey: estimateKey(input.target) });
        const thinking = ['global','thinking',input.target];
        queueInvalidation(thinking, { queryKey: thinking });
      }
      // Only refresh settings that actually relate to the changed endpoint.
      const path = input.path;
      const name = path === '/local/engine-startup' ? 'engine-startup' :
        path === '/model/routing' ? 'routing' :
        path.startsWith('/model/intelligence') ? 'roles' :
        path === '/model/resources' ? 'resources' :
        /\/rustingstrata\/(start|stop|settings)$/.test(path) ? 'rs-engine' :
        /\/rustingstrata\/(connect|disconnect)$/.test(path) ? 'rs-catalog' : null;
      if (name) queueInvalidation(settingsKey(name), { queryKey: settingsKey(name) });
      if (name === 'roles') queueInvalidation(['global', 'roles'], { queryKey: ['global', 'roles'] });
      if (path.startsWith('/model/runtime-profiles')||path.startsWith('/model/delegation-quality')) queueInvalidation(['global','model-evidence'],{queryKey:['global','model-evidence']});
      if (path === '/model/resources') queueInvalidation(['global', 'context-estimate'], { queryKey: ['global', 'context-estimate'] });
      if (path === '/model/rustingstrata/settings') queueInvalidation(settingsKey('rs-catalog'), { queryKey: settingsKey('rs-catalog') });
      if (path.endsWith('/analysis')) queueInvalidation(['global', 'benchmark-analysis'], { queryKey: ['global', 'benchmark-analysis'] });
    },
  });
  async function perform<T = void>(path: string, body?: unknown, target?: string): Promise<{ ok: true; data: T } | { ok: false }> {
    if (queries.isMutating({ mutationKey: key })) return { ok: false };
    setError('');
    try { return { ok: true, data: await mutation.mutateAsync({ path, body, target }) as T }; }
    catch (failure) { setError(failure instanceof Error ? failure.message : String(failure)); return { ok: false }; }
  }
  return { pending, error, perform };
}
