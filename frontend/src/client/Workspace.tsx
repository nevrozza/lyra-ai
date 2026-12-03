import {ClientProjects,ClientApprovals} from './Projects';
import type {Status} from './types';
import {LocalProjectChats} from './LocalProjectChats';

export function ClientWorkspace({status,compact,visible,showQueue,onManage}:{status?:Status;compact:boolean;visible:boolean;showQueue:boolean;onManage():void}){
 const approvals=Boolean(status?.project_approvals.length||status?.approvals.length||status?.approval_error);
 return <div className="client-workspace" data-compact={compact}>
  <LocalProjectChats status={status} compact={compact} visible={visible} showQueue={showQueue&&!compact} onManage={onManage}/>
  <ClientApprovals status={status} visible={visible&&approvals} compact={compact}/>
  {compact&&<details className="panel client-workspace-disclosure"><summary><span>Управление проектами</span><span className="secondary">{status?.projects.length??'—'}</span></summary><ClientProjects status={status}/></details>}
 </div>;
}
