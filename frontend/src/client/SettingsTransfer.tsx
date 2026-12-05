import {useEffect,useRef,useState} from 'react';
import {Dialog} from '../components/Dialog';
import {clientRequest,clientOwnerWritable} from './api';
import {clientQueries,useClientAction} from './state';
import type {Status} from './types';

type ProjectTemplate={id:string;name:string;root:string;additional_roots:string[];archived:boolean;parallel_allowed:boolean;orchestration_strategy:string};
type Archive={format:string;version:number;agents:unknown|null;skills:unknown|null;mcp:unknown|null;projects:ProjectTemplate[];history?:Record<string,unknown>;connections?:unknown};
type Section='agents'|'skills'|'mcp'|'connections';
type Result={section:string;ok:boolean;count?:number;error?:string;source_id?:string;project_id?:string};
const names:Record<string,string>={agents:'Агенты, AGENTS.md и Code Mode',skills:'Пользовательские скиллы',mcp:'MCP-серверы',projects:'Проекты',history:'История проекта',connections:'API-провайдеры и подключения',connection_hints:'Адреса Compute и Open WebUI',connection_vision:'Настройки моделей API'};
const sections:Section[]=['agents','skills','mcp','connections'];
const limit=96*1024*1024;
function parseArchive(text:string):Archive{
 const a=JSON.parse(text) as Archive;
 if(!a||a.format!=='lyra-client-settings'||![1,2,3].includes(a.version)||!Array.isArray(a.projects)||a.projects.length>64)throw new Error('Неподдерживаемый архив Lyra Client.');
 if(a.history!=null&&(typeof a.history!=='object'||Array.isArray(a.history)||Object.keys(a.history).length>64))throw new Error('Некорректная история проектов.');
 const ids=new Set<string>();
 for(const p of a.projects){
  if(!p||typeof p.id!=='string'||ids.has(p.id)||typeof p.name!=='string'||typeof p.root!=='string'||!Array.isArray(p.additional_roots)||p.additional_roots.length>7||p.additional_roots.some(r=>typeof r!=='string'))throw new Error('Некорректный список проектов.');
  ids.add(p.id);
 }
 return a;
}
export function SettingsTransfer({status}:{status?:Status}){
 const [mode,setMode]=useState<'export'|'import'>();
 const [archive,setArchive]=useState<Archive>();
 const [selection,setSelection]=useState<Record<Section,boolean>>({agents:true,skills:true,mcp:true,connections:true});
 const [projects,setProjects]=useState<string[]>([]);
 const [history,setHistory]=useState(true);
 const [projectNames,setProjectNames]=useState<Record<string,string>>({});
 const [paths,setPaths]=useState<Record<string,string[]>>({});
 const [busy,setBusy]=useState(false),[error,setError]=useState(''),[results,setResults]=useState<Result[]>([]);
 const [pick,setPick]=useState<{id:string;project:string;index:number}>();
 const picker=useClientAction('folder-picker');
 const launcher=status?.launcher;
 const input=useRef<HTMLInputElement>(null);
 const importing=mode==='import';
 const available=importing?archive?.projects??[]:status?.projects??[];
 useEffect(()=>{
  if(!pick||!launcher)return;
  if(launcher.folder?.id===pick.id){
   const path=launcher.folder.path;
   if(path!==null)setPaths(old=>({...old,[pick.project]:old[pick.project].map((v,i)=>i===pick.index?path:v)}));
   setPick(undefined);
  }else if(!launcher.pending)setPick(undefined);
 },[launcher,pick]);
 function startExport(){
  setError('');setResults([]);setArchive(undefined);setProjects((status?.projects??[]).map(p=>p.id));setSelection({agents:true,skills:true,mcp:true,connections:true});setHistory(true);setMode('export');
 }
 async function load(file:File){
  setError('');setResults([]);setBusy(true);
  try{
   if(file.size>limit)throw new Error('Архив превышает 96 МиБ.');
   const a=parseArchive(await file.text());
   setArchive(a);setProjects(a.projects.map(p=>p.id));
   setHistory(Object.keys(a.history??{}).length>0);setProjectNames(Object.fromEntries(a.projects.map(p=>[p.id,p.name])));
   setSelection({agents:a.agents!=null,skills:a.skills!=null,mcp:a.mcp!=null,connections:a.connections!=null});
   setPaths(Object.fromEntries(a.projects.map(p=>[p.id,Array.from({length:1+p.additional_roots.length},()=> '')])));
   setMode('import');
  }catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}
 }
 async function run(){
  setBusy(true);setError('');setResults([]);
  try{
   if(mode==='export'){
    const a=await clientRequest<Archive>('/local/settings-transfer/export',{...selection,project_ids:projects,history});
    const url=URL.createObjectURL(new Blob([JSON.stringify(a)],{type:'application/json'}));
    const link=document.createElement('a');link.href=url;link.download='lyra-client-settings.lyra';link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
    setMode(undefined);
   }else if(archive){
    const imports=archive.projects.filter(p=>projects.includes(p.id)).map(project=>({project,roots:paths[project.id].map(p=>p.trim()).filter(Boolean)}));
    const reply=await clientRequest<{results:Result[]}>('/local/settings-transfer/import',{backup:archive,projects:imports,...selection,history});
    setResults(reply.results);
    await clientQueries.invalidateQueries({queryKey:['client-owner']});
    // Do not allow a second application of already imported project templates.
    if(reply.results.some(r=>r.section==='projects'&&r.ok)){setProjects([]);setArchive(old=>old?{...old,projects:[],history:{}}:old);}
    setSelection(old=>({...old,...Object.fromEntries(reply.results.filter(r=>r.ok&&sections.includes(r.section as Section)).map(r=>[r.section,false]))}));
   }
  }catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}
 }
 const invalidPaths=importing&&projects.some(id=>!paths[id]?.[0]?.trim());
 return <>
  <div className="launcher-rows">
   <div className="launcher-row"><span className="launcher-row-icon" aria-hidden="true">↓</span><div className="launcher-row-copy"><strong>Экспорт настроек</strong><p className="secondary">Переносимая конфигурация и выбранные проекты.</p></div><button className="unload" disabled={!status||!clientOwnerWritable()||busy} onClick={startExport}>Экспорт</button></div>
   <div className="launcher-row"><span className="launcher-row-icon" aria-hidden="true">↑</span><div className="launcher-row-copy"><strong>Импорт настроек</strong><p className="secondary">Выбрать архив и назначить папки на этом устройстве.</p></div><button className="unload" disabled={!clientOwnerWritable()||busy} onClick={()=>input.current?.click()}>Импорт</button></div>
   <input ref={input} type="file" accept=".lyra,.json" hidden onChange={e=>{const f=e.target.files?.[0];e.target.value='';if(f)void load(f);}}/>
  </div>
  {!mode&&error&&<p className="settings-feedback" data-error="true">{error}</p>}
  {mode&&<Dialog title={importing?'Импорт настроек':'Экспорт настроек'} busy={busy||!!pick} onClose={()=>setMode(undefined)}>
   <div className="react-editor-body">
    {sections.map(section=><label key={section}><input type="checkbox" checked={selection[section]} disabled={busy||(importing&&archive?.[section]==null)} onChange={e=>setSelection(old=>({...old,[section]:e.target.checked}))}/>{names[section]}</label>)}
    <p className="secondary">Ключи API, авторизация, pairing и активная работа не переносятся. Для импортированных API введи ключ в карточке ноды, а для Compute и Open WebUI выполни новое сопряжение или вход. MCP env и headers исключены; проверь команды, аргументы, URL и содержимое скиллов на наличие секретов перед передачей файла.</p>
    {importing&&<p className="secondary">Новые MCP и скиллы будут отключены до проверки. Существующие одноимённые записи не заменяются. AGENTS.md и Code Mode заменяются с локальной резервной копией.</p>}
    <div className="react-composer-actions"><strong>Проекты</strong><button type="button" className="unload" disabled={busy||!!pick} onClick={()=>setProjects(available.map(p=>p.id))}>Выбрать все</button><button type="button" className="unload" disabled={busy||!!pick} onClick={()=>setProjects([])}>Снять все</button></div>
    <p className="secondary">{importing?'Сними галочку, чтобы пропустить проект. Укажи новые пути вручную или через системный диалог. Пустые дополнительные пути не импортируются.':'Отметь нужные проекты. Файлы проекта и активные очереди не переносятся.'}</p>
    <label><input type="checkbox" checked={history} disabled={busy||!projects.length||(importing&&!projects.some(id=>Object.prototype.hasOwnProperty.call(archive?.history??{},id)))} onChange={e=>setHistory(e.target.checked)}/>Переносить историю Chat и Work, группы, контекст и изображения выбранных проектов</label>
    {history&&!importing&&<p className="secondary">Заверши активные и неопределённые задачи выбранных проектов перед экспортом. История содержит личные данные и не шифруется; полный журнал терминала не включается.</p>}
    {available.map(p=><div className="client-item" key={p.id}>
     <label><input type="checkbox" checked={projects.includes(p.id)} disabled={busy||!!pick} onChange={e=>setProjects(old=>e.target.checked?[...old,p.id]:old.filter(id=>id!==p.id))}/>{p.name}{p.archived?' · Архив':''}{importing&&Object.prototype.hasOwnProperty.call(archive?.history??{},p.id)?' · Есть история':''}</label>
     {importing&&projects.includes(p.id)&&[p.root,...(p as ProjectTemplate).additional_roots].map((old,i)=><div key={i} className="react-editor-body">
      <label>{i===0?'Основная папка':'Дополнительная папка '+i}<small className="secondary">Было: {old}</small><input value={paths[p.id]?.[i]??''} disabled={busy||!!pick} placeholder={i===0?'Новый абсолютный путь':'Не переносить эту папку'} onChange={e=>setPaths(prev=>({...prev,[p.id]:prev[p.id].map((v,n)=>n===i?e.target.value:v)}))}/></label>
      {launcher?.available&&<button type="button" className="unload" disabled={busy||!!pick||picker.pending||launcher.pending} onClick={async()=>{const r=await picker.perform<{id:string}>('/local/launcher',{action:'pick_folder'});if(r.ok)setPick({id:r.data.id,project:p.id,index:i});}}>Выбрать папку…</button>}
     </div>)}
    </div>)}
    {importing&&<p className="secondary">Новые проекты не получают разрешения на запись, удаление, терминал или доступ нод автоматически. Настрой их после импорта.</p>}
    {picker.error&&<p className="settings-feedback" data-error="true">{picker.error}</p>}
    {error&&<p className="settings-feedback" data-error="true">{error}</p>}
    {results.map(r=><p key={r.section+(r.source_id??'')} className="settings-feedback" data-error={!r.ok}>{names[r.section]??r.section}{r.source_id?' · '+(projectNames[r.source_id]??r.source_id):''}: {r.ok?'Готово'+(r.count!=null?' · '+r.count:''):r.error}</p>)}
    <div className="react-composer-actions"><button disabled={busy||!!pick||invalidPaths||(!projects.length&&!sections.some(s=>selection[s]))} onClick={()=>void run()}>{busy?'Обработка…':importing?'Импортировать':'Сохранить архив'}</button><button className="unload" disabled={busy||!!pick} onClick={()=>setMode(undefined)}>{results.length?'Закрыть':'Отмена'}</button></div>
   </div>
  </Dialog>}
 </>;
}
