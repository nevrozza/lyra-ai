import {confirmAction} from '../components/confirm';
import {useEffect,useRef,useState} from 'react';
import {useClientAction,useStatus,currentStatus} from './state';
import {Switch} from '../components/Switch';
import {Dialog} from '../components/Dialog';
import {namedFolderBinding,namedFolderDisplay} from './named-folder-paths';
import type {Status,Project,ProjectApproval,CommandApproval,TerminalMode,OrchestrationStrategy,NamedFolder} from './types';

export function CreateProjectDialog({onClose,onCreated}:{onClose():void;onCreated(id:string):void}){
 const action=useClientAction('projects');
 const status=currentStatus(useStatus());
 const [root,setRoot]=useState(''),[name,setName]=useState(''),[checks,setChecks]=useState<boolean>();
 const [grantNodes,setGrantNodes]=useState(true);
 const nativeAvailable=status?.native_checks_available===true;
 const nativeChecks=checks??nativeAvailable;
 const picker=useClientAction('folder-picker');
 const launcher=status?.launcher;
 const [pickId,setPickId]=useState<string>();
 useEffect(()=>{
  if(!pickId||!launcher)return;
  if(launcher.folder?.id===pickId){if(launcher.folder.path!==null)setRoot(launcher.folder.path);setPickId(undefined);}
  else if(!launcher.pending)setPickId(undefined);
 },[launcher,pickId]);
 const picking=picker.pending||!!pickId;
 return <Dialog title="Добавить проект" busy={action.pending} onClose={onClose}>
  <form className="react-editor-body" onSubmit={async e=>{e.preventDefault();if(!root.trim()||action.pending||picking)return;const result=await action.perform<{client_id:string}>('/local/projects',{root:root.trim(),name:name.trim()||null,native_checks:nativeChecks,grant_nodes:grantNodes});if(result.ok)onCreated(result.data.client_id);}}>
   <div className="react-editor-body"><label>Папка на этом устройстве<input required value={root} disabled={picking} onChange={e=>setRoot(e.target.value)} placeholder="Абсолютный путь к папке"/></label>
    {launcher?.available&&<button type="button" className="unload" disabled={picking||launcher.pending||action.pending} onClick={async()=>{const result=await picker.perform<{id:string}>('/local/launcher',{action:'pick_folder'});if(result.ok)setPickId(result.data.id);}}>{picking?'Выбери папку в системном окне…':'Выбрать папку…'}</button>}
    {picker.error&&<p className="settings-feedback" data-error="true">{picker.error}</p>}
   </div>
   <label>Название<input value={name} onChange={e=>setName(e.target.value)} maxLength={120} placeholder="Имя папки по умолчанию"/></label>
   <Switch label="Терминал в папке проекта" checked={nativeChecks} onChange={setChecks} disabled={action.pending||!nativeAvailable}/>
   <p className="secondary">Сборки, тесты, генераторы и другие команды выполняются в выбранной папке проекта на этом устройстве. Изначально каждый запуск требует подтверждения. Запись за пределами проекта и сеть запрещены.</p>
   <Switch label="Разрешить все настроенные ноды" checked={grantNodes} disabled={action.pending} onChange={setGrantNodes}/>
   <p className="secondary">По умолчанию доступ получат уже подключённые Compute, настроенные API и Open WebUI (Chat + Work). Внешним моделям могут передаваться данные проекта, инструкции и скиллы. Отключи переключатель, если нужен закрытый проект. Доступ каждой ноды можно изменить позже.</p>
   {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
   <div className="react-composer-actions"><button type="submit" disabled={action.pending||picking||!root.trim()}>Добавить</button><button type="button" className="unload" disabled={action.pending} onClick={onClose}>Отмена</button></div>
  </form>
 </Dialog>;
}

// Match complete path components, not string prefixes. The backend still
// canonicalizes real directories and checks pinned identities on save.
function rootPathKey(path:string,windows:boolean){
 let value=windows?path.replace(/\\/g,'/'):path;
 if(windows)value=value.replace(/^\/\/\?\/UNC\//i,'//').replace(/^\/\/\?\//,'');
 const prefix=windows&&value.startsWith('//')?'//':value.startsWith('/')?'/':'';
 const parts:string[]=[];
 for(const part of value.split('/')){
  if(!part||part==='.')continue;
  if(part==='..'&&parts.length&&!(windows&&parts.length===1&&parts[0].endsWith(':'))){parts.pop();continue;}
  parts.push(part);
 }
 return (prefix+parts.join('/')).toUpperCase().normalize('NFC');
}
function rootContains(parent:string,child:string,windows:boolean){
 const a=rootPathKey(parent,windows),b=rootPathKey(child,windows);
 return a!==b&&b.startsWith(a.endsWith('/')?a:a+'/');
}

export function ProjectSettingsDialog({status,project,onClose}:{status:Status;project:Project;onClose():void}){
 const action=useClientAction('projects');
 const [name,setName]=useState(project.name);
 const [folders,setFolders]=useState<NamedFolder[]>(()=> (project.named_folders??[]).map(f=>({...f,root_id:f.available===false?null:f.root_id})));
 const initialFolders=(project.named_folders??[]).map(f=>({...f,root_id:f.available===false?null:f.root_id}));
 const foldersChanged=JSON.stringify(folders)!==JSON.stringify(initialFolders);
 function changeFolder(index:number,patch:Partial<NamedFolder>){setFolders(old=>old.map((f,i)=>i===index?{...f,...patch}:f));}
 const [section,setSection]=useState<'general'|'permissions'|'execution'|'nodes'|'imported'>('general');
 const initialRoots=(project.additional_roots??[]).map(r=>r.root);
 const [primaryRoot,setPrimaryRoot]=useState(project.root);
 const [rootDrafts,setRootDrafts]=useState(initialRoots);
 function promoteRoot(root:string){
  setRootDrafts(old=>old.map(path=>path===root?primaryRoot:path));
  setPrimaryRoot(root);
 }
 const [newRoot,setNewRoot]=useState('');
 const rootPicker=useClientAction('folder-picker');
 const [rootPickId,setRootPickId]=useState<string>();
 const [namedPickIndex,setNamedPickIndex]=useState<number>();
 const [editingFolder,setEditingFolder]=useState<number>();
 const [editorBaseline,setEditorBaseline]=useState<NamedFolder|null>(null);
 const [folderPathInput,setFolderPathInput]=useState<string|null>(null);
 const namedRoots=[{id:'primary',root:project.root},...(project.additional_roots??[])];
 const namedWindows=/^(?:[a-z]:[\\/]|\\\\)/i.test(project.root);
 const folderPathProblem=editingFolder!==undefined&&folderPathInput!==null&&folderPathInput!==''&&!namedFolderBinding(folderPathInput,namedRoots,namedWindows)?'Выбери папку внутри уже разрешённого корня. Проверь полный путь и название папки.':'';
 function editNamedFolder(index:number|undefined,isNew=false){
  setEditingFolder(index);setFolderPathInput(null);
  setEditorBaseline(index===undefined||isNew?null:{...folders[index]});
 }
 function cancelNamedEdit(index:number){
  setFolders(old=>editorBaseline?old.map((f,i)=>i===index?editorBaseline:f):old.filter((_,i)=>i!==index));
  editNamedFolder(undefined);
 }
 function changeNamedPath(index:number,value:string){
  setFolderPathInput(value);
  if(!value){changeFolder(index,{root_id:null,path:''});return;}
  const binding=namedFolderBinding(value,namedRoots,namedWindows);
  if(binding)changeFolder(index,binding);
 }
 const rootLauncher=status.launcher;
 useEffect(()=>{
   if(!rootPickId||!rootLauncher)return;
   if(rootLauncher.folder?.id===rootPickId){
     const path=rootLauncher.folder.path;
     if(path!==null){
      if(namedPickIndex===undefined)setNewRoot(path);
      else changeNamedPath(namedPickIndex,path);
     }
     setRootPickId(undefined);setNamedPickIndex(undefined);
   }else if(!rootLauncher.pending){setRootPickId(undefined);setNamedPickIndex(undefined);}
 },[rootLauncher,rootPickId,namedPickIndex,project.root,project.additional_roots]);
 const rootPicking=rootPicker.pending||!!rootPickId;
 const pendingRoot=newRoot.trim();
 const rootPending=pendingRoot!=='';
 const windowsPaths=/^(?:[a-z]:[\\/]|\\\\)/i.test(project.root);
 const draftRoots=[primaryRoot,...rootDrafts];
 const duplicate=rootPending&&draftRoots.some(path=>rootPathKey(path,windowsPaths)===rootPathKey(pendingRoot,windowsPaths));
 const coveringRoot=rootPending?[...draftRoots,project.root,...initialRoots].find(path=>rootContains(path,pendingRoot,windowsPaths)):undefined;
 const replacedRoots=rootPending?draftRoots.filter(path=>rootContains(pendingRoot,path,windowsPaths)):[];
 const replacesPrimary=replacedRoots.includes(primaryRoot);
 const remainingRoots=rootDrafts.filter(path=>!replacedRoots.includes(path));
 const nextRoots=replacesPrimary?remainingRoots:[...remainingRoots,pendingRoot];
 const absoluteRoot=windowsPaths?/^(?:[a-z]:[\\/]|[\\/]{2}[^\\/]+[\\/]+[^\\/]+)/i.test(pendingRoot):pendingRoot.startsWith('/');
 const rootError=!rootPending?'':!absoluteRoot?'Укажи абсолютный путь к папке':duplicate?'Эта папка уже добавлена':coveringRoot?'Папка уже входит в '+coveringRoot:nextRoots.length>7?'Можно добавить не более 7 дополнительных папок':'';
 const rootsToSave=rootPending&&!rootError?nextRoots:rootDrafts;
 const primaryToSave=rootPending&&!rootError&&replacesPrimary?pendingRoot:primaryRoot;
 const primaryChanged=primaryToSave!==project.root;
 const rootsChanged=primaryChanged||JSON.stringify(initialRoots)!==JSON.stringify(rootsToSave);
 const consolidations=[primaryToSave,...rootsToSave].flatMap(parent=>{
  const children=[project.root,...initialRoots].filter(path=>rootContains(parent,path,windowsPaths));
  return children.length?[{parent,children}]:[];
 });
 // Optional inline save only stages a folder, allowing another path to be entered.
 // The main save also includes an uncommitted input without this extra step.
 function stageRoot(){
  if(!rootPending||rootError)return;
  setRootDrafts(rootsToSave);setPrimaryRoot(primaryToSave);setNewRoot('');
 }
 const originalMode=project.terminal_mode??(project.native_checks?'ask_user':'disabled');
 const [terminalMode,setTerminalMode]=useState<TerminalMode>(originalMode);
 const originalMutation=project.file_mutation??false;
 const [fileMutation,setFileMutation]=useState(originalMutation);
 const [longCommands,setLongCommands]=useState(project.terminal_long_commands??false);
 const [internet,setInternet]=useState(project.terminal_network??false);
 const confirmTerminalRoot=terminalMode!=='disabled'&&fileMutation&&!project.terminal_root_approved;
 const settingsChanged=rootsChanged||confirmTerminalRoot||internet!==(project.terminal_network??false)||longCommands!==(project.terminal_long_commands??false)||name.trim()!==project.name||terminalMode!==originalMode||fileMutation!==originalMutation;
 const [drafts,setDrafts]=useState<Record<string,string>>({});
 const [nodeTargets,setNodeTargets]=useState<Record<string,string>>({});
 const [parallelDraft,setParallelDraft]=useState<boolean>();
 const [strategyDraft,setStrategyDraft]=useState<OrchestrationStrategy>();
 const [accessDrafts,setAccessDrafts]=useState<Record<string,'none'|'chat'|'work'>>({});
 const [dismissImport,setDismissImport]=useState(false);
 const [saving,setSaving]=useState(false);
 const savingRef=useRef(false);
 const [saveError,setSaveError]=useState('');
 const prefs=project.imported_preferences;
 const busy=action.pending||saving;
 const parallel=parallelDraft??project.parallel_allowed??true;
 const strategy=strategyDraft??project.orchestration_strategy??'balanced';
 const parallelChanged=parallel!==(project.parallel_allowed??true);
 const strategyChanged=strategy!==(project.orchestration_strategy??'balanced');
 const unsettled=!!status.client_queue?.some(b=>b.client_project_id===project.id&&b.tasks.some(t=>['queued','running','attention','unknown'].includes(t.status)));
 const nodes=status.execution_nodes??[];
 const editable=project.enabled&&!project.issue;
 type AccessMode='none'|'chat'|'work';
 type Node=(typeof nodes)[number];
 function currentAccess(node:Node):AccessMode{
  const granted=node.kind==='computer'?!!project.worker_nodes?.includes(node.id):!!project.api_grants?.includes(node.id);
  return !granted?'none':node.kind==='webui'&&project.webui_work_grant!==node.id?'chat':'work';
 }
 function nodeLocked(node:Node){
  return node.kind==='computer'&&!!status.compute_nodes?.some(c=>c.node_id===node.id&&(c.pairing_busy||c.failed_cleanup));
 }
 function stageAccess(node:Node,mode:AccessMode){
  setAccessDrafts(old=>{
   const next={...old,[node.id]:mode};
   // Only one WebUI session can have Work access, as on the server.
   if(node.kind==='webui'&&mode==='work')for(const other of nodes){
    if(other.kind==='webui'&&other.id!==node.id&&(next[other.id]??currentAccess(other))==='work')next[other.id]='chat';
   }
   return next;
  });
 }
 const accessChanges=Object.entries(accessDrafts).filter(([id,mode])=>{
  const node=nodes.find(n=>n.id===id);
  return !node||mode!==currentAccess(node);
 });
 const dutiesChanges=Object.entries(drafts).filter(([id,value])=>value.trim()!==(project.node_duties?.[id]??''));
 const importChanged=!!prefs&&dismissImport;
 const hasChanges=foldersChanged||settingsChanged||parallelChanged||strategyChanged||accessChanges.length>0||dutiesChanges.length>0||importChanged;
 const dirty=rootPending||hasChanges||!!folderPathProblem;
 const invalidDuties=dutiesChanges.some(([,value])=>new TextEncoder().encode(value.trim()).length>8000||value.includes('\0'));
 const unavailableNode=[...accessChanges,...dutiesChanges].some(([id])=>{
  const node=nodes.find(n=>n.id===id);
  return !node||nodeLocked(node);
 });
 const folderError=folderPathProblem|| (foldersChanged&&(folders.some(f=>!f.name.trim()||!f.purpose.trim())||new Set(folders.map(f=>f.name.trim().toLowerCase())).size!==folders.length)?'Укажи уникальное название и назначение каждой папки':foldersChanged&&rootsChanged?'Сначала сохрани изменение разрешённых корней, затем настрой ссылки на папки':'');
 const blockedReason=folderError||rootError||(!name.trim()?'Укажи название проекта':invalidDuties?'Обязанности ноды: максимум 8000 байт, без нулевых символов':unavailableNode?'Изменённая нода сейчас недоступна':(parallelChanged||primaryChanged)&&unsettled?'Дождись завершения текущих задач для изменения основной папки или параллельной работы':'');
 async function save(){
  if(savingRef.current||busy||!editable||rootPicking||blockedReason||!hasChanges)return;
  savingRef.current=true;setSaving(true);setSaveError('');
  let completed=0;
  try{
   const warnings:string[]=[];
   if(settingsChanged){
    warnings.push('Изменение параметров проекта может остановить текущие рабочие сессии.');
    if(internet&&!project.terminal_network)warnings.push('Будет разрешён полный доступ к интернету, локальной сети и localhost, включая входящие подключения к запущенным серверам.');
    if(rootsChanged)warnings.push('Разрешённые ноды получат доступ к добавленным папкам с правами проекта. Папки, не входящие в новые корни, больше не будут доступны.');
    for(const {parent,children} of consolidations)warnings.push('Папка '+parent+' заменит: '+children.join(', ')+'. Доступ распространится на всё содержимое родительской папки. Файлы не удаляются.');
    if(primaryChanged)warnings.push('Основная рабочая папка изменится на '+primaryToSave+'. Относительные пути и команды без указанной папки будут отсчитываться от нового корня. Файлы не перемещаются.');
    if(confirmTerminalRoot)warnings.push('Терминалу будет разрешено создавать, изменять и удалять файлы в разрешённых папках. Системная песочница останется включённой.');
   }
   for(const [id,mode] of accessChanges){
    const node=nodes.find(n=>n.id===id)!;
    warnings.push(node.name+': '+(mode==='none'?'отозвать доступ и остановить текущие сессии. Уже отправленные данные не отзываются.':node.kind==='computer'?'разрешить работу с проектом.':mode==='chat'?'разрешить передачу текста диалога и инструкций на сервер Open WebUI; Work запрещён.':'разрешить отправку данных проекта, инструкций и скиллов внешнему сервису и защищённые изменения файлов через Work.'));
   }
   if(importChanged)warnings.push('Сохранённый шаблон импорта будет удалён. Уже применённые настройки и доступы останутся.');
   if(warnings.length&&!await confirmAction(warnings.join('\n\n')+'\n\nСохранить изменения?'))return;
   const projectId=project.id;
   const steps:{label:string;path:string;body:unknown;done?:()=>void}[]=[];
   function addAccess(id:string,mode:AccessMode){
    const node=nodes.find(n=>n.id===id)!;
    const pc=node.kind==='computer';
    steps.push({label:'Доступ: '+node.name,path:node.kind==='webui'?'/local/webui-project-mode':pc?'/local/worker-grant':'/local/api-project-grant',body:node.kind==='webui'?{client_project_id:projectId,node_id:id,mode}:pc?{client_project_id:projectId,node_id:id,enabled:mode!=='none'}:{client_project_id:projectId,api_id:id,enabled:mode!=='none'},done:()=>setAccessDrafts(old=>{const next={...old};delete next[id];return next;})});
   }
   // Revoke or narrow access before expanding project folders or granting access.
   const rank={none:0,chat:1,work:2};
   const reductions=accessChanges.filter(([id,mode])=>rank[mode]<rank[currentAccess(nodes.find(n=>n.id===id)!)]);
   const expansions=accessChanges.filter(([id,mode])=>rank[mode]>rank[currentAccess(nodes.find(n=>n.id===id)!)]);
   for(const [id,mode] of reductions)addAccess(id,mode);
   if(settingsChanged)steps.push({label:'Параметры проекта',path:'/local/project-settings',body:{client_project_id:projectId,name:name.trim(),native_checks:terminalMode!=='disabled',terminal_mode:terminalMode,file_mutation:fileMutation,confirm_terminal_root:confirmTerminalRoot,terminal_long_commands:longCommands,terminal_network:internet,...(rootsChanged?{additional_roots:rootsToSave}:{}),...(primaryChanged?{primary_root:primaryToSave}:{})},done:()=>{if(rootPending){setRootDrafts(rootsToSave);setPrimaryRoot(primaryToSave);setNewRoot('');}}});
   if(foldersChanged)steps.push({label:'Именованные папки',path:'/local/project-named-folders',body:{client_project_id:projectId,folders:folders.map(({name,purpose,path,root_id})=>({name:name.trim(),purpose:purpose.trim(),path:path.trim(),root_id}))}});
   if(parallelChanged)steps.push({label:'Параллельная работа',path:'/local/project-parallel',body:{client_project_id:projectId,enabled:parallel},done:()=>setParallelDraft(undefined)});
   if(strategyChanged)steps.push({label:'Стратегия оркестрации',path:'/local/project-orchestration',body:{client_project_id:projectId,strategy},done:()=>setStrategyDraft(undefined)});
   for(const [id,value] of dutiesChanges)steps.push({label:'Обязанности: '+nodes.find(n=>n.id===id)!.name,path:'/local/node-duties',body:{client_project_id:projectId,node_id:id,duties:value.trim()},done:()=>setDrafts(old=>{const next={...old};delete next[id];return next;})});
   for(const [id,mode] of expansions)addAccess(id,mode);
   if(importChanged)steps.push({label:'Удаление шаблона импорта',path:'/local/project-imported-preferences/dismiss',body:{client_project_id:projectId},done:()=>setDismissImport(false)});
   for(const step of steps){
    const result=await action.perform(step.path,step.body);
    if(!result.ok){
     setSaveError((completed?'Сохранено действий: '+completed+'. ':'')+'Не удалось сохранить: '+step.label+'. Остальные изменения не отправлены. Проверь ошибку и повтори сохранение.');
     return;
    }
    completed++;step.done?.();
   }
   onClose();
  }finally{savingRef.current=false;setSaving(false);}
 }
 const sections=[
  {id:'general',label:'Основное'},
  ...(editable?[{id:'permissions',label:'Разрешения'},{id:'execution',label:'Оркестрация'},{id:'nodes',label:'Ноды · '+nodes.length},...(prefs?[{id:'imported',label:'Импорт'}]:[])]:[])
 ] as {id:typeof section;label:string}[];
 const activeSection=sections.some(item=>item.id===section)?section:'general';
 function close(){if(!busy&&(!dirty||window.confirm('Закрыть без сохранения изменений?')))onClose();}
 return <Dialog title="Настройки проекта" busy={busy} onClose={close} className="client-project-settings">
  <div className="project-settings-identity">
   <span className="project-settings-icon" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round"><path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v10H3z"/><path d="M3 11h18"/></svg></span>
   <div><strong>{project.name}</strong><span>{primaryRoot}</span></div>
  </div>
  <nav className="project-settings-nav" aria-label="Разделы настроек проекта">
   {sections.map(item=><button key={item.id} type="button" className="unload" aria-pressed={activeSection===item.id} onClick={()=>setSection(item.id)}>{item.label}</button>)}
  </nav>
  <div className="project-settings-scroll" key={activeSection}>
  <section className="project-settings-page" hidden={activeSection!=='general'}>
   <div className="project-settings-heading"><h3>Основное</h3><p className="secondary">Название и папки, доступные агентам.</p></div>
   <label className="project-settings-field">Название проекта<input type="text" className="project-settings-input" value={name} disabled={!editable||busy} maxLength={120} onChange={e=>setName(e.target.value)}/></label>
   <div className="project-settings-card"><div className="project-settings-card-title"><strong>Основная папка</strong>{primaryChanged&&<span className="secondary">Не сохранено</span>}</div><code className="client-code">{primaryToSave}</code><p className="secondary">Рабочая директория по умолчанию для команд и относительных путей.</p></div>
   <div className="project-settings-card">
   <div className="project-settings-card-title"><strong>Дополнительные папки</strong><span className="secondary">{rootsToSave.length} / 7</span></div>
   {!rootDrafts.length&&!rootPending&&<p className="secondary">Дополнительных папок пока нет.</p>}
   {rootDrafts.map((root,i)=><div className="client-item" key={root}><code className="client-code">{root}</code>{editable&&<div className="project-settings-root-actions"><button type="button" className="unload" disabled={busy||rootPicking||unsettled||foldersChanged||!!folderPathProblem} onClick={()=>promoteRoot(root)}>Сделать основной</button><button type="button" className="unload" disabled={busy||rootPicking||foldersChanged||!!folderPathProblem} onClick={()=>setRootDrafts(rootDrafts.filter((_,index)=>index!==i))}>Убрать доступ</button></div>}</div>)}
   {unsettled&&rootDrafts.length>0&&<p className="secondary">Сменить основную папку можно после завершения или отмены текущих заданий.</p>}
   {editable&&<div className="project-settings-field">
     <label htmlFor="project-settings-folder">Папка на этом устройстве</label>
     <div className="project-settings-folder-input">
      <input id="project-settings-folder" type="text" className="project-settings-input" value={newRoot} disabled={busy||rootPicking||foldersChanged||!!folderPathProblem} onChange={e=>setNewRoot(e.target.value)} placeholder="Абсолютный путь" aria-invalid={!!rootError} onKeyDown={e=>{if(e.key==='Enter'&&rootPending&&!busy&&!rootPicking&&!rootError){e.preventDefault();stageRoot();}}}/>
      {(rootPending||rootLauncher?.available)&&<button type="button" className="unload" disabled={busy||rootPicking||foldersChanged||!!folderPathProblem||(rootPending?!!rootError:!!rootLauncher?.pending)} onClick={async()=>{if(rootPending){stageRoot();return;}const result=await rootPicker.perform<{id:string}>('/local/launcher',{action:'pick_folder'});if(result.ok)setRootPickId(result.data.id);}}>{rootPicking?'Выбери папку…':rootPending?'Сохранить':'Выбрать папку'}</button>}
     </div>
     {rootError?<p className="settings-feedback" data-error="true" role="alert">{rootError}</p>:rootPending&&<p className="secondary">Путь будет добавлен при сохранении настроек проекта.</p>}
     {!rootError&&replacedRoots.length>0&&<div className="project-settings-card" role="status"><strong>Родительская папка заменит {replacedRoots.length===1?'дочернюю папку':'дочерние папки'}</strong>{replacedRoots.map(path=><code className="client-code" key={path}>{path}</code>)}<p className="secondary">Доступ расширится на всю родительскую папку. {replacesPrimary?'Она станет основной. ':''}Файлы не удаляются.</p></div>}
   </div>}
   {!rootPending&&consolidations.map(({parent,children})=><p className="secondary" role="status" key={parent}>{parent} заменит {children.join(', ')}. Доступ расширится на всю родительскую папку.</p>)}
   {rootPicker.error&&<p className="settings-feedback" data-error="true">{rootPicker.error}</p>}
   {(foldersChanged||folderPathProblem)&&<p className="secondary">Сохрани или отмени правки именованных папок перед изменением доступа к папкам проекта.</p>}
    <p className="secondary">До 8 непересекающихся папок вместе с основной. Права проекта действуют во всех этих папках и их подпапках. Удаление доступа не удаляет файлы.</p>
   </div>
   <div className="project-settings-card">
     <div className="project-settings-card-title"><strong>Именованные папки <span className="secondary">· {folders.length}/16</span></strong>
      {editable&&<button type="button" className="unload" disabled={busy||rootPicking||rootPending||rootsChanged||!!folderPathProblem||folders.length>=16} onClick={()=>{setFolders(old=>[...old,{name:'',purpose:'',path:'',root_id:null}]);editNamedFolder(folders.length,true);}}>＋ Добавить</button>}
     </div>
     <p className="secondary">Быстрые ссылки для агентов и экспорта. Выбирай существующие папки проекта — доступ к файлам не расширяется.</p>
     {rootsChanged&&<p className="secondary" role="status">Изменения разрешённых папок необходимо сохранить отдельно, перед изменением ссылок.</p>}
     {!folders.length&&<div className="project-settings-empty"><strong>Нет именованных папок</strong><p className="secondary">Добавь, например, папку с референсами или готовыми ассетами.</p></div>}
     {folders.map((f,i)=>{
      const expanded=editingFolder===i;
      const fullPath=namedFolderDisplay(f,namedRoots,namedWindows);
      const locked=busy||rootPicking||rootPending||rootsChanged;
      return <div className="client-item" key={i}>
       <div className="client-item-title">
        <strong>{f.name.trim()||'Новая папка'}</strong>
        <div className="project-settings-root-actions">
         {!f.root_id&&<span className="secondary">Не назначена</span>}
         {editable&&<button type="button" className="unload" aria-expanded={expanded} disabled={locked||!!folderPathProblem} onClick={()=>editNamedFolder(expanded?undefined:i)}>{expanded?'Свернуть':'Изменить'}</button>}
        </div>
       </div>
       {!expanded&&<>
        {f.purpose&&<span className="secondary">{f.purpose}</span>}
        {fullPath?<code className="client-code">{fullPath}</code>:f.path&&<code className="client-code">{f.path}</code>}
       </>}
       {expanded&&<div className="react-editor-body">
        <label className="project-settings-field">Название<input value={f.name} maxLength={120} disabled={locked} onChange={e=>changeFolder(i,{name:e.target.value})} placeholder="Референсы"/></label>
        <label className="project-settings-field">Для чего нужна<input value={f.purpose} maxLength={512} disabled={locked} onChange={e=>changeFolder(i,{purpose:e.target.value})} placeholder="Образцы стиля игры"/></label>
        <div className="project-settings-field">
         <label htmlFor={'named-folder-path-'+i}>Папка на этом устройстве</label>
         <div className="project-settings-folder-input">
          <input id={'named-folder-path-'+i} value={folderPathInput??fullPath} disabled={locked} aria-invalid={!!folderPathProblem} placeholder="Абсолютный путь" onChange={e=>changeNamedPath(i,e.target.value)}/>
          {rootLauncher?.available&&<button type="button" className="unload" disabled={locked||!!rootLauncher.pending} onClick={async()=>{const result=await rootPicker.perform<{id:string}>('/local/launcher',{action:'pick_folder'});if(result.ok){setNamedPickIndex(i);setRootPickId(result.data.id);}}}>{rootPicking?'Выбери папку…':'Выбрать папку…'}</button>}
         </div>
         {folderPathProblem?<p className="settings-feedback" data-error="true" role="alert">{folderPathProblem}</p>:!f.root_id?<p className="secondary">Без назначенной папки ссылка не передаётся агентам.{f.path?' Прежний относительный путь: '+f.path:''}</p>:<p className="secondary">Внутри разрешённой папки проекта. Существование проверяется при сохранении.</p>}
         {rootPicker.error&&<p className="settings-feedback" data-error="true">{rootPicker.error}</p>}
        </div>
        <div className="project-settings-root-actions">
         <button type="button" className="unload" disabled={locked} onClick={()=>{setFolders(old=>old.filter((_,n)=>n!==i));editNamedFolder(undefined);}}>Удалить ссылку</button>
         <button type="button" className="unload" disabled={busy||rootPicking} onClick={()=>cancelNamedEdit(i)}>Отменить правки</button>
         <button type="button" className="unload" disabled={locked||!!folderPathProblem} onClick={()=>editNamedFolder(undefined)}>Готово</button>
        </div>
       </div>}
      </div>;
     })}
    </div>
    {project.issue&&<p className="settings-feedback" data-error="true">{project.issue}</p>}
  </section>
  {editable&&<>
   {prefs&&<section className="project-settings-page" hidden={activeSection!=='imported'}>
    <div className="project-settings-heading"><h3>Перенесённые настройки</h3><p className="secondary">Проверь параметры перед применением.</p></div>
    <div className="react-editor-body">
     <p className="secondary">Это сохранённый шаблон, а не действующие разрешения. Подставь нужные параметры, проверь их и сохрани обычным способом. Старые ограниченные сетевые разрешения не превращаются в полный доступ автоматически. Пока шаблон не удалён, при повторном экспорте будут сохранены его исходные параметры.</p>
     <p className="secondary">Терминал: {({disabled:'Нельзя',ask_user:'Спрашивать пользователя',ask_orchestrator:'Спрашивать оркестратора',sandbox:'Всегда разрешать'})[prefs.terminal_mode]}. Изменение файлов: {((prefs.file_mutation??true)&&(prefs.file_write??true)&&(prefs.file_delete??true))?'да':'нет'}. Сеть: {prefs.terminal_network?'да':'нет'}.</p>
     <button type="button" className="unload" disabled={busy||dismissImport} onClick={()=>{
      const mode=status.native_checks_available?prefs.terminal_mode:'disabled';
      setTerminalMode(mode);setFileMutation(((prefs.file_mutation??true)&&(prefs.file_write??true)&&(prefs.file_delete??true)));
      setLongCommands(mode!=='disabled'&&prefs.terminal_long_commands);
      setInternet(mode!=='disabled'&&!!status.terminal_network_available&&!!prefs.terminal_network);
     }}>Подставить параметры файлов и терминала</button>
     {prefs.nodes.map(source=>{
      const kind=source.source_id.startsWith('pc:')?'computer':source.source_id.startsWith('webui:')?'webui':'api';
      const choices=nodes.filter(n=>n.kind===kind);
      const target=choices.find(n=>n.id===nodeTargets[source.source_id]);
      const access=source.granted?(kind==='webui'?(source.webui_work?'Chat + Work':'Chat'):'Разрешено'):'Запрещено';
      return <div key={source.source_id} className="react-editor-body">
       <strong>{source.name??source.source_id}</strong><span className="secondary">Прежний доступ: {access}</span>
       {source.duties&&<p style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{source.duties}</p>}
       <label>Нода на этом Client<select disabled={busy} value={target?.id??''} onChange={e=>setNodeTargets(old=>({...old,[source.source_id]:e.target.value}))}><option value="">Не переносить / выбрать позже</option>{choices.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select></label>
       <button className="unload" type="button" disabled={busy||!target||!source.duties} onClick={()=>{if(target)setDrafts(old=>({...old,[target.id]:source.duties}));}}>Подставить обязанности ноды</button>
       {target&&source.granted&&<button type="button" className="unload" disabled={busy||dismissImport||nodeLocked(target)} onClick={()=>stageAccess(target,kind==='webui'&&!source.webui_work?'chat':'work')}>Перенести доступ в черновик</button>}
      </div>;
     })}
     <Switch label="Удалить шаблон после сохранения" checked={dismissImport} disabled={busy} onChange={setDismissImport} help="Уже применённые настройки и доступы останутся."/>
    </div>
   </section>}
   <section className="project-settings-page" hidden={activeSection!=='permissions'}>
   <div className="project-settings-heading"><h3>Разрешения</h3><p className="secondary">Управляй доступом агентов к файлам, терминалу и сети.</p></div>
   <div className="project-settings-card">
   <strong>Файлы проекта</strong>
   <Switch label="Изменение файлов проекта" checked={fileMutation} disabled={busy} onChange={setFileMutation}/>
   <p className="secondary">Создание, изменение и удаление файлов в разрешённых папках. При выключении — только чтение. Review всегда только для чтения; MCP имеет отдельные права.</p>
   </div>
   <div className="project-settings-card">
   <fieldset className="project-settings-terminal">
    <legend>Доступ к терминалу</legend>
    <div className="project-settings-modes">
     {([
      ['disabled','Запрещено','Не запускать команды'],
      ['ask_user','Спрашивать пользователя','Подтверждать каждый запуск'],
      ['ask_orchestrator','Спрашивать оркестратора','Решение принимает оркестратор'],
      ['sandbox','Всегда разрешать','Без подтверждения в песочнице']
     ] as [TerminalMode,string,string][]).map(([mode,label,description])=><label key={mode} className="project-settings-mode" data-selected={terminalMode===mode}>
      <input type="radio" name="project-terminal-mode" value={mode} checked={terminalMode===mode} disabled={busy||(mode!=='disabled'&&!status.native_checks_available)} onChange={()=>setTerminalMode(mode)}/>
      <span><strong>{label}</strong><small>{description}</small></span>
     </label>)}
    </div>
   </fieldset>
   <p className="secondary">Песочница и файловые права действуют во всех разрешённых режимах. Интерактивный ввод требует явного разрешения.</p>
   {!status.native_checks_available&&<p className="secondary">Терминал недоступен: системная песочница не поддерживается.</p>}
   <Switch label="Длительные команды (до 1 часа)" checked={longCommands} disabled={busy||terminalMode==='disabled'} onChange={setLongCommands} help="По умолчанию команда работает до 5 минут. Допускает продолжительные сборки и проверки, но не снимает песочницу. При завершении или отмене задачи процессы останавливаются. Review — до 5 минут."/>
   <Switch label="Доступ в интернет" checked={internet} disabled={busy||terminalMode==='disabled'||(!status.terminal_network_available&&!internet)} onChange={setInternet} help="Интернет, локальная сеть, localhost и запуск серверов. Действует на все команды в рамках выбранного режима терминала. Не меняет файловые права. Включай только для доверенных проектов."/>
   </div>
   {confirmTerminalRoot&&<p className="secondary">Этот проект был зарегистрирован до расширения терминала. Однократно подтверди доступ к уже выбранной папке, чтобы команды могли создавать, изменять и удалять файлы внутри неё.</p>}
   </section>
   <section className="project-settings-page" hidden={activeSection!=='execution'}>
   <div className="project-settings-heading"><h3>Оркестрация</h3><p className="secondary">Как оркестратор распределяет задачи между нодами.</p></div>
   <div className="project-settings-card">
   <Switch label="Параллельная работа нод" checked={parallel} disabled={busy||unsettled} onChange={setParallelDraft} help="Независимые ветки могут выполняться одновременно на разных нодах."/>
   <label>Стратегия оркестрации<select value={strategy} disabled={busy} onChange={e=>setStrategyDraft(e.target.value as OrchestrationStrategy)}><option value="speed">Скорость</option><option value="balanced">Сбалансированная</option><option value="local_first">Приоритет Compute</option></select></label>
   <p className="secondary">{strategy==='speed'?'Минимум времени до готового результата. Только полезные параллельные ветки.':strategy==='local_first'?'Предпочитать подходящие локальные модели; внешние ноды — для сложных задач и полезного параллелизма.':'Распределять самостоятельные компоненты по сильным сторонам нод без лишних чатов и задержек.'} Настройка относится к новым планам оркестратора и не меняет права нод.</p>
   </div>
   </section>
   <section className="project-settings-page" hidden={activeSection!=='nodes'}>
   <div className="project-settings-heading"><h3>Ноды проекта</h3><p className="secondary">Разрешения и обязанности применяются после сохранения. Обязанности — рекомендация оркестратору, а не ограничение.</p></div>
   {!nodes.length&&<div className="project-settings-empty"><strong>Нет подключённых нод</strong><p className="secondary">Подключи ноду, чтобы назначить ей доступ и обязанности.</p></div>}
   {nodes.map(node=>{
    const pc=node.kind==='computer',webui=node.kind==='webui';
    const webMode=accessDrafts[node.id]??currentAccess(node),granted=webMode!=='none';
    const value=drafts[node.id]??project.node_duties?.[node.id]??'';
    const valid=new TextEncoder().encode(value.trim()).length<=8000&&!value.includes('\0');
    const locked=busy||nodeLocked(node);
    return <section className="client-project-node" key={node.id}>
     <div className="client-item-title"><div className="project-settings-node-name"><strong>{node.name}</strong><span className="secondary">{pc?'Compute':webui?'Open WebUI':'API'}</span></div><span className="project-settings-node-status" data-ready={node.status==='ready'}>{node.status==='ready'?'Подключена':'Не готова'}</span></div>
     {webui?<label>Доступ<select value={webMode} disabled={locked} onChange={e=>stageAccess(node,e.target.value as AccessMode)}><option value="none">Запрещено</option><option value="chat">Chat</option><option value="work">Chat + Work</option></select></label>:<Switch label={pc?'Доступ к проекту':'Передача данных и Work'} checked={granted} disabled={locked} onChange={enabled=>stageAccess(node,enabled?'work':'none')}/>}
     <label>Обязанности для оркестратора<textarea rows={2} placeholder="Без специализации" value={value} disabled={locked} onChange={e=>setDrafts(old=>({...old,[node.id]:e.target.value}))}/></label>
     {!valid&&<span className="secondary">Максимум 8000 байт, без нулевых символов</span>}
    </section>;
   })}
   </section>
  </>}
  </div>
  <footer className="project-settings-footer">
   {(saveError||action.error)&&<p className="settings-feedback" data-error="true" role="alert">{[saveError,action.error].filter(Boolean).join(' ')}</p>}
   <div className="project-settings-footer-row">
    <span className="secondary" role="status">{saving?'Сохранение…':blockedReason|| (dirty?'Есть несохранённые изменения':'Все изменения сохранены')}</span>
    <div className="react-composer-actions">
     {project.enabled&&project.issue&&<button className="unload" disabled={busy} onClick={()=>void action.perform('/local/projects',{root:project.root,native_checks:project.native_checks})}>Проверить папку</button>}
     <button className="unload" disabled={busy} onClick={close}>{dirty?'Отмена':'Закрыть'}</button>
     {editable&&<button type="button" disabled={busy||rootPicking||!!blockedReason||!hasChanges} onClick={()=>void save()}>{saving?'Сохранение…':'Сохранить изменения'}</button>}
    </div>
   </div>
  </footer>
 </Dialog>;
}
function visibleCommand(value:string){return value.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu,char=>char==='\n'?char:'\\u{'+char.codePointAt(0)!.toString(16)+'}');}
function useApprovalDecision(status?:Status){
  const query=useStatus();
  const action=useClientAction('approval');
  const [checking,setChecking]=useState(false);
  const [notice,setNotice]=useState('');
  const disabled=!status||action.pending||checking;
  async function decide(kind:'project'|'command',request:ProjectApproval|CommandApproval,allow:boolean,stop=false){
    if(disabled)return;setChecking(true);setNotice('');
    try{
      const latest=await query.refetch();
      const state=currentStatus(latest as ReturnType<typeof useStatus>);
      const current=(kind==='project'?state?.project_approvals:state?.approvals)?.find(item=>item.id===request.id);
      if(!current||JSON.stringify(current)!==JSON.stringify(request)){setNotice('Запрос изменился. Проверь актуальные данные.');return;}
      const id=encodeURIComponent(request.id);
      if(kind==='project')await action.perform('/local/project-approvals/'+id,{allow});
      else await action.perform('/local/approvals/'+id+(stop?'/stop':''),stop?{}:allow?'allow':'deny');
    }finally{setChecking(false);}
  }
  return {disabled,decide,notice,error:action.error};
}
export function PipelineTerminalApprovals({status,requests}:{status?:Status;requests:CommandApproval[]}){
 const {disabled,decide,notice,error}=useApprovalDecision(status);
 if(!requests.length)return null;
 return <div className="generation-fields">
  {requests.map(request=><div key={request.id} className="generation-details">
   <strong>{request.approval_stage==='orchestrator'?'Ожидает решения оркестратора':'Разрешить команду?'}</strong>
   <small className="secondary">Client · офлайн · временная папка артефактов, без записи в проект</small>
   <pre className="react-message-text">{visibleCommand(request.command)}</pre>
   <div className="generation-actions"><button type="button" className="unload" disabled={disabled} onClick={()=>void decide('command',request,false)}>Отклонить</button><button type="button" disabled={disabled} onClick={()=>void decide('command',request,true)}>{request.approval_stage==='orchestrator'?'Разрешить вручную':'Разрешить'}</button></div>
  </div>)}
  {(notice||error)&&<p className="settings-feedback" data-error="true">{notice||error}</p>}
 </div>;
}
export function McpChatApprovals({status,requests}:{status?:Status;requests:CommandApproval[]}){
 const {disabled,decide,notice,error}=useApprovalDecision(status);
 if(!requests.length)return null;
 return <div className="client-chat-mcp-approvals react-editor-body">
  {requests.map(request=>{
   let heading='Вызов MCP';
   try{const parsed=JSON.parse(request.command);if(typeof parsed.server==='string'&&typeof parsed.tool==='string')heading='MCP · '+visibleCommand(parsed.server)+' · '+visibleCommand(parsed.tool);}catch{/* Show exact invocation below. */}
   return <div key={request.id} className="client-item react-editor-body client-chat-mcp-approval">
    <strong>{heading}</strong>
    <span className="secondary">{request.running?'Выполняется':request.approval_stage==='orchestrator'?'Ожидает решения оркестратора':'Требуется подтверждение'}</span>
    <details><summary>Параметры вызова</summary><pre className="react-message-text">{visibleCommand(request.command)}</pre></details>
    <p className="secondary">Инструмент может менять данные вне песочницы проекта. Аргументы передаются MCP-серверу, результат — модели. Остановка не отменяет выполненные действия.</p>
    <div className="react-composer-actions">{request.running?<button disabled={disabled||request.stopping} onClick={()=>void decide('command',request,false,true)}>Остановить</button>:<><button className="unload" disabled={disabled} onClick={()=>void decide('command',request,false)}>Отклонить</button><button disabled={disabled} onClick={()=>void decide('command',request,true)}>{request.approval_stage==='orchestrator'?'Разрешить вручную':'Разрешить'}</button></>}</div>
   </div>;
  })}
  {(notice||error)&&<p className="settings-feedback" data-error="true" role="alert">{notice||error}</p>}
 </div>;
}
export function ClientApprovals({status,visible,compact=false}:{status?:Status;visible:boolean;compact?:boolean}){
  const {disabled,decide,notice,error}=useApprovalDecision(status);
  if(!visible)return null;
  return <section className="panel"><header className="panel-header"><h2>{compact?'Разрешения':'Подтверждения на ноутбуке'}</h2><span className="secondary">{status?(status.project_approvals.length+status.approvals.filter(a=>!a.running).length)+' ожидают':'—'}</span></header><div className="panel-body react-editor-body">
    {!!status?.project_approvals.length&&<strong>Доступ к проектам</strong>}
    {status?.project_approvals.map(request=><div key={request.id} className="client-item"><strong>{request.name||'Новый проект'}</strong><code>{request.root}</code><p className="secondary">Доступ только к этой папке. Новый проект разрешает настроенные ноды, включая внешние API и Open WebUI. При наличии песочницы терминал может изменять файлы только в этой папке, каждый запуск изначально требует подтверждения.</p><div className="react-composer-actions"><button disabled={disabled} onClick={()=>void decide('project',request,true)}>Разрешить</button><button className="unload" disabled={disabled} onClick={()=>void decide('project',request,false)}>Отклонить</button></div></div>)}
    {!!status?.approvals.length&&<strong>Команды и вызовы MCP на этом устройстве</strong>}
    {status?.approvals.map(request=><div key={request.id} className="client-item"><strong>{request.backend==='mcp'?'MCP · ':''}{request.running?'Выполняется':request.approval_stage==='orchestrator'?'Ожидает решения оркестратора':'Требуется подтверждение пользователя'}</strong><code>{request.workspace}</code>{request.additional_project_roots?.map(root=><code key={root}>{root}</code>)}{request.backend==='mcp'&&<p className="secondary">Внешний инструмент может менять данные вне песочницы проекта. Аргументы передаются серверу, результат — выбранной модели. Остановка не отменяет уже выполненные действия.</p>}{request.backend!=='mcp'&&request.timeout_secs!=null&&<p className="secondary">Терминал · {[request.network_access?'сеть (интернет, LAN, localhost)':request.internet?'интернет (прежний ограниченный режим)':null,request.lan?'LAN '+request.lan:null,request.isolated_network?'изолированная сеть':null].filter(Boolean).join(' + ')||'офлайн'} · {request.workspace_writable?'запись и удаление во всех разрешённых папках проекта':'только чтение проекта'} · до {request.timeout_secs} сек.{request.stdin_allowed?' · Разрешение также даёт модели возможность отправлять произвольный stdin этому процессу.':' · Без интерактивного ввода.'}</p>}{request.network_access&&<p className="settings-feedback">Команда получит полный сетевой доступ, сможет обращаться к локальным сервисам, передавать данные и принимать подключения. Файловые права не расширяются.</p>}{request.internet&&!request.network_access&&<p className="settings-feedback">Команда использует прежнее ограниченное сетевое разрешение.</p>}{request.lan&&<p className="settings-feedback">Команда сможет обмениваться данными проекта с {request.lan}. Разрешай только доверенное устройство и сервис; порт не подтверждает личность сервера.</p>}{request.publication&&<p className="settings-feedback">Публикация TCP-порта {request.publication.port} на {request.publication.address} (свободный внешний порт). {request.publication.address==='127.0.0.1'?'Только на этом Client.':'Доступно другим устройствам, которые могут подключиться к этому интерфейсу; отдельной авторизации нет.'} Разрешай только доверенное приложение. Порт закроется вместе с командой.</p>}<pre className="react-message-text">{visibleCommand(request.command)}</pre><div className="react-composer-actions">{request.running?<button disabled={disabled||request.stopping} onClick={()=>void decide('command',request,false,true)}>Остановить</button>:<><button disabled={disabled} onClick={()=>void decide('command',request,true)}>{request.approval_stage==='orchestrator'?'Разрешить вручную':'Разрешить'}</button><button className="unload" disabled={disabled} onClick={()=>void decide('command',request,false)}>Отклонить</button></>}</div></div>)}
    {status?.approval_error&&<p className="settings-feedback" data-error="true">{status.approval_error}</p>}
    {(notice||error)&&<p className="settings-feedback" data-error="true">{notice||error}</p>}
  </div></section>;
}
