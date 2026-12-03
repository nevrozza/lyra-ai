import {useId,type ReactNode} from 'react';
import {useUi} from '../state/ui';

export function usePanelCollapse(name:string,defaultCollapsed=false){
  const collapsed=useUi(state=>state.panelStates[name]??defaultCollapsed);
  const setPanelState=useUi(state=>state.setPanelState);
  const id=useId();
  return {collapsed,id,toggle:()=>setPanelState(name,!(useUi.getState().panelStates[name]??defaultCollapsed)),setCollapsed:(next:boolean)=>setPanelState(name,next)};
}
export function Chevron({className=''}:{className?:string}){
  return <svg className={'lyra-disclosure-chevron '+className} width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m9 6 6 6-6 6"/></svg>;
}
export function CollapseButton({state,title}:{state:ReturnType<typeof usePanelCollapse>;title:string}){
  return <button type="button" className="terminal-mode panel-collapse" aria-label={(state.collapsed?'Развернуть ':'Свернуть ')+title} title={(state.collapsed?'Развернуть ':'Свернуть ')+title} aria-expanded={!state.collapsed} aria-controls={state.id} onClick={state.toggle}><Chevron/></button>;
}
export function PersistentDetails({name,className='',children}:{name:string;className?:string;children:ReactNode}){
  const state=usePanelCollapse(name,true);
  return <details className={className+' lyra-persistent-details'} open={!state.collapsed} onToggle={event=>{
    const collapsed=!event.currentTarget.open;
    if(collapsed!==state.collapsed)state.setCollapsed(collapsed);
  }}>{children}</details>;
}
export function CollapsiblePanel({name,title,actions,children,bodyClass='',className=''}:{name:string;title:string;actions?:ReactNode;children:ReactNode;bodyClass?:string;className?:string}){
  const state=usePanelCollapse(name);
  return <section className={'panel collapsible-panel '+className} data-collapsed={state.collapsed}>
    <header className="panel-header"><h2>{title}</h2>{actions}<CollapseButton state={state} title={title}/></header>
    <div id={state.id} hidden={state.collapsed} className={'panel-body '+bodyClass}>{children}</div>
  </section>;
}
