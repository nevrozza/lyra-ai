import type {Catalog,Message,Chat} from '../api/types';
import {newestFirst} from '../client/project-queue';
type Turn={request_id:string;mode:'chat'|'work';status:string;model:string;prompt:string;text:string;reasoning:string;error:string;usage?:{prompt_tokens?:number;completion_tokens?:number};tools?:{name:string;phase:string}[]};
type ChatRow={id:string;name:string;group_id?:string|null;mode:'chat'|'work';status:string;turns:Turn[]};
type Snapshot={projects:{id:string;name:string;groups:{id:string;name:string}[];chats:ChatRow[]}[];truncated:boolean};
export type MirrorEnvelope={epoch:string;device:string;snapshot:Snapshot};
export type MirrorProjection={catalog:Catalog;histories:Record<number,Message[]>;active:number;truncated:boolean};
export function projectMirror(snapshot:Snapshot,ids:Map<string,number>):MirrorProjection{
 const get=(key:string)=>{let id=ids.get(key);if(id===undefined){id=ids.size+1;ids.set(key,id);}return id;};
 const histories:Record<number,Message[]>={};let active=0;
 const projects=newestFirst(snapshot.projects).map(project=>{
   const groups=new Set(project.groups.map(group=>group.id));
   const orderedChats=[
     ...newestFirst(project.chats.filter(chat=>!chat.group_id||!groups.has(chat.group_id))),
     ...newestFirst(project.groups).flatMap(group=>project.chats.filter(chat=>chat.group_id===group.id)),
   ];
   const sessions:Chat[]=orderedChats.map(chat=>{
     const id=get('chat:'+project.id+':'+chat.id),messages:Message[]=[];
     const status=chat.status==='stopping'?'running':chat.status;
     if(status==='running'||status==='queued')active++;
     for(const turn of chat.turns){
       messages.push({role:'user',text:turn.prompt,request_id:turn.request_id});
       if(turn.reasoning)messages.push({role:'assistant',text:'',thinking:turn.reasoning,model:turn.model});
       for(const [index,tool] of (turn.tools??[]).entries())messages.push({role:'assistant',text:'',tool:{id:turn.request_id+':'+index,name:tool.name,status:tool.phase==='returned'?'completed':'pending'}});
       const label:Record<string,string>={running:'Модель отвечает…',stopping:'Останавливается…',queued:'В очереди',unknown:'Исход неизвестен',attention:'Требует внимания',failed:'Ошибка',blocked:'Заблокировано',cancelled:'Отменено',completed:'Готово',interrupted:'Прервано',incomplete:'Неполный ответ'};
       messages.push({role:'assistant',text:turn.text||turn.error||label[turn.status]||turn.status,model:turn.model,usage:{input_tokens:turn.usage?.prompt_tokens,output_tokens:turn.usage?.completion_tokens}});
     }
     histories[id]=messages;
     const group=project.groups.find(g=>g.id===chat.group_id);
     return {id,name:chat.name,mode:chat.mode,group:group?{id:get('group:'+project.id+':'+group.id),name:group.name}:undefined,job:{status,model:chat.turns.at(-1)?.model}};
   });
   return {id:get('project:'+project.id),name:project.name,folders:[],sessions};
 });
 return {catalog:{projects},histories,active,truncated:snapshot.truncated};
}
