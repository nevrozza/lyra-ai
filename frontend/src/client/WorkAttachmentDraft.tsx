import {useEffect,useRef,useState,type ReactNode} from 'react';
import {attachmentTypes,type DraftImage} from './work-attachments';

function Thumbnail({image,disabled,onRemove}:{image:DraftImage;disabled:boolean;onRemove():void}){
 const [url,setUrl]=useState<string>();
 useEffect(()=>{const url=URL.createObjectURL(image.file);setUrl(url);return ()=>URL.revokeObjectURL(url);},[image.file]);
 return <div className="work-attachment-draft-item">
  {url?<img src={url} alt={image.file.name||'Вложение'} decoding="async"/>:<span className="work-attachment-placeholder" aria-hidden="true"/>}
  <span title={image.file.name}>{image.file.name||'Изображение'}</span>
  <button type="button" className="unload" aria-label="Удалить вложение" disabled={disabled} onClick={onRemove}>×</button>
 </div>;
}
export function WorkAttachmentDraft({images,disabled,onAdd,onRemove,actions}:{images:DraftImage[];disabled:boolean;onAdd(files:File[]):void;onRemove(id:string):void;actions?:ReactNode}){
 const input=useRef<HTMLInputElement>(null);
 return <div className="work-attachment-draft">
  <input ref={input} hidden type="file" accept={attachmentTypes.join(',')} multiple disabled={disabled} onChange={e=>{onAdd(Array.from(e.target.files??[]));e.target.value='';}}/>
  {images.length>0&&<div className="work-attachment-draft-grid">{images.map(image=><Thumbnail key={image.id} image={image} disabled={disabled} onRemove={()=>onRemove(image.id)}/>)}</div>}
  <div className="work-attachment-actions"><button type="button" className="unload" disabled={disabled||images.length>=4} onClick={()=>input.current?.click()} title="Прикрепить изображение" aria-label="Прикрепить изображение"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="3" y="3" width="18" height="18" rx="3"/><circle cx="8.5" cy="8.5" r="1.5"/><path d="m21 15-5-5L5 21"/></svg><span>Изображение</span></button>{actions}</div>
 </div>;
}
