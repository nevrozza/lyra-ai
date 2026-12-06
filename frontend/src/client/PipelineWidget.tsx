import {useState} from 'react';
import {useQuery} from '@tanstack/react-query';
import {clientRequest} from './api';
import {clientQueries} from './state';
import {WorkImages} from '../components/WorkImages';
import type {WorkImageAsset} from '../api/types';

type Candidate={job_id:string;asset:WorkImageAsset};
type Step={id:string;label:string;kind:'generate'|'select'|'review';state:string;detail?:string;ready:boolean;job_id?:string;images:string[];candidates:Candidate[];min:number;max:number};
type Run={scope:{project_id:string;chat_id:string;job_id:string};actor:'manual'|'orchestrator';label:string;revision:number;after_sequence:number;created_ms:number;paused:boolean;running:boolean;done:boolean;steps:Step[]};
const key=(project:string,chat:string)=>['client-owner','native-pipeline',project,chat];
const labels:Record<string,string>={pending:'Ожидает',running:'Выполняется',succeeded:'Готово',failed:'Ошибка',cancelled:'Отменён',changes_requested:'Нужны изменения',replay_required:'Требуется подтверждение'};
const err=(e:unknown)=>e instanceof Error?e.message:String(e);
export function usePipelineRuns(project:string,chat:string|null,visible:boolean){
 return useQuery({queryKey:key(project,chat??''),queryFn:({signal})=>clientRequest<Run[]>('/local/generation-pipeline',{action:'list',project_id:project,chat_id:chat},signal),enabled:visible&&!!project&&!!chat,retry:false,refetchInterval:visible?1500:false});
}
export function PipelineCard({run,readOnly}:{run:Run;readOnly:boolean}){
 const [pending,setPending]=useState(false),[error,setError]=useState(''),[selection,setSelection]=useState<Record<string,string[]>>({}),[feedback,setFeedback]=useState<Record<string,string>>({});
 const scope={project_id:run.scope.project_id,chat_id:run.scope.chat_id,run_id:run.scope.job_id};
 async function act(payload:Record<string,unknown>){
  if(pending||readOnly)return;setPending(true);setError('');
  try{
   const next=await clientRequest<Run>('/local/generation-pipeline',{...scope,revision:run.revision,...payload});
   clientQueries.setQueryData<Run[]>(key(scope.project_id,scope.chat_id),old=>old?.map(r=>r.scope.job_id===next.scope.job_id?next:r));
  }catch(e){setError(err(e));}finally{setPending(false);void clientQueries.invalidateQueries({queryKey:key(scope.project_id,scope.chat_id)});void clientQueries.invalidateQueries({queryKey:['client-owner','generation',scope.project_id,scope.chat_id]});}
 }
 return <section className="generation-widget"><header className="generation-header"><div><strong>Пайплайн · {run.label}</strong><small className="secondary">{run.actor==='orchestrator'?'Оркестратор':'Вручную'} · {run.steps.filter(s=>s.state==='succeeded').length}/{run.steps.length} этапов</small></div><span className="generation-status">{run.done?'Готово':run.paused?'Пауза':run.running?'Выполняется':'Ожидает действия'}</span></header>
 <div className="generation-body">{run.steps.map((step,i)=>{
  const selected=selection[step.id]??[];
  return <section className="generation-details" key={step.id}><div className="generation-source-status"><strong>{i+1}. {step.label}</strong><small className="secondary">{labels[step.state]??step.state}</small></div>
   {step.detail&&<p className="secondary">{step.detail}</p>}
   {step.job_id&&<small className="secondary">Результат в карточке генерации · {step.job_id.slice(0,8)}</small>}
   {step.ready&&!run.paused&&!readOnly&&step.kind==='generate'&&!run.running&&<div className="generation-actions"><button type="button" className="unload" disabled={pending} onClick={()=>void act({action:'advance',step:step.id})}>Запустить этап</button></div>}
   {step.ready&&!run.paused&&step.kind!=='generate'&&<div className="generation-fields">
    {step.candidates.map(c=><div key={c.asset.id}>
     <WorkImages scope={{project_id:scope.project_id,chat_id:scope.chat_id,job_id:c.job_id}} assets={[c.asset]}/>
     {step.kind==='select'&&!readOnly&&<label><input type="checkbox" checked={selected.includes(c.asset.id)} disabled={pending||(!selected.includes(c.asset.id)&&selected.length>=step.max)} onChange={e=>setSelection(old=>({...old,[step.id]:e.target.checked?[...selected,c.asset.id]:selected.filter(id=>id!==c.asset.id)}))}/> Выбрать</label>}
    </div>)}
    {!readOnly&&step.kind==='select'&&<button type="button" disabled={pending||selected.length<step.min||selected.length>step.max} onClick={()=>void act({action:'decide',decision:{kind:'select',step:step.id,images:selected}})}>Подтвердить выбор ({selected.length})</button>}
    {!readOnly&&step.kind==='review'&&<><textarea rows={2} placeholder="Что нужно исправить" value={feedback[step.id]??''} onChange={e=>setFeedback(old=>({...old,[step.id]:e.target.value}))}/><div className="generation-actions"><button type="button" className="unload" disabled={pending||!feedback[step.id]?.trim()} onClick={()=>void act({action:'decide',decision:{kind:'reject',step:step.id,feedback:feedback[step.id]}})}>На доработку</button><button type="button" disabled={pending} onClick={()=>void act({action:'decide',decision:{kind:'approve',step:step.id}})}>Одобрить</button></div></>}
   </div>}
  </section>;
 })}
 {error&&<p className="settings-feedback" data-error="true">{error}</p>}
 {!readOnly&&!run.done&&<div className="generation-actions"><button type="button" className="unload" disabled={pending} onClick={()=>void act({action:'decide',decision:{kind:run.paused?'resume':'pause'}})}>{run.paused?'Продолжить':'Пауза'}</button></div>}
 </div></section>;
}
export function PipelineDraft({project,chat,onClose}:{project:string;chat:string;onClose:()=>void}){
 const [raw,setRaw]=useState(''),[pending,setPending]=useState(false),[error,setError]=useState(''),[id,setId]=useState<string>();
 async function create(){
  if(pending)return;setPending(true);setError('');
  try{
   if(new TextEncoder().encode(raw).length>512*1024)throw new Error('План слишком большой.');
   const parsed=JSON.parse(raw);
   const runId=id??crypto.randomUUID().replaceAll('-','');setId(runId);
   const run=await clientRequest<Run>('/local/generation-pipeline',{action:'create',project_id:project,chat_id:chat,run_id:runId,plan:parsed.plan,sources:parsed.sources});
   clientQueries.setQueryData<Run[]>(key(project,chat),old=>[...(old??[]).filter(r=>r.scope.job_id!==run.scope.job_id),run]);onClose();
  }catch(e){setError(err(e));}finally{setPending(false);void clientQueries.invalidateQueries({queryKey:key(project,chat)});}
 }
 return <section className="generation-widget"><header className="generation-header"><strong>Новый пайплайн</strong><button type="button" className="unload" disabled={pending} onClick={onClose}>Закрыть</button></header><div className="generation-body"><label className="generation-field">План и источники (JSON)<textarea rows={8} spellCheck={false} value={raw} disabled={pending||!!id} onChange={e=>setRaw(e.target.value)} placeholder={'{"plan": {...}, "sources": {"images": "pc:..."}}'}/></label><p className="secondary">Поддерживаются Generate, Select и Review. Generate использует зарегистрированный workflow и явные параметры. Этапы запускаются по готовности вручную или оркестратором.</p>{error&&<p className="settings-feedback" data-error="true">{error}</p>}<div className="generation-actions"><button type="button" disabled={pending||!raw.trim()} onClick={()=>void create()}>{id?'Повторить отправку':'Создать пайплайн'}</button></div></div></section>;
}
