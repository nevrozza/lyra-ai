import { useQuery } from '@tanstack/react-query';
import { readGlobal } from '../api/read';
import type { Metrics } from '../api/types';
import { useConnection } from './connections';
import { keys, queries } from './query';
import { create } from 'zustand';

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

type Sample={ram:number|null;gpu:number|null;vram:number|null;at:number};
export const useMetricHistory=create<{samples:Sample[]}>(()=>({samples:[]}));
let lastSample=0;
queries.getQueryCache().subscribe(event=>{
  if(event.type!=='updated'||event.action.type!=='success'||event.query.queryKey.length!==2||
    event.query.queryKey[0]!=='global'||event.query.queryKey[1]!=='metrics')return;
  const stamp=event.query.state.dataUpdatedAt;
  if(stamp===lastSample)return;
  lastSample=stamp;
  const data=event.query.state.data as Metrics|undefined;
  if(!data)return;
  const loads=data.gpus.flatMap(gpu=>typeof gpu.load==='number'&&Number.isFinite(gpu.load)?[gpu.load]:[]);
  const ram=data.ram&&data.ram.total>0?data.ram.used/data.ram.total*100:null;
  const vram=data.gpus.flatMap(gpu=>gpu.vram&&gpu.vram.total>0?[gpu.vram.used/gpu.vram.total*100]:[]);
  useMetricHistory.setState(state=>({samples:[...state.samples,{ram,gpu:loads.length?Math.max(...loads):null,vram:vram.length?Math.max(...vram):null,at:stamp}].slice(-30)}));
});
