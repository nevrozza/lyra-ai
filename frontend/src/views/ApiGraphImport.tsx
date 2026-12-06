import {useState} from 'react';
import {parseApiGraph,importedWorkflow,type ApiGraph,type ImportInput,type ImportOutput} from './imported-workflow';

const emptyOutput=():ImportOutput=>({node:'',history_key:'',extension:'',media_type:''});
const emptyInput=():ImportInput=>({node:'',input:'',label:'',kind:'asset',media_type:'image/png'});
export function ApiGraphImport({disabled,onBuild}:{disabled:boolean;onBuild:(json:string)=>void}){
 const [raw,setRaw]=useState(''),[graph,setGraph]=useState<ApiGraph>();
 const [label,setLabel]=useState(''),[id,setId]=useState('');
 const [outputs,setOutputs]=useState<ImportOutput[]>([emptyOutput()]);
 const [inputs,setInputs]=useState<ImportInput[]>([]);
 const [error,setError]=useState('');
 function resetGraph(value:string){
  setRaw(value);setGraph(undefined);setError('');setOutputs([emptyOutput()]);setInputs([]);
 }
 function parse(){
  try{setGraph(parseApiGraph(raw));setError('');if(!id)setId('workflow-'+crypto.randomUUID());}
  catch(e){setError(e instanceof Error?e.message:String(e));}
 }
 const nodes=Object.entries(graph??{});
 const patchOutput=(index:number,patch:Partial<ImportOutput>)=>setOutputs(old=>old.map((row,i)=>i===index?{...row,...patch}:row));
 const patchInput=(index:number,patch:Partial<ImportInput>)=>setInputs(old=>old.map((row,i)=>i===index?{...row,...patch}:row));
 function build(){
  if(!graph)return;
  try{onBuild(JSON.stringify(importedWorkflow(graph,{id,label,outputs,inputs}),null,2));setError('');}
  catch(e){setError(e instanceof Error?e.message:String(e));}
 }
 return <details className="strata-disclosure"><summary>Импорт API workflow из ComfyUI</summary>
  <div className="react-editor-body">
   <p className="secondary">В ComfyUI экспортируй API-format JSON. Проверь граф и установленные custom nodes: импорт не является песочницей. Только явно выбранные параметры станут доступны Client.</p>
   <label>Файл API JSON<input type="file" accept=".json,application/json" disabled={disabled} onChange={async e=>{
    const file=e.target.files?.[0];e.target.value='';if(!file)return;
    try{if(file.size>1024*1024)throw Error('Файл превышает 1 МиБ.');resetGraph(await file.text());}catch(e){setError(e instanceof Error?e.message:String(e));}
   }}/></label>
   <label>Или вставь API JSON<textarea rows={4} value={raw} disabled={disabled} maxLength={1024*1024} spellCheck={false} onChange={e=>resetGraph(e.target.value)}/></label>
   <button type="button" className="unload" disabled={disabled||!raw.trim()} onClick={parse}>Разобрать граф</button>
   {graph&&<>
    <p className="secondary">Нод в графе: {nodes.length}</p>
    <label>Название<input value={label} disabled={disabled} onChange={e=>setLabel(e.target.value)} placeholder="Генерация 3D-модели"/></label>
    <label>ID workflow<input value={id} disabled={disabled} onChange={e=>setId(e.target.value)}/></label>
    <strong>Выходы</strong>
    <p className="secondary">Укажи реальный ключ списка файлов из history выбранной ноды. Например, для GLB расширение glb и MIME model/gltf-binary. Ключ history зависит от конкретной ноды.</p>
    {outputs.map((row,i)=><div className="client-item" key={i}>
     <label>Выходная нода<select value={row.node} disabled={disabled} onChange={e=>patchOutput(i,{node:e.target.value})}><option value="">Выбрать</option>{nodes.map(([node,def])=><option key={node} value={node}>{node} · {def.class_type}</option>)}</select></label>
     <label>Ключ history<input value={row.history_key} disabled={disabled} onChange={e=>patchOutput(i,{history_key:e.target.value})}/></label>
     <label>Расширение без точки<input value={row.extension} disabled={disabled} onChange={e=>patchOutput(i,{extension:e.target.value})}/></label>
     <label>MIME-тип<input value={row.media_type} disabled={disabled} onChange={e=>patchOutput(i,{media_type:e.target.value})}/></label>
     {outputs.length>1&&<button type="button" className="unload" disabled={disabled} onClick={()=>setOutputs(old=>old.filter((_,n)=>n!==i))}>Удалить выход</button>}
    </div>)}
    <button type="button" className="unload" disabled={disabled||outputs.length>=32} onClick={()=>setOutputs(old=>[...old,emptyOutput()])}>＋ Выход</button>
    <strong>Изменяемые входы</strong>
    <p className="secondary">Можно выбрать текстовые параметры или входы для передаваемых файлов. Все остальные значения остаются фиксированными. Выбирай только безопасные входы, не пути, команды и URL.</p>
    {inputs.map((row,i)=><div className="client-item" key={i}>
     <label>Нода<select value={row.node} disabled={disabled} onChange={e=>patchInput(i,{node:e.target.value,input:''})}><option value="">Выбрать</option>{nodes.filter(([,def])=>Object.values(def.inputs).some(v=>typeof v==='string')).map(([node,def])=><option key={node} value={node}>{node} · {def.class_type}</option>)}</select></label>
     <label>Параметр<select value={row.input} disabled={disabled||!row.node} onChange={e=>patchInput(i,{input:e.target.value})}><option value="">Выбрать</option>{Object.entries(graph[row.node]?.inputs??{}).filter(([,v])=>typeof v==='string').map(([input])=><option key={input} value={input}>{input}</option>)}</select></label>
     <label>Название<input value={row.label} disabled={disabled} onChange={e=>patchInput(i,{label:e.target.value})}/></label>
     <label>Тип<select value={row.kind} disabled={disabled} onChange={e=>patchInput(i,{kind:e.target.value==='text'?'text':'asset'})}><option value="asset">Файл</option><option value="text">Текст</option></select></label>
     {row.kind==='asset'&&<label>MIME-тип файла<input value={row.media_type} disabled={disabled} onChange={e=>patchInput(i,{media_type:e.target.value})}/></label>}
     <button type="button" className="unload" disabled={disabled} onClick={()=>setInputs(old=>old.filter((_,n)=>n!==i))}>Удалить вход</button>
    </div>)}
    <button type="button" className="unload" disabled={disabled||inputs.length>=64} onClick={()=>setInputs(old=>[...old,emptyInput()])}>＋ Вход</button>
    <button type="button" disabled={disabled} onClick={build}>Подготовить описание для проверки</button>
    <p className="secondary">После подготовки проверь описание ниже и нажми «Зарегистрировать». Ноды и поля будут проверены по текущему инвентарю Compute.</p>
   </>}
   {error&&<p className="settings-feedback" data-error="true" role="alert">{error}</p>}
  </div>
 </details>;
}
