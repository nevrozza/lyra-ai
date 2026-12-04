import type {Status} from './types';
export interface ProjectTarget{id:string;name:string;kind:'compute'|'api'|'webui';textStream:boolean;models:string[];labels?:Record<string,string>}
export function projectTargets(status:Status|undefined,projectId:string,mode:"chat"|"work"="chat"):ProjectTarget[]{
 const project=status?.projects.find(p=>p.id===projectId);
 if(!status?.workspace_access||!project?.enabled||project.issue)return [];
 const result:ProjectTarget[]=[];
 for(const n of status.execution_nodes??[]){
  if(n.kind==='webui'){
   const session=status.webui_session;
   if(!project.api_grants?.includes(n.id)||(session?.node_id&&session.node_id!==n.id))continue;
   // The node catalogue is the authoritative per-mode capability snapshot.
   // Do not require a second, separately shaped provider catalogue.
   const models=mode==='work'?(n.models??session?.work_models??[]):(n.chat_models??session?.models??[]);
   const allowed=mode==='work'?n.execution_enabled&&project.webui_work_grant===n.id&&n.project_ids?.includes(projectId):n.chat_enabled&&(n.chat_project_ids??n.project_ids)?.includes(projectId);
   if(allowed&&models.length)result.push({id:n.id,name:n.name,kind:'webui',textStream:true,models});
   continue;
  }
  if(!n.execution_enabled||!n.project_ids?.includes(projectId))continue;
  if(n.kind==='computer'){
   const slot=status.compute_nodes?.find(c=>c.node_id===n.id&&c.online&&!c.pairing_busy&&!c.failed_cleanup);
   const compute=slot?.compute_status;
   if(!slot||!compute||!project.worker_nodes?.includes(n.id))continue;
   const routing=compute.routing_profile??'both';
   const models=[...new Set([...(routing==='both'||routing==='ollama'?compute.ollama?.catalog?.names??[]:[]),...(routing==='both'||routing==='rustingstrata'?compute.rustingstrata?.catalog?.names??[]:[]).map(m=>m.startsWith('rustingstrata::')?m:'rustingstrata::'+m)])];
   if(models.length)result.push({id:n.id,name:n.name,kind:'compute',textStream:compute.text_stream===true,models,labels:compute.inference_model_labels});
  }else if(n.kind==='api'){
   const models=n.models??status.api_connections?.find(a=>a.id===n.id)?.models??[];
   if(models.length&&project.api_grants?.includes(n.id))result.push({id:n.id,name:n.name,kind:'api',textStream:true,models});
  }
 }
 return result;
}
export function externalTargetReasons(status:Status|undefined,projectId:string,mode:"chat"|"work"):string[]{
 const p=status?.projects.find(p=>p.id===projectId);if(!p||!status?.workspace_access||!p.enabled||p.issue)return [];
 const available=new Set(projectTargets(status,projectId,mode).map(n=>n.id));
 return (status.execution_nodes??[]).filter(n=>(n.kind==='api'||n.kind==='webui')&&!available.has(n.id)).map(n=>{
  const reason=!p.api_grants?.includes(n.id)?'нет доступа к проекту':
   n.kind==='webui'&&mode==='work'&&p.webui_work_grant!==n.id?'разрешён только Chat':
   n.runtime_ready===false?'Pi Runtime не готов':
   n.kind==='webui'&&mode==='work'&&!(n.models??status.webui_session?.work_models)?.length?'нет моделей с проверенным вызовом инструментов':
   n.status!=='ready'?'подключение или каталог не готовы':'нода не допущена к этому режиму';
  return n.name+' — '+reason;
 });
}
