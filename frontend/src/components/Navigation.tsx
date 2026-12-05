import type {ReactNode} from 'react';
import type {View} from '../state/navigation';
type NavView=View|'connection'|'sidebar'|'tools'|'orchestrator';
export function NavIcon({view}:{view:NavView}){
  const paths:Record<NavView,ReactNode>={
    orchestrator:<><circle cx="12" cy="5" r="2.5"/><rect x="3" y="16" width="5" height="5" rx="1"/><rect x="16" y="16" width="5" height="5" rx="1"/><path d="M12 7.5v4M5.5 16v-4h13v4"/></>,
    projects:<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10H3z"/>,
    models:<path d="m12 3 9 5-9 5-9-5 9-5ZM3 12l9 5 9-5M3 16l9 5 9-5"/>,
    system:<><rect x="4" y="4" width="16" height="16" rx="3"/><rect x="9" y="9" width="6" height="6" rx="1"/><path d="M9 2v2m6-2v2M9 20v2m6-2v2M2 9h2m-2 6h2m16-6h2m-2 6h2"/></>,
    tools:<><rect x="3" y="4" width="18" height="16" rx="3"/><path d="m7 9 3 3-3 3m6 0h4"/></>,
    overview:<>{[3,14].flatMap(x=>[3,14].map(y=><rect key={x+':'+y} x={x} y={y} width="7" height="7" rx="1.5"/>))}</>,
    sidebar:<><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M14 4v16M17 8h1m-1 4h1"/></>,
    connection:<><path d="M4 10a12 12 0 0 1 16 0M7 14a7 7 0 0 1 10 0M10 17a3 3 0 0 1 4 0M12 20h.01"/></>,
  };
  return <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{paths[view]}</svg>;
}

export function Identity({client=false}:{client?:boolean}){
 return <h1 className="identity">Lyra<svg className="identity-star" viewBox="32 11 23 23" aria-hidden="true"><path d="M43.5 11C44.8 18.9 47 21.2 54.4 22.5C47 23.8 44.8 26.1 43.5 34C42.2 26.1 40 23.8 32.6 22.5C40 21.2 42.2 18.9 43.5 11Z" fill="currentColor"/></svg>{client&&<span className="client-word">Client</span>}</h1>;
}
export function Navigation<T extends NavView>({items,labels,selected,onSelect,client=false,counts}:{items:readonly T[];labels:Record<T,string>;selected:T;onSelect(value:T):void;client?:boolean;counts?:Partial<Record<T,number>>}){
 return <nav className={'dashboard-navigation'+(client?' client-navigation':'')} aria-label={client?'Разделы Lyra Client':'Разделы Lyra'}>{items.map(item=><button type="button" key={item} aria-pressed={selected===item} onClick={()=>onSelect(item)}><NavIcon view={item}/><span>{labels[item]}</span>{(counts?.[item]??0)>0&&<span className="client-count">{counts?.[item]}</span>}</button>)}</nav>;
}
