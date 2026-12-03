import type { CSSProperties } from 'react';
import type { Memory } from '../api/types';
import { useMetrics, useMetricHistory } from '../state/metrics';
import { QueryState } from '../components/QueryState';
import { EngineStartup, ResourceSettings } from './SystemSettings';
import { HostConnection, RuntimeSettings, LauncherSettings } from './OwnerSettings';

const gib = (value: number) => (value / 2 ** 30).toFixed(1);
function Usage({ name, percent, text }: { name: string; percent: number | null; text?: string }) {
  return <div className="metric"><span>{name}</span><output>{text ?? (percent == null ? '—' : Math.round(percent) + '%')}</output>
    {percent != null && <meter min={0} max={100} value={Math.min(100, Math.max(0, percent))} aria-label={name}/>}</div>;
}
function MemoryUsage({ name, value }: { name: string; value: Memory | null }) {
  return <Usage name={name} percent={value && value.total > 0 ? 100 * value.used / value.total : null}
    text={value ? gib(value.used) + ' / ' + gib(value.total) + ' GiB' : '—'}/>;
}
function HistoryBars(){
  const samples=useMetricHistory(state=>state.samples);
  return <div className="metric-history-panel" aria-label="История нагрузки за последние замеры">
    {(['ram','gpu'] as const).map(kind=><div className="compute-history-cell" key={kind}><span className="secondary">{kind==='ram'?'История RAM':'История GPU (макс.)'}</span><div className="metric-history" aria-hidden="true">{samples.map((sample,i)=><span key={i} data-missing={sample[kind]==null} style={{'--history-height':Math.min(100,Math.max(0,sample[kind]??0))+'%'} as CSSProperties}/>)}</div></div>)}
  </div>;
}
export function System() {
  const metrics = useMetrics();
  const data = metrics.data;
  return <div className="compute-system-layout"><div className="react-model-side"><section className="panel system-panel">
    <header className="panel-header"><h2>Система</h2><span className="metrics-freshness" data-state={metrics.isError?'stale':data?'fresh':'waiting'}>{metrics.isError?'Последние данные':data?'Данные получены':'Ожидаем данные'}</span></header>
    <div className="panel-body system">
      <QueryState data={data} pending={metrics.isPending} error={metrics.error}>
        {data && <div className="react-system-grid">
          <div className="system-host"><div className="gpu-heading"><strong>CPU / RAM</strong></div>
            <Usage name="CPU" percent={data.cpu_percent}/><MemoryUsage name="RAM" value={data.ram}/></div>
          {data.gpus.map((gpu, index) => <div className="gpu" key={gpu.name + ':' + index}>
            <div className="gpu-heading"><strong>{gpu.name}</strong><output aria-label="Температура GPU">{gpu.temperature==null?'—':gpu.temperature+' °C'}</output></div>
            <Usage name="GPU" percent={gpu.load}/><MemoryUsage name="VRAM" value={gpu.vram}/>
          </div>)}
          <HistoryBars/>
        </div>}
      </QueryState>
    </div>
  </section><ResourceSettings data={data}/><EngineStartup/></div><div className="react-model-side"><HostConnection/><RuntimeSettings/><LauncherSettings/></div></div>;
}
