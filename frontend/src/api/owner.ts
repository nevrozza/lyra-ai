import { ApiError } from './read';
import { useConnection } from '../state/connections';
const reads=new Set(['/local/status','/local/launcher','/local/network-dashboard','/local/comfyui','/local/comfyui/log','/local/generation-workflows','/local/generation-capabilities']);
const writes=new Set(['/local/remote-access','/local/pair','/local/pair/cancel','/local/revoke','/local/engine-control','/local/network-dashboard','/local/launcher','/local/comfyui','/local/generation-workflows']);
export function ownerPage(){return window.location.hostname==='127.0.0.1';}
export function ownerReady(){return ownerPage()&&!import.meta.env.DEV&&useConnection.getState().online;}
export async function ownerRequest<T>(path:string,body?:unknown,signal?:AbortSignal):Promise<T>{
  const post=body!==undefined;
  if(!ownerPage()||!(post?writes:reads).has(path)||post&&!ownerReady())throw new ApiError(403,'Доступно только владельцу Lyra');
  const response=await fetch(path,{method:post?'POST':'GET',headers:post?{'Content-Type':'application/json'}:{},body:post?JSON.stringify(body):undefined,signal,redirect:'error',cache:'no-store'});
  if(!response.ok)throw new ApiError(response.status,(await response.text())||'HTTP '+response.status);
  const text=await response.text();
  return (text?JSON.parse(text):undefined) as T;
}
