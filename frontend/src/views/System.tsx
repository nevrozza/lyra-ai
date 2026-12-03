import {useEffect,useState} from 'react';
import {useConnection} from '../state/connections';
import {useSetting} from '../state/model-data';
import type { CSSProperties } from 'react';
import type { Memory, Metrics } from '../api/types';
import { useMetrics, useMetricHistory } from '../state/metrics';
import { RamDetails } from './RamDetails';
import { CollapsiblePanel } from '../components/PanelCollapse';
import { QueryState } from '../components/QueryState';
import { EngineStartup, ResourceSettings } from './SystemSettings';
import { HostConnection, RuntimeSettings, LauncherSettings } from './OwnerSettings';

const gib = (value: number) => (value / 2 ** 30).toFixed(1);
function Usage({ name, percent, text }: { name: string; percent: number | null; text?: string }) {
  return <div className="metric"><span>{name}</span><output>{text ?? (percent == null ? '—' : Math.round(percent) + '%')}</output>
    {percent != null && <meter min={0} max={100} value={Math.min(100, Math.max(0, percent))} aria-label={name} data-motion-meter="" style={{'--meter-fill':Math.min(100,Math.max(0,percent))+'%'} as CSSProperties}/>}</div>;
}
function VramUsage({value,models,gpuCount,limit}:{value:Memory|null;models:Metrics['models'];gpuCount:number;limit?:number}){
  if(!value||!Number.isFinite(value.used)||!Number.isFinite(value.total)||value.total<=0||value.used<0||value.used>value.total)return <Usage name="VRAM" percent={null} text="—"/>;
  const reported=(models??[]).reduce((sum,m)=>sum+(typeof m.size_vram==='number'&&Number.isFinite(m.size_vram)&&m.size_vram>0?m.size_vram:0),0);
  const attributed=gpuCount===1&&reported>0&&reported<=value.used?reported:0;
  const segments=[...(attributed?[{kind:'ollama',label:'Ollama (по отчёту)',bytes:attributed}]:[]),{kind:'used',label:attributed?'Остальная занятая VRAM':'Занято',bytes:value.used-attributed},{kind:'free',label:'Свободно',bytes:value.total-value.used}];
  return <div className="metric"><span>VRAM</span><output>{gib(value.used)} / {gib(value.total)} GiB</output><div className="vram-segments"><div className="vram-segment-bar lyra-limit-bar" aria-hidden="true">{limit!=null&&<span className="lyra-limit-marker" style={{left:Math.max(0,Math.min(100,limit))+'%'}}/>}{segments.map(s=><span key={s.kind} data-kind={s.kind} style={{flexBasis:100*s.bytes/value.total+'%'}}/>)}</div><div className="vram-segment-legend">{segments.map(s=><span key={s.kind} data-kind={s.kind}>{s.label}: {gib(s.bytes)} GiB</span>)}</div>{limit!=null&&<span className="secondary">Лимит Auto: {limit}%</span>}</div></div>;
}
function HistoryBars(){
  const samples=useMetricHistory(state=>state.samples);
  return <div className="metric-history-panel" aria-label="История нагрузки за последние замеры">
    {(['ram','gpu','vram'] as const).map(kind=><div className="compute-history-cell" key={kind}><span className="secondary">{kind==='ram'?'История RAM':kind==='gpu'?'История GPU (макс.)':'История VRAM (макс.)'}</span><div className="metric-history" aria-hidden="true">{samples.map((sample,i)=><span key={i} data-missing={sample[kind]==null} style={{'--history-height':Math.min(100,Math.max(0,sample[kind]??0))+'%'} as CSSProperties}/>)}</div></div>)}
  </div>;
}
export function SystemHardware() {
  const metrics = useMetrics();
  const data = metrics.data;
  const online=useConnection(state=>state.online);
  const limits=useSetting<{vram_percent:number;ram_percent:number}>('resources','/model/resources').data;
  const [now,setNow]=useState(Date.now);
  useEffect(()=>{const timer=setInterval(()=>setNow(Date.now()),5000);return()=>clearInterval(timer);},[]);
  return <CollapsiblePanel name="system" title="Система" className="system-panel" bodyClass="system" actions={<span className="metrics-freshness" role="status" title={data?new Date(metrics.dataUpdatedAt).toLocaleString('ru-RU'):undefined} data-state={!online||metrics.isError?'stale':data?'fresh':'waiting'}>{!online||metrics.isError?data?'Данные '+Math.max(0,Math.floor((now-metrics.dataUpdatedAt)/1000))+' с назад':'Нет данных':data?'Данные получены':'Ожидаем данные'}</span>}>
      <QueryState data={data} pending={metrics.isPending} error={metrics.error}>
        {data && <div className="react-system-grid">
          <div className="system-host"><div className="gpu-heading"><strong>CPU / RAM</strong></div>
            <Usage name="CPU" percent={data.cpu_percent}/><RamDetails value={data.ram} limit={limits?.ram_percent}/>{limits&&<span className="secondary">Лимит Auto RAM: {limits.ram_percent}%</span>}</div>
          <div className="compute-gpus">{data.gpus.map((gpu, index) => <div className="gpu" key={gpu.name + ':' + index}>
            <div className="gpu-heading"><strong>{gpu.name}</strong><output aria-label="Температура GPU">{gpu.temperature==null?'—':gpu.temperature+' °C'}</output></div>
            <Usage name="GPU" percent={gpu.load}/><VramUsage value={gpu.vram} models={data.models} gpuCount={data.gpus.length} limit={limits?.vram_percent}/>
          </div>)}
          {!data.gpus.length&&<p className="secondary gpu-empty">Данные NVIDIA GPU недоступны.</p>}</div><HistoryBars/>
        </div>}
      </QueryState>
      {!metrics.isError&&!!data?.models?.some(m=>typeof m.size==='number'&&typeof m.size_vram==='number'&&m.size_vram>=0&&m.size>m.size_vram)&&<p className="memory-warning system-memory-warning">Память раннеров по отчёту Ollama{'\n'}{data.models.flatMap(m=>typeof m.size==='number'&&typeof m.size_vram==='number'&&m.size_vram>=0&&m.size>m.size_vram?[m.name+' · ≈ '+gib(m.size-m.size_vram)+' GiB в ОЗУ, '+gib(m.size_vram)+' GiB в VRAM']:[]).join('\n')}</p>}
      <EngineStartup/><ResourceSettings data={data}/>
  </CollapsiblePanel>;
}
export function System(){return <div className="compute-system-layout"><div className="react-model-side"><SystemHardware/><RuntimeSettings/></div><div className="react-model-side"><HostConnection/><LauncherSettings/></div></div>;}
