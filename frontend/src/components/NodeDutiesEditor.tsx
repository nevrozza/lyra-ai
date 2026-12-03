import {useState,useRef} from 'react';
import {Dialog} from './Dialog';
import type {ExecutionNode,Project} from '../api/types';

export function NodeDutiesEditor({project,nodes,onClose,onSave}:{project:Pick<Project,'name'|'node_duties'>;nodes:ExecutionNode[];onClose():void;onSave(node:string,duties:string):Promise<string>}){
 const [saved,setSaved]=useState<Record<string,string>>(()=>({...project.node_duties}));
 const [drafts,setDrafts]=useState<Record<string,string>>(()=>({...project.node_duties}));
 const [pending,setPending]=useState<string>(),busy=useRef(false);
 const [error,setError]=useState('');
 async function save(node:string){
  if(busy.current)return;
  const text=(drafts[node]??'').trim();
  if(new TextEncoder().encode(text).length>8000||text.includes('\0'))return;
  busy.current=true;setPending(node);setError('');
  try{const result=await onSave(node,text);setSaved(old=>({...old,[node]:result}));setDrafts(old=>({...old,[node]:result}));}
  catch(e){setError(e instanceof Error?e.message:String(e));}
  finally{busy.current=false;setPending(undefined);}
 }
 const dirty=nodes.some(node=>(drafts[node.id]??'').trim()!==(saved[node.id]??''));
 function close(){if(!dirty||window.confirm('Закрыть без сохранения изменений?'))onClose();}
 return <Dialog title="Обязанности нод" busy={!!pending} onClose={close} className="project-node-duties">
  <p className="secondary">{project.name}</p>
  <p className="secondary">Опиши, какие задачи лучше поручать каждому вычислительному исполнителю. Оркестратор сам выбирает ноды, модели и порядок выполнения. Это не разрешения на доступ к файлам.</p>
  {nodes.map(node=>{const value=drafts[node.id]??'',length=new TextEncoder().encode(value.trim()).length,valid=length<=8000&&!value.includes('\0'),changed=value.trim()!==(saved[node.id]??'');return <section className="node-duty-card" key={node.id}>
    <strong>{node.name}</strong>{node.status&&<p className="secondary">{node.inspection_available||node.status==='ready'?'Подключена':'Не в сети'}</p>}
    <p className="secondary">{node.workspace_mode==='inspection_only'?'Только просмотр настроек · требуется разрешение на проект':node.workspace_mode==='paired'?'Защищённое удалённое исполнение · последовательно':'Локальное исполнение · параллельность зависит от ресурсов'}</p>
    {node.execution_enabled!==false&&<p className="secondary">Ollama: до {node.parallel.ollama_max_tasks} задач / {node.parallel.ollama_max_models} моделей · RustingStrata: до {node.parallel.rustingstrata_max_tasks} задачи</p>}
    <label>Обязанности<textarea rows={4} value={value} disabled={!!pending} onChange={event=>setDrafts(old=>({...old,[node.id]:event.target.value}))} placeholder="Например: реализация функциональности, исправление ошибок, тесты…"/></label>
    <div className="node-duty-footer"><span className="secondary">{valid?(changed?'Несохранённые изменения':(saved[node.id]?'Сохранено':'Без специализации')):'Максимум 8000 байт'}</span><button type="button" disabled={!!pending||!valid||!changed} onClick={()=>void save(node.id)}>{pending===node.id?'Сохранение…':'Сохранить'}</button></div>
  </section>;})}
  {error&&<p className="settings-feedback" data-error="true" role="alert">{error}</p>}
  <footer><button className="unload" disabled={!!pending} onClick={close}>Закрыть</button></footer>
 </Dialog>;
}
