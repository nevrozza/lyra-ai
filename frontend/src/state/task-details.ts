import type { Job } from '../api/types';
export function contextLabel(notice:string){
  return ({near_limit:'Контекст почти заполнен.',compacting:'Сжимаем историю чата…',compacted:'История чата сжата.',full:'Контекст модели заполнен. Увеличь окно контекста или начни новый чат.'} as Record<string,string>)[notice]??notice;
}
export function taskDetailLines(job:Job){
  const lines:string[]=[];
  if(job.model_reason)lines.push('Выбор модели: '+job.model_reason);
  const dispatch=job.dispatch;
  if(dispatch){
    lines.push('Порядок: '+(dispatch.reason==='resident_model_preference'?'приоритет загруженной модели':dispatch.reason==='global_fifo'?'общая очередь FIFO':'очередь готовых задач'));
    if(dispatch.context_tokens!=null)lines.push('Контекст: '+dispatch.context_tokens+' · '+(dispatch.context_source??''));
    if(dispatch.context_reason)lines.push(dispatch.context_reason);
  }
  const d=job.diagnostics;
  if(d?.stop_reason)lines.push('Остановка: '+d.stop_reason);
  if(d?.truncated)lines.push('Результат неполный');
  const work=d?.work;
  if(work?.confirmation!=null)lines.push('Подтверждение: '+work.confirmation);
  if(work?.confirmed_mutations!=null)lines.push('Подтверждённые операции: '+work.confirmed_mutations);
  if(work?.context?.last_input!=null)lines.push('Вход последнего запроса: '+work.context.last_input+' токенов');
  if(work?.context?.observed!=null)lines.push('Фактическое окно: '+work.context.observed);
  if(work?.context?.elapsed_ms!=null)lines.push('Время: '+(work.context.elapsed_ms/1000).toFixed(1)+' с');
  return lines;
}
