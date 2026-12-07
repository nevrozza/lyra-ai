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

/** Never guess between multiple compatible ports or replace a stale explicit choice. */
export function chooseUnique<T>(choices:T[],selected:string,key:(item:T)=>string):T|undefined{
 return selected?choices.find(item=>key(item)===selected):choices.length===1?choices[0]:undefined;
}
/** Only an unambiguous local Compute is eligible for automatic assignment. */
export function soleLocalSource(nodes:{id:string}[]):string{
 return nodes.length===1&&!nodes[0].id.startsWith('api:')?nodes[0].id:'';
}
