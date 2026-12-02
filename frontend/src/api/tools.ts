import { ApiError } from './read';
import { useConnection } from '../state/connections';

const reads = new Set(['/skills','/skills/agents','/settings/mcp-servers','/commands']);
const writes = new Set(['/skills','/skills/agents','/skills/upload','/skills/enabled','/skills/remove','/projects/pick-folder','/settings/mcp-servers','/commands/mode']);
export function toolWritable() {
  return !import.meta.env.DEV && useConnection.getState().online;
}
export async function toolRequest<T>(path:string, options:{body?:unknown; post?:boolean; etag?:string; signal?:AbortSignal} = {}):Promise<{data:T;etag:string|null}> {
  const post=options.post===true;
  if (post ? !writes.has(path) && !/^\/commands\/\d+$/.test(path) : !reads.has(path))
    throw new Error('Unsupported tools endpoint');
  if (post && !toolWritable()) throw new ApiError(403,'Управление недоступно');
  const headers:Record<string,string>={};
  if(options.body!==undefined)headers['Content-Type']='application/json';
  if(options.etag)headers['If-Match']=options.etag;
  const response=await fetch(path,{method:post?'POST':'GET',headers,body:options.body===undefined?undefined:JSON.stringify(options.body),signal:options.signal,cache:'no-store',redirect:'error'});
  if(!response.ok)throw new ApiError(response.status,(await response.text())||'HTTP '+response.status);
  const text=await response.text();
  return {data:(text?JSON.parse(text):undefined) as T,etag:response.headers.get('ETag')};
}
