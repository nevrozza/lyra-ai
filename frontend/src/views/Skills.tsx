import { CollapsiblePanel } from '../components/PanelCollapse';
import { useState,useRef,useEffect,type ReactNode } from 'react';
import { useUi } from '../state/ui';
import { useTool,useToolMutation,toolWritable } from '../client/agent-tools';
import { QueryState } from '../components/QueryState';
import { Switch } from '../components/Switch';
import { Dialog } from '../components/Dialog';
import { Markdown } from '../components/Markdown';
import { AgentToolRequests } from '../components/AgentToolRequests';
interface Skill{name:string;description:string;enabled:boolean;builtin:boolean;role_template:boolean;package_files?:number;package_bytes?:number}
interface Entry{path:string;file:File}
function fileData(file:File):Promise<string>{
  return new Promise((resolve,reject)=>{const reader=new FileReader();reader.onload=()=>resolve(String(reader.result).split(',',2)[1]??'');reader.onerror=()=>reject(new Error('Не удалось прочитать '+file.name));reader.readAsDataURL(file);});
}
export function Skills(){
  const query=useTool<Skill[]>('skills','/skills');
  const action=useToolMutation('skills');
  // Client owns packages; no Compute connection is required.
  const [importing,setImporting]=useState(false);
  const disabled=!toolWritable()||action.pending||query.isError;
  const skills=query.data?.data??[];
  const groups=[{id:'custom',name:'Кастомные скиллы',items:skills.filter(s=>!s.builtin&&!s.role_template)},{id:'builtin',name:'Встроенные скиллы',items:skills.filter(s=>s.builtin&&!s.role_template)},{id:'role',name:'Ролевые скиллы',items:skills.filter(s=>s.role_template)}];
  function rows(items:Skill[],name:string){return <ul className="settings-list" aria-label={name}>{items.map(skill=><li className="settings-row" data-enabled={skill.enabled} key={skill.name}><div className="settings-info"><strong>{skill.name}</strong>{skill.description&&<p>{skill.description}</p>}{!!skill.package_files&&<small className="secondary">{skill.package_files} файлов</small>}</div><div className="settings-actions"><Switch label="Включён" checked={skill.enabled} disabled={disabled} onChange={enabled=>void action.perform('/skills/enabled',{name:skill.name,enabled})}/>{!skill.builtin&&<button className="unload" disabled={disabled} onClick={()=>{if(window.confirm('Удалить скилл '+skill.name+'?'))void action.perform('/skills/remove',{name:skill.name});}}>Удалить</button>}</div></li>)}</ul>;}
  return <CollapsiblePanel name="skills-title" title="Скиллы" className="tool-panel" bodyClass="skills-body" actions={<button className="unload settings-add" disabled={disabled} onClick={()=>setImporting(true)}>＋ Добавить</button>}>
    <AgentToolRequests kind="skill"/>
    <QueryState data={query.data} pending={query.isPending} error={query.error}>
      {groups.filter(group=>group.id!=='role'||group.items.length).map(group=>{
        const heading=<><h3>{group.name}</h3><span className="secondary">{group.items.filter(s=>s.enabled).length}/{group.items.length}</span></>;
        return group.id==='custom'?<section className="skill-group" key={group.id}><div className="skill-group-heading">{heading}</div>{rows(group.items,group.name)}
        {!group.items.length&&<div className="empty-state empty-state-compact"><span className="empty-state-icon"><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M4 7l8-4 8 4v10l-8 4-8-4zM4 7l8 4 8-4m-8 4v10"/></svg></span><div className="empty-state-copy"><strong>Пока нет кастомных скиллов</strong><p>Добавь папку с инструкциями или файл SKILL.md.</p></div></div>}</section>:
        <SkillGroup key={group.id} name={group.id} heading={heading} initialOpen={group.id==='builtin'}>{rows(group.items,group.name)}{!group.items.length&&<p className="secondary">Нет встроенных скиллов.</p>}{group.id==='role'&&<p className="secondary skill-role-note">При отключении расширенные инструкции не загружаются. Базовая роль сохраняется.</p>}</SkillGroup>;
      })}
    </QueryState>
    <p className="secondary">Настройки хранятся на Client. В Work агент получает каталог, выбранную роль и может читать текстовые ресурсы включённых скиллов. Копирование бинарных ресурсов и выполнение скриптов пока недоступны.</p>
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    <Agents/>{importing&&<SkillImport close={()=>setImporting(false)}/>}
  </CollapsiblePanel>;
}
function SkillGroup({name,heading,children,initialOpen}:{name:string;heading:ReactNode;children:ReactNode;initialOpen:boolean}){
  const key='lyra.panel.skill-group-'+name;
  const [open,setOpen]=useState(()=>{try{const saved=localStorage.getItem(key);return saved===null?initialOpen:saved==='true';}catch{return initialOpen;}});
  const revision=useUi(state=>state.layoutRevision),seen=useRef(revision);
  useEffect(()=>{if(seen.current!==revision){seen.current=revision;setOpen(initialOpen);}},[revision,initialOpen]);
  return <details className="skill-group skill-group-disclosure" open={open} onToggle={event=>{const next=event.currentTarget.open;setOpen(next);try{localStorage.setItem(key,String(next));}catch{}}}><summary className="skill-group-heading">{heading}</summary>{children}</details>;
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
    if(!next.some(entry=>entry.path==='SKILL.md')||next.length>2048||next.reduce((sum,entry)=>sum+entry.file.size,0)>32*1024*1024){
      setEntries([]);setError('Нужен SKILL.md в корне; до 2048 файлов и 32 МиБ.');return;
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
    <p className="secondary">Для скилла с ресурсами выбери всю папку с SKILL.md. Lyra сохранит её структуру, включая шрифты, изображения и скрипты.</p><div className="skill-import-controls"><button className="unload" disabled={busy} onClick={()=>input.current?.click()}>Выбрать SKILL.md</button>
    <button className="unload" disabled={busy} onClick={()=>directory.current?.click()}>Загрузить папку</button>
    </div><label>Или абсолютный путь к папке на Client<input value={folder} disabled={busy} placeholder="/Users/me/skills/my-skill" onChange={e=>{setFolder(e.target.value);setEntries([]);}}/></label><p className="secondary">Прямой импорт с диска подходит для больших пакетов. Загрузка через браузер — до 32 МиБ. Отдельный SKILL.md не включает зависимости.</p>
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
  return <><div className="agents-card settings-row"><div className="agents-card-identity"><span className="empty-state-icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6M8 13h8m-8 4h8"/></svg></span><div className="settings-info"><strong>AGENTS.md</strong><p>Общие инструкции для агентов. Передаются выбранной модели; не сохраняй здесь секреты.</p>{saved!==undefined&&<p>{saved.split('\n').length} строк</p>}</div></div><button className="unload" disabled={!toolWritable()} onClick={()=>{setDraft(undefined);setPreview(false);setOpen(true);}}>Открыть</button></div>
    {open&&<Dialog title="AGENTS.md" className="agents-dialog" busy={action.pending} onClose={()=>{if(draft===undefined||draft===saved||window.confirm('Закрыть без сохранения?'))setOpen(false);}}>
      <QueryState data={saved} pending={query.isPending} error={query.error}>
        {saved!==undefined&&<><div className="agents-tabs"><button type="button" className="unload" aria-pressed={!preview} onClick={()=>setPreview(false)}>Редактор</button><button type="button" className="unload" aria-pressed={preview} onClick={()=>setPreview(true)}>Предпросмотр</button></div>
          {preview?<div className="agents-preview"><Markdown source={value}/></div>:<textarea aria-label="AGENTS.md" rows={18} spellCheck={false} value={value} readOnly={!toolWritable()||action.pending} onChange={e=>setDraft(e.target.value)}/>}
          <p className="secondary">{value.split('\n').length} строк · {new TextEncoder().encode(value).length} Б</p>
          <button disabled={!toolWritable()||action.pending||query.isError||draft===undefined||draft===saved} onClick={async()=>{if((await action.perform('/skills/agents',value)).ok){await query.refetch();setDraft(undefined);}}}>Сохранить</button></>}
      </QueryState>{action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </Dialog>}
  </>;
}
