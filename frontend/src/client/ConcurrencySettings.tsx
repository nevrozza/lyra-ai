import {useState} from 'react';

// Shared by API and Open WebUI. This is a node-wide limit, not a per-model
// setting; the server remains the authority for admission and persistence.
export function ConcurrencySettings({max,active,free,cooldown,disabled,onSave}:{max:number;active:number;free?:number;cooldown?:number;disabled:boolean;onSave:(max:number)=>Promise<{ok:boolean}>}){
 const [draft,setDraft]=useState<number>();
 const [saving,setSaving]=useState(false);
 const selected=draft??max;
 const changed=selected!==max;
 const busy=disabled||active>0||saving;
 const available=free??Math.max(0,max-active);
 async function save(){
  if(busy||!changed)return;
  setSaving(true);
  try{if((await onSave(selected)).ok)setDraft(undefined);}
  finally{setSaving(false);}
 }
 return <div className="client-concurrency-setting">
  <div className="client-concurrency-row">
   <label title="Общий лимит одновременных запросов Chat и Work, в том числе к одной модели.">Параллельные модели<select aria-label="Максимум параллельных моделей" value={selected} disabled={busy} onChange={e=>setDraft(Number(e.target.value))}>{Array.from({length:8},(_,i)=><option key={i+1} value={i+1}>{i+1}</option>)}</select></label>
   {changed?<button type="button" className="unload" disabled={busy} onClick={()=>void save()}>{saving?'Сохранение…':'Сохранить'}</button>:<span className="secondary client-concurrency-status" title={available+' свободных слотов'}>Занято: {active}/{max}</span>}
  </div>
  {!!cooldown&&<p className="settings-feedback">HTTP 429 · пауза {cooldown} с.</p>}
 </div>;
}
