import {memo} from 'react';
import {modelLabel} from '../state/model-label';
import type {Message,Delegation} from '../api/types';
import {Markdown} from './Markdown';
import {activityOpen} from '../state/history-layout';
import {CopyAction,MessageTime,MessageUsage,useHistoryDisclosure} from './MessageMeta';
import {SavedTool,LiveToolPreview} from './ToolDetails';
type LiveTool=NonNullable<Delegation['live_tools']>[number];

const Thinking=memo(function Thinking({message,id,labels}:{message:Message;id:string;labels?:Record<string,string>}){
  const [open,setOpen]=useHistoryDisclosure(id,false);
  return <details className="project-thinking" open={open} onToggle={e=>setOpen(e.currentTarget.open)}><summary>{message.model?'Размышления · '+modelLabel(message.model,labels):'Размышления модели'}</summary>{open&&<><p>{message.thinking}</p>{!message.text?.trim()&&<MessageUsage message={message}/>}</>}</details>;
});
export const Activity=memo(function Activity({id,entries,working,labels,liveTools}:{id:string;entries:Message[];working:boolean;labels?:Record<string,string>;liveTools?:Record<string,LiveTool>}){
  const [manual,setManual]=useHistoryDisclosure(id);
  const open=activityOpen(working,manual);
  const tools=entries.flatMap(m=>m.tool?[m.tool]:[]);
  const pending=tools.filter(t=>t.status==='pending').length,errors=tools.filter(t=>t.status==='error').length;
  return <section className="react-message compute-activity" data-role="activity"><details className="project-activity" open={open}>
    <summary onClick={event=>{event.preventDefault();setManual(!open);}}><span className="project-activity-label">Действия · {entries.length}</span><span className="project-activity-status" data-error={errors>0}>{[pending?'В работе: '+pending:'',errors?'Ошибки: '+errors:'',!pending&&!errors?tools.length+' инструментов':''].filter(Boolean).join(' · ')}</span></summary>
    {open&&<div className="project-activity-rows">{entries.map((message,index)=>message.tool?(liveTools?.[message.tool.id]?<LiveToolPreview key={message.tool.id} tool={liveTools[message.tool.id]}/>:<SavedTool key={message.tool.id} message={message}/>):<Thinking key={'thinking:'+index} id={id+':thinking:'+(message.timestamp??index)} message={message} labels={labels}/>)}</div>}
  </details></section>;
});
export const HistoryMessage = memo(function HistoryMessage({ message,id,reuse,labels,liveTool }: { message: Message;id:string;reuse?:(text:string)=>void;labels?:Record<string,string>;liveTool?:LiveTool }) {
  if(message.tool)return <section className="react-message compute-activity" data-role="tool">{liveTool?<LiveToolPreview tool={liveTool}/>:<SavedTool message={message}/>}</section>;
  if(message.role==='assistant'&&!message.text?.trim()&&message.thinking)return <section className="react-message compute-activity" data-role="thinking"><Thinking id={id+':thinking'} message={message} labels={labels}/></section>;
  const author=message.role==='assistant'?((message.model?modelLabel(message.model,labels):'')||'Lyra'):message.origin==='orchestrator'?'Оркестратор':message.origin==='lyra'?'Lyra · Следующий шаг':'';
  return <section className="react-message compute-history-message" data-role={message.role} data-origin={message.origin}>
    <MessageTime message={message}/>{author&&<strong className="compute-message-author">{author}</strong>}
    {message.thinking&&<Thinking id={id+':thinking'} message={message} labels={labels}/>}
    {message.text&&(message.role==='assistant'||message.role==='user'?<Markdown source={message.text}/>:<p className="react-message-text">{message.text}</p>)}
    {message.role==='assistant'&&message.text&&<MessageUsage message={message}/>}
    {message.text&&(message.role==='assistant'||message.role==='user')&&<div className="compute-message-actions"><CopyAction text={message.text} label="Копировать сообщение"/>{message.role==='user'&&reuse&&<button type="button" className="copy-action" title="Повторить в поле ввода" aria-label="Повторить в поле ввода" onClick={()=>reuse(message.text!)}><svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M3 9h12a6 6 0 0 1 0 12M3 9l5-5M3 9l5 5"/></svg></button>}</div>}
  </section>;
});

