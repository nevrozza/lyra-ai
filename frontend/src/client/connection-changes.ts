import type {Status} from './types';
export interface ComputeConnection {online:boolean;name:string}
export function computeConnectionChanges(previous:Map<string,ComputeConnection>|undefined,status:Status){
 const current=new Map<string,ComputeConnection>();
 const changes:{connected:boolean;name:string}[]=[];
 for(const node of status.compute_nodes??[]){
  const id=node.node_id;
  if(!id)continue;
  const before=previous?.get(id);
  // Probe, forget and explicit reconnect can mark a slot temporarily busy.
  // Wait for that owner operation to finish instead of reporting a false outage.
  if(node.pairing_busy){if(before)current.set(id,before);continue;}
  const name=status.execution_nodes?.find(n=>n.id===id)?.name||before?.name||node.compute_endpoint||'Lyra Compute';
  current.set(id,{online:node.online,name});
  if(previous&&((before&&before.online!==node.online)||(!before&&node.online))){
   changes.push({connected:node.online,name});
  }
 }
 return {current,changes};
}
