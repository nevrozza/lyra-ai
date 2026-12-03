import {memo,useState,type ReactNode} from 'react';
import {useModelMutation,type AgentReport,type FixedComparison,type Trial} from '../state/model-data';
import {comparableCodeMode,countEvidence,relativeChange,scenarioTitles,scenarios,totalTokens} from '../state/benchmark-evidence';
const num=(n?:number|null)=>n==null||!Number.isFinite(n)?'—':n.toLocaleString('ru-RU',{maximumFractionDigits:1});
const ms=(n?:number|null)=>n==null?'—':n<1000?num(n)+' мс':num(n/1000)+' с';
const mem=(n?:number|null)=>n==null?'—':num(n/2**30)+' GiB';
const delta=(n?:number)=>n==null?'—':(n>0?'+':'')+num(n)+'%';
function Lazy({label,children,initialOpen=false}:{label:string;children:()=>ReactNode;initialOpen?:boolean}){
  const [open,setOpen]=useState(initialOpen);
  return <details open={open} onToggle={e=>setOpen(e.currentTarget.open)}><summary>{label}</summary>{open&&<div className="react-editor-body">{children()}</div>}</details>;
}
function Table({head,children}:{head:string[];children:ReactNode}){
  return <div className="markdown-table-scroll"><table className="react-benchmark-table"><thead><tr>{head.map((h,i)=><th key={i} scope="col">{h}</th>)}</tr></thead><tbody>{children}</tbody></table></div>;
}
const fixedFields:[string,string,(n?:number)=>string][]=[
  ['load_ready_ms','Загрузка до готовности',ms],['cold_pipeline_ttft_ms','TTFT Cold',ms],['warm_ttft_ms','TTFT Warm',ms],
  ['warm_observed_decode_tokens_per_second','Генерация по потоку, ток/с',num],['warm_native_prefill_tokens_per_second','Prefill без кэша, ток/с',num],
  ['resident_gpu_delta_bytes','VRAM после загрузки',mem],['gpu_peak_delta_bytes','Пиковая VRAM Δ',mem],['ram_peak_delta_bytes','Пиковая RAM Δ',mem],
];
export const FixedReport=memo(function FixedReport({report}:{report:FixedComparison}){
  const state=({complete:'Готово',running:'Выполняется',stopped:'Остановлено',partial:'Неполный замер'} as Record<string,string>)[report.status??'']??'Неизвестный статус';
  return <Lazy initialOpen label={'Фиксированный замер V5 · '+state}>{()=> <>
    <p className="secondary">{report.samples?.length??0}/{report.expected_repeats??3} холодных повторов. Модель выгружена между повторами, кэш ОС не сбрасывается. TTFT Cold включает загрузку.</p>
    {report.error&&<p role="alert">{report.error}</p>}
    {report.samples?.some(s=>s.cold?.reasoning_seen||s.warm?.reasoning_seen)&&<p className="secondary">Обнаружен Thinking вопреки настройке. Скорость такого прогона несопоставима.</p>}
    <Table head={['Метрика','Среднее','Медиана','Мин — макс','Замеры']}>{fixedFields.map(([key,label,format])=>{const value=report.summary?.[key];return <tr key={key}><th scope="row">{label}</th><td>{format(value?.mean)}</td><td>{format(value?.median)}</td><td>{value?format(value.min)+' — '+format(value.max):'—'}</td><td>{value?.samples??0}</td></tr>;})}</Table>
  </>}</Lazy>;
});
function Answer({sample}:{sample?:Trial}){
  if(sample?.answer_preview==null)return null;
  return <Lazy label="Ответ">{()=> <pre className="react-message-text">{sample.answer_preview||'(пусто)'}</pre>}</Lazy>;
}
function TrialCell({sample}:{sample?:Trial}){
  return <td data-result={sample?sample.passed?'passed':'failed':undefined}>{sample?<>
    {num(sample.checks_passed)}/{num(sample.checks_total)} · {ms(sample.elapsed_ms)}
    {sample.failure_kind&&<p className="secondary">{sample.failure_kind}</p>}{sample.error&&<p className="secondary">{sample.error}</p>}
    {sample.answer_format==='fenced_json'&&<small>JSON в блоке</small>}<Answer sample={sample}/>
  </>:'—'}</td>;
}
export const AgentResults=memo(function AgentResults({report,name,blocked}:{report:AgentReport;name:string;blocked:boolean}){
  const [scenario,setScenario]=useState<string>('file_filter');
  const [tab,setTab]=useState<'code'|'scenarios'|'long'>('code');
  const action=useModelMutation();
  const comparable=comparableCodeMode(report);
  const fields:[string,(sample?:Trial)=>string][]=[
    ['Результат',s=>s?s.passed?'✓ Пройден':'✕ Не пройден':'—'],['Проверки',s=>s?num(s.checks_passed)+'/'+num(s.checks_total):'—'],
    ['Время',s=>ms(s?.elapsed_ms)],['Всего токенов',s=>num(totalTokens(s))],['Вход',s=>num(s?.usage?.input_tokens)],['Выход',s=>num(s?.usage?.output_tokens)],
    ['Факт. контекст',s=>num(s?.observed_context_tokens)],['Пик VRAM Δ',s=>mem(s?.memory?.gpu_peak_delta_bytes)],['Пик RAM Δ',s=>mem(s?.memory?.ram_peak_delta_bytes)],
    ...(['peak_input_tokens','generations','direct_calls','nested_calls','code_mode_calls','code_mode_errors','nested_tool_errors','tool_errors','successful_mcp_calls'].map((key,i)=>[
      ['Пиковый вход','Генерации LLM','Прямые вызовы','Вложенные вызовы','Code Mode вызовы','Ошибки Code Mode','Ошибки вложенных вызовов','Ошибки инструментов','Успешные MCP'][i],
      (s?:Trial)=>num(s?.usage?.[key])] as [string,(sample?:Trial)=>string])),
  ];
  return <div className="react-editor-body">
    <div className="project-filters benchmark-subtabs" role="group" aria-label="Полный бенчмарк">{(['code','scenarios','long'] as const).map(item=><button type="button" key={item} aria-pressed={tab===item} onClick={()=>setTab(item)}>{item==='code'?'Code Mode':item==='scenarios'?'Сценарии':'Длинный контекст'}</button>)}</div>
    <p className="secondary">{report.environment?.benchmark_protocol==='agent_v5_fresh_preloaded'?'V5 · свежая модель перед каждым прогоном':'Старый протокол · не сравнивать движки'} · {num(report.context_tokens)} токенов · {report.context_source??'—'}</p>
    {report.stopped_reason&&<p>{report.stopped_reason}</p>}
    {tab==='code'&&<Lazy initialOpen label="Code Mode · сравнение · OFF / ON">{()=> <>
    {comparable?<div className="code-mode-highlights"><div className="code-mode-highlight"><span>Токены · ON к OFF</span><strong>{delta(relativeChange(totalTokens(report.off),totalTokens(report.on)))}</strong></div><div className="code-mode-highlight"><span>Время · ON к OFF</span><strong>{delta(relativeChange(report.off?.elapsed_ms,report.on?.elapsed_ms))}</strong></div></div>:<p className="secondary">Эффективность Code Mode не подтверждена сопоставимыми успешными прогонами.</p>}
    {comparable&&report.recommendation&&<p>Рекомендация: {report.recommendation.toUpperCase()} · синтетический тест, не гарантия.</p>}
    <Table head={['Метрика','OFF','ON']}>{fields.map(([label,format])=><tr key={label}><th scope="row">{label}</th><td>{format(report.off)}</td><td>{format(report.on)}</td></tr>)}</Table>
    </>}</Lazy>}
    {tab==='scenarios'&&<><h3>Профиль способностей</h3><section className="react-editor-body"><p className="secondary">Подтверждённые попытки требуют совпавшего контекста и фактического использования режима. Это не вероятность успеха в проекте.</p>
      <Table head={['Сценарий','OFF','ON']}>{scenarios.filter(id=>id!=='long_context').map(id=>{
        const trials=(report.trials??[]).filter(t=>t.scenario===id);
        const off=countEvidence(id==='review'?report.review_samples??[]:trials.flatMap(t=>t.off?[t.off]:[]),report.context_tokens,false);
        const on=countEvidence(trials.flatMap(t=>t.on?[t.on]:[]),report.context_tokens,true);
        const cell=(d:typeof off)=>d.attempted?<>{d.passed}/{d.attempted}<p className="secondary">Подтверждено: {d.verifiedPassed}/{d.verified}</p></>:'—';
        return <tr key={id}><th scope="row">{scenarioTitles[id]}</th><td>{cell(off)}</td><td>{id==='review'?'—':cell(on)}</td></tr>;
      })}</Table></section>
    <Lazy initialOpen label="Результаты по задачам">{()=> <Table head={['Сценарий','OFF','ON']}>
      {(report.trials??[]).map((t,i)=><tr key={i}><th scope="row">{scenarioTitles[t.scenario]??t.scenario} · {t.repeat}{report.scenario_recommendations?.[t.scenario]&&<p className="secondary">Лучше {report.scenario_recommendations[t.scenario].toUpperCase()}</p>}</th><TrialCell sample={t.off}/><TrialCell sample={t.on}/></tr>)}
      {(report.review_samples??[]).map((sample,i)=><tr key={'review'+i}><th scope="row">Ревью · {i+1}</th><TrialCell sample={sample}/><td>—</td></tr>)}
    </Table>}</Lazy>
    {report.scenario==='agent_suite_v4'&&<div className="react-composer-actions"><select aria-label="Сценарий" value={scenario} onChange={e=>setScenario(e.target.value)}>{scenarios.map(id=><option key={id} value={id}>{scenarioTitles[id]}</option>)}</select>
      <button type="button" className="unload" disabled={blocked||action.pending} onClick={()=>void action.perform('/model/benchmark/scenarios',{scenarios:[scenario]},name)}>Повторить сценарий</button></div>}
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </>}
    {tab==='long'&&<Lazy initialOpen label="Длинный контекст · профиль">{()=> <><p className="secondary">{report.long_context_skip_reason??'Проверка фактического заполнения окна'}</p>
      {!!report.long_context_profile?.length?<Table head={['Цель','Факт','Проверки','Prefill / генерация','VRAM / RAM Δ','Время']}>{report.long_context_profile.map((p,i)=><tr key={i}><th>{p.target_percent}%</th><td>{num(p.actual_percent)}% · {num(p.input_tokens)} ток.{!p.fill_verified&&<p>Не подтверждено</p>}</td><TrialCell sample={p}/><td>{num(p.prefill_tokens_per_second)} / {num(p.generation_tokens_per_second)}</td><td>{mem(p.memory?.gpu_peak_delta_bytes)} / {mem(p.memory?.ram_peak_delta_bytes)}</td><td>{ms(p.elapsed_ms)} · попыток {p.attempts??'—'}</td></tr>)}</Table>:report.long_context?<Table head={['Сценарий','Результат']}><tr><th>Старый замер</th><TrialCell sample={report.long_context}/></tr></Table>:<p>Нет результатов.</p>}
    </>}</Lazy>}
    <Lazy label="Исходный JSON">{()=> <pre className="react-message-text">{JSON.stringify(report,null,2)}</pre>}</Lazy>
  </div>;
});
