export type TreePreferences<T extends string|number> = Record<string,T[]|undefined>;
export function readTreePreferences<T extends string|number>(saved:string|null,kind:'number'|'string'):TreePreferences<T>{
  try{
    const value:unknown=JSON.parse(saved??'null');
    if(!value||typeof value!=='object'||Array.isArray(value))return {};
    return Object.fromEntries(Object.entries(value).filter(([scope,items])=>scope!=='__proto__'&&scope!=='constructor'&&scope!=='prototype'&&Array.isArray(items)).map(([scope,items])=>[scope,[...new Set((items as unknown[]).filter((item):item is T=>kind==='number'?typeof item==='number'&&Number.isSafeInteger(item)&&item>=0:typeof item==='string'&&/^\d+\/\d+$/.test(item)))]]));
  }catch{return {};}
}
export function toggleTreeItem<T extends string|number>(state:TreePreferences<T>,scope:string,item:T):TreePreferences<T>{
  const previous=Object.hasOwn(state,scope)?state[scope]??[]:[];
  const next=previous.includes(item)?previous.filter(value=>value!==item):[...previous,item];
  const result={...state};
  if(next.length)result[scope]=next;else delete result[scope];
  return result;
}
