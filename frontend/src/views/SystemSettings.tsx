import { useState } from 'react';
import { Switch } from '../components/Switch';
import { PersistentDetails } from '../components/PanelCollapse';
import { QueryState } from '../components/QueryState';
import { useConnection } from '../state/connections';
import { canControlModels, ownerControls, readModel } from '../api/global';
import type { Metrics } from '../api/types';
import { useModelActivity } from '../state/use-model-activity';
import { useModelMutation, useSetting } from '../state/model-data';
import { modelBusy } from './ModelDetails';

type Startup = { ollama: boolean; rustingstrata: boolean };
export function EngineStartup() {
  const local = window.location.hostname === '127.0.0.1';
  const query = useSetting<Startup>('engine-startup', '/local/engine-startup', local);
  const action = useModelMutation('startup');
  if (!local) return null;
  const saved = query.data;
  async function toggle(engine: keyof Startup, value: boolean) {
    if (!saved) return;
    if ((await action.perform<Startup>('/local/engine-startup', { ...saved, [engine]: value })).ok) await query.refetch();
  }
  return <PersistentDetails name="engine-startup" className="model-roles system-resources">
    <summary className="compact-settings-summary"><span>Запуск вместе с Lyra</span><span className="compact-settings-value">{saved?[...(saved.ollama?['Ollama']:[]),...(saved.rustingstrata?['RS']:[])].join(' · ')||'Нет':'—'}</span></summary>
    <div className="resource-settings-form">
      <QueryState data={saved} pending={query.isPending} error={query.error}>
        {saved && <><Switch label="Ollama" checked={saved.ollama} disabled={!ownerControls() || action.pending} onChange={value => void toggle('ollama', value)}/>
          <Switch label="RustingStrata" checked={saved.rustingstrata} disabled={!ownerControls() || action.pending} onChange={value => void toggle('rustingstrata', value)}/></>}
      </QueryState>
      <p className="secondary">Применяется при следующем запуске Lyra. Запускаются только движки, без загрузки моделей.</p>
      {action.error && <p className="settings-feedback" data-error="true">{action.error}</p>}
    </div>
  </PersistentDetails>;
}

type Resources = { vram_percent: number; ram_percent: number; hybrid: boolean; collect_runtime: boolean; apply_runtime: boolean };
const gib = (n: number) => (n / 2 ** 30).toFixed(1) + ' GiB';
export function ResourceSettings({ data }: { data?: Metrics }) {
  const query = useSetting<Resources>('resources','/model/resources');
  const action = useModelMutation();
  const run = useModelActivity();
  const [draft,setDraft] = useState<Partial<Resources>>({});
  const online=useConnection(state=>state.online);
  const [exporting,setExporting]=useState(false);
  const [feedback,setFeedback]=useState('');
  async function exportAll(){
    setExporting(true);setFeedback('');
    try{const [runtime_profiles,delegation_quality]=await Promise.all([readModel<unknown>('/model/runtime-profiles'),readModel<unknown>('/model/delegation-quality')]);
      const url=URL.createObjectURL(new Blob([JSON.stringify({runtime_profiles,delegation_quality},null,2)],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download='lyra-runtime-profiles.json';a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
    }catch(error){setFeedback(error instanceof Error?error.message:String(error));}finally{setExporting(false);}
  }
  async function resetAll(){
    if(!window.confirm('Очистить всю накопленную статистику ресурсов и качества? Бенчмарки и чаты сохранятся.'))return;
    if((await action.perform('/model/runtime-profiles/reset',{model:null})).ok)setFeedback('Статистика очищена.');
  }
  const saved = query.data;
  const current = saved && { ...saved, ...draft };
  const dirty = saved && current && (Object.keys(current) as (keyof Resources)[]).some(key => current[key] !== saved[key]);
  const disabled = !canControlModels() || modelBusy(run) || action.pending;
  const patch = <K extends keyof Resources>(key: K, value: Resources[K]) => setDraft(old => ({ ...old, [key]: value }));
  return <PersistentDetails name="resource-settings" className="model-roles system-resources"><summary className="compact-settings-summary"><span>Управление ресурсами</span><span className="compact-settings-value">{dirty ? 'Есть изменения' : saved ? `VRAM ${saved.vram_percent}% · RAM ${saved.ram_percent}%` : '—'}</span></summary>
    <div className="resource-settings-form">
      <QueryState data={saved} pending={query.isPending} error={query.error}>
        {current && <form className="react-editor-body" onSubmit={async event => { event.preventDefault(); if ((await action.perform<Resources>('/model/resources', current)).ok) { await query.refetch(); setDraft({}); } }}>
          <label>Лимит VRAM · {current.vram_percent}%<input type="range" min={10} max={100} value={current.vram_percent} disabled={disabled} onChange={event => patch('vram_percent',Number(event.target.value))}/></label>
          <p className="secondary">{data?.gpus.filter(gpu => gpu.vram?.total).map(gpu => gpu.name + ': ' + gib(gpu.vram!.total * current.vram_percent / 100)).join(' · ')}</p>
          <label>Лимит RAM · {current.ram_percent}%<input type="range" min={10} max={100} value={current.ram_percent} disabled={disabled} onChange={event => patch('ram_percent',Number(event.target.value))}/></label>
          {data?.ram && <p className="secondary">До {gib(data.ram.total * current.ram_percent / 100)} · до резерва ОС</p>}
          <p className="secondary">Лимиты используются при выборе Auto и не являются жёсткими аппаратными ограничениями.</p>
          <Switch label="Гибридное размещение" checked={current.hybrid} disabled={disabled} onChange={value => patch('hybrid',value)} help="Разрешает Auto выбирать измеренные конфигурации с размещением части весов или кэша в RAM."/>
          <Switch label="Пассивное профилирование" checked={current.collect_runtime} disabled={disabled} onChange={value => patch('collect_runtime',value)} help="Собирает наблюдения ресурсов и вердикты реальных задач без дополнительных запросов к моделям."/>
          <Switch label="Учитывать статистику в Auto" checked={current.apply_runtime} disabled={disabled} onChange={value => patch('apply_runtime',value)} help="Уточняет потребности в памяти по наблюдениям, не меняет одобрение скорости."/>
          <div className="model-actions"><button className="unload" type="submit" disabled={disabled || !dirty}>Применить</button>
            <button type="button" className="unload" disabled={action.pending || query.isFetching} onClick={async()=>{if(dirty&&!window.confirm('Сбросить несохранённые изменения?'))return;await query.refetch();setDraft({});}}>Обновить</button></div>
          <PersistentDetails name="resource-statistics" className="settings-secondary-actions"><summary>Статистика всех моделей</summary><div className="model-actions"><button type="button" className="unload" disabled={!online||exporting} onClick={()=>void exportAll()}>Экспорт статистики</button><button type="button" className="unload" disabled={disabled} onClick={()=>void resetAll()}>Очистить всю статистику</button></div></PersistentDetails>
          {feedback&&<p className="secondary" role="status">{feedback}</p>}
        </form>}
      </QueryState>
      {action.error && <p className="settings-feedback" data-error="true">{action.error}</p>}
    </div>
  </PersistentDetails>;
}
