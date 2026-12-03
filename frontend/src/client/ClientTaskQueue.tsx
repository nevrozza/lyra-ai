import type {Status} from './types';
import {useClientAction} from './state';
import {confirmAction} from '../components/confirm';
import {modelLabel} from '../state/model-label';
const labels:Record<string,string>={queued:'В очереди',running:'Выполняется',completed:'Готово',attention:'Требует внимания',unknown:'Исход неизвестен',failed:'Ошибка',cancelled:'Отменено',blocked:'Заблокировано'};
export function ClientTaskQueue({status}:{status?:Status}){
 const action=useClientAction('client-queue');
 const batches=status?.client_queue??[];
 if(!batches.length)return null;
 const tasks=batches.flatMap(b=>b.tasks);
 const waiting=tasks.filter(t=>t.status==='queued').length,active=tasks.filter(t=>t.status==='running').length;
 return <details className="panel client-workspace-disclosure">
  <summary><span>Очередь Client</span><span className="secondary">{active} в работе · {waiting} ожидают</span></summary>
  <div className="panel-body react-editor-body">
   {tasks.some(t=>t.status==='unknown')&&<p className="settings-feedback" data-error="true">Неизвестный результат блокирует новые назначения. Для Compute сверяй исходную задачу через reconcile_client_task. Для API проверь файлы и явно закрой неопределённое задание. Не повторяй запись файлов.</p>}
   {batches.map(batch=><section className="client-item" key={batch.client_project_id+':'+batch.batch_id}><strong>{status?.projects.find(p=>p.id===batch.client_project_id)?.name??'Проект'} · {batch.batch_id}</strong><span className="secondary">{batch.parallel?'Параллельный граф':'Последовательный граф'}</span>
    {batch.tasks.map(task=><div key={task.id} className="client-item react-editor-body"><div className="client-item-title"><span>{task.name}</span><span className="secondary">{labels[task.status]??task.status}</span></div>
     <p className="secondary">{status?.execution_nodes?.find(n=>n.id===task.node_id)?.name??'Нода недоступна'} · <span title={task.model}>{modelLabel(task.model,status?.execution_nodes?.find(n=>n.id===task.node_id)?.inference_model_labels)}</span>{task.after.length?' · после '+task.after.join(', '):''}</p>
     {task.remote_task_ids.length>0&&<span className="secondary">Compute ID: {task.remote_task_ids.join(', ')}</span>}{task.error&&<p className="secondary">{task.error}</p>}
     {task.status==='unknown'&&task.node_id.startsWith('api:')&&<button className="unload" disabled={action.pending||status?.api_connections?.some(p=>p.id===task.node_id&&p.assignment_active)} onClick={async()=>{if(await confirmAction('Ты проверил файлы проекта? Задание будет отмечено ошибкой, зависимые задачи заблокированы. Изменения не откатываются.'))void action.perform('/local/client-queue/abandon-api',{task_id:task.id});}}>Закрыть после проверки</button>}
     {task.status==='queued'&&<button className="unload" disabled={action.pending} onClick={async()=>{if(await confirmAction('Отменить это назначение?'))void action.perform('/local/client-queue/cancel',{task_id:task.id});}}>Отменить</button>}
    </div>)}
   </section>)}
   {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div>
 </details>;
}
