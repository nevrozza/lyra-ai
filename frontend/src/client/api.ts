import { ApiError } from '../api/read';
import type {ImageScope,GenerationImageScope} from '../api/types';
import {clientPathAllowed} from './api-paths';
export {clientPathAllowed} from './api-paths';

// The client owner token is a separate capability, scoped to this origin.
// Do not use the Compute dashboard's fetch adapter or query cache.
const tokenKey='lyra-owner-token';
const rememberedKey='lyra-browser-credential';
let ownerToken:string|null=null;
function clearCredential(token:string|null){
  try{if(localStorage.getItem(rememberedKey)===token)localStorage.removeItem(rememberedKey);}catch{}
  try{if(sessionStorage.getItem(tokenKey)===token)sessionStorage.removeItem(tokenKey);}catch{}
}
export async function initializeOwner(){
  if(import.meta.env.DEV)return;
  const fragment=location.hash.slice(1);
  if(fragment){
    history.replaceState(null,'',location.pathname+location.search);
    if(/^[A-Za-z0-9_-]{43}$/.test(fragment)){
      ownerToken=fragment;
      try{sessionStorage.setItem(tokenKey,fragment);}catch{}
    }
  }else{
    try{ownerToken=localStorage.getItem(rememberedKey);}catch{}
    if(!ownerToken){try{ownerToken=sessionStorage.getItem(tokenKey);}catch{}}
  }
  if(ownerToken){
    try{
      const response=await fetch('/local/status',{headers:{Authorization:'Bearer '+ownerToken},cache:'no-store',redirect:'error'});
      if(response.status===401){clearCredential(ownerToken);ownerToken=null;}
    }catch{/* A temporary connection failure does not invalidate a credential. */}
  }
}
export async function authorizeBrowser(code:string){
  const value=code.trim();
  if(!/^[A-Za-z0-9_-]{43}$/.test(value))throw new Error('Вставь код доступа из меню Lyra Client.');
  const response=await fetch('/browser-session',{method:'POST',headers:{Authorization:'Bearer '+value},cache:'no-store',redirect:'error'});
  if(!response.ok)throw new Error('Код недействителен или устарел. Получи новый в трее.');
  const data=await response.json();
  if(typeof data.token!=='string'||!/^[A-Za-z0-9_-]{43}$/.test(data.token))throw new Error('Ошибка авторизации.');
  ownerToken=data.token;
  try{localStorage.setItem(rememberedKey,data.token);}catch{try{sessionStorage.setItem(tokenKey,data.token);}catch{}}
}
export async function clientRequest<T>(path:string,body?:unknown,signal?:AbortSignal):Promise<T>{
  return (await clientOwnerRequest<T>(path,{body,signal})).data;
}
export function clientOwnerWritable(){return !import.meta.env.DEV&&!!ownerToken;}
export async function clientOwnerRequest<T>(path:string,{body,signal,etag}:{body?:unknown;signal?:AbortSignal;etag?:string}={}):Promise<{data:T;etag:string|null}>{
  const response=await ownerResponse(path,{body,signal,etag});
  const text=await response.text();
  return {data:(text?JSON.parse(text):undefined) as T,etag:response.headers.get('ETag')};
}
async function ownerResponse(path:string,{body,signal,etag,binary,query}:{body?:unknown;signal?:AbortSignal;etag?:string;binary?:File;query?:URLSearchParams}):Promise<Response>{
  const post=body!==undefined||binary!==undefined;
  if(binary&&(path!=='/local/generation-pipeline/edit-stream'||body!==undefined))throw new Error('Некорректная загрузка файла.');
  if(query&&(!binary||path!=='/local/generation-pipeline/edit-stream'))throw new Error('Некорректные параметры загрузки.');
  if(import.meta.env.DEV||!ownerToken)throw new ApiError(403,'Открой Lyra Client и войди с кодом из трея.');
  if(!clientPathAllowed(path,post))throw new ApiError(403,'Запрос не разрешён интерфейсом Lyra Client: '+(post?'POST ':'GET ')+path);
  const requestToken=ownerToken;
  const headers:Record<string,string>={Authorization:'Bearer '+requestToken};
  if(post)headers['Content-Type']=binary?'application/octet-stream':'application/json';
  if(etag)headers['If-Match']=etag;
  const response=await fetch(path+(query?'?'+query.toString():''),{method:post?'POST':'GET',headers,body:binary??(post?JSON.stringify(body):undefined),signal,redirect:'error',cache:'no-store'});
  if(response.status===401&&ownerToken===requestToken){
    clearCredential(requestToken);
    ownerToken=null;
    window.dispatchEvent(new Event('lyra-owner-expired'));
  }
  if(!response.ok)throw new ApiError(response.status,response.status===401?'Сессия владельца устарела. Войди с новым кодом из трея.':(await response.text())||'HTTP '+response.status);
  return response;
}
export async function clientWorkImage(scope:ImageScope|GenerationImageScope,asset:{id:string;mime_type:string;byte_size:number},signal:AbortSignal):Promise<Blob>{
  const response=await ownerResponse('job_id' in scope?'/local/generation-image':'task_id' in scope?'/local/work-image':'orchestrator_chat_id' in scope?'/local/orchestrator-image':'/local/chat-image',{body:{...scope,image_id:asset.id},signal});
  const mime=response.headers.get('x-lyra-image-type');
  if(mime!==asset.mime_type||!['image/png','image/jpeg','image/webp','image/gif'].includes(mime??'')||response.headers.get('content-type')!=='application/octet-stream')throw new Error('Некорректный формат изображения.');
  if(!Number.isSafeInteger(asset.byte_size)||asset.byte_size<=0||asset.byte_size>32*1024*1024)throw new Error('Некорректный размер изображения.');
  const bytes=await response.arrayBuffer();
  if(bytes.byteLength!==asset.byte_size)throw new Error('Размер изображения изменился.');
  return new Blob([bytes],{type:mime!});
}

