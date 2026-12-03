import {NodeDutiesEditor} from '../components/NodeDutiesEditor';
import {clientRequest} from './api';
import {clientQueries} from './state';
import type {Status,Project} from './types';

export function ClientNodeDuties({status,project,onClose}:{status:Status;project:Project;onClose():void}){
 const nodes=status.execution_nodes??[];
 return <NodeDutiesEditor project={project} nodes={nodes} onClose={onClose} onSave={async(node,duties)=>{
  const result=await clientRequest<{duties:string}>('/local/node-duties',{client_project_id:project.id,node_id:node,duties});
  await clientQueries.invalidateQueries({queryKey:['client-owner','status']});
  await clientQueries.invalidateQueries({queryKey:['client-owner','chats']});
  return result.duties;
 }}/>;
}
