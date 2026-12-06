import { CollapsiblePanel } from '../components/PanelCollapse';
import { useState,useRef,useEffect,type ReactNode } from 'react';
import { useUi } from '../state/ui';
import { useTool,useToolMutation,toolWritable } from '../client/agent-tools';
import { QueryState } from '../components/QueryState';
import { Switch } from '../components/Switch';
import { Dialog } from '../components/Dialog';
import { Markdown } from '../components/Markdown';
import { AgentToolRequests } from '../components/AgentToolRequests';
interface Skill{name:string;description:string;enabled:boolean;builtin:boolean;role_template:boolean;package_files?:number;package_bytes?:number;profile_status?:'missing'|'stale'|'current'}
type SkillGroups=Record<string,string[]>;
interface Entry{path:string;file:File}
function fileData(file:File):Promise<string>{
  return new Promise((resolve,reject)=>{const reader=new FileReader();reader.onload=()=>resolve(String(reader.result).split(',',2)[1]??'');reader.onerror=()=>reject(new Error('Не удалось прочитать '+file.name));reader.readAsDataURL(file);});
}
export function Skills(){
  const query=useTool<Skill[]>('skills','/skills');
  const groupQuery=useTool<SkillGroups>('skills-groups','/skills/groups');
  const action=useToolMutation('skills');
  const [importing,setImporting]=useState(false);
  const [groupEditor,setGroupEditor]=useState<{name?:string}>();
  const disabled=!toolWritable()||action.pending||query.isError||groupQuery.isError;
  const skills=query.data?.data??[];
  const customGroups=Object.entries(groupQuery.data?.data??{});
  const ready=skills.filter(s=>s.profile_status==='current').length;
  const stale=skills.filter(s=>s.profile_status==='stale').length;
  const missing=skills.length-ready-stale;
  const searchable=skills.filter(s=>s.enabled&&!s.role_template).length;
  const memberships=new Map(customGroups.flatMap(([name,members])=>members.map(skill=>[skill,name] as const)));
  const ungrouped=skills.filter(skill=>!memberships.has(skill.name));
  const groups=[{id:'custom',name:'Без группы',items:ungrouped.filter(s=>!s.builtin&&!s.role_template)},{id:'builtin',name:'Встроенные скиллы',items:ungrouped.filter(s=>s.builtin&&!s.role_template)},{id:'role',name:'Ролевые скиллы',items:ungrouped.filter(s=>s.role_template)}];
  function rows(items:Skill[],name:string){
    return <ul className="settings-list" aria-label={name}>{items.map(skill=><li className="settings-row" data-enabled={skill.enabled} key={skill.name}>
      <div className="settings-info"><div className="skill-profile-title"><strong>{skill.name}</strong><span className="skill-profile-state" data-profile={skill.profile_status??'missing'}>{skill.profile_status==='current'?'RU / EN':skill.profile_status==='stale'?'Профиль устарел':'Без профиля'}</span></div>{skill.description&&<p>{skill.description}</p>}{!!skill.package_files&&<small className="secondary">{skill.package_files} файлов</small>}</div>
      <div className="settings-actions skill-member-actions">
        <Switch label="Включён" checked={skill.enabled} disabled={disabled} onChange={enabled=>void action.perform('/skills/enabled',{name:skill.name,enabled})}/>
        {!skill.builtin&&<button className="unload" disabled={disabled} onClick={()=>{if(window.confirm('Удалить скилл '+skill.name+'?'))void action.perform('/skills/remove',{name:skill.name});}}>Удалить</button>}
      </div></li>)}</ul>;
  }
  return <CollapsiblePanel name="skills-title" title="Скиллы" className="tool-panel" bodyClass="skills-body" actions={<div className="skill-panel-actions"><button className="unload settings-add" disabled={disabled||groupQuery.isPending} onClick={()=>setGroupEditor({})}>＋ Группа</button><button className="unload settings-add" disabled={disabled} onClick={()=>setImporting(true)}>＋ Скилл</button></div>}>
    <AgentToolRequests kind="skill"/>
    <QueryState data={query.data} pending={query.isPending} error={query.error}>
      <QueryState data={groupQuery.data} pending={groupQuery.isPending} error={groupQuery.error}>
        <section className="skill-router-overview">
          <div className="skill-router-heading"><div><strong>Маршрутизатор скиллов</strong><p className="secondary">BM25 · русский и английский</p></div><span className="skill-router-indicator"><i/> {searchable} в поиске</span></div>
          <div className="skill-router-metrics"><div><span>Актуальны</span><strong>{ready}</strong></div><div><span>Устарели</span><strong>{stale}</strong></div><div><span>Без профиля</span><strong>{missing}</strong></div></div>
          <p className="secondary">{stale+missing>0?'Попроси оркестратора обновить поисковые профили скиллов. Он обработает только '+(stale+missing)+' требующих обновления, включая отключённые.':'Все двуязычные профили актуальны.'} В Work поиск учитывает только включённые неролевые скиллы. До обновления профиля доступен поиск по исходному тексту.</p>
        </section>
        {customGroups.map(([name,members])=>{
          const items=skills.filter(s=>members.includes(s.name));
          const enabledCount=items.filter(s=>s.enabled).length;
          return <ManagedSkillGroup key={'managed:'+name} name={name} total={items.length} enabledCount={enabledCount} disabled={disabled} onToggle={enabled=>void action.perform('/skills/groups',{action:'set_enabled',name,enabled})} onRename={()=>setGroupEditor({name})} onDelete={()=>{if(window.confirm('Удалить группу «'+name+'»? Скиллы останутся установленными, их состояние не изменится.'))void action.perform('/skills/groups',{action:'delete',name});}}>
            {rows(items,name)}{!items.length&&<p className="secondary">Пока пусто. Добавь скиллы через редактирование группы.</p>}
            {items.some(s=>s.role_template)&&<p className="secondary skill-role-note">При отключении ролевых скиллов базовая роль сохраняется.</p>}
          </ManagedSkillGroup>;
        })}
        {groups.filter(group=>group.id==='custom'||group.items.length).map(group=>{
          const heading=<><h3>{group.name}</h3><span className="secondary">{group.items.filter(s=>s.enabled).length}/{group.items.length}</span></>;
          return group.id==='custom'?<section className="skill-group" key={group.id}><div className="skill-group-heading">{heading}</div>{rows(group.items,group.name)}
            {!group.items.length&&<p className="secondary">Нет пользовательских скиллов без группы.</p>}</section>:
            <SkillGroup key={group.id} name={group.id} heading={heading} initialOpen={group.id==='builtin'}>{rows(group.items,group.name)}{group.id==='role'&&<p className="secondary skill-role-note">При отключении расширенные инструкции не загружаются. Базовая роль сохраняется.</p>}</SkillGroup>;
        })}
      </QueryState>
    </QueryState>
    <p className="secondary">Групповой переключатель включает или отключает все скиллы группы. Отдельные скиллы можно переключать независимо. Настройки хранятся на Client и определяют каталог скиллов для Work.</p>
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    <Agents/>{importing&&<SkillImport close={()=>setImporting(false)}/>}
    {groupEditor&&<SkillGroupEditor current={groupEditor.name} groups={customGroups.map(([name])=>name)} skills={skills} memberships={memberships} close={()=>setGroupEditor(undefined)}/>}
  </CollapsiblePanel>;
}
function ManagedSkillGroup({name,total,enabledCount,disabled,onToggle,onRename,onDelete,children}:{name:string;total:number;enabledCount:number;disabled:boolean;onToggle(enabled:boolean):void;onRename():void;onDelete():void;children:ReactNode}){
  const [open,setOpen]=useState(true);
  return <section className="skill-group skill-managed-group">
    <div className="skill-managed-heading">
      <button type="button" className="unload skill-managed-title" aria-expanded={open} onClick={()=>setOpen(!open)}><span aria-hidden="true">{open?'⌄':'›'}</span><strong>{name}</strong><span className="secondary">{enabledCount}/{total}</span></button>
      <div className="skill-managed-actions">
        <Switch label={enabledCount===0?'Выключена':enabledCount===total?'Включена':'Частично'} checked={enabledCount>0} disabled={disabled||!total} onChange={onToggle} help="Включает или выключает все скиллы группы."/>
        <button type="button" className="unload" disabled={disabled} onClick={onRename}>Редактировать</button>
        <button type="button" className="unload" disabled={disabled} onClick={onDelete}>Удалить группу</button>
      </div>
    </div>
    {open&&<div className="skill-managed-body">{children}</div>}
  </section>;
}
function SkillGroupEditor({current,groups,skills,memberships,close}:{current?:string;groups:string[];skills:Skill[];memberships:Map<string,string>;close():void}){
  const action=useToolMutation('skills');
  const [name,setName]=useState(current??'');
  const [members,setMembers]=useState<string[]>(()=>current?skills.filter(s=>memberships.get(s.name)===current).map(s=>s.name):[]);
  const [filter,setFilter]=useState('');
  const trimmed=name.trim();
  const valid=!!trimmed&&Array.from(trimmed).length<=80&&(trimmed===current||!groups.includes(trimmed))&&members.length<=512;
  async function save(){
    if(!valid||action.pending)return;
    const payload=current?{action:'edit',name:current,new_name:trimmed,members}:{action:'create',name:trimmed,members};
    if((await action.perform('/skills/groups',payload)).ok)close();
  }
  return <Dialog title={current?'Редактировать группу':'Новая группа скиллов'} busy={action.pending} onClose={close}>
    <form className="react-editor-body" onSubmit={e=>{e.preventDefault();void save();}}>
      <label>Название<input type="text" value={name} autoFocus maxLength={80} placeholder="Например, Godot" disabled={action.pending} onChange={e=>setName(e.target.value)}/></label>
      <p className="secondary">Выбери состав группы. Уже назначенные скиллы будут перенесены из прежних групп. Снятие выбора возвращает скилл в список без группы; состояние не изменится.</p>
      <input type="search" aria-label="Поиск скиллов" placeholder="Найти скилл…" value={filter} onChange={e=>setFilter(e.target.value)}/>
        <div className="skill-group-selection">{skills.filter(skill=>(skill.name+' '+skill.description).toLowerCase().includes(filter.trim().toLowerCase())).map(skill=><label key={skill.name}><input type="checkbox" checked={members.includes(skill.name)} disabled={action.pending} onChange={e=>setMembers(old=>e.target.checked?[...old,skill.name]:old.filter(s=>s!==skill.name))}/><span>{skill.name}{memberships.has(skill.name)&&<small className="secondary"> · {memberships.get(skill.name)}</small>}</span></label>)}</div>
        <p className="secondary">Выбрано: {members.length}</p>
      {action.error&&<p className="settings-feedback" data-error="true" role="alert">{action.error}</p>}
      <footer><button type="button" className="unload" disabled={action.pending} onClick={close}>Отмена</button><button type="submit" disabled={!valid||action.pending}>{current?'Сохранить':'Создать'}</button></footer>
    </form>
  </Dialog>;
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
