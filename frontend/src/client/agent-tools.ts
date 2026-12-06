import {useMutation,useIsMutating,useQuery} from '@tanstack/react-query';
import {useState} from 'react';
import {clientOwnerRequest,clientOwnerWritable} from './api';
import {clientQueries} from './state';
export const toolKey=(name:string)=>['client-owner','agents',name] as const;
export const toolWritable=clientOwnerWritable;
export function toolRequest<T>(path:string,options:{body?:unknown;etag?:string;signal?:AbortSignal}={}){
 return clientOwnerRequest<T>('/local'+path,options);
}
export function useTool<T>(name:string,path:string,enabled=true){
 return useQuery({queryKey:toolKey(name),enabled:enabled&&toolWritable(),queryFn:({signal})=>toolRequest<T>(path,{signal}),gcTime:0,refetchInterval:name==='skills'?5000:false});
}
export function useToolMutation(name:string){
 const key=['client-owner','agent-mutation',name];
 const pending=useIsMutating({mutationKey:key})>0;
 const [error,setError]=useState('');
 const mutation=useMutation({mutationKey:key,retry:false,gcTime:0,
   mutationFn:({path,body,etag}:{path:string;body?:unknown;etag?:string})=>toolRequest<unknown>(path,{body,etag}),
   onSettled:async()=>{await Promise.all([clientQueries.invalidateQueries({queryKey:toolKey(name)}),...(name==='skills'?[clientQueries.invalidateQueries({queryKey:toolKey('skills-groups')})]:[])]);}});
 async function perform<T=void>(path:string,body?:unknown,etag?:string){
  if(clientQueries.isMutating({mutationKey:key}))return {ok:false} as const;
  setError('');
  try{return {ok:true,...await mutation.mutateAsync({path,body,etag})} as {ok:true;data:T;etag:string|null};}
  catch(e){setError(e instanceof Error?e.message:String(e));return {ok:false} as const;}
  finally{mutation.reset();}
 }
 return {pending,error,perform};
}
