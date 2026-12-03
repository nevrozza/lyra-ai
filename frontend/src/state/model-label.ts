// Labels are presentation only. Never feed them back to inference or routing.
export function modelLabel(id:string,labels?:Record<string,string>|null):string{
 const label=labels&&Object.hasOwn(labels,id)?labels[id]:undefined;
 return typeof label==='string'&&label.trim()?label:id.replace(/^rustingstrata::/,'');
}
