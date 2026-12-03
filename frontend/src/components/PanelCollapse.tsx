import {useEffect,useRef,useState,useId,type ReactNode} from 'react';
import {useUi} from '../state/ui';
export function usePanelCollapse(name:string){
  const key='lyra.panel.'+name;
  const [collapsed,setCollapsed]=useState(()=>{try{return localStorage.getItem(key)==='true';}catch{return false;}});
  const revision=useUi(state=>state.layoutRevision),seen=useRef(revision),id=useId();
  useEffect(()=>{if(seen.current!==revision){seen.current=revision;setCollapsed(false);}},[revision]);
  function toggle(){const next=!collapsed;setCollapsed(next);try{localStorage.setItem(key,String(next));}catch{}}
  return {collapsed,id,toggle};
}
export function CollapseButton({state,title}:{state:ReturnType<typeof usePanelCollapse>;title:string}){
  return <button type="button" className="terminal-mode panel-collapse" aria-label={(state.collapsed?'Развернуть ':'Свернуть ')+title} title={(state.collapsed?'Развернуть ':'Свернуть ')+title} aria-expanded={!state.collapsed} aria-controls={state.id} onClick={state.toggle}>{state.collapsed?'▸':'▾'}</button>;
}
export function CollapsiblePanel({name,title,actions,children,bodyClass='',className=''}:{name:string;title:string;actions?:ReactNode;children:ReactNode;bodyClass?:string;className?:string}){
  const state=usePanelCollapse(name);
  return <section className={'panel collapsible-panel '+className} data-collapsed={state.collapsed}>
    <header className="panel-header"><h2>{title}</h2>{actions}<CollapseButton state={state} title={title}/></header>
    <div id={state.id} hidden={state.collapsed} className={'panel-body '+bodyClass}>{children}</div>
  </section>;
}
