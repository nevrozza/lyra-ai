import {useState} from 'react';
export function ConcurrencySettings({max,active,free,cooldown,disabled,onSave}:{max:number;active:number;free?:number;cooldown?:number;disabled:boolean;onSave:(max:number)=>Promise<{ok:boolean}>}){
 const [draft,setDraft]=useState<number>();
 const selected=draft??max;
 const available=free??Math.max(0,max-active);
 return <details className="client-webui-section client-model-list">
  <summary>Параллельные исполнители · {active}/{max}</summary>
  <div className="react-editor-body">
   <div className="client-item-title"><strong>Макс. параллельных исполнителей</strong><span className="secondary">Свободно: {available}</span></div>
   <div className="client-model-context-controls"><label>Лимит<select value={selected} disabled={disabled} onChange={e=>setDraft(Number(e.target.value))}>{Array.from({length:8},(_,i)=><option key={i+1} value={i+1}>{i+1}</option>)}</select></label><button className="unload" disabled={disabled||selected===max} onClick={async()=>{if((await onSave(selected)).ok)setDraft(undefined);}}>Сохранить</button></div>
   {!!cooldown&&<p className="settings-feedback">HTTP 429 · новые запуски приостановлены на {cooldown} с.</p>}
   <meter min={0} max={max} value={Math.min(max,active)} aria-label="Занятые слоты"/>
   <p className="secondary">Общий лимит Chat и Work. В независимых чатах можно одновременно запускать как разные модели, так и несколько экземпляров одной модели. Учитывай ограничения провайдера; при ошибках снизь лимит. Изменение доступно после завершения активных запросов.</p>
  </div>
 </details>;
}
