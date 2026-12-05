import {useEffect,useState} from 'react';
import {CollapsiblePanel} from '../components/PanelCollapse';
import {useClientAction} from './state';
import type {Status} from './types';
import {SettingsTransfer} from './SettingsTransfer';

const rows=[
 ['update','Проверить','Обновления','Проверить новую версию. Установка подтверждается в приложении.','M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4'],
 ['restart','Перезапустить','Перезапуск','Перезапустить локальный сервер Client и подключения.','M20 11a8 8 0 1 0-2 6M20 4v7h-7'],
 ['logs','Открыть','Журналы','Открыть папку данных Client с журналами на этом устройстве.','M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10H3z'],
 ['quit','Выйти','Завершение работы','Остановить Lyra Client. Активная работа может прерваться.','M12 3v9M6 6a9 9 0 1 0 12 0']
] as const;
export function ClientLauncher({status}:{status?:Status}){
 const action=useClientAction('launcher');
 const [accepted,setAccepted]=useState<string>(),[notice,setNotice]=useState('');
 const data=status?.launcher;
 useEffect(()=>{if(accepted&&data&&!data.pending){setNotice(data.delivered===accepted?'Запрос обработан приложением. Результат смотри в локальном окне.':'Запрос больше не ожидает подтверждения. Проверь состояние приложения.');setAccepted(undefined);}},[data,accepted]);
 return <CollapsiblePanel name="client-launcher" title="Приложение" bodyClass="launcher-body">
  <div className="launcher-identity"><span className="launcher-mark" aria-hidden="true">L<svg width="14" height="14" viewBox="32 11 23 23"><path d="M43.5 11C44.8 18.9 47 21.2 54.4 22.5C47 23.8 44.8 26.1 43.5 34C42.2 26.1 40.2 23.8 32.6 22.5C40.2 21.2 42.2 18.9 43.5 11Z" fill="currentColor"/></svg></span><div><strong>Lyra Client</strong><p className="secondary">Управление приложением на этом устройстве</p></div></div>
  <div className="launcher-rows">{rows.map(([name,label,title,description,path])=><div key={name} className={'launcher-row'+(name==='quit'?' launcher-danger':'')}><span className="launcher-row-icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={path}/></svg></span><div className="launcher-row-copy"><strong>{title}</strong><p className="secondary">{description}</p></div><button className="unload" disabled={!data?.available||action.pending||data.pending||!!accepted} onClick={async()=>{setNotice('');const r=await action.perform<{id:string}>('/local/launcher',{action:name});if(r.ok){setAccepted(r.data.id);setNotice('Подтверди действие в локальном окне приложения.');}}}>{label}</button></div>)}</div>
  <SettingsTransfer status={status}/>
  {status&&!data?.available&&<p className="secondary">Доступно при запуске через нативное приложение Lyra Client.</p>}
  {notice&&<p className="secondary" role="status">{notice}</p>}
  {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
 </CollapsiblePanel>;
}
