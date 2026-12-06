import {useState} from 'react';
import {ClientApprovals} from './Projects';
import {ClientTaskQueue} from './ClientTaskQueue';
import {orphanProjectIds} from './project-queue';
import {ClientWorkspaceAccess} from './Resources';
import type {Status} from './types';
import {LocalProjectChats} from './LocalProjectChats';

export function ClientWorkspace({status,compact,visible}:{status?:Status;compact:boolean;visible:boolean}){
 const [inlineApprovalIds,setInlineApprovalIds]=useState<string[]>([]);
 const fallbackStatus=status?{...status,approvals:status.approvals.filter(a=>!visible||!inlineApprovalIds.includes(a.id))}:undefined;
 const approvals=Boolean(fallbackStatus?.project_approvals.length||fallbackStatus?.approvals.length||fallbackStatus?.approval_error);
 const recovery=status?[...new Set([...status.projects.map(p=>p.id),...orphanProjectIds(status.client_queue??[],status.projects.map(p=>p.id))])]:[];
 return <div className="client-workspace" data-compact={compact}>
  {status&&!status.workspace_access&&<ClientWorkspaceAccess status={status} compact/>}
  <LocalProjectChats status={status} compact={compact} visible={visible} onInlineApprovals={setInlineApprovalIds}/>
  <ClientApprovals status={fallbackStatus} visible={visible&&approvals} compact={compact}/>
  {recovery.map(id=><ClientTaskQueue key={id} status={status} projectId={id} orphan={!status?.projects.some(p=>p.id===id)}/>)}
 </div>;
}
