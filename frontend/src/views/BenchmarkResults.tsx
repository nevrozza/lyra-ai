import { memo, useState } from 'react';
import { useEstimate, type BenchmarkRecord, type ProviderPoint } from '../state/model-data';
import { benchmarkSummary } from '../state/benchmark-summary';
import { FixedReport, AgentResults } from './DetailedBenchmarks';
import { EvidenceBody } from './RuntimeEvidence';
import { Dialog } from './ProjectActions';
const fmt = (n?: number) => n == null || !Number.isFinite(n) ? '—' : n.toLocaleString('ru-RU', { maximumFractionDigits: 1 });
const mem = (n?: number) => n == null ? '—' : fmt(n / 2 ** 30) + ' GiB';
const seconds = (n?: number) => n == null ? '—' : fmt(n / 1000) + ' с';
function comparable(point: ProviderPoint) {
  const p = point.speed_probe;
  return p && p.context_tokens === point.sample.context_tokens && (p.output_tokens ?? 0) >= 64 &&
    Number.isFinite(p.generation_tokens_per_second) && (p.generation_tokens_per_second ?? 0) > 0 ? p.generation_tokens_per_second : undefined;
}
export const BenchmarkResults = memo(function BenchmarkResults({ record, name, blocked }: { record: BenchmarkRecord; name:string;blocked:boolean }) {
  const providers = record.provider_profile?.points ?? [];
  const rows = record.memory_profile?.points?.map(point => ({
    context: point.context_tokens, input: point.prompt_tokens_per_second, output: point.generated_tokens_per_second,
    vram: point.profile_gpu_bytes, ram: point.profile_ram_bytes, time: point.load_ms,
    approved: Boolean(point.cold_isolated && !point.was_loaded && point.measured_context_tokens === point.context_tokens &&
      (point.generated_tokens ?? 0) >= 64 && Number.isFinite(point.generated_tokens_per_second) &&
      (point.generated_tokens_per_second ?? 0) > 0 && point.generation_slowdown_percent == null),
    note: point.profile_failure_reason ?? point.profile_fill?.error,
  })) ?? providers.map(point => {
    const speed = comparable(point);
    const reference = Math.max(0, ...providers.filter(p => p.sample.context_tokens < point.sample.context_tokens).map(p => comparable(p) ?? 0));
    return { context: point.sample.context_tokens, input: point.speed_probe?.prefill_tokens_per_second,
      output: speed, vram: point.verified_gpu_bytes, ram: point.sample.memory?.ram_peak_delta_bytes,
      time: point.sample.preparation_ms, approved: speed != null && (!reference || speed > 0.7 * reference), note: undefined };
  });
  const fixed = record.fixed_comparison?.protocol === 'benchmark_v5_fixed_4k' ? record.fixed_comparison : undefined;
  const summary = fixed?.status === 'complete' ? fixed.summary : undefined;
  const report = record.code_mode_benchmark;
  const overview=benchmarkSummary(record,rows.length);
  const date=(n:number|undefined)=>n!=null&&Number.isFinite(n)?new Date(n*1000).toLocaleString('ru-RU',{dateStyle:'short',timeStyle:'short'}):'';
  const maxContext=Math.max(0,...rows.filter(row=>row.approved).map(row=>row.context));
  const maxSpeed=Math.max(1,...rows.map(row=>Number.isFinite(row.output)?Math.max(0,row.output!):0));
  const [details,setDetails]=useState(false);
  const [tab,setTab]=useState<'quick'|'full'|'runtime'>('quick');
  const [subtab,setSubtab]=useState<'performance'|'context'|'pi'>('performance');
  const estimate=useEstimate(name,details&&tab==='quick'&&subtab==='context').data;
  const piStatus=record.pi_check===true?'Поддержка Pi подтверждена':record.pi_check===false||record.pi_check_error?'Поддержка Pi не подтверждена':'Поддержка Pi не проверена';
  return <div className="react-editor-body">
    <div className="benchmark-section-heading"><h3>Быстрый бенчмарк</h3><span className="secondary">{overview.quickState}</span></div>
    {(fixed?.measured_at_unix!=null||overview.contextDate!=null)&&<p className="secondary benchmark-summary-date">{[fixed?.measured_at_unix!=null?'4K: '+date(fixed.measured_at_unix):'',overview.contextDate!=null?'Контекст: '+date(overview.contextDate):''].filter(Boolean).join(' · ')}</p>}
    <p className="secondary">{record.pi_check === true ? '✓ Поддержка Pi подтверждена' : record.pi_check === false || record.pi_check_error ? 'Поддержка Pi не подтверждена' : 'Поддержка Pi не проверена'}</p>
    {record.pi_check_error && <p className="secondary">{record.pi_check_error}</p>}
    <SummaryFacts values={[
      ['Генерация · 4K',summary?.warm_observed_decode_tokens_per_second?.median!=null?fmt(summary.warm_observed_decode_tokens_per_second.median)+' т/с':undefined],
      ['Холодный запуск · 4K',summary?.load_ready_ms?.mean!=null?seconds(summary.load_ready_ms.mean):undefined],
      ['Макс. одобренное окно',maxContext?maxContext.toLocaleString('ru-RU'):undefined]]}/>
    <section className="benchmark-summary-section"><div className="benchmark-section-heading"><h3>Полный бенчмарк</h3><span className="secondary">{overview.fullState}</span></div>
      {report?.measured_at_unix!=null&&<p className="secondary benchmark-summary-date">{date(report.measured_at_unix)}</p>}
      <SummaryFacts values={[
        ['Задачи',overview.attempts?overview.passed+'/'+(overview.expected??overview.attempts):undefined],
        ['Code Mode',overview.recommendation??(report?'Нет рекомендации':undefined)],
        ['Ревью',overview.reviews?overview.reviewPassed+'/'+overview.reviews:undefined],
        ['Длинный контекст',overview.longPercent==null?undefined:overview.longPercent+'%']]}/></section>
    <button type="button" className="unload benchmark-details-open" aria-haspopup="dialog" onClick={()=>{setTab('quick');setSubtab('performance');setDetails(true);}}>Подробные результаты</button>
    {details&&<Dialog title="Результаты бенчмарка" className="benchmark-details-dialog" busy={false} onClose={()=>{setDetails(false);}}>
    <p className="secondary">{name.replace(/^rustingstrata::/,'')}</p>
    <div className="project-filters benchmark-detail-tabs" role="group" aria-label="Раздел результатов">{(['quick','full','runtime'] as const).map(item=><button type="button" key={item} aria-pressed={tab===item} onClick={()=>setTab(item)}>{item==='quick'?'Быстрый':item==='full'?'Полный':'Статистика работы'}</button>)}</div>
    {tab==='quick'&&<><div className="project-filters benchmark-subtabs" role="group" aria-label="Быстрый бенчмарк">{(['performance','context','pi'] as const).map(item=><button type="button" key={item} aria-pressed={subtab===item} onClick={()=>setSubtab(item)}>{item==='performance'?'Производительность':item==='context'?'Контекст':'Pi'}</button>)}</div>
    {subtab==='context'&&(rows.length>0?<section className="react-editor-body"><p className="secondary">Галочка означает подтверждённую скорость, а не гарантию достаточной памяти.</p>
      <div className="benchmark-context-chart" aria-label="Скорость генерации по контекстам">{rows.map((row,i)=><div className="benchmark-chart-row" key={row.context+':'+i}><span>{row.context.toLocaleString('ru-RU')}</span><meter min={0} max={maxSpeed} value={Number.isFinite(row.output)?Math.max(0,row.output!):0} aria-label={row.context+' · генерация, ток/с'}/><span>{fmt(row.output)}</span></div>)}</div>
      <div className="benchmark-table-scroll markdown-table-scroll" role="region" aria-label="Результаты замеров" tabIndex={0}><table className="react-benchmark-table"><thead><tr><th>Контекст</th><th>VRAM / RAM</th><th>↑ / ↓ ток/с</th><th>Подготовка</th><th>Скорость</th></tr></thead>
      <tbody>{rows.map((row, i) => <tr key={row.context + ':' + i}>
        <th>{row.context}{row.approved && estimate?.auto_context_source === 'measured' && estimate.auto_context_tokens === row.context && ' · Auto'}</th>
        <td>{mem(row.vram)} / {mem(row.ram)}</td><td>{fmt(row.input)} / {fmt(row.output)}</td><td>{seconds(row.time)}</td><td title={row.note}>{row.approved ? '✓' : '✕'}</td>
      </tr>)}</tbody></table></div>
      {estimate?.auto_context_reason&&<p className="secondary">{estimate.auto_context_reason}</p>}
      {(record.memory_profile?.stopped_reason??record.provider_profile?.stopped_reason)&&<details><summary>Диагностика прогона</summary><p className="secondary">{record.memory_profile?.stopped_reason??record.provider_profile?.stopped_reason}</p></details>}</section>:record.provider_performance?<NativeSample record={record}/>:<p className="secondary">Нет сохранённых замеров контекста.</p>)}
    {subtab==='performance'&&<>{fixed?<FixedReport report={fixed}/>:<p className="secondary">{record.memory_profile||record.provider_profile||record.provider_performance?'Старые замеры несопоставимы по методике с V5.':'Нет результатов производительности.'}</p>}{(record.provider_performance||record.provider_profile?.points.length||record.memory_profile?.points.length)&&<details className="benchmark-legacy-diagnostics"><summary>Нативные замеры движка (не для сравнения)</summary><NativeSample record={record}/></details>}</>}
    {subtab==='pi'&&<><h3>Совместимость с Pi</h3><p className="secondary" role="status">{piStatus}</p>{record.pi_check_error&&<p className="secondary">{record.pi_check_error}</p>}<p className="secondary">Проверяется фактическая способность модели использовать инструменты. Не является оценкой качества всех агентных задач.</p></>}
    </>}
    {tab==='full'&&(report?<AgentResults report={report} name={name} blocked={blocked}/>:<EmptyFullReport/> )}
    {tab==='runtime'&&<EvidenceBody name={name} blocked={blocked}/>}
    </Dialog>}
    {!fixed && !rows.length && !report && <p className="secondary">Нет сохранённых замеров.</p>}
  </div>;
});

