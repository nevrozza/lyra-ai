import {memo,useMemo,useState,useRef,useLayoutEffect} from 'react';
import type {Delegation,Message,ReadRequestTrace,ToolWireStream,TerminalPreview} from '../api/types';
import {livePreview,savedPreview,codeLanguage,toolFields,actionLabel,actionIdentity,toolExecutionDuration} from '../state/tool-preview';
import {clientRequest} from '../client/api';
import {WorkImages} from './WorkImages';
import {CopyAction,MessageTime,MessageUsage,useHistoryDisclosure} from './MessageMeta';
function Output({label,text,clipped=false,error=false}:{label:string;text:string;clipped?:boolean;error?:boolean}){
  return <div className="tool-output" data-error={error}><h4>{label}</h4><CopyAction text={text}/><pre dir="ltr"><code>{text||'(пусто)'}</code></pre>{clipped&&<p className="tool-code-note">Показана только часть содержимого.</p>}</div>;
}
function CodeBlock({target,text,clipped=false,live=false}:{target:string;text:string;clipped?:boolean;live?:boolean}){
  const ref=useRef<HTMLPreElement>(null),follow=useRef(true);
  useLayoutEffect(()=>{if(live&&follow.current&&ref.current)ref.current.scrollTop=ref.current.scrollHeight;},[text,live]);
  return <div className="tool-code-block"><div className="tool-code-header"><span className="tool-code-filename" title={target}>{target||'Файл'}</span><span className="tool-code-language">{codeLanguage(target)}</span><CopyAction text={text} label="Копировать код"/></div>
    <pre ref={ref} dir="ltr" onScroll={e=>{const el=e.currentTarget;follow.current=el.scrollHeight-el.scrollTop-el.clientHeight<24;}}><code>{text}</code></pre>{clipped&&<p className="tool-code-note">Показана только часть содержимого.</p>}</div>;
}
const duration=(ms:number)=>ms<1000?ms+' мс':(ms/1000).toFixed(1)+' с';
function WireDetails({stream}:{stream:ToolWireStream}){
  const span=stream.last_argument_ms-stream.first_argument_ms;
  const rate=stream.fragments>1&&span>0?Math.max(0,stream.argument_bytes-stream.first_fragment_bytes)*1000/span:undefined;
  return <div className="secondary"><p>Поток аргументов (SSE): {stream.fragments} фрагм. · {size(stream.argument_bytes)}</p>
    <p>{stream.first_model_ms!=null?'Первый фрагмент модели: '+duration(stream.first_model_ms)+' · ':''}Первый фрагмент аргументов: {duration(stream.first_argument_ms)}</p>
    <p>{stream.fragments===1?'Аргументы получены одним фрагментом.':span>0?'Интервал поступления: '+duration(span)+(rate!=null?' · '+size(rate)+'/с':''):'Фрагменты получены практически одновременно.'}</p>
  </div>;
}
const statuses:Record<string,[string,string]>={pending:['…','Ожидает результата'],ok:['✓','Готово'],error:['×','Ошибка'],cancelled:['–','Остановлено'],unknown:['?','Неизвестно']};
function readRange(request:ReadRequestTrace){
  try{
    const args=JSON.parse(request.arguments??'{}');
    if(args.for_delete===true)return 'Проверка для удаления';
    const offset=Number.isSafeInteger(args.offset)&&args.offset>0?args.offset:1;
    if(Number.isSafeInteger(args.limit)&&args.limit>0)return 'Строки '+offset+'–'+(offset+args.limit-1);
    return offset===1?'Весь файл':'С строки '+offset;
  }catch{return 'Диапазон не указан в предпросмотре';}
}
function readCount(requests:ReadRequestTrace[]|undefined){
  if(!requests||requests.length<2)return '';
  const errors=requests.filter(r=>r.status==='error').length;
  return ' · Запросов: '+requests.length+(errors?' · Ошибок: '+errors:'');
}
function ReadRequests({requests}:{requests:ReadRequestTrace[]}){
  return <div className="tool-technical-content">{requests.map((request,index)=><details className="tool-technical" key={request.id}><summary>{index+1}. {readRange(request)} · {request.phase==='generating'?'Подготовка':request.phase==='queued'?'Ожидает':request.phase==='executing'?'Читается':(statuses[request.status]??statuses.unknown)[1]}{request.execution_ms!=null?' · '+duration(request.execution_ms):''}</summary>
    {request.arguments!=null&&<Output label="Аргументы" text={request.arguments}/>}
    {request.result!=null&&<Output label="Результат (предпросмотр)" text={request.result} error={request.status==='error'}/>}
  </details>)}</div>;
}
export const SavedTool=memo(function SavedTool({message}:{message:Message}){
  const tool=message.tool!;
  const [open,setOpen]=useHistoryDisclosure('tool:'+tool.id,false),[technical,setTechnical]=useHistoryDisclosure('technical:'+tool.id,false);
  const view=useMemo(()=>open?savedPreview(tool):undefined,[tool,open]);
  const [mark,status]=statuses[tool.status]??statuses.unknown;
  const elapsed=tool.finished_at!=null&&message.timestamp!=null?tool.finished_at-message.timestamp:NaN;
  const fields=view?toolFields(tool,view.args):[];
  const readCode=tool.name==='read'&&tool.status==='ok'&&view?.output!=null&&!['[изображение]','[нетекстовый результат]'].includes(view.output);
  const commandTool=['run_command','start_background_command','bash','run_sandboxed_check','run_sandboxed_build'].includes(tool.name);
  const command=view&&commandTool?typeof view.args?.command==='string'?view.args.command:view.target:undefined;
  return <details className="project-tool" data-status={tool.status} open={open} onToggle={event=>setOpen(event.currentTarget.open)}>
    <summary><span className="project-tool-label"><span className="project-tool-name">{actionIdentity(tool)+readCount(tool.read_requests)}{tool.image_assets?.length?' · Изображений: '+tool.image_assets.length:''}</span>{tool.target&&!commandTool&&tool.name!=='call_mcp_tool'&&<span className="project-tool-target" title={tool.target}>{tool.target}</span>}</span>{tool.status==='ok'?(toolExecutionDuration(tool.execution_ms)!=null&&<span className="project-tool-duration" title="Время выполнения инструмента">{toolExecutionDuration(tool.execution_ms)}</span>):<span className="project-tool-duration">{status}</span>}<span className="project-tool-indicator" role="img" aria-label={status} title={status}>{mark}</span></summary>
    {open&&tool.image_scope&&(!!tool.image_assets?.length||tool.image_assets_omitted||!!tool.image_model_omitted)&&<WorkImages scope={tool.image_scope} assets={tool.image_assets??[]} omitted={tool.image_assets_omitted} modelOmitted={tool.image_model_omitted}/>}
    {open&&tool.read_requests&&tool.read_requests.length>1?<div className="project-tool-body"><ReadRequests requests={tool.read_requests}/></div>:view&&<div className="project-tool-body">
      {view.target&&['mkdir','copy_skill_resource','ls'].includes(tool.name)&&<p className="tool-path">{view.target}</p>}

      {view.text!==undefined?<CodeBlock target={view.target} text={view.text} clipped={view.truncated}/>:readCode?<CodeBlock target={view.target} text={view.output!} clipped={view.outputClipped}/>:view.edit&&<><p className="tool-inline-status">Замен: {view.edit.total}</p>{view.edit.replacements.map((replacement,index)=><div className="tool-diff" key={index}><h4>Замена {index+1}{!replacement.truncated&&' · +'+replacement.after.split('\n').length+' −'+replacement.before.split('\n').length}</h4>{(['before','after'] as const).map(side=><div key={side} className="tool-diff-part" data-side={side}><span>{side==='before'?'Было':'Стало'}</span><pre><code>{replacement[side]}</code></pre></div>)}{replacement.truncated&&<p className="tool-code-note">Показана часть замены.</p>}</div>)}{view.edit.total>view.edit.replacements.length&&<p className="tool-inline-status">Остальные замены не вошли в предпросмотр.</p>}</>}

      {typeof view.args?.summary==='string'&&<Output label="Отчёт" text={view.args.summary}/>}
      {['mcp_diagnostics','list_mcp_tools'].includes(tool.name)&&tool.result!=null&&<Output label="Доступные инструменты MCP" text={tool.result}/>}
      {tool.status==='error'&&<p className="tool-inline-status">Действие не выполнено. Подробности ниже.</p>}
      {tool.status==='pending'&&<p className="tool-inline-status">Ожидает результата…</p>}

      <details className="tool-technical" open={technical} onToggle={e=>setTechnical(e.currentTarget.open)}><summary>Технические детали</summary>{technical&&<div className="tool-technical-content"><MessageTime message={message}/><MessageUsage message={message}/><p className="secondary">{tool.name} · {[tool.generation_ms!=null?'Аргументы: '+duration(tool.generation_ms):'',tool.execution_ms!=null?'Вызов: '+duration(tool.execution_ms):'',Number.isFinite(elapsed)&&elapsed>=0?'Всего: '+duration(elapsed):''].filter(Boolean).join(' · ')}</p>{tool.wire_stream&&<WireDetails stream={tool.wire_stream}/>}{!!fields.length&&<dl className="tool-fields">{fields.map(([label,value],i)=><div key={i} style={{display:'contents'}}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>}{command&&<Output label="Команда" text={command}/>}{tool.arguments!=null?<Output label="Аргументы (сохранённый предпросмотр)" text={tool.arguments}/>:<p className="secondary">Аргументы не сохранены.</p>}{tool.write_preview&&<Output label="Содержимое (предпросмотр)" text={tool.write_preview.text} clipped={tool.write_preview.truncated}/>}{tool.result!=null&&<Output label="Результат (предпросмотр)" text={tool.result}/>} {message.text&&message.text!==tool.result&&<Output label="Сообщение" text={message.text}/>}</div>}</details>
    </div>}
  </details>;
});
type Tool=NonNullable<Delegation['live_tools']>[number];
const size=(n:number)=>n>=1024?(n/1024).toFixed(1).replace('.',',')+' КиБ':Math.round(n)+' Б';
export const LiveToolPreview=memo(function LiveToolPreview({tool,metadataOnly=false}:{tool:Tool;metadataOnly?:boolean}){
  const file=tool.name==='write'||tool.name==='edit';
  const [open,setOpen]=useState(file),[technical,setTechnical]=useState(false);
  const view=useMemo(()=>livePreview(tool),[tool]);
  const elapsed=tool.generation_ms;
  const title=actionIdentity({...tool,target:view.target})+readCount(tool.read_requests)+(tool.name==='call_mcp_tool'?'':view.target&&file?' · '+view.target:!['run_command','bash','run_sandboxed_check','run_sandboxed_build','start_background_command'].includes(tool.name)&&view.target?' · '+view.target:'');
  const edit=tool.name==='edit'&&tool.phase!=='generating'?savedPreview({id:tool.id,name:tool.name,target:view.target,status:'pending',arguments:(tool.preview??'')+(tool.preview_truncated?'\n… (вывод сокращён)':'')}).edit:undefined;
  return <details className="live-tool" open={open} onToggle={e=>setOpen(e.currentTarget.open)} data-phase={tool.phase}>
    <summary><span className="live-tool-icon" aria-hidden="true"/><span className="live-tool-title"><span className="live-tool-name" title={title}>{title}</span><span className="live-tool-state">{tool.phase==='generating'?(file?'Подготовка содержимого'+(tool.argument_bytes>0?' · '+size(tool.argument_bytes):'')+(tool.wire_stream?' · '+tool.wire_stream.fragments+' фрагм.':''):'Подготовка действия'):tool.phase==='queued'?'Ожидает выполнения':tool.phase==='returned'?(toolExecutionDuration(tool.execution_ms)??''):'Выполнение инструмента'}</span></span>{!metadataOnly&&<span className="disclosure-chevron" aria-hidden="true"/>}</summary>
    {open&&!metadataOnly&&<div className="live-tool-body">{tool.read_requests&&tool.read_requests.length>1?<ReadRequests requests={tool.read_requests}/>:tool.name==='write'?<CodeBlock target={view.target} text={view.text} clipped={tool.preview_truncated} live/>:edit?<><p className="tool-inline-status">Замен: {edit.total}</p>{edit.replacements.map((replacement,index)=><div className="tool-diff" key={index}><h4>Замена {index+1}</h4>{(['before','after'] as const).map(side=><div key={side} className="tool-diff-part" data-side={side}><span>{side==='before'?'Было':'Стало'}</span><pre><code>{replacement[side]}</code></pre></div>)}{replacement.truncated&&<p className="tool-code-note">Показана часть замены.</p>}</div>)}</>:tool.name==='edit'&&tool.phase==='generating'?<><p className="tool-inline-status">{view.text?view.label:'Ожидаем содержимое замены…'}</p><CodeBlock target={view.target} text={view.text} clipped={tool.preview_truncated} live/></>:null}<details className="tool-technical" open={technical} onToggle={e=>setTechnical(e.currentTarget.open)}><summary>Технические детали</summary>{technical&&<div className="tool-technical-content"><p className="secondary">{tool.name} · {size(tool.argument_bytes)}{elapsed!=null?' · Аргументы: '+duration(elapsed):''}{tool.execution_ms!=null?' · Вызов: '+duration(tool.execution_ms):''}</p>{tool.wire_stream&&<WireDetails stream={tool.wire_stream}/>}{tool.preview!=null?<Output label="Аргументы" text={tool.preview} clipped={tool.preview_truncated}/>:<p className="secondary">Предпросмотр аргументов недоступен.</p>}</div>}</details></div>}
  </details>;
});

const terminalStatus:Record<string,string>={running:'Выполняется',exited:'Завершено',stopped:'Остановлено',timed_out:'Истекло время',io_error:'Ошибка процесса',unknown:'Исход неизвестен'};
function TerminalTail({label,body,bytes,clipped,running}:{label:string;body?:string|null;bytes?:number;clipped?:boolean;running:boolean}){
  const ref=useRef<HTMLPreElement>(null),follow=useRef(true);
  useLayoutEffect(()=>{if(follow.current&&ref.current)ref.current.scrollTop=ref.current.scrollHeight;},[body]);
  return <div className="terminal-stream"><div className="terminal-stream-head"><span>{label}{bytes!=null?' · '+size(bytes):''}</span>{body&&<CopyAction text={body} label={'Копировать '+label}/>}</div>
    <pre ref={ref} dir="ltr" onScroll={e=>{const el=e.currentTarget;follow.current=el.scrollHeight-el.scrollTop-el.clientHeight<24;}}><code>{body??(clipped?'Предпросмотр сокращён для хранения.':'Вывод недоступен.')}{body===''?(running?'Ожидаем вывод…':'(пусто)'):''}</code></pre>
    {clipped&&<p className="tool-code-note">Показан ограниченный конец сохранённого вывода, не полный лог.</p>}
  </div>;
}
type TerminalLogPage={offset:number;next_offset:number;total:number;more:boolean;truncated:boolean;text:string};
function ArchivedTerminalLog({task,archive}:{task:string;archive:string}){
  const [stream,setStream]=useState<'stdout'|'stderr'>('stdout');
  const [page,setPage]=useState<TerminalLogPage>(),[loading,setLoading]=useState(false),[error,setError]=useState('');
  const request=useRef<AbortController|null>(null);
  useLayoutEffect(()=>()=>{request.current?.abort();},[]);
  async function load(nextStream:'stdout'|'stderr',offset:number){
    request.current?.abort();const controller=new AbortController();request.current=controller;
    setLoading(true);setError('');setStream(nextStream);setPage(undefined);
    try{
      const data=await clientRequest<TerminalLogPage>('/local/terminal-log',{task_id:task,archive_id:archive,stream:nextStream,offset},controller.signal);
      if(!controller.signal.aborted)setPage(data);
    }catch(e){if(!controller.signal.aborted)setError(e instanceof Error?e.message:String(e));}
    finally{if(!controller.signal.aborted)setLoading(false);}
  }
  return <div className="terminal-archive">
    <div className="terminal-archive-controls"><strong>Сохранённый лог</strong>
      <button type="button" aria-pressed={stream==='stdout'} disabled={loading} onClick={()=>void load('stdout',0)}>stdout</button>
      <button type="button" aria-pressed={stream==='stderr'} disabled={loading} onClick={()=>void load('stderr',0)}>stderr</button>
    </div>
    {!page&&!loading&&!error&&<button type="button" onClick={()=>void load(stream,0)}>Открыть полный лог</button>}
    {loading&&<p className="secondary">Читаем сохранённый лог…</p>}
    {error&&<p className="settings-feedback" data-error="true">{error} <button type="button" onClick={()=>void load(stream,0)}>Повторить</button></p>}
    {page&&<>
      <Output label={stream+' · '+(page.total?String(page.offset+1)+'–'+page.next_offset:'0')+' / '+page.total+' Б'} text={page.text}/>
      {page.truncated&&<p className="tool-code-note">При захвате превышен лимит потока; часть исходного вывода не сохранена.</p>}
      <div className="terminal-archive-controls">
        <button type="button" disabled={loading||page.offset===0} onClick={()=>void load(stream,0)}>В начало</button>
        <button type="button" disabled={loading||page.offset===0} onClick={()=>void load(stream,Math.max(0,page.offset-16384))}>Назад</button>
        <button type="button" disabled={loading||!page.more} onClick={()=>void load(stream,page.next_offset)}>Далее</button>
        <button type="button" disabled={loading||!page.more} onClick={()=>void load(stream,Math.floor(Math.max(0,page.total-1)/16384)*16384)}>В конец</button>
      </div>
    </>}
  </div>;
}
const TerminalConsole=memo(function TerminalConsole({message,terminal}:{message:Message;terminal:TerminalPreview}){
  const id=message.tool!.id;
  const [open,setOpen]=useHistoryDisclosure('terminal:'+id,false);
  const [requested,setRequested]=useState(false),[error,setError]=useState('');
  const running=terminal.status==='running';
  const stopping=running&&(requested||terminal.stopping);
  const status=stopping?'Останавливается…':terminal.status==='exited'&&terminal.exit_code==null?'Завершено без кода':terminalStatus[terminal.status]??terminal.status;
  async function stop(){
    if(!running||stopping||!terminal.approval_id)return;
    setRequested(true);setError('');
    try{await clientRequest('/local/approvals/'+encodeURIComponent(terminal.approval_id)+'/stop',{});}
    catch(e){setRequested(false);setError(e instanceof Error?e.message:String(e));}
  }
  return <details className="project-tool terminal-console" data-status={message.tool!.status} open={open} onToggle={e=>setOpen(e.currentTarget.open)}>
    <summary><span className="project-tool-label"><span className="project-tool-name">Терминал</span>{terminal.command&&<span className="project-tool-target" title={terminal.command}>{terminal.command}</span>}</span><span className="project-tool-duration">{status}{terminal.exit_code!=null?' · код '+terminal.exit_code:''}</span><span className="project-tool-indicator" aria-hidden="true">{running?'…':terminal.exit_code===0?'✓':terminal.status==='stopped'?'–':'!'}</span></summary>
    {open&&<div className="project-tool-body">
      <div className="terminal-console-controls"><span className="secondary">Сессия #{terminal.id}{terminal.network_access?' · сеть':terminal.internet?' · интернет':''}{terminal.lan?' · LAN '+terminal.lan:''}{terminal.isolated_network?' · изолированная сеть':''}{terminal.timeout_secs!=null?' · лимит '+(terminal.timeout_secs%60===0?terminal.timeout_secs/60+' мин':terminal.timeout_secs+' сек'):''}</span>{running&&terminal.approval_id&&<button type="button" className="unload" disabled={!!stopping} onClick={()=>void stop()}>{stopping?'Останавливается…':'Остановить команду'}</button>}</div>
      {running&&terminal.published_address&&<div className="terminal-console-controls"><code>{terminal.published_address}</code><CopyAction text={terminal.published_address} label="Копировать адрес приложения"/></div>}
      {running&&terminal.publication_requested&&!terminal.published_address&&<p className="settings-feedback" data-error="true">Порт больше недоступен.</p>}
      {terminal.command&&<Output label="Команда" text={terminal.command}/>}
      {terminal.command_clipped&&<p className="tool-code-note">Команда сокращена при сохранении истории.</p>}
      <TerminalTail label="stdout" body={terminal.stdout_tail} bytes={terminal.stdout?.bytes} clipped={terminal.stdout_clipped} running={running}/>
      <TerminalTail label="stderr" body={terminal.stderr_tail} bytes={terminal.stderr?.bytes} clipped={terminal.stderr_clipped} running={running}/>
      {terminal.archive_task&&terminal.archive_id&&<ArchivedTerminalLog key={terminal.archive_id} task={terminal.archive_task} archive={terminal.archive_id}/>}
      {terminal.archive_error&&<p className="settings-feedback" data-error="true">Полный лог не сохранён: {terminal.archive_error}</p>}
      {(error||terminal.error)&&<p className="settings-feedback" data-error="true">{error||terminal.error}</p>}
    </div>}
  </details>;
});

/** Keep the same timeline row across a tool's live -> returned transition.
 * Retain only the last live preview during the short exit animation. Neither
 * the saved disclosure preference nor the tool's actual result is changed. */
export const TimelineTool=memo(function TimelineTool({message,liveTool}:{message:Message;liveTool?:Tool}){
  if(message.tool?.terminal)return <TerminalConsole message={message} terminal={message.tool.terminal}/>;
  return <OrdinaryTimelineTool message={message} liveTool={liveTool}/>;
});
const OrdinaryTimelineTool=memo(function OrdinaryTimelineTool({message,liveTool}:{message:Message;liveTool?:Tool}){
  const [lastLive,setLastLive]=useState<Tool|undefined>(liveTool);
  useLayoutEffect(()=>{
    if(liveTool){setLastLive(liveTool);return;}
    if(!lastLive)return;
    if(window.matchMedia('(prefers-reduced-motion: reduce)').matches){setLastLive(undefined);return;}
    const timer=window.setTimeout(()=>setLastLive(undefined),300);
    return ()=>window.clearTimeout(timer);
  },[liveTool,lastLive]);
  const preview=liveTool??lastLive;
  const live=!!liveTool;
  return <div className="tool-timeline-transition" data-live={live}>
    <div className="tool-timeline-layer tool-timeline-live" data-visible={live} inert={!live} aria-hidden={!live}>
      <div className="tool-timeline-clip">{preview&&<LiveToolPreview tool={preview}/>}</div>
    </div>
    <div className="tool-timeline-layer tool-timeline-saved" data-visible={!live} inert={live} aria-hidden={live}>
      <div className="tool-timeline-clip">{!live&&<SavedTool message={message}/>}</div>
    </div>
  </div>;
});
