import { useEffect, type ReactNode } from 'react';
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
  useEffect(()=>{window.scrollTo({top:0,behavior:'instant'});},[view]);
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
      <div className="topbar-status"><CommandPendingLink/><div className="connection" data-state={online ? 'online' : 'waiting'} role="status"><span/>{online ? 'Подключено' : 'Переподключение'}</div><button type="button" className="terminal-mode layout-reset" aria-label="Сбросить раскладку" title="Сбросить ширину и состояние панелей" onClick={resetLayout}><NavIcon view="reset"/></button><a className="startup-link" href="/startup-log" title="Журнал запуска" aria-label="Журнал запуска"><NavIcon view="log"/></a></div>
    </header>
    <CommandApproval/>
    {import.meta.env.DEV && <div className="migration-note secondary">React · Vite, только чтение</div>}
    {uiChanged && <section className="panel"><div className="panel-body react-composer-actions"><span>Lyra обновилась. Перезагрузи интерфейс после завершения текущей работы.</span><button className="unload" onClick={()=>{if(window.confirm('Обновить интерфейс? Несохранённые черновики могут быть потеряны.'))location.reload();}}>Обновить интерфейс</button></div></section>}
    <div className={view === 'overview' ? 'react-overview react-content' : 'react-content'}>
      {(view === 'projects' || view === 'overview') && <Projects />}
      {view === 'models' && <Models />}
      {view === 'system' && <System />}
      {view === 'tools' && <Tools/>}
      {view === 'overview' && <Overview/>}
    </div>
  </main>;
}