function EmptyFullReport(){
  const [tab,setTab]=useState<'code'|'scenarios'|'long'>('code');
  return <><div className="project-filters benchmark-subtabs" role="group" aria-label="Полный бенчмарк">{(['code','scenarios','long'] as const).map(item=><button type="button" key={item} aria-pressed={tab===item} onClick={()=>setTab(item)}>{item==='code'?'Code Mode':item==='scenarios'?'Сценарии':'Длинный контекст'}</button>)}</div><p className="secondary">{tab==='code'?'Нет результатов полного бенчмарка.':tab==='scenarios'?'Нет результатов сценариев.':'Нет результатов длинного контекста.'}</p></>;
}

function SummaryFacts({values}:{values:[string,string|undefined][]}){
 const visible=values.filter(([,value])=>value!=null);
 return visible.length?<div className="benchmark-inline-facts">{visible.map(([label,value])=><div className="benchmark-inline-fact" key={label}><span>{label}</span><strong>{value}</strong></div>)}</div>:null;
}
function NativeSample({record}:{record:BenchmarkRecord}){
 const sample=record.provider_performance??record.provider_profile?.points.at(-1)?.sample;
 const memory=record.memory_profile?.points.at(-1);
 return <div className="benchmark-metric"><p className="benchmark-metric-label">{sample?'Нативное время подготовки · старый формат':'Нативное время загрузки Ollama'}</p><output>{sample?.reused_model?'Прогрета':memory?.was_loaded&&!sample?'Прогрета':seconds(sample?.preparation_ms??memory?.load_ms)}</output>
 {sample&&<p className="secondary">Контекст: {fmt(sample.context_tokens)} · Вход / выход: {fmt(sample.input_tokens)} / {fmt(sample.output_tokens)} · Кэш: {fmt(sample.cached_input_tokens)} · VRAM Δ: {mem(sample.memory?.gpu_peak_delta_bytes)} · RAM Δ: {mem(sample.memory?.ram_peak_delta_bytes)} · ↑ {fmt(sample.prefill_tokens_per_second)} / ↓ {fmt(sample.generation_tokens_per_second)} т/с</p>}
 <p className="secondary">Всего замеров: {record.provider_profile?.points.length||record.memory_profile?.points.length||(sample?1:0)}. Одиночный нативный замер не подтверждает пригодность окна для Auto и не сопоставим с V5.</p></div>;
}
