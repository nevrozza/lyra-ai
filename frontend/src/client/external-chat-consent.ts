import type {Status} from './types';
import type {ProjectTarget} from './project-targets';

type Mode='chat'|'work';
type Destination=Pick<ProjectTarget,'id'|'kind'>;
type ConsentStorage=Pick<Storage,'getItem'|'setItem'>;

// UI acknowledgement only: all server-side project and node permissions
// remain in force. Work and Chat disclose different data, so keep them
// separate. Model changes within the same destination do not change consent.
export function externalChatConsentKey(status:Status|undefined,projectId:string,chatId:string,destination:Destination,mode:Mode):string|undefined{
 if(!projectId||!chatId||!destination.id||!status||destination.kind==='compute')return undefined;
 let endpoint:string|undefined|null;
 let protocol:string|undefined;
 if(destination.kind==='api'){
  const profile=status.api_connections?.find(p=>p.id===destination.id);
  endpoint=profile?.base_url;
  protocol=profile?.protocol;
 }else{
  const session=status.webui_session;
  if(!session?.signed_in||session.node_id&&session.node_id!==destination.id)return undefined;
  endpoint=session.origin;
 }
 // If destination identity is incomplete, ask rather than caching a
 // broader acknowledgement which could apply to a different endpoint.
 if(!endpoint)return undefined;
 return 'lyra.client.external-chat-consent.v1:'+JSON.stringify([projectId,chatId,destination.kind,destination.id,endpoint,protocol??'',mode]);
}

const acknowledged=new Set<string>();
export function hasExternalChatConsent(key:string|undefined,storage?:ConsentStorage):boolean{
 if(!key)return false;
 if(acknowledged.has(key))return true;
 try{return (storage??globalThis.localStorage)?.getItem(key)==='1';}catch{return false;}
}
export function rememberExternalChatConsent(key:string|undefined,storage?:ConsentStorage):void{
 if(!key)return;
 acknowledged.add(key);
 try{(storage??globalThis.localStorage)?.setItem(key,'1');}catch{/* Still remember during this UI lifetime. */}
}
