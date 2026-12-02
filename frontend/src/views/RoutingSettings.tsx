import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import type { Metrics } from '../api/types';
import { isRs, type RoutingMode } from '../api/model-paths';
import { canControlModels, readModel } from '../api/global';
import { useModelMutation, useSetting } from '../state/model-data';
import { useConnection } from '../state/connections';
import { QueryState } from '../components/QueryState';

export function useRouting() {
  const routing = useSetting<RoutingMode>('routing', '/model/routing');
  const action = useModelMutation('routing');
  const mode = routing.data ?? 'both';
  return { mode, pending: action.pending || routing.isPending,
    editable: canControlModels() && !!routing.data,
    error: action.error || routing.error?.message,
    async change(next: RoutingMode) {
      if (next === mode) return;
      if ((await action.perform<RoutingMode>('/model/routing',{mode:next})).ok) await routing.refetch();
    } };
}
type Roles = Record<'low' | 'medium' | 'high', string | null>;
const roles = ['low','medium','high'] as const;
export function RoutingSettings({data,mode}: { data: Metrics; mode: RoutingMode }) {
  const online = useConnection(state=>state.online);
  const path = '/model/intelligence?mode=' + mode;
  const query = useQuery({queryKey:['global','roles',mode],enabled:online,queryFn:({signal})=>readModel<Roles>(path,signal)});
  const action = useModelMutation('routing');
  const [draft,setDraft] = useState<Partial<Roles>>({});
  const current = query.data && {...query.data,...draft};
  const names = [...new Set([...(data.installed_models ?? data.cached_ollama_models ?? []),
    ...(data.cached_rustingstrata_models ?? []), ...data.inference_models])].filter(name=>mode==='both'||isRs(name)===(mode==='rustingstrata'));
  return <section className="panel"><header className="panel-header"><h2>Уровни интеллекта</h2></header>
    <div className="panel-body react-editor-body"><QueryState data={current} pending={query.isPending} error={query.error}>
      {current && <form className="react-editor-body" onSubmit={async event=>{event.preventDefault(); if((await action.perform(path,current)).ok){await query.refetch();setDraft({});}}}>
        {roles.map(role=><label key={role} className="react-role-row"><span>{role[0].toUpperCase()+role.slice(1)}</span>
          <select value={current[role] ?? ''} disabled={!canControlModels()||action.pending} onChange={event=>setDraft(old=>({...old,[role]:event.target.value||null}))}>
            <option value="">Авто</option>{[...new Set([...names,...(current[role]?[current[role]!]:[])])].map(name=><option key={name} value={name}>{data.inference_model_labels?.[name]??name}</option>)}
          </select></label>)}
        <button type="submit" disabled={!canControlModels()||action.pending||!roles.some(role=>current[role]!==query.data?.[role])}>Сохранить</button>
        {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
      </form>}
    </QueryState></div></section>;
}
