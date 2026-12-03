import {useState,useRef} from 'react';
import {useQuery} from '@tanstack/react-query';
import {clientRequest} from './api';
import {clientQueries} from './state';
import type {Status} from './types';
import {modelLabel} from '../state/model-label';
import {confirmAction} from '../components/confirm';

type Summary={id:string;name:string;mode:'chat'|'work';archived:boolean;node_id:string;remote_project_id:string;session_id:string;captured_at:number;message_count:number};
type RemoteSession={session_id:string;name:string;mode:string;archived:boolean;job_status?:string|null};
type Catalog={remote_project_id:string;sessions:RemoteSession[]};
type RecordView={summary:Summary;session:Record<string,unknown>;history:({role:string;text:string;model?:string;thinking?:string}&Record<string,unknown>)[]};
const path='/local/chat-archive';
export function ProjectArchive({status,projectId,visible}:{status?:Status;projectId:string;visible:boolean}){
 const [open,setOpen]=useState(false),[selected,setSelected]=useState(''),[node,setNode]=useState(''),[catalog,setCatalog]=useState<{node:string;data:Catalog}>(),[remoteSession,setRemoteSession]=useState('');
 const [pending,setPending]=useState(false),[error,setError]=useState('');
 const lock=useRef(false);
 const key=['client-owner','chat-archive',projectId];
 const list=useQuery({queryKey:key,queryFn:({signal})=>clientRequest<Summary[]>(path,{action:'list',project_id:projectId},signal),enabled:visible&&!!projectId,retry:false});
 const read=useQuery({queryKey:[...key,selected],queryFn:({signal})=>clientRequest<RecordView>(path,{action:'read',project_id:projectId,archive_id:selected},signal),enabled:visible&&open&&!!selected,retry:false});
 const sources=(status?.execution_nodes??[]).filter(n=>n.kind==='computer'&&n.execution_enabled&&n.project_ids?.includes(projectId)&&status?.compute_nodes?.some(c=>c.node_id===n.id&&c.online&&c.compute_status?.client_chats));
 const current=catalog?.node===node?catalog.data:undefined;
 async function load(){
  if(!node||lock.current)return;
  lock.current=true;setPending(true);setError('');setCatalog(undefined);setRemoteSession('');
  try{const data=await clientRequest<Catalog>(path,{action:'catalog',project_id:projectId,node_id:node});setCatalog({node,data});}
  catch(e){setError(e instanceof Error?e.message:String(e));}
  finally{lock.current=false;setPending(false);}
 }
 async function copy(){
  if(!current||!remoteSession||lock.current||!sources.some(n=>n.id===node))return;
  lock.current=true;setPending(true);setError('');
  try{
   if(!await confirmAction('Скопировать сохранённую историю этого чата на Client? Исходный чат и его задачи останутся без изменений.'))return;
   const result=await clientRequest<Summary>(path,{action:'import',project_id:projectId,node_id:node,remote_project_id:current.remote_project_id,session_id:remoteSession});
   await clientQueries.invalidateQueries({queryKey:key});setSelected(result.id);
  }catch(e){setError(e instanceof Error?e.message:String(e));}
  finally{lock.current=false;setPending(false);}
 }
 const data=read.isError?undefined:read.data;
 return <details className="panel client-workspace-disclosure" open={open} onToggle={e=>setOpen(e.currentTarget.open)}>
  <summary><span>Архив чатов</span><span className="secondary">{list.data?.length??'—'}</span></summary>
  {open&&<div className="panel-body react-editor-body">
   {list.isError&&<p className="settings-feedback" data-error="true">{list.error.message}</p>}
   {!!list.data?.length&&<div className="client-local-chat-list">
    {list.data.map(c=><button type="button" className="react-chat-row" key={c.id} aria-pressed={selected===c.id} onClick={()=>setSelected(c.id)}><span>{c.name}</span><small>{c.message_count} сообщ.</small></button>)}
   </div>}
   {selected&&<section className="client-api-chat">
    {read.isError?<p className="settings-feedback" data-error="true">{read.error.message}</p>:data?<><header className="client-api-chat-heading"><strong>{data.summary.name}</strong><span className="secondary">Локальная копия · только чтение</span></header>
     <p className="secondary">Сохранено {new Date(data.summary.captured_at*1000).toLocaleString()} · {data.summary.mode}</p>
     {data.history.length>=100&&<p className="secondary">Compute вернул последние 100 видимых сообщений. Более ранняя история может оставаться только на исходном ПК.</p>}
     <div className="react-messages client-api-messages">
      {data.history.map((m,i)=>{
       const metadata=Object.fromEntries(Object.entries(m).filter(([k])=>!['text','role','thinking'].includes(k)));
       return <section className="react-message" key={i} data-role={m.role==='user'?'user':m.role==='assistant'?'assistant':'tool'}>
        <strong>{m.role==='user'?'Ты':m.role==='assistant'?modelLabel(typeof m.model==='string'?m.model:'Lyra',status?.execution_nodes?.find(n=>n.id===data.summary.node_id)?.inference_model_labels):m.role}</strong>
        {typeof m.thinking==='string'&&m.thinking&&<details><summary>Рассуждения</summary><pre className="react-message-text">{m.thinking}</pre></details>}
        {m.text&&<pre className="react-message-text">{m.text}</pre>}
        {!!Object.keys(metadata).length&&<details><summary>Метаданные сообщения</summary><pre className="react-message-text">{JSON.stringify(metadata,null,2)}</pre></details>}
       </section>;
      })}
      {!data.history.length&&<p className="secondary">В исходном чате нет сообщений.</p>}
     </div>
     <details><summary>Данные исходной сессии</summary><pre className="react-message-text">{JSON.stringify(data.session,null,2)}</pre></details>
    </>:<p className="secondary">Загружаем архив…</p>}
   </section>}
   <details><summary>Импорт с Compute</summary><div className="react-editor-body">
    <p className="secondary">Выбери исходную ноду и чат. Импорт копирует видимую историю (до 100 сообщений), а не исходный файл сессии. Требуется разрешение на проект; копии доступны без подключения.</p>
    <div className="react-composer-actions"><select aria-label="Исходная нода" value={node} disabled={pending} onChange={e=>{setNode(e.target.value);setCatalog(undefined);setRemoteSession('');setError('');}}><option value="">Выбери ноду</option>{sources.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select><button disabled={pending||!sources.some(n=>n.id===node)} onClick={()=>void load()}>Загрузить чаты</button></div>
    {current&&<><select aria-label="Исходный чат" value={remoteSession} disabled={pending} onChange={e=>setRemoteSession(e.target.value)}><option value="">Выбери чат</option>{current.sessions.map(c=><option key={c.session_id} value={c.session_id} disabled={['queued','running'].includes(c.job_status??'')}>{c.name} · {c.mode}{c.archived?' · архив':''}</option>)}</select><button disabled={pending||!remoteSession||!sources.some(n=>n.id===node)} onClick={()=>void copy()}>Скопировать историю</button></>}
    {error&&<p className="settings-feedback" data-error="true">{error}</p>}
   </div></details>
  </div>}
 </details>;
}
