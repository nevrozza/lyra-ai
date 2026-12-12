import {ModelPreview,type ModelSource} from './ModelPreview';
import {useRef,useState,type ReactNode} from 'react';
import {useQuery} from '@tanstack/react-query';
import {clientRequest,downloadGenerationFile,artifactExtension,type GenerationFileAsset} from './api';
import {clientQueries} from './state';
import {quickGenerationPlan} from './quickGenerationPlan';
import {WorkImages} from '../components/WorkImages';
import type {WorkImageAsset} from '../api/types';
import type {Status} from './types';
import './generation-widget.css';

type Scalar=string|number|boolean;
type Control={kind:'text';max_length:number;multiline?:boolean}|{kind:'integer'|'number';min:number;max:number}|{kind:'boolean'}|{kind:'select';choices:{value:string;label:string}[]}|{kind:'assets';media_types:string[];max_count:number};
type Field={id:string;label:string;description?:string;required?:boolean;advanced?:boolean;default?:Scalar;control:Control};
type Operation={id:string;revision:string;label:string;description?:string;fields:Field[];output_media_types:string[]};
type Capabilities={catalog:{schema_version:number;tabs:{id:string;label:string;operations:Operation[]}[]};execution_enabled:boolean;inventory_status:string;client_graph_policy?:string;installed_nodes?:Record<string,unknown>|null;inventory?:{nodes:{class_type:string}[];models:{loader:string;input:string;name:string;client_workflow_supported:boolean}[]}|null};
type Submission={kind:'registered';operation_id:string;revision:string;values:Record<string,Scalar>}|{kind:'client';graph:unknown;revision:string};
type Validated={graph:unknown;revision:string;policy:string};
type Scope={project_id:string;chat_id:string;job_id:string};
export type GenerationReceipt={pipeline_run_id?:string;pipeline_step_id?:string;scope:Scope;node_id:string;actor?:'manual'|'orchestrator';submission:Submission|{kind:'terminal';revision:string;action:{kind:'terminal';command:string;from:string[];outputs:{name:string;media_type:string}[];timeout_secs:number};stdout_tail:string;stderr_tail:string};draft_revision?:number;after_sequence?:number;created_ms:number;updated_ms:number;state:'draft'|'active'|'succeeded'|'cancelled'|'failed'|'unknown';phase:string;cancel_requested:boolean;error?:string|null;image_assets:WorkImageAsset[];file_assets?:GenerationFileAsset[]};
const phases:Record<string,string>={terminal_preparing:'Подготовка файлов на Client',terminal_approval:'Ожидает разрешения терминала',terminal_running:'Выполнение на Client',terminal_failed:'Ошибка терминала',submitting:'Отправка задания',uploading:'Передача входных файлов',waiting:'В очереди Compute',releasing_text_models:'Освобождение памяти',starting:'Запуск ComfyUI',queued:'В очереди генерации',running:'Генерация',downloading:'Получение результатов',releasing_generator:'Освобождение ресурсов',receiving:'Сохранение в Client',completed:'Готово'};
const states={draft:'Черновик',active:'Выполняется',succeeded:'Готово',cancelled:'Отменено',failed:'Ошибка',unknown:'Исход неизвестен'};
const errorText=(e:unknown)=>e instanceof Error?e.message:String(e);
const queryKey=(project:string,chat:string)=>['client-owner','generation',project,chat];

