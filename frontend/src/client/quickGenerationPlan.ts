type Scalar=string|number|boolean;
type OperationSnapshot={id:string;revision:string;label:string;output_media_types:string[]};
type Submission={kind:'registered';operation_id:string;revision:string;values:Record<string,Scalar>}|{kind:'client';graph:unknown;revision:string};
export function quickGenerationPlan(runId:string,label:string,submission:Submission,operation?:OperationSnapshot){
 const title=label.trim()||(submission.kind==='registered'?operation?.label:'Свой workflow')||'Генерация';
 if(new TextEncoder().encode(title).length>256)throw new Error('Название слишком длинное.');
 const common={schema_version:1,id:runId,revision:runId,label:title};
 if(submission.kind==='registered'){
  if(!operation||operation.id!==submission.operation_id||operation.revision!==submission.revision)throw new Error('Workflow изменился. Обнови каталог.');
  return {...common,registered_operations:[operation],steps:[{id:'generate',label:operation.label,action:{
   kind:'generate',source:'source',operation:operation.id,revision:operation.revision,
   inputs:Object.fromEntries(Object.entries(submission.values).map(([field,value])=>[field,{kind:'literal',value}]))
  }}]};
 }
 const graph=submission.graph as {policy?:string;outputs?:{media_type:string}[]};
 const media=graph?.policy==='installed_nodes_v1'?[...new Set((graph.outputs??[]).map(o=>o.media_type))]:['image/png'];
 if(!media.length||media.some(m=>typeof m!=='string'))throw new Error('Workflow не объявляет выходные файлы.');
 const op={id:'quick-graph',revision:submission.revision,label:'Custom workflow',fields:[],output_media_types:media};
 return {...common,graph_templates:[{operation:op,graph:submission.graph,fixed_graph:true,bindings:{}}],
  steps:[{id:'generate',label:'Свой workflow',action:{kind:'generate',source:'source',operation:op.id,revision:op.revision,inputs:{}}}]};
}
