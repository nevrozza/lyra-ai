import { useEffect } from 'react';
import { Connections, useConnection } from './state/connections';
import { useUi } from './state/ui';
import { views, type View } from './state/navigation';
import { Projects } from './views/Projects';
import { Models } from './views/Models';
import { System } from './views/System';
import { Tools } from './views/Tools';
import { CommandApproval, CommandNotifications } from './views/CommandApproval';

import { ConnectionNotifications } from './components/ConnectionNotifications';

const labels: Record<View, string> = {
  projects: 'Проекты', models: 'Модели', system: 'Система', tools: 'Инструменты', overview: 'Обзор',
};
export function App() {
  const view = useUi(state => state.view);
  const navigate = useUi(state => state.navigate);
  const online = useConnection(state => state.online);
  const uiChanged = useConnection(state => state.uiChanged);
  useEffect(() => {
    const restore = () => useUi.getState().restoreLocation();
    window.addEventListener('popstate', restore);
    return () => window.removeEventListener('popstate', restore);
  }, []);
  return <main className="shell react-dashboard">
    <Connections />
    <ConnectionNotifications/>
    <CommandNotifications/>
    <header className="topbar">
      <h1 className="identity">Lyra<svg className="identity-star" viewBox="32 11 23 23" aria-hidden="true"><path d="M43.5 11C44.8 18.9 47 21.2 54.4 22.5C47 23.8 44.8 26.1 43.5 34C42.2 26.1 40 23.8 32.6 22.5C40 21.2 42.2 18.9 43.5 11Z" fill="currentColor"/></svg></h1>
      <nav className="dashboard-navigation" aria-label="Разделы Lyra">
        {views.map(item => <button key={item} type="button" aria-pressed={item === view}
          onClick={() => navigate(item)}>{labels[item]}</button>)}
      </nav>
      <div className="connection" data-state={online ? 'online' : 'waiting'} role="status"><span/>{online ? 'Подключено' : 'Переподключение'}</div>
    </header>
    <CommandApproval/>
    {import.meta.env.DEV && <div className="migration-note secondary">React · Vite, только чтение</div>}
    {uiChanged && <section className="panel"><div className="panel-body react-composer-actions"><span>Lyra обновилась. Перезагрузи интерфейс после завершения текущей работы.</span><button className="unload" onClick={()=>{if(window.confirm('Обновить интерфейс? Несохранённые черновики могут быть потеряны.'))location.reload();}}>Обновить интерфейс</button></div></section>}
    <div className={view === 'overview' ? 'react-overview react-content' : 'react-content'}>
      {(view === 'projects' || view === 'overview') && <Projects />}
      {(view === 'models' || view === 'overview') && <Models />}
      {(view === 'system' || view === 'overview') && <System />}
      {(view === 'tools' || view === 'overview') && <Tools/>}
    </div>
  </main>;
}