export function useGenerationReceipts(project:string,chat:string|null,visible:boolean){
 return useQuery({queryKey:queryKey(project,chat??''),queryFn:({signal})=>clientRequest<GenerationReceipt[]>('/local/generation',{action:'list',project_id:project,chat_id:chat},signal),enabled:visible&&!!project&&!!chat,retry:false,
  refetchInterval:q=>visible?(q.state.data?.some(r=>r.state==='active')?750:2500):false});
}
export function nodeOptions(status:Status|undefined,project:string){
 const p=status?.projects.find(p=>p.id===project);
 if(!p?.enabled||p.issue||!status?.workspace_access)return [];
 return (status.execution_nodes??[]).filter(n=>n.kind==='computer'&&n.execution_enabled&&n.project_ids?.includes(project)&&p.worker_nodes?.includes(n.id)&&
  status.compute_nodes?.some(s=>s.node_id===n.id&&s.online&&!s.pairing_busy&&!s.failed_cleanup&&s.compute_status?.generation_jobs===true));
}
export function generationSources(status:Status|undefined,project:string){
 const local=nodeOptions(status,project).map(n=>({id:n.id,name:n.name}));
 const p=status?.projects.find(p=>p.id===project);
 if(!p?.enabled||p.issue||!status?.workspace_access)return local;
 const cloud=(status.api_connections??[]).filter(n=>p.api_grants?.includes(n.id)&&!n.needs_key&&n.models?.some(m=>m.startsWith('gpt-image-')||m==='chatgpt-image-latest')).map(n=>({id:n.id,name:n.name+' · API'}));
 return [...local,...cloud];
}
function FieldEditor({field,value,onChange,disabled}:{field:Field;value:Scalar|undefined;onChange:(value:Scalar|undefined)=>void;disabled:boolean}){
 const c=field.control,current=value??field.default;
 const attrs={disabled,required:field.required};
 return <label className="generation-field"><span>{field.label}{field.required&&' *'}</span>
  {c.kind==='text'?(c.multiline?<textarea {...attrs} rows={3} maxLength={c.max_length} value={typeof current==='string'?current:''} onChange={e=>onChange(e.target.value)}/>:<input {...attrs} maxLength={c.max_length} value={typeof current==='string'?current:''} onChange={e=>onChange(e.target.value)}/>):
   c.kind==='integer'||c.kind==='number'?<input {...attrs} type="number" step={c.kind==='integer'?1:'any'} min={c.min} max={c.max} value={typeof current==='number'?current:''} onChange={e=>onChange(e.target.value===''?undefined:e.target.valueAsNumber)}/>:
   c.kind==='boolean'?<select {...attrs} value={typeof current==='boolean'?String(current):''} onChange={e=>onChange(e.target.value===''?undefined:e.target.value==='true')}><option value="">Не задано</option><option value="true">Да</option><option value="false">Нет</option></select>:
   c.kind==='select'?<select {...attrs} value={typeof current==='string'?current:''} onChange={e=>onChange(e.target.value||undefined)}><option value="">Выбрать</option>{c.choices.map(ch=><option key={ch.value} value={ch.value}>{ch.label}</option>)}</select>:
   <span className="secondary">Вложения в workflow пока не поддерживаются.</span>}
  {field.description&&<small className="secondary">{field.description}</small>}
 </label>;
}
function formValues(operation:Operation,draft:Record<string,Scalar|undefined>):Record<string,Scalar>{
 const result:Record<string,Scalar>={};
 for(const f of operation.fields){
  if(f.control.kind==='assets'){if(f.required)throw new Error('Для этой операции требуется передача вложений.');continue;}
  const value=draft[f.id]??f.default;
  if(value===undefined){if(f.required)throw new Error('Заполни: '+f.label);continue;}
  const c=f.control;
  const valid=c.kind==='text'?typeof value==='string'&&(!f.required||!!value.trim())&&Array.from(value).length<=c.max_length&&(c.multiline||!/[\r\n]/.test(value)):
   c.kind==='integer'||c.kind==='number'?typeof value==='number'&&Number.isFinite(value)&&value>=c.min&&value<=c.max&&(c.kind!=='integer'||Number.isSafeInteger(value)):
   c.kind==='boolean'?typeof value==='boolean':c.kind==='select'&&c.choices.some(ch=>ch.value===value);
  if(!valid)throw new Error('Некорректное поле: '+f.label);
  result[f.id]=value;
 }
 return result;
}
export function GenerationDraft({project,chat,status,disabled,onClose,initial,onLibrary}:{project:string;chat:string;status?:Status;disabled:boolean;onClose:()=>void;initial?:GenerationReceipt;onLibrary?:()=>void}){
 const nodes=initial?nodeOptions(status,project):generationSources(status,project);
 const [source,setSource]=useState(initial?.node_id??nodes[0]?.id??''),[kind,setKind]=useState<'registered'|'client'>(initial?.submission.kind==='client'?'client':'registered');
 const [selection,setSelection]=useState(initial?.submission.kind==='registered'?initial.submission.operation_id+':'+initial.submission.revision:''),[values,setValues]=useState<Record<string,Scalar|undefined>>(initial?.submission.kind==='registered'?initial.submission.values:{});
 const [raw,setRaw]=useState(initial?.submission.kind==='client'?JSON.stringify(initial.submission.graph,null,2):''),[checked,setChecked]=useState<Validated>(),[error,setError]=useState(''),[pending,setPending]=useState(false);
 const [name,setName]=useState('');
 const [attempt,setAttempt]=useState<{job_id:string;node_id:string;submission:Submission;saveDraft:boolean;plan?:ReturnType<typeof quickGenerationPlan>}>();
 const cloud=source.startsWith('api:');
 const lock=useRef(false),sourceReady=nodes.some(n=>n.id===source);
 const capabilities=useQuery({queryKey:['client-owner','generation-capabilities',project,chat,source],queryFn:({signal})=>clientRequest<Capabilities>('/local/generation',{action:'capabilities',project_id:project,chat_id:chat,node_id:source},signal),enabled:sourceReady&&!disabled,retry:false,staleTime:0,refetchOnWindowFocus:false});
 const tabs=capabilities.data?.catalog?.schema_version===1?capabilities.data.catalog.tabs:[];
 const operations=tabs.flatMap(t=>t.operations),key=(o:Operation)=>o.id+':'+o.revision;
 const operation=selection?operations.find(o=>key(o)===selection):operations[0];
 const frozen=!!attempt||pending||disabled;
 const ready=sourceReady&&capabilities.isSuccess&&!capabilities.isFetching&&capabilities.data.execution_enabled===true;
 function changeSource(id:string){setSource(id);if(id.startsWith('api:'))setKind('registered');setSelection('');setValues({});setChecked(undefined);setError('');}
 function changeRaw(text:string){setRaw(text);setChecked(undefined);setError('');}
 async function fileRead(file:File|undefined){
  if(!file||frozen||lock.current)return;
  if(file.size>256*1024){setError('Workflow превышает 256 КиБ.');return;}
  lock.current=true;setPending(true);
  try{changeRaw(await file.text());}catch(e){setError(errorText(e));}finally{setPending(false);lock.current=false;}
 }
 async function validate(){
  if(!ready||frozen||lock.current)return;
  lock.current=true;setPending(true);setError('');setChecked(undefined);
  try{
   if(new TextEncoder().encode(raw).length>256*1024)throw new Error('Workflow превышает 256 КиБ.');
   const v=await clientRequest<Validated>('/local/generation',{action:'validate',project_id:project,chat_id:chat,node_id:source,graph:JSON.parse(raw)});
   if(!/^[a-f0-9]{64}$/.test(v.revision)||!v.graph||!['checkpoint_png_v1','installed_nodes_v1'].includes(v.policy))throw new Error('Неизвестный ответ проверки.');
   setChecked(v);
  }catch(e){setError(errorText(e));}finally{setPending(false);lock.current=false;}
 }
 async function submit(saveDraft=false){
  if(lock.current||disabled||(!attempt&&!ready))return;
  if(cloud&&!saveDraft&&!attempt&&!window.confirm('Отправить промпт во внешний API? Провайдер может списать средства. Отмена после отправки не гарантируется.'))return;
  lock.current=true;setPending(true);setError('');
  try{
   let request=attempt;
   if(!request){
    let submission:Submission;
    if(kind==='registered'){
     if(!operation)throw new Error('Выбери workflow.');
     submission={kind:'registered',operation_id:operation.id,revision:operation.revision,values:formValues(operation,values)};
    }else{
     if(!checked)throw new Error('Сначала проверь workflow.');
     submission={kind:'client',graph:checked.graph,revision:checked.revision};
    }
    const job_id=initial?.scope.job_id??crypto.randomUUID().replaceAll('-','');
    request={job_id,node_id:source,submission,saveDraft,...(!initial?{plan:quickGenerationPlan(job_id,name,submission,operation)}:{})};
    setAttempt(request);
   }
   if(request.plan){
    type QuickRun={scope:Scope;revision:number;paused:boolean;running:boolean;steps:{id:string;ready:boolean;state:string}[]};
    const scope={project_id:project,chat_id:chat,run_id:request.job_id};
    const pipelineKey=['client-owner','native-pipeline',project,chat];
    const publish=(row:QuickRun)=>{
     if(row.scope.job_id!==request!.job_id||row.scope.chat_id!==chat||row.scope.project_id!==project)throw new Error('Неверная квитанция генерации.');
     clientQueries.setQueryData<QuickRun[]>(pipelineKey,old=>[...(old??[]).filter(r=>r.scope.job_id!==row.scope.job_id),row]);
    };
    const row=await clientRequest<QuickRun>('/local/generation-pipeline',{action:'create',...scope,plan:request.plan,sources:{source:request.node_id}});
    publish(row);
    if(!request.saveDraft&&row.steps[0]?.ready&&!row.running&&!row.paused){
     const result=await clientRequest<QuickRun>('/local/generation-pipeline',{action:request.node_id.startsWith('api:')?'cloud_advance':'advance',...scope,revision:row.revision,step:'generate'});
     publish(result);
    }
    void clientQueries.invalidateQueries({queryKey:pipelineKey});
    void clientQueries.invalidateQueries({queryKey:queryKey(project,chat)});
    onClose();return;
   }
   const action='draft_update';
   const {saveDraft:_,plan:__,...payload}=request;
   const row=await clientRequest<GenerationReceipt>('/local/generation',{action,project_id:project,chat_id:chat,...payload,...(initial?{revision:initial.draft_revision}:{})});
   if(row.scope.job_id!==request.job_id||row.scope.chat_id!==chat||row.scope.project_id!==project)throw new Error('Неверная квитанция генерации.');
   clientQueries.setQueryData<GenerationReceipt[]>(queryKey(project,chat),old=>[...(old??[]).filter(r=>r.scope.job_id!==row.scope.job_id),row]);
   void clientQueries.invalidateQueries({queryKey:queryKey(project,chat)});onClose();
  }catch(e){setError(errorText(e));void clientQueries.invalidateQueries({queryKey:queryKey(project,chat)});void clientQueries.invalidateQueries({queryKey:['client-owner','native-pipeline',project,chat]});}
  finally{setPending(false);lock.current=false;}
 }
 return <section className="generation-widget generation-draft" aria-label="Новая генерация">
  <header className="generation-header"><div><strong>{initial?'Редактирование черновика':'Новая генерация'}</strong><small className="secondary">{nodes.find(n=>n.id===source)?.name??(cloud?'Внешний API':'Compute')}</small></div><div className="generation-actions">{onLibrary&&<button type="button" className="unload" disabled={frozen} onClick={onLibrary}>Из библиотеки</button>}<button type="button" className="unload" disabled={pending} onClick={onClose}>Закрыть</button></div></header>
  <div className="generation-body">
   {!nodes.length&&<p className="secondary">Нет доступных источников генерации. Разреши Compute или API с GPT Image для проекта.</p>}
    {sourceReady&&capabilities.isFetching&&<small className="secondary">Загружаем варианты генерации…</small>}
    {capabilities.isError&&<p className="settings-feedback" data-error="true">{errorText(capabilities.error)}</p>}
    <details className="generation-details" open={!sourceReady||capabilities.isError||(!capabilities.isFetching&&sourceReady&&!ready)}>
     <summary>Настройки генерации{sourceReady?' · '+(nodes.find(n=>n.id===source)?.name??''):''}</summary>
     <div className="generation-fields">
{!initial&&<label className="generation-field"><span>Название</span><input maxLength={96} value={name} placeholder={kind==='registered'?operation?.label??'Генерация':'Свой workflow'} disabled={frozen} onChange={e=>setName(e.target.value)}/></label>}
   <label className="generation-field"><span>Источник</span><select disabled={frozen} value={source} onChange={e=>changeSource(e.target.value)}><option value="">Выбери источник</option>{source&&!sourceReady&&<option value={source}>Недоступная нода</option>}{nodes.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select></label>
   {sourceReady&&<div className="generation-source-status"><span className="secondary">{capabilities.isFetching?'Получаем каталог…':capabilities.isError?'Каталог недоступен':capabilities.data?.execution_enabled?'Генерация разрешена':cloud?'Проверь ключ и список моделей API':'Разреши генерацию в настройках Compute'}</span><button type="button" className="unload" disabled={frozen||capabilities.isFetching} onClick={()=>{setChecked(undefined);void capabilities.refetch();}}>Обновить</button></div>}
   <div className="generation-switch" role="group" aria-label="Тип workflow"><button type="button" className="unload" aria-pressed={kind==='registered'} disabled={frozen} onClick={()=>{setKind('registered');setError('');}}>Готовый workflow</button><button type="button" className="unload" aria-pressed={kind==='client'} disabled={frozen||cloud} onClick={()=>{setKind('client');setError('');}}>Свой workflow</button></div>
   {capabilities.data?.inventory&&<details className="generation-details"><summary>{capabilities.data.client_graph_policy==='installed_nodes_v1'?'Модели и установленные классы':'Модели и ноды ограниченного режима'}</summary><p className="secondary">{capabilities.data.client_graph_policy==='installed_nodes_v1'?'Автономные графы не требуют регистрации. Совместимость проверяется при валидации.':'Последняя проверка Compute.'}</p><div className="generation-inventory">{capabilities.data.inventory.models.map(m=><div key={m.loader+':'+m.input+':'+m.name}>{m.name}<small className="secondary"> · {m.loader}{capabilities.data?.client_graph_policy==='installed_nodes_v1'?'':m.client_workflow_supported?' · Ограниченный граф':''}</small></div>)}{(capabilities.data.client_graph_policy==='installed_nodes_v1'?Object.keys(capabilities.data.installed_nodes??{}):capabilities.data.inventory.nodes.map(n=>n.class_type)).map(name=><div key={name} className="secondary">{name}</div>)}</div></details>}
     </div>
    </details>
    {kind==='registered'?<>
    <label className="generation-field"><span>Что генерировать</span><select value={operation?key(operation):selection} disabled={frozen||!ready} onChange={e=>{setSelection(e.target.value);setValues({});setError('');}}><option value="">Выбрать</option>{selection&&!operation&&<option value={selection}>Ревизия больше недоступна</option>}{tabs.map(t=><optgroup key={t.id} label={t.label}>{t.operations.map(o=><option key={key(o)} value={key(o)}>{o.label}</option>)}</optgroup>)}</select></label>
    {ready&&!operations.length&&<div className="generation-fields"><p className="secondary">На выбранном источнике нет готовых вариантов генерации.</p>{!cloud&&<button type="button" className="unload" disabled={frozen} onClick={()=>{setKind('client');setError('');}}>Открыть свой workflow</button>}</div>}
    {operation&&<div key={key(operation)} className="generation-fields">
     {operation.description&&<p className="secondary">{operation.description}</p>}
     {operation.fields.filter(f=>!f.advanced).map(f=><FieldEditor key={f.id} field={f} value={values[f.id]} disabled={frozen||!ready} onChange={v=>setValues(old=>({...old,[f.id]:v}))}/>)}
     {operation.fields.some(f=>f.advanced)&&<details className="generation-details"><summary>Дополнительные параметры</summary><div className="generation-fields">{operation.fields.filter(f=>f.advanced).map(f=><FieldEditor key={f.id} field={f} value={values[f.id]} disabled={frozen||!ready} onChange={v=>setValues(old=>({...old,[f.id]:v}))}/>)}</div></details>}
    </div>}
   </>:<>
    <button type="button" className="unload" disabled={frozen} onClick={()=>{setKind('registered');setError('');}}>Вернуться к готовым вариантам</button>
     <label className="generation-field"><span>Workflow ComfyUI (API JSON)</span><input type="file" accept=".json,application/json" disabled={frozen} onChange={e=>{const file=e.target.files?.[0];e.target.value='';void fileRead(file);}}/><textarea rows={5} maxLength={256*1024} spellCheck={false} disabled={frozen} value={raw} onChange={e=>changeRaw(e.target.value)} placeholder="Вставь API-format JSON или выбери файл"/></label>
    <p className="secondary">Проверка на Compute. Только разрешённые стандартные ноды и локальные модели.</p>
    <button type="button" className="unload" disabled={frozen||!ready||!raw.trim()} onClick={()=>void validate()}>Проверить workflow</button>
    {checked&&<details className="generation-details"><summary>Проверенный граф · {checked.revision.slice(0,8)}</summary><pre>{JSON.stringify(checked.graph,null,2)}</pre></details>}
   </>}
   {error&&<p role="alert" className="settings-feedback" data-error="true">{error}</p>}
   {attempt&&!pending&&<p className="secondary">Повтор использует тот же ID. Если создание уже прошло, продолжи в карточке генерации; новая копия не создаётся.</p>}
   <div className="generation-actions">{(!attempt||initial||attempt.saveDraft)&&<button type="button" className="unload" disabled={pending||disabled||(!attempt&&(!ready||(kind==='registered'?!operation||operation.fields.some(f=>f.required&&f.control.kind==='assets'):!checked)))} onClick={()=>void submit(true)}>{initial?'Сохранить изменения':'Черновик'}</button>}{!initial&&!attempt?.saveDraft&&<button type="button" disabled={pending||disabled||(!attempt&&(!ready||(kind==='registered'?!operation||operation.fields.some(f=>f.required&&f.control.kind==='assets'):!checked)))} onClick={()=>void submit()}>{pending?'Обработка…':attempt?'Повторить отправку':'Запустить'}</button>}</div>
  </div>
 </section>;
}
export function GenerationCard({receipt,status,readOnly,embedded=false,artifactActions,models}:{models?:ModelSource[];receipt:GenerationReceipt;status?:Status;readOnly:boolean;embedded?:boolean;artifactActions?:(asset:GenerationFileAsset,kind:'image'|'file')=>ReactNode}){
 const [pending,setPending]=useState(false),[error,setError]=useState(''),[editing,setEditing]=useState<number>();
 const cloud=receipt.node_id.startsWith('api:');
 const source=status?.execution_nodes?.find(n=>n.id===receipt.node_id)?.name??status?.api_connections?.find(n=>n.id===receipt.node_id)?.name??receipt.node_id;
 const active=receipt.state==='active',draft=receipt.state==='draft',revision=receipt.draft_revision??0,manual=receipt.actor!=='orchestrator';
 async function draftAction(action:'draft_control'|'draft_start'|'draft_discard',controller?:'manual'|'orchestrator'){
  if(pending||readOnly)return;
  setPending(true);setError('');
  try{const row=await clientRequest<GenerationReceipt>('/local/generation',{action,...receipt.scope,revision,...(controller?{controller}:{})});
   clientQueries.setQueryData<GenerationReceipt[]>(queryKey(receipt.scope.project_id,receipt.scope.chat_id),old=>old?.map(r=>r.scope.job_id===row.scope.job_id?{...r,...row}:r));setEditing(undefined);
  }catch(e){setError(errorText(e));}finally{setPending(false);void clientQueries.invalidateQueries({queryKey:queryKey(receipt.scope.project_id,receipt.scope.chat_id)});}
 }
 const title=receipt.submission.kind==='terminal'?'Терминал на Client':receipt.phase==='external_edit'?'Внешнее редактирование':receipt.submission.kind==='registered'?receipt.submission.operation_id:'Пользовательский workflow';
 async function cancel(){
  if(pending||receipt.cancel_requested||readOnly)return;
  setPending(true);setError('');
  try{const row=await clientRequest<GenerationReceipt>('/local/generation',{action:'cancel',...receipt.scope});
   clientQueries.setQueryData<GenerationReceipt[]>(queryKey(receipt.scope.project_id,receipt.scope.chat_id),old=>old?.map(r=>r.scope.job_id===row.scope.job_id?{...r,...row}:r));
   void clientQueries.invalidateQueries({queryKey:queryKey(receipt.scope.project_id,receipt.scope.chat_id)});
  }catch(e){setError(errorText(e));}finally{setPending(false);}
 }
 if(draft&&manual&&!readOnly&&editing===revision)return <GenerationDraft key={receipt.scope.job_id+':'+revision} initial={receipt} project={receipt.scope.project_id} chat={receipt.scope.chat_id} status={status} disabled={readOnly} onClose={()=>setEditing(undefined)}/>;
 return <section className={embedded?"generation-fields":"generation-widget"} aria-label={embedded?"Результат этапа":"Генерация"} data-state={receipt.state}>
  {!embedded&&<header className="generation-header"><div><strong>Генерация · {title}</strong><small className="secondary">{receipt.actor==='orchestrator'?'Оркестратор':'Вручную'} · {source} · {new Date(receipt.created_ms).toLocaleTimeString('ru-RU',{hour:'2-digit',minute:'2-digit'})}</small></div><span className="generation-status" role="status">{active&&<span className="project-spinner" aria-hidden="true"/>}{states[receipt.state]}</span></header>}
  <div className={embedded?"generation-fields":"generation-body"}>
   {active&&<><div className="generation-progress" role="progressbar" aria-label={phases[receipt.phase]??'Выполняется'}><span/></div><p className="secondary">{receipt.cancel_requested?(cloud?'Отмена запрошена; API может завершить генерацию':'Останавливаем…'):cloud?'Запрос во внешний API':phases[receipt.phase]??receipt.phase}</p></>}
   {!embedded&&<details className="generation-details"><summary>{receipt.phase==='external_edit'?'Параметры исходной генерации':'Параметры задания'}</summary>{receipt.submission.kind==='registered'?<dl className="generation-params">{Object.entries(receipt.submission.values).map(([k,v])=><div key={k}><dt>{k}</dt><dd>{String(v)}</dd></div>)}</dl>:<pre>{JSON.stringify(receipt.submission.kind==='terminal'?receipt.submission.action:receipt.submission.graph,null,2)}</pre>}<p className="secondary">Ревизия: {receipt.submission.revision.slice(0,12)}</p></details>}
   {receipt.submission.kind==='terminal'&&(receipt.submission.stdout_tail||receipt.submission.stderr_tail)&&<details className="generation-details" open={receipt.state==='failed'||undefined}>
    <summary>Вывод терминала</summary>
    {receipt.submission.stdout_tail&&<><small className="secondary">stdout · последние строки</small><pre className="react-message-text">{receipt.submission.stdout_tail}</pre></>}
    {receipt.submission.stderr_tail&&<><small className="secondary">stderr · последние строки</small><pre className="react-message-text">{receipt.submission.stderr_tail}</pre></>}
   </details>}
   {!!receipt.image_assets.length&&<WorkImages scope={receipt.scope} assets={receipt.image_assets} renderActions={artifactActions?asset=>artifactActions(asset,'image'):undefined}/>}
   {receipt.file_assets?.map(asset=><div key={asset.id} className="generation-fields"><strong>Файл · {artifactExtension(asset).toUpperCase()}</strong><ModelPreview scope={receipt.scope} asset={asset} models={models}/><small className="secondary">{(asset.byte_size/1048576).toFixed(2)} МиБ · {asset.mime_type}</small><button type="button" className="unload" disabled={pending} onClick={async()=>{setPending(true);setError('');try{await downloadGenerationFile(receipt.scope,asset);}catch(e){setError(errorText(e));}finally{setPending(false);}}}>Скачать оригинал</button>{artifactActions?.(asset,'file')}</div>)}
   {(receipt.error||error)&&<p className="settings-feedback" data-error="true" role="alert">{error||receipt.error}</p>}
   {receipt.state==='unknown'&&<p className="secondary">{cloud?'Проверь расход средств и историю провайдера перед повтором.':receipt.submission.kind==='terminal'?'Проверь результат выполнения на Client перед повтором.':'Проверь Compute перед новой генерацией.'} Задание автоматически не повторяется.</p>}
   {draft&&!readOnly&&<>
    <div className="generation-switch" role="group" aria-label="Управление черновиком"><button type="button" className="unload" aria-pressed={!manual} disabled={pending||!manual} onClick={()=>void draftAction('draft_control','orchestrator')}>Оркестратор</button><button type="button" className="unload" aria-pressed={manual} disabled={pending||manual} onClick={()=>void draftAction('draft_control','manual')}>Вручную</button></div>
    <p className="secondary">{manual?'Ты управляешь черновиком.':'Оркестратор управляет черновиком. Переключись на ручной режим, чтобы изменить параметры.'} · Ревизия {revision}</p>
    <div className="generation-actions"><button type="button" className="unload" disabled={pending} onClick={()=>void draftAction('draft_discard')}>Удалить черновик</button>{manual&&<><button type="button" className="unload" disabled={pending} onClick={()=>setEditing(revision)}>Редактировать</button><button type="button" disabled={pending} onClick={()=>void draftAction('draft_start')}>Запустить</button></>}</div>
   </>}
   {active&&!readOnly&&<div className="generation-actions"><button type="button" className="unload" disabled={pending||receipt.cancel_requested} onClick={()=>void cancel()}>{receipt.cancel_requested?'Отмена запрошена':'Остановить'}</button></div>}
  </div>
 </section>;
}
