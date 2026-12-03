import type {Status} from './types';
import {useClientAction} from './state';
import {confirmAction} from '../components/confirm';
import {modelLabel} from '../state/model-label';
import {projectBatches,projectQueueSummary} from './project-queue';
const labels:Record<string,string>={queued:'В очереди',running:'Выполняется',completed:'Готово',attention:'Требует внимания',unknown:'Исход неизвестен',failed:'Ошибка',cancelled:'Отменено',blocked:'Заблокировано'};
export function ClientTaskQueue({status,projectId,orphan=false}:{status?:Status;projectId:string;orphan?:boolean}){
 const action=useClientAction('client-queue');
 // Linked receipts are shown directly in their conversations, not in a second queue.
 const batches=projectBatches(status?.client_queue??[],projectId).map(b=>({...b,tasks:b.tasks.filter(t=>orphan||!t.chat_id)})).filter(b=>b.tasks.length>0);
 const tasks=batches.flatMap(b=>b.tasks);
 const {active,waiting,attention,total}=projectQueueSummary(batches);
 if(!total)return null;
 const summary=[active?active+' в работе':'',waiting?waiting+' ожидают':'',attention?attention+' требуют внимания':''].filter(Boolean).join(' · ')||total+' в истории';
 return <details className="panel client-workspace-disclosure client-project-queue">
  <summary><span>{orphan?'Восстановление недоступного проекта':'Исполнения без чата'}</span><span className="secondary" data-attention={attention>0}>{summary}</span></summary>
  <div className="panel-body react-editor-body client-queue-list">
   {orphan&&<code className="secondary">{projectId}</code>}
   {tasks.some(t=>t.status==='unknown')&&<p className="settings-feedback" data-error="true">Неизвестный результат блокирует новые назначения. Для Compute сверяй исходную задачу через reconcile_client_task. Для API проверь файлы и явно закрой неопределённое задание. Не повторяй запись файлов.</p>}
   {batches.map(batch=><section className="client-queue-batch" key={batch.client_project_id+':'+batch.batch_id}><strong>{status?.projects.find(p=>p.id===batch.client_project_id)?.name??'Проект'}</strong><code className="secondary client-batch-id" title={batch.batch_id}>{batch.batch_id}</code><span className="secondary">{batch.parallel?'Параллельный граф':'Последовательный граф'}</span>
    {batch.tasks.map(task=><div key={task.id} className="client-queue-row react-editor-body" data-task-state={task.status}><div className="client-item-title"><span>{task.name}</span><span className="client-task-state">{labels[task.status]??task.status}</span></div>
     <p className="secondary">{status?.execution_nodes?.find(n=>n.id===task.node_id)?.name??'Нода недоступна'} · <span title={task.model}>{modelLabel(task.model,status?.execution_nodes?.find(n=>n.id===task.node_id)?.inference_model_labels)}</span>{task.after.length?' · после '+task.after.join(', '):''}</p>
     {task.remote_task_ids.length>0&&<details><summary>Идентификаторы задач</summary><code>{task.remote_task_ids.join(', ')}</code></details>}{task.error&&<p className="secondary">{task.error}</p>}
     {task.status==='unknown'&&(task.node_id.startsWith('api:')||task.node_id.startsWith('webui:'))&&<button className="unload" disabled={action.pending||status?.api_connections?.some(p=>p.id===task.node_id&&p.assignment_active)||(status?.webui_session?.node_id===task.node_id&&status?.webui_session?.project_active)} onClick={async()=>{if(await confirmAction('Ты проверил файлы проекта? Задание будет отмечено ошибкой, зависимые задачи заблокированы. Изменения не откатываются.'))void action.perform('/local/client-queue/abandon-api',{task_id:task.id});}}>Закрыть после проверки</button>}
     {task.status==='queued'&&<button className="unload" disabled={action.pending} onClick={async()=>{if(await confirmAction('Отменить это назначение?'))void action.perform('/local/client-queue/cancel',{task_id:task.id});}}>Отменить</button>}
    </div>)}
   </section>)}
   {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div>
 </details>;
}
