import {memo,useState} from 'react';
import type {Job} from '../api/types';
import {taskDetailLines} from '../state/task-details';
import {Markdown} from '../components/Markdown';
const statuses:Record<string,string>={queued:'В очереди',running:'В работе',completed:'Готово',context_full:'Ждёт восстановления контекста',output_limit:'Ждёт продолжения после лимита генерации',failed:'Ошибка',cancelled:'Отменена',interrupted:'Прервана',blocked:'Заблокирована'};
export function taskStatus(job:Job){return job.external&&job.status==='queued'?'Внешний шаг':statuses[job.status]??job.status;}
export const TaskDetails=memo(function TaskDetails({job}:{job:Job}){
  const [open,setOpen]=useState(false);
  return <details className="project-thinking" onToggle={e=>setOpen(e.currentTarget.open)}>
    <summary>{taskStatus(job)}{job.model?' · '+job.model:''}</summary>
    {open&&<div className="react-editor-body">
      {taskDetailLines(job).map((line,i)=><p key={i} className="secondary">{line}</p>)}
      {!!job.after?.length&&<p className="secondary">Зависимости: {job.after.join(', ')}</p>}
      {!!job.artifacts?.length&&<p className="secondary">Артефакты: {job.artifacts.join(', ')}</p>}
      {job.result?.text&&<Markdown source={job.result.text}/>}
      {job.result?.truncated&&<p className="secondary">Результат неполный.</p>}
    </div>}
  </details>;
});
