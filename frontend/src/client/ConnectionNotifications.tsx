import {useEffect,useRef,useState} from 'react';
import {DisconnectDialog,DeviceToast,type Toast} from '../components/ConnectionNotifications';
import type {Status} from './types';

export function ClientConnectionNotifications({status,failed,retry}:{status?:Status;failed:boolean;retry():void}){
 const [lost,setLost]=useState(false);
 const [toasts,setToasts]=useState<Toast[]>([]);
 const previous=useRef<Map<string,{online:boolean;name:string}>|undefined>(undefined);
 const next=useRef(0);
 useEffect(()=>{
  if(!failed){if(status)setLost(false);return;}
  const timer=setTimeout(()=>setLost(true),1500);
  return()=>clearTimeout(timer);
 },[failed,!!status]);
 useEffect(()=>{
  // A failed Client request says nothing about individual Compute nodes.
  if(!status?.compute_nodes)return;
  const current=new Map<string,{online:boolean;name:string}>();
  for(const node of status.compute_nodes){
   if(!node.node_id)continue;
   current.set(node.node_id,{online:node.online,name:status.execution_nodes?.find(n=>n.id===node.node_id)?.name||node.compute_endpoint||'Lyra Compute'});
  }
  const old=previous.current;previous.current=current;
  if(!old)return;
  const events:Toast[]=[];
  for(const [id,node] of current){
   const before=old.get(id);
   if(before&&before.online!==node.online)events.push({id:++next.current,connected:node.online,name:node.name});
   else if(!before&&node.online)events.push({id:++next.current,connected:true,name:node.name});
  }
  if(events.length)setToasts(items=>[...items,...events].slice(-4));
 },[status]);
 return <>
  <div className="device-notifications" aria-live="polite">{toasts.map(toast=><DeviceToast key={toast.id} toast={toast} close={()=>setToasts(items=>items.filter(item=>item.id!==toast.id))}/>)}</div>
  <DisconnectDialog lost={lost} title="Соединение с Lyra Client потеряно" retry={retry}/>
 </>;
}
