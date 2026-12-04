import type {Delegation,Message} from '../api/types';
export type ToolPreview=NonNullable<Delegation['live_tools']>[number]&{kind?:'tool';status:string;result?:string;result_truncated?:boolean};
export type TimelineRow=ToolPreview|{id:string;kind:'thinking'|'text';body?:string;body_truncated?:boolean;phase:string};
export function workTimeline(rows:TimelineRow[],model:string,requestId:string,live:boolean,usage?:Message['usage']){
 const entries:Message[]=[];
 const liveTools:Record<string,ToolPreview>=Object.create(null);
 for(const row of rows){
  const id=requestId+':'+row.id;
  if('name' in row){
   if(live&&row.phase!=='returned')liveTools[id]={...row,id};
   const args=row.preview===undefined?(row.preview_truncated?'… (вывод сокращён)':undefined):row.preview+(row.preview_truncated?'\n… (вывод сокращён)':'');
   entries.push({role:'tool',text:'',tool:{id,name:row.name,target:row.target,status:row.status,generation_ms:row.generation_ms,execution_ms:row.execution_ms,wire_stream:row.wire_stream,arguments:args,result:row.result??(row.result_truncated?'Результат сокращён для хранения.':undefined)}});
  }else{
   const body=(row.body??'')+(row.body_truncated?'\n… (вывод сокращён)':'');
   entries.push({role:'assistant',request_id:id,model,text:row.kind==='text'?body:'',thinking:row.kind==='thinking'?body:undefined});
  }
 }
 if(!live&&usage){
  const last=entries.at(-1);
  if(last?.role==='assistant')last.usage=usage;
 }
 return {entries,liveTools};
}
