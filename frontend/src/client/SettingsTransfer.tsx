import {useEffect,useRef,useState} from 'react';
import {Dialog} from '../components/Dialog';
import {clientRequest,clientOwnerWritable} from './api';
import {clientQueries,useClientAction} from './state';
import type {Status,PortableProjectPreferences} from './types';
import {exportPortableUi,importPortableUi,parsePortableUi,exportPortableTreeUi,importPortableTreeUi,parsePortableTreeUi,type PortableUi,type PortableTreeUi,type ProjectMapping,type HistoryMapping} from './portable-ui';
import {archiveCryptoAvailable,archiveLimit,encryptedArchiveLimit,isEncryptedArchive,openArchive,sealArchive,validArchivePassword} from './portable-archive-crypto';

type ProjectTemplate={named_folders?:{name:string;purpose:string;path:string;root_index:number|null}[];id:string;name:string;root:string;additional_roots:string[];archived:boolean;parallel_allowed:boolean;orchestration_strategy:string;preferences?:PortableProjectPreferences|null};
type Archive={format:string;version:number;agents:unknown|null;skills:unknown|null;mcp:unknown|null;projects:ProjectTemplate[];history?:Record<string,unknown>;connections?:unknown;secrets?:unknown;ui?:PortableUi;tree_ui?:PortableTreeUi};
type Section='agents'|'skills'|'mcp'|'connections'|'ui';
type Result={section:string;ok:boolean;count?:number;error?:string;source_id?:string;project_id?:string;project_mappings?:ProjectMapping[];group_ids?:string[];retryable?:boolean};
const names:Record<string,string>={agents:'Агенты, AGENTS.md и Code Mode',skills:'Пользовательские скиллы',mcp:'MCP-серверы',projects:'Проекты',history:'История проекта',connections:'API-провайдеры и подключения',connection_hints:'Адреса Compute и Open WebUI',connection_vision:'Настройки моделей API',ui:'Настройки интерфейса'};
const sections:Section[]=['agents','skills','mcp','connections','ui'];
const limit=archiveLimit;
function parseArchive(text:string):Archive{
 let a:Archive;
 try{a=JSON.parse(text) as Archive;}catch{throw new Error('Некорректный JSON архива Lyra Client.');}
 if(!a||a.format!=='lyra-client-settings'||![1,2,3,4,5].includes(a.version)||!Array.isArray(a.projects)||a.projects.length>64)throw new Error('Неподдерживаемый архив Lyra Client.');
 if(a.history!=null&&(typeof a.history!=='object'||Array.isArray(a.history)||Object.keys(a.history).length>64))throw new Error('Некорректная история проектов.');
 if(a.ui!==undefined)a.ui=parsePortableUi(a.ui);
 if(a.tree_ui!==undefined)a.tree_ui=parsePortableTreeUi(a.tree_ui);
 const ids=new Set<string>();
 for(const p of a.projects){
  if(!p||typeof p.id!=='string'||ids.has(p.id)||typeof p.name!=='string'||typeof p.root!=='string'||!Array.isArray(p.additional_roots)||p.additional_roots.length>7||p.additional_roots.some(r=>typeof r!=='string'))throw new Error('Некорректный список проектов.');
  ids.add(p.id);
 }
 return a;
}
export function SettingsTransfer({status}:{status?:Status}){
 const [mode,setMode]=useState<'export'|'import'|'unlock'>();
 const [archive,setArchive]=useState<Archive>();
 const [lockedFile,setLockedFile]=useState<File>();
 const [encryptAll,setEncryptAll]=useState(false),[openedEncrypted,setOpenedEncrypted]=useState(false);
 const cryptoAvailable=archiveCryptoAvailable();
 const [selection,setSelection]=useState<Record<Section,boolean>>({agents:true,skills:true,mcp:true,connections:true,ui:true});
 const [projects,setProjects]=useState<string[]>([]);
 const [history,setHistory]=useState(true);
 const [keepPreferences,setKeepPreferences]=useState(true);
 const [includeSecrets,setIncludeSecrets]=useState(false),[password,setPassword]=useState(''),[repeatPassword,setRepeatPassword]=useState('');
 const [reloadUi,setReloadUi]=useState(false);
 const [restoredProjects,setRestoredProjects]=useState<ProjectMapping[]>([]),[restoredHistories,setRestoredHistories]=useState<HistoryMapping[]>([]);
 function clearPassword(){setPassword('');setRepeatPassword('');setIncludeSecrets(false);}
 function closeTransfer(){setRestoredProjects([]);setRestoredHistories([]);clearPassword();setLockedFile(undefined);setArchive(undefined);setMode(undefined);setError('');}
 const [projectNames,setProjectNames]=useState<Record<string,string>>({});
 const [paths,setPaths]=useState<Record<string,string[]>>({});
 const [busy,setBusy]=useState(false),[error,setError]=useState(''),[results,setResults]=useState<Result[]>([]);
 const [pick,setPick]=useState<{id:string;project:string;index:number}>();
 const picker=useClientAction('folder-picker');
 const launcher=status?.launcher;
 const input=useRef<HTMLInputElement>(null);
 const importing=mode==='import';
 const available=importing?(archive?.projects??[]).filter(p=>!restoredProjects.some(r=>r.source_id===p.id)):status?.projects??[];
 useEffect(()=>{
  if(!pick||!launcher)return;
  if(launcher.folder?.id===pick.id){
   const path=launcher.folder.path;
   if(path!==null)setPaths(old=>({...old,[pick.project]:old[pick.project].map((v,i)=>i===pick.index?path:v)}));
   setPick(undefined);
  }else if(!launcher.pending)setPick(undefined);
 },[launcher,pick]);
 function startExport(){
  clearPassword();setLockedFile(undefined);setEncryptAll(cryptoAvailable);setOpenedEncrypted(false);setReloadUi(false);setError('');setResults([]);setArchive(undefined);setProjects((status?.projects??[]).map(p=>p.id));setSelection({agents:true,skills:true,mcp:true,connections:true,ui:true});setHistory(true);setMode('export');
 }
 function prepareImport(a:Archive){
  setRestoredProjects([]);setRestoredHistories([]);setArchive(a);setProjects(a.projects.map(p=>p.id));setKeepPreferences(true);
  setIncludeSecrets(a.secrets!=null&&(a.connections!=null||a.mcp!=null));
  setHistory(Object.keys(a.history??{}).length>0);setProjectNames(Object.fromEntries(a.projects.map(p=>[p.id,p.name])));
  setSelection({agents:a.agents!=null,skills:a.skills!=null,mcp:a.mcp!=null,connections:a.connections!=null,ui:a.ui!==undefined||a.tree_ui!==undefined});
  setPaths(Object.fromEntries(a.projects.map(p=>[p.id,Array.from({length:1+p.additional_roots.length},()=> '')])));
  setMode('import');
 }
 async function load(file:File){
  clearPassword();setLockedFile(undefined);setArchive(undefined);setOpenedEncrypted(false);setReloadUi(false);setError('');setResults([]);setBusy(true);
  try{
   if(file.size>encryptedArchiveLimit)throw new Error('Архив превышает допустимый размер 96 МиБ.');
   if(isEncryptedArchive(await file.slice(0,8).arrayBuffer())){
    if(!cryptoAvailable)throw new Error('Для открытия зашифрованного архива используй localhost или HTTPS.');
    setLockedFile(file);setMode('unlock');return;
   }
   if(file.size>limit)throw new Error('Архив превышает 96 МиБ.');
   prepareImport(parseArchive(await file.text()));
  }catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}
 }
 async function unlock(){
  if(!lockedFile||!validArchivePassword(password)||busy)return;
  setBusy(true);setError('');
  let plain:ArrayBuffer|undefined;
  try{
   plain=await openArchive(await lockedFile.arrayBuffer(),password);
   const a=parseArchive(new TextDecoder('utf-8',{fatal:true}).decode(plain));
   prepareImport(a);setOpenedEncrypted(true);setLockedFile(undefined);
   // New exports use one passphrase for the outer and inner layers.
   // Legacy/externally wrapped archives may still require another inner password.
   if(a.secrets==null)setPassword('');
  }catch(e){setPassword('');setError(e instanceof Error?e.message:String(e));}
  finally{if(plain)new Uint8Array(plain).fill(0);setBusy(false);}
 }
 async function run(){
  setBusy(true);setError('');
  if(mode==='export')setResults([]);
  const {ui,...serverSelection}=selection;
  const secretPassword=includeSecrets&&(selection.mcp||selection.connections)?password:undefined;
  try{
   if(mode==='export'){
    const a=await clientRequest<Archive>('/local/settings-transfer/export',{...serverSelection,project_ids:projects,history,password:secretPassword});
    if(ui){a.ui=exportPortableUi(localStorage);a.tree_ui=exportPortableTreeUi(localStorage,a.projects.map(p=>p.id),history);}
    let blob=new Blob([JSON.stringify(a)],{type:'application/json'});
    if(blob.size>limit)throw new Error('Архив превышает 96 МиБ.');
    if(encryptAll){const plain=await blob.arrayBuffer();try{blob=await sealArchive(plain,password);}finally{new Uint8Array(plain).fill(0);}}
    const url=URL.createObjectURL(blob);
    const link=document.createElement('a');link.href=url;link.download=encryptAll?'lyra-client-settings-encrypted.lyra':'lyra-client-settings.lyra';link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
    closeTransfer();
   }else if(archive){
    const imports=archive.projects.filter(p=>projects.includes(p.id)).map(project=>({project,roots:paths[project.id].map(p=>p.trim()).filter(Boolean),root_indices:paths[project.id].flatMap((p,i)=>p.trim()?[i]:[]),keep_preferences:keepPreferences}));
    const {ui:portableUi,tree_ui:treeUi,...backup}=archive;
    const reply=await clientRequest<{results:Result[]}>('/local/settings-transfer/import',{backup,projects:imports,...serverSelection,history,password:secretPassword});
    const mapped=[...restoredProjects,...reply.results.filter(r=>r.section==='projects'&&r.ok).flatMap(r=>r.project_mappings??[])];
    const histories=[...restoredHistories,...reply.results.flatMap(r=>r.section==='history'&&r.ok&&r.source_id&&r.project_id&&r.group_ids?[{source_id:r.source_id,project_id:r.project_id,group_ids:r.group_ids}]:[])];
    setRestoredProjects(mapped);setRestoredHistories(histories);
    // Registration failure is retryable; don't consume the UI section before
    // its source-to-target mapping exists.
    const registrationFailed=reply.results.some(r=>r.section==='projects'&&!r.ok);
    if(ui&&!registrationFailed&&(portableUi||treeUi)){try{
     const count=(portableUi?importPortableUi(localStorage,portableUi):0)+(treeUi?importPortableTreeUi(localStorage,treeUi,mapped,histories):0);
     reply.results.push({section:'ui',ok:true,count});setReloadUi(true);
    }catch(e){reply.results.push({section:'ui',ok:false,error:e instanceof Error?e.message:String(e)});}}
    mergeResults(reply.results);
    await clientQueries.invalidateQueries({queryKey:['client-owner']});
    // Keep source archive data for failed history retries, but never register
    // a completed project again within the same dialog.
    if(reply.results.some(r=>r.section==='projects'&&r.ok)){const done=new Set(mapped.map(r=>r.source_id));setProjects(old=>old.filter(id=>!done.has(id)));}
    setSelection(old=>({...old,...Object.fromEntries(reply.results.filter(r=>r.ok&&sections.includes(r.section as Section)).map(r=>[r.section,false]))}));
    setPassword('');setRepeatPassword('');
   }
  }catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}
 }
 function mergeResults(rows:Result[]){
  setResults(old=>{const next=new Map(old.map(r=>[r.section+':'+(r.source_id??''),r]));for(const row of rows)next.set(row.section+':'+(row.source_id??''),row);return [...next.values()];});
 }
 async function retryHistory(row:Result){
  if(busy||!archive||!row.retryable||!row.source_id||!row.project_id)return;
  if(!restoredProjects.some(p=>p.source_id===row.source_id&&p.project_id===row.project_id))return;
  setBusy(true);setError('');
  try{
   const {ui:portableUi,tree_ui:treeUi,...backup}=archive;
   void portableUi;
   const reply=await clientRequest<{results:Result[]}>('/local/settings-transfer/import',{backup,projects:[],agents:false,skills:false,mcp:false,connections:false,history:false,history_retries:[{source_id:row.source_id,project_id:row.project_id}]});
   const restored=reply.results.flatMap(r=>r.section==='history'&&r.ok&&r.source_id&&r.project_id&&r.group_ids?[{source_id:r.source_id,project_id:r.project_id,group_ids:r.group_ids}]:[]);
   if(restored.length){
    const histories=[...restoredHistories,...restored];setRestoredHistories(histories);
    // If the UI section was successfully selected earlier, finish restoring
    // the group disclosures that depended on this history.
    if(treeUi&&results.some(r=>r.section==='ui'&&r.ok)){
     try{importPortableTreeUi(localStorage,{projects:{},groups:treeUi.groups},restoredProjects,restored);setReloadUi(true);}
     catch(e){reply.results.push({section:'ui',ok:false,error:e instanceof Error?e.message:String(e)});setSelection(old=>({...old,ui:true}));}
    }
   }
   const outcome=reply.results.find(r=>r.section==='history'&&r.source_id===row.source_id);
   if(outcome)mergeResults(reply.results);else setError(reply.results.find(r=>!r.ok)?.error??'Не удалось повторить восстановление.');
   await clientQueries.invalidateQueries({queryKey:['client-owner']});
  }catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}
 }
 const invalidPaths=importing&&projects.some(id=>!paths[id]?.[0]?.trim());
 const canSecrets=(selection.connections||selection.mcp)&&(!importing||archive?.secrets!=null);
 const needsPassword=(includeSecrets&&canSecrets)||(!importing&&encryptAll);
 const invalidPassword=needsPassword&&(!validArchivePassword(password)||(!importing&&password!==repeatPassword));
 return <>
  <div className="launcher-rows">
   <div className="launcher-row"><span className="launcher-row-icon" aria-hidden="true">↓</span><div className="launcher-row-copy"><strong>Экспорт настроек</strong><p className="secondary">Переносимая конфигурация и выбранные проекты.</p></div><button className="unload" disabled={!status||!clientOwnerWritable()||busy} onClick={startExport}>Экспорт</button></div>
   <div className="launcher-row"><span className="launcher-row-icon" aria-hidden="true">↑</span><div className="launcher-row-copy"><strong>Импорт настроек</strong><p className="secondary">Выбрать архив и назначить папки на этом устройстве.</p></div><button className="unload" disabled={!clientOwnerWritable()||busy} onClick={()=>input.current?.click()}>Импорт</button></div>
   <input ref={input} type="file" accept=".lyra,.json" hidden onChange={e=>{const f=e.target.files?.[0];e.target.value='';if(f)void load(f);}}/>
  </div>
  {!mode&&error&&<p className="settings-feedback" data-error="true">{error}</p>}
  {mode==='unlock'&&<Dialog title="Зашифрованный архив Lyra" busy={busy} onClose={closeTransfer}>
   <form className="react-editor-body" onSubmit={e=>{e.preventDefault();void unlock();}}>
    <p className="secondary">Введи пароль, чтобы увидеть настройки и проекты. До расшифровки ничего не импортируется.</p>
    <label>Пароль архива<input type="password" autoComplete="current-password" autoFocus value={password} maxLength={1024} disabled={busy} onChange={e=>setPassword(e.target.value)}/></label>
    {error&&<p className="settings-feedback" data-error="true">{error}</p>}
    <div className="react-composer-actions"><button type="submit" disabled={busy||!validArchivePassword(password)}>{busy?'Расшифровка…':'Открыть архив'}</button><button type="button" className="unload" disabled={busy} onClick={closeTransfer}>Отмена</button></div>
   </form>
  </Dialog>}
  {(mode==='export'||mode==='import')&&<Dialog title={importing?'Импорт настроек':'Экспорт настроек'} busy={busy||!!pick} onClose={closeTransfer}>
   <div className="react-editor-body">
    {sections.map(section=><label key={section}><input type="checkbox" checked={selection[section]} disabled={busy||(importing&&archive?.[section]==null&&!(section==='ui'&&archive?.tree_ui!=null))} onChange={e=>setSelection(old=>({...old,[section]:e.target.checked}))}/>{names[section]}</label>)}
    {!importing&&<><label><input type="checkbox" checked={encryptAll} disabled={busy||!cryptoAvailable} onChange={e=>setEncryptAll(e.target.checked)}/>Зашифровать весь архив</label>
     {!cryptoAvailable&&<p className="secondary">Полное шифрование доступно через localhost или HTTPS.</p>}
    </>}
    {importing&&openedEncrypted&&<p className="secondary">Зашифрованный архив открыт. Выбери разделы и папки для восстановления.</p>}
    {canSecrets&&<label><input type="checkbox" checked={includeSecrets} disabled={busy} onChange={e=>{setIncludeSecrets(e.target.checked);if(importing&&!e.target.checked)setPassword('');}}/>{importing?'Восстановить зашифрованные API-ключи и MCP env/headers':'Включить API-ключи и MCP env/headers (шифрование паролем)'}</label>}
    {needsPassword&&<div className="react-editor-body">
     <label>{importing?'Пароль ключей (из архива)':'Пароль архива'}<input type="password" autoComplete={importing?'current-password':'new-password'} value={password} maxLength={1024} disabled={busy} onChange={e=>setPassword(e.target.value)}/></label>
     {!importing&&<label>Повтори пароль<input type="password" autoComplete="new-password" value={repeatPassword} maxLength={1024} disabled={busy} onChange={e=>setRepeatPassword(e.target.value)}/></label>}
     <p className="secondary">Минимум 12 символов. Используй длинную уникальную парольную фразу. Потерянный пароль восстановить нельзя.</p>
    </div>}
    <p className="secondary">{!importing&&encryptAll?'Весь скачиваемый файл защищён паролем, включая историю, вложения, скиллы, папки и настройки.':importing&&openedEncrypted?'Архив был защищён целиком. После импорта данные хранятся по обычным правилам Client.':'Без полного шифрования история, команды, аргументы, URL и скиллы остаются открытыми и могут содержать секреты.'} Токены авторизации браузера, pairing, сессии Open WebUI и активная работа не переносятся.</p>
    {selection.ui&&<p className="secondary">Ширина панели, её видимость и раскрытие разделов сохраняются в текущем браузере. После импорта обнови страницу. Раскрытие выбранных проектов и успешно восстановленных групп переносится на новые идентификаторы. Существующие проекты не затрагиваются.</p>}
    {importing&&<p className="secondary">Новые MCP и скиллы будут отключены до проверки. Существующие одноимённые записи не заменяются. AGENTS.md и Code Mode заменяются с локальной резервной копией.</p>}
    <div className="react-composer-actions"><strong>Проекты</strong><button type="button" className="unload" disabled={busy||!!pick} onClick={()=>setProjects(available.map(p=>p.id))}>Выбрать все</button><button type="button" className="unload" disabled={busy||!!pick} onClick={()=>setProjects([])}>Снять все</button></div>
    <p className="secondary">{importing?'Сними галочку, чтобы пропустить проект. Укажи новые пути вручную или через системный диалог. Пустые дополнительные пути не импортируются.':'Отметь нужные проекты. Файлы проекта и активные очереди не переносятся.'}</p>
    <label><input type="checkbox" checked={history} disabled={busy||!projects.length||(importing&&!projects.some(id=>Object.prototype.hasOwnProperty.call(archive?.history??{},id)))} onChange={e=>setHistory(e.target.checked)}/>Переносить историю Chat и Work, группы, контекст и изображения выбранных проектов</label>
    {history&&!importing&&<p className="secondary">Заверши активные и неопределённые задачи выбранных проектов перед экспортом. История может содержать личные данные; полный журнал терминала не включается.</p>}
    {importing&&archive?.projects.some(p=>p.preferences)&&<><label><input type="checkbox" checked={keepPreferences} disabled={busy} onChange={e=>setKeepPreferences(e.target.checked)}/>Сохранить прежние права и обязанности нод для проверки</label><p className="secondary">Настройки появятся в каждом импортированном проекте как шаблон. Разрешения не выдаются до твоего подтверждения. После проверки шаблон можно удалить.</p></>}
    {available.map(p=><div className="client-item" key={p.id}>
     <label><input type="checkbox" checked={projects.includes(p.id)} disabled={busy||!!pick} onChange={e=>setProjects(old=>e.target.checked?[...old,p.id]:old.filter(id=>id!==p.id))}/>{p.name}{p.archived?' · Архив':''}{importing&&Object.prototype.hasOwnProperty.call(archive?.history??{},p.id)?' · Есть история':''}</label>
     {importing&&projects.includes(p.id)&&!!(p as ProjectTemplate).named_folders?.length&&<p className="secondary">Именованные папки: {(p as ProjectTemplate).named_folders!.length}. Пропущенные корни и отсутствующие подпапки потребуют назначения в настройках проекта.</p>}
     {importing&&projects.includes(p.id)&&[p.root,...(p as ProjectTemplate).additional_roots].map((old,i)=><div key={i} className="react-editor-body">
      <label>{i===0?'Основная папка':'Дополнительная папка '+i}<small className="secondary">Было: {old}</small><input value={paths[p.id]?.[i]??''} disabled={busy||!!pick} placeholder={i===0?'Новый абсолютный путь':'Не переносить эту папку'} onChange={e=>setPaths(prev=>({...prev,[p.id]:prev[p.id].map((v,n)=>n===i?e.target.value:v)}))}/></label>
      {launcher?.available&&<button type="button" className="unload" disabled={busy||!!pick||picker.pending||launcher.pending} onClick={async()=>{const r=await picker.perform<{id:string}>('/local/launcher',{action:'pick_folder'});if(r.ok)setPick({id:r.data.id,project:p.id,index:i});}}>Выбрать папку…</button>}
     </div>)}
    </div>)}
    {importing&&<p className="secondary">Новые проекты не получают разрешения на запись, удаление, терминал или доступ нод автоматически. Настрой их после импорта. Если история не восстановилась, повтори попытку в этом окне до создания новых чатов.</p>}
    {picker.error&&<p className="settings-feedback" data-error="true">{picker.error}</p>}
    {error&&<p className="settings-feedback" data-error="true">{error}</p>}
    {results.map(r=><div key={r.section+(r.source_id??'')} className="react-editor-body"><p className="settings-feedback" data-error={!r.ok}>{names[r.section]??r.section}{r.source_id?' · '+(projectNames[r.source_id]??r.source_id):''}: {r.ok?'Готово'+(r.count!=null?' · '+r.count:''):r.error}</p>{r.section==='history'&&!r.ok&&r.retryable&&<button type="button" className="unload" disabled={busy||!!pick} onClick={()=>void retryHistory(r)}>Повторить восстановление истории</button>}</div>)}
    <div className="react-composer-actions"><button disabled={busy||!!pick||invalidPaths||invalidPassword||(!projects.length&&!sections.some(s=>selection[s]))} onClick={()=>void run()}>{busy?'Обработка…':importing?'Импортировать':'Сохранить архив'}</button><button className="unload" disabled={busy||!!pick} onClick={closeTransfer}>{results.length?'Закрыть':'Отмена'}</button>{reloadUi&&<button type="button" className="unload" disabled={busy} onClick={()=>window.location.reload()}>Обновить интерфейс</button>}</div>
   </div>
  </Dialog>}
 </>;
}
