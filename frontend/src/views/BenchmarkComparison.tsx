import {useState} from 'react';
import {useQueries} from '@tanstack/react-query';
import {usePanelCollapse} from '../components/PanelCollapse';
import {benchmarkPath,isRs} from '../api/model-paths';
import {readModel} from '../api/global';
import {useConnection} from '../state/connections';
import {recordKey,type BenchmarkRecord} from '../state/model-data';
import type {Metrics} from '../api/types';

type Sort='speed'|'memory'|'load'|'date'|'name';
const fmt=(n:number|undefined,digits=1)=>n!=null&&Number.isFinite(n)?n.toLocaleString('ru-RU',{maximumFractionDigits:digits}):'—';
export function BenchmarkComparison({names,data}:{names:string[];data:Metrics}){
 const collapse=usePanelCollapse('benchmark-comparison',true),open=!collapse.collapsed;
 const [sort,setSort]=useState<Sort>('speed');
 const online=useConnection(state=>state.online);
 // Read only when the comparison is opened. Reuse exactly the model record cache.
 const records=useQueries({queries:open?names.map(name=>({queryKey:recordKey(name),enabled:online,gcTime:180000,queryFn:({signal}:{signal:AbortSignal})=>readModel<BenchmarkRecord>(benchmarkPath(name)+'?model='+encodeURIComponent(name),signal)})):[]});
 const rows=names.map((name,i)=>{
  const record=records[i]?.data;
  const fixed=record?.fixed_comparison;
  const measured=fixed?.protocol==='benchmark_v5_fixed_4k'&&fixed.status==='complete'?fixed:undefined;
  const metric=(key:string)=>{const n=measured?.summary?.[key]?.median;return n!=null&&Number.isFinite(n)?n:undefined;};
  return {name,label:data.inference_model_labels?.[name]??name.replace(/^rustingstrata::/,''),speed:metric('warm_observed_decode_tokens_per_second'),memory:metric('gpu_peak_delta_bytes'),load:metric('load_ready_ms'),date:measured?.measured_at_unix,pi:record?.pi_check,loading:records[i]?.isPending&&online,error:records[i]?.isError};
 });
 rows.sort((a,b)=>{
  if(sort==='name')return a.label.localeCompare(b.label);
  const x=a[sort],y=b[sort];
  if(x==null)return y==null?0:1;
  if(y==null)return -1;
  return sort==='memory'||sort==='load'?x-y:y-x;
 });
 const max=Math.max(1,...rows.map(row=>row.speed??0));
 return <details className="lyra-benchmark-comparison lyra-persistent-details" open={open} onToggle={e=>{if(e.currentTarget.open!==open)collapse.setCollapsed(!e.currentTarget.open);}}>
  <summary>Сравнение моделей · {names.length}</summary>
  {open&&<div className="react-editor-body">
   <p className="secondary">Только завершённые сопоставимые замеры V5 (4K). VRAM — пиковый прирост, не полный размер модели.</p>
   <label>Сортировка <select value={sort} onChange={e=>setSort(e.target.value as Sort)}><option value="speed">Скорость ↓</option><option value="memory">VRAM ↑</option><option value="load">Время загрузки ↑</option><option value="date">Дата ↓</option><option value="name">Название</option></select></label>
   {!online&&<p className="secondary">Нет соединения · доступны только сохранённые в интерфейсе данные.</p>}
   <div className="benchmark-table-scroll markdown-table-scroll" tabIndex={0} role="region" aria-label="Сравнение моделей"><table className="react-benchmark-table"><thead><tr><th>Модель</th><th>Ток/с</th><th>VRAM Δ</th><th>Загрузка</th><th>Pi</th><th>Дата</th></tr></thead><tbody>
    {rows.map(row=><tr key={row.name}><th scope="row"><span>{row.label}</span><small className="secondary lyra-comparison-engine">{isRs(row.name)?'RS':'Ollama'}{row.loading?' · Загрузка…':row.error?' · Не удалось обновить':''}</small></th><td>{fmt(row.speed)}{row.speed!=null&&<meter min={0} max={max} value={row.speed} aria-label="Скорость относительно остальных моделей"/>}</td><td>{row.memory==null?'—':fmt(row.memory/2**30)+' GiB'}</td><td>{row.load==null?'—':fmt(row.load/1000)+' с'}</td><td>{row.pi===true?'✓':row.pi===false?'Не подтверждена':'—'}</td><td>{row.date!=null&&Number.isFinite(row.date)?new Date(row.date*1000).toLocaleDateString('ru-RU'):'—'}</td></tr>)}
   </tbody></table></div>
  </div>}
 </details>;
}
