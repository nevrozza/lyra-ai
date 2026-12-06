import {useQuery} from '@tanstack/react-query';
import {useState} from 'react';
import {toolRequest,toolWritable,toolKey,useToolMutation} from '../client/agent-tools';
import {clientQueries} from '../client/state';
type Proposal={request_id:string;tool:string;status:string;arguments?:unknown;large?:boolean;size_bytes?:number;name?:string;files?:{path:string;bytes:number}[]};
function ProposalDetails({row}:{row:Proposal}){
 const [open,setOpen]=useState(false);
 const q=useQuery({queryKey:toolKey('agent-request-'+row.request_id),enabled:open&&!!row.large&&toolWritable(),gcTime:0,retry:false,staleTime:Infinity,queryFn:({signal})=>toolRequest<unknown>('/agent-tool-requests/'+encodeURIComponent(row.request_id),{signal})});
 return <details onToggle={e=>setOpen(e.currentTarget.open)}><summary>Точные параметры запроса</summary>{row.large&&<><p>{row.name} · {((row.size_bytes??0)/1024/1024).toFixed(2)} МиБ запроса</p><ul>{row.files?.map(f=><li key={f.path}>{f.path} · {f.bytes} Б</li>)}</ul>{q.isPending&&open&&<p>Загрузка параметров…</p>}{q.isError&&<p>Не удалось загрузить параметры.</p>}</>}{open&&(!row.large||q.data)&&<pre style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere',maxHeight:280,overflow:'auto'}}>{JSON.stringify(row.large?q.data?.data:row.arguments,null,2)}</pre>}</details>;
}
export function useAgentToolRequests(){
 return useQuery({queryKey:toolKey('agent-tool-requests'),enabled:toolWritable(),gcTime:0,retry:false,refetchInterval:3000,
   queryFn:({signal})=>toolRequest<Proposal[]>('/agent-tool-requests',{signal})});
}
export function AgentToolRequests({kind}:{kind:'skill'|'mcp'|'all'}){
 const q=useAgentToolRequests();
 const action=useToolMutation('agent-tool-requests');
 const [feedback,setFeedback]=useState('');
 const rows=(q.isError?[]:q.data?.data??[]).filter(r=>kind==='all'||(kind==='mcp'?r.tool.includes('mcp_server'):!r.tool.includes('mcp_server')));
 async function decide(r:Proposal,approve:boolean){
   if(!toolWritable()||action.pending)return;
   if(approve&&!window.confirm('Разрешить именно этот запрос? Сторонний MCP может запускать код с правами Client. Проверь источник и параметры.'))return;
   setFeedback('');
   const result=await action.perform<{status:string}>('/agent-tool-requests/decision',{request_id:r.request_id,approve});
   if(result.ok)setFeedback(result.data.status==='completed'?'Выполнено':result.data.status==='denied'?'Отклонено':'Не удалось выполнить запрос');
   await Promise.all(['skills','skills-groups','mcp','mcp-status'].map(key=>clientQueries.invalidateQueries({queryKey:toolKey(key)})));
 }
 if(!toolWritable())return null;
 return <>{q.isError&&<p className="settings-feedback" data-error="true">Не удалось загрузить запросы оркестратора: {q.error.message} <button type="button" className="unload" onClick={()=>void q.refetch()}>Повторить</button></p>}{!q.isPending&&!q.isError&&!rows.length&&<p className="secondary">Нет ожидающих запросов оркестратора. После перезапуска Client оркестратор должен отправить запрос заново.</p>}{rows.length>0&&<section className="skill-group"><div className="skill-group-heading"><h3>Запросы оркестратора</h3><span>{rows.length}</span></div>
 {rows.map(r=><div className="settings-row" key={r.request_id}><div className="settings-info"><strong>{r.name||r.tool}</strong><span className="secondary">{r.tool}</span><ProposalDetails row={r}/><p className="secondary">Без подтверждения запрос не выполняется. Проверь все параметры; скиллы влияют на инструкции агентов.</p></div><div className="settings-actions"><button disabled={action.pending} onClick={()=>void decide(r,true)}>Разрешить</button><button className="unload" disabled={action.pending} onClick={()=>void decide(r,false)}>Отклонить</button></div></div>)}</section>}
 {(feedback||action.error)&&<p className="settings-feedback">{action.error||feedback}</p>}</>;
}
