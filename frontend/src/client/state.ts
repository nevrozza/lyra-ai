import {useQuery,useMutation,useIsMutating,QueryClient} from '@tanstack/react-query';
import {useState} from 'react';
import {clientRequest} from './api';
import type {Status} from './types';
export const clientQueries=new QueryClient({defaultOptions:{queries:{retry:false,refetchOnWindowFocus:false,staleTime:1500,gcTime:30000},mutations:{retry:false,networkMode:'always',gcTime:0}}});
const statusKey=['client-owner','status'];
export function useStatus(poll=false){
  return useQuery({queryKey:statusKey,queryFn:({signal})=>clientRequest<Status>('/local/status',undefined,AbortSignal.any([signal,AbortSignal.timeout(6000)])),networkMode:'always',refetchInterval:poll?2000:false,refetchIntervalInBackground:poll,refetchOnWindowFocus:poll?'always':false,refetchOnReconnect:poll?'always':false,enabled:poll,refetchOnMount:false});
}
export function useClientAction(channel='control'){
  const key=['client-owner','action',channel];
  const pending=useIsMutating({mutationKey:key})>0;
  const [error,setError]=useState('');
  const mutation=useMutation({mutationKey:key,mutationFn:({path,body}:{path:string;body:unknown})=>clientRequest<unknown>(path,body),retry:false,gcTime:0,
    onSettled:async()=>{if(channel!=='token')await clientQueries.invalidateQueries({queryKey:statusKey});}});
  async function perform<T=void>(path:string,body:unknown){
    if(clientQueries.isMutating({mutationKey:key}))return {ok:false} as const;
    setError('');
    try{return {ok:true,data:await mutation.mutateAsync({path,body}) as T} as const;}
    catch(e){setError(e instanceof Error?e.message:String(e));return {ok:false} as const;}
    finally{mutation.reset();}
  }
  return {pending,error,perform};
}
// On a failed read keep no actionable approvals from a previous snapshot.
export function currentStatus(query:ReturnType<typeof useStatus>){return query.isError?undefined:query.data;}
