import {ModelPreview,type ModelSource} from './ModelPreview';
import {useEffect,useRef,useState,type ReactNode} from 'react';
import {appendReferencePins,appendReferenceSources,moveReference,sameReference,type ReferenceSource,type ReferencePin} from './pipelineReferenceSelection';
import {useQuery} from '@tanstack/react-query';
import {pipelineModules,chooseUnique,soleLocalSource,pipelinePage,type PipelineView} from './pipelineBlueprint';
import {useUi} from '../state/ui';
import {clientRequest,downloadGenerationFile,uploadGenerationEdit,artifactExtension,type GenerationFileAsset} from './api';
import {clientQueries} from './state';
import {WorkImages} from '../components/WorkImages';
import type {WorkImageAsset} from '../api/types';
import type {Status} from './types';
import {GenerationCard,GenerationDraft,generationSources,type GenerationReceipt} from './GenerationWidget';
import {PipelineTerminalApprovals} from './Projects';

type PipelineModule={label:string;steps:string[]};
type CompositionPort={step:string;label:string;kind:'artifacts'|'summary';media_types:string[];min?:number|null;max?:number|null};
type CompositionInput=CompositionPort&{step_label:string;field:string};
type CompositionPorts={inputs:CompositionInput[];outputs:CompositionPort[];sources:string[]};
type SharedContext={prompt:string;references:ReferencePin[]};
const sharedValue=(value?:Partial<SharedContext>):SharedContext=>({prompt:typeof value?.prompt==='string'?value.prompt:'',references:Array.isArray(value?.references)?value.references:[]});
const sharedConsumers=<T extends {action:{inputs?:Record<string,InputBinding>}},>(steps:T[],kind:string)=>steps.filter(s=>Object.values(s.action.inputs??{}).some(b=>b?.kind===kind));
type TemplatePlan={graph_templates?:{operation:{id:string;revision:string;fields:InputField[]}}[];reference_paths?:Record<string,string[]>;documentation?:Record<string,string[]>;shared?:SharedContext;label:string;modules?:PipelineModule[];steps:{id:string;label:string;action:{kind:string;target?:string;source?:string;operation?:string;revision?:string;instruction?:string;command?:string;inputs?:Record<string,InputBinding>}}[]};
type TemplateFile={schema_version:1;plan:TemplatePlan};
type TemplateRow={id:string;label:string;steps:number};
const libraryPath='/local/generation-pipeline/library';
const libraryKey=['client-owner','pipeline-library'];
const newId=()=>crypto.randomUUID().replaceAll('-','');
function PipelineViewSwitch({view,onChange,disabled=false}:{view:PipelineView;onChange:(view:PipelineView)=>void;disabled?:boolean}){
 return <div className="generation-switch" role="group" aria-label="Вид пайплайна">
  <button type="button" className="unload" aria-pressed={view==='cards'} disabled={disabled} onClick={()=>onChange('cards')}>Карточки</button>
  <button type="button" className="unload" aria-pressed={view==='list'} disabled={disabled} onClick={()=>onChange('list')}>Список</button>
  <button type="button" className="unload" aria-pressed={view==='blueprint'} disabled={disabled} onClick={()=>onChange('blueprint')}>Blueprint</button>
 </div>;
}
function PageNavigation({steps,index,onSelect,disabled=false,onFollow}:{steps:{id:string;label:string;state?:string}[];index:number;onSelect:(id:string)=>void;disabled?:boolean;onFollow?:()=>void}){
 if(index<0||!steps[index])return null;
 return <>
  <div className="generation-page-meta"><small className="secondary">Этап {index+1} из {steps.length}</small>{onFollow&&<button type="button" className="unload" disabled={disabled} onClick={onFollow}>К текущему этапу</button>}</div>
  <div className="generation-page-meter" aria-hidden="true">{steps.map((step,i)=><span key={step.id} data-done={step.state==='succeeded'} data-current={i===index}/>)}</div>
  <nav className="generation-page-nav" aria-label="Страницы пайплайна">
   <button type="button" className="unload" disabled={disabled||index===0} onClick={()=>onSelect(steps[index-1].id)}>‹ Назад</button>
   <select aria-label="Этап пайплайна" value={steps[index].id} disabled={disabled} onChange={e=>onSelect(e.target.value)}>{steps.map((step,i)=><option key={step.id} value={step.id}>{i+1}. {step.label}{step.state?' · '+(labels[step.state]??step.state):''}</option>)}</select>
   <button type="button" className="unload" disabled={disabled||index===steps.length-1} onClick={()=>onSelect(steps[index+1].id)}>Далее ›</button>
  </nav>
 </>;
}
function StageInputs({count,children}:{count:number;children:ReactNode}){
 const [open,setOpen]=useState(false);
 if(!count)return null;
 return <details className="generation-details" open={open} onToggle={e=>setOpen(e.currentTarget.open)}><summary>Входные артефакты ({count})</summary>{open&&children}</details>;
}
function BlueprintChain({children}:{children:ReactNode}){
 return <div className="generation-blueprint">{children}</div>;
}
function BlueprintNode({title,subtitle,children,open=false}:{title:string;subtitle:string;children:ReactNode;open?:boolean}){
 return <details className="generation-blueprint-node" open={open}>
  <summary><span className="generation-blueprint-dot" aria-hidden="true"/><span><strong>{title}</strong><small className="secondary">{subtitle}</small></span></summary>
  <div className="generation-fields generation-blueprint-content">{children}</div>
 </details>;
}
function DocumentationDraft({plan,disabled,onChange,images=false}:{plan:TemplatePlan;disabled:boolean;onChange:(plan:TemplatePlan)=>void;images?:boolean}){
 const [paths,setPaths]=useState(''),[target,setTarget]=useState(''),[error,setError]=useState('');
 const key=images?'reference_paths':'documentation';
 const eligible=plan.steps.filter(s=>images?s.action.kind==='generate'&&Object.entries(s.action.inputs??{}).filter(([field,b])=>b?.kind==='shared_references'&&plan.graph_templates?.find(t=>t.operation.id===s.action.operation&&t.operation.revision===s.action.revision)?.operation.fields.some(f=>f.id===field&&f.control.kind==='assets'&&f.control.media_types?.some(m=>m.startsWith('image/')))).length===1:s.action.kind==='agent'&&s.action.target==='worker'||s.action.kind==='generate'&&Object.values(s.action.inputs??{}).filter(b=>b?.kind==='shared_prompt').length===1);
 const docs=plan[key]??{};
 const entries=Object.entries(docs).filter(([,values])=>Array.isArray(values)&&values.length);
 if(!eligible.length&&!entries.length)return null;
 function assign(){
  const selected=[...new Set(paths.split('\n').map(p=>p.trim().replace(/\/$/,'')).filter(Boolean))];
  if(!selected.length||selected.some(p=>p.length>512||p.includes('\\')||p.includes(':')||p.split('/').some(part=>!part||part.startsWith('.')||part.endsWith('.')||part.endsWith(' ')))){setError('Укажи относительные пути внутри проекта.');return;}
  const stages=eligible.filter(s=>!target||s.id===target);
  if(!stages.length){setError('Выбери доступный этап.');return;}
  const documentation={...docs};
  for(const step of stages){const values=[...new Set([...(documentation[step.id]??[]),...selected])];if(values.length>16){setError('Не более 16 путей на этап.');return;}documentation[step.id]=values;}
  onChange({...plan,[key]:documentation});setPaths('');setError('');
 }
 return <details className="generation-details"><summary>{images?'Постоянные референсы проекта':'Документация проекта'}{entries.length?' · '+entries.length+' этапов':''}</summary><div className="generation-fields">
  {entries.map(([id,values])=><div key={id} className="generation-fields"><small className="secondary">{plan.steps.find(s=>s.id===id)?.label??id}</small>{values.map(path=><div key={path} className="generation-actions"><span>{path}</span><button type="button" className="unload" disabled={disabled} onClick={()=>{const documentation={...docs};const next=values.filter(p=>p!==path);if(next.length)documentation[id]=next;else delete documentation[id];onChange({...plan,[key]:documentation});}}>Убрать</button></div>)}</div>)}
  {!!eligible.length&&<><label className="generation-field">Файлы или папки<textarea rows={2} placeholder={images?"Путь к изображению или папке, по одному на строку":"Путь к Markdown или папке, по одному на строку"} value={paths} disabled={disabled} onChange={e=>{setPaths(e.target.value);setError('');}}/></label><label className="generation-field">Применять к<select value={target} disabled={disabled} onChange={e=>setTarget(e.target.value)}><option value="">Все подходящие этапы</option>{eligible.map(s=><option key={s.id} value={s.id}>{s.label}</option>)}</select></label><button type="button" className="unload" disabled={disabled||!paths.trim()} onClick={assign}>{images?'Добавить референсы':'Добавить документацию'}</button></>}
  {error&&<small className="secondary" role="alert">{error}</small>}
  <small className="secondary">{images?'Изображения читаются заново при запуске и дополняют общие референсы. Лимит зависит от workflow.':'Markdown из основной папки проекта читается заново перед выполнением этапа. Содержимое не сохраняется в шаблоне. Используй небольшие файлы (до 8 КиБ на этап).'}</small>
 </div></details>;
}
function DraftBlueprint({plan,disabled,onChange,view='blueprint'}:{plan:TemplatePlan;disabled:boolean;onChange:(plan:TemplatePlan)=>void;view?:PipelineView}){
 const [pinned,setPinned]=useState<string|null>(null);
 const draftPages=plan.steps.map((step,i)=>({id:String(i),label:step.label}));
 const page=pipelinePage(draftPages,pinned);
 function updateStep(index:number,change:Partial<TemplatePlan['steps'][number]>){
  onChange({...plan,steps:plan.steps.map((step,i)=>i===index?{...step,...change}:step)});
 }
 function updateAction(index:number,change:Partial<TemplatePlan['steps'][number]['action']>){
  updateStep(index,{action:{...plan.steps[index].action,...change}});
 }
 const renderStep=(step:TemplatePlan['steps'][number],index:number)=><div className="generation-details generation-fields" key={step.id??index}>
   <small className="secondary">{index+1}. {step.action.kind}{step.action.operation?' · '+step.action.operation:''}</small>
   <label className="generation-field">Название этапа<input value={step.label} maxLength={128} disabled={disabled} onChange={e=>updateStep(index,{label:e.target.value})}/></label>
   {typeof step.action.instruction==='string'&&<label className="generation-field">Инструкция<textarea rows={3} value={step.action.instruction} disabled={disabled} onChange={e=>updateAction(index,{instruction:e.target.value})}/></label>}
   {typeof step.action.command==='string'&&<label className="generation-field">Команда<textarea rows={3} value={step.action.command} disabled={disabled} onChange={e=>updateAction(index,{command:e.target.value})}/></label>}
   {Object.entries(step.action.inputs??{}).map(([field,binding])=>{
    if(binding?.kind==='shared_prompt')return <label key={field} className="generation-field">{field} · общий промпт<textarea rows={2} placeholder="Дополнение для этапа" value={binding.suffix??''} disabled={disabled} onChange={e=>updateAction(index,{inputs:{...step.action.inputs,[field]:{kind:'shared_prompt',suffix:e.target.value}}})}/></label>;
     if(binding?.kind==='shared_references')return <small key={field} className="secondary">{field} · общие референсы</small>;
     if(!binding||binding.kind!=='literal')return null;
    const value=binding.value;
    const change=(next:unknown)=>updateAction(index,{inputs:{...step.action.inputs,[field]:{...binding,value:next}}});
    return typeof value==='string'?<label key={field} className="generation-field">{field}<textarea rows={2} value={value} disabled={disabled} onChange={e=>change(e.target.value)}/></label>:typeof value==='boolean'?<label key={field}><input type="checkbox" checked={value} disabled={disabled} onChange={e=>change(e.target.checked)}/> {field}</label>:typeof value==='number'?<label key={field} className="generation-field">{field}<input type="number" step="any" value={value} disabled={disabled} onChange={e=>{if(e.target.value!==''&&Number.isFinite(e.target.valueAsNumber))change(e.target.valueAsNumber);}}/></label>:null;
   })}
  </div>;
 if(view==='cards')return <div className="generation-pages"><PageNavigation steps={draftPages} index={page} onSelect={setPinned}/><div className="generation-page-content">{page>=0&&renderStep(plan.steps[page],page)}</div></div>;
 return <BlueprintChain>{pipelineModules(plan.label,plan.steps,plan.modules).map((module,i)=><BlueprintNode key={module.steps[0]?.step.id??i} title={module.label} subtitle={module.steps.length+' этапов'}>{module.steps.map(({step,index})=>renderStep(step,index))}</BlueprintNode>)}</BlueprintChain>;
}
function templateSources(plan:TemplatePlan|undefined){
 return [...new Set((plan?.steps??[]).filter(s=>s.action.kind==='generate'&&typeof s.action.source==='string').map(s=>s.action.source!))];
}
function downloadTemplate(template:TemplateFile){
 const url=URL.createObjectURL(new Blob([JSON.stringify(template)],{type:'application/json'}));
 const link=document.createElement('a');link.href=url;link.download='lyra-pipeline.json';link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
}

type Candidate={job_id:string;asset:GenerationFileAsset};
type GenerationVersion={index:number;job_id:string;definition_revision:string;restored_from:number|null;external_edit?:boolean;active:boolean};
type VersionPreview={job_id:string;submission:unknown;external_edit?:boolean;assets:WorkImageAsset[];files?:GenerationFileAsset[]};
type ExportRoot={id:string;root:string;identity:string;named_folders?:{name:string;purpose:string;path:string}[]};
type WorkTarget={id:string;name:string;models:string[];vision_models:string[]};

