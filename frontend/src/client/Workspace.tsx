import {ClientApprovals} from './Projects';
import {ClientTaskQueue} from './ClientTaskQueue';
import {orphanProjectIds} from './project-queue';
import {ClientWorkspaceAccess} from './Resources';
import type {Status} from './types';
import {LocalProjectChats} from './LocalProjectChats';
import {ClientOrchestrator} from './Orchestrator';

export function ClientWorkspace({status,compact,visible}:{status?:Status;compact:boolean;visible:boolean}){
 const approvals=Boolean(status?.project_approvals.length||status?.approvals.length||status?.approval_error);
 const recovery=status?[...new Set([...status.projects.map(p=>p.id),...orphanProjectIds(status.client_queue??[],status.projects.map(p=>p.id))])]:[];
 return <div className="client-workspace" data-compact={compact}>
  {status&&!status.workspace_access&&<ClientWorkspaceAccess status={status} compact/>}
  {!compact&&<ClientOrchestrator status={status} visible={visible}/>}
  <LocalProjectChats status={status} compact={compact} visible={visible}/>
  <ClientApprovals status={status} visible={visible&&approvals} compact={compact}/>
  {recovery.map(id=><ClientTaskQueue key={id} status={status} projectId={id} orphan={!status?.projects.some(p=>p.id===id)}/>)}
 </div>;
}
