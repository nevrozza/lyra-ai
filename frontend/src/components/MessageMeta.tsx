import {useState,useEffect,useRef,createContext,useContext,useId,type ReactNode} from 'react';
import type {Message} from '../api/types';
export function CopyAction({text,label='Копировать'}:{text:string;label?:string}){
  const [status,setStatus]=useState(''),timer=useRef<ReturnType<typeof setTimeout>|undefined>(undefined);
  useEffect(()=>()=>clearTimeout(timer.current),[]);
  return <button type="button" className="copy-action" title={status||label} aria-label={status||label} onClick={async()=>{try{await navigator.clipboard.writeText(text);setStatus('Скопировано');}catch{setStatus('Не удалось скопировать');}clearTimeout(timer.current);timer.current=setTimeout(()=>setStatus(''),1600);}}><svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{status==='Скопировано'?<path d="m5 12 4 4L19 6"/>:<><rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></>}</svg></button>;
}
export function MessageTime({message}:{message:Message}){
  if(message.timestamp==null)return null;
  const date=new Date(message.timestamp);if(!Number.isFinite(date.getTime()))return null;
  const end=message.tool?.finished_at==null?null:new Date(message.tool.finished_at);
  const title=end&&Number.isFinite(end.getTime())?'Вызов: '+date.toLocaleString('ru-RU')+'\nРезультат: '+end.toLocaleString('ru-RU'):date.toLocaleString('ru-RU');
  return <time className="project-message-time" title={title} aria-label={title} dateTime={date.toISOString()}>{date.toLocaleTimeString('ru-RU',{hour:'2-digit',minute:'2-digit'})}</time>;
}
export function MessageUsage({message,durationMs}:{message:Message;durationMs?:number}){
  const u=message.usage;
  const parts=[...(typeof u?.input_tokens==='number'&&Number.isFinite(u.input_tokens)?['Вход: '+u.input_tokens.toLocaleString('ru-RU')]:[]),...(typeof u?.output_tokens==='number'&&Number.isFinite(u.output_tokens)?['Выход: '+u.output_tokens.toLocaleString('ru-RU')]:[])];
  if(parts.length)parts[parts.length-1]+=' ток.';
  if(durationMs!=null&&Number.isFinite(durationMs)&&durationMs>=0)parts.push('Время: '+formatExecutionDuration(durationMs));
  return parts.length?<small className="project-message-usage" title="Токены по доступным отчётам модели; время выполнения без очереди и финального отчёта.">{parts.join(' · ')}</small>:null;
}

// Preferences only, never retain message contents. Namespace by guarded scope/chat.
export const HistoryDisclosureContext=createContext('');
const disclosures=new Map<string,boolean>();
export function useHistoryDisclosure(id:string,initial?:boolean){
 const scope=useContext(HistoryDisclosureContext);
 const key=JSON.stringify([scope,id]);
 const [open,setOpen]=useState<boolean|undefined>(()=>disclosures.get(key)??initial);
 function change(next:boolean){setOpen(next);disclosures.delete(key);disclosures.set(key,next);while(disclosures.size>512)disclosures.delete(disclosures.keys().next().value!);}
 return [open,change] as const;
}

export function formatExecutionDuration(ms:number){const s=Math.floor(ms/1000);return ms<1000?Math.round(ms)+' мс':s<60?s+' с':s<3600?Math.floor(s/60)+' мин '+s%60+' с':Math.floor(s/3600)+' ч '+Math.floor(s%3600/60)+' мин '+s%60+' с';}

/** Bounded, animated disclosure shared by streaming and saved reasoning. */
export function ThinkingDisclosure({label,open,onOpenChange,children}:{label:string;open:boolean;onOpenChange(next:boolean):void;children:ReactNode}){
 const id=useId();
 return <div className="project-thinking" data-open={open}>
  <button type="button" className="project-thinking-toggle" aria-expanded={open} aria-controls={id} onClick={()=>onOpenChange(!open)} title={open?'Свернуть размышления':'Раскрыть размышления'}>
   <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m6 3.5 4.5 4.5L6 12.5"/></svg><span>{label}</span>
  </button>
  <div id={id} className="project-thinking-disclosure" aria-hidden={!open} inert={!open}>
   <div className="project-thinking-clip"><div className="project-thinking-scroll" tabIndex={open?0:-1} role="region" aria-label={label}>{children}</div></div>
  </div>
 </div>;
}
