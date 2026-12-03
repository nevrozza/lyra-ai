import { CollapsiblePanel } from '../components/PanelCollapse';
import { useState,useMemo } from 'react';
import { useQuery } from '@tanstack/react-query';
import { readScoped } from '../api/read';
import { scopeKey,type Scope } from '../api/scope';
import { useProjectScope,useScopedSnapshot } from '../state/connections';
interface Event {id:number;call:number;at_ms:number;kind:string;title:string;text:string;status?:string}
interface JournalView {sessions:{id:number;title:string;started_at:number;calls:number;active:number;errors:number}[];selected:number|null;calls:{id:number;tool:string;model?:string;started_at:number;duration_ms?:number;status:string}[];events:Event[];omitted_events:boolean;omitted_calls:boolean;recent:{total:number;by_tool:Record<string,number>}}
const labels:Record<string,string>={waiting:'Ждёт подтверждения',running:'В работе',ok:'Готово',error:'Ошибка'};
export function Journal(){
  const scope=useProjectScope();
  return <CollapsiblePanel name="sessions-title" title="MCP-вызовы оркестратора" className="tool-panel" bodyClass="sessions-body" actions={<span className="secondary">{scope?.kind==='client'?'Lyra Client':'Этот компьютер'}</span>}>{scope?<JournalScope key={JSON.stringify(scopeKey(scope))} scope={scope}/>:<JournalPlaceholder title="Журнал недоступен" description="Устройство недоступно." state="error"/>}</CollapsiblePanel>;
}
function JournalScope({scope}:{scope:Scope}){
  const [selected,setSelected]=useState<number>();
  const online=!!useScopedSnapshot(scope);
  const query=useQuery({queryKey:[...scopeKey(scope),'journal',selected??'latest'],enabled:online,queryFn:({signal})=>readScoped<JournalView>(scope,selected===undefined?'/sessions':'/sessions?selected='+selected,signal),refetchInterval:15000,gcTime:60000});
  const data=query.data;
  const grouped=useMemo(()=>{const map=new Map<number,Event[]>();for(const event of data?.events??[]){const list=map.get(event.call)??[];list.push(event);map.set(event.call,list);}return map;},[data?.events]);
  if(!online)return <JournalPlaceholder title="Журнал недоступен" description="Ожидаем подключение к Lyra." state="loading"/>;
  if(query.isError)return <JournalPlaceholder title="Не удалось загрузить журнал" description={query.error.message} state="error"/>;
  if(!data)return <JournalPlaceholder title="Загружаем журнал" description="Ожидаем данные от Lyra." state="loading"/>;
  return <>
    <details className="session-recent"><summary><span className="session-recent-metric"><strong>{data.recent.total}</strong><span>Вызовов за 15 мин</span></span><span className="session-recent-label">По инструментам</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
      <ul className="compute-recent-tools">{Object.entries(data.recent.by_tool).sort((a,b)=>b[1]-a[1]).map(([name,n])=><li key={name}><span>{name}</span><strong>{n}</strong></li>)}{!Object.keys(data.recent.by_tool).length&&<li>Нет вызовов за этот период</li>}</ul><p className="secondary">Все MCP-вызовы оркестратора с момента запуска Lyra в пределах окна.</p></details>
    {!data.sessions.length&&<JournalPlaceholder title="Пока нет вызовов" description="Здесь появятся группы вызовов оркестратора." state="empty"/>}
    <ul className="session-list" aria-label="Группы MCP-вызовов оркестратора">{data.sessions.map(session=><li key={session.id}><button type="button" aria-pressed={data.selected===session.id} onClick={()=>setSelected(session.id)}><strong>{session.title}</strong><span className="session-meta"><time>{clock(session.started_at)}</time><span>Вызовов: {session.calls}</span>{!!session.active&&<span>В работе: {session.active}</span>}{!!session.errors&&<span>Ошибки: {session.errors}</span>}</span></button></li>)}</ul>
    {data.selected!=null&&<><div className="session-log-heading"><span>Вызовы группы</span><span className="secondary">Новые сверху</span></div>
    {(data.omitted_calls||data.omitted_events)&&<p className="secondary">Старые записи и детали ограничены.</p>}
    <ol className="session-events" aria-label="MCP-вызовы от новых к старым">{[...data.calls].sort((a,b)=>b.started_at-a.started_at).map(call=><li key={data.selected+':'+call.id}><CallDetails call={call} events={grouped.get(call.id)??[]} startedAt={data.sessions.find(s=>s.id===data.selected)?.started_at??call.started_at}/></li>)}</ol></>}
  </>;
}
const clock=(ms:number)=>Number.isFinite(ms)?new Date(ms).toLocaleTimeString('ru-RU'):'—';
function CallDetails({call,events,startedAt}:{call:JournalView['calls'][number];events:Event[];startedAt:number}){
  const [open,setOpen]=useState(false);
  return <details className="session-call" data-status={call.status} open={open} onToggle={e=>setOpen(e.currentTarget.open)}><summary><time>{clock(call.started_at)}</time><span className="session-call-title"><span>{call.tool}{call.model&&<small>{call.model}</small>}</span></span><span className="session-call-end"><span className="session-event-status">{labels[call.status]??call.status}</span>{call.duration_ms!=null&&<small>{call.duration_ms<1000?call.duration_ms+' мс':(call.duration_ms/1000).toFixed(1)+' с'}</small>}</span></summary>
    {open&&<div className="session-call-body">{!events.some(e=>e.kind==='mcp'&&e.status==='running')&&<p className="secondary">Часть деталей уже вытеснена из журнала.</p>}{events.map(event=><EventDetails key={event.id} event={event} startedAt={startedAt}/>)}</div>}</details>;
}
function EventDetails({event,startedAt}:{event:Event;startedAt:number}){
  const [open,setOpen]=useState(false);
  return <details className="session-call-event" onToggle={e=>setOpen(e.currentTarget.open)}><summary>{clock(startedAt+event.at_ms)} · {event.title} · {labels[event.status??'']??event.kind}</summary>
    {open&&<><button type="button" className="unload" onClick={()=>void navigator.clipboard.writeText(event.text).catch(()=>{})}>Копировать</button><pre className="react-message-text">{event.text}</pre></>}
  </details>;
}

function JournalPlaceholder({title,description,state}:{title:string;description:string;state:'loading'|'empty'|'error'}){return <div className="empty-state empty-state-compact" role="status" data-state={state}><span className="empty-state-icon"><svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M3 12h4l3-7 4 14 3-7h4"/></svg></span><div className="empty-state-copy"><strong>{title}</strong><p>{description}</p></div></div>;}
