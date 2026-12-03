import {memo,useState} from 'react';
import {useQuery} from '@tanstack/react-query';
import {readModel,canControlModels} from '../api/global';
import {useConnection} from '../state/connections';
import {useEstimate,useModelMutation} from '../state/model-data';
import {feedbackInput,maxKnown,runtimeTotals,type Profile,type Quality,type QualityRow,type Check,type Verdict} from '../state/runtime-evidence';
import {QueryState} from '../components/QueryState';
const n=(v?:number|null)=>v==null||!Number.isFinite(v)?'—':v.toLocaleString('ru-RU',{maximumFractionDigits:1});
const mem=(v?:number|null)=>v==null?'—':n(v/2**30)+' GiB';
const seconds=(v?:number|null)=>v==null?'—':n(v/1000)+' с';
const fraction=(a:number,b:number)=>b?a+'/'+b+' ('+n(100*a/b)+'%)':'—';
const statuses:Record<string,string>={completed:'Завершено',failed:'Ошибка',oom_reported:'OOM (по сообщению)',cancelled:'Отмена',interrupted:'Прервано',context_full:'Переполнение контекста',output_limit:'Лимит вывода',blocked:'Заблокировано',other:'Другое'};
const verdicts:Record<Verdict,string>={accepted:'Принято',needs_changes:'Нужны правки',rejected:'Отклонено',not_comparable:'Несопоставимо'};
const verdict=(v?:Verdict|null)=>v?verdicts[v]:'—';
const categories:Record<string,string>={mechanical:'Механическая',implementation:'Реализация',bug_fix:'Исправление',refactor:'Рефакторинг',review:'Ревью',other:'Другое',trivial:'Тривиальная',simple:'Простая',moderate:'Средняя',complex:'Сложная',unknown:'Неизвестно'};
const evidenceKey=(name:string,kind:string)=>['global','model-evidence',name,kind];
function useEvidence<T>(name:string,kind:string,open:boolean){
  const online=useConnection(state=>state.online);
  return useQuery({queryKey:evidenceKey(name,kind),enabled:online&&open,queryFn:({signal})=>readModel<T>('/model/'+kind+'?model='+encodeURIComponent(name),signal),gcTime:120000});
}
function Facts({values}:{values:[string,string|number][]}){
  return <div className="react-benchmark-facts">{values.map(([label,value])=><span key={label}>{label}<strong>{value}</strong></span>)}</div>;
}
export const RuntimeEvidence=memo(function RuntimeEvidence({name,blocked}:{name:string;blocked:boolean}){
  const [open,setOpen]=useState(false);
  return <details onToggle={e=>setOpen(e.currentTarget.open)}><summary>Реальные задачи · профилирование и качество</summary>
    {open&&<EvidenceBody name={name} blocked={blocked}/>}
  </details>;
});
export function EvidenceBody({name,blocked}:{name:string;blocked:boolean}){
  const runtime=useEvidence<Profile[]>(name,'runtime-profiles',true);
  const quality=useEvidence<Quality>(name,'delegation-quality',true);
  const estimate=useEstimate(name,true);
  const action=useModelMutation('evidence');
  const disabled=blocked||action.pending;
  async function reset(){
    if(!window.confirm('Удалить накопленные профили и оценки качества только этой модели? Бенчмарки и чаты сохранятся.'))return;
    if((await action.perform('/model/runtime-profiles/reset',{model:name},name)).ok)await Promise.all([runtime.refetch(),quality.refetch(),estimate.refetch()]);
  }
  function exportData(){
    if(!runtime.data||!quality.data)return;
    const url=URL.createObjectURL(new Blob([JSON.stringify({runtime_profiles:runtime.data,delegation_quality:quality.data},null,2)],{type:'application/json'}));
    const a=document.createElement('a');a.href=url;a.download='lyra-runtime-model.json';a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
  }
  const candidates=Object.entries(estimate.data?.memory_by_context??{}).filter(([,p])=>p.source==='measured').sort((a,b)=>Number(a[0])-Number(b[0]));
  return <div className="react-editor-body">
    <QueryState data={runtime.data} pending={runtime.isPending} error={runtime.error}>{runtime.data&&<RuntimeTable profiles={runtime.data}/>}</QueryState>
    <details className="runtime-disclosure"><summary>Прогноз Auto по контекстам</summary>
    <QueryState data={estimate.data} pending={estimate.isPending} error={estimate.error}>
      {!candidates.length?<p className="secondary">{estimate.data?.auto_context_reason??'Нет совместимых измерений.'}</p>:
      <div className="markdown-table-scroll"><table className="react-benchmark-table"><thead><tr><th>Контекст</th><th>VRAM / RAM</th><th>Решение</th></tr></thead><tbody>
      {candidates.map(([tokens,p])=><tr key={tokens}><th>{tokens}</th><td>{mem(p.total_bytes_excluding_unknown_kv)} / {mem(p.required_ram_bytes)}</td><td>{Number(tokens)===estimate.data?.auto_context_tokens?'Выбран Auto':p.runtime_rejected?'Недавняя ошибка памяти':p.speed_approved===false?'Скорость не одобрена':(p.vram_shortfall_bytes??0)>0?'Не хватает VRAM':(p.ram_shortfall_bytes??0)>0?'Не хватает RAM':'Не выбран'}{p.runtime_adjusted?' · учтена статистика':''}</td></tr>)}
      </tbody></table></div>}
    </QueryState></details>
    <QueryState data={quality.data} pending={quality.isPending} error={quality.error}>{quality.data&&<QualityPanel data={quality.data} name={name} disabled={!canControlModels()||action.pending} refresh={()=>quality.refetch()}/>}</QueryState>
    <div className="react-composer-actions"><button className="unload" disabled={runtime.isFetching||quality.isFetching} onClick={()=>void Promise.all([runtime.refetch(),quality.refetch(),estimate.refetch()])}>Обновить</button>
      <button className="unload" disabled={!runtime.data||!quality.data||runtime.isError||quality.isError} onClick={exportData}>Экспорт модели</button>
      <button className="unload" disabled={disabled} onClick={()=>void reset()}>Очистить статистику модели</button></div>
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div>;
}
const RuntimeTable=memo(function RuntimeTable({profiles}:{profiles:Profile[]}){
  const totals=runtimeTotals(profiles);
  const [recentOpen,setRecentOpen]=useState(false);
  return <><h3>Пассивное профилирование</h3><Facts values={ [['Задач',totals.runs],['Без ошибки',fraction(totals.successful,totals.runs)],['OOM',totals.oom],['Наблюдений раннера',totals.attributable]]}/>
    <p className="secondary">Завершение процесса не равно качеству результата. Неизвестные значения не подменяются нулями.</p>
    {!!profiles.length&&<details className="runtime-disclosure"><summary>Статистика по конфигурациям</summary><div className="benchmark-table-scroll markdown-table-scroll" role="region" aria-label="Статистика по конфигурациям" tabIndex={0}><table className="react-benchmark-table"><thead><tr><th>Конфигурация</th><th>Запуски / успех</th><th>OOM</th><th>Раннер VRAM / RAM</th><th>Система VRAM / RAM</th><th>Ток/с</th></tr></thead><tbody>
      {[...profiles].sort((a,b)=>a.key.context_tokens-b.key.context_tokens||b.last_seen-a.last_seen).map((p,i)=>{
        const k=p.key,o=p.observations,rates=o.flatMap(v=>v.effective_output_tokens_per_second!=null&&Number.isFinite(v.effective_output_tokens_per_second)?[v.effective_output_tokens_per_second]:[]);
        return <tr key={i}><th>{k.context_tokens}<p className="secondary">{k.concurrent?'Параллельно':'Одиночный'} · Code {k.code_mode?'ON':'OFF'} · Thinking {String(k.thinking??'auto')} · {k.identity?.slice(0,8)??'identity неизвестна'}</p></th><td>{p.runs} / {p.successful}</td><td>{p.oom}</td><td>{mem(maxKnown(o.map(v=>v.runner_gpu_bytes)))} / {mem(maxKnown(o.map(v=>v.runner_ram_bytes)))}</td><td>{mem(maxKnown(o.map(v=>v.system_gpu_peak_bytes)))} / {mem(maxKnown(o.map(v=>v.system_ram_peak_bytes)))}</td><td>{rates.length?n(rates.reduce((a,b)=>a+b,0)/rates.length):'—'}</td></tr>;
      })}
    </tbody></table></div></details>}
    <details onToggle={e=>setRecentOpen(e.currentTarget.open)}><summary>Последние наблюдения</summary>{recentOpen&&profiles.flatMap(p=>p.observations.map(o=>({o,k:p.key}))).sort((a,b)=>b.o.at-a.o.at).slice(0,20).map(({o,k},i)=><div className="runtime-observation" key={i}><strong>{statuses[o.status]??o.status}</strong><p>{k.context_tokens} · {new Date(o.at*1000).toLocaleString('ru-RU')}</p><p className="secondary">Время {seconds(o.elapsed_ms)} · сэмплы {o.samples} · вход {n(o.peak_input_tokens)} · выход {n(o.output_tokens)} · бюджет {mem(o.start_gpu_budget)} / {mem(o.start_ram_budget)}</p></div>)}</details>
  </>;
});
function QualityPanel({data,name,disabled,refresh}:{data:Quality;name:string;disabled:boolean;refresh():Promise<unknown>}){
  const [recentOpen,setRecentOpen]=useState(false);
  const summary=Object.hasOwn(data.models,name)?data.models[name]:undefined;
  return <><h3>Качество делегирования</h3><p className="secondary">Статистика реальных задач. Вердикты ревью, оценки оркестратора и пользователя учитываются отдельно; это не вероятность успеха.</p>
    {summary?<><Facts values={[
      ['Задач',summary.tasks],['Первое ревью принято',fraction(summary.first_review_accepted,summary.reviewed)],
      ['Принято без перезапуска',summary.accepted_without_root_retry],['Принято после правок',summary.accepted_after_changes],['Не устранены замечания',summary.review_changes_unresolved],
      ['Технические / без оценки',summary.technical_or_unconfirmed],['Исключено',summary.excluded_from_review_quality],['Повторные задачи',summary.root_retried],
      ['Правки завершены',summary.correction_completed+'/'+summary.correction_steps],['Смена исполнителя',summary.changed_executor],
      ['До принятия',summary.accepted_time_samples?seconds(summary.accepted_time_total_ms/summary.accepted_time_samples):'—'],
      ['Оркестратор',fraction(summary.orchestrator_accepted,summary.orchestrator_rated)],['Пользователь',fraction(summary.user_accepted,summary.user_rated)],
      ['Проверки оркестратора',summary.orchestrator_checks_passed+' / '+summary.orchestrator_checks_failed],
      ['Проверки пользователя',summary.user_checks_passed+' / '+summary.user_checks_failed]
    ]}/><p className="secondary">{Object.entries(summary.root_attempt_outcomes??summary.root_outcomes??{}).map(([k,v])=>(statuses[k]??k)+': '+v).join(' · ')} · Ревью без вердикта: {summary.review_runs_without_verdict}</p></>:<p className="secondary">Нет данных.</p>}
    {!!data.by_category?.length&&<details className="runtime-disclosure"><summary>Качество по категориям задач</summary><div className="benchmark-table-scroll markdown-table-scroll" role="region" aria-label="Качество по категориям задач" tabIndex={0}><table className="react-benchmark-table"><thead><tr><th>Категория / сложность</th><th>Задач</th><th>Первое ревью</th><th>После правок</th><th>Не устранено</th></tr></thead><tbody>
      {data.by_category.map(row=><tr key={row.category+':'+row.complexity}><th>{categories[row.category]??row.category} / {categories[row.complexity]??row.complexity}</th><td>{row.summary.tasks}</td><td>{fraction(row.summary.first_review_accepted,row.summary.reviewed)}</td><td>{row.summary.accepted_after_changes}</td><td>{row.summary.review_changes_unresolved}</td></tr>)}
    </tbody></table></div></details>}
    <details onToggle={e=>setRecentOpen(e.currentTarget.open)}><summary>Последние задачи и оценки</summary>{recentOpen&&data.recent.map(row=><TaskFeedback key={row.project_id+':'+row.root_id+':'+JSON.stringify(row.user)} row={row} disabled={disabled} refresh={refresh}/>)}</details>
  </>;
}
function TaskFeedback({row,disabled,refresh}:{row:QualityRow;disabled:boolean;refresh():Promise<unknown>}){
  const action=useModelMutation('quality-feedback');
  const [checks,setChecks]=useState<Check|''>(row.user?.checks??'');
  const [evidence,setEvidence]=useState(row.user?.check_evidence??'');
  const [error,setError]=useState('');
  async function save(v:Verdict){
    setError('');
    try{
      const payload=feedbackInput(row,v,checks,evidence);
      if(!window.confirm('Записать оценку задачи #'+row.root_id+': '+verdicts[v]+'?'))return;
      if((await action.perform('/model/delegation-quality/feedback',payload,row.model)).ok)await refresh();
    }catch(e){setError(e instanceof Error?e.message:String(e));}
  }
  return <div className="runtime-observation react-editor-body"><strong>Проект #{row.project_id} · задача #{row.root_id}</strong><p className="secondary">{statuses[row.status]??row.status} · {new Date(row.started_at_ms).toLocaleString('ru-RU')} · попыток {row.root_attempts}</p>
    <p className="secondary">Ревью: {verdict(row.first_review)} / {verdict(row.latest_review)} · правок {row.correction_steps} · ревьюеры {row.reviewers?.join(', ')||'—'} · исправляли {row.fix_models?.join(', ')||'—'}</p>
    <p className="secondary">Оркестратор: {verdict(row.orchestrator?.verdict)} · пользователь: {verdict(row.user?.verdict)}</p>
    {row.orchestrator?.check_evidence&&<p className="secondary">Проверки оркестратора: {row.orchestrator.check_evidence}</p>}
    {row.status==='completed'&&<><select aria-label="Результат фактических проверок" value={checks} disabled={disabled||action.pending} onChange={e=>setChecks(e.target.value as Check|'')}><option value="">Не указывать</option><option value="passed">Пройдены</option><option value="failed">Не пройдены</option><option value="not_run">Не запускались</option></select>
      {(checks==='passed'||checks==='failed')&&<input type="text" maxLength={500} placeholder="Фактически выполненная проверка (без секретов)" value={evidence} disabled={disabled||action.pending} onChange={e=>setEvidence(e.target.value)}/>}
      <div className="react-composer-actions">{(Object.keys(verdicts) as Verdict[]).map(v=><button type="button" className="unload" aria-pressed={row.user?.verdict===v} key={v} disabled={disabled||action.pending} onClick={()=>void save(v)}>{verdicts[v]}</button>)}</div></>}
    {(error||action.error)&&<p className="settings-feedback" data-error="true">{error||action.error}</p>}
  </div>;
}
