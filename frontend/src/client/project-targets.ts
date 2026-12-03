import type {Status} from './types';
export interface ProjectTarget{id:string;name:string;kind:'compute'|'api'|'webui';textStream:boolean;models:string[];labels?:Record<string,string>}
export function projectTargets(status:Status|undefined,projectId:string,mode:"chat"|"work"="chat"):ProjectTarget[]{
 const project=status?.projects.find(p=>p.id===projectId);
 if(!status?.workspace_access||!project?.enabled||project.issue)return [];
 const result:ProjectTarget[]=[];
 for(const n of status.execution_nodes??[]){
  if(n.kind==='webui'){
   const session=status.webui_session;
   if(session?.node_id!==n.id||!project.api_grants?.includes(n.id))continue;
   if(mode==='chat'&&n.chat_enabled&&session.models?.length&&(n.chat_project_ids??n.project_ids)?.includes(projectId))result.push({id:n.id,name:n.name,kind:'webui',textStream:true,models:session.models});
   if(mode==='work'&&n.execution_enabled&&session.work_models?.length&&project.webui_work_grant===n.id&&n.project_ids?.includes(projectId))result.push({id:n.id,name:n.name,kind:'webui',textStream:true,models:session.work_models});
   continue;
  }
  if(!n.execution_enabled)continue;
  if(n.kind==='computer'){
   const slot=status.compute_nodes?.find(c=>c.node_id===n.id&&c.online&&!c.pairing_busy&&!c.failed_cleanup);
   const compute=slot?.compute_status;
   if(!slot||!compute||!n.project_ids?.includes(projectId))continue;
   if(!project.worker_nodes?.includes(n.id))continue;
   const models=[...new Set([...(compute.ollama?.catalog?.names??[]),...(compute.rustingstrata?.catalog?.names??[]).map(m=>m.startsWith('rustingstrata::')?m:'rustingstrata::'+m)])];
   if(models.length)result.push({id:n.id,name:n.name,kind:'compute',textStream:compute.text_stream===true,models,labels:compute.inference_model_labels});
  }else if(n.kind==='api'){
   const api=status.api_connections?.find(a=>a.id===n.id);
   if(api?.models?.length&&project.api_grants?.includes(n.id)&&n.project_ids?.includes(projectId))result.push({id:n.id,name:n.name,kind:'api',textStream:true,models:api.models});
  }
 }
 return result;
}
