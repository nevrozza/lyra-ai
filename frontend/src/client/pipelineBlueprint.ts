// Module boundaries are presentation metadata only. Never change plan order or dependencies.
export function pipelineModules<T extends {id:string}>(label:string,steps:T[],modules?:{label:string;steps:string[]}[]){
 const fallback=[{label,steps:steps.map((step,index)=>({step,index}))}];
 if(!Array.isArray(modules)||!modules.length)return fallback;
 if(modules.some(m=>!m||typeof m.label!=='string'||!Array.isArray(m.steps)||!m.steps.length))return fallback;
 const ids=modules.flatMap(m=>m.steps);
 if(ids.length!==steps.length||ids.some((id,i)=>id!==steps[i].id))return fallback;
 let index=0;
 return modules.map(m=>({label:m.label,steps:m.steps.map(()=>{const i=index++;return {step:steps[i],index:i};})}));
}
