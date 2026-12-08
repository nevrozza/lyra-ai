import type {Delegation,Message,ReadRequestTrace,TerminalPreview,WorkImageAsset,WorkImageScope} from '../api/types';
export type ToolPreview=NonNullable<Delegation['live_tools']>[number]&{kind?:'tool';status:string;result?:string;result_truncated?:boolean;terminal?:TerminalPreview;image_assets?:WorkImageAsset[];image_assets_omitted?:boolean;image_model_omitted?:number};
export type InferenceDiagnostic={id:string;kind:'inference';phase:'returned';round:number;diagnostic:unknown};
export type RecoveryRow={id:string;kind:'recovery';phase:'returned';round:number;status:'recovering'|'reloaded'|'failed'|'skipped'};
export type TimelineRow=RecoveryRow|InferenceDiagnostic|ToolPreview|{id:string;kind:'thinking'|'text';body?:string;body_truncated?:boolean;phase:string};
export function workTimeline(rows:TimelineRow[],model:string,requestId:string,live:boolean,usage?:Message['usage'],imageScope?:WorkImageScope){
 const entries:Message[]=[];
 const liveTools:Record<string,ToolPreview>=Object.create(null);
 // Consecutive reads of the same exact path are one visual action, even
 // when the model reasons between pages. Other tools or visible assistant
 // messages start a new action. The original trace is never modified.
 let readGroup:{target:string;message:Message;requests:ReadRequestTrace[]}|undefined;
 for(const row of rows){
  if(row.kind==='inference')continue;
  const id=requestId+':'+row.id;
  if(row.kind==='recovery'){
   readGroup=undefined;
   const body=row.status==='reloaded'?'Скорость модели снизилась. Модель перезагружена; проверяем скорость на последующих запросах.':row.status==='failed'?'Не удалось автоматически перезагрузить модель.':row.status==='skipped'?'Автоматическая перезагрузка модели пропущена.':live?'Обнаружено замедление · перезагружаем модель…':'Перезагрузка модели не подтверждена.';
   entries.push({role:'system',request_id:id,text:'Lyra Compute · '+body});
   continue;
  }
  if('name' in row){
   const args=row.preview===undefined?(row.preview_truncated?'… (вывод сокращён)':undefined):row.preview+(row.preview_truncated?'\n… (вывод сокращён)':'');
   const result=row.result??(row.result_truncated?'Результат сокращён для хранения.':undefined);
   const terminal=row.terminal?{...row.terminal,status:!live&&row.terminal.status==='running'?'unknown':row.terminal.status,approval_id:live?row.terminal.approval_id:undefined}:undefined;
   const status=terminal?terminal.status==='running'?'pending':terminal.status==='exited'?(terminal.exit_code===0?'ok':'error'):terminal.status==='stopped'?'cancelled':terminal.status==='unknown'?'unknown':'error':row.status;
   const message:Message={role:'tool',text:'',tool:{id,name:row.name,target:row.target,status,generation_ms:row.generation_ms,execution_ms:row.execution_ms,wire_stream:row.wire_stream,arguments:args,result,terminal,image_assets:row.image_assets,image_assets_omitted:row.image_assets_omitted,image_model_omitted:row.image_model_omitted,image_scope:imageScope}};
   // A partial argument string can contain only the beginning of a path.
   // Do not merge a generating preview until its exact path is known.
   let exactPath=false;
   if(row.name==='read'&&row.target){
    try{exactPath=JSON.parse(row.preview??'{}').path===row.target;}catch{}
    if(row.phase!=='generating')exactPath=true;
   }
   if(exactPath){
    const request:ReadRequestTrace={id,phase:row.phase,status:row.status,arguments:args,result,execution_ms:row.execution_ms};
    if(readGroup?.target===row.target){
     const group=readGroup;
     group.requests.push(request);
     const tool=group.message.tool!;
     tool.read_requests=[...group.requests];
     if(row.image_assets?.length)tool.image_assets=[...(tool.image_assets??[]),...row.image_assets];
     if(row.image_assets_omitted)tool.image_assets_omitted=true;
     if(row.image_model_omitted)tool.image_model_omitted=(tool.image_model_omitted??0)+row.image_model_omitted;
     tool.status=group.requests.some(r=>r.status==='error')?'error':group.requests.some(r=>r.status==='unknown')?'unknown':group.requests.some(r=>r.phase!=='returned')?(live?'pending':'unknown'):row.status;
     const times=group.requests.map(r=>r.execution_ms).filter((ms):ms is number=>typeof ms==='number');
     tool.execution_ms=times.length?times.reduce((a,b)=>a+b,0):undefined;
     // Keep the first action ID stable while new requests arrive.
     if(live&&row.phase!=='returned')liveTools[tool.id]={...row,id:tool.id,read_requests:tool.read_requests};
     continue;
    }
    readGroup={target:row.target,message,requests:[request]};
   }else if(row.name!=='read'||row.phase!=='generating'){readGroup=undefined;}
   if(live&&!terminal&&row.phase!=='returned')liveTools[id]={...row,id};
   entries.push(message);
  }else{
   if(row.kind==='text')readGroup=undefined;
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
