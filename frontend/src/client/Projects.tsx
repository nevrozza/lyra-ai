import {confirmAction} from '../components/confirm';
import {useState} from 'react';
import {useClientAction,useStatus,currentStatus} from './state';
import {Switch} from '../components/Switch';
import {ClientNodeDuties} from './NodeDuties';
import {ClientTaskQueue} from './ClientTaskQueue';
import {orphanProjectIds} from './project-queue';
import type {Status,ProjectApproval,CommandApproval} from './types';
export function ClientProjects({status}:{status?:Status}){
  const action=useClientAction('projects');
  const [editing,setEditing]=useState<string>();
  const dutyProject=status?.projects.find(p=>p.id===editing&&p.enabled);
  const [root,setRoot]=useState(''),[name,setName]=useState(''),[checks,setChecks]=useState(false);
  const disabled=!status||action.pending;
  return <section className="panel"><header className="panel-header"><h2>Проекты</h2><span className="secondary">{status?.projects.length??'—'} · файлы на этом устройстве</span></header>
    <div className="panel-body react-editor-body">
      {status?.projects.map(project=><div key={project.id} className="client-item"><div className="client-item-title"><strong>{project.name}</strong><span className="secondary">{project.enabled?'Разрешён':'Отключён'}</span></div><code>{project.root}</code>
        {project.issue&&<p className="settings-feedback" data-error="true">{project.issue}</p>}
        {project.native_checks&&<p className="secondary">Проверки с подтверждением</p>}
        {project.enabled&&!project.issue&&<Switch label="Параллельное исполнение" checked={project.parallel_allowed??true} onChange={enabled=>void action.perform('/local/project-parallel',{client_project_id:project.id,enabled})} disabled={disabled||!!status.client_queue?.some(b=>b.client_project_id===project.id&&b.tasks.some(t=>['queued','running','attention','unknown'].includes(t.status)))} help="Независимые задачи могут выполняться на разных нодах. Отключение запрещает новые параллельные графы. Режим меняется после завершения или сверки очереди проекта."/>}
        {project.enabled&&!project.issue&&((status.execution_nodes??[]).some(n=>n.kind==='computer')||!!status.api_connections?.length||!!status.webui_session?.node_id)&&<details><summary>Разрешения нод</summary>
          {(status.execution_nodes??[]).filter(n=>n.kind==='computer').map(node=><Switch key={node.id} label={node.name} checked={!!project.worker_nodes?.includes(node.id)} disabled={disabled||!!status.compute_nodes?.some(c=>c.node_id===node.id&&(c.pairing_busy||c.failed_cleanup))} onChange={async enabled=>{if(await confirmAction(enabled?'Разрешить этой ноде работу с проектом?':'Отозвать разрешение и остановить текущие рабочие сессии?'))void action.perform('/local/worker-grant',{client_project_id:project.id,node_id:node.id,enabled});}}/>)}
          {(status.api_connections??[]).map(api=><Switch key={api.id} label={api.name} checked={project.api_grants?.includes(api.id)??false} disabled={disabled} help="Внешний API может получать данные проекта, глобальные инструкции и включённые скиллы." onChange={async enabled=>{if(await confirmAction(enabled?'Разрешить передачу данных этого проекта, глобальных инструкций и включённых скиллов на '+api.base_url+' и изменение файлов в режиме Work?':'Отозвать доступ API к проекту? Уже отправленные данные отозвать нельзя.'))void action.perform('/local/api-project-grant',{client_project_id:project.id,api_id:api.id,enabled});}}/>)}
          {status.webui_session?.node_id&&<Switch label="Open WebUI · Chat" checked={project.api_grants?.includes(status.webui_session.node_id)??false} disabled={disabled} help="Текст диалога и глобальные инструкции, без доступа к файлам проекта." onChange={async enabled=>{const session=status.webui_session;if(!session?.node_id)return;if(await confirmAction(enabled?'Разрешить отправку текста диалога и глобальных инструкций на '+session.origin+' через текущую сессию Open WebUI?':'Отозвать разрешение Open WebUI? Уже отправленные данные отозвать нельзя.'))void action.perform('/local/api-project-grant',{client_project_id:project.id,api_id:session.node_id,enabled});}}/>}
          {status.webui_session?.node_id&&project.api_grants?.includes(status.webui_session.node_id)&&<Switch label="Open WebUI · Work" checked={project.webui_work_grant===status.webui_session.node_id} disabled={disabled} help="Разрешает передачу данных проекта на сервер и защищённое изменение файлов. Только модели с пройденным tool calling." onChange={async enabled=>{const session=status.webui_session;if(!session?.node_id)return;if(await confirmAction(enabled?'Разрешить передачу данных проекта, глобальных инструкций, включённых скиллов и изменение файлов через '+session.origin+'?':'Отозвать разрешение Work и остановить текущие рабочие сессии?'))void action.perform('/local/api-project-grant',{client_project_id:project.id,api_id:session.node_id,enabled,work:true});}}/>}
        </details>}
        <div className="react-composer-actions">{project.enabled&&!!status.execution_nodes?.length&&<button className="unload" disabled={disabled||status.compute_nodes?.some(n=>n.pairing_busy)} onClick={()=>setEditing(project.id)}>Обязанности нод</button>}{(!project.enabled||project.issue)&&<button disabled={disabled} onClick={()=>void action.perform('/local/projects',{root:project.root,native_checks:project.native_checks})}>{project.enabled?'Проверить и включить':'Включить'}</button>}
        {project.enabled&&<button className="unload" disabled={disabled} onClick={async()=>{if(await confirmAction('Отключить проект? Текущая удалённая работа будет остановлена.'))void action.perform('/local/projects/'+encodeURIComponent(project.id)+'/disable',{});}}>Отключить</button>}</div><ClientTaskQueue status={status} projectId={project.id}/></div>)}
      {status&&orphanProjectIds(status.client_queue??[],status.projects.map(p=>p.id)).map(id=><ClientTaskQueue key={id} status={status} projectId={id} orphan/>)}
      {!status?.projects.length&&<p className="secondary">{status?'Нет проектов.':'Нет актуальных данных.'}</p>}
      <details><summary>Добавить проект</summary><form className="react-editor-body" onSubmit={async e=>{e.preventDefault();if(disabled||!root.trim())return;if((await action.perform('/local/projects',{root:root.trim(),name:name.trim()||null,native_checks:checks})).ok){setRoot('');setName('');setChecks(false);}}}>
        <label>Папка проекта<input type="text" value={root} onChange={e=>setRoot(e.target.value)} placeholder="/Users/me/Code/project"/></label>
        <label>Название<input type="text" value={name} maxLength={120} onChange={e=>setName(e.target.value)}/></label>
        <Switch label="Проверки с подтверждением" checked={checks} onChange={setChecks} help="Каждая нативная команда требует разрешения."/>
        <button type="submit" disabled={disabled||!root.trim()}>Добавить проект</button></form></details>
      <p className="secondary">Проекты и обязанности сохраняются на этом устройстве, даже без соединения с ПК. Codex может создать новую папку сам; существующая папка требует подтверждения.</p>
      {status&&dutyProject&&!!status.execution_nodes?.length&&<ClientNodeDuties key={dutyProject.id} status={status} project={dutyProject} onClose={()=>setEditing(undefined)}/>}
      {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </div></section>;
}
function visibleCommand(value:string){return value.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu,char=>char==='\n'?char:'\\u{'+char.codePointAt(0)!.toString(16)+'}');}
export function ClientApprovals({status,visible,compact=false}:{status?:Status;visible:boolean;compact?:boolean}){
  const query=useStatus();
  const action=useClientAction('approval');
  const [checking,setChecking]=useState(false);
  const [notice,setNotice]=useState('');
  const disabled=!status||action.pending||checking;
  async function decide(kind:'project'|'command',request:ProjectApproval|CommandApproval,allow:boolean,stop=false){
    if(disabled)return;setChecking(true);setNotice('');
    try{
      const latest=await query.refetch();
      const state=currentStatus(latest as ReturnType<typeof useStatus>);
      const current=(kind==='project'?state?.project_approvals:state?.approvals)?.find(item=>item.id===request.id);
      if(!current||JSON.stringify(current)!==JSON.stringify(request)){setNotice('Запрос изменился. Проверь актуальные данные.');return;}
      const id=encodeURIComponent(request.id);
      if(kind==='project')await action.perform('/local/project-approvals/'+id,{allow});
      else await action.perform('/local/approvals/'+id+(stop?'/stop':''),stop?{}:allow?'allow':'deny');
    }finally{setChecking(false);}
  }
  if(!visible)return null;
  return <section className="panel"><header className="panel-header"><h2>{compact?'Разрешения':'Подтверждения на ноутбуке'}</h2><span className="secondary">{status?(status.project_approvals.length+status.approvals.filter(a=>!a.running).length)+' ожидают':'—'}</span></header><div className="panel-body react-editor-body">
    {!!status?.project_approvals.length&&<strong>Доступ к проектам</strong>}
    {status?.project_approvals.map(request=><div key={request.id} className="client-item"><strong>{request.name||'Новый проект'}</strong><code>{request.root}</code><p className="secondary">Доступ к файлам только в этой папке, без нативных команд.</p><div className="react-composer-actions"><button disabled={disabled} onClick={()=>void decide('project',request,true)}>Разрешить</button><button className="unload" disabled={disabled} onClick={()=>void decide('project',request,false)}>Отклонить</button></div></div>)}
    {!!status?.approvals.length&&<strong>Команды и вызовы MCP на этом устройстве</strong>}
    {status?.approvals.map(request=><div key={request.id} className="client-item"><strong>{request.backend==='mcp'?'MCP · ':''}{request.running?'Выполняется':'Требуется подтверждение'}</strong><code>{request.workspace}</code>{request.backend==='mcp'&&<p className="secondary">Внешний инструмент может менять данные вне песочницы проекта. Аргументы передаются серверу, результат — выбранной модели. Остановка не отменяет уже выполненные действия.</p>}<pre className="react-message-text">{visibleCommand(request.command)}</pre><div className="react-composer-actions">{request.running?<button disabled={disabled||request.stopping} onClick={()=>void decide('command',request,false,true)}>Остановить</button>:<><button disabled={disabled} onClick={()=>void decide('command',request,true)}>Разрешить</button><button className="unload" disabled={disabled} onClick={()=>void decide('command',request,false)}>Отклонить</button></>}</div></div>)}
    {status?.approval_error&&<p className="settings-feedback" data-error="true">{status.approval_error}</p>}
    {(notice||action.error)&&<p className="settings-feedback" data-error="true">{notice||action.error}</p>}
  </div></section>;
}
