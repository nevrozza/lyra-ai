import {CompactPopover} from '../components/CompactPopover';
import {modelLabel} from '../state/model-label';
import type {ProjectTarget} from './project-targets';
export function ClientModelPicker({targets,unavailable,nodeId,model,disabled,onChange,onSettings}:{targets:ProjectTarget[];unavailable:string[];nodeId?:string;model:string;disabled?:boolean;onChange(node:string,model:string):void;onSettings():void}){
 const selected=targets.find(n=>n.id===nodeId);
 return <CompactPopover label="Выбрать модель" width={360} className="compute-model-picker" disabled={disabled||(!targets.length&&!unavailable.length)} button={<span className="compute-model-picker-name">{selected&&model?modelLabel(model,selected.labels)+' · '+selected.name:'Выбрать модель'}</span>}>
 {close=><><p className="secondary">Модель</p><div className="terminal-options">
  {targets.map(n=>{
   const sections=n.kind==='compute'?[{title:'Ollama',models:n.models.filter(m=>!m.startsWith('rustingstrata::'))},{title:'RustingStrata',models:n.models.filter(m=>m.startsWith('rustingstrata::'))}]:[{title:n.kind==='api'?'API':'Open WebUI',models:n.models}];
   return <div key={n.id} className="chat-model-section"><span className="chat-model-section-title">{n.name}</span>{sections.filter(s=>s.models.length).map(s=><div key={s.title} className="chat-model-section"><span className="chat-model-section-title">{s.title}</span>{s.models.map(m=><button type="button" key={m} title={modelLabel(m,n.labels)} aria-pressed={nodeId===n.id&&model===m} disabled={disabled} onClick={()=>{onChange(n.id,m);close();}}><span>{modelLabel(m,n.labels)}</span><span className="terminal-check" aria-hidden="true">✓</span></button>)}</div>)}</div>;
  })}
  {!!unavailable.length&&<div className="chat-model-section"><span className="chat-model-section-title">Недоступны</span>{unavailable.map(reason=><p key={reason} className="secondary">{reason}</p>)}<button type="button" onClick={()=>{close();onSettings();}}>Настройки проекта</button></div>}
 </div></>}
 </CompactPopover>;
}
