import { Activity, useEffect, useLayoutEffect, useRef, useState, } from 'react';
import {Identity,Navigation} from './components/Navigation';
import {confirmAction} from './components/confirm';
import { CompactPopover } from './components/CompactPopover';
import { usePairing } from './state/connections';
import { Connections, useConnection } from './state/connections';
import { useUi } from './state/ui';
import { views, type View } from './state/navigation';
import { Projects } from './views/Projects';
import { Models } from './views/Models';
import { System } from './views/System';
import { Overview } from './views/Overview';
import { Tools } from './views/Tools';
import { CommandApproval, CommandNotifications, CommandPendingLink } from './views/CommandApproval';

import { ConnectionNotifications } from './components/ConnectionNotifications';

const labels: Record<View, string> = {
  projects: 'Проекты', models: 'Модели', system: 'Система', tools: 'Инструменты', overview: 'Обзор',
};
export function App() {
  const view = useUi(state => state.view);
  const navigate = useUi(state => state.navigate);
  const online = useConnection(state => state.online);
  const uiChanged = useConnection(state => state.uiChanged);
  const resetLayout=useUi(state=>state.resetLayout);
  const [visited,setVisited]=useState<Set<View>>(()=>new Set([view]));
  const positions=useRef(new Map<View,number>());
  const previous=useRef(view);
  const pairing=usePairing();
  useLayoutEffect(()=>{
    const old=previous.current;
    previous.current=view;
    if(old!==view)window.scrollTo({top:positions.current.get(view)??0,behavior:'instant'});
    setVisited(old=>old.has(view)?old:new Set([...old,view]));
  },[view]);
  useEffect(()=>{
    const save=()=>positions.current.set(previous.current,window.scrollY);
    window.addEventListener('scroll',save,{passive:true});
    return()=>window.removeEventListener('scroll',save);
  },[]);
  const show=(item:View)=>view===item||visited.has(item);
  useEffect(() => {
    const restore = () => useUi.getState().restoreLocation();
    window.addEventListener('popstate', restore);
    return () => window.removeEventListener('popstate', restore);
  }, []);
  return <main className="shell react-dashboard compute-dashboard" data-section={view}>
    <Connections />
    <ConnectionNotifications/>
    <CommandNotifications/>
    <header className="topbar">
      <Identity/>
      <Navigation items={views} labels={labels} selected={view} onSelect={navigate}/>
      <div className="topbar-status"><CommandPendingLink/><CompactPopover label="Состояние подключения" width={280} button={<span className="connection" data-state={online?'online':'waiting'}><span/>{online?'Подключено':'Переподключение'}</span>}>{()=> <div className="react-editor-body"><strong>Lyra Compute</strong><span className="secondary">{online?'Соединение активно':'Ожидаем соединение'}</span><strong>Lyra Client</strong><span className="secondary">{pairing.isError||!online||!pairing.data?'Статус недоступен':pairing.data.client_ready?(pairing.data.device_name||'Клиент подключён'):'Не подключён'}</span></div>}</CompactPopover><CompactPopover label="Настройки интерфейса" width={240} button={<span aria-hidden="true">⋯</span>}>{close=><div className="terminal-options"><button type="button" onClick={()=>{resetLayout();close();}}>Сбросить раскладку</button><button type="button" onClick={()=>{close();location.assign('/startup-log');}}>Журнал запуска</button></div>}</CompactPopover></div>
    </header>
    <CommandApproval/>
    {import.meta.env.DEV && <div className="migration-note secondary">React · Vite, только чтение</div>}
    {uiChanged && <section className="panel"><div className="panel-body react-composer-actions"><span>Lyra обновилась. Перезагрузи интерфейс после завершения текущей работы.</span><button className="unload" onClick={async()=>{if(await confirmAction('Обновить интерфейс? Несохранённые черновики могут быть потеряны.'))location.reload();}}>Обновить интерфейс</button></div></section>}
    <div className={view === 'overview' ? 'react-overview react-content' : 'react-content'}>
      {(show('projects')||show('overview'))&&<Activity mode={view==='projects'||view==='overview'?'visible':'hidden'}><Projects/></Activity>}
      {show('models')&&<Activity mode={view==='models'?'visible':'hidden'}><Models/></Activity>}
      {show('system')&&<Activity mode={view==='system'?'visible':'hidden'}><System/></Activity>}
      {show('tools')&&<Activity mode={view==='tools'?'visible':'hidden'}><Tools/></Activity>}
      {view === 'overview' && <Overview/>}
    </div>
  </main>;
}
