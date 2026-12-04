// Labels are presentation only. Never feed them back to inference or routing.
// The assignment's saved override is authoritative; never substitute the
// current composer's setting or guess an unreported provider default.
export function thinkingModeLabel(nodeId:string,mode?:string|null):string|undefined{
 if(mode)return 'Thinking · '+mode;
 return nodeId.startsWith('pc:')?'Thinking · по умолчанию':undefined;
}
export function modelLabel(id:string,labels?:Record<string,string>|null):string{
 const label=labels&&Object.hasOwn(labels,id)?labels[id]:undefined;
 return typeof label==='string'&&label.trim()?label:id.replace(/^rustingstrata::/,'');
}
