import {memo,useState} from 'react';
import type {Job} from '../api/types';
import {taskDetailLines} from '../state/task-details';
import {Markdown} from '../components/Markdown';
import {modelLabel} from '../state/model-label';
const statuses:Record<string,string>={queued:'В очереди',running:'В работе',completed:'Готово',context_full:'Ждёт восстановления контекста',output_limit:'Ждёт продолжения после лимита генерации',failed:'Ошибка',cancelled:'Отменена',interrupted:'Прервана',blocked:'Заблокирована'};
export function taskStatus(job:Job){return job.external&&job.status==='queued'?'Внешний шаг':statuses[job.status]??job.status;}
export const TaskDetails=memo(function TaskDetails({job,labels}:{job:Job;labels?:Record<string,string>}){
  const [open,setOpen]=useState(false);
  return <details className="project-task-details" onToggle={e=>setOpen(e.currentTarget.open)}>
    <summary>Детали задачи</summary>
    {open&&<div className="react-editor-body">
      <div className="lyra-task-facts"><strong>{taskStatus(job)}</strong>{job.model&&<span>{modelLabel(job.model,labels)}</span>}{job.node_id&&<span>{job.node_id==='compute'||job.node_id.startsWith('pc:')?'Lyra Compute':job.node_id}</span>}</div>
      {job.model_reason&&<div className="lyra-context-explanation"><strong>Почему эта модель</strong><p>{job.model_reason}</p></div>}
      {taskDetailLines(job).filter(line=>!line.startsWith('Выбор модели: ')).map((line,i)=><p className="secondary" key={i}>{line}</p>)}
      {!!job.after?.length&&<p className="secondary">Зависимости: {job.after.join(', ')}</p>}
      {!!job.artifacts?.length&&<p className="secondary">Артефакты: {job.artifacts.join(', ')}</p>}
      {job.result?.text&&<Markdown source={job.result.text}/>}
      {job.result?.truncated&&<p className="secondary">Результат неполный.</p>}
    </div>}
  </details>;
});
