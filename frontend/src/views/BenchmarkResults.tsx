import { memo, useState } from 'react';
import { useEstimate, type BenchmarkRecord, type ProviderPoint } from '../state/model-data';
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
  const [details,setDetails]=useState(false);
  const [tab,setTab]=useState<'quick'|'full'|'runtime'>('quick');
  const [subtab,setSubtab]=useState<'performance'|'context'|'pi'>('performance');
  const estimate=useEstimate(name,details&&tab==='quick'&&subtab==='context').data;
  const piStatus=record.pi_check===true?'Поддержка Pi подтверждена':record.pi_check===false||record.pi_check_error?'Поддержка Pi не подтверждена':'Поддержка Pi не проверена';
  return <div className="react-editor-body">
    <div className="benchmark-section-heading"><h3>Быстрый бенчмарк</h3><span className="secondary">{summary?'Завершён':fixed?'Неполный':'Нет замеров'}</span></div>
    {fixed?.measured_at_unix!=null&&<p className="secondary benchmark-summary-date">{new Date(fixed.measured_at_unix*1000).toLocaleString('ru-RU')}</p>}
    <p className="secondary">{record.pi_check === true ? '✓ Поддержка Pi подтверждена' : record.pi_check === false || record.pi_check_error ? 'Поддержка Pi не подтверждена' : 'Поддержка Pi не проверена'}</p>
    {record.pi_check_error && <p className="secondary">{record.pi_check_error}</p>}
    <div className="react-benchmark-facts">
      <span>Генерация 4K <strong>{fmt(summary?.warm_observed_decode_tokens_per_second?.median)} т/с</strong></span>
      <span>Холодный запуск 4K <strong>{seconds(summary?.load_ready_ms?.mean)}</strong></span>
      <span>Макс. одобренное окно <strong>{Math.max(0, ...rows.filter(row => row.approved).map(row => row.context)) || '—'}</strong></span>
    </div>
    <section className="benchmark-summary-section"><div className="benchmark-section-heading"><h3>Полный бенчмарк</h3><span className="secondary">{report?report.stopped_reason?'Прерван':'Есть результаты':'Нет замеров'}</span></div>
      {report?.measured_at_unix!=null&&<p className="secondary benchmark-summary-date">{new Date(report.measured_at_unix*1000).toLocaleString('ru-RU')}</p>}</section>
    <button type="button" className="unload benchmark-details-open" aria-haspopup="dialog" onClick={()=>setDetails(true)}>Подробные результаты</button>
    {details&&<Dialog title="Результаты бенчмарка" className="benchmark-details-dialog" busy={false} onClose={()=>{setDetails(false);}}>
    <p className="secondary">{name.replace(/^rustingstrata::/,'')}</p>
    <div className="project-filters benchmark-detail-tabs" role="group" aria-label="Раздел результатов">{(['quick','full','runtime'] as const).map(item=><button type="button" key={item} aria-pressed={tab===item} onClick={()=>setTab(item)}>{item==='quick'?'Быстрый':item==='full'?'Полный':'Статистика работы'}</button>)}</div>
    {tab==='quick'&&<><div className="project-filters benchmark-subtabs" role="group" aria-label="Быстрый бенчмарк">{(['performance','context','pi'] as const).map(item=><button type="button" key={item} aria-pressed={subtab===item} onClick={()=>setSubtab(item)}>{item==='performance'?'Производительность':item==='context'?'Контекст':'Pi'}</button>)}</div>
    {subtab==='context'&&(rows.length>0?<section className="react-editor-body"><p className="secondary">Галочка означает подтверждённую скорость, а не гарантию достаточной памяти.</p>
      <div className="markdown-table-scroll"><table className="react-benchmark-table"><thead><tr><th>Контекст</th><th>VRAM / RAM</th><th>↑ / ↓ ток/с</th><th>Подготовка</th><th>Скорость</th></tr></thead>
      <tbody>{rows.map((row, i) => <tr key={row.context + ':' + i}>
        <th>{row.context}{row.approved && estimate?.auto_context_source === 'measured' && estimate.auto_context_tokens === row.context && ' · Auto'}</th>
        <td>{mem(row.vram)} / {mem(row.ram)}</td><td>{fmt(row.input)} / {fmt(row.output)}</td><td>{seconds(row.time)}</td><td title={row.note}>{row.approved ? '✓' : '✕'}</td>
      </tr>)}</tbody></table></div>
      {(record.memory_profile?.stopped_reason ?? record.provider_profile?.stopped_reason) && <p className="secondary">{record.memory_profile?.stopped_reason ?? record.provider_profile?.stopped_reason}</p>}</section>:<p className="secondary">Нет сохранённых замеров контекста.</p>)}
    {subtab==='performance'&&(fixed?<FixedReport report={fixed}/>:<p className="secondary">{record.memory_profile||record.provider_profile||record.provider_performance?'Старые замеры несопоставимы по методике с V5.':'Нет результатов производительности.'}</p>)}
    {subtab==='pi'&&<><p className="secondary">{piStatus}</p>{record.pi_check_error&&<p className="secondary">{record.pi_check_error}</p>}</>}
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
