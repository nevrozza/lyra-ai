import {confirmAction} from '../components/confirm';
import {useEffect,useState} from 'react';
import {useClientAction,useStatus,currentStatus} from './state';
import {Switch} from '../components/Switch';
import {Dialog} from '../components/Dialog';
import type {Status,Project,ProjectApproval,CommandApproval,TerminalMode} from './types';

export function CreateProjectDialog({onClose,onCreated}:{onClose():void;onCreated(id:string):void}){
 const action=useClientAction('projects');
 const status=currentStatus(useStatus());
 const [root,setRoot]=useState(''),[name,setName]=useState(''),[checks,setChecks]=useState<boolean>();
 const [grantNodes,setGrantNodes]=useState(true);
 const nativeAvailable=status?.native_checks_available===true;
 const nativeChecks=checks??nativeAvailable;
 const picker=useClientAction('folder-picker');
 const launcher=status?.launcher;
 const [pickId,setPickId]=useState<string>();
 useEffect(()=>{
  if(!pickId||!launcher)return;
  if(launcher.folder?.id===pickId){if(launcher.folder.path!==null)setRoot(launcher.folder.path);setPickId(undefined);}
  else if(!launcher.pending)setPickId(undefined);
 },[launcher,pickId]);
 const picking=picker.pending||!!pickId;
 return <Dialog title="Добавить проект" busy={action.pending} onClose={onClose}>
  <form className="react-editor-body" onSubmit={async e=>{e.preventDefault();if(!root.trim()||action.pending||picking)return;const result=await action.perform<{client_id:string}>('/local/projects',{root:root.trim(),name:name.trim()||null,native_checks:nativeChecks,grant_nodes:grantNodes});if(result.ok)onCreated(result.data.client_id);}}>
   <div className="react-editor-body"><label>Папка на этом устройстве<input required value={root} disabled={picking} onChange={e=>setRoot(e.target.value)} placeholder="Абсолютный путь к папке"/></label>
    {launcher?.available&&<button type="button" className="unload" disabled={picking||launcher.pending||action.pending} onClick={async()=>{const result=await picker.perform<{id:string}>('/local/launcher',{action:'pick_folder'});if(result.ok)setPickId(result.data.id);}}>{picking?'Выбери папку в системном окне…':'Выбрать папку…'}</button>}
    {picker.error&&<p className="settings-feedback" data-error="true">{picker.error}</p>}
   </div>
   <label>Название<input value={name} onChange={e=>setName(e.target.value)} maxLength={120} placeholder="Имя папки по умолчанию"/></label>
   <Switch label="Терминал в папке проекта" checked={nativeChecks} onChange={setChecks} disabled={action.pending||!nativeAvailable}/>
   <p className="secondary">Сборки, тесты, генераторы и другие команды выполняются в выбранной папке проекта на этом устройстве. Изначально каждый запуск требует подтверждения. Запись за пределами проекта и сеть запрещены.</p>
   <Switch label="Разрешить все настроенные ноды" checked={grantNodes} disabled={action.pending} onChange={setGrantNodes}/>
   <p className="secondary">По умолчанию доступ получат уже подключённые Compute, настроенные API и Open WebUI (Chat + Work). Внешним моделям могут передаваться данные проекта, инструкции и скиллы. Отключи переключатель, если нужен закрытый проект. Доступ каждой ноды можно изменить позже.</p>
   {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
   <div className="react-composer-actions"><button type="submit" disabled={action.pending||picking||!root.trim()}>Добавить</button><button type="button" className="unload" disabled={action.pending} onClick={onClose}>Отмена</button></div>
  </form>
 </Dialog>;
}

export function ProjectSettingsDialog({status,project,onClose}:{status:Status;project:Project;onClose():void}){
 const action=useClientAction('projects');
 const [name,setName]=useState(project.name);
 const initialRoots=(project.additional_roots??[]).map(r=>r.root);
 const [rootDrafts,setRootDrafts]=useState(initialRoots);
 const [newRoot,setNewRoot]=useState('');
 const rootPicker=useClientAction('folder-picker');
 const [rootPickId,setRootPickId]=useState<string>();
 const rootLauncher=status.launcher;
 useEffect(()=>{
   if(!rootPickId||!rootLauncher)return;
   if(rootLauncher.folder?.id===rootPickId){
     const path=rootLauncher.folder.path;
     if(path!==null)setNewRoot(path);
     setRootPickId(undefined);
   }else if(!rootLauncher.pending)setRootPickId(undefined);
 },[rootLauncher,rootPickId]);
 const rootPicking=rootPicker.pending||!!rootPickId;
 const rootsChanged=JSON.stringify(initialRoots)!==JSON.stringify(rootDrafts);
 const rootPending=newRoot.trim()!=='';
 const addRoot=()=>{const path=newRoot.trim();if(path&&path!==project.root&&!rootDrafts.includes(path)&&rootDrafts.length<7){setRootDrafts([...rootDrafts,path]);setNewRoot('');}};
 const originalMode=project.terminal_mode??(project.native_checks?'ask_user':'disabled');
 const [terminalMode,setTerminalMode]=useState<TerminalMode>(originalMode);
 const originalMutation=project.file_mutation??false;
 const [fileMutation,setFileMutation]=useState(originalMutation);
 const [longCommands,setLongCommands]=useState(project.terminal_long_commands??false);
 const [internet,setInternet]=useState(project.terminal_network??false);
 const confirmTerminalRoot=terminalMode!=='disabled'&&fileMutation&&!project.terminal_root_approved;
 const settingsChanged=rootsChanged||confirmTerminalRoot||internet!==(project.terminal_network??false)||longCommands!==(project.terminal_long_commands??false)||name.trim()!==project.name||terminalMode!==originalMode||fileMutation!==originalMutation;
 const [drafts,setDrafts]=useState<Record<string,string>>({});
 const [nodeTargets,setNodeTargets]=useState<Record<string,string>>({});
 const prefs=project.imported_preferences;
 const busy=action.pending;
 const unsettled=!!status.client_queue?.some(b=>b.client_project_id===project.id&&b.tasks.some(t=>['queued','running','attention','unknown'].includes(t.status)));
 const nodes=status.execution_nodes??[];
 const editable=project.enabled&&!project.issue;
 const dirty=rootPending||settingsChanged||Object.entries(drafts).some(([id,value])=>value.trim()!==(project.node_duties?.[id]??''));
 function close(){if(!dirty||window.confirm('Закрыть без сохранения изменений?'))onClose();}
 return <Dialog title="Настройки проекта" busy={busy} onClose={close} className="client-project-settings">
  <label>Название<input value={name} disabled={!editable||busy} maxLength={120} onChange={e=>setName(e.target.value)}/></label>
  <div><span className="secondary">Основная папка</span><code className="client-code">{project.root}</code></div>
  <div className="react-editor-body">
   <h3>Дополнительные папки</h3>
   {rootDrafts.map((root,i)=><div className="client-item" key={root}><code className="client-code">{root}</code>{editable&&<button type="button" className="unload" disabled={busy||rootPicking} onClick={()=>setRootDrafts(rootDrafts.filter((_,index)=>index!==i))}>Убрать доступ</button>}</div>)}
   {editable&&rootDrafts.length<7&&<div className="react-editor-body">
     <label>Папка на этом устройстве<input value={newRoot} disabled={busy||rootPicking} onChange={e=>setNewRoot(e.target.value)} placeholder="Абсолютный путь"/></label>
     <div className="react-composer-actions">
       {rootLauncher?.available&&<button type="button" className="unload" disabled={busy||rootPicking||rootLauncher.pending} onClick={async()=>{const result=await rootPicker.perform<{id:string}>('/local/launcher',{action:'pick_folder'});if(result.ok)setRootPickId(result.data.id);}}>{rootPicking?'Выбери папку…':'Выбрать папку…'}</button>}
       <button type="button" className="unload" disabled={busy||rootPicking||!rootPending||newRoot.trim()===project.root||rootDrafts.includes(newRoot.trim())} onClick={addRoot}>Добавить папку</button>
     </div>
   </div>}
   {rootPicker.error&&<p className="settings-feedback" data-error="true">{rootPicker.error}</p>}
   <p className="secondary">До 8 непересекающихся папок вместе с основной. Права проекта и доступ разрешённых нод распространяются на добавленные папки. Исполнитель работает во всех разрешённых папках и их подпапках одновременно, без переключений. Удаление доступа не удаляет файлы.</p>
  </div>
  {project.issue&&<p className="settings-feedback" data-error="true">{project.issue}</p>}
  {editable&&<>
   {prefs&&<details className="client-item" open>
    <summary><strong>Перенесённые настройки проекта</strong></summary>
    <div className="react-editor-body">
     <p className="secondary">Это сохранённый шаблон, а не действующие разрешения. Подставь нужные параметры, проверь их и сохрани обычным способом. Старые ограниченные сетевые разрешения не превращаются в полный доступ автоматически. Пока шаблон не удалён, при повторном экспорте будут сохранены его исходные параметры.</p>
     <p className="secondary">Терминал: {({disabled:'Нельзя',ask_user:'Спрашивать пользователя',ask_orchestrator:'Спрашивать оркестратора',sandbox:'Песочница'})[prefs.terminal_mode]}. Изменение файлов: {((prefs.file_mutation??true)&&(prefs.file_write??true)&&(prefs.file_delete??true))?'да':'нет'}. Сеть: {prefs.terminal_network?'да':'нет'}.</p>
     <button type="button" className="unload" disabled={busy} onClick={()=>{
      const mode=status.native_checks_available?prefs.terminal_mode:'disabled';
      setTerminalMode(mode);setFileMutation(((prefs.file_mutation??true)&&(prefs.file_write??true)&&(prefs.file_delete??true)));
      setLongCommands(mode!=='disabled'&&prefs.terminal_long_commands);
      setInternet(mode!=='disabled'&&!!status.terminal_network_available&&!!prefs.terminal_network);
     }}>Подставить параметры файлов и терминала</button>
     {prefs.nodes.map(source=>{
      const kind=source.source_id.startsWith('pc:')?'computer':source.source_id.startsWith('webui:')?'webui':'api';
      const choices=nodes.filter(n=>n.kind===kind);
      const target=choices.find(n=>n.id===nodeTargets[source.source_id]);
      const access=source.granted?(kind==='webui'?(source.webui_work?'Chat + Work':'Chat'):'Разрешено'):'Запрещено';
      return <div key={source.source_id} className="react-editor-body">
       <strong>{source.name??source.source_id}</strong><span className="secondary">Прежний доступ: {access}</span>
       {source.duties&&<p style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{source.duties}</p>}
       <label>Нода на этом Client<select disabled={busy} value={target?.id??''} onChange={e=>setNodeTargets(old=>({...old,[source.source_id]:e.target.value}))}><option value="">Не переносить / выбрать позже</option>{choices.map(n=><option key={n.id} value={n.id}>{n.name}</option>)}</select></label>
       <button className="unload" type="button" disabled={busy||!target||!source.duties} onClick={()=>{if(target)setDrafts(old=>({...old,[target.id]:source.duties}));}}>Подставить обязанности ноды</button>
       {target&&source.granted&&<button type="button" className="unload" disabled={busy} onClick={async()=>{
        if(!await confirmAction(kind==='computer'?`Разрешить ${target.name} доступ к новым папкам проекта?`:kind==='webui'&&!source.webui_work?`Разрешить ${target.name} получение текста диалога и инструкций в Chat?`:`Разрешить ${target.name} получение данных проекта, инструкций и скиллов и работу с файлами в Work?`))return;
        if(kind==='webui')await action.perform('/local/webui-project-mode',{client_project_id:project.id,node_id:target.id,mode:source.webui_work?'work':'chat'});
        else if(kind==='computer')await action.perform('/local/worker-grant',{client_project_id:project.id,node_id:target.id,enabled:true});
        else await action.perform('/local/api-project-grant',{client_project_id:project.id,api_id:target.id,enabled:true});
       }}>Подтвердить прежний доступ для выбранной ноды</button>}
      </div>;
     })}
     <button type="button" className="unload" disabled={busy} onClick={async()=>{if(await confirmAction('Удалить сохранённый шаблон? Уже применённые настройки и доступы останутся.'))await action.perform('/local/project-imported-preferences/dismiss',{client_project_id:project.id});}}>Удалить шаблон после проверки</button>
    </div>
   </details>}
   <h3>Терминал и права на файлы</h3>
   <label>Доступ к терминалу<select value={terminalMode} disabled={busy} onChange={e=>setTerminalMode(e.target.value as TerminalMode)}>
    <option value="disabled">Нельзя</option><option value="ask_user" disabled={!status.native_checks_available}>Спрашивать</option>
    <option value="ask_orchestrator" disabled={!status.native_checks_available}>Спрашивать оркестратора</option>
    <option value="sandbox" disabled={!status.native_checks_available}>Можно в песочнице</option>
   </select></label>
   <p className="secondary">Все ноды в Work используют песочницу Client и права проекта. Интерактивный ввод требует явного разрешения.</p>
   <Switch label="Длительные команды (до 1 часа)" checked={longCommands} disabled={busy||terminalMode==='disabled'} onChange={setLongCommands} help="По умолчанию команда работает до 5 минут. Допускает продолжительные сборки и проверки, но не снимает песочницу. При завершении или отмене задачи процессы останавливаются. Review — до 5 минут."/>
   <Switch label="Доступ в интернет" checked={internet} disabled={busy||terminalMode==='disabled'||(!status.terminal_network_available&&!internet)} onChange={setInternet} help="Интернет, локальная сеть, localhost и запуск серверов. Действует на все команды в рамках выбранного режима терминала. Не меняет файловые права. Включай только для доверенных проектов."/>
   <Switch label="Изменение файлов проекта" checked={fileMutation} disabled={busy} onChange={setFileMutation} help="Создание, запись, изменение и удаление файлов в разрешённых папках проекта. При выключении — только чтение. Review всегда только для чтения; MCP имеет отдельные права."/>
   {confirmTerminalRoot&&<p className="secondary">Этот проект был зарегистрирован до расширения терминала. Однократно подтверди доступ к уже выбранной папке, чтобы команды могли создавать, изменять и удалять файлы внутри неё.</p>}
   <button className="unload" disabled={busy||rootPicking||rootPending||!name.trim()||!settingsChanged} onClick={async()=>{if(!await confirmAction(internet&&!project.terminal_network?'Разрешить полный доступ к интернету, локальной сети и localhost, включая входящие подключения к запущенным серверам?'+(rootsChanged?' Также будет изменён список разрешённых папок.':'')+(confirmTerminalRoot?' Также будет подтверждена запись и удаление в разрешённых папках проекта.':'')+' Изменение может остановить текущие рабочие сессии.':rootsChanged?'Сохранить список папок? Разрешённые ноды получат доступ к добавленным папкам с текущими правами проекта. Удалённые из списка папки больше не будут доступны. Изменение может остановить текущие сессии.':confirmTerminalRoot?'Разрешить терминалу создавать, изменять и удалять файлы во всей выбранной папке проекта? Системная песочница останется включённой.':'Изменение параметров обновит разрешения и может остановить текущие рабочие сессии. Продолжить?'))return;await action.perform('/local/project-settings',{client_project_id:project.id,name:name.trim(),native_checks:terminalMode!=='disabled',terminal_mode:terminalMode,file_mutation:fileMutation,confirm_terminal_root:confirmTerminalRoot,terminal_long_commands:longCommands,terminal_network:internet,...(rootsChanged?{additional_roots:rootDrafts}:{})});}}>{confirmTerminalRoot?'Сохранить и подтвердить папку':'Сохранить параметры'}</button>
   <Switch label="Параллельная работа нод" checked={project.parallel_allowed??true} disabled={busy||unsettled} onChange={enabled=>void action.perform('/local/project-parallel',{client_project_id:project.id,enabled})} help="Независимые ветки могут выполняться одновременно на разных нодах."/>
   <label>Стратегия оркестрации<select value={project.orchestration_strategy??'balanced'} disabled={busy} onChange={e=>void action.perform('/local/project-orchestration',{client_project_id:project.id,strategy:e.target.value})}><option value="speed">Скорость</option><option value="balanced">Сбалансированная</option><option value="local_first">Приоритет Compute</option></select></label>
   <p className="secondary">{(project.orchestration_strategy??'balanced')==='speed'?'Минимум времени до готового результата. Только полезные параллельные ветки.':project.orchestration_strategy==='local_first'?'Предпочитать подходящие локальные модели; внешние ноды — для сложных задач и полезного параллелизма.':'Распределять самостоятельные компоненты по сильным сторонам нод без лишних чатов и задержек.'} Настройка относится к новым планам оркестратора и не меняет права нод.</p>
   <h3>Ноды проекта</h3><p className="secondary">Разрешения определяют доступ. Обязанности — необязательная рекомендация оркестратору, а не ограничение.</p>
   {!nodes.length&&<p className="secondary">Подключи ноду, чтобы назначить ей доступ и обязанности.</p>}
   {nodes.map(node=>{
    const pc=node.kind==='computer',webui=node.kind==='webui',granted=pc?!!project.worker_nodes?.includes(node.id):!!project.api_grants?.includes(node.id);
    const webMode=!granted?'none':project.webui_work_grant===node.id?'work':'chat';
    const value=drafts[node.id]??project.node_duties?.[node.id]??'';
    const valid=new TextEncoder().encode(value.trim()).length<=8000&&!value.includes('\0');
    const changed=value.trim()!==(project.node_duties?.[node.id]??'');
    const locked=busy||(pc&&!!status.compute_nodes?.some(c=>c.node_id===node.id&&(c.pairing_busy||c.failed_cleanup)));
    return <section className="client-project-node" key={node.id}>
     <div className="client-item-title"><strong>{node.name}</strong><span className="secondary">{node.status==='ready'?'Подключена':'Не готова'}</span></div>
     {webui?<label>Доступ<select value={webMode} disabled={locked} onChange={async e=>{const mode=e.target.value;if(!await confirmAction(mode==='none'?'Отозвать доступ Open WebUI? Уже отправленные данные не отзываются.':mode==='chat'?'Разрешить передачу текста диалога и инструкций на сервер Open WebUI? Work будет запрещён.':'Разрешить Chat и передачу данных проекта, инструкций и скиллов на сервер Open WebUI, а также защищённые изменения файлов через Work?'))return;void action.perform('/local/webui-project-mode',{client_project_id:project.id,node_id:node.id,mode});}}><option value="none">Запрещено</option><option value="chat">Chat</option><option value="work">Chat + Work</option></select></label>:<Switch label={pc?'Доступ к проекту':'Передача данных и Work'} checked={granted} disabled={locked} onChange={async enabled=>{if(!await confirmAction(enabled?(pc?'Разрешить этой ноде работу с проектом?':'Разрешить отправку данных проекта, глобальных инструкций и скиллов внешнему API, включая изменения файлов в Work?'):'Отозвать доступ ноды и остановить текущие сессии?'))return;void action.perform(pc?'/local/worker-grant':'/local/api-project-grant',pc?{client_project_id:project.id,node_id:node.id,enabled}:{client_project_id:project.id,api_id:node.id,enabled});}}/>}
     <label>Обязанности для оркестратора<textarea rows={2} placeholder="Без специализации" value={value} disabled={locked} onChange={e=>setDrafts(old=>({...old,[node.id]:e.target.value}))}/></label>
     <div className="react-composer-actions"><button className="unload" disabled={locked||!changed||!valid} onClick={async()=>{const result=await action.perform<{duties:string}>('/local/node-duties',{client_project_id:project.id,node_id:node.id,duties:value.trim()});if(result.ok)setDrafts(old=>{const next={...old};delete next[node.id];return next;});}}>Сохранить обязанности</button>{!valid&&<span className="secondary">Максимум 8000 байт</span>}</div>
    </section>;
   })}
  </>}
  <div className="react-composer-actions">
   {project.enabled&&project.issue&&<button className="unload" disabled={busy} onClick={()=>void action.perform('/local/projects',{root:project.root,native_checks:project.native_checks})}>Проверить папку</button>}
   <button className="unload" disabled={busy} onClick={close}>Закрыть</button>
  </div>
  {action.error&&<p className="settings-feedback" data-error="true" role="alert">{action.error}</p>}
 </Dialog>;
}
function visibleCommand(value:string){return value.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu,char=>char==='\n'?char:'\\u{'+char.codePointAt(0)!.toString(16)+'}');}
export function ClientApprovals({status,visible,compact=false}:{status?:Status;visible:boolean;compact?:boolean}){
  const query=useStatus();
  const action=useClientAction('approval');
  const [checking,setChecking]=useState(false);
  const [notice,setNotice]=useState('');
  const disabled=!status||action.pending||checking;
  async function decide(kind:'project'|'command',request:ProjectApproval|CommandApproval,allow:boolean,stop=false){
    if(disabled)return;setChecking(true);setNotice('');
    try{
      const latest=await query.refetch();
      const state=currentStatus(latest as ReturnType<typeof useStatus>);
      const current=(kind==='project'?state?.project_approvals:state?.approvals)?.find(item=>item.id===request.id);
      if(!current||JSON.stringify(current)!==JSON.stringify(request)){setNotice('Запрос изменился. Проверь актуальные данные.');return;}
      const id=encodeURIComponent(request.id);
      if(kind==='project')await action.perform('/local/project-approvals/'+id,{allow});
      else await action.perform('/local/approvals/'+id+(stop?'/stop':''),stop?{}:allow?'allow':'deny');
    }finally{setChecking(false);}
  }
  if(!visible)return null;
  return <section className="panel"><header className="panel-header"><h2>{compact?'Разрешения':'Подтверждения на ноутбуке'}</h2><span className="secondary">{status?(status.project_approvals.length+status.approvals.filter(a=>!a.running).length)+' ожидают':'—'}</span></header><div className="panel-body react-editor-body">
    {!!status?.project_approvals.length&&<strong>Доступ к проектам</strong>}
    {status?.project_approvals.map(request=><div key={request.id} className="client-item"><strong>{request.name||'Новый проект'}</strong><code>{request.root}</code><p className="secondary">Доступ только к этой папке. Новый проект разрешает настроенные ноды, включая внешние API и Open WebUI. При наличии песочницы терминал может изменять файлы только в этой папке, каждый запуск изначально требует подтверждения.</p><div className="react-composer-actions"><button disabled={disabled} onClick={()=>void decide('project',request,true)}>Разрешить</button><button className="unload" disabled={disabled} onClick={()=>void decide('project',request,false)}>Отклонить</button></div></div>)}
    {!!status?.approvals.length&&<strong>Команды и вызовы MCP на этом устройстве</strong>}
    {status?.approvals.map(request=><div key={request.id} className="client-item"><strong>{request.backend==='mcp'?'MCP · ':''}{request.running?'Выполняется':request.approval_stage==='orchestrator'?'Ожидает решения оркестратора':'Требуется подтверждение пользователя'}</strong><code>{request.workspace}</code>{request.additional_project_roots?.map(root=><code key={root}>{root}</code>)}{request.backend==='mcp'&&<p className="secondary">Внешний инструмент может менять данные вне песочницы проекта. Аргументы передаются серверу, результат — выбранной модели. Остановка не отменяет уже выполненные действия.</p>}{request.backend!=='mcp'&&request.timeout_secs!=null&&<p className="secondary">Терминал · {[request.network_access?'сеть (интернет, LAN, localhost)':request.internet?'интернет (прежний ограниченный режим)':null,request.lan?'LAN '+request.lan:null,request.isolated_network?'изолированная сеть':null].filter(Boolean).join(' + ')||'офлайн'} · {request.workspace_writable?'запись и удаление во всех разрешённых папках проекта':'только чтение проекта'} · до {request.timeout_secs} сек.{request.stdin_allowed?' · Разрешение также даёт модели возможность отправлять произвольный stdin этому процессу.':' · Без интерактивного ввода.'}</p>}{request.network_access&&<p className="settings-feedback">Команда получит полный сетевой доступ, сможет обращаться к локальным сервисам, передавать данные и принимать подключения. Файловые права не расширяются.</p>}{request.internet&&!request.network_access&&<p className="settings-feedback">Команда использует прежнее ограниченное сетевое разрешение.</p>}{request.lan&&<p className="settings-feedback">Команда сможет обмениваться данными проекта с {request.lan}. Разрешай только доверенное устройство и сервис; порт не подтверждает личность сервера.</p>}{request.publication&&<p className="settings-feedback">Публикация TCP-порта {request.publication.port} на {request.publication.address} (свободный внешний порт). {request.publication.address==='127.0.0.1'?'Только на этом Client.':'Доступно другим устройствам, которые могут подключиться к этому интерфейсу; отдельной авторизации нет.'} Разрешай только доверенное приложение. Порт закроется вместе с командой.</p>}<pre className="react-message-text">{visibleCommand(request.command)}</pre><div className="react-composer-actions">{request.running?<button disabled={disabled||request.stopping} onClick={()=>void decide('command',request,false,true)}>Остановить</button>:<><button disabled={disabled} onClick={()=>void decide('command',request,true)}>{request.approval_stage==='orchestrator'?'Разрешить вручную':'Разрешить'}</button><button className="unload" disabled={disabled} onClick={()=>void decide('command',request,false)}>Отклонить</button></>}</div></div>)}
    {status?.approval_error&&<p className="settings-feedback" data-error="true">{status.approval_error}</p>}
    {(notice||action.error)&&<p className="settings-feedback" data-error="true">{notice||action.error}</p>}
  </div></section>;
}
