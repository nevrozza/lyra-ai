import { useEffect, useRef, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { readScoped } from '../api/read';
import { localScope,scopeKey,type Scope } from '../api/scope';
import { toolWritable } from '../api/tools';
import { useConnection, useScopedSnapshot } from '../state/connections';
import { useToolMutation } from '../state/tools';
import { useUi } from '../state/ui';

type Mode='ask'|'allow_all';
interface Command {id:number;owner?:{project_id:number;chat_id:number};workspace:string;command:string;shell:string;approval_reason?:string;running:boolean;stopping:boolean}
interface CommandState {mode:Mode;command:Command|null}
export function useCommands(scope:Scope) {
  const snapshot=useScopedSnapshot(scope);
  return useQuery({queryKey:[...scopeKey(scope),'commands'],enabled:!!snapshot,queryFn:({signal})=>readScoped<CommandState>(scope,'/commands',signal),retry:false});
}
export function CommandApproval(){
  const query=useCommands(localScope);
  const action=useToolMutation('commands');
  const [decided,setDecided]=useState<string>();
  const [checking,setChecking]=useState(false);
  const [notice,setNotice]=useState('');
  const command=query.data?.command;
  const snapshot=useScopedSnapshot(localScope);
  useEffect(()=>{ if(!snapshot||!command) setDecided(undefined); },[Boolean(snapshot),command?.id]);
  if(!snapshot||!command)return null;
  const identity=command.id+':'+command.running;
  const fresh=!query.isError&&!query.isFetching&&!query.isStale;
  const disabled=!toolWritable()||!fresh||action.pending||checking||command.stopping||decided===identity;
  const script=command.command.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu,char=>char==='\n'?char:'\\u{'+char.codePointAt(0)!.toString(16)+'}');
  async function decide(value:'allow'|'deny'|'stop'){
    if(disabled||!command)return;
    setChecking(true);setNotice('');
    try {
      // A stale dialog may outlive a reconnect or an external decision.
      // Compare the entire reviewed command, not just its numeric id.
      const current=await query.refetch();
      if(current.isError||!useConnection.getState().online||JSON.stringify(current.data?.command)!==JSON.stringify(command)){
        setNotice('Команда изменилась. Проверь новый запрос перед подтверждением.');return;
      }
      const result=await action.perform('/commands/'+command.id,value);
      if(result.ok)setDecided(identity);
      await query.refetch();
    } finally {setChecking(false);}
  }
  return <section className="panel react-command" role="region" aria-label="Локальное подтверждение команды">
    <header className="panel-header"><h2>{command.stopping?'Остановка команды':command.running?'Команда выполняется':'Разрешить запуск команды?'}</h2><span className="secondary">Этот компьютер</span></header>
    <div className="panel-body react-editor-body">
      <p className="secondary">{command.shell} · {command.workspace}{command.approval_reason==='review_unconfined'?' · Review: без read-only песочницы':command.approval_reason==='native_sandbox'?' · Отдельное подтверждение песочницы':''}</p>
      <pre className="react-message-text">{script}</pre>
      <div className="react-composer-actions">{command.owner&&<button type="button" className="unload" onClick={()=>{const ui=useUi.getState();ui.chooseDevice(null);ui.select('local',{project:command.owner!.project_id,chat:command.owner!.chat_id});ui.navigate('projects');}}>Открыть чат</button>}
        {command.running?<button disabled={disabled} onClick={()=>void decide('stop')}>Остановить</button>:<><button disabled={disabled} onClick={()=>void decide('allow')}>Да, запустить</button><button className="unload" disabled={disabled} onClick={()=>void decide('deny')}>Нет</button></>}
      </div>
      {(query.error||action.error||notice)&&<p className="settings-feedback" data-error="true">{query.error?.message||action.error||notice}</p>}
    </div></section>;
}
export function CommandSettings(){
  const query=useCommands(localScope);
  const action=useToolMutation('commands');
  const snapshot=useScopedSnapshot(localScope);
  return <section className="panel"><header className="panel-header"><h2>Терминал</h2></header><div className="panel-body react-editor-body">
    <p className="secondary">Глобальные разрешения команд на этом компьютере.</p>
    <div className="react-segments">{(['ask','allow_all'] as const).map(mode=><button key={mode} type="button" aria-pressed={query.data?.mode===mode} disabled={!snapshot||!toolWritable()||query.isError||query.isFetching||query.isStale||action.pending||!query.data}
      onClick={()=>{if(mode===query.data?.mode)return;if(mode==='allow_all'&&!window.confirm('Разрешать команды терминала без обычного подтверждения? Отдельные обязательные проверки песочницы сохраняются.'))return;void action.perform('/commands/mode',mode);}}>{mode==='ask'?'Спрашивать всегда':'Разрешать всегда'}</button>)}</div>
    <CommandNotificationSettings/>
    {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </div></section>;
}

// Register one notification transport at the shell, not per tab. Approval
// notifications contain no shell command, paths, prompts or credentials.
let notificationRegistration: Promise<ServiceWorkerRegistration> | undefined;
function registration(){
  if(import.meta.env.DEV||!('serviceWorker' in navigator)||!('Notification' in window))return undefined;
  return notificationRegistration??=navigator.serviceWorker.register('/service-worker.js').then(()=>navigator.serviceWorker.ready);
}
export function CommandNotifications(){
  const query=useCommands(localScope);
  const online=useConnection(state=>state.online);
  const command=online&&!query.isError?query.data?.command:null;
  const id=command&&!command.running?command.id:null;
  const notified=useRef<number|null>(null);
  useEffect(()=>{
    const ready=registration();if(!ready)return;
    let cancelled=false;
    const tag='lyra-command-approval';
    async function sync(){
      try{
        const worker=await ready;
        if(!worker||cancelled||Notification.permission!=='granted')return;
        const shown=await worker.getNotifications({tag});
        if(cancelled)return;
        for(const notification of shown)if(notification.data!==id)notification.close();
        if(id===null){notified.current=null;return;}
        if(!document.hidden||notified.current===id)return;
        if(!shown.some(n=>n.data===id))await worker.showNotification('Lyra ждёт подтверждения',{body:'Открой Lyra, чтобы проверить команду терминала.',icon:'/lyra.svg',tag,data:id});
        if(!cancelled)notified.current=id;
      }catch{/* Notification support is optional. */}
    }
    const show=(event:MessageEvent)=>{if(event.data==='show-command')document.querySelector('.react-command')?.scrollIntoView({block:'nearest'});};
    document.addEventListener('visibilitychange',sync);
    navigator.serviceWorker.addEventListener('message',show);
    void sync();
    return()=>{cancelled=true;document.removeEventListener('visibilitychange',sync);navigator.serviceWorker.removeEventListener('message',show);};
  },[id]);
  return null;
}
function CommandNotificationSettings(){
  const [permission,setPermission]=useState<NotificationPermission|undefined>(()=>'Notification' in window?Notification.permission:undefined);
  if(!permission||import.meta.env.DEV||!('serviceWorker' in navigator))return null;
  return permission==='default'?<button className="unload" onClick={async()=>{try{await registration();setPermission(await Notification.requestPermission());}catch{/* optional */}}}>Включить уведомления о командах</button>:
    <p className="secondary">{permission==='granted'?'Уведомления о командах включены.':'Уведомления заблокированы браузером.'}</p>;
}
