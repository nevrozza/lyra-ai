import {useState} from 'react';
import type {Status} from './types';
import {useClientAction} from './state';
import {confirmAction} from '../components/confirm';
import {modelLabel} from '../state/model-label';
const labels:Record<string,string>={queued:'В очереди',running:'Выполняется',completed:'Готово',attention:'Требует внимания',unknown:'Исход неизвестен',failed:'Ошибка',cancelled:'Отменено',blocked:'Заблокировано'};
export function ClientTaskQueue({status,standalone=false}:{status?:Status;standalone?:boolean}){
 const action=useClientAction('client-queue');
 const batches=status?.client_queue??[];
 const [filter,setFilter]=useState<'all'|'active'|'attention'|'done'>('all');
 const tasks=batches.flatMap(b=>b.tasks);
 const waiting=tasks.filter(t=>t.status==='queued').length,active=tasks.filter(t=>t.status==='running').length;
 const attention=tasks.filter(t=>['unknown','attention'].includes(t.status)).length;
 const done=tasks.filter(t=>!['queued','running','unknown','attention'].includes(t.status)).length;
 const matches=(state:string)=>!standalone||filter==='all'||filter==='active'&&['queued','running'].includes(state)||filter==='attention'&&['unknown','attention'].includes(state)||filter==='done'&&!['queued','running','unknown','attention'].includes(state);
 if(!batches.length&&!standalone)return null;
 const content=<div className="panel-body react-editor-body client-queue-list">
   {standalone&&<><div className="client-queue-stats">{[{label:'В работе',count:active},{label:'Ожидают',count:waiting},{label:'Требуют внимания',count:attention},{label:'Завершены',count:done}].map(s=><div key={s.label}><strong>{s.count}</strong><span className="secondary">{s.label}</span></div>)}</div>
   <div className="react-segments client-queue-filters">{([{key:'all',label:'Все'},{key:'active',label:'Активные'},{key:'attention',label:'Внимание'},{key:'done',label:'История'}] as const).map(f=><button key={f.key} aria-pressed={filter===f.key} onClick={()=>setFilter(f.key)}>{f.label}</button>)}</div></>}
   {!tasks.some(t=>matches(t.status))&&<p className="secondary client-queue-empty">{status?'Нет задач в этом разделе.':'Нет актуальных данных.'}</p>}
   {tasks.some(t=>t.status==='unknown')&&<p className="settings-feedback" data-error="true">Неизвестный результат блокирует новые назначения. Для Compute сверяй исходную задачу через reconcile_client_task. Для API проверь файлы и явно закрой неопределённое задание. Не повторяй запись файлов.</p>}
   {batches.filter(b=>b.tasks.some(t=>matches(t.status))).map(batch=><section className="client-queue-batch" key={batch.client_project_id+':'+batch.batch_id}><strong>{status?.projects.find(p=>p.id===batch.client_project_id)?.name??'Проект'}</strong><code className="secondary client-batch-id" title={batch.batch_id}>{batch.batch_id}</code><span className="secondary">{batch.parallel?'Параллельный граф':'Последовательный граф'}</span>
    {batch.tasks.filter(t=>matches(t.status)).map(task=><div key={task.id} className="client-queue-row react-editor-body" data-task-state={task.status}><div className="client-item-title"><span>{task.name}</span><span className="client-task-state">{labels[task.status]??task.status}</span></div>
     <p className="secondary">{status?.execution_nodes?.find(n=>n.id===task.node_id)?.name??'Нода недоступна'} · <span title={task.model}>{modelLabel(task.model,status?.execution_nodes?.find(n=>n.id===task.node_id)?.inference_model_labels)}</span>{task.after.length?' · после '+task.after.join(', '):''}</p>
     {task.remote_task_ids.length>0&&<details><summary>Идентификаторы задач</summary><code>{task.remote_task_ids.join(', ')}</code></details>}{task.error&&<p className="secondary">{task.error}</p>}
     {task.status==='unknown'&&task.node_id.startsWith('api:')&&<button className="unload" disabled={action.pending||status?.api_connections?.some(p=>p.id===task.node_id&&p.assignment_active)} onClick={async()=>{if(await confirmAction('Ты проверил файлы проекта? Задание будет отмечено ошибкой, зависимые задачи заблокированы. Изменения не откатываются.'))void action.perform('/local/client-queue/abandon-api',{task_id:task.id});}}>Закрыть после проверки</button>}
     {task.status==='queued'&&<button className="unload" disabled={action.pending} onClick={async()=>{if(await confirmAction('Отменить это назначение?'))void action.perform('/local/client-queue/cancel',{task_id:task.id});}}>Отменить</button>}
    </div>)}
   </section>)}
   {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div>;
 return standalone?<section className="panel client-queue">{content}</section>:<details className="panel client-workspace-disclosure"><summary><span>Очередь</span><span className="secondary">{active} в работе · {waiting} ожидают</span></summary>{content}</details>;
}
