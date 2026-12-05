import type {ClientBatch} from './types';

export function projectBatches(batches:readonly ClientBatch[],projectId:string){
 return batches.filter(batch=>batch.client_project_id===projectId);
}
export function projectQueueAttention(batches:readonly ClientBatch[]){
 return batches.reduce((count,batch)=>count+batch.tasks.filter(t=>t.status==='unknown'||t.status==='attention').length,0);
}
export function projectQueueSummary(batches:readonly ClientBatch[]){
 const tasks=batches.flatMap(b=>b.tasks);
 return {active:tasks.filter(t=>t.status==='running').length,waiting:tasks.filter(t=>t.status==='queued').length,attention:projectQueueAttention(batches),total:tasks.length};
}
export function orphanProjectIds(batches:readonly ClientBatch[],projectIds:readonly string[]){
 const known=new Set(projectIds);
 return [...new Set(batches.map(b=>b.client_project_id).filter(id=>!known.has(id)))];
}

/** A queued chat is idle. Parent rows only animate when their children are hidden. */
export function projectTreeState(states:readonly string[],expanded=false):'busy'|'error'|'done'|''{
 if(states.some(s=>s==='running'||s==='stopping'))return expanded?'':'busy';
 if(states.some(s=>['unknown','attention','failed','blocked','interrupted','incomplete','cancelled'].includes(s)))return 'error';
 if(states.includes('queued'))return '';
 return states.includes('completed')?'done':'';
}

/** Persisted lists arrive in insertion order. Reverse a copy only for newest-first tree levels. */
export function newestFirst<T>(rows:readonly T[]):T[]{
 return [...rows].reverse();
}

/** Root chats and groups are newest-first; group members keep insertion order. */
export function orderedTreeChats<T extends {group_id?:string|null}>(chats:readonly T[],groups:readonly {id:string}[]):T[]{
 const groupIds=new Set(groups.map(group=>group.id));
 return [
  ...newestFirst(chats.filter(chat=>!chat.group_id||!groupIds.has(chat.group_id))),
  ...newestFirst(groups).flatMap(group=>chats.filter(chat=>chat.group_id===group.id)),
 ];
}
