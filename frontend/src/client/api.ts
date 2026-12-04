import { ApiError } from '../api/read';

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
const readPaths=new Set(['/local/status','/local/skills','/local/skills/agents','/local/settings/mcp-servers','/local/settings/mcp-servers/status']);
const writePaths=new Set(['/local/launcher','/local/pi-runtime/install','/local/settings/mcp-servers/probe','/local/skills','/local/skills/agents','/local/skills/enabled','/local/skills/remove','/local/skills/upload','/local/settings/mcp-servers','/local/token','/local/engine','/local/access','/local/projects','/local/project-chat','/local/node-duties','/local/worker-grant','/local/project-parallel','/local/project-settings','/local/webui-project-mode','/local/client-queue/cancel','/local/client-queue/abandon-api','/local/api-connections','/local/api-connections/pi-context','/local/api-connections/probe','/local/api-connections/remove','/local/api-chat','/local/webui-session','/local/webui-chat','/local/api-project-grant']);
export function clientPathAllowed(path:string,post:boolean){
  return post?writePaths.has(path)||/^\/local\/(?:compute-slots\/[0-7]|projects\/[A-Za-z0-9_-]+\/disable|project-approvals\/[A-Za-z0-9_-]+|approvals\/[A-Za-z0-9_-]+(?:\/stop)?)$/.test(path):readPaths.has(path)||/^\/local\/viewer\/pc:[a-f0-9]{64}$/.test(path);
}
export async function clientRequest<T>(path:string,body?:unknown,signal?:AbortSignal):Promise<T>{
  return (await clientOwnerRequest<T>(path,{body,signal})).data;
}
export function clientOwnerWritable(){return !import.meta.env.DEV&&!!ownerToken;}
export async function clientOwnerRequest<T>(path:string,{body,signal,etag}:{body?:unknown;signal?:AbortSignal;etag?:string}={}):Promise<{data:T;etag:string|null}>{
  const post=body!==undefined;
  if(import.meta.env.DEV||!ownerToken||!clientPathAllowed(path,post))throw new ApiError(403,'Открой Lyra Client и войди с кодом из трея.');
  const requestToken=ownerToken;
  const headers:Record<string,string>={Authorization:'Bearer '+requestToken};
  if(post)headers['Content-Type']='application/json';
  if(etag)headers['If-Match']=etag;
  const response=await fetch(path,{method:post?'POST':'GET',headers,body:post?JSON.stringify(body):undefined,signal,redirect:'error',cache:'no-store'});
  if(response.status===401&&ownerToken===requestToken){
    clearCredential(requestToken);
    ownerToken=null;
    window.dispatchEvent(new Event('lyra-owner-expired'));
  }
  if(!response.ok)throw new ApiError(response.status,response.status===401?'Сессия владельца устарела. Войди с новым кодом из трея.':(await response.text())||'HTTP '+response.status);
  const text=await response.text();
  return {data:(text?JSON.parse(text):undefined) as T,etag:response.headers.get('ETag')};
}
