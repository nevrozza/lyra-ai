// Only presentation settings, never browser credentials or old project IDs.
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
