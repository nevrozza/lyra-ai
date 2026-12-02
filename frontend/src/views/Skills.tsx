import { useState,useRef } from 'react';
import { useConnection } from '../state/connections';
import { useTool,useToolMutation } from '../state/tools';
import { toolWritable } from '../api/tools';
import { QueryState } from '../components/QueryState';
import { Switch } from '../components/Switch';
import { Dialog } from './ProjectActions';
import { Markdown } from '../components/Markdown';
interface Skill{name:string;description:string;enabled:boolean;builtin:boolean;role_template:boolean;package_files?:number;package_bytes?:number}
interface Entry{path:string;file:File}
function fileData(file:File):Promise<string>{
  return new Promise((resolve,reject)=>{const reader=new FileReader();reader.onload=()=>resolve(String(reader.result).split(',',2)[1]??'');reader.onerror=()=>reject(new Error('Не удалось прочитать '+file.name));reader.readAsDataURL(file);});
}
export function Skills(){
  const query=useTool<Skill[]>('skills','/skills');
  const action=useToolMutation('skills');
  const run=useConnection(state=>state.local);
  const [importing,setImporting]=useState(false);
  const disabled=!toolWritable()||action.pending||query.isError;
  const running=Boolean(run?.delegated_model||Object.keys(run?.delegations??{}).length);
  const skills=query.data?.data??[];
  const groups=[{name:'Пользовательские',items:skills.filter(s=>!s.builtin&&!s.role_template)},{name:'Встроенные',items:skills.filter(s=>s.builtin&&!s.role_template)},{name:'Ролевые',items:skills.filter(s=>s.role_template)}];
  return <section className="panel"><header className="panel-header"><h2>Скиллы</h2><button className="unload" disabled={disabled} onClick={()=>setImporting(true)}>＋ Добавить</button></header>
    <div className="panel-body react-editor-body">
      <QueryState data={query.data} pending={query.isPending} error={query.error}>
        {groups.map(group=><details key={group.name} open={group.name==='Пользовательские'?true:undefined}><summary>{group.name} · {group.items.filter(s=>s.enabled).length}/{group.items.length}</summary>
          {group.items.length===0&&<p className="secondary">Нет скиллов.</p>}
          <ul className="settings-list">{group.items.map(skill=><li className="settings-row" key={skill.name}><div className="settings-info"><strong>{skill.name}</strong><p>{skill.description}</p></div><div className="settings-actions">
            <Switch label="Включён" checked={skill.enabled} disabled={disabled} onChange={enabled=>void action.perform('/skills/enabled',{name:skill.name,enabled})}/>
            {!skill.builtin&&<button className="unload" disabled={disabled||running} onClick={()=>{if(window.confirm('Удалить скилл '+skill.name+'?'))void action.perform('/skills/remove',{name:skill.name});}}>Удалить</button>}</div></li>)}</ul>
        </details>)}
      </QueryState>
      {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
      <Agents/>
      {importing&&<SkillImport close={()=>setImporting(false)}/>}
    </div></section>;
}
function SkillImport({close}:{close():void}){
  const action=useToolMutation('skills');
  const [entries,setEntries]=useState<Entry[]>([]);
  const [folder,setFolder]=useState('');
  const [error,setError]=useState('');
  const [reading,setReading]=useState(false);
  const input=useRef<HTMLInputElement>(null);
  const directory=useRef<HTMLInputElement>(null);
  const busy=reading||action.pending;
  function choose(list:FileList|null){
    const files=Array.from(list??[]);
    if(!files.length)return;
    setFolder('');setError('');
    const next=files.map(file=>({path:file.webkitRelativePath?file.webkitRelativePath.split('/').slice(1).join('/'):file.name,file}));
    if(!next.some(entry=>entry.path==='SKILL.md')||next.length>2048||next.reduce((sum,entry)=>sum+entry.file.size,0)>16*1024*1024){
      setEntries([]);setError('Нужен SKILL.md в корне; до 2048 файлов и 16 МБ.');return;
    }
    setEntries(next);
  }
  async function install(){
    if(busy||!toolWritable())return;
    setReading(true);setError('');
    try{
      const payload=folder?{path:folder}:await (async()=>{const result:{path:string;data:string}[]=[];for(const entry of entries)result.push({path:entry.path,data:await fileData(entry.file)});return result;})();
      if((await action.perform<Skill>(folder?'/skills':'/skills/upload',payload)).ok)close();
    }catch(e){setError(e instanceof Error?e.message:String(e));}finally{setReading(false);}
  }
  return <Dialog title="Добавить скилл" busy={busy} onClose={close}>
    <input type="file" accept=".md" hidden ref={input} onChange={e=>{choose(e.target.files);e.target.value='';}}/>
    <input type="file" multiple hidden ref={node=>{if(node){node.setAttribute('webkitdirectory','');}directory.current=node;}} onChange={e=>{choose(e.target.files);e.target.value='';}}/>
    <button className="unload" disabled={busy} onClick={()=>input.current?.click()}>Выбрать SKILL.md</button>
    <button className="unload" disabled={busy} onClick={()=>directory.current?.click()}>Загрузить папку</button>
    <button className="unload" disabled={busy||!toolWritable()} onClick={async()=>{const result=await action.perform<string|null>('/projects/pick-folder');if(result.ok&&result.data){setFolder(result.data);setEntries([]);}}}>Папка на компьютере Lyra…</button>
    <p className="secondary">{folder|| (entries.length?entries.length+' файлов · '+(entries.reduce((sum,entry)=>sum+entry.file.size,0)/1024/1024).toFixed(2)+' МБ':'Выбери скилл')}</p>
    {(error||action.error)&&<p className="settings-feedback" data-error="true">{error||action.error}</p>}
    <footer><button className="unload" disabled={busy} onClick={close}>Отмена</button><button disabled={busy||!toolWritable()||(!folder&&!entries.length)} onClick={()=>void install()}>{busy?'Загрузка…':'Установить'}</button></footer>
  </Dialog>;
}
function Agents(){
  const [open,setOpen]=useState(false);
  const query=useTool<string>('agents','/skills/agents',open);
  const action=useToolMutation('agents');
  const [draft,setDraft]=useState<string>();
  const [preview,setPreview]=useState(false);
  const saved=query.data?.data;
  const value=draft??saved??'';
  return <><button className="unload" disabled={!toolWritable()} onClick={()=>{setDraft(undefined);setPreview(false);setOpen(true);}}>Редактировать AGENTS.md</button>
    {open&&<Dialog title="AGENTS.md" busy={action.pending} onClose={()=>{if(draft===undefined||draft===saved||window.confirm('Закрыть без сохранения?'))setOpen(false);}}>
      <QueryState data={saved} pending={query.isPending} error={query.error}>
        {saved!==undefined&&<><div className="react-segments"><button aria-pressed={!preview} onClick={()=>setPreview(false)}>Редактирование</button><button aria-pressed={preview} onClick={()=>setPreview(true)}>Просмотр</button></div>
          {preview?<Markdown source={value}/>:<textarea rows={15} value={value} readOnly={!toolWritable()||action.pending} onChange={e=>setDraft(e.target.value)}/>}
          <p className="secondary">{value.split('\n').length} строк · {new TextEncoder().encode(value).length} Б</p>
          <button disabled={!toolWritable()||action.pending||query.isError||draft===undefined||draft===saved} onClick={async()=>{if((await action.perform('/skills/agents',value)).ok){await query.refetch();setDraft(undefined);}}}>Сохранить</button></>}
      </QueryState>{action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </Dialog>}
  </>;
}
