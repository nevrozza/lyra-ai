import type {ToolTrace} from '../api/types';

const marker='\n… (вывод сокращён)';
// Display-only JSON string recovery, including escaped and partial content.
export function partialString(raw:string,field:'path'|'content'|'oldText'|'newText'){
  const match=new RegExp('(?:^|[,{])\\s*"'+field+'"\\s*:\\s*"').exec(raw);
  if(!match)return undefined;
  const start=match.index+match[0].length;
  let end=start,escaped=false;
  for(;end<raw.length;end++){
    const ch=raw[end];
    if(escaped){escaped=false;continue;}
    if(ch==='\\'){escaped=true;continue;}
    if(ch==='"'){try{return JSON.parse(raw.slice(start-1,end+1)) as string;}catch{return undefined;}}
  }
  const prefix=raw.slice(start,end);
  for(let cut=0;cut<=Math.min(6,prefix.length);cut++){
    try{return JSON.parse('"'+prefix.slice(0,prefix.length-cut)+'"') as string;}catch{}
  }
}
function parseArgs(raw:string):Record<string,unknown>|undefined {
  try{const parsed=JSON.parse(raw);return parsed&&typeof parsed==='object'&&!Array.isArray(parsed)?parsed:undefined;}catch{return undefined;}
}
export function livePreview(tool:{name:string;target?:string;preview?:string}){
  const raw=tool.preview??'';
  const target=tool.target||partialString(raw,'path')||'';
  const before=tool.name==='edit'?partialString(raw,'oldText'):undefined;
  const after=tool.name==='edit'?partialString(raw,'newText'):undefined;
  const text=tool.name==='write'?partialString(raw,'content')??'':tool.name==='edit'?after??before??'':raw;
  return {target,text,label:tool.name==='write'?'Содержимое файла':tool.name==='edit'?(after!==undefined?'Стало':'Было'):'Аргументы'};
}
export function savedPreview(tool:ToolTrace){
  const raw=tool.arguments??'';
  const clipped=raw.endsWith(marker);
  const source=clipped?raw.slice(0,-marker.length):raw;
  const args=parseArgs(source);
  const target=tool.target||(typeof args?.path==='string'?args.path:partialString(source,'path'))||'';
  const text=tool.name==='write'?(tool.write_preview?.text??(typeof args?.content==='string'?args.content:partialString(source,'content'))):undefined;
  const edit=tool.name==='edit'?(tool.edit_preview??(Array.isArray(args?.edits)?{
    total:args.edits.length,replacements:args.edits.filter(item=>item&&typeof item.oldText==='string'&&typeof item.newText==='string').slice(0,8).map(item=>({before:item.oldText as string,after:item.newText as string,truncated:false}))
  }:undefined)):undefined;
  const outputClipped=tool.result?.endsWith(marker)??false;
  return {target,text,edit,args,truncated:tool.write_preview?.truncated??(clipped||!args),
    output:outputClipped?tool.result!.slice(0,-marker.length):tool.result,outputClipped};
}
