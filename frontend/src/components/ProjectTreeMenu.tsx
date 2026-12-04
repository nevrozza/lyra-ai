import {useEffect,useId,useRef,type ReactNode} from 'react';

export function ProjectTreeMenu({ children,name,onAdd,disabled=false }: { children: ReactNode;name:string;onAdd?:()=>void;disabled?:boolean }) {
  const id=useId();
  const menu=useRef<HTMLDivElement>(null);
  useEffect(()=>{
    const close=()=>{if(menu.current?.matches(':popover-open'))menu.current.hidePopover();};
    window.addEventListener('resize',close);document.addEventListener('scroll',close,true);
    return()=>{close();window.removeEventListener('resize',close);document.removeEventListener('scroll',close,true);};
  },[]);
  return <div className="react-project-action">
    {onAdd&&<button type="button" className="project-entry-add compute-more" title="Новый чат" aria-label={'Новый чат: '+name} disabled={disabled} onClick={onAdd}>+</button>}
    <button type="button" className="project-entry-more compute-more" aria-label="Действия" title={'Действия: '+name} aria-haspopup="true" aria-controls={id} popoverTarget={id}
      onClick={event=>{const el=menu.current;if(!el)return;const rect=event.currentTarget.getBoundingClientRect();requestAnimationFrame(()=>{if(!el.matches(':popover-open'))return;el.style.left=Math.max(8,Math.min(rect.right-el.offsetWidth,innerWidth-el.offsetWidth-8))+'px';el.style.top=Math.max(8,Math.min(rect.bottom+4,innerHeight-el.offsetHeight-8))+'px';el.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus({preventScroll:true});});}}>⋯</button>
    <div id={id} ref={menu} popover="auto" className="project-action-menu react-project-action-menu" onClick={event=>{if((event.target as HTMLElement).closest('button:not(:disabled)'))menu.current?.hidePopover();}}>{children}</div>
  </div>;
}
