import { Activity, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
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
function NavIcon({view}:{view:View|'log'|'reset'}){
  const paths:Record<View|'log'|'reset',ReactNode>={
    projects:<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10H3z"/>,
    models:<path d="m12 3 9 5-9 5-9-5 9-5ZM3 12l9 5 9-5M3 16l9 5 9-5"/>,
    system:<><rect x="4" y="4" width="16" height="16" rx="3"/><rect x="9" y="9" width="6" height="6" rx="1"/><path d="M9 2v2m6-2v2M9 20v2m6-2v2M2 9h2m-2 6h2m16-6h2m-2 6h2"/></>,
    tools:<><rect x="3" y="4" width="18" height="16" rx="3"/><path d="m7 9 3 3-3 3m6 0h4"/></>,
    overview:<>{[3,14].flatMap(x=>[3,14].map(y=><rect key={x+':'+y} x={x} y={y} width="7" height="7" rx="1.5"/>))}</>,
    reset:<path d="M3 12a9 9 0 1 1 3 6.7M3 12V5m0 7h7"/>,
    log:<><rect x="5" y="3" width="14" height="18" rx="2"/><path d="M9 8h6m-6 4h6m-6 4h4"/></>
  };
  return <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{paths[view]}</svg>;
}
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
      <h1 className="identity">Lyra<svg className="identity-star" viewBox="32 11 23 23" aria-hidden="true"><path d="M43.5 11C44.8 18.9 47 21.2 54.4 22.5C47 23.8 44.8 26.1 43.5 34C42.2 26.1 40 23.8 32.6 22.5C40 21.2 42.2 18.9 43.5 11Z" fill="currentColor"/></svg></h1>
      <nav className="dashboard-navigation" aria-label="Разделы Lyra">
        {views.map(item => <button key={item} type="button" aria-pressed={item === view}
          onClick={() => navigate(item)}><NavIcon view={item}/><span>{labels[item]}</span></button>)}
      </nav>
      <div className="topbar-status"><CommandPendingLink/><CompactPopover label="Состояние подключения" width={280} button={<span className="connection" data-state={online?'online':'waiting'}><span/>{online?'Подключено':'Переподключение'}</span>}>{()=> <div className="react-editor-body"><strong>Lyra Compute</strong><span className="secondary">{online?'Соединение активно':'Ожидаем соединение'}</span><strong>Lyra Client</strong><span className="secondary">{pairing.data?.client_ready?(pairing.data.device_name||'Клиент подключён'):pairing.isError?'Статус недоступен':'Не подключён'}</span></div>}</CompactPopover><CompactPopover label="Настройки интерфейса" width={240} button={<span aria-hidden="true">⋯</span>}>{close=><div className="terminal-options"><button type="button" onClick={()=>{resetLayout();close();}}>Сбросить раскладку</button><button type="button" onClick={()=>{close();location.assign('/startup-log');}}>Журнал запуска</button></div>}</CompactPopover></div>
    </header>
    <CommandApproval/>
    {import.meta.env.DEV && <div className="migration-note secondary">React · Vite, только чтение</div>}
    {uiChanged && <section className="panel"><div className="panel-body react-composer-actions"><span>Lyra обновилась. Перезагрузи интерфейс после завершения текущей работы.</span><button className="unload" onClick={()=>{if(window.confirm('Обновить интерфейс? Несохранённые черновики могут быть потеряны.'))location.reload();}}>Обновить интерфейс</button></div></section>}
    <div className={view === 'overview' ? 'react-overview react-content' : 'react-content'}>
      {(show('projects')||show('overview'))&&<Activity mode={view==='projects'||view==='overview'?'visible':'hidden'}><Projects/></Activity>}
      {show('models')&&<Activity mode={view==='models'?'visible':'hidden'}><Models/></Activity>}
      {show('system')&&<Activity mode={view==='system'?'visible':'hidden'}><System/></Activity>}
      {show('tools')&&<Activity mode={view==='tools'?'visible':'hidden'}><Tools/></Activity>}
      {view === 'overview' && <Overview/>}
    </div>
  </main>;
}
