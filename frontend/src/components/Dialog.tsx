import {useEffect,useRef,useId,type ReactNode} from 'react';
export function Dialog({title,busy,onClose,children,className=''}:{title:string;busy:boolean;onClose():void;children:ReactNode;className?:string}){
 const ref=useRef<HTMLDialogElement>(null),id=useId();
 useEffect(()=>{const dialog=ref.current;if(!dialog)return;if(!dialog.open)dialog.showModal();return()=>{if(dialog.open)dialog.close();};},[]);
 return <dialog className={'react-editor '+className} aria-labelledby={id} ref={ref} onCancel={event=>{event.preventDefault();if(!busy)onClose();}}>
  <header className="compute-dialog-header"><h2 id={id}>{title}</h2><button className="compute-more" type="button" disabled={busy} aria-label="Закрыть" onClick={onClose}>×</button></header><div className="react-editor-body">{children}</div>
 </dialog>;
}
