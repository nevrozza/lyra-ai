// Only presentation settings, never browser credentials. Source project IDs
// are retained only in the explicitly scoped tree snapshot below.
export type PortableUi=Record<string,string>;
const prefix='lyra.client.projects.';
const booleans=new Set([prefix+'archive',prefix+'tree',prefix+'compact-tree']);
const widths=new Map<string,[number,number]>([[prefix+'width',[180,420]],['lyra.layout.system-width',[30,70]],['lyra.layout.tools-width',[30,70]]]);
export function validUiEntry(key:string,value:unknown):value is string{
 if(typeof value!=='string'||value.length>32)return false;
 if(booleans.has(key)||/^lyra\.panel\.(?:client-[a-z0-9-]{1,80}|skill-group-[a-z0-9-]{1,80})$/.test(key))return value==='true'||value==='false';
 const limits=widths.get(key);
 return !!limits&&/^\d+(?:\.\d+)?$/.test(value)&&Number(value)>=limits[0]&&Number(value)<=limits[1];
}
export function parsePortableUi(raw:unknown):PortableUi{
 if(!raw||typeof raw!=='object'||Array.isArray(raw))throw new Error('Некорректные настройки интерфейса.');
 const entries=Object.entries(raw);
 if(entries.length>128||entries.some(([key,value])=>!validUiEntry(key,value)))throw new Error('Архив содержит недопустимые настройки интерфейса.');
 return Object.fromEntries(entries) as PortableUi;
}
type BrowserStorage=Pick<Storage,'length'|'key'|'getItem'|'setItem'|'removeItem'>;
export function exportPortableUi(storage:BrowserStorage):PortableUi{
 const result:PortableUi={};
 for(let i=0;i<storage.length;i++){
  const key=storage.key(i);if(key===null)continue;
  const value=storage.getItem(key);if(validUiEntry(key,value))result[key]=value;
 }
 return parsePortableUi(result);
}
export function importPortableUi(storage:BrowserStorage,raw:unknown):number{
 const entries=Object.entries(parsePortableUi(raw));
 const previous=new Map(entries.map(([key])=>[key,storage.getItem(key)]));
 try{for(const [key,value] of entries)storage.setItem(key,value);}
 catch(error){
  for(const [key,value] of previous){try{if(value===null)storage.removeItem(key);else storage.setItem(key,value);}catch{/* Best effort if storage is unavailable. */}}
  throw error;
 }
 return entries.length;
}


// Project IDs are display-only source keys in the archive. They are never
// written directly to the destination storage. Group identities are scoped
// by project; only groups confirmed by the restored history can be applied.
export type PortableTreeUi={projects:Record<string,boolean>;groups:Record<string,boolean>};
export type ProjectMapping={source_id:string;project_id:string};
export type HistoryMapping=ProjectMapping&{group_ids:string[]};
const projectKey=prefix+'project-disclosure',groupKey=prefix+'group-disclosure';
const projectId=(id:string)=>/^[a-f0-9]{32}$/.test(id);
const groupId=(id:string)=>/^[A-Za-z0-9._-]{1,80}$/.test(id);
function groupKeyValid(key:string){const parts=key.split('/');return parts.length===2&&projectId(parts[0])&&groupId(parts[1]);}
function entries(raw:unknown,valid:(key:string)=>boolean,limit:number,strict:boolean):Record<string,boolean>{
 if(!raw||typeof raw!=='object'||Array.isArray(raw)){if(strict)throw new Error('Некорректное состояние дерева проектов.');return {};}
 const result:Record<string,boolean>={};
 let count=0;
 for(const [key,value] of Object.entries(raw)){
  if(typeof value!=='boolean'||!valid(key)||count>=limit){if(strict)throw new Error('Некорректное состояние дерева проектов.');continue;}
  result[key]=value;count++;
 }
 return result;
}
export function parsePortableTreeUi(raw:unknown):PortableTreeUi{
 if(!raw||typeof raw!=='object'||Array.isArray(raw)||Object.keys(raw).some(k=>k!=='projects'&&k!=='groups'))throw new Error('Некорректное состояние дерева проектов.');
 const data=raw as Record<string,unknown>;
 return {projects:entries(data.projects,projectId,64,true),groups:entries(data.groups,groupKeyValid,4096,true)};
}
function readTree(storage:BrowserStorage,key:string,valid:(key:string)=>boolean):Record<string,boolean>{
 try{return entries(JSON.parse(storage.getItem(key)??'{}'),valid,8192,false);}catch{return {};}
}
export function exportPortableTreeUi(storage:BrowserStorage,selected:string[],includeHistory:boolean):PortableTreeUi{
 const ids=new Set(selected.filter(projectId));
 return parsePortableTreeUi({
  projects:Object.fromEntries(Object.entries(readTree(storage,projectKey,projectId)).filter(([id])=>ids.has(id))),
  groups:includeHistory?Object.fromEntries(Object.entries(readTree(storage,groupKey,groupKeyValid)).filter(([key])=>ids.has(key.split('/')[0])).slice(0,4096)):{},
 });
}
export function importPortableTreeUi(storage:BrowserStorage,raw:unknown,mappings:ProjectMapping[],histories:HistoryMapping[]):number{
 const data=parsePortableTreeUi(raw);
 const projects=readTree(storage,projectKey,projectId),groups=readTree(storage,groupKey,groupKeyValid);
 const map=new Map(mappings.filter(m=>projectId(m.source_id)&&projectId(m.project_id)).map(m=>[m.source_id,m.project_id]));
 const confirmed=new Map(histories.filter(m=>map.get(m.source_id)===m.project_id).map(m=>[m.source_id,new Set(m.group_ids.filter(groupId))]));
 let count=0;
 for(const [source,open] of Object.entries(data.projects)){
  const target=map.get(source);if(target){projects[target]=open;count++;}
 }
 for(const [key,open] of Object.entries(data.groups)){
  const [source,id]=key.split('/'),target=map.get(source);
  if(target&&confirmed.get(source)?.has(id)){groups[target+'/'+id]=open;count++;}
 }
 if(!count)return 0;
 const previous=storage.getItem(projectKey),previousGroups=storage.getItem(groupKey);
 try{storage.setItem(projectKey,JSON.stringify(projects));storage.setItem(groupKey,JSON.stringify(groups));}
 catch(error){
  try{if(previous===null)storage.removeItem(projectKey);else storage.setItem(projectKey,previous);if(previousGroups===null)storage.removeItem(groupKey);else storage.setItem(groupKey,previousGroups);}catch{}
  throw error;
 }
 return count;
}
