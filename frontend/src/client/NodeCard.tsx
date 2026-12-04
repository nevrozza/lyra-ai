import {useState,type ReactNode} from 'react';
export function NodeCard({name,type,state,address,children,expanded=false,tone}:{name:string;type:string;state:string;address?:string|null;children:ReactNode;expanded?:boolean;tone?:'ready'|'error'}){
 const [open,setOpen]=useState(expanded);
 const kind=type.startsWith('Lyra')?'compute':type.includes('Tether')?'webui':'api';
 return <section className="client-node-card" data-open={open}>
  <button type="button" className="client-node-head" aria-expanded={open} onClick={()=>setOpen(v=>!v)}>
   <span className="client-node-icon" aria-hidden="true">{kind==='compute'?<svg viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="13" rx="2"/><path d="M8 21h8m-4-4v4"/></svg>:kind==='webui'?<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a15 15 0 0 1 0 18M12 3a15 15 0 0 0 0 18"/></svg>:<svg viewBox="0 0 24 24"><path d="m8 6-6 6 6 6m8-12 6 6-6 6M14 4l-4 16"/></svg>}</span>
   <span className="client-node-identity"><strong>{name}</strong><span>{type}{address?' · '+address:''}</span></span>
   <span className="client-node-state" data-tone={tone}>{state}</span><span className="client-chevron" aria-hidden="true"/>
  </button>
  <div className="client-node-body react-editor-body" hidden={!open}>{children}</div>
 </section>;
}
