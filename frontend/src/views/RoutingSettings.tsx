import { useState, useId, useRef, useEffect } from 'react';
import { useQuery } from '@tanstack/react-query';
import type { Metrics } from '../api/types';
import { isRs, type RoutingMode } from '../api/model-paths';
import { canControlModels, readModel } from '../api/global';
import { useModelMutation, useSetting } from '../state/model-data';
import { useConnection } from '../state/connections';
import { useUi } from '../state/ui';
import { QueryState } from '../components/QueryState';
import {useRoleDraft} from '../state/model-drafts';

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
export function useRoles(mode:RoutingMode){
  const online=useConnection(state=>state.online);
  return useQuery({queryKey:['global','roles',mode],enabled:online,queryFn:({signal})=>readModel<Roles>('/model/intelligence?mode='+mode,signal)});
}
export function RoutingSettings({data,mode}: { data: Metrics; mode: RoutingMode }) {
  const path = '/model/intelligence?mode=' + mode;
  const query = useRoles(mode);
  const id=useId();
  const [collapsed,setCollapsed]=useState(()=>{try{return localStorage.getItem('lyra.panel.model-roles')==='true';}catch{return false;}});
  const revision=useUi(state=>state.layoutRevision);
  const seenReset=useRef(revision);
  useEffect(()=>{if(seenReset.current!==revision){seenReset.current=revision;setCollapsed(false);}},[revision]);
  function toggle(){const next=!collapsed;setCollapsed(next);try{localStorage.setItem('lyra.panel.model-roles',String(next));}catch{}}
  const action = useModelMutation('routing');
  const [draft,setDraft] = useRoleDraft(mode);
  const dirty=Object.keys(draft).length>0;
  const current = query.data && {...query.data,...draft};
  const names = [...new Set([...(data.installed_models ?? data.cached_ollama_models ?? []),
    ...(data.cached_rustingstrata_models ?? []), ...data.inference_models])].filter(name=>mode==='both'||isRs(name)===(mode==='rustingstrata'));
  return <section className="panel model-roles-panel" data-collapsed={collapsed}><header className="panel-header"><h2>Уровни интеллекта</h2><span className="compact-settings-value">{dirty?'Черновик':query.data?roles.filter(role=>query.data?.[role]).length+'/3':'—'}</span><button type="button" className="terminal-mode panel-collapse" aria-label={collapsed?'Развернуть уровни интеллекта':'Свернуть уровни интеллекта'} aria-expanded={!collapsed} onClick={toggle}>{collapsed?'▸':'▾'}</button></header>
    <div className="panel-body model-roles-body" hidden={collapsed}><div className="role-profile-heading"><span className="secondary">Профиль движков</span><strong>{mode==='both'?'Оба':mode==='ollama'?'Ollama':'RustingStrata'}</strong></div><p className="secondary">Модели для ролей Low, Medium и High. В режиме «Авто» оркестратор выбирает модель по доступным данным и задаче; это не фиксированная модель.</p><QueryState data={current} pending={query.isPending} error={query.error}>
      {current && <form className="react-editor-body" onSubmit={async event=>{event.preventDefault(); if((await action.perform(path,current)).ok){await query.refetch();setDraft({});}}}>
        {roles.map(role=><div key={role} className="model-role-row"><label htmlFor={id+role}><strong>{role[0].toUpperCase()+role.slice(1)}</strong><small>{role==='low'?'Простые правки':role==='medium'?'Написание кода':'Сложный код и ревью'}</small></label>
          <select id={id+role} value={current[role] ?? ''} disabled={!canControlModels()||action.pending} onChange={event=>setDraft(old=>({...old,[role]:event.target.value||null}))}>
            <option value="">Авто</option>{[...new Set([...names,...(current[role]?[current[role]!]:[])])].map(name=><option key={name} value={name}>{data.inference_model_labels?.[name]??name}</option>)}
          </select></div>)}
        <div className="model-actions"><button className="unload" type="submit" disabled={!canControlModels()||action.pending||!roles.some(role=>current[role]!==query.data?.[role])}>Применить</button>{dirty&&<button type="button" className="unload" disabled={action.pending} onClick={()=>setDraft({})}>Отменить изменения</button>}</div>
        {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
      </form>}
    </QueryState></div></section>;
}
