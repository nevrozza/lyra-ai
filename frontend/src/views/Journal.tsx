import { useState,useMemo } from 'react';
import { useQuery } from '@tanstack/react-query';
import { readScoped } from '../api/read';
import { scopeKey,type Scope } from '../api/scope';
import { useProjectScope,useScopedSnapshot } from '../state/connections';
import { QueryState } from '../components/QueryState';
interface Event {id:number;call:number;at_ms:number;kind:string;title:string;text:string;status?:string}
interface JournalView {sessions:{id:number;title:string;started_at:number;calls:number;active:number;errors:number}[];selected:number|null;calls:{id:number;tool:string;model?:string;started_at:number;duration_ms?:number;status:string}[];events:Event[];omitted_events:boolean;omitted_calls:boolean;recent:{total:number;by_tool:Record<string,number>}}
const labels:Record<string,string>={waiting:'Ждёт подтверждения',running:'В работе',ok:'Готово',error:'Ошибка'};
export function Journal(){
  const scope=useProjectScope();
  return <section className="panel"><header className="panel-header"><h2>Журнал MCP</h2><span className="secondary">{scope?.kind==='client'?'Lyra Client':'Этот компьютер'}</span></header>
    <div className="panel-body">{scope?<JournalScope key={JSON.stringify(scopeKey(scope))} scope={scope}/>:<p className="secondary">Устройство недоступно.</p>}</div></section>;
}
function JournalScope({scope}:{scope:Scope}){
  const [selected,setSelected]=useState<number>();
  const online=!!useScopedSnapshot(scope);
  const query=useQuery({queryKey:[...scopeKey(scope),'journal',selected??'latest'],enabled:online,queryFn:({signal})=>readScoped<JournalView>(scope,selected===undefined?'/sessions':'/sessions?selected='+selected,signal),refetchInterval:15000,gcTime:60000});
  const data=query.data;
  const grouped=useMemo(()=>{const map=new Map<number,Event[]>();for(const event of data?.events??[]){const list=map.get(event.call)??[];list.push(event);map.set(event.call,list);}return map;},[data?.events]);
  if(!online)return <p className="secondary">Журнал недоступен без соединения.</p>;
  return <QueryState data={data} pending={query.isPending} error={query.error}>{data&&<div className="react-editor-body">
    <p>За 15 минут: {data.recent.total} вызовов</p>
    <details><summary>По инструментам</summary>{Object.entries(data.recent.by_tool).sort((a,b)=>b[1]-a[1]).map(([name,n])=><div className="react-batch-entry" key={name}><span>{name}</span><strong>{n}</strong></div>)}</details>
    <select aria-label="Сессия" value={data.selected??''} onChange={event=>setSelected(Number(event.target.value))}>{!data.sessions.length&&<option value="">Нет сессий</option>}{data.sessions.map(session=><option key={session.id} value={session.id}>{session.title} · {session.calls} вызовов · {new Date(session.started_at).toLocaleTimeString('ru-RU')}</option>)}</select>
    {(data.omitted_calls||data.omitted_events)&&<p className="secondary">Старые записи и детали ограничены.</p>}
    {data.calls.map(call=><details key={data.selected+':'+call.id} className="session-call" data-status={call.status}><summary>{call.tool} · {labels[call.status]??call.status} {call.duration_ms!=null&&'· '+(call.duration_ms/1000).toFixed(1)+' с'}</summary>
      <p className="secondary">{call.model}</p>{(grouped.get(call.id)??[]).map(event=><EventDetails key={event.id} event={event}/>)}</details>)}
  </div>}</QueryState>;
}
function EventDetails({event}:{event:Event}){
  const [open,setOpen]=useState(false);
  return <details className="session-call-event" onToggle={e=>setOpen(e.currentTarget.open)}><summary>{event.title} · {labels[event.status??'']??event.kind}</summary>
    {open&&<><button type="button" className="unload" onClick={()=>void navigator.clipboard.writeText(event.text).catch(()=>{})}>Копировать</button><pre className="react-message-text">{event.text}</pre></>}
  </details>;
}
