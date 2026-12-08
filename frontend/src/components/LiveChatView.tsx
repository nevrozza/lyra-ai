import {memo,useEffect,useRef,useState} from 'react';
import type {Chat,Delegation} from '../api/types';
import {LiveToolPreview} from './ToolDetails';
import {Markdown} from './Markdown';
import {ThinkingDisclosure} from './MessageMeta';
import {modelLabel} from '../state/model-label';
import {actionSummary} from '../state/tool-preview';
import {visibleInactivity,type WatchdogTiming} from '../state/watchdog-timing';
export type {WatchdogTiming} from '../state/watchdog-timing';
const phases: Record<string, string> = {
  preparing: 'Подготавливаем задачу…', preparing_provider: 'Подготавливаем движок и модель…',
  connecting_workspace: 'Подключаем папку клиента…', preparing_pi: 'Подготавливаем окружение Pi…',
  starting_pi: 'Запускаем Pi…', awaiting_provider: 'Ожидаем запрос Pi к движку…',
  awaiting_first_token: 'Ожидаем первый токен · загрузка модели или обработка контекста…',
  inference_idle_warning: 'Ожидаем продолжение ответа…',
  inference_first_token_warning: 'Первый токен задерживается · загрузка модели или обработка контекста',
  inference_idle_cleanup: 'Генерация остановлена по бездействию · подтверждаем освобождение движка…',
  loop_warning: 'Обнаружено повторение · модели нужно изменить подход (5+3)',
  loop_cleanup: 'Обнаружено зацикливание · останавливаем исполнителя…',
  model_recovering: 'Скорость упала · перезагружаем модель…',
  model_reloaded: 'Модель перезагружена · продолжаем запрос…',
  model_recovery_failed: 'Не удалось автоматически восстановить модель · проверяем доступность…',
  model_recovery_skipped: 'Перезагрузка модели пропущена · проверяем доступность…',
  executing_tool: 'Выполняется инструмент…',
  generating: 'Модель отвечает…', finishing: 'Завершаем сессию…', stopping: 'Останавливаем…',
};
type LiveState=Pick<Delegation,'model'|'phase'>&Partial<Omit<Delegation,'model'|'phase'>>&{watchdog?:WatchdogTiming|null;thinkingModeLabel?:string};
export function LiveChatView({activeId,active,onUpdate,labels,metadataOnly=false,part='all'}:{activeId?:string;active?:LiveState;owner?:Chat;location:string;onUpdate():void;labels?:Record<string,string>;providerLabel?:string;metadataOnly?:boolean;part?:'all'|'status'|'content'}){
  const callback = useRef(onUpdate);
  const [clock,setClock]=useState(Date.now);
  const timing=part!=='content'&&active?.phase!=='stopping'?active?.watchdog:undefined;
  const ticking=!!timing;
  useEffect(()=>{if(!ticking)return;setClock(Date.now());const timer=setInterval(()=>setClock(Date.now()),250);return()=>clearInterval(timer);},[ticking]);
  const elapsed=visibleInactivity(timing,clock);
  callback.current = onUpdate;
  useEffect(() => {if(part!=='status')callback.current();}, [active?.thinking, active?.live_text, active?.live_tools, active?.phase,part]);
  if (!active || (part==='content'&&!active.thinking?.trim()&&!active.live_text&&!active.live_tools?.length)) return null;
  const executing=active.live_tools?.filter(tool=>tool.phase==='executing')??[];
  const phaseLabel=active.phase==='executing_tool'&&executing.length?'Выполняется: '+actionSummary(executing):phases[active.phase]??'Выполняем задачу…';
  return <section className="react-live-chat" aria-label="Выполнение задачи">
    {part!=='content'&&<><p className="secondary compute-live-status" role="status">{active.phase!=='queued'&&<span className="project-spinner" aria-hidden="true"/>}{phaseLabel} · {modelLabel(active.model,labels)}{active.thinkingModeLabel&&<span> · {active.thinkingModeLabel}</span>}{timing&&elapsed!==null&&<span className="lyra-elapsed" title="Время с последнего прогресса модели до остановки по таймауту"> · Без прогресса: {elapsed}/{timing.budget_seconds} с</span>}</p>
    </>}
    {part!=='status'&&<>{active.thinking?.trim()&&<LiveThinking key={activeId} model={modelLabel(active.model,labels)} text={active.thinking}/>}
    {active.live_text&&<section className="react-message compute-history-message" data-role="assistant"><strong className="compute-message-author">{modelLabel(active.model,labels)}</strong><Markdown source={active.live_text}/></section>}
    {!!active.live_tools?.length&&<details className="lyra-live-tools" open={active.live_tools.length===1}><summary>{actionSummary(active.live_tools)||'Вызовы инструментов'} · {active.live_tools.length}</summary><div className="project-live-tools" aria-label="Текущие вызовы инструментов">{active.live_tools.map(tool => <LiveToolPreview key={activeId+':'+tool.id} tool={tool} metadataOnly={metadataOnly}/>)}</div></details>}</>}
  </section>;
}
const LiveThinking=memo(function LiveThinking({model,text}:{model:string;text:string}){
  const [open,setOpen]=useState(false);
  return <ThinkingDisclosure label={'Размышления · '+model.replace(/^rustingstrata::/,'')} open={open} onOpenChange={setOpen}><p>{text}</p></ThinkingDisclosure>;
});
