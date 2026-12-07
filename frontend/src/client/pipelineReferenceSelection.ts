export type ReferenceSource={root_id:string;path:string;format:{media_type:string;extension:string}};
export type ReferencePin={asset_id:string;source:ReferenceSource};

export function sameReference(a:ReferenceSource,b:ReferenceSource):boolean{
 return a.root_id===b.root_id&&a.path===b.path;
}

// Keep the original order and append only newly selected paths.
export function appendReferenceSources(current:ReferenceSource[],added:ReferenceSource[]):ReferenceSource[]{
 const next=[...current];
 for(const source of added)if(!next.some(old=>sameReference(old,source)))next.push(source);
 return next;
}

// Digests are the actual asset identities. Preserve existing pins instead of
// silently refreshing their bytes when a path is selected again.
export function appendReferencePins(current:ReferencePin[],added:ReferencePin[],limit:number):ReferencePin[]{
 const next=[...current];
 for(const pin of added){
  const existing=next.find(old=>sameReference(old.source,pin.source));
  if(existing){
   if(existing.asset_id!==pin.asset_id)throw new Error('Файл изменился. Удали прежний референс и добавь его заново: '+pin.source.path);
   continue;
  }
  if(!next.some(old=>old.asset_id===pin.asset_id))next.push(pin);
 }
 if(next.length>limit)throw new Error('Получится '+next.length+' файлов, а этап поддерживает до '+limit+'. Убери лишние референсы и попробуй снова.');
 return next;
}

export function moveReference<T>(items:T[],index:number,offset:number):T[]{
 const target=index+offset;
 if(index<0||index>=items.length||target<0||target>=items.length)return items;
 const next=[...items];
 [next[index],next[target]]=[next[target],next[index]];
 return next;
}
