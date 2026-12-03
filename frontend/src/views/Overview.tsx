import {useEffect,useRef,useState,type CSSProperties,type PointerEvent,type KeyboardEvent} from 'react';
import {useMetrics} from '../state/metrics';
import {defaultOverviewWidths,parseOverviewWidths,resizeOverviewWidths,type OverviewWidths} from '../state/overview-layout';
import {useModelActivity} from '../state/use-model-activity';
import {useConnection,usePairing} from '../state/connections';
import {useUi} from '../state/ui';
import {loadedModel} from './ModelDetails';
import type {View} from '../state/navigation';

export function Overview(){
 const metrics=useMetrics(),data=metrics.data;
 const [widths,setWidths]=useState<OverviewWidths>(()=>{try{return parseOverviewWidths(localStorage.getItem('lyra.layout.overview-widths'));}catch{return defaultOverviewWidths;}});
 const revision=useUi(state=>state.layoutRevision),seen=useRef(revision);
 useEffect(()=>{if(seen.current!==revision){seen.current=revision;setWidths(defaultOverviewWidths);}},[revision]);
 const grid=useRef<HTMLDivElement>(null);
 const drag=useRef<{pointer:number;index:0|1;x:number;widths:OverviewWidths;available:number;columns:2|3}|null>(null);
 function commit(next:OverviewWidths){setWidths(next);try{localStorage.setItem('lyra.layout.overview-widths',JSON.stringify(next));}catch{}}
 function dimensions(){
   const node=grid.current;if(!node)return;
   const columns:2|3=matchMedia('(min-width:1101px)').matches?3:2;
   return {columns,available:node.clientWidth-(columns-1)*16};
 }
 function divider(index:0|1,label:string){
   function pointerDown(event:PointerEvent<HTMLDivElement>){
     if(event.button!==0||!event.isPrimary)return;
     const bounds=dimensions();if(!bounds||bounds.available<=0)return;
     event.preventDefault();
     drag.current={pointer:event.pointerId,index,x:event.clientX,widths,...bounds};
     event.currentTarget.setPointerCapture(event.pointerId);
   }
   function pointerMove(event:PointerEvent<HTMLDivElement>){
     const d=drag.current;if(!d||d.pointer!==event.pointerId||d.index!==index||!event.currentTarget.hasPointerCapture(event.pointerId))return;
     commit(resizeOverviewWidths(d.widths,index,event.clientX-d.x,d.available,d.columns));
   }
   function keyboard(event:KeyboardEvent<HTMLDivElement>){
     if(event.key==='Home'){event.preventDefault();commit(defaultOverviewWidths);return;}
     if(event.key!=='ArrowLeft'&&event.key!=='ArrowRight')return;
     const bounds=dimensions();if(!bounds||bounds.available<=0)return;
     event.preventDefault();
     commit(resizeOverviewWidths(widths,index,(event.key==='ArrowLeft'?-1:1)*(event.shiftKey?40:10),bounds.available,bounds.columns));
   }
   return <div className={'lyra-layout-divider lyra-overview-divider lyra-overview-divider-'+index} role="separator" aria-label={label} aria-orientation="vertical" aria-valuenow={Math.round(100*widths[index]/(widths[index]+widths[index+1]))} tabIndex={0} title="Перетащить для изменения ширины; двойной щелчок — сброс" onPointerDown={pointerDown} onPointerMove={pointerMove} onLostPointerCapture={event=>{if(drag.current?.pointer===event.pointerId)drag.current=null;}} onKeyDown={keyboard} onDoubleClick={()=>commit(defaultOverviewWidths)}/>;
 }
 const run=useModelActivity(),pairing=usePairing();
 const online=useConnection(state=>state.online);
 const navigate=useUi(state=>state.navigate);
 const names=data?[...new Set([...(data.installed_models??data.cached_ollama_models??[]),...data.inference_models])].filter(name=>loadedModel(name,data)): [];
 const go=(view:View,label:string)=><button type="button" className="unload" onClick={()=>navigate(view)}>{label} →</button>;
 return <div ref={grid} className="lyra-overview-summary" style={{'--overview-left':widths[0]+'fr','--overview-middle':widths[1]+'fr','--overview-right':widths[2]+'fr'} as CSSProperties}>
   <section className="panel"><header className="panel-header"><h2>Ресурсы</h2>{go('system','Подробнее')}</header><div className="panel-body react-editor-body">{data?<>{[['CPU',data.cpu_percent],['RAM',data.ram&&data.ram.total>0?data.ram.used/data.ram.total*100:null],...data.gpus.flatMap(gpu=>[[gpu.name,gpu.load],['VRAM',gpu.vram&&gpu.vram.total>0?gpu.vram.used/gpu.vram.total*100:null]])].map(([label,value],i)=><div className="metric" key={i}><span>{label}</span><output>{typeof value==='number'?Math.round(value)+'%':'—'}</output>{typeof value==='number'&&<meter min={0} max={100} value={Math.max(0,Math.min(100,value))} aria-label={String(label)}/>}</div>)}</>:<p className="secondary">Ожидаем метрики</p>}</div></section>
   {divider(0,"Ширина ресурсов и моделей")}
   <div className="react-model-side">
     <section className="panel"><header className="panel-header"><h2>Модели и бенчмарки</h2>{go('models','Открыть')}</header><div className="panel-body react-editor-body">
       <div className="lyra-engine-summary"><span>Ollama</span><strong>{!data||!online||metrics.isError?'—':data.installed_models!==null?'В сети':'Недоступен'}</strong></div>
       <div className="lyra-engine-summary"><span>RustingStrata</span><strong>{!data||!online||metrics.isError?'—':data.rustingstrata_catalog_online?'В сети':'Недоступен'}</strong></div>
       <div className="lyra-engine-summary"><span>Модели в памяти</span><strong>{data?names.length:'—'}</strong></div>
       {names.map(name=><p className="secondary" key={name}>{data?.inference_model_labels?.[name]??name.replace(/^rustingstrata::/,'')}</p>)}
       <div className="lyra-engine-summary"><span>Бенчмарк</span><strong>{!run?'—':run.benchmark_running?'Выполняется':'Не запущен'}</strong></div>
       {run?.benchmark_batch?.active&&<progress value={run.benchmark_batch.entries.filter(e=>!['pending','running'].includes(e.state)).length} max={Math.max(1,run.benchmark_batch.entries.length)}/>}
       {metrics.isError&&<p className="secondary">Последние доступные данные</p>}
     </div></section>
     <section className="panel"><header className="panel-header"><h2>Устройства</h2>{go('system','Подключения')}</header><div className="panel-body react-editor-body"><div className="lyra-engine-summary"><span>Compute</span><strong>{online?'В сети':'Нет связи'}</strong></div><div className="lyra-engine-summary"><span>{pairing.data?.device_name||'Lyra Client'}</span><strong>{!online||pairing.isError||!pairing.data?'—':pairing.data.client_ready?'В сети':'Не подключён'}</strong></div></div></section>
   </div>
   {divider(1,"Ширина моделей и активности")}
   <section className="panel lyra-overview-activity"><header className="panel-header"><h2>Активность</h2>{go('tools','Инструменты')}</header><div className="panel-body react-editor-body"><div className="lyra-engine-summary"><span>Локальные задачи</span><strong>{run?Object.keys(run.delegations).length:'—'}</strong></div>{Object.entries(run?.delegations??{}).map(([id,task])=><div key={id}><strong>{task.model.replace(/^rustingstrata::/,'')}</strong><p className="secondary">{task.phase==='generating'?'Генерация':task.phase==='awaiting_first_token'?'Ожидание первого токена':'Выполнение'}</p></div>)}<p className="secondary">Журнал оркестратора, MCP-серверы и скиллы — во вкладке инструментов.</p></div></section>
 </div>;
}