export type GenerationFileAsset={id:string;mime_type:string;byte_size:number;extension?:string};
export function artifactExtension(asset:GenerationFileAsset|undefined):string{
 const ext=asset?.extension??(asset?.mime_type==='model/gltf-binary'?'glb':asset?.mime_type==='image/png'?'png':'');
 if(!/^[a-z0-9]{1,16}$/.test(ext))return '';
 return ext;
}
export async function uploadGenerationEdit<T>(metadata:Record<string,unknown>,file:File):Promise<T>{
 const query=new URLSearchParams();
 for(const key of ['project_id','chat_id','run_id','revision','step','version','image_id','extension']){
  const value=metadata[key];
  if(typeof value!=='string'&&typeof value!=='number')throw new Error('Некорректные параметры импорта.');
  query.set(key,String(value));
 }
 query.set('byte_size',String(file.size));
 const response=await ownerResponse('/local/generation-pipeline/edit-stream',{binary:file,query});
 return await response.json() as T;
}
type SaveHandle={createWritable:()=>Promise<WritableStream<Uint8Array>>};
type SavePicker=(options:{suggestedName:string})=>Promise<SaveHandle>;
export async function downloadGenerationFile(scope:GenerationImageScope,asset:GenerationFileAsset){
 const extension=artifactExtension(asset);
 if(!extension||!Number.isSafeInteger(asset.byte_size)||asset.byte_size<=0||!/^[a-f0-9]{64}$/.test(asset.id))throw new Error('Некорректный артефакт.');
 const name=asset.id+'.'+extension;
 const picker=(window as Window&{showSaveFilePicker?:SavePicker}).showSaveFilePicker;
 let handle:SaveHandle|undefined;
 if(!picker&&asset.byte_size>32*1024*1024)throw new Error('Для скачивания большого файла используй браузер с прямым сохранением на диск или экспорт в проект.');
 // Invoke before network awaits while the user's click is still active.
 if(picker){
  try{handle=await picker.call(window,{suggestedName:name});}
  catch(e){if(e instanceof DOMException&&e.name==='AbortError')return;throw e;}
 }
 const response=await ownerResponse('/local/generation-download',{body:{...scope,image_id:asset.id,image:asset.mime_type==='image/png'}});
 if(response.headers.get('content-type')!=='application/octet-stream'||Number(response.headers.get('content-length'))!==asset.byte_size||!response.body){
  await response.body?.cancel();throw new Error('Некорректный ответ при скачивании.');
 }
 if(handle){
  let count=0;
  const verify=new TransformStream<Uint8Array,Uint8Array>({
   transform(chunk,controller){count+=chunk.byteLength;if(count>asset.byte_size)throw new Error('Размер артефакта изменился.');controller.enqueue(chunk);},
   flush(){if(count!==asset.byte_size)throw new Error('Неполный файл.');}
  });
  const writable=await handle.createWritable();
  await response.body.pipeThrough(verify).pipeTo(writable);
 }else{
  // Browsers without a file picker keep the bounded legacy Blob fallback.
  const blob=await response.blob();
  if(blob.size!==asset.byte_size)throw new Error('Размер артефакта изменился.');
  const url=URL.createObjectURL(blob);
  const link=document.createElement('a');link.href=url;link.download=name;link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
 }
}

export async function readModel(scope:GenerationImageScope, asset:GenerationFileAsset, signal:AbortSignal){
 if(artifactExtension(asset)!=='glb'||!Number.isSafeInteger(asset.byte_size)||asset.byte_size<20||asset.byte_size>256*1024*1024||!/^([a-f0-9]{64})$/.test(asset.id))throw Error('Некорректный GLB.');
 const {project_id,chat_id,job_id}=scope;
 const response=await ownerResponse('/local/generation-download',{body:{project_id,chat_id,job_id,image_id:asset.id,image:false},signal});
 if(response.headers.get('content-type')!=='application/octet-stream'||Number(response.headers.get('content-length'))!==asset.byte_size){
  await response.body?.cancel();throw Error('Не удалось проверить размер модели.');
 }
 const bytes=await response.arrayBuffer();
 if(bytes.byteLength!==asset.byte_size)throw Error('Модель загружена не полностью.');
 return bytes;
}
