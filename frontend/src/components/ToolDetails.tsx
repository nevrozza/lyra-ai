import {memo,useMemo,useState} from 'react';
import type {Delegation,ToolTrace} from '../api/types';
import {livePreview,savedPreview} from '../state/tool-preview';
import {Markdown} from './Markdown';
function Copy({text}:{text:string}){
  const [state,setState]=useState('Копировать');
  return <button type="button" className="unload" onClick={async()=>{try{await navigator.clipboard.writeText(text);setState('Скопировано');}catch{setState('Не удалось скопировать');}}}>{state}</button>;
}
function Output({label,text,clipped=false}:{label:string;text:string;clipped?:boolean}){
  return <div className="tool-output"><div className="tool-code-header"><strong>{label}</strong><Copy text={text}/></div><pre dir="ltr"><code>{text||'(пусто)'}</code></pre>
    {clipped&&<p className="tool-code-note">Показана только часть содержимого.</p>}</div>;
}
export const SavedTool=memo(function SavedTool({tool,text}:{tool:ToolTrace;text:string}){
  const [open,setOpen]=useState(false),[technical,setTechnical]=useState(false);
  const view=useMemo(()=>open?savedPreview(tool):undefined,[tool,open]);
  return <details className="project-tool" onToggle={event=>setOpen(event.currentTarget.open)}>
    <summary>{tool.name} {tool.target??''} · {tool.status==='ok'?'Готово':tool.status==='error'?'Ошибка':tool.status==='pending'?'Ожидает результата':tool.status}</summary>
    {view&&<div className="react-editor-body">
      {view.text!==undefined&&<Output label={view.target||'Содержимое файла'} text={view.text} clipped={view.truncated}/>}
      {view.edit&&<><p>Замен: {view.edit.total}</p>{view.edit.replacements.map((replacement,index)=><div className="tool-diff" key={index}><h4>Замена {index+1}</h4>
        <div className="tool-diff-part" data-side="before"><Output label="Было" text={replacement.before}/></div>
        <div className="tool-diff-part" data-side="after"><Output label="Стало" text={replacement.after}/></div>
        {replacement.truncated&&<p className="tool-code-note">Показана часть замены.</p>}</div>)}
        {view.edit.total>view.edit.replacements.length&&<p className="secondary">Остальные замены не вошли в предпросмотр.</p>}</>}
      {typeof view.args?.command==='string'&&<Output label="Команда" text={view.args.command}/>}
      {typeof view.args?.summary==='string'&&<Markdown source={view.args.summary}/>}
      {view.output!==undefined&&<Output label={tool.status==='error'?'Ошибка':tool.name==='read'?(view.target||'Чтение файла'):'Результат'} text={view.output} clipped={view.outputClipped}/>}
      {text&&<Markdown source={text}/>}
      <details onToggle={event=>setTechnical(event.currentTarget.open)}><summary>Технические детали</summary>
        {technical&&<Output label="Аргументы (сохранённый предпросмотр)" text={tool.arguments??'{}'}/>}
      </details>
    </div>}
  </details>;
});
type Tool=NonNullable<Delegation['live_tools']>[number];
export const LiveToolPreview=memo(function LiveToolPreview({tool}:{tool:Tool}){
  const [open,setOpen]=useState(true);
  const view=useMemo(()=>open?livePreview(tool):undefined,[tool,open]);
  return <details className="live-tool" open={open} onToggle={event=>setOpen(event.currentTarget.open)} data-phase={tool.phase}>
    <summary>{tool.name}{(view?.target||tool.target)&&' · '+(view?.target||tool.target)} · {tool.phase==='generating'?(tool.name==='write'?'Генерация содержимого':'Генерация аргументов'):tool.phase==='queued'?'Ожидает выполнения':'Выполнение'}</summary>
    {open&&<div className="live-tool-body">
      <p className="secondary">{tool.argument_bytes} Б{tool.generation_ms!=null&&' · '+(tool.generation_ms/1000).toFixed(1)+' с'}{tool.phase==='generating'&&(tool.generation_ms??0)>=250&&' · '+Math.round(tool.argument_bytes*1000/tool.generation_ms!)+' Б/с'}</p>
      {view&&tool.phase!=='executing'&&(view.text||tool.name==='write')&&<Output label={view.label} text={view.text} clipped={tool.preview_truncated}/>}
    </div>}
  </details>;
});
