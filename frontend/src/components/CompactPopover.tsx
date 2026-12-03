import { useEffect, useId, useRef, type ReactNode } from 'react';
export function Chevron(){return <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>}
export function CompactPopover({label,button,children,disabled,className='',title,width=300}:{label:string;button:ReactNode;children:(close:()=>void)=>ReactNode;disabled?:boolean;className?:string;title?:string;width?:number}){
  const id=useId();
  const panel=useRef<HTMLDivElement>(null);
  useEffect(()=>{const node=panel.current;return()=>{if(node?.matches(':popover-open'))node.hidePopover();};},[]);
  return <div className={'compute-compact-popover '+className}>
    <button className="terminal-mode project-model-button" type="button" aria-label={label} title={title??label} popoverTarget={id} disabled={disabled}
      onClick={event=>{const box=event.currentTarget.getBoundingClientRect();const el=panel.current;if(!el)return;
        el.style.width=Math.min(width,innerWidth-16)+'px';
        el.style.left=Math.max(8,Math.min(box.left,innerWidth-Math.min(width,innerWidth-16)-8))+'px';
        const below=innerHeight-box.bottom-12,above=box.top-12;
        el.style.maxHeight=Math.max(80,Math.max(below,above))+'px';
        el.style.top=below>=above?box.bottom+5+'px':'auto';
        el.style.bottom=below>=above?'auto':innerHeight-box.top+5+'px';
      }}>{button}<Chevron/></button>
    <div id={id} ref={panel} popover="auto" className="terminal-popover compute-option-popover" role="group" aria-label={label}>
      {children(()=>panel.current?.hidePopover())}
    </div>
  </div>;
}
