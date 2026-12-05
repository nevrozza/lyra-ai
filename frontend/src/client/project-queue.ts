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

/** Expanded parents leave status to their children. Waiting is static, never busy. */
export type ProjectTreeState='busy'|'error'|'queued'|'done'|'';
export function projectTreeState(states:readonly string[],expanded=false):ProjectTreeState{
 if(expanded)return '';
 if(states.some(s=>['unknown','attention','failed','blocked','interrupted','incomplete','cancelled','context_full','output_limit'].includes(s)))return 'error';
 if(states.some(s=>s==='running'||s==='stopping'))return 'busy';
 if(states.includes('queued'))return 'queued';
 return states.includes('completed')?'done':'';
}

/** Persisted lists arrive in insertion order. Reverse a copy only for newest-first tree levels. */
export function newestFirst<T>(rows:readonly T[]):T[]{
 return [...rows].reverse();
}

type OrderedRow={creation_order?:number};
type GroupMember=OrderedRow&{group_id?:string|null};

/** Root entries share one creation order. For legacy data lacking a cross-type
 * order, preserve the previous section order and reverse insertion order. */
export function orderedTreeRoots<C extends GroupMember,G extends OrderedRow&{id:string}>(chats:readonly C[],groups:readonly G[]){
 const groupIds=new Set(groups.map(group=>group.id));
 const roots=[
  ...newestFirst(chats.filter(chat=>!chat.group_id||!groupIds.has(chat.group_id))).map(chat=>({kind:'chat' as const,chat,order:chat.creation_order??0})),
  ...newestFirst(groups).map(group=>({kind:'group' as const,group,order:group.creation_order??0})),
 ];
 return roots.sort((a,b)=>b.order-a.order);
}

export function orderedTreeChats<C extends GroupMember,G extends OrderedRow&{id:string}>(chats:readonly C[],groups:readonly G[]):C[]{
 return orderedTreeRoots(chats,groups).flatMap(root=>root.kind==='chat'?[root.chat]:chats.filter(chat=>chat.group_id===root.group.id));
}
