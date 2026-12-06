// Convert an owner-selected API graph to the existing registered workflow
// format. No model-specific node classes, automatic trust, or guessed outputs.
type GraphNode={class_type:string;inputs:Record<string,unknown>};
export type ApiGraph=Record<string,GraphNode>;
export type ImportOutput={node:string;history_key:string;extension:string;media_type:string};
export type ImportInput={node:string;input:string;label:string;kind:'asset'|'text';media_type:string};
const object=(value:unknown):value is Record<string,unknown>=>!!value&&typeof value==='object'&&!Array.isArray(value);
const token=(value:string)=>/^[a-zA-Z0-9_.-]{1,128}$/.test(value);
const media=(value:string)=>value.length<=128&&/^[a-z0-9!#$&^_.+-]+\/[a-z0-9!#$&^_.+-]+$/.test(value);
export function parseApiGraph(raw:string):ApiGraph{
 if(new TextEncoder().encode(raw).length>1024*1024)throw Error('Граф превышает 1 МиБ.');
 const value:unknown=JSON.parse(raw);
 if(!object(value)||!Object.keys(value).length||Object.keys(value).length>256||
    Object.values(value).some(node=>!object(node)||typeof node.class_type!=='string'||!node.class_type||!object(node.inputs)))
   throw Error('Нужен API-format JSON из ComfyUI (Export API), а не обычный workflow редактора.');
 return value as ApiGraph;
}
export function importedWorkflow(graph:ApiGraph,options:{id:string;label:string;outputs:ImportOutput[];inputs:ImportInput[]}){
 const {id,label,outputs,inputs}=options;
 if(!token(id)||!label.trim()||new TextEncoder().encode(label.trim()).length>256)throw Error('Укажи название и корректный ID workflow.');
 if(!outputs.length||outputs.length>32)throw Error('Укажи от 1 до 32 выходов.');
 if(inputs.length>64)throw Error('Слишком много входов.');
 const slots=new Set<string>();
 for(const o of outputs){
  if(!Object.hasOwn(graph,o.node)||!token(o.node)||!token(o.history_key)||!media(o.media_type)||!/^[a-z0-9]{1,16}$/.test(o.extension)||
      o.media_type==='image/png'&&o.extension!=='png'||o.media_type==='model/gltf-binary'&&o.extension!=='glb')
    throw Error('Проверь узел, ключ history, MIME-тип и расширение выхода.');
  const slot=JSON.stringify([o.node,o.history_key]);
  if(slots.has(slot))throw Error('Повторяющийся выход.');
  slots.add(slot);
 }
 const copy=JSON.parse(JSON.stringify(graph)) as ApiGraph;
 const bindings:Record<string,{node:string;input:string;owner_reviewed:true}>={};
 const targets=new Set<string>();
 const fields=inputs.map((f,i)=>{
  if(!f.label.trim()||new TextEncoder().encode(f.label.trim()).length>256||!Object.hasOwn(copy,f.node)||!Object.hasOwn(copy[f.node].inputs,f.input)||typeof copy[f.node].inputs[f.input]!=='string')
   throw Error('Выбери существующий строковый вход и его название.');
  const target=JSON.stringify([f.node,f.input]);
  if(targets.has(target))throw Error('Повторяющийся вход.');
  targets.add(target);
  const fieldId='input-'+(i+1);
  bindings[fieldId]={node:f.node,input:f.input,owner_reviewed:true};
  if(f.kind==='asset'){
   if(!media(f.media_type))throw Error('Укажи MIME-тип входного файла.');
   copy[f.node].inputs[f.input]='__lyra_reference__';
   return {id:fieldId,label:f.label.trim(),required:true,control:{kind:'assets',media_types:[f.media_type],max_count:1}};
  }
  return {id:fieldId,label:f.label.trim(),required:true,control:{kind:'text',max_length:8192,multiline:true}};
 });
 return {tab_id:'imported-workflows',tab_label:'Импортированные workflow',operation:{id,revision:'import',label:label.trim(),fields,output_media_types:[...new Set(outputs.map(o=>o.media_type))]},graph:copy,bindings,outputs:outputs.map(o=>({...o}))};
}
