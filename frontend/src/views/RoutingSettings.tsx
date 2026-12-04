import { useId } from 'react';
import {useRoleDraft} from '../state/model-drafts';
import { useQuery } from '@tanstack/react-query';
import type { Metrics } from '../api/types';
import { isRs, type RoutingMode } from '../api/model-paths';
import { canControlModels, readModel } from '../api/global';
import { useModelMutation, useSetting } from '../state/model-data';
import { useConnection } from '../state/connections';
import { CollapseButton, usePanelCollapse } from '../components/PanelCollapse';
import { QueryState } from '../components/QueryState';
import { BenchmarkAnalysis } from './BenchmarkAnalysis';
import { Switch } from '../components/Switch';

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
type Roles = Record<'low' | 'medium' | 'high', string | null>&{strategy?:'single'|'tiers';single?:string|null;keep_resident?:boolean;warm_on_start?:boolean};
const roles = ['low','medium','high'] as const;
export function useRoles(mode:RoutingMode){
  const online=useConnection(state=>state.online);
  return useQuery({queryKey:['global','roles',mode],enabled:online,queryFn:({signal})=>readModel<Roles>('/model/intelligence?mode='+mode,signal)});
}
export function RoutingSettings({data,mode}: { data: Metrics; mode: RoutingMode }) {
  const path = '/model/intelligence?mode=' + mode;
  const query = useRoles(mode);
  const id=useId();
  const collapse=usePanelCollapse('model-roles'),{collapsed}=collapse;
  const action = useModelMutation('routing');
  const [draft,setDraft] = useRoleDraft(mode);
  const dirty=Object.keys(draft).length>0;
  const current = query.data && {...query.data,strategy:query.data.strategy??'tiers',single:query.data.single??null,keep_resident:query.data.keep_resident??false,warm_on_start:query.data.warm_on_start??false,...draft};
  const changed=!!current&&(['strategy','single','keep_resident','warm_on_start',...roles] as const).some(role=>current[role]!== (role==='strategy'?query.data?.strategy??'tiers':role==='keep_resident'||role==='warm_on_start'?query.data?.[role]??false:query.data?.[role]??null));
  const names = [...new Set([...(data.installed_models ?? data.cached_ollama_models ?? []),
    ...(data.cached_rustingstrata_models ?? []), ...data.inference_models])].filter(name=>mode==='both'||isRs(name)===(mode==='rustingstrata'));
  return <section className="panel model-roles-panel" data-collapsed={collapsed}><header className="panel-header"><h2>Стратегия моделей</h2><span className="compact-settings-value">{dirty?'Черновик':query.data?(query.data.strategy==='single'?'1 модель':roles.filter(role=>query.data?.[role]).length+'/3'):'—'}</span><CollapseButton state={collapse} title="уровни интеллекта"/></header>
    <div id={collapse.id} className="panel-body model-roles-body" hidden={collapsed}><div className="role-profile-heading"><span className="secondary">Профиль движков</span><strong>{mode==='both'?'Оба':mode==='ollama'?'Ollama':'RustingStrata'}</strong></div><QueryState data={current} pending={query.isPending} error={query.error}>
      {current && <form className="react-editor-body" onSubmit={async event=>{event.preventDefault(); if((await action.perform(path,current)).ok){await query.refetch();setDraft({});}}}>
        <div className="react-segments" role="group" aria-label="Стратегия моделей">{(['single','tiers'] as const).map(strategy=><button type="button" key={strategy} aria-pressed={current.strategy===strategy} disabled={!canControlModels()||action.pending} onClick={()=>setDraft(old=>({...old,strategy}))}>{strategy==='single'?'Одна модель':'Low / Medium / High'}</button>)}</div>
        {current.strategy==='single'?<div className="model-role-row"><label htmlFor={id+'single'}><strong>Основная модель</strong><small>Для всех задач; thinking выбирается отдельно</small></label><select id={id+'single'} value={current.single??''} disabled={!canControlModels()||action.pending} onChange={event=>setDraft(old=>({...old,single:event.target.value||null}))}><option value="">Выбрать модель</option>{[...new Set([...names,...(current.single?[current.single]:[])])].map(name=><option key={name} value={name}>{data.inference_model_labels?.[name]??name}</option>)}</select></div>:roles.map(role=><div key={role} className="model-role-row"><label htmlFor={id+role}><strong>{role[0].toUpperCase()+role.slice(1)}</strong><small>{role==='low'?'Простые правки':role==='medium'?'Написание кода':'Сложный код и ревью'}</small></label>
          <select id={id+role} value={current[role] ?? ''} disabled={!canControlModels()||action.pending} onChange={event=>setDraft(old=>({...old,[role]:event.target.value||null}))}>
            <option value="">Авто</option>{[...new Set([...names,...(current[role]?[current[role]!]:[])])].map(name=><option key={name} value={name}>{data.inference_model_labels?.[name]??name}</option>)}
          </select></div>)}
        {current.strategy==='single'&&<><Switch label="Не выгружать автоматически" checked={current.keep_resident} disabled={!canControlModels()||action.pending} onChange={value=>setDraft(old=>({...old,keep_resident:value,...(!value?{warm_on_start:false}:{})}))} help="Удерживает уже загруженную основную модель при простое. Ручная выгрузка, бенчмарки и смена модели остаются возможными."/>
        {current.keep_resident&&<Switch label="Прогревать при запуске" checked={current.warm_on_start} disabled={!canControlModels()||action.pending} onChange={value=>setDraft(old=>({...old,warm_on_start:value}))} help="При запуске Compute загружает основную модель с выбранным контекстом, если её движок доступен."/>}</>}
        <div className="model-actions"><button className="unload" type="submit" disabled={!canControlModels()||action.pending||!changed||(current.strategy==='single'&&!current.single)}>Применить</button>{dirty&&<button type="button" className="unload" disabled={action.pending} onClick={()=>setDraft({})}>Отменить изменения</button>}</div>
        {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
      </form>}
    </QueryState>{current?.strategy==='tiers'&&<BenchmarkAnalysis key={mode} mode={mode}/>}</div></section>;
}
