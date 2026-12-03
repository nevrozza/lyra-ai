import {useState,useRef,useLayoutEffect} from 'react';
import {Markdown} from '../components/Markdown';
import {useQuery} from '@tanstack/react-query';
import {clientRequest} from './api';
import {clientQueries} from './state';
import {confirmAction} from '../components/confirm';
import type {ApiConnection,Status} from './types';

interface Turn {
 request_id:string;prompt:string;status:string;error?:string|null;
 output:{text:string;reasoning:string;finish_reason?:string|null;usage?:{prompt_tokens?:number;completion_tokens?:number;total_tokens?:number;reasoning_tokens?:number}|null};
}
type Scope={project_id:string;mode:'review'|'work'};
interface Chat {model:string|null;scope?:Scope|null;turns:Turn[]}
const labels:Record<string,string>={running:'Генерация',stopping:'Останавливается',completed:'Готово',cancelled:'Остановлено локально',incomplete:'Неполный ответ',failed:'Ошибка'};
const active=(turn?:Turn)=>turn?.status==='running'||turn?.status==='stopping';
export function ApiChat({connection,status,webui=false}:{connection:ApiConnection;status?:Status;webui?:boolean}){
 const [draft,setDraft]=useState(''),[selected,setSelected]=useState(''),[error,setError]=useState(''),[pending,setPending]=useState(false);
 const [effort,setEffort]=useState(''),[summary,setSummary]=useState(false);
 const native=connection.protocol==='openai';
 const [project,setProject]=useState(''),[mode,setMode]=useState<'review'|'work'>('review');
 const lock=useRef(false);
 const unresolved=useRef<{fingerprint:string;request_id:string}|null>(null);
 const key=['client-owner',webui?'webui-chat':'api-chat',connection.id];
 const path=webui?'/local/webui-chat':'/local/api-chat';
 const read=(signal?:AbortSignal)=>clientRequest<Chat>(path,webui?{action:'read'}:{action:'read',id:connection.id},signal);
 const query=useQuery({queryKey:key,queryFn:({signal})=>read(signal),refetchInterval:q=>active(q.state.data?.turns.at(-1))?600:2000,staleTime:0,retry:false,gcTime:0});
 const chat=query.isError?undefined:query.data;
 const turns=chat?.turns??[],last=turns.at(-1);
 const viewport=useRef<HTMLDivElement>(null),follow=useRef(true);
 useLayoutEffect(()=>{const el=viewport.current;if(el&&follow.current&&el.clientHeight>0)el.scrollTop=el.scrollHeight;},[last?.output.text,last?.output.reasoning,last?.status,turns.length]);
 const model=chat?.model??(connection.models?.includes(selected)?selected:connection.models?.[0]??'');
 const busy=active(last)||!!connection.chat_active||!!connection.assignment_active;
 const grants=(status?.projects??[]).filter(p=>p.enabled&&!p.issue&&p.api_grants?.includes(connection.id));
 const scope=webui?null:turns.length?chat?.scope??null:project?{project_id:project,mode}:null;
 const authorized=!scope||!!status?.workspace_access&&grants.some(p=>p.id===scope.project_id);
 async function perform(action:Record<string,unknown>){
  if(lock.current)return false;lock.current=true;setPending(true);setError('');
  try{
   await clientQueries.cancelQueries({queryKey:key,exact:true});
   const result=await clientRequest<Chat>(path,webui?action:{...action,id:connection.id});
   clientQueries.setQueryData(key,result);return true;
  }catch(e){setError((e instanceof Error?e.message:String(e))+' · Проверь состояние чата перед повторной отправкой.');return false;}
  finally{lock.current=false;setPending(false);void query.refetch();void clientQueries.invalidateQueries({queryKey:['client-owner','status']});}
 }
 async function send(){
  if(!chat||pending||busy||!authorized||!model||!draft.trim()||!connection.models?.includes(model))return;
  const prompt=draft;
  const args={action:'start',model,prompt,...(!webui?{scope}:{}),...(native?{options:{effort:effort||null,summary}}:{})};
  const fingerprint=JSON.stringify(args);
  if(unresolved.current&&unresolved.current.fingerprint!==fingerprint){
   setError('Исход предыдущей отправки неизвестен. Проверь историю; повтори тот же запрос или очисти чат перед новым.');return;
  }
  const request_id=unresolved.current?.request_id??crypto.randomUUID();
  unresolved.current={fingerprint,request_id};
  follow.current=true;
  if(await perform({...args,request_id})){unresolved.current=null;setDraft(old=>old===prompt?'':old);}
 }
 return <section className="client-api-chat">
  <header className="client-api-chat-heading"><strong>Чат</strong><span className="secondary">{webui?'Текстовый режим':scope?scope.mode==='work'?'Work':'Review':'Chat'}</span><button type="button" className="unload" disabled={!chat||pending||busy||(!turns.length&&!unresolved.current)} onClick={async()=>{if(await confirmAction('Очистить историю этого API-чата?')&&await perform({action:'clear'}))unresolved.current=null;}}>Очистить</button></header>
  <div className="react-messages client-api-messages" ref={viewport} onScroll={e=>{const el=e.currentTarget;follow.current=el.scrollHeight-el.scrollTop-el.clientHeight<36;}}>
  {!turns.length&&<p className="secondary client-queue-empty">{query.isPending?'Загружаем чат…':'Начни диалог с моделью.'}</p>}
  {turns.map(t=><div key={t.request_id} className="client-api-turn">
   <div className="react-message" data-role="user"><p className="react-message-text">{t.prompt}</p></div>
   <div className="react-message" data-role="assistant">
   <div className="client-item-title"><strong>{chat?.model}</strong><span className="secondary">{labels[t.status]??t.status}</span></div>
   {t.output.reasoning&&<details><summary>{native?'Сводка рассуждений':'Рассуждения'}</summary><pre className="react-message-text">{t.output.reasoning}</pre></details>}
   {t.output.text&&<Markdown source={t.output.text}/>}
   {t.output.usage&&<span className="secondary">Токены: {t.output.usage.prompt_tokens??'—'} вход · {t.output.usage.completion_tokens??'—'} выход · {t.output.usage.total_tokens??'—'} всего{t.output.usage.reasoning_tokens!=null?' · reasoning '+t.output.usage.reasoning_tokens:''}</span>}
   {t.status==='incomplete'&&<p className="secondary">Причина: {t.output.finish_reason??'неизвестна'}. Ответ не добавлен в подтверждённый контекст.</p>}
   {t.error&&<p className="settings-feedback" data-error="true">{t.error}</p>}
  </div></div>)}
  </div>
  <form className="react-editor-body client-api-composer" onSubmit={e=>{e.preventDefault();void send();}}>
   <textarea aria-label="Сообщение внешней модели" placeholder="Напиши сообщение…" value={draft} maxLength={8192} onChange={e=>setDraft(e.target.value)}/>
   <details className="client-api-options"><summary>{model||'Выбор модели'} · настройки</summary>
   <div className="react-editor-body">
  <label>Модель<select value={model} disabled={pending||busy||!!chat?.model} onChange={e=>setSelected(e.target.value)}>
   {!model&&<option value="">Сначала получи список моделей</option>}
   {model&&!connection.models?.includes(model)&&<option value={model}>{model} (нет в текущем каталоге)</option>}
   {connection.models?.map(m=><option key={m} value={m}>{m}</option>)}
  </select></label>
  {!webui&&<label>Проект<select value={scope?.project_id??''} disabled={pending||busy||!!turns.length} onChange={e=>setProject(e.target.value)}><option value="">Без проекта</option>{scope&&!grants.some(p=>p.id===scope.project_id)&&<option value={scope.project_id}>Доступ отозван</option>}{grants.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>}
  {scope&&<><label>Режим<select value={scope.mode} disabled={pending||busy||!!turns.length} onChange={e=>setMode(e.target.value as 'review'|'work')}><option value="review">Review — только чтение</option><option value="work">Work — изменение файлов</option></select></label><p className="secondary">Данные проекта могут быть отправлены провайдеру. Работа с проектом эксклюзивна. Без терминала. Изменения файлов не откатываются при остановке или ошибке.</p></>}
  {!authorized&&<p className="settings-feedback" data-error="true">Доступ к проекту недоступен. Проверь разрешения и очисти чат перед продолжением.</p>}

   {native&&<><label>Reasoning effort<select value={effort} disabled={pending||busy} onChange={e=>setEffort(e.target.value)}><option value="">По умолчанию модели</option><option value="minimal">Minimal</option><option value="low">Low</option><option value="medium">Medium</option><option value="high">High</option><option value="xhigh">Extra high</option></select></label><label><input type="checkbox" checked={summary} disabled={pending||busy} onChange={e=>setSummary(e.target.checked)}/> Запрашивать сводку рассуждений</label><p className="secondary">Поддержка параметров зависит от модели. Неподдерживаемые параметры не заменяются автоматически.</p></>}

   <p className="secondary">Запросы отправляются на {connection.base_url}. История хранится в памяти Client.</p>
   </div></details>
   <div className="react-composer-actions">
    {active(last)?<button type="button" disabled={pending||last?.status==='stopping'} onClick={()=>void perform({action:'stop',request_id:last!.request_id})}>Остановить</button>:<button type="submit" disabled={!chat||pending||busy||!authorized||!model||!connection.models?.includes(model)||!draft.trim()}>Отправить</button>}
   </div>
  </form>
  {last?.status==='stopping'&&<p className="secondary">Ожидаем закрытия сетевого запроса. Провайдер может продолжать генерацию и учитывать токены.</p>}
  {(error||query.isError)&&<p className="settings-feedback" data-error="true">{error||query.error?.message}</p>}
 </section>;
}