type InputBinding={kind:string;suffix?:string;extra?:ReferencePin[];value?:unknown;from?:string;files?:ReferencePin[];version?:number;assets?:string[]};
type InputField={id:string;label:string;description?:string;required?:boolean;advanced?:boolean;default?:unknown;control:{kind:string;min?:number;max?:number;max_length?:number;multiline?:boolean;choices?:{label:string;value:string}[];media_types?:string[];max_count?:number}};
type ReferenceRoots={roots:{id:string;root:string}[];named_folders:{name:string;purpose:string;root_id:string;path:string}[]};
type ReferenceEntry={name:string;path:string;directory:boolean};
const pipelinePath='/local/generation-pipeline';
const referenceMime:Record<string,string>={png:'image/png',jpg:'image/jpeg',jpeg:'image/jpeg',webp:'image/webp',bmp:'image/bmp',tif:'image/tiff',tiff:'image/tiff',gif:'image/gif',heic:'image/heic',heif:'image/heif',avif:'image/avif',wav:'audio/wav',mp3:'audio/mpeg',flac:'audio/flac',m4a:'audio/mp4',aac:'audio/aac',ogg:'audio/ogg',opus:'audio/opus',mp4:'video/mp4',mov:'video/quicktime',webm:'video/webm',mkv:'video/x-matroska',avi:'video/x-msvideo',glb:'model/gltf-binary',gltf:'model/gltf+json',obj:'model/obj',stl:'model/stl'};
const mediaMatches=(types:string[],media:string)=>types.includes(media)||types.includes(media.split('/')[0]+'/*');
const mediaLabel=(type:string)=>type==='image/*'?'Изображения':type==='audio/*'?'Аудио':type==='video/*'?'Видео':type;
type NativeLauncher={available:boolean;pending:boolean;folder?:{id:string;path:string|null};files?:{id:string;paths:string[]}};
function referenceFormat(path:string,types:string[]){
 const extension=path.split('.').pop()?.toLowerCase()??'';
 if(!/^[a-z0-9]{1,16}$/.test(extension))return undefined;
 const media_type=referenceMime[extension]??types.find(t=>t.split('/').pop()===extension);
 return media_type&&mediaMatches(types,media_type)?{media_type,extension}:undefined;
}
function ReferencePicker({project,chat,node,field,minCount,files,disabled,onChange}:{project:string;chat:string;node:string;field:InputField;minCount?:number;files:ReferencePin[];disabled:boolean;onChange:(files:ReferencePin[])=>void}){
 const [open,setOpen]=useState(false),[root,setRoot]=useState('primary'),[folder,setFolder]=useState('');
 const [chosen,setChosen]=useState<ReferenceSource[]>(files.map(f=>f.source)),[busy,setBusy]=useState(false),[error,setError]=useState('');
 const limit=field.control.max_count??1,minimum=minCount??limit,types=field.control.media_types??[];
 const validCount=(count:number)=>count<=limit;
 const countLabel=minimum===limit?String(limit):minimum===0?'до '+limit:minimum+'–'+limit;
 const [pick,setPick]=useState<{id:string;folder:boolean}|null>(null);
 const consumed=useRef<string|null>(null);
 const launcher=useQuery({queryKey:['pipeline-native-launcher'],queryFn:({signal})=>clientRequest<{launcher:NativeLauncher}>('/local/status',undefined,signal),retry:false,refetchInterval:pick?750:false,refetchIntervalInBackground:!!pick});
 const scope={project_id:project,chat_id:chat,node_id:node};
 const roots=useQuery({queryKey:['pipeline-reference-roots',project,chat,node],queryFn:({signal})=>clientRequest<ReferenceRoots>(pipelinePath,{...scope,action:'reference_roots'},signal),enabled:open&&!!node,retry:false});
 const entries=useQuery({queryKey:['pipeline-reference-browse',project,chat,node,root,folder],queryFn:({signal})=>clientRequest<ReferenceEntry[]>(pipelinePath,{...scope,action:'reference_browse',root_id:root,path:folder},signal),enabled:open&&!!node&&!!roots.data?.roots.some(r=>r.id===root),retry:false});
 async function nativePick(folder:boolean){
  if(disabled||busy||pick)return;
  setBusy(true);setError('');
  try{
   const result=await clientRequest<{id:string}>('/local/launcher',{action:folder?'pick_folder':'pick_files'});
   setPick({id:result.id,folder});void launcher.refetch();
  }catch(e){setError(err(e));}finally{setBusy(false);}
 }
 useEffect(()=>{
  if(!pick||consumed.current===pick.id)return;
  if(launcher.isError){setError('Не удалось получить результат системного окна.');setPick(null);return;}
  if(!launcher.data)return;
  const current=launcher.data.launcher;
  const result=pick.folder?current.folder:current.files;
  if(result?.id!==pick.id){
   // A previous cached idle snapshot is not a cancellation.
   return;
  }
  consumed.current=pick.id;
  setPick(null);
  if(disabled)return;
  setBusy(true);
  void clientRequest<ReferencePin[]>(pipelinePath,{...scope,action:'reference_native',pick_id:pick.id,folder:pick.folder,media_types:types,limit}).then(pins=>{
   if(pins.length)onChange(appendReferencePins(files,pins,limit));
  }).catch(e=>setError(err(e))).finally(()=>setBusy(false));
 },[pick,launcher.data,launcher.isError,disabled,project,chat,node,limit,minimum]);
 const same=sameReference;
 const locked=disabled||busy||!!pick;
 const candidates=(entries.data??[]).flatMap(e=>{const format=!e.directory&&referenceFormat(e.path,types);return format?[{root_id:root,path:e.path,format}]:[];});
 const folderSelection=appendReferenceSources(chosen,candidates);
 const folderAdded=folderSelection.length-chosen.length;
 async function apply(){
  if(disabled||busy||!validCount(chosen.length))return;
  if(!chosen.length){onChange([]);setOpen(false);return;}
  setBusy(true);setError('');
  try{
   const newSources=chosen.filter(source=>!files.some(pin=>same(pin.source,source)));
   const added=newSources.length?await clientRequest<ReferencePin[]>(pipelinePath,{...scope,action:'reference_describe',sources:newSources}):[];
   const ordered=chosen.flatMap(source=>{
    const pin=files.find(p=>same(p.source,source))??added.find(p=>same(p.source,source));
    if(!pin)throw new Error('Не удалось проверить выбранный файл: '+source.path);
    return [pin];
   });
   onChange(appendReferencePins([],ordered,limit));setOpen(false);
  }catch(e){setError(err(e));}finally{setBusy(false);}
 }
 return <div className="generation-fields">
  <small className="secondary">Файлы из разрешённых папок проекта · {files.length} (нужно {countLabel}). Форматы: {types.map(mediaLabel).join(', ')}</small>
  {!open&&files.map((f,i)=><div className="generation-source-status" key={f.asset_id}>
   <small style={{overflowWrap:'anywhere'}}>{i+1}. {f.source.path}</small>
   <div className="generation-actions">
    <button type="button" className="unload" aria-label="Переместить выше" disabled={locked||i===0} onClick={()=>onChange(moveReference(files,i,-1))}>↑</button>
    <button type="button" className="unload" aria-label="Переместить ниже" disabled={locked||i===files.length-1} onClick={()=>onChange(moveReference(files,i,1))}>↓</button>
    <button type="button" className="unload" aria-label={'Убрать '+f.source.path} disabled={locked} onClick={()=>onChange(files.filter(p=>p.asset_id!==f.asset_id))}>Убрать</button>
   </div>
  </div>)}
  {!open&&files.length<minimum&&<small className="secondary">Добавь ещё {minimum-files.length} файлов для запуска.</small>}
  {!open?<div className="generation-actions">
   {launcher.data?.launcher.available&&<><button type="button" className="unload" disabled={disabled||busy||!!pick||launcher.data.launcher.pending||!node} onClick={()=>void nativePick(false)}>Добавить файлы…</button><button type="button" className="unload" disabled={disabled||busy||!!pick||launcher.data.launcher.pending||!node} onClick={()=>void nativePick(true)}>Добавить папку…</button></>}
   {pick&&<><small className="secondary">Ожидаем системное окно…</small><button type="button" className="unload" onClick={()=>setPick(null)}>Закрыть ожидание</button></>}
   <button type="button" className="unload" disabled={disabled||busy||!!pick||!node} onClick={()=>{setChosen(files.map(f=>f.source));setError('');setOpen(true);}}>{launcher.data?.launcher.available?'Обзор проекта':'Выбрать папку или файлы'}</button>{files.length>0&&<button type="button" className="unload" disabled={locked} onClick={()=>{onChange([]);setError('');}}>Очистить всё</button>}</div>:<>
   <label className="generation-field">Корень проекта<select value={root} disabled={disabled||busy} onChange={e=>{setRoot(e.target.value);setFolder('');}}>{(roots.data?.roots??[]).map(r=><option key={r.id} value={r.id}>{r.root}</option>)}</select></label>
   {!!roots.data?.named_folders.length&&<label className="generation-field">Именованная папка<select value="" disabled={disabled||busy} onChange={e=>{if(e.target.value){const [r,p]=JSON.parse(e.target.value) as [string,string];setRoot(r);setFolder(p==='.'?'':p);}}}><option value="">Перейти к папке</option>{roots.data.named_folders.map(f=><option key={f.root_id+':'+f.path+':'+f.name} value={JSON.stringify([f.root_id,f.path])}>{f.name} · {f.purpose}</option>)}</select></label>}
   <div className="generation-source-status"><small style={{overflowWrap:'anywhere'}}>{folder||'Корень'}</small><button type="button" className="unload" disabled={disabled||busy||!folder} onClick={()=>setFolder(folder.split('/').slice(0,-1).join('/'))}>На уровень выше</button></div>
   {roots.isError&&<p className="secondary">{err(roots.error)}</p>}{entries.isError&&<p className="secondary">{err(entries.error)}</p>}
   {(entries.isFetching||roots.isFetching)&&<small className="secondary">Читаем папку…</small>}
   <div style={{maxHeight:240,overflowY:'auto'}}>{(entries.data??[]).filter(e=>e.directory).map(e=><div key={e.path}><button type="button" className="unload" disabled={disabled||busy} onClick={()=>setFolder(e.path)}>📁 {e.name}</button></div>)}
    {candidates.map(c=><label key={c.path} className="generation-field"><span><input type="checkbox" checked={chosen.some(x=>same(x,c))} disabled={disabled||busy||(!chosen.some(x=>same(x,c))&&chosen.length>=limit)} onChange={e=>setChosen(old=>e.target.checked?[...old,c]:old.filter(x=>!same(x,c)))}/> {c.path.split('/').pop()}</span></label>)}
   </div>
   <div className="generation-actions"><button type="button" className="unload" disabled={disabled||busy||!folderAdded||folderSelection.length>limit} onClick={()=>setChosen(old=>appendReferenceSources(old,candidates))}>Добавить файлы этой папки ({folderAdded})</button></div>
   {folderSelection.length>limit&&<small className="secondary">Все файлы этой папки вместе с текущими превысят лимит этапа. Выбери нужные вручную.</small>}
   {chosen.map((c,i)=><div className="generation-source-status" key={c.root_id+':'+c.path}><small style={{overflowWrap:'anywhere'}}>{i+1}. {c.path}</small><div className="generation-actions"><button type="button" className="unload" disabled={busy||disabled||i===0} onClick={()=>setChosen(old=>moveReference(old,i,-1))}>↑</button><button type="button" className="unload" disabled={busy||disabled||i===chosen.length-1} onClick={()=>setChosen(old=>moveReference(old,i,1))}>↓</button><button type="button" className="unload" disabled={busy||disabled} onClick={()=>setChosen(old=>old.filter(x=>!same(x,c)))}>Убрать</button></div></div>)}
   <small className="secondary">Выбрано {chosen.length} (нужно {countLabel}). Порядок соответствует входам графа. Можно добавлять файлы постепенно. Выбор папки не рекурсивный.</small>
   <div className="generation-actions"><button type="button" className="unload" disabled={busy} onClick={()=>setOpen(false)}>Отмена</button><button type="button" disabled={disabled||busy||!validCount(chosen.length)} onClick={()=>void apply()}>{busy?'Проверяем файлы…':'Применить выбор'}</button></div>
  </>}
  {error&&<p className="settings-feedback" data-error="true">{error}</p>}
 </div>;
}
function randomInputs(step:Step,action:Step['action']):Step['action']{
 const inputs={...action.inputs};
 for(const field of step.input_fields??[]){
  const min=field.control.min,max=field.control.max;
  if(!step.randomize_fields?.includes(field.id)||field.control.kind!=='integer'||min===undefined||max===undefined||min>=max)continue;
  const previous=inputs[field.id]?.value??field.default;
  let value=Math.min(max,Math.max(min,Math.floor(min+Math.random()*(max-min+1))));
  if(value===previous)value=value===max?min:value+1;
  inputs[field.id]={kind:'literal',value};
 }
 return {...action,inputs};
}
function SharedContextEditor({value,project,chat,node,hasPrompt,hasReferences,disabled,onChange}:{value:SharedContext;project:string;chat:string;node:string;hasPrompt:boolean;hasReferences:boolean;disabled:boolean;onChange:(value:SharedContext)=>void}){
 return <div className="generation-fields">
  {hasPrompt&&<label className="generation-field">Общий промпт<textarea rows={4} maxLength={8192} value={value.prompt} disabled={disabled} onChange={e=>onChange({...value,prompt:e.target.value})}/></label>}
  {hasReferences&&<><strong>Общие референсы</strong><ReferencePicker project={project} chat={chat} node={node} field={{id:'shared-references',label:'Референсы',control:{kind:'assets',media_types:['image/*'],max_count:64}}} minCount={0} files={value.references} disabled={disabled} onChange={references=>onChange({...value,references})}/></>}
  <small className="secondary">Применяется только к этапам, использующим общий контекст. Собственные входы и результаты предыдущих этапов не заменяются.</small>
 </div>;
}
function RunSharedEditor({run,disabled,onSave}:{run:Run;disabled:boolean;onSave:(shared:SharedContext)=>Promise<boolean>}){
 const value=sharedValue(run.shared);
 const [draft,setDraft]=useState<SharedContext|null>(null);
 const [revision,setRevision]=useState(run.revision);
 const prompt=sharedConsumers(run.steps,'shared_prompt');
 const references=sharedConsumers(run.steps,'shared_references');
 if(!prompt.length&&!references.length)return null;
 const node=references.find(s=>s.source_node&&!s.source_node.startsWith('api:'))?.source_node??'';
 return <div className="generation-details generation-fields">
  <strong>Общий контекст</strong>
  {draft?<><SharedContextEditor value={draft} project={run.scope.project_id} chat={run.scope.chat_id} node={node} hasPrompt={!!prompt.length} hasReferences={!!references.length} disabled={disabled||revision!==run.revision} onChange={setDraft}/>
   {revision!==run.revision&&<small className="secondary">Пайплайн изменился. Открой редактирование заново.</small>}
   <div className="generation-actions"><button type="button" className="unload" onClick={()=>setDraft(null)}>Отмена</button><button type="button" disabled={disabled||revision!==run.revision} onClick={()=>{void onSave(draft).then(ok=>{if(ok)setDraft(null);});}}>Сохранить</button></div></>:<>
   {!!prompt.length&&<p style={{whiteSpace:'pre-wrap'}}>{value.prompt||'Промпт не задан'}</p>}
   {!!references.length&&<small className="secondary">Референсы: {value.references.length}</small>}
   <button type="button" className="unload" disabled={disabled} onClick={()=>{setRevision(run.revision);setDraft(value);}}>Изменить</button></>}
 </div>;
}
function editableAction(step:Step):Step['action']{
 const action:Step['action']=JSON.parse(JSON.stringify(step.action));
 if(step.input_fields?.length){
  action.inputs={...action.inputs};
  for(const field of step.input_fields){
   if(action.inputs[field.id])continue;
   if(field.control.kind==='assets')action.inputs[field.id]={kind:'project_files',files:[]};
   else if(field.default!==undefined)action.inputs[field.id]={kind:'literal',value:field.default};
   else if(field.required){
    const c=field.control;
    action.inputs[field.id]={kind:'literal',value:c.kind==='text'?'':c.kind==='boolean'?false:c.kind==='select'?c.choices?.[0]?.value??'':c.min??0};
   }
  }
 }
 return action;
}
type Step={agent_pin?:{node_id:string;model:string}|null;agent_manual?:boolean;fixed_graph?:boolean;initial_inputs?:Record<string,InputBinding>|null;asset_normalize_to?:Record<string,string>|null;asset_min_counts?:Record<string,number>|null;needs_inputs?:boolean;input_fields?:InputField[]|null;randomize_fields?:string[]|null;source_node?:string|null;export_target?:{root_id:string;path:string;image_id:string}|null;work_request?:string|null;work_worker?:{node_id:string;model:string}|null;agent_worker?:{node_id:string;model:string}|null;agent_summary?:string|null;agent_attempt?:number|null;decision_worker?:{node_id:string;model:string}|null;decision_mode?:'manual'|'orchestrator'|'lyra'|null;proposed_mode?:'manual'|'orchestrator'|'lyra'|null;decision_attempt?:number|null;decision_origin?:'manual'|'orchestrator'|'lyra'|null;action:{kind:string;command?:string;from?:string[];outputs?:{name:string;media_type:string}[];timeout_secs?:number;access?:'inspect'|'work';target?:'worker'|'orchestrator';instruction?:string;output?:string;source?:string;operation?:string;revision?:string;inputs?:Record<string,InputBinding>};previous_jobs?:string[];result_versions?:number;generation_versions?:GenerationVersion[];id:string;label:string;kind:'generate'|'terminal'|'select'|'review'|'agent'|'export';state:string;detail?:string;ready:boolean;job_id?:string;images:string[];candidates:Candidate[];min:number;max:number};
type Run={reference_paths?:Record<string,string[]>;documentation?:Record<string,string[]>;shared?:SharedContext;discarded?:boolean;draft_control_available?:boolean;template_save_available?:boolean;modules?:PipelineModule[];composition_outputs?:CompositionPort[];scope:{project_id:string;chat_id:string;job_id:string};actor:'manual'|'orchestrator';label:string;revision:number;after_sequence:number;created_ms:number;paused:boolean;running:boolean;done:boolean;auto?:boolean;auto_error?:string|null;steps:Step[]};
const key=(project:string,chat:string)=>['client-owner','native-pipeline',project,chat];
const labels:Record<string,string>={pending:'Ожидает',running:'Выполняется',succeeded:'Готово',failed:'Ошибка',cancelled:'Отменён',changes_requested:'Нужны изменения',replay_required:'Требуется подтверждение'};
const err=(e:unknown)=>e instanceof Error?e.message:String(e);
export function usePipelineRuns(project:string,chat:string|null,visible:boolean){
 return useQuery({queryKey:key(project,chat??''),queryFn:({signal})=>clientRequest<Run[]>('/local/generation-pipeline',{action:'list',project_id:project,chat_id:chat},signal),enabled:visible&&!!project&&!!chat,retry:false,refetchInterval:visible?1500:false});
}
function PreviousResultPicker({step,field,binding,receipts,disabled,onChange}:{step:Step;field:InputField;binding:InputBinding;receipts:GenerationReceipt[];disabled:boolean;onChange:(binding:InputBinding)=>void}){
 const versions=step.generation_versions??[];
 const [version,setVersion]=useState(binding.version??versions[versions.length-1]?.index??0);
 const [chosen,setChosen]=useState<string[]>(binding.kind==='previous_result'?binding.assets??[]:[]);
 const current=versions.find(v=>v.index===version);
 const receipt=receipts.find(r=>r.scope.job_id===current?.job_id&&r.state==='succeeded');
 const allowed=(receipt?[...receipt.image_assets,...(receipt.file_assets??[])]:[]).filter(a=>mediaMatches(field.control.media_types??[],a.mime_type));
 const selected=chosen.filter(id=>allowed.some(a=>a.id===id));
 const max=field.control.max_count??1,min=Math.max(1,step.asset_min_counts?.[field.id]??max);
 return <details className="generation-details">
  <summary>Использовать предыдущий результат как вход</summary>
  <div className="generation-fields">
   <small className="secondary">Выбранные файлы этой версии будут переданы модели при новом запуске. Остальные параметры можно изменить отдельно.</small>
   <select aria-label="Версия для повторной генерации" value={version} disabled={disabled} onChange={e=>{setVersion(Number(e.target.value));setChosen([]);}}>
    {[...versions].reverse().map(v=><option key={v.index} value={v.index}>Версия {v.index+1}{v.active?' · текущая':''}</option>)}
   </select>
   {!receipt?<small className="secondary">Загрузка артефактов версии…</small>:!allowed.length?<small className="secondary">В этой версии нет файлов подходящего формата.</small>:allowed.map((a,i)=><div key={a.id} className="generation-fields">
    {a.mime_type==='image/png'&&<WorkImages scope={receipt.scope} assets={receipt.image_assets.filter(image=>image.id===a.id)}/>}
    <label><input type="checkbox" checked={selected.includes(a.id)} disabled={disabled||(!selected.includes(a.id)&&selected.length>=max&&max!==1)} onChange={e=>setChosen(old=>e.target.checked?(max===1?[a.id]:[...old,a.id]):old.filter(id=>id!==a.id))}/> {i+1}. {artifactExtension(a).toUpperCase()} · {(a.byte_size/1048576).toFixed(2)} МиБ</label>
   </div>)}
   <small className="secondary">Выбрано {selected.length} · нужно {min===max?min:min+'–'+max}</small>
   <div className="generation-actions">
    {binding.kind==='previous_result'&&<button type="button" className="unload" disabled={disabled} onClick={()=>onChange(step.initial_inputs?.[field.id]??{kind:'project_files',files:[]})}>Вернуть исходный источник</button>}
    <button type="button" disabled={disabled||selected.length<min||selected.length>max} onClick={()=>onChange({kind:'previous_result',version,assets:selected})}>Использовать выбранное</button>
   </div>
  </div>
 </details>;
}
function compatiblePorts(output:CompositionPort,input:CompositionInput){
 return output.kind===input.kind&&output.media_types.every(m=>input.media_types.includes(m)||input.media_types.includes(m.split('/')[0]+'/*'))
  &&(output.min==null||input.max==null||output.min<=input.max)&&(output.max==null||input.min==null||output.max>=input.min);
}
function portDescription(port:CompositionPort){
 const kind=port.kind==='summary'?'Текст':port.media_types.map(mediaLabel).join(', ');
 return kind+(port.min!=null&&port.max!=null?' · '+(port.min===port.max?port.min:port.min+'–'+port.max):'');
}
function PipelineComposer({leftId,leftLabel,live,project,status,disabled,onSaved,onAppended,view='list'}:{leftId?:string;leftLabel:string;live?:Run;project:string;status?:Status;disabled:boolean;onSaved?:(row:TemplateRow)=>void;onAppended?:(run:Run)=>void;view?:PipelineView}){
 const [right,setRight]=useState(''),[from,setFrom]=useState(''),[to,setTo]=useState(''),[name,setName]=useState(''),[assign,setAssign]=useState<Record<string,string>>({});
 const [busy,setBusy]=useState(false),[error,setError]=useState('');
 const library=useQuery({queryKey:libraryKey,queryFn:({signal})=>clientRequest<TemplateRow[]>(libraryPath,{action:'list'},signal),refetchInterval:3000,retry:false});
 const leftPorts=useQuery({queryKey:[...libraryKey,'ports',leftId],queryFn:({signal})=>clientRequest<CompositionPorts>(libraryPath,{action:'ports',id:leftId},signal),enabled:!live&&!!leftId,refetchInterval:3000,retry:false});
 const rightPorts=useQuery({queryKey:[...libraryKey,'ports',right],queryFn:({signal})=>clientRequest<CompositionPorts>(libraryPath,{action:'ports',id:right},signal),enabled:!!right,refetchInterval:3000,retry:false});
 const outputs=(live?live.composition_outputs?.filter(p=>live.steps.some(s=>s.id===p.step&&s.state==='succeeded')):leftPorts.data?.outputs)??[];
 const eligible=outputs.filter(p=>(rightPorts.data?.inputs??[]).some(input=>compatiblePorts(p,input)));
 const output=chooseUnique(eligible,from,p=>p.step);
 const candidates=output?(rightPorts.data?.inputs??[]).filter(p=>compatiblePorts(output,p)):[];
 const input=chooseUnique(candidates,to,p=>JSON.stringify([p.step,p.field]));
 const title=name.trim()||(leftLabel+' → '+(library.data?.find(t=>t.id===right)?.label??'')).slice(0,128);
 const nodes=generationSources(status,project);
 const sourceIds=rightPorts.data?.sources??[];
 const defaultSource=soleLocalSource(nodes);
 const assigned=Object.fromEntries(sourceIds.map(id=>[id,assign[id]??defaultSource]));
 const missing=!!live&&sourceIds.some(id=>!nodes.some(n=>n.id===assigned[id]));
 const blocked=disabled||busy||!right||!output||!input||missing||leftPorts.isFetching||rightPorts.isFetching||leftPorts.isError||rightPorts.isError||(!live&&!leftId);
 async function connect(){
  if(blocked||!output||!input)return;
  setBusy(true);setError('');
  const link={from:output.step,to:input.step,field:input.field};
  try{
   if(live){
    const row=await clientRequest<Run>(libraryPath,{action:'append',project_id:live.scope.project_id,chat_id:live.scope.chat_id,run_id:live.scope.job_id,revision:live.revision,template_id:right,label:title,link,sources:assigned});
    onAppended?.(row);
   }else{
    const row=await clientRequest<TemplateRow>(libraryPath,{action:'compose',id:newId(),left:leftId,right,label:title,link});
    onSaved?.(row);
   }
   setRight('');setFrom('');setTo('');setName('');setAssign({});
  }catch(e){setError(err(e));}finally{setBusy(false);void clientQueries.invalidateQueries({queryKey:libraryKey});}
 }
 const picker=<label className="generation-field">Следующий пайплайн<select value={right} disabled={disabled||busy} onChange={e=>{setRight(e.target.value);setFrom('');setTo('');setAssign({});setError('');}}><option value="">Выбери из библиотеки</option>{(library.data??[]).map(t=><option key={t.id} value={t.id}>{t.label} · {t.steps} этапов</option>)}</select></label>;
 const ports=<>
  {(eligible.length>1||!!from&&!output&&eligible.length>0)&&<label className="generation-field">Что передать<select value={output?.step??''} disabled={disabled||busy} onChange={e=>{setFrom(e.target.value);setTo('');}}><option value="">Выбери результат</option>{eligible.map(p=><option key={p.step} value={p.step}>{p.label} · {portDescription(p)}</option>)}</select></label>}
  {(candidates.length>1||!!to&&!input&&candidates.length>0)&&<label className="generation-field">Куда передать<select value={input?JSON.stringify([input.step,input.field]):''} disabled={disabled||busy} onChange={e=>setTo(e.target.value)}><option value="">Выбери поле</option>{candidates.map(p=><option key={JSON.stringify([p.step,p.field])} value={JSON.stringify([p.step,p.field])}>{p.step_label} · {p.label} ({portDescription(p)})</option>)}</select></label>}
  {right&&rightPorts.data&&(live||leftPorts.data)&&!eligible.length&&<p className="secondary">Нет совместимых входов и выходов.</p>}
  {input&&output&&<small className="secondary">{output.label} → {input.step_label} / {input.label}</small>}
 </>;
 const sourceFields=!!live&&sourceIds.map(id=><label key={id} className="generation-field">Источник · {id}<select value={assigned[id]??''} disabled={disabled||busy} onChange={e=>setAssign(old=>({...old,[id]:e.target.value}))}><option value="">Выбери Compute или API</option>{nodes.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select></label>);
 return <div className="generation-fields">
  {view==='blueprint'?<BlueprintChain>
   <BlueprintNode title={leftLabel} subtitle={output?.label??'Предыдущий пайплайн'}><small className="secondary">{output?portDescription(output):'Результат предыдущего пайплайна'}</small></BlueprintNode>
   <BlueprintNode title={library.data?.find(t=>t.id===right)?.label??'Добавить пайплайн'} subtitle={input?'Совместимое соединение':'Следующий модуль'} open>{picker}{ports}</BlueprintNode>
  </BlueprintChain>:<>{picker}{ports}</>}
  {right&&(rightPorts.isFetching||leftPorts.isFetching)&&<small className="secondary">Проверяем совместимость…</small>}
  {missing&&sourceFields}
  {right&&<details className="generation-details"><summary>Дополнительно</summary><div className="generation-fields">
   <label className="generation-field">Название цепочки<input maxLength={128} value={name} placeholder={title} disabled={disabled||busy} onChange={e=>setName(e.target.value)}/></label>
   {!missing&&sourceFields}
   <small className="secondary">{live?'История сохраняется. Автопродвижение будет выключено.':'Исходные шаблоны не изменятся.'} Форматы и количество файлов проверяются при запуске.</small>
  </div></details>}
  {(library.isError||leftPorts.isError||rightPorts.isError)&&<p className="secondary">{err(library.error??leftPorts.error??rightPorts.error)}</p>}
  {error&&<p className="settings-feedback" data-error="true">{error}</p>}
  <button type="button" disabled={blocked} onClick={()=>void connect()}>{busy?'Соединяем…':live?'Добавить':'Соединить'}</button>
 </div>;
}
function FixedGraphDetails({run,step}:{run:Run;step:Step}){
 const [open,setOpen]=useState(false);
 const query=useQuery({queryKey:['pipeline-fixed-graph',run.scope.project_id,run.scope.chat_id,run.scope.job_id,run.revision,step.id],queryFn:({signal})=>clientRequest<{graph:unknown}>(pipelinePath,{action:'fixed_graph',project_id:run.scope.project_id,chat_id:run.scope.chat_id,run_id:run.scope.job_id,revision:run.revision,step:step.id},signal),enabled:open,retry:false});
 return <details className="generation-details" open={open} onToggle={e=>setOpen(e.currentTarget.open)}><summary>Workflow JSON</summary>{open&&(query.isError?<p className="secondary">{err(query.error)}</p>:query.data?<pre className="react-message-text">{JSON.stringify(query.data.graph,null,2)}</pre>:<small className="secondary">Загрузка workflow…</small>)}</details>;
}
export function PipelineCard({run,readOnly,receipts=[],status}:{run:Run;readOnly:boolean;receipts?:GenerationReceipt[];status?:Status}){
 const [pending,setPending]=useState(false),[error,setError]=useState(''),[selection,setSelection]=useState<Record<string,string[]>>({}),[feedback,setFeedback]=useState<Record<string,string>>({});
 const [edit,setEdit]=useState<{step:string;revision:number;action:Step['action'];graph?:string}|null>(null);
 const [refinement,setRefinement]=useState<Record<string,string>>({});
 const scope={project_id:run.scope.project_id,chat_id:run.scope.chat_id,run_id:run.scope.job_id};
 const [manualText,setManualText]=useState<Record<string,string>>({});
 const models:ModelSource[]=receipts.filter(r=>r.scope.project_id===scope.project_id&&r.scope.chat_id===scope.chat_id&&
  (r.pipeline_run_id===scope.run_id||run.steps.some(s=>s.job_id===r.scope.job_id||s.previous_jobs?.includes(r.scope.job_id))))
  .flatMap(r=>(r.file_assets??[]).map(asset=>({scope:r.scope,asset,label:run.steps.find(s=>s.id===r.pipeline_step_id||s.job_id===r.scope.job_id)?.label??'Версия'})));
 const compact=run.steps.length===1&&run.steps[0].kind==='generate';
 const [templateName,setTemplateName]=useState<string|null>(null),[savedTemplate,setSavedTemplate]=useState('');
 const [composeOpen,setComposeOpen]=useState(false);
 const view=useUi(s=>s.pipelineView),setView=useUi(s=>s.setPipelineView);
 const [pinnedPage,setPinnedPage]=useState<string|null>(null);
 const pageIndex=pipelinePage(run.steps,edit?.step??pinnedPage);
 const rail=useRef<HTMLElement>(null);
 useEffect(()=>{
  const el=rail.current,active=el?.children[pageIndex] as HTMLElement|undefined;
  if(el&&active)el.scrollLeft+=active.getBoundingClientRect().left-el.getBoundingClientRect().left-(el.clientWidth-active.offsetWidth)/2;
 },[pageIndex,view]);
 async function saveTemplate(){
  if(pending||readOnly||!templateName?.trim())return;
  setPending(true);setError('');setSavedTemplate('');
  try{
   const row=await clientRequest<TemplateRow>(libraryPath,{action:'save',...scope,revision:run.revision,id:newId(),label:templateName.trim()});
   setSavedTemplate('Сохранено в библиотеке: '+row.label);setTemplateName(null);
  }catch(e){setError(err(e));}finally{setPending(false);void clientQueries.invalidateQueries({queryKey:libraryKey});}
 }
 const [history,setHistory]=useState<{step:string;version:number}|null>(null);
 const historical=useQuery({queryKey:['pipeline-generation-version',scope.project_id,scope.chat_id,scope.run_id,history?.step,history?.version],queryFn:({signal})=>clientRequest<VersionPreview>('/local/generation-pipeline',{...scope,action:'generation_version',step:history?.step,version:history?.version},signal),enabled:!!history&&(view!=='cards'||run.steps[pageIndex]?.id===history.step),retry:false});
 const [exportForm,setExportForm]=useState<Record<string,{root:string;path:string}>>({});
 const roots=useQuery({queryKey:['pipeline-export-roots',scope.project_id,scope.chat_id],queryFn:({signal})=>clientRequest<ExportRoot[]>('/local/generation-pipeline',{action:'export_roots',project_id:scope.project_id,chat_id:scope.chat_id},signal),enabled:!readOnly&&run.steps.some(s=>s.ready&&s.kind==='export'),retry:false});
 const [workTarget,setWorkTarget]=useState<Record<string,string>>({});
 const targets=useQuery({queryKey:['pipeline-work-targets',scope.project_id,scope.chat_id],queryFn:({signal})=>clientRequest<WorkTarget[]>('/local/generation-pipeline',{action:'work_targets',project_id:scope.project_id,chat_id:scope.chat_id},signal),enabled:!readOnly&&run.steps.some(s=>(s.ready&&s.action.access==='work')||(s.state==='pending'&&(s.decision_mode==='lyra'||s.action.access==='inspect'&&s.action.target==='worker'))),refetchInterval:5000,retry:false});
 async function beginEdit(step:Step){
  if(pending||readOnly)return;
  if(!step.fixed_graph){setEdit({step:step.id,revision:run.revision,action:editableAction(step)});return;}
  setPending(true);setError('');
  try{
   const row=await clientRequest<{graph:unknown}>(pipelinePath,{action:'fixed_graph',...scope,revision:run.revision,step:step.id});
   setEdit({step:step.id,revision:run.revision,action:editableAction(step),graph:JSON.stringify(row.graph,null,2)});
  }catch(e){setError(err(e));}finally{setPending(false);}
 }
 async function downloadOriginal(job:string,asset:GenerationFileAsset){
  if(pending||readOnly)return;setPending(true);setError('');
  try{
   await downloadGenerationFile({project_id:scope.project_id,chat_id:scope.chat_id,job_id:job},asset);
  }catch(e){setError(err(e));}finally{setPending(false);}
 }
 async function act(payload:Record<string,unknown>,file?:File,asset?:GenerationFileAsset,launchStep?:string){
  if(pending||readOnly)return false;setPending(true);setError('');
  try{
   if(file){
    const extension=artifactExtension(asset);
    if(!extension||file.size<1)throw new Error('Выбери непустой файл исходного формата.');
    if(!file.name.toLowerCase().endsWith('.'+extension))throw new Error('Расширение должно совпадать с исходным: .'+extension);
   }
   if(payload.action==='decide'&&edit?.graph!==undefined&&(payload.decision as {kind?:string})?.kind==='configure'){
    const stage=run.steps.find(s=>s.id===edit.step);
    if(!stage?.source_node||stage.source_node.startsWith('api:'))throw new Error('Для проверки workflow нужен Compute.');
    if(new TextEncoder().encode(edit.graph).length>256*1024)throw new Error('Workflow превышает 256 КиБ.');
    const graph=JSON.parse(edit.graph);
    const checked=await clientRequest<{graph:unknown;revision:string;policy:string}>('/local/generation',{action:'validate',project_id:scope.project_id,chat_id:scope.chat_id,node_id:stage.source_node,graph});
    if(!checked.graph||!['checkpoint_png_v1','installed_nodes_v1'].includes(checked.policy)||! /^[a-f0-9]{64}$/.test(checked.revision))throw new Error('Неизвестный ответ проверки workflow.');
    payload={action:'decide',decision:{kind:'configure_graph',step:edit.step,graph:checked.graph}};
   }
   const metadata={...scope,revision:run.revision,...payload};
   const next=file?await uploadGenerationEdit<Run>({...metadata,extension:artifactExtension(asset)},file):await clientRequest<Run>('/local/generation-pipeline',metadata);
   clientQueries.setQueryData<Run[]>(key(scope.project_id,scope.chat_id),old=>next.discarded?old?.filter(r=>r.scope.job_id!==next.scope.job_id):old?.map(r=>r.scope.job_id===next.scope.job_id?next:r));
   setEdit(null);setSelection({});
   if(launchStep){
    const stage=next.steps.find(s=>s.id===launchStep);
    if(stage?.ready&&!next.paused&&!next.running&&!stage.source_node?.startsWith('api:')){
     const launched=await clientRequest<Run>(pipelinePath,{...scope,revision:next.revision,action:'advance',step:launchStep});
     clientQueries.setQueryData<Run[]>(key(scope.project_id,scope.chat_id),old=>old?.map(r=>r.scope.job_id===launched.scope.job_id?launched:r));
    }
   }
   return true;
  }catch(e){setError(err(e));return false;}finally{setPending(false);void clientQueries.invalidateQueries({queryKey:key(scope.project_id,scope.chat_id)});void clientQueries.invalidateQueries({queryKey:['client-owner','generation',scope.project_id,scope.chat_id]});}
 }
 return <section className="generation-widget studio-run"><header className="generation-header"><div><strong>{run.label}</strong><small className="secondary">{run.actor==='orchestrator'?'Оркестратор':'Вручную'}{!compact&&` · ${run.steps.filter(s=>s.state==='succeeded').length}/${run.steps.length} этапов`}</small></div><span className="generation-status">{run.done?'Готово':run.paused?'Пауза':run.running?'Выполняется':run.draft_control_available?'Черновик':compact?labels[run.steps[0].state]??run.steps[0].state:'Ожидает действия'}</span></header>
 <div className="generation-body">
 {!compact&&<nav ref={rail} className="studio-rail" aria-label="Ход генерации">{run.steps.map((s,i)=><button type="button" key={s.id} data-state={s.state} aria-current={view==='cards'&&pageIndex===i?'step':undefined} title={s.label} aria-label={s.label+' · '+(labels[s.state]??s.state)} disabled={pending||!!edit} onClick={()=>{setView('cards');setPinnedPage(s.id)}}><span>{s.state==='succeeded'?'✓':i+1}</span>{s.label}</button>)}</nav>}
 {!compact&&<PipelineViewSwitch view={view} onChange={setView} disabled={pending||!!edit}/>}
  {!!Object.keys(run.documentation??{}).length&&<details className="generation-details"><summary>Документация проекта</summary><div className="generation-fields">{Object.entries(run.documentation??{}).map(([id,paths])=><div key={id}><strong>{run.steps.find(s=>s.id===id)?.label??id}</strong>{paths.map(path=><p className="secondary" key={path}>{path}</p>)}</div>)}<small className="secondary">Читается перед каждым новым выполнением назначенного этапа.</small></div></details>}
  {!!Object.keys(run.reference_paths??{}).length&&<details className="generation-details"><summary>Постоянные референсы проекта</summary><div className="generation-fields">{Object.entries(run.reference_paths??{}).map(([id,paths])=><div key={id}><strong>{run.steps.find(s=>s.id===id)?.label??id}</strong>{paths.map(path=><p className="secondary" key={path}>{path}</p>)}</div>)}<small className="secondary">Читается перед каждым новым выполнением назначенного этапа.</small></div></details>}
   {!readOnly&&<RunSharedEditor run={run} disabled={pending||run.running||!!edit} onSave={shared=>act({action:'decide',decision:{kind:'configure_shared',shared}})}/>}
  {!readOnly&&run.draft_control_available&&<details className="generation-details"><summary>Управление черновиком</summary><div className="generation-fields"><div className="generation-switch" role="group" aria-label="Управление черновиком"><button type="button" className="unload" aria-pressed={run.actor==='manual'} disabled={pending||run.actor==='manual'} onClick={()=>void act({action:'decide',decision:{kind:'draft_control',controller:'manual'}})}>Вручную</button><button type="button" className="unload" aria-pressed={run.actor==='orchestrator'} disabled={pending||run.actor==='orchestrator'} onClick={()=>void act({action:'decide',decision:{kind:'draft_control',controller:'orchestrator'}})}>Оркестратор</button></div><button type="button" className="unload" disabled={pending} onClick={()=>void act({action:'decide',decision:{kind:'discard_draft'}})}>Удалить черновик</button></div></details>}
 {!readOnly&&run.template_save_available!==false&&<details className="generation-details"><summary>Сохранение в библиотеку</summary><div className="generation-fields">
  {templateName===null?<button type="button" className="unload" disabled={pending} onClick={()=>{setTemplateName(run.label);setSavedTemplate('');}}>Сохранить в библиотеку</button>:<div className="generation-fields">
   <label className="generation-field">Название шаблона<input value={templateName} maxLength={128} disabled={pending} onChange={e=>setTemplateName(e.target.value)}/></label>
   <small className="secondary">Сохраняются текущие определения этапов и параметры, без изображений, выбранных файлов проекта, истории и привязки к Compute. Проверь промпты перед передачей шаблона другим людям.</small>
   <div className="generation-actions"><button type="button" className="unload" disabled={pending} onClick={()=>setTemplateName(null)}>Отмена</button><button type="button" disabled={pending||!templateName.trim()} onClick={()=>void saveTemplate()}>Сохранить</button></div>
  </div>}
  {savedTemplate&&<small className="secondary" role="status">{savedTemplate}</small>}
 </div></details>}
 {run.auto_error&&<p className="secondary">{run.auto_error}</p>}
 {!readOnly&&(!compact||run.auto)&&<div className="generation-source-status"><label><input type="checkbox" checked={!!run.auto} disabled={pending||(run.done&&!run.auto)} onChange={e=>void act({action:'decide',decision:{kind:'auto',enabled:e.target.checked}})}/> Автоматически запускать готовые этапы</label><small className="secondary">Выбор и проверка — по назначенному режиму</small></div>}
 {(()=>{const renderStep=(step:Step,i:number)=>{
  const selected=(selection[step.id]??[]).filter(id=>step.candidates.some(c=>c.asset.id===id));
  const receipt=receipts.find(r=>r.scope.job_id===step.job_id);
  const activeVersion=step.kind==='generate'&&step.state==='succeeded'&&receipt?.state==='succeeded'?step.generation_versions?.find(v=>v.active&&v.job_id===receipt.scope.job_id):undefined;
  const settledGate=(step.kind==='select'||step.kind==='review')&&step.state==='succeeded';
  const mode=step.decision_mode??'manual';
  const manual=mode==='manual';
  const priorAgents=run.steps.slice(0,i).filter(s=>s.kind==='agent');
  const work=step.kind==='agent'&&step.action.access==='work';
  const choices=(targets.data??[]).flatMap(n=>((step.candidates.length||(!work&&step.action.from?.length)||mode==='lyra')?n.vision_models:n.models).map(model=>({id:JSON.stringify([n.id,model]),node:n.id,model,label:n.name+' · '+model})));
  const route=step.agent_manual?'manual':step.agent_pin?JSON.stringify([step.agent_pin.node_id,step.agent_pin.model]):'';
  const prompt=manualText[step.id]??run.shared?.prompt??'';
  const chosen=choices.find(c=>c.id===workTarget[step.id]);
  return <section className={compact?"generation-fields":"generation-details"} key={step.id}>{!compact&&<div className="generation-source-status"><strong>{i+1}. {step.label}</strong><small className="secondary">{labels[step.state]??step.state}</small></div>}
   {step.detail&&<p className="secondary">{step.detail}</p>}
   {step.decision_origin&&<small className="secondary">Решение: {step.decision_origin==='orchestrator'?'Оркестратор':step.decision_origin==='lyra'?'Lyra':'Вручную'}</small>}
   {(step.kind==='select'||step.kind==='review')&&step.state==='pending'&&!readOnly&&<><div className="generation-switch" role="group" aria-label="Управление этапом"><button type="button" className="unload" aria-pressed={mode==='orchestrator'} disabled={pending||mode==='orchestrator'} onClick={()=>void act({action:'decide',decision:{kind:'mode',step:step.id,mode:'orchestrator'}})}>Оркестратор</button><button type="button" className="unload" aria-pressed={mode==='lyra'} disabled={pending||mode==='lyra'} onClick={()=>void act({action:'decide',decision:{kind:'mode',step:step.id,mode:'lyra'}})}>Lyra</button><button type="button" className="unload" aria-pressed={manual} disabled={pending||manual} onClick={()=>void act({action:'decide',decision:{kind:'mode',step:step.id,mode:'manual'}})}>Вручную</button></div>{step.proposed_mode==='orchestrator'&&manual&&<small className="secondary">План предлагает оркестратора. Требуется твой выбор.</small>}{mode==='orchestrator'&&<p className="secondary">{step.decision_attempt?'Оркестратор получил этап на анализ.':step.ready?'Ожидает решения оркестратора.':'Оркестратор сможет решить после завершения зависимостей.'} Переключись на ручной режим, чтобы отозвать решение.</p>}{mode==='lyra'&&<p className="secondary">{step.decision_attempt?'Vision-модель анализирует изображения.':!run.auto?'Включи автоматическое продвижение для анализа.':'Ожидает готовности и свободной Vision-модели.'} При автовыборе приоритет у локального Compute. Разрешённый API может получить изображения. Ручной режим отзывает решение.</p>}</>}
    {!readOnly&&(mode==='lyra'||!work&&step.action.target==='worker')&&step.state==='pending'&&<div className="studio-route">
     <label className="generation-field">{mode==='lyra'?'Vision-модель':'Исполнитель'}
      <select value={route} disabled={pending||run.running||!!edit} onChange={e=>{
       const choice=choices.find(c=>c.id===e.target.value);
       void act({action:'decide',decision:{kind:'agent_route',step:step.id,manual:e.target.value==='manual',worker:choice?{node_id:choice.node,model:choice.model}:null}});
      }}>
       <option value="">Автовыбор Lyra</option>
       {step.action.output==='completion'&&<option value="manual">Без ИИ · свой текст</option>}
       {step.agent_pin&&!choices.some(c=>c.id===route)&&<option value={route} disabled>{step.agent_pin.model} · недоступна</option>}
       {choices.map(c=><option key={c.id} value={c.id}>{c.label}</option>)}
      </select>
     </label>
     <small className="secondary">Выбор действует в этом запуске. Смена исполнителя выключает автопродвижение. Внешний провайдер получит данные этапа.</small>
     {targets.isError&&<p role="alert">{err(targets.error)}</p>}
     {step.agent_manual&&step.ready&&<><label className="generation-field">Текст для следующего этапа<textarea rows={4} maxLength={4096} value={prompt} onChange={e=>setManualText({...manualText,[step.id]:e.target.value})}/></label>
      <button type="button" disabled={!prompt.trim()||pending||run.paused||run.running} onClick={()=>void act({action:'decide',decision:{kind:'manual_prompt',step:step.id,summary:prompt}})}>Передать без ИИ</button></>}
    </div>}
   {step.kind==='agent'&&<>
    <p className="secondary">{step.agent_manual?'Ручной ввод':'Agent'} · {step.action.target==='orchestrator'?'Оркестратор':'Lyra'} · {work?'Работа с проектом':'Только анализ'}</p>
    <details className="generation-details"><summary>Задача агента</summary><p>{step.action.instruction}</p></details>
    {step.agent_worker&&<small className="secondary">{step.agent_worker.model} · {step.agent_worker.node_id}</small>}
    {step.agent_summary&&<div className="generation-details"><strong>Результат</strong><p style={{whiteSpace:'pre-wrap'}}>{step.agent_summary}</p></div>}
    {step.ready&&!work&&!step.agent_manual&&<p className="secondary">{!run.auto?'Включи автоматическое продвижение для этапов Agent.':step.action.target==='orchestrator'?'Ожидает MCP-вызова оркестратора.':'Ожидает доступной модели.'}</p>}
    {!readOnly&&step.state==='running'&&!work&&<button type="button" className="unload" disabled={pending} onClick={()=>void act({action:'decide',decision:{kind:'agent_cancel',step:step.id}})}>Отозвать попытку</button>}
    {work&&<>
      {step.work_worker&&<small className="secondary">Work · {step.work_worker.model} · {step.work_worker.node_id}</small>}
      {step.work_request&&<p className="secondary">Задание в этом чате · {step.work_request.slice(-8)}. При неизвестном исходе проверь и разреши его в обычной карточке Work.</p>}
      {step.ready&&!run.paused&&!readOnly&&<div className="generation-fields">
        <p className="secondary">Этап может изменить файлы проекта. Автопродвижение его не запускает. Действуют обычные разрешения Work.</p>
        <label className="generation-field">Модель<select value={chosen?.id??''} onChange={e=>setWorkTarget(old=>({...old,[step.id]:e.target.value}))}><option value="">Выбери модель</option>{choices.map(c=><option key={c.id} value={c.id}>{c.label}</option>)}</select></label>
        {targets.isError&&<p className="secondary">{err(targets.error)}</p>}
        <button type="button" disabled={pending||!chosen||run.running} onClick={()=>{if(chosen&&window.confirm('Запустить Work с выбранной моделью? Она может менять файлы в рамках разрешений проекта.'))void act({action:'work_start',step:step.id,node_id:chosen.node,model:chosen.model});}}>Запустить Work</button>
      </div>}
      {!readOnly&&step.state==='running'&&<button type="button" className="unload" disabled={pending} onClick={()=>void act({action:'work_cancel',step:step.id})}>Остановить Work</button>}

    </>}
   </>}
      {!readOnly&&step.state==='replay_required'&&run.paused&&<button type="button" className="unload" disabled={pending} onClick={()=>{if(window.confirm('Предыдущие изменения файлов не отменены. Ты проверил проект и разрешаешь повтор этого этапа?'))void act({action:'decide',decision:{kind:'work_replay',step:step.id}});}}>Разрешить повтор изменения проекта</button>}
   {step.kind==='export'&&<>
    <p className="secondary">Сохранение оригинального артефакта в проект (без перезаписи). Неисполняемые здесь файлы могут содержать непроверенные данные.</p>
    {step.export_target&&<p className="secondary">{step.export_target.root_id} · {step.export_target.path}</p>}
    {step.ready&&!run.paused&&!readOnly&&<div className="generation-fields">
      {step.candidates.length!==1?<p className="secondary">На предыдущем этапе нужно выбрать ровно один ассет.</p>:<>
        <label className="generation-field">Папка проекта<select value={exportForm[step.id]?.root??'primary'} onChange={e=>{const root=e.target.value;setExportForm(old=>({...old,[step.id]:{root,path:old[step.id]?.path??''}}));}}>{(roots.data??[]).map(r=><option key={r.id} value={r.id}>{r.root}</option>)}</select></label>
        {!!roots.data?.some(r=>r.named_folders?.length)&&<label className="generation-field">Именованная папка<select value="" onChange={e=>{if(!e.target.value)return;const [root,path]=JSON.parse(e.target.value) as [string,string];const filename=exportForm[step.id]?.path.split('/').pop()||('asset.'+artifactExtension(step.candidates[0]?.asset));setExportForm(old=>({...old,[step.id]:{root,path:path?path+'/'+filename:filename}}));}}><option value="">Выбери назначение</option>{roots.data.flatMap(r=>(r.named_folders??[]).map(f=><option key={r.id+':'+f.name} value={JSON.stringify([r.id,f.path])}>{f.name} · {f.purpose}</option>))}</select></label>}
        <label className="generation-field">Относительный путь<input placeholder={'assets/asset.'+artifactExtension(step.candidates[0]?.asset)} value={exportForm[step.id]?.path??''} onChange={e=>{const path=e.target.value;setExportForm(old=>({...old,[step.id]:{root:old[step.id]?.root??'primary',path}}));}}/></label>
        {roots.isError&&<p className="secondary">{err(roots.error)}</p>}
        <button type="button" disabled={pending||run.running||!roots.data?.some(r=>r.id===(exportForm[step.id]?.root??'primary'))||!exportForm[step.id]?.path} onClick={()=>{const f=exportForm[step.id];const root=roots.data?.find(r=>r.id===f?.root);if(f&&root&&window.confirm('Сохранить оригинал в '+root.root+' / '+f.path+'? Существующий файл не будет перезаписан.'))void act({action:'export_start',step:step.id,root_id:f.root,root_identity:root.identity,path:f.path});}}>Сохранить в проект</button>
      </>}
    </div>}
   </>}
   {step.decision_worker&&<small className="secondary">Vision · {step.decision_worker.model} · {step.decision_worker.node_id}</small>}
   {step.kind==='generate'&&Object.entries(step.action.inputs??{}).filter(([,b])=>b.kind==='summary').map(([field,b])=>{const source=run.steps.find(s=>s.id===b.from);return <details className="generation-details" key={field}><summary>{field} ← {source?.label??b.from}</summary>{source?.state==='succeeded'&&source.agent_summary?<p style={{whiteSpace:'pre-wrap'}}>{source.agent_summary}</p>:<p className="secondary">Ожидает актуального результата агента.</p>}</details>;})}
   {step.kind==='generate'&&Object.entries(step.action.inputs??{}).filter(([,b])=>b.kind==='artifacts').map(([field,b])=><p key={field} className="secondary">{field} ← артефакт этапа {run.steps.find(s=>s.id===b.from)?.label??b.from}</p>)}
   {step.kind==='terminal'&&<>
    <p className="secondary">Терминал · Client · офлайн · до {step.action.timeout_secs??300} сек.</p>
    <details className="generation-details"><summary>Команда и файлы</summary><pre className="react-message-text">{step.action.command}</pre>
     {!!step.action.from?.length&&<p className="secondary">Входы: {step.action.from.map((id,i)=>(i+1)+'. '+(run.steps.find(s=>s.id===id)?.label??id)).join(', ')} · input/manifest.json</p>}
     {(step.action.outputs??[]).map(o=><small key={o.name}>output/{o.name} · {o.media_type}</small>)}
    </details>
    {!readOnly&&step.job_id&&<PipelineTerminalApprovals status={status} requests={(status?.approvals??[]).filter(a=>a.project_id===scope.project_id&&a.task_id===step.job_id&&a.backend!=='mcp'&&!a.running)}/>}
   </>}
   {activeVersion&&!readOnly&&view==='cards'&&(!run.paused||run.running)&&<div className="generation-page-meta"><small className="secondary">Для ручной правки поставь пайплайн на паузу и дождись завершения активного этапа.</small>{!run.paused&&<button type="button" className="unload" disabled={pending} onClick={()=>void act({action:'decide',decision:{kind:'pause'}})}>Пауза для правки</button>}</div>}
   {(step.kind==='generate'||step.kind==='terminal')&&step.job_id&&(receipt?<GenerationCard models={models} key={receipt.scope.job_id} receipt={receipt} status={status} readOnly={readOnly} embedded artifactActions={activeVersion&&!readOnly&&view==='cards'?(asset,kind)=><div className="generation-artifact-actions">
    {kind==='image'&&<button type="button" className="unload" disabled={pending} onClick={()=>void downloadOriginal(receipt.scope.job_id,asset)}>Скачать оригинал</button>}
    {run.paused&&!run.running&&<label className="generation-field">Вернуть изменённый файл<input type="file" accept={'.'+artifactExtension(asset)} disabled={pending} onChange={e=>{const file=e.target.files?.[0];e.target.value='';if(file&&window.confirm('Заменить этот артефакт новой версией того же формата? Оригинал сохранится; зависимые результаты станут неактуальны. Файлы проекта не изменятся.'))void act({step:step.id,version:activeVersion.index,image_id:asset.id},file,asset);}}/></label>}
   </div>:undefined}/>:<small className="secondary">Загрузка результата этапа…</small>)}
   {step.previous_jobs&&step.previous_jobs.length>0&&<details className="generation-details"><summary>История запусков ({step.previous_jobs.length})</summary>{step.previous_jobs.map(id=>{
    const past=receipts.find(r=>r.scope.job_id===id);
    return <div key={id}><small className="secondary">{id.slice(0,8)}{id===step.job_id?' · текущий запуск':' · прежний запуск'}</small>{past&&id!==step.job_id&&['failed','cancelled','unknown'].includes(past.state)&&<p className="secondary">{past.error??past.state}</p>}</div>;
   })}<p className="secondary">Успешные результаты доступны в версиях этого этапа.</p></details>}
   {step.generation_versions&&step.generation_versions.length>0&&<div className="generation-details">
    <strong>Версии результата ({step.generation_versions.length})</strong>
    <div className="generation-fields">
     <select aria-label="Версия результата" value={history?.step===step.id?String(history.version):''} onChange={e=>setHistory(e.target.value===''?null:{step:step.id,version:Number(e.target.value)})}>
      <option value="">Посмотреть версию</option>
      {[...step.generation_versions].reverse().map(v=><option key={v.index} value={v.index}>Версия {v.index+1}{v.active?' · текущая':''}{v.external_edit?' · внешняя правка':''}{v.restored_from!==null?' · восстановлена из '+(v.restored_from+1):''} · {v.job_id.slice(0,8)}</option>)}
     </select>
     {history?.step===step.id&&<>
      {historical.isFetching&&<small className="secondary">Загрузка версии…</small>}
      {historical.isError&&<p className="secondary">{err(historical.error)}</p>}
      {historical.data&&<>
       {!(view==='cards'&&activeVersion?.index===history.version&&receipt?.scope.job_id===historical.data.job_id)&&<WorkImages scope={{project_id:scope.project_id,chat_id:scope.chat_id,job_id:historical.data.job_id}} assets={historical.data.assets}/>}
       {historical.data.external_edit&&<p className="secondary">Результат изменён владельцем во внешнем редакторе. Новая генерация не запускалась.</p>}
       {[...historical.data.assets,...(historical.data.files??[])].map(asset=><div key={asset.id} className="generation-fields">
        <ModelPreview asset={asset} scope={{project_id:scope.project_id,chat_id:scope.chat_id,job_id:historical.data!.job_id}} models={models}/>
        <strong>{artifactExtension(asset).toUpperCase()} · {(asset.byte_size/1048576).toFixed(2)} МиБ</strong>
        {!readOnly&&<><button type="button" className="unload" disabled={pending} onClick={()=>void downloadOriginal(historical.data!.job_id,asset)}>Скачать оригинал</button>
        {step.kind==='generate'&&step.generation_versions?.find(v=>v.index===history.version)?.active&&(run.paused&&!run.running?<label className="generation-field">Вернуть изменённый файл<input type="file" accept={'.'+artifactExtension(asset)} disabled={pending} onChange={e=>{const file=e.target.files?.[0];e.target.value='';if(file&&window.confirm('Заменить этот артефакт новой версией того же формата? Оригинал сохранится; зависимые результаты станут неактуальны. Файлы проекта не изменятся.'))void act({step:step.id,version:history.version,image_id:asset.id},file,asset);}}/></label>:<small className="secondary">Поставь пайплайн на паузу и дождись завершения активного этапа для импорта.</small>)}</>}
       </div>)}
       <details className="generation-details"><summary>Параметры исходной генерации</summary><pre style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{JSON.stringify(historical.data.submission,null,2)}</pre></details>
       <small className="secondary">Ревизия определения: {step.generation_versions.find(v=>v.index===history.version)?.definition_revision}</small>
       {!readOnly&&!step.generation_versions.find(v=>v.index===history.version)?.active&&<>
        <button type="button" className="unload" disabled={pending||run.running} onClick={()=>{if(window.confirm('Восстановить этот набор без генерации? Текущие параметры workflow останутся прежними. Зависимые результаты станут неактуальны; изменения файлов не отменяются.'))void act({action:'decide',decision:{kind:'restore_direct',step:step.id,version:history.version}});}}>Использовать версию {history.version+1}</button>
       </>}
      </>}
     </>}
    </div>
   </div>}
   {step.kind==='generate'&&!readOnly&&!run.running&&!run.paused&&edit?.step!==step.id&&Object.entries(step.action.inputs??{}).filter(([field,b])=>b.kind==='summary'&&step.input_fields?.some(f=>f.id===field&&f.control.kind==='text')&&run.steps.some(a=>a.id===b.from&&a.kind==='agent'&&a.action.access==='inspect'&&a.action.output==='completion'&&a.state==='succeeded')).map(([field,b])=>{
    const id=step.id+':'+field,agent=run.steps.find(a=>a.id===b.from);
    return <details key={id} className="generation-details"><summary>Уточнить пожелания · {step.input_fields?.find(f=>f.id===field)?.label??field}</summary><div className="generation-fields">
     <textarea rows={3} maxLength={8192} placeholder="Что нужно изменить в следующем варианте?" value={refinement[id]??''} disabled={pending} onChange={e=>setRefinement(old=>({...old,[id]:e.target.value}))}/>
     <small className="secondary">{agent?.action.target==='orchestrator'?'Оркестратор должен обработать этот этап через MCP.':'Lyra переработает промпт через настроенный Agent-этап.'} Автопродвижение будет включено, предыдущие результаты сохранятся; ручные проверки останутся.</small>
     <button type="button" disabled={pending||!refinement[id]?.trim()} onClick={()=>{if(window.confirm('Переработать промпт и включить автоматическое продвижение?'))void act({action:'decide',decision:{kind:'refine_prompt',step:step.id,field,feedback:refinement[id]}});}}>Переработать промпт и продолжить</button>
    </div></details>;
   })}
   {step.fixed_graph&&edit?.step!==step.id&&<FixedGraphDetails run={run} step={step}/>}
   {step.kind==='generate'&&step.needs_inputs&&<p className="secondary">Заполни обязательные входы этапа перед запуском. Автопродвижение дождётся параметров.</p>}
   {step.kind==='generate'&&edit?.step!==step.id&&!!step.input_fields?.length&&(()=>{const parameters=<div className="generation-fields">{([false,true] as const).map(advanced=>{
    const fields=step.input_fields!.filter(f=>!!f.advanced===advanced);
    if(!fields.length)return null;
    const content=fields.map(f=>{
    const b=step.action.inputs?.[f.id];const value=b?.kind==='literal'?b.value:f.default;
    return <div key={f.id}><small className="secondary">{f.label}</small>{b?.kind==='project_files'?<div>{(b.files??[]).length} файлов{step.asset_min_counts?.[f.id]===undefined?` / ${f.control.max_count}`:` (до ${f.control.max_count})`}</div>:b?.kind==='previous_result'?<div>Из своей версии {(b.version??0)+1} · {b.assets?.length??0} файлов</div>:b?.kind==='artifacts'||b?.kind==='summary'?<div>Из этапа: {run.steps.find(s=>s.id===b.from)?.label??b.from}</div>:<div style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{typeof value==='boolean'?(value?'Да':'Нет'):value===undefined||value===null||value===''?'Не заполнено':String(value)}</div>}</div>;
   });
   return advanced?<details key="advanced-summary" className="generation-details"><summary>Дополнительно ({fields.length})</summary>{content}</details>:<div key="basic-summary" className="generation-fields">{content}</div>;
   })}</div>;return view==='cards'&&!step.needs_inputs?<details className="generation-details"><summary>Параметры и входы</summary>{parameters}</details>:parameters;})()}
   {!readOnly&&!run.running&&(step.kind==='generate'||step.kind==='agent'||step.kind==='terminal')&&step.state!=='running'&&edit?.step!==step.id&&<button type="button" className="unload" disabled={pending} onClick={()=>void beginEdit(step)}>{step.needs_inputs?'Заполнить параметры':'Изменить параметры'}</button>}
   {!readOnly&&!run.running&&(step.kind==='generate'||step.kind==='terminal')&&['succeeded','failed','cancelled'].includes(step.state)&&edit?.step!==step.id&&<div className="generation-actions">
    {!!step.generation_versions?.length&&step.input_fields?.some(f=>f.control.kind==='assets')&&<button type="button" className="unload" onClick={()=>setEdit({step:step.id,revision:run.revision,action:editableAction(step)})}>Доработать результат</button>}
    <button type="button" className="unload" disabled={pending} onClick={()=>{if(window.confirm('Повторить этап с теми же параметрами? Старые результаты сохранятся, зависимые этапы станут неактуальными. Если исход задания неизвестен, сначала проверь Compute.'))void act({action:'decide',decision:{kind:'repeat',step:step.id}},undefined,undefined,step.id);}}>{step.kind==='terminal'?'Повторить команду':'Перегенерировать'}</button>
    {!!step.randomize_fields?.length&&<button type="button" className="unload" disabled={pending} onClick={()=>{if(window.confirm('Получить новые варианты со случайными параметрами? Старые результаты сохранятся.'))void act({action:'decide',decision:{kind:'configure',step:step.id,action:randomInputs(step,editableAction(step))}},undefined,undefined,step.id);}}>Новые варианты</button>}
   </div>}
   {!readOnly&&run.paused&&step.kind!=='generate'&&step.kind!=='terminal'&&['succeeded','failed','cancelled','changes_requested'].includes(step.state)&&<button type="button" className="unload" disabled={pending} onClick={()=>{if(window.confirm('Повторить этап? Зависимые результаты станут неактуальны, прежние изображения сохранятся.'))void act({action:'decide',decision:{kind:'retry',step:step.id}});}}>Повторить этап</button>}
   {edit?.step===step.id&&!readOnly&&<div className="generation-fields">
    {edit.graph!==undefined&&<label className="generation-field">Workflow JSON<textarea rows={8} spellCheck={false} disabled={pending||run.running} value={edit.graph} onChange={e=>{const graph=e.target.value;setEdit(old=>old?{...old,graph}:null);}}/><small className="secondary">При сохранении граф заново проверяется на Compute.</small></label>}
    {edit.action.kind==='terminal'&&<>
     <label className="generation-field">Команда<textarea rows={5} maxLength={4000} spellCheck={false} value={edit.action.command??''} onChange={e=>{const command=e.target.value;setEdit(old=>old?{...old,action:{...old.action,command}}:null);}}/></label>
     <label className="generation-field">Таймаут, сек.<input type="number" min={1} max={86400} value={edit.action.timeout_secs??300} onChange={e=>{const timeout_secs=Number(e.target.value);setEdit(old=>old?{...old,action:{...old.action,timeout_secs}}:null);}}/></label>
    </>}
    {edit.action.kind==='agent'&&<label className="generation-field">Инструкция / пожелания<textarea rows={4} value={edit.action.instruction??''} onChange={e=>{const instruction=e.target.value;setEdit(old=>old?{...old,action:{...old.action,instruction}}:null);}}/></label>}
    {([false,true] as const).map(advanced=>{
     const fields=Object.entries(edit.action.inputs??{}).filter(([id])=>!!step.input_fields?.find(f=>f.id===id)?.advanced===advanced);
     if(!fields.length)return null;
     const content=fields.map(([field,binding])=>{
     const definition=step.input_fields?.find(f=>f.id===field),control=definition?.control;
     const update=(b:InputBinding)=>setEdit(old=>old?{...old,action:{...old.action,inputs:{...old.action.inputs,[field]:b}}}:null);
     const disabled=pending||run.running||edit.revision!==run.revision;
     return <div key={field} className="generation-field"><span>{definition?.label??field}{definition?.required?' *':''}</span>{definition?.description&&<small className="secondary">{definition.description}</small>}{step.asset_normalize_to?.[field]&&<small className="secondary">Автоконвертация на Compute → {step.asset_normalize_to[field]}</small>}
      {step.initial_inputs?.[field]?.kind?.startsWith('shared_')&&!binding.kind.startsWith('shared_')?<button type="button" className="unload" disabled={disabled} onClick={()=>update(step.initial_inputs![field])}>Вернуть общий контекст</button>:binding.kind==='literal'&&control?.kind==='text'?<button type="button" className="unload" disabled={disabled} onClick={()=>update({kind:'shared_prompt',suffix:typeof binding.value==='string'?binding.value:''})}>Использовать общий промпт</button>:binding.kind==='project_files'&&control?.kind==='assets'?<button type="button" className="unload" disabled={disabled} onClick={()=>update({kind:'shared_references',extra:binding.files??[]})}>Использовать общие референсы</button>:null}
       {control?.kind==='assets'&&definition&&!!step.generation_versions?.length&&<PreviousResultPicker key={field+':'+edit.revision} step={step} field={definition} binding={binding} receipts={receipts} disabled={disabled} onChange={update}/>}
      {binding.kind==='shared_prompt'?<><small className="secondary">Общий промпт</small><textarea rows={2} placeholder="Дополнение для этапа" value={binding.suffix??''} disabled={disabled} onChange={e=>update({kind:'shared_prompt',suffix:e.target.value})}/><button type="button" className="unload" disabled={disabled} onClick={()=>update({kind:'literal',value:[run.shared?.prompt,binding.suffix].filter(Boolean).join('\n\n')})}>Свой промпт</button></>:binding.kind==='shared_references'&&definition?<><small className="secondary">Общие референсы · {run.shared?.references.length??0}</small><ReferencePicker project={scope.project_id} chat={scope.chat_id} node={step.source_node??''} field={definition} minCount={0} files={binding.extra??[]} disabled={disabled} onChange={extra=>update({kind:'shared_references',extra})}/>{!run.reference_paths?.[step.id]?.length&&<button type="button" className="unload" disabled={disabled} onClick={()=>update({kind:'project_files',files:binding.extra??[]})}>Свои референсы</button>}</>:binding.kind==='previous_result'?<small className="secondary">Вход: версия {(binding.version??0)+1}, {binding.assets?.length??0} файлов</small>:binding.kind==='project_files'&&definition?<ReferencePicker project={scope.project_id} chat={scope.chat_id} node={step.source_node??''} field={definition} minCount={step.asset_min_counts?.[field]} files={binding.files??[]} disabled={disabled} onChange={files=>update({kind:'project_files',files})}/>:<>
       {(binding.kind==='summary'||(binding.kind==='literal'&&(control?.kind==='text'||(!control&&typeof binding.value==='string'))))&&priorAgents.length>0&&<select aria-label={'Источник '+field} disabled={disabled} value={binding.kind==='summary'?binding.from??'':''} onChange={e=>{const from=e.target.value;const value=typeof binding.value==='string'?binding.value:(priorAgents.find(s=>s.id===binding.from)?.agent_summary??'');update(from?{kind:'summary',from}:{kind:'literal',value});}}><option value="">Вручную</option>{priorAgents.map(s=><option key={s.id} value={s.id}>Результат: {s.label}</option>)}</select>}
       {binding.kind==='artifacts'?<small className="secondary">Референс: {run.steps.find(s=>s.id===binding.from)?.label??binding.from} (артефакты предыдущего этапа)</small>:binding.kind==='summary'?<small className="secondary">Подставится актуальный успешный результат агента.</small>:control?.kind==='select'?<select disabled={disabled} value={String(binding.value??'')} onChange={e=>update({kind:'literal',value:e.target.value})}><option value="" disabled>Выбери значение</option>{control.choices?.map(c=><option key={c.value} value={c.value}>{c.label}</option>)}</select>:control?.kind==='text'||typeof binding.value==='string'?<textarea rows={control?.multiline===false?1:3} maxLength={control?.max_length} disabled={disabled} value={String(binding.value??'')} onChange={e=>update({kind:'literal',value:e.target.value})}/>:control?.kind==='integer'||control?.kind==='number'||typeof binding.value==='number'?<input type="number" step={control?.kind==='integer'?1:'any'} min={control?.min} max={control?.max} disabled={disabled} value={typeof binding.value==='number'?binding.value:''} onChange={e=>update({kind:'literal',value:Number.isFinite(e.target.valueAsNumber)?e.target.valueAsNumber:null})}/>:control?.kind==='boolean'||typeof binding.value==='boolean'?<input type="checkbox" disabled={disabled} checked={binding.value===true} onChange={e=>update({kind:'literal',value:e.target.checked})}/>:<code>{JSON.stringify(binding.value)}</code>}
      </>}
     </div>;
    });
    return advanced?<details key="advanced" className="generation-details"><summary>Дополнительно ({fields.length})</summary><div className="generation-fields">{content}</div></details>:<div key="basic" className="generation-fields">{content}</div>;
    })}
    {!!step.randomize_fields?.length&&<button type="button" className="unload" disabled={pending||run.running} onClick={()=>setEdit(old=>old?{...old,action:randomInputs(step,old.action)}:null)}>Случайные параметры вариации</button>}
    {edit.revision!==run.revision&&<p className="secondary">Пайплайн изменился. Открой редактирование заново.</p>}
    <small className="secondary">Изменения сохраняют старые результаты и отключают автопродвижение до твоего решения.</small>
    <div className="generation-actions"><button type="button" className="unload" onClick={()=>setEdit(null)}>Закрыть</button><button type="button" disabled={pending||run.running||edit.revision!==run.revision} onClick={()=>void act({action:'decide',decision:{kind:'configure',step:step.id,action:edit.action}})}>{edit.graph!==undefined?'Проверить и сохранить':'Сохранить параметры'}</button>{(step.kind==='generate'||step.kind==='terminal')&&!run.paused&&!step.source_node?.startsWith('api:')&&<button type="button" disabled={pending||run.running||edit.revision!==run.revision} onClick={()=>void act({action:'decide',decision:{kind:'configure',step:step.id,action:edit.action}},undefined,undefined,step.id)}>Сохранить и запустить</button>}</div>
   </div>}
   {step.kind==='generate'&&step.source_node?.startsWith('api:')&&<p className="secondary">Внешний API · отправка промпта провайдеру, возможна оплата. Автопродвижение не запускает этот этап.</p>}
   {step.ready&&!run.paused&&!readOnly&&(step.kind==='generate'||step.kind==='terminal')&&!run.running&&edit?.step!==step.id&&(!run.auto||step.source_node?.startsWith('api:'))&&<div className="generation-actions"><button type="button" className="unload" disabled={pending} onClick={()=>{const cloud=step.source_node?.startsWith('api:');if(!cloud||window.confirm('Отправить промпт этого этапа во внешний API? Провайдер может списать средства.'))void act({action:cloud?'cloud_advance':'advance',step:step.id});}}>{step.source_node?.startsWith('api:')?'Запустить через API':compact?'Сгенерировать':'Запустить этап'}</button></div>}
   {((step.ready||!!step.decision_attempt)&&!run.paused&&step.kind!=='generate'&&step.kind!=='terminal'||settledGate)&&(()=>{const candidates=<div className="generation-fields">
    {settledGate&&<small className="secondary">{step.kind==='select'?'Выбранный результат':'Одобренный результат'}</small>}
    <div className={view==='cards'?'generation-candidate-grid':'generation-fields'}>{step.candidates.filter(c=>!settledGate||step.images.includes(c.asset.id)).map(c=><div key={c.asset.id}>
     {c.asset.mime_type!=='image/png'?<div className="generation-fields"><ModelPreview asset={c.asset} scope={{project_id:scope.project_id,chat_id:scope.chat_id,job_id:c.job_id}} models={models}/><strong>{artifactExtension(c.asset).toUpperCase()} · {(c.asset.byte_size/1048576).toFixed(2)} МиБ</strong><button type="button" className="unload" disabled={pending} onClick={()=>void downloadOriginal(c.job_id,c.asset)}>Скачать оригинал</button></div>:<WorkImages scope={{project_id:scope.project_id,chat_id:scope.chat_id,job_id:c.job_id}} assets={[c.asset]}/>}
     {step.kind==='select'&&!settledGate&&!readOnly&&manual&&<label><input type="checkbox" checked={selected.includes(c.asset.id)} disabled={pending||(!selected.includes(c.asset.id)&&selected.length>=step.max)} onChange={e=>setSelection(old=>({...old,[step.id]:e.target.checked?[...selected,c.asset.id]:selected.filter(id=>id!==c.asset.id)}))}/> Выбрать</label>}
    </div>)}</div>
    {!settledGate&&!readOnly&&manual&&step.kind==='select'&&<button type="button" disabled={pending||selected.length<step.min||selected.length>step.max} onClick={()=>void act({action:'decide',decision:{kind:'select',step:step.id,images:selected}})}>Подтвердить выбор ({selected.length})</button>}
    {!settledGate&&!readOnly&&manual&&step.kind==='review'&&<><textarea rows={2} placeholder="Что нужно исправить" value={feedback[step.id]??''} onChange={e=>setFeedback(old=>({...old,[step.id]:e.target.value}))}/><div className="generation-actions"><button type="button" className="unload" disabled={pending||!feedback[step.id]?.trim()} onClick={()=>void act({action:'decide',decision:{kind:'reject',step:step.id,feedback:feedback[step.id]}})}>На доработку</button><button type="button" disabled={pending} onClick={()=>void act({action:'decide',decision:{kind:'approve',step:step.id}})}>Одобрить</button></div></>}
   </div>;return view==='cards'&&step.kind!=='select'&&step.kind!=='review'?<StageInputs key={step.id} count={step.candidates.length}>{candidates}</StageInputs>:candidates;})()}
  </section>;
 };
 const modules=pipelineModules(run.label,run.steps,run.modules);
  if(view==='cards'&&!compact)return <div className="generation-pages">{pinnedPage&&<button type="button" className="unload" disabled={!!edit} onClick={()=>setPinnedPage(null)}>Вернуться к текущему этапу</button>}<div className="generation-page-content">{pageIndex>=0&&renderStep(run.steps[pageIndex],pageIndex)}</div></div>;
  if(view==='blueprint'&&!compact)return <BlueprintChain>{modules.map((module,i)=>{
   const done=module.steps.filter(s=>s.step.state==='succeeded').length;
   const active=module.steps.some(({step})=>step.ready||step.state==='running'||step.id===edit?.step);
   return <BlueprintNode key={module.steps[0]?.step.id??i} title={module.label} subtitle={done+'/'+module.steps.length+' этапов'+(active?' · Активен':'')} open={active}>{module.steps.map(({step,index})=>renderStep(step,index))}</BlueprintNode>;
  })}</BlueprintChain>;
  return run.modules?.length?modules.map((module,i)=>{
   const done=module.steps.filter(s=>s.step.state==='succeeded').length;
   return <details key={module.steps[0]?.step.id??i} className="generation-details" open><summary>{module.label} · {done}/{module.steps.length} этапов</summary><div className="generation-fields">{module.steps.map(({step,index})=>renderStep(step,index))}</div></details>;
  }):run.steps.map(renderStep);
  })()}
 {error&&<p className="settings-feedback" data-error="true">{error}</p>}
 {!readOnly&&!run.running&&!!run.composition_outputs?.some(p=>run.steps.some(s=>s.id===p.step&&s.state==='succeeded'))&&<details className="generation-details" open={composeOpen} onToggle={e=>setComposeOpen(e.currentTarget.open)}>
  <summary>+ Добавить пайплайн</summary>
  {composeOpen&&<PipelineComposer live={run} leftLabel={run.label} project={scope.project_id} status={status} disabled={pending||!!edit} view={view} onAppended={next=>{
   clientQueries.setQueryData<Run[]>(key(scope.project_id,scope.chat_id),old=>old?.map(r=>r.scope.job_id===next.scope.job_id?next:r));
   setComposeOpen(false);void clientQueries.invalidateQueries({queryKey:key(scope.project_id,scope.chat_id)});
  }}/>}
 </details>}
  {!readOnly&&(!compact||run.paused||run.auto)&&<div className="generation-actions"><button type="button" className="unload" disabled={pending} onClick={()=>void act({action:'decide',decision:{kind:run.paused?'resume':'pause'}})}>{run.paused?'Продолжить':'Пауза'}</button></div>}
 </div></section>;
}
export function PipelineDraft({project,chat,status,onClose,onQuick,disabled=false}:{project:string;chat:string;status?:Status;onClose:()=>void;onQuick?:()=>void;disabled?:boolean}){
 const [raw,setRaw]=useState(''),[pending,setPending]=useState(false),[error,setError]=useState(''),[id,setId]=useState<string>();
 const [selected,setSelected]=useState(''),[notice,setNotice]=useState(''),[libraryBusy,setLibraryBusy]=useState(false);
 const [loaded,setLoaded]=useState<{id:string;raw:string}|null>(null);
 const [composeOpen,setComposeOpen]=useState(false);
 const view=useUi(s=>s.pipelineView),setView=useUi(s=>s.setPipelineView);
 const library=useQuery({queryKey:libraryKey,queryFn:({signal})=>clientRequest<TemplateRow[]>(libraryPath,{action:'list'},signal),refetchInterval:3000,retry:false});
 const selectedPreview=useQuery({queryKey:[...libraryKey,'blueprint',selected],queryFn:({signal})=>clientRequest<TemplateFile>(libraryPath,{action:'read',id:selected},signal),enabled:view==='blueprint'&&!!selected&&selected!==loaded?.id,refetchInterval:3000,retry:false});
 const nodes=generationSources(status,project);
 let parsed:{plan:TemplatePlan;sources:Record<string,string>}|undefined;
 try{const value=JSON.parse(raw);if(typeof value?.plan?.label==='string'&&Array.isArray(value.plan.steps)&&value.sources&&typeof value.sources==='object'&&!Array.isArray(value.sources)&&Object.values(value.sources).every(v=>typeof v==='string')&&value.plan.steps.every((s:unknown)=>{
  if(typeof s!=='object'||s===null)return false;
  const row=s as {label?:unknown;action?:{kind?:unknown;source?:unknown;operation?:unknown}};
  return typeof row.label==='string'&&typeof row.action?.kind==='string'&&(row.action.source===undefined||typeof row.action.source==='string')&&(row.action.operation===undefined||typeof row.action.operation==='string');
 }))parsed={...value,sources:Object.assign(Object.create(null),value.sources)};}catch{/* raw draft remains editable */}
 const sources=templateSources(parsed?.plan);
 async function configureCloud(stepId:string,source:string){
  const node=parsed?.sources[source];if(!parsed||!node||frozen)return;
  setLibraryBusy(true);setError('');
  try{
   const reply=await clientRequest<{catalog:{tabs:{operations:{id:string;revision:string;fields:{id:string;control:{choices?:{value:string}[]}}[]}[]}[]}}>('/local/generation',{action:'capabilities',project_id:project,chat_id:chat,node_id:node});
   const op=reply.catalog.tabs.flatMap(t=>t.operations).find(o=>o.id==='api.image.generate');
   const model=op?.fields.find(f=>f.id==='model')?.control.choices?.[0]?.value;
   if(!op||!model)throw new Error('В API нет доступных GPT Image моделей.');
   const plan=JSON.parse(JSON.stringify(parsed.plan));
   const step=plan.steps.find((s:{id:string})=>s.id===stepId);
   if(!step)throw new Error('Этап не найден.');
   const prompt=step.action.inputs?.prompt??{kind:'literal',value:''};
   step.action={kind:'generate',source,operation:op.id,revision:op.revision,inputs:{model:{kind:'literal',value:model},prompt,size:{kind:'literal',value:'1024x1024'},quality:{kind:'literal',value:'medium'}}};
   setRaw(JSON.stringify({plan,sources:parsed.sources},null,2));setNotice('Настроен GPT Image. Проверь модель и промпт в JSON перед созданием.');
  }catch(e){setError(err(e));}finally{setLibraryBusy(false);}
 }
 const frozen=disabled||pending||libraryBusy||!!id;
 const missing=!!parsed&&sources.some(source=>!parsed!.sources[source]);
 function useTemplate(template:TemplateFile,templateId:string){
  const sole=soleLocalSource(nodes);
   const defaults=sole?Object.fromEntries(templateSources(template.plan).map(source=>[source,sole])):{};
   const draft=JSON.stringify({plan:template.plan,sources:defaults},null,2);setRaw(draft);setLoaded({id:templateId,raw:draft});setNotice('Проверь параметры перед созданием.'); 
 }
 async function libraryAction(action:'read'|'export'|'delete',templateId:string){
  if(frozen||!templateId)return;
  if(action==='read'&&raw.trim()&&raw!==loaded?.raw&&!window.confirm('Заменить текущий изменённый черновик выбранным шаблоном?'))return;
  setLibraryBusy(true);setError('');setNotice('');
  try{
   if(action==='delete'){
    if(!window.confirm('Удалить шаблон из библиотеки? Созданные пайплайны останутся.'))return;
    await clientRequest(libraryPath,{action:'delete',id:templateId});setSelected('');
   }else{
    const template=await clientRequest<TemplateFile>(libraryPath,{action:'read',id:templateId});
    if(action==='export')downloadTemplate(template);else useTemplate(template,templateId);
   }
  }catch(e){setError(err(e));}finally{setLibraryBusy(false);void clientQueries.invalidateQueries({queryKey:libraryKey});}
 }
 async function importTemplate(file:File){
  if(frozen)return;setLibraryBusy(true);setError('');setNotice('');
  try{
   if(file.size>600*1024)throw new Error('Файл шаблона слишком большой.');
   const template=JSON.parse(await file.text());
   if(!window.confirm('Добавить шаблон в библиотеку? Никакие этапы не будут запущены.'))return;
   const row=await clientRequest<TemplateRow>(libraryPath,{action:'import',id:newId(),template});
   setSelected(row.id);setNotice('Шаблон импортирован. Нажми «Использовать» для просмотра.');
  }catch(e){setError(err(e));}finally{setLibraryBusy(false);void clientQueries.invalidateQueries({queryKey:libraryKey});}
 }
 async function create(){
  if(disabled||pending||libraryBusy)return;setPending(true);setError('');
  try{
   if(raw.length>2*1024*1024)throw new Error('План слишком большой.');
   const definition=JSON.parse(raw);
   if(new TextEncoder().encode(JSON.stringify(definition)).length>600*1024)throw new Error('План слишком большой.');
   const runId=id??newId();setId(runId);
   const run=await clientRequest<Run>('/local/generation-pipeline',{action:'create',project_id:project,chat_id:chat,run_id:runId,plan:definition.plan,sources:definition.sources});
   clientQueries.setQueryData<Run[]>(key(project,chat),old=>[...(old??[]).filter(r=>r.scope.job_id!==run.scope.job_id),run]);onClose();
  }catch(e){setError(err(e));}finally{setPending(false);void clientQueries.invalidateQueries({queryKey:key(project,chat)});}
 }
 return <section className="generation-widget"><header className="generation-header"><strong>Новая генерация · Библиотека</strong><div className="generation-actions">{onQuick&&<button type="button" className="unload" disabled={frozen} onClick={onQuick}>Готовый workflow</button>}<button type="button" className="unload" disabled={pending||libraryBusy} onClick={onClose}>Закрыть</button></div></header><div className="generation-body">
  <PipelineViewSwitch view={view} onChange={setView} disabled={frozen}/>
   <div className="generation-details"><strong>Шаблоны</strong><div className="generation-fields">
   <select aria-label="Шаблон генерации" value={selected} disabled={frozen} onChange={e=>setSelected(e.target.value)}><option value="">Выбери шаблон</option>{(library.data??[]).map(t=><option key={t.id} value={t.id}>{t.label} · {t.steps} этапов</option>)}</select>
   {library.isError&&<p className="secondary">{err(library.error)}</p>}
   {view==='blueprint'&&selected&&selected!==loaded?.id&&selectedPreview.data&&<BlueprintChain>{pipelineModules(selectedPreview.data.plan.label,selectedPreview.data.plan.steps,selectedPreview.data.plan.modules).map((module,i)=><BlueprintNode key={module.steps[0]?.step.id??i} title={module.label} subtitle={module.steps.length+' этапов'}>{module.steps.map(({step,index})=><small className="secondary" key={step.id}>{index+1}. {step.label}</small>)}</BlueprintNode>)}</BlueprintChain>}
   {view==='blueprint'&&selected&&selected!==loaded?.id&&selectedPreview.isError&&<p className="secondary">{err(selectedPreview.error)}</p>}
   <div className="generation-actions"><button type="button" disabled={frozen||!selected} onClick={()=>void libraryAction('read',selected)}>{selected===loaded?.id?'Загрузить заново':'Использовать'}</button></div>
   {selected&&<details className="generation-details" open={composeOpen} onToggle={e=>setComposeOpen(e.currentTarget.open)}>
    <summary>+ Добавить пайплайн</summary>
    {composeOpen&&!!raw.trim()&&raw!==loaded?.raw&&<small className="secondary">Соединяются сохранённые шаблоны, а не изменённый черновик.</small>}
     {composeOpen&&<PipelineComposer key={selected} leftId={selected} leftLabel={library.data?.find(t=>t.id===selected)?.label??'Выбранный шаблон'} project={project} status={status} disabled={frozen} view={view} onSaved={row=>{setSelected(row.id);setComposeOpen(false);if(!raw.trim()||raw===loaded?.raw){void libraryAction('read',row.id);}else setNotice('Цепочка сохранена в библиотеке. Текущий черновик не изменён.');}}/>}
   </details>}
   <details className="generation-details"><summary>Управление библиотекой</summary><div className="generation-fields">
     <div className="generation-actions"><button type="button" className="unload" disabled={frozen||!selected} onClick={()=>void libraryAction('export',selected)}>Экспорт JSON</button><button type="button" className="unload" disabled={frozen||!selected} onClick={()=>void libraryAction('delete',selected)}>Удалить шаблон</button></div>
     <label className="generation-field">Импорт шаблона JSON<input type="file" accept=".json,application/json" disabled={frozen} onChange={e=>{const file=e.target.files?.[0];e.target.value='';if(file)void importTemplate(file);}}/></label>
    </div></details>
   {notice&&<p className="secondary" role="status">{notice}</p>}
  </div></div>
  {parsed&&<div className="generation-details generation-fields"><strong>{parsed.plan.label}</strong>
    <DocumentationDraft plan={parsed.plan} disabled={frozen} onChange={plan=>setRaw(JSON.stringify({...parsed!,plan},null,2))}/>
    <DocumentationDraft images plan={parsed.plan} disabled={frozen} onChange={plan=>setRaw(JSON.stringify({...parsed!,plan},null,2))}/>
    {(sharedConsumers(parsed.plan.steps,'shared_prompt').length>0||sharedConsumers(parsed.plan.steps,'shared_references').length>0)&&<div className="generation-details generation-fields"><strong>Общий контекст</strong><SharedContextEditor value={sharedValue(parsed.plan.shared)} project={project} chat={chat} node={sharedConsumers(parsed.plan.steps,'shared_references').map(s=>parsed!.sources[s.action.source??'']).find(n=>n&&!n.startsWith('api:'))??''} hasPrompt={!!sharedConsumers(parsed.plan.steps,'shared_prompt').length} hasReferences={!!sharedConsumers(parsed.plan.steps,'shared_references').length} disabled={frozen} onChange={shared=>setRaw(JSON.stringify({...parsed!,plan:{...parsed!.plan,shared}},null,2))}/></div>}{view!=='list'?<DraftBlueprint view={view} plan={parsed.plan} disabled={frozen} onChange={plan=>setRaw(JSON.stringify({...parsed!,plan},null,2))}/>:parsed.plan.steps.map((s,i)=><p key={i} className="secondary">{i+1}. {s.label} · {s.action.kind}{s.action.operation?' · '+s.action.operation:''}</p>)}
   {!!sources.length&&<details className="generation-details" open={missing}><summary>Источники генерации{missing?' · требуется выбор':''}</summary><div className="generation-fields">
    {sources.map(source=><label key={source} className="generation-field">Источник · {source}<select value={parsed!.sources[source]??''} disabled={frozen} onChange={e=>setRaw(JSON.stringify({...parsed,sources:{...parsed!.sources,[source]:e.target.value}},null,2))}><option value="">Выбери Compute или API</option>{parsed!.sources[source]&&!nodes.some(n=>n.id===parsed!.sources[source])&&<option value={parsed!.sources[source]}>Недоступная нода</option>}{nodes.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select></label>)}
   {parsed.plan.steps.filter(s=>s.action.kind==='generate'&&s.action.source&&parsed!.sources[s.action.source]?.startsWith('api:')).map(s=><button type="button" key={s.id} className="unload" disabled={frozen} onClick={()=>{if(window.confirm('Настроить этап '+s.label+' для GPT Image? Параметры прежнего workflow будут заменены; промпт сохранится.'))void configureCloud(s.id,s.action.source!);}}>Настроить API · {s.label}</button>)}
   {missing&&<p className="secondary">Выбери источник для каждого модуля.</p>}
    </div></details>}
  </div>}
  <details className="generation-details"><summary>Дополнительно · план и источники (JSON)</summary><textarea rows={8} spellCheck={false} value={raw} disabled={frozen} onChange={e=>setRaw(e.target.value)} placeholder={'{"plan": {...}, "sources": {"images": "pc:..."}}'} /></details>
  <small className="secondary">Перед запуском проверь инструкции и параметры. Work и Export требуют подтверждения.</small>
  {error&&<p className="settings-feedback" data-error="true">{error}</p>}
  <div className="generation-actions"><button type="button" disabled={disabled||pending||libraryBusy||!parsed||missing} onClick={()=>void create()}>{id?'Повторить отправку':'Создать генерацию'}</button>{id&&!pending&&<button type="button" className="unload" onClick={()=>{setId(undefined);setError('');}}>Редактировать новый черновик</button>}</div>
 </div></section>;
}

/** One creation surface: quick by default, full templates on demand. */
export function GenerationEntry(props:{project:string;chat:string;status?:Status;disabled:boolean;onClose:()=>void}){
 const [library,setLibrary]=useState(false);
 return library?<PipelineDraft {...props} onQuick={()=>setLibrary(false)}/>:<GenerationDraft {...props} onLibrary={()=>setLibrary(true)}/>;
}
