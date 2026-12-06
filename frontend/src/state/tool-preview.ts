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
  // Follow the most recently emitted replacement field, including multi-edit
  // calls, rather than freezing on the first oldText/newText pair.
  const latest=tool.name==='edit'?[...raw.matchAll(/(?:^|[,{])\s*"(oldText|newText)"\s*:\s*"/g)].at(-1):undefined;
  const field=latest?.[1] as 'oldText'|'newText'|undefined;
  const replacement=field&&latest?.index!==undefined?partialString(raw.slice(latest.index),field):undefined;
  const text=tool.name==='write'?partialString(raw,'content')??'':tool.name==='edit'?replacement??'':raw;
  return {target,text,label:tool.name==='write'?'Содержимое файла':tool.name==='edit'?(field==='newText'?'Стало':'Было'):'Аргументы'};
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
  }:clipped&&partialString(source,'newText')!==undefined?{total:1,replacements:[{before:partialString(source,'oldText')??'',after:partialString(source,'newText')??'',truncated:true}]}:undefined)):undefined;
  const outputClipped=tool.result?.endsWith(marker)??false;
  return {target,text,edit,args,truncated:tool.write_preview?.truncated??(clipped||!args),
    output:outputClipped?tool.result!.slice(0,-marker.length):tool.result,outputClipped};
}

export function codeLanguage(path:string){
 const name=path.split(/[\\/]/).pop()?.toLowerCase()??'';
 if(name==='dockerfile')return 'Dockerfile';if(name==='makefile')return 'Makefile';
 const ext=name.split('.').pop()??'';
 const names:Record<string,string>={js:'JavaScript',jsx:'JSX',mjs:'JavaScript',ts:'TypeScript',tsx:'TSX',html:'HTML',htm:'HTML',css:'CSS',scss:'SCSS',json:'JSON',rs:'Rust',py:'Python',kt:'Kotlin',kts:'Kotlin',java:'Java',swift:'Swift',cpp:'C++',cc:'C++',hpp:'C++',h:'C/C++',c:'C',cs:'C#',go:'Go',md:'Markdown',yaml:'YAML',yml:'YAML',toml:'TOML',xml:'XML',svg:'SVG',sh:'Shell',ps1:'PowerShell',sql:'SQL',gd:'GDScript'};
 return Object.hasOwn(names,ext)?names[ext]:'Текст';
}
export function toolFields(tool:ToolTrace,args:Record<string,unknown>|undefined){
 const fields:[string,string][]=[];const a=args??{};
 function field(label:string,value:unknown){if((typeof value==='string'||typeof value==='number'||typeof value==='boolean')&&value!=='')fields.push([label,String(value)]);}
 const positive=(n:unknown):n is number=>typeof n==='number'&&Number.isSafeInteger(n)&&n>0;
 switch(tool.name){
 case 'read':if(positive(a.limit)){const from=positive(a.offset)?a.offset:1;field('Запрошено','Строки '+from+'–'+(from+a.limit-1));}else if(positive(a.offset))field('Запрошено','С строки '+a.offset);break;
 case 'copy_skill_resource':field('Скилл',a.skill);field('Источник',a.source);break;
 case 'ls':field('Лимит',a.limit);break;
 case 'find':case 'grep':field('Запрос',a.pattern);field('Папка',a.path);field('Фильтр',a.glob);if(a.ignoreCase===true)field('Регистр','Не учитывать');if(a.literal===true)field('Поиск','Точное совпадение');field('Контекст',a.context);field('Лимит',a.limit);break;
 case 'finish_task':field('Итог',a.status==='completed'?'Завершено':a.status==='blocked'?'Заблокировано':a.status);break;
 case 'write':case 'edit':case 'mkdir':case 'run_command':case 'start_background_command':case 'bash':break;
 default:for(const [key,value] of Object.entries(a))field(key,value);
 }return fields;
}
export function toolSuccess(tool:ToolTrace,output:string|undefined){
 if(tool.status!=='ok')return undefined;
 if(tool.name==='mkdir'&&/^Directory ready: [^\n]+$/.test(output??''))return 'Каталог готов';
 if(/^Updated [^\n]+$/.test(output??''))return ({write:'Файл записан',edit:'Изменения сохранены',copy_skill_resource:'Ресурс скопирован'} as Record<string,string>)[tool.name];
 if(tool.name==='finish_task'&&output==='Outcome recorded.')return 'Итог сохранён';
}

const actionLabels:Record<string,string>={read:'Чтение файла',read_image_quality:'Качество изображения',list_work_images:'Изображения чата',write:'Запись файла',edit:'Изменение файла',ls:'Просмотр папки',mkdir:'Создание папки',delete:'Удаление',prepare_write:'Подготовка изменений',grep:'Поиск по содержимому',find:'Поиск файлов',load_skill:'Чтение скилла',search_skills:'Поиск скиллов',copy_skill_resource:'Копирование ресурса',run_sandboxed_check:'Проверка проекта',run_sandboxed_build:'Сборка проекта',terminal_exec:'Терминал',terminal_poll:'Статус терминала',terminal_read:'Чтение вывода',terminal_stdin:'Ввод в терминал',terminal_stop:'Остановка команды',terminal_list:'Сессии терминала',terminal_forget:'Очистка сессии',run_command:'Выполнение команды',start_background_command:'Фоновая команда',bash:'Выполнение команды',call_mcp_tool:'Вызов MCP',list_mcp_tools:'Просмотр MCP',mcp_diagnostics:'Доступность MCP',read_group_context:'Чтение контекста группы',update_group_context:'Обновление контекста группы',finish_task:'Завершение задачи',codemode:'Пакет действий'};
export function actionLabel(name:string){return actionLabels[name]??'Действие · '+name;}
/** Compact identity for collapsed groups and status lines. Never inspect MCP payloads. */
export function actionIdentity(tool:{name:string;target?:string}){
 return tool.name==='call_mcp_tool'&&tool.target?'MCP · '+tool.target:actionLabel(tool.name);
}
export function actionSummary(tools:{name:string;target?:string}[],limit=2){
 const labels=[...new Set(tools.map(actionIdentity))];
 const shown=limit>0?labels.slice(-limit):[];
 return [...shown,...(labels.length>shown.length?['ещё '+(labels.length-shown.length)]:[])].join(' · ');
}


// Do not substitute argument generation or total round latency for tool execution.
export function toolExecutionDuration(ms:number|null|undefined):string|undefined {
 if(typeof ms!=='number'||!Number.isFinite(ms)||ms<0)return undefined;
 return ms<1000?Math.round(ms)+' мс':(ms/1000).toFixed(1).replace('.',',')+' с';
}
