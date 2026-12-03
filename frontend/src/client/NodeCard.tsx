import type {ReactNode} from 'react';
export function NodeCard({name,type,state,address,children}:{name:string;type:string;state:string;address?:string|null;children:ReactNode}){
 return <section className="client-item react-editor-body">
  <div className="client-item-title"><strong>{name}</strong><span className="secondary">{state}</span></div>
  <span className="secondary">{type}</span>
  {address&&<code>{address}</code>}
  {children}
 </section>;
}
