import {confirmAction} from '../components/confirm';
import {useState} from 'react';
import {useClientAction,useStatus,currentStatus} from './state';
import {Switch} from '../components/Switch';
import {ClientNodeDuties} from './NodeDuties';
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
        <p className="secondary">{project.native_checks?'Файлы · проверки с подтверждением':'Доступ к файлам'} · {project.issue|| (status.synced[project.id]?'Lyra project_id: '+status.synced[project.id]:'Ожидает синхронизации')}</p>
        {project.enabled&&!project.issue&&<Switch label="Параллельное исполнение" checked={project.parallel_allowed??true} onChange={enabled=>void action.perform('/local/project-parallel',{client_project_id:project.id,enabled})} disabled={disabled||!!status.client_queue?.some(b=>b.client_project_id===project.id&&b.tasks.some(t=>['queued','running','attention','unknown'].includes(t.status)))} help="Независимые задачи могут выполняться на разных нодах. Отключение запрещает новые параллельные графы. Режим меняется после завершения или сверки очереди проекта."/>}
        {project.enabled&&!!status.execution_nodes?.some(n=>n.slot!==undefined&&n.slot>0)&&<details><summary>Доступ дополнительных ПК</summary><p className="secondary">Разрешённая нода получает доступ к этой папке через защищённые инструменты. Изменение доступа переподключает рабочие сессии.</p>{status.execution_nodes.filter(n=>n.slot!==undefined&&n.slot>0).map(node=><label key={node.id}><input type="checkbox" checked={project.worker_nodes?.includes(node.id)??false} disabled={disabled||status.pairing_busy} onChange={async e=>{const enabled=e.target.checked;if(await confirmAction(enabled?'Разрешить этой ноде доступ к проекту?':'Отозвать доступ и остановить текущие рабочие сессии?'))void action.perform('/local/worker-grant',{client_project_id:project.id,node_id:node.id,enabled});}}/> {node.name}</label>)}</details>}
        {project.enabled&&!project.issue&&!!status.api_connections?.length&&<details><summary>Доступ внешних API</summary><p className="secondary">Разрешённый API может получать содержимое файлов проекта и изменять их в режиме Work. Проверь политику конфиденциальности провайдера. Изменение разрешений завершает старые рабочие сессии.</p>{status.api_connections.map(api=><Switch key={api.id} label={api.name} checked={project.api_grants?.includes(api.id)??false} disabled={disabled} onChange={async enabled=>{if(await confirmAction(enabled?'Разрешить передачу данных этого проекта на '+api.base_url+' и изменение файлов в режиме Work?':'Отозвать доступ API к проекту? Уже отправленные данные отозвать нельзя.'))void action.perform('/local/api-project-grant',{client_project_id:project.id,api_id:api.id,enabled});}}/>)}</details>}
        <div className="react-composer-actions">{project.enabled&&!!status.execution_nodes?.length&&<button className="unload" disabled={disabled||status.pairing_busy} onClick={()=>setEditing(project.id)}>Обязанности нод</button>}{(!project.enabled||project.issue)&&<button disabled={disabled} onClick={()=>void action.perform('/local/projects',{root:project.root,native_checks:project.native_checks})}>{project.enabled?'Проверить и включить':'Включить'}</button>}
        {project.enabled&&<button className="unload" disabled={disabled} onClick={async()=>{if(await confirmAction('Отключить проект? Текущая удалённая работа будет остановлена.'))void action.perform('/local/projects/'+encodeURIComponent(project.id)+'/disable',{});}}>Отключить</button>}</div></div>)}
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
    {(!compact||!!status?.project_approvals.length)&&<strong>Доступ к проектам</strong>}
    {status?.project_approvals.map(request=><div key={request.id} className="client-item"><strong>{request.name||'Новый проект'}</strong><code>{request.root}</code><p className="secondary">Доступ к файлам только в этой папке, без нативных команд.</p><div className="react-composer-actions"><button disabled={disabled} onClick={()=>void decide('project',request,true)}>Разрешить</button><button className="unload" disabled={disabled} onClick={()=>void decide('project',request,false)}>Отклонить</button></div></div>)}
    {!compact&&!status?.project_approvals.length&&<p className="secondary">Нет запросов на папки.</p>}
    {(!compact||!!status?.approvals.length)&&<strong>Команды на этом устройстве</strong>}
    {status?.approvals.map(request=><div key={request.id} className="client-item"><strong>{request.running?'Выполняется':'Требуется подтверждение'}</strong><code>{request.workspace}</code><pre className="react-message-text">{visibleCommand(request.command)}</pre><div className="react-composer-actions">{request.running?<button disabled={disabled||request.stopping} onClick={()=>void decide('command',request,false,true)}>Остановить</button>:<><button disabled={disabled} onClick={()=>void decide('command',request,true)}>Разрешить</button><button className="unload" disabled={disabled} onClick={()=>void decide('command',request,false)}>Отклонить</button></>}</div></div>)}
    {(!compact||!!status?.approval_error)&&!status?.approvals.length&&<p className="secondary">{status?.approval_error||'Нет команд.'}</p>}
    {(notice||action.error)&&<p className="settings-feedback" data-error="true">{notice||action.error}</p>}
  </div></section>;
}
