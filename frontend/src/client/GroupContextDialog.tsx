import {useEffect,useState} from 'react';
import {Dialog} from '../components/Dialog';
import {confirmAction} from '../components/confirm';
import {clientRequest} from './api';

type Snapshot={ok:boolean;revision:number;text:string;archived?:boolean;max_bytes?:number;message?:string;error?:string};
export function GroupContextDialog({projectId,groupId,name,readOnly,onClose}:{projectId:string;groupId:string;name:string;readOnly:boolean;onClose():void}){
 const [snapshot,setSnapshot]=useState<Snapshot>(),[draft,setDraft]=useState(''),[busy,setBusy]=useState(false),[error,setError]=useState(''),[latest,setLatest]=useState<Snapshot>();
 const bytes=new TextEncoder().encode(draft).length,limit=snapshot?.max_bytes??8192;
 const dirty=!!snapshot&&draft!==snapshot.text;
 const locked=readOnly||!!snapshot?.archived;
 const load=()=>clientRequest<Snapshot>('/local/project-chat',{action:'read_group_context',project_id:projectId,group_id:groupId});
 useEffect(()=>{let active=true;setBusy(true);load().then(value=>{if(active){setSnapshot(value);setDraft(value.text);}}).catch(e=>{if(active)setError(e instanceof Error?e.message:String(e));}).finally(()=>{if(active)setBusy(false);});return()=>{active=false;};},[projectId,groupId]);
 async function reload(){
  if(busy)return;
  if(dirty&&!await confirmAction('Заменить черновик актуальной версией CONTEXT.md?'))return;
  setBusy(true);setError('');try{const next=await load();setSnapshot(next);setDraft(next.text);setLatest(undefined);}catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}
 }
 async function save(){
  if(busy||locked||!dirty||!snapshot||bytes>limit||latest)return;
  setBusy(true);setError('');
  try{
   const next=await clientRequest<Snapshot>('/local/project-chat',{action:'update_group_context',project_id:projectId,group_id:groupId,revision:snapshot.revision,text:draft});
   if(!next.ok){setError(next.message??next.error??'Не удалось сохранить');if(next.error==='CONTEXT_CHANGED')setLatest(await load());return;}
   setSnapshot({...snapshot,...next});setDraft(next.text);setLatest(undefined);
  }catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}
 }
 async function close(){if(!dirty||await confirmAction('Закрыть без сохранения изменений?'))onClose();}
 return <Dialog title="CONTEXT.md" busy={busy} onClose={()=>void close()}>
  <p className="secondary">{name} · общая память чатов группы. Передаётся модели при начале сообщения.</p>
  {locked&&<p className="secondary">Только чтение</p>}
  {snapshot&&<><textarea aria-label="Общий контекст группы" value={draft} readOnly={locked} disabled={busy} rows={14} onChange={e=>setDraft(e.target.value)} placeholder="Общие решения, договорённости, изменённые файлы и важные ограничения…" style={{width:'100%',resize:'vertical',fontFamily:'monospace'}}/>
  <p className="secondary">Версия {snapshot.revision} · {bytes} / {limit} байт</p></>}
  {error&&<p className="settings-feedback" data-error="true" role="alert">{error}</p>}
  {latest&&<><label>Актуальная версия {latest.revision}<textarea readOnly rows={8} value={latest.text} aria-label="Актуальная версия контекста"/></label><p className="secondary">Объедини изменения в черновике, затем подтверди новую базовую версию.</p><button type="button" className="unload" disabled={busy||locked||latest.archived} onClick={()=>{setSnapshot(latest);setLatest(undefined);setError('');}}>Я объединил изменения</button></>}
  <div className="react-composer-actions"><button type="button" className="unload" disabled={busy} onClick={()=>void reload()}>Обновить</button>{!locked&&<button type="button" disabled={busy||!dirty||bytes>limit||!!latest} onClick={()=>void save()}>Сохранить</button>}</div>
 </Dialog>;
}
