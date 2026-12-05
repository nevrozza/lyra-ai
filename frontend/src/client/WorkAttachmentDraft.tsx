import {useEffect,useRef,useState} from 'react';
import {attachmentTypes,type DraftImage} from './work-attachments';

function Thumbnail({image,disabled,onRemove}:{image:DraftImage;disabled:boolean;onRemove():void}){
 const [url,setUrl]=useState<string>();
 useEffect(()=>{const url=URL.createObjectURL(image.file);setUrl(url);return ()=>URL.revokeObjectURL(url);},[image.file]);
 return <div className="work-attachment-draft-item">
  {url&&<img src={url} alt={image.file.name||'Вложение'} decoding="async"/>}
  <span title={image.file.name}>{image.file.name||'Изображение'}</span>
  <button type="button" className="unload" aria-label="Удалить вложение" disabled={disabled} onClick={onRemove}>×</button>
 </div>;
}
export function WorkAttachmentDraft({images,disabled,onAdd,onRemove}:{images:DraftImage[];disabled:boolean;onAdd(files:File[]):void;onRemove(id:string):void}){
 const input=useRef<HTMLInputElement>(null);
 return <div className="work-attachment-draft">
  <input ref={input} hidden type="file" accept={attachmentTypes.join(',')} multiple disabled={disabled} onChange={e=>{onAdd(Array.from(e.target.files??[]));e.target.value='';}}/>
  {images.length>0&&<div className="work-attachment-draft-grid">{images.map(image=><Thumbnail key={image.id} image={image} disabled={disabled} onRemove={()=>onRemove(image.id)}/>)}</div>}
  <button type="button" className="unload" disabled={disabled||images.length>=4} onClick={()=>input.current?.click()} title="Прикрепить изображение" aria-label="Прикрепить изображение">＋ Изображение</button>
 </div>;
}
