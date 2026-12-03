import {useMetrics} from '../state/metrics';
import {useModelActivity} from '../state/use-model-activity';
import {useConnection,usePairing} from '../state/connections';
import {useUi} from '../state/ui';
import {SystemHardware} from './System';
import {Journal} from './Journal';
import {loadedModel} from './ModelDetails';
import type {View} from '../state/navigation';

export function Overview(){
 const metrics=useMetrics(),data=metrics.data;
 const run=useModelActivity(),pairing=usePairing();
 const online=useConnection(state=>state.online);
 const navigate=useUi(state=>state.navigate);
 const names=data?[...new Set([...(data.installed_models??data.cached_ollama_models??[]),...data.inference_models])].filter(name=>loadedModel(name,data)): [];
 const go=(view:View,label:string)=><button type="button" className="unload" onClick={()=>navigate(view)}>{label} →</button>;
 return <div className="lyra-overview-summary">
   <div><SystemHardware/>{go('system','Настройки системы')}</div>
   <div className="react-model-side">
     <section className="panel"><header className="panel-header"><h2>Модели и бенчмарки</h2>{go('models','Открыть')}</header><div className="panel-body react-editor-body">
       <div className="lyra-engine-summary"><span>Ollama</span><strong>{!data?'—':data.installed_models!==null?'В сети':'Недоступен'}</strong></div>
       <div className="lyra-engine-summary"><span>RustingStrata</span><strong>{!data?'—':data.rustingstrata_catalog_online?'В сети':'Недоступен'}</strong></div>
       <div className="lyra-engine-summary"><span>Модели в памяти</span><strong>{data?names.length:'—'}</strong></div>
       {names.map(name=><p className="secondary" key={name}>{data?.inference_model_labels?.[name]??name.replace(/^rustingstrata::/,'')}</p>)}
       <div className="lyra-engine-summary"><span>Бенчмарк</span><strong>{!run?'—':run.benchmark_running?'Выполняется':'Не запущен'}</strong></div>
       {run?.benchmark_batch?.active&&<progress value={run.benchmark_batch.entries.filter(e=>!['pending','running'].includes(e.state)).length} max={Math.max(1,run.benchmark_batch.entries.length)}/>}
       {metrics.isError&&<p className="secondary">Последние доступные данные</p>}
     </div></section>
     <section className="panel"><header className="panel-header"><h2>Устройства</h2>{go('system','Подключения')}</header><div className="panel-body react-editor-body"><div className="lyra-engine-summary"><span>Compute</span><strong>{online?'В сети':'Нет связи'}</strong></div><div className="lyra-engine-summary"><span>{pairing.data?.device_name||'Lyra Client'}</span><strong>{pairing.isError?'—':pairing.data?.client_ready?'В сети':'Не подключён'}</strong></div></div></section>
   </div>
   <div className="react-model-side"><Journal/>{go('tools','MCP и скиллы')}</div>
 </div>;
}
