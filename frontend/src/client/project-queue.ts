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
