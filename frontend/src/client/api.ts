import { ApiError } from '../api/read';

// The client owner token is a separate capability, scoped to this origin.
// Do not use the Compute dashboard's fetch adapter or query cache.
const tokenKey='lyra-owner-token';
let ownerToken:string|null=null;
export function initializeOwner(){
  if(import.meta.env.DEV)return;
  const fragment=location.hash.slice(1);
  try{
    if(fragment){sessionStorage.setItem(tokenKey,fragment);history.replaceState(null,'',location.pathname+location.search);}
    ownerToken=sessionStorage.getItem(tokenKey);
  }catch{ownerToken=fragment||null;if(fragment)history.replaceState(null,'',location.pathname+location.search);}
}
const readPaths=new Set(['/local/status','/local/viewer']);
const writePaths=new Set(['/local/token','/local/probe','/local/pair','/local/forget','/local/endpoint','/local/reconnect','/local/engine','/local/access','/local/projects','/local/chat','/local/project-chat','/local/chat-archive','/local/node-duties','/local/worker-grant','/local/project-parallel','/local/client-queue/cancel','/local/client-queue/abandon-api','/local/api-connections','/local/api-connections/probe','/local/api-connections/remove','/local/api-chat','/local/webui-session','/local/webui-chat','/local/api-project-grant']);
export function clientPathAllowed(path:string,post:boolean){
  return post?writePaths.has(path)||/^\/local\/(?:compute-slots\/[0-7]|projects\/[A-Za-z0-9_-]+\/disable|project-approvals\/[A-Za-z0-9_-]+|approvals\/[A-Za-z0-9_-]+(?:\/stop)?)$/.test(path):readPaths.has(path)||/^\/local\/viewer\/pc:[a-f0-9]{64}$/.test(path);
}
export async function clientRequest<T>(path:string,body?:unknown,signal?:AbortSignal):Promise<T>{
  const post=body!==undefined;
  if(import.meta.env.DEV||!ownerToken||!clientPathAllowed(path,post))throw new ApiError(403,'Открой приватную ссылку владельца, выданную Lyra Client.');
  const headers:Record<string,string>={Authorization:'Bearer '+ownerToken};
  if(post)headers['Content-Type']='application/json';
  const response=await fetch(path,{method:post?'POST':'GET',headers,body:post?JSON.stringify(body):undefined,signal,redirect:'error',cache:'no-store'});
  if(!response.ok)throw new ApiError(response.status,response.status===401?'Ссылка владельца устарела. Открой новую ссылку.':(await response.text())||'HTTP '+response.status);
  const text=await response.text();
  return (text?JSON.parse(text):undefined) as T;
}
