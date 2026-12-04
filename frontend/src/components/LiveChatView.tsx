import {memo,useEffect,useRef,useState} from 'react';
import type {Chat,Delegation} from '../api/types';
import {LiveToolPreview} from './ToolDetails';
import {Markdown} from './Markdown';
import {modelLabel} from '../state/model-label';
const phases: Record<string, string> = {
  preparing: 'Подготавливаем задачу…', preparing_provider: 'Подготавливаем движок и модель…',
  connecting_workspace: 'Подключаем папку клиента…', preparing_pi: 'Подготавливаем окружение Pi…',
  starting_pi: 'Запускаем Pi…', awaiting_provider: 'Ожидаем запрос Pi к движку…',
  awaiting_first_token: 'Ожидаем первый токен · загрузка модели или обработка контекста…',
  inference_idle_warning: '30 с без прогресса · остановка через 90 с, если ответ не возобновится',
  inference_first_token_warning: 'Первый токен задерживается · загрузка модели или обработка контекста',
  inference_idle_cleanup: 'Генерация остановлена по бездействию · подтверждаем освобождение движка…',
  loop_warning: 'Обнаружено повторение · модели нужно изменить подход (5+3)',
  loop_cleanup: 'Обнаружено зацикливание · останавливаем исполнителя…',
  executing_tool: 'Выполняется инструмент…',
  generating: 'Модель отвечает…', finishing: 'Завершаем сессию…', stopping: 'Останавливаем…',
};
type LiveState=Pick<Delegation,'model'|'phase'>&Partial<Omit<Delegation,'model'|'phase'>>;
export function LiveChatView({activeId,active,onUpdate,labels,metadataOnly=false,part='all'}:{activeId?:string;active?:LiveState;owner?:Chat;location:string;onUpdate():void;labels?:Record<string,string>;providerLabel?:string;metadataOnly?:boolean;part?:'all'|'status'|'content'}){
  const callback = useRef(onUpdate);
  const [clock,setClock]=useState(Date.now);
  const [observed,setObserved]=useState<{id:string|undefined;phase:string|undefined;since:number}>({id:undefined,phase:undefined,since:Date.now()});
  useEffect(()=>{if(activeId===undefined||part==='content')return;const start=Date.now();setObserved({id:activeId,phase:active?.phase,since:start});setClock(start);const timer=setInterval(()=>setClock(Date.now()),1000);return()=>clearInterval(timer);},[activeId,active?.phase,part]);
  callback.current = onUpdate;
  useEffect(() => {if(part!=='status')callback.current();}, [active?.thinking, active?.live_text, active?.live_tools, active?.phase,part]);
  if (!active || (part==='content'&&!active.thinking?.trim()&&!active.live_text&&!active.live_tools?.length)) return null;
  return <section className="react-live-chat" aria-label="Выполнение задачи">
    {part!=='content'&&<><p className="secondary compute-live-status" role="status"><span className="project-spinner" aria-hidden="true"/>{phases[active.phase] ?? 'Выполняем задачу…'} · {modelLabel(active.model,labels)}{observed.id===activeId&&observed.phase===active.phase&&<span className="lyra-elapsed"> · {Math.max(0,Math.floor((clock-observed.since)/1000))} с наблюдения</span>}</p>
    </>}
    {part!=='status'&&<>{active.thinking?.trim()&&<LiveThinking key={activeId} model={modelLabel(active.model,labels)} text={active.thinking}/>}
    {active.live_text&&<section className="react-message compute-history-message" data-role="assistant"><strong className="compute-message-author">{modelLabel(active.model,labels)}</strong><Markdown source={active.live_text}/></section>}
    {!!active.live_tools?.length&&<details className="lyra-live-tools" open={active.live_tools.length===1}><summary>Вызовы инструментов · {active.live_tools.length}</summary><div className="project-live-tools" aria-label="Текущие вызовы инструментов">{active.live_tools.map(tool => <LiveToolPreview key={activeId+':'+tool.id} tool={tool} metadataOnly={metadataOnly}/>)}</div></details>}</>}
  </section>;
}
const LiveThinking=memo(function LiveThinking({model,text}:{model:string;text:string}){
  const [open,setOpen]=useState(false);
  return <details className="project-thinking" open={open} onToggle={e=>setOpen(e.currentTarget.open)}><summary>Размышления · {model.replace(/^rustingstrata::/,'')}</summary>{open&&<p>{text}</p>}</details>;
});
