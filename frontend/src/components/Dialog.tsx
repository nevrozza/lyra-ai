import {useEffect,useRef,useId,type ReactNode} from 'react';

/** A native dialog retargets backdrop events to itself. Do not treat
 * clicks on the dialog's own padding as backdrop clicks. */
export function isDialogBackdrop(event:{target:EventTarget|null;currentTarget:HTMLDialogElement;clientX:number;clientY:number}){
 const dialog=event.currentTarget;
 if(event.target!==dialog)return false;
 const r=dialog.getBoundingClientRect();
 return event.clientX<r.left||event.clientX>r.right||event.clientY<r.top||event.clientY>r.bottom;
}
export function useDialogBackdrop(onClose:()=>void,busy=false){
 const started=useRef(false);
 return {
  onPointerDown:(event:React.PointerEvent<HTMLDialogElement>)=>{started.current=event.button===0&&isDialogBackdrop(event);},
  onPointerCancel:()=>{started.current=false;},
  onClick:(event:React.MouseEvent<HTMLDialogElement>)=>{
   const outside=started.current&&isDialogBackdrop(event);started.current=false;
   if(outside&&!busy)onClose();
  },
 };
}
export function Dialog({title,busy,onClose,children,className=''}:{title:string;busy:boolean;onClose():void;children:ReactNode;className?:string}){
 const ref=useRef<HTMLDialogElement>(null),id=useId();
 const backdrop=useDialogBackdrop(onClose,busy);
 useEffect(()=>{const dialog=ref.current;if(!dialog)return;if(!dialog.open)dialog.showModal();return()=>{if(dialog.open)dialog.close();};},[]);
 return <dialog className={'react-editor '+className} aria-labelledby={id} ref={ref} {...backdrop} onCancel={event=>{event.preventDefault();if(!busy)onClose();}}>
  <header className="compute-dialog-header"><h2 id={id}>{title}</h2><button className="compute-more" type="button" disabled={busy} aria-label="Закрыть" onClick={onClose}>×</button></header><div className="react-editor-body">{children}</div>
 </dialog>;
}
