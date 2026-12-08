import {useEffect,useState,type ReactNode} from 'react';
import type {WorkImageAsset,ImageScope,GenerationImageScope} from '../api/types';
import {clientWorkImage} from '../client/api';
import {Dialog} from './Dialog';

const PAGE_SIZE=6;
const formatSize=(bytes:number)=>bytes>=1024*1024?(bytes/(1024*1024)).toFixed(1)+' МиБ':Math.ceil(bytes/1024)+' КиБ';

function ImageCard({asset,scope,index,actions}:{asset:WorkImageAsset;scope:ImageScope|GenerationImageScope;index:number;actions?:ReactNode}){
 const [url,setUrl]=useState<string>(),[error,setError]=useState(''),[attempt,retry]=useState(0),[expanded,setExpanded]=useState(false);
 const [dimensions,setDimensions]=useState('');
 const {project_id}=scope;
 const task_id='task_id' in scope?scope.task_id:undefined;
 const chat_id='chat_id' in scope?scope.chat_id:undefined;
 const request_id='request_id' in scope?scope.request_id:undefined;
 const job_id='job_id' in scope?scope.job_id:undefined;
 const orchestrator_chat_id='orchestrator_chat_id' in scope?scope.orchestrator_chat_id:undefined;
 const {id,mime_type,byte_size}=asset;
 useEffect(()=>{
  const controller=new AbortController();
  let objectUrl:string|undefined;
  setUrl(undefined);setError('');setDimensions('');setExpanded(false);
  void clientWorkImage(job_id!==undefined?{project_id,chat_id:chat_id!,job_id}:task_id!==undefined?{project_id,task_id}:orchestrator_chat_id!==undefined?{project_id,orchestrator_chat_id,request_id:request_id!}:{project_id,chat_id:chat_id!,request_id:request_id!},{id,mime_type,byte_size},controller.signal).then(blob=>{
   if(controller.signal.aborted)return;
   objectUrl=URL.createObjectURL(blob);setUrl(objectUrl);
  }).catch(e=>{if(!controller.signal.aborted)setError(e instanceof Error?e.message:String(e));});
  return ()=>{controller.abort();if(objectUrl)URL.revokeObjectURL(objectUrl);};
 },[project_id,task_id,chat_id,orchestrator_chat_id,request_id,job_id,id,mime_type,byte_size,attempt]);
 const label='Изображение '+index;
 const description=[mime_type.replace('image/','').toUpperCase(),dimensions,formatSize(byte_size)].filter(Boolean).join(' · ');
 return <div className="work-image-item">
  {error?<div className="settings-feedback" data-error="true">{error} <button type="button" onClick={()=>retry(n=>n+1)}>Повторить</button></div>:url?<button type="button" className="work-image-button" aria-label={'Открыть '+label.toLowerCase()} onClick={()=>setExpanded(true)}>
   <img src={url} alt={label} decoding="async" onLoad={e=>setDimensions(e.currentTarget.naturalWidth+'×'+e.currentTarget.naturalHeight)} onError={()=>{setExpanded(false);setError('Не удалось декодировать изображение.');}}/>
  </button>:<p className="secondary">Загружаем изображение…</p>}
  <span className="secondary">{description}</span>
  {actions}
  {expanded&&url&&!error&&<Dialog title={label+' · '+description} busy={false} onClose={()=>setExpanded(false)} className="work-image-dialog"><img src={url} alt={label}/></Dialog>}
 </div>;
}

export function WorkImages({scope,assets,omitted,modelOmitted,renderActions}:{scope:ImageScope|GenerationImageScope;assets:WorkImageAsset[];omitted?:boolean;modelOmitted?:number;renderActions?:(asset:WorkImageAsset)=>ReactNode}){
 const [page,setPage]=useState(0);
 const last=Math.max(0,Math.ceil(assets.length/PAGE_SIZE)-1);
 const current=Math.min(page,last);
 return <section aria-label="Изображения результата">
  <div className="work-image-grid">{assets.slice(current*PAGE_SIZE,(current+1)*PAGE_SIZE).map((asset,i)=><ImageCard key={scope.project_id+':'+('job_id' in scope?scope.chat_id+':'+scope.job_id:'task_id' in scope?scope.task_id:('orchestrator_chat_id' in scope?scope.orchestrator_chat_id:scope.chat_id)+':'+scope.request_id)+':'+(current*PAGE_SIZE+i)+':'+asset.id} asset={asset} scope={scope} index={current*PAGE_SIZE+i+1} actions={renderActions?.(asset)}/>)}</div>
  {last>0&&<div className="terminal-archive-controls"><button type="button" disabled={current===0} onClick={()=>setPage(current-1)}>Назад</button><span className="secondary">{current+1} / {last+1}</span><button type="button" disabled={current===last} onClick={()=>setPage(current+1)}>Далее</button></div>}
  {!!modelOmitted&&<p className="tool-code-note">Не передано модели из-за размера: {modelOmitted}. Модель не видела эти изображения.</p>}
  {omitted&&<p className="tool-code-note">Часть изображений не удалось сохранить. Результат инструмента не запускался повторно.</p>}
 </section>;
}
