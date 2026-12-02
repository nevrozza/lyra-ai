import { useMutation,useIsMutating,useQuery } from '@tanstack/react-query';
import { useState } from 'react';
import { toolRequest } from '../api/tools';
import { useConnection } from './connections';
import { queries,queueInvalidation } from './query';
export const toolKey=(name:string)=>['global','tools',name] as const;
export function useTool<T>(name:string,path:string,enabled=true) {
  const online=useConnection(state=>state.online);
  return useQuery({queryKey:toolKey(name),enabled:online&&enabled,queryFn:({signal})=>toolRequest<T>(path,{signal})});
}
export function useToolMutation(name:string) {
  const key=['global','tool-mutation',name];
  const pending=useIsMutating({mutationKey:key})>0;
  const [error,setError]=useState('');
  const mutation=useMutation({mutationKey:key,retry:false,gcTime:0,
    mutationFn:({path,body,etag}:{path:string;body?:unknown;etag?:string})=>toolRequest<unknown>(path,{post:true,body,etag}),
    onSettled:()=>{const prefix=name==='commands'?['local','commands']:toolKey(name);queueInvalidation(prefix,{queryKey:prefix});}});
  async function perform<T=void>(path:string,body?:unknown,etag?:string){
    if(queries.isMutating({mutationKey:key}))return {ok:false} as const;
    setError('');
    try{return {ok:true,...await mutation.mutateAsync({path,body,etag})} as {ok:true;data:T;etag:string|null};}
    catch(e){setError(e instanceof Error?e.message:String(e));return {ok:false} as const;}
    finally { mutation.reset(); }
  }
  return {pending,error,perform};
}
