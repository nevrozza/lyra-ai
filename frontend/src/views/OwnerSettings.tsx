import { CollapsiblePanel } from '../components/PanelCollapse';
import {useEffect,useState,type ReactNode} from 'react';
import {useMutation,useIsMutating,useQuery} from '@tanstack/react-query';
import {ownerPage,ownerReady,ownerRequest} from '../api/owner';
import {useConnection,usePairing} from '../state/connections';
import {keys,queries,queueInvalidation} from '../state/query';
import {defaultPort,endpoint,privateIPv4,validHost,validPort,validVersion} from '../state/endpoint';
import {useUi} from '../state/ui';
import {Switch} from '../components/Switch';
import {QueryState} from '../components/QueryState';
type Offer={code:string;expires_seconds:number;attempts:number};
type Launcher={settings:{network_addresses?:{name:string;address:string;priority:number}[];addresses?:string[];recommended_address?:string};pending:boolean;result?:{id:string}};
type Network={available:boolean;enabled:boolean;connected:boolean};
const key=(name:string)=>['global','owner',name] as const;
function useOwner<T>(name:string,path:string,interval:number|false=false){
  const online=useConnection(state=>state.online);
  return useQuery({queryKey:key(name),enabled:ownerPage()&&online,retry:false,staleTime:5000,refetchInterval:interval,queryFn:({signal})=>ownerRequest<T>(path,undefined,signal)});
}
function useOwnerMutation(channel:string){
  const mutationKey=['global','owner-mutation',channel];
  const pending=useIsMutating({mutationKey})>0;
  const [error,setError]=useState('');
  const mutation=useMutation({mutationKey,retry:false,gcTime:0,mutationFn:({path,body}:{path:string;body:unknown})=>ownerRequest<unknown>(path,body),
    onSettled:()=>{
      if(channel==='pairing'){queueInvalidation(keys.pairing,{queryKey:keys.pairing});queueInvalidation(key('network'),{queryKey:key('network')});}
      else {const prefix=key(channel);queueInvalidation(prefix,{queryKey:prefix});if(channel==='runtime')queueInvalidation(key('runtime-selection'),{queryKey:key('runtime-selection')});}
    }});
  async function perform<T=void>(path:string,body:unknown){
    if(queries.isMutating({mutationKey}))return {ok:false} as const;
    setError('');
    try{return {ok:true,data:await mutation.mutateAsync({path,body}) as T} as const;}
    catch(e){setError(e instanceof Error?e.message:String(e));return {ok:false} as const;}
    finally{mutation.reset();}
  }
  return {pending,error,perform};
}
type Preference={mode:'auto'|'manual';host:string;port:string};
const prefKey='lyra.remote-address.v1';
function initialPreference(saved?:string):Preference{
  try{const p=JSON.parse(localStorage.getItem(prefKey)??'null');if(p&&['auto','manual'].includes(p.mode)&&typeof p.host==='string'&&validPort(p.port))return {mode:p.mode,host:p.host,port:String(p.port)};}catch{}
  const [host,port]=(saved??'').split(':');
  return validHost(host)&&validPort(port)&&(host!=='127.0.0.1'||Number(port)!==defaultPort)?{mode:'manual',host,port}:{mode:'auto',host:'',port:String(defaultPort)};
}
function DeviceHeading({kind,title,subtitle,status,online}:{kind:'pc'|'client'|'web';title:string;subtitle:string;status:string;online:boolean}){
  const paths:Record<typeof kind,ReactNode>={pc:<><rect x="3" y="4" width="18" height="13" rx="2"/><path d="M8 21h8m-4-4v4"/></>,client:<><rect x="4" y="4" width="16" height="12" rx="2"/><path d="m4 16-2 4h20l-2-4M10 18h4"/></>,web:<><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M7 6.5h.01M10 6.5h.01"/></>};
  return <div className="device-card-heading"><span className="device-card-icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{paths[kind]}</svg></span><div className="device-card-identity"><h3>{title}</h3><span className="secondary">{subtitle}</span></div><span className="device-status" data-state={online?'ready':'offline'} role="status">{status}</span></div>;
}
export function HostConnection(){
  if(!ownerPage())return null;
  return <HostConnectionPanel/>;
}
function HostConnectionPanel(){
  const pairing=usePairing();
  const status=pairing.data;
  const launcher=useOwner<Launcher>('launcher','/local/launcher');
  const action=useOwnerMutation('pairing');
  const [preference,setPreference]=useState<Preference>();
  const [offer,setOffer]=useState<{code:string;attempts:number;expiresAt:number}>();
  const [now,setNow]=useState(Date.now);
  const [revealing,setRevealing]=useState(false);
  const [error,setError]=useState('');
  const p=preference??initialPreference(status?.endpoint);
  const settings=launcher.data?.settings;
  const addresses=(settings?.network_addresses??settings?.addresses?.map(address=>({address,name:'Локальный интерфейс',priority:99}))??[]).filter(item=>privateIPv4(item.address));
  const recommended=addresses.some(item=>item.address===settings?.recommended_address&&item.priority<2)?settings?.recommended_address??'':'';
  const enabled=Boolean(status?.enabled);
  const target=enabled?status?.endpoint??'':p.mode==='auto'?endpoint(recommended,defaultPort):endpoint(p.host,p.port);
  const ready=ownerReady()&&!pairing.isError&&!!status&&!action.pending&&!revealing;
  const remaining=offer?Math.max(0,Math.ceil((offer.expiresAt-now)/1000)):0;
  useEffect(()=>{if(!offer)return;const timer=setInterval(()=>setNow(Date.now()),1000);return()=>clearInterval(timer);},[offer]);
  useEffect(()=>{if(!status?.enabled||status.paired||status.blocked||!status.has_pairing_code||pairing.isError)setOffer(undefined);},[status?.enabled,status?.paired,status?.blocked,status?.has_pairing_code,pairing.isError]);
  useEffect(()=>{if(offer&&!remaining)setOffer(undefined);},[offer,remaining]);
  function update(patch:Partial<Preference>){
    const value={...p,...patch};setPreference(value);
    if(validPort(value.port))try{localStorage.setItem(prefKey,JSON.stringify(value));}catch{}
  }
  function show(value?:Offer){
    if(!value?.code||value.expires_seconds<=0)return;
    const time=Date.now();setNow(time);setOffer({code:value.code,attempts:value.attempts,expiresAt:time+value.expires_seconds*1000});
  }
  async function toggle(next:boolean){
    if(!ready||!target)return;
    if(!next&&status?.client_ready&&!window.confirm('Отключить клиента? Его активные задачи будут остановлены.'))return;
    if(next&&status?.paired&&status.endpoint!==target&&!window.confirm('Адрес изменился. Возможно, потребуется обновить адрес в Lyra Client. Продолжить?'))return;
    setOffer(undefined);await action.perform('/local/remote-access',{enabled:next,endpoint:target});
  }
  async function pair(){
    if(!ready)return;
    setError('');
    if(status?.has_pairing_code&&!offer){
      setRevealing(true);
      try{const current=await ownerRequest<{pairing_code?:Offer}>('/local/status');show(current.pairing_code);}
      catch(e){setError(e instanceof Error?e.message:String(e));}finally{setRevealing(false);}
    }else{
      const result=await action.perform<Offer>('/local/pair',{});
      if(result.ok){await pairing.refetch();show(result.data);}
    }
  }
  return <CollapsiblePanel name="devices" title="Устройства" bodyClass="paired-devices-body" actions={<span className="secondary">{status?.client_ready?'Клиент в сети':enabled?'Доступ включён':'Локальный режим'}</span>}><section className="device-card"><DeviceHeading kind="pc" title="Этот компьютер" subtitle="Lyra · вычислительный узел" status={enabled?'Доступ включён':'Локально'} online={enabled}/>
      <Switch label="Удалённые подключения" checked={enabled} disabled={!ready||!target} onChange={value=>void toggle(value)}/>
      <div className="device-fields device-endpoint"><label htmlFor="compute-remote-address">Адрес подключения</label><div className="device-address-row"><input id="compute-remote-address" type="text" readOnly value={target} placeholder="Адрес не выбран" spellCheck={false}/><button type="button" className="unload" aria-label="Копировать адрес" title="Копировать адрес" disabled={!target} onClick={()=>void navigator.clipboard.writeText(target).catch(()=>{})}><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></svg></button></div>
      <details className="device-certificate device-address-settings"><summary><span>Настройки подключения</span><span className="secondary">{p.mode==='auto'?'Авто':'Вручную'}</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
        <div className="react-editor-body"><select value={p.mode} disabled={!ready||enabled} onChange={e=>update({mode:e.target.value==='manual'?'manual':'auto',host:p.host||recommended})}><option value="auto">Авто</option><option value="manual">Вручную</option></select>
        {p.mode==='manual'&&<><select aria-label="Интерфейс" disabled={!ready||enabled} value={addresses.some(a=>a.address===p.host)||p.host==='127.0.0.1'?p.host:'custom'} onChange={e=>update({host:e.target.value==='custom'?'':e.target.value})}><option value="custom">Ввести IPv4 вручную</option><option value="127.0.0.1">Только этот компьютер</option>{addresses.map(a=><option key={a.address} value={a.address}>{a.name} · {a.address}</option>)}</select>
        <label>IPv4<input type="text" value={p.host} disabled={!ready||enabled} onChange={e=>update({host:e.target.value})}/></label>
        <label>Порт<input type="number" min={1} max={65535} value={p.port} disabled={!ready||enabled} onChange={e=>update({port:e.target.value})}/></label></>}
        </div></details>
      {!target&&!enabled&&<p className="secondary">Выбери приватный IPv4 и порт вручную, если автоопределение недоступно.</p>}</div></section>
      <section className="device-card"><DeviceHeading kind="client" title="Lyra Client" subtitle={status?.device_name||'Подключи ноутбук к Lyra'} status={status?.blocked?'Заблокирован':status?.client_ready?'Подключён':status?.paired?'Не в сети':'Не сопряжён'} online={!!status?.client_ready}/>
      <div className="device-actions">
        {!status?.paired&&!status?.blocked&&<button disabled={!ready||!enabled} onClick={()=>void pair()}>{status?.has_pairing_code?(offer?'Обновить код':'Показать код'):'Создать код'}</button>}
        {(status?.paired||status?.blocked||status?.has_pairing_code)&&<button className="unload" disabled={!ready} onClick={()=>{const enrolled=status.paired||status.blocked;if(window.confirm(enrolled?'Отозвать сопряжение? Активная работа клиента будет остановлена.':'Отозвать одноразовый код?')){setOffer(undefined);void action.perform(enrolled?'/local/revoke':'/local/pair/cancel',{});}}}>{status.paired||status.blocked?'Отозвать доступ':'Отозвать код'}</button>}
        {status?.device_id&&<button className="unload" onClick={()=>{useUi.getState().chooseDevice(status.device_id!);useUi.getState().navigate('projects');}}>Проекты клиента</button>}
      </div>
      {offer&&remaining>0&&<div className="device-fields device-offer"><div className="device-offer-heading"><strong>Одноразовый код</strong><span className="device-status" data-state="waiting">{remaining} с</span></div><p className="secondary">На клиенте проверь IP и порт этого ПК, затем введи код.</p><input className="device-short-code" aria-label="Одноразовый код сопряжения" type="text" readOnly value={offer.code}/><p className="secondary">Попыток: {offer.attempts}</p><div className="react-composer-actions"><button className="unload" onClick={()=>void navigator.clipboard.writeText(offer.code).catch(()=>{})}>Копировать</button><button className="unload" onClick={()=>setOffer(undefined)}>Скрыть</button></div></div>}
      {status?.paired&&!status.blocked&&<Switch label="Управление движками с клиента" checked={Boolean(status.engine_control)} disabled={!ready} onChange={value=>void action.perform('/local/engine-control',{enabled:value})}/>}
      </section><NetworkDashboard/>
      {(status?.error||action.error||error||pairing.error)&&<p className="settings-feedback" data-error="true">{error||action.error||status?.error||pairing.error?.message}</p>}
    </CollapsiblePanel>;
}
function NetworkDashboard(){
  const query=useOwner<Network>('network','/local/network-dashboard',2000);
  const action=useOwnerMutation('network');
  const state=query.data;
  return <section className="device-card"><DeviceHeading kind="web" title="Сетевой дашборд" subtitle="Через Lyra Client · только просмотр" status={state?.enabled?'Включён':'Выключен'} online={!!state?.enabled}/><Switch label="Доступ из браузера" checked={Boolean(state?.enabled)} disabled={!ownerReady()||!state?.available||query.isError||action.pending} onChange={value=>void action.perform('/local/network-dashboard',{enabled:value})}/><p className="secondary">Только через сопряжённый клиент, без локальных настроек и терминала.</p>{(query.error||action.error)&&<p className="settings-feedback" data-error="true">{action.error||query.error?.message}</p>}</section>;
}
type Runtime={root:string;version:string;entry:string};
type Selection={supported:boolean;selected:Runtime|null};
type Inventory={runtimes:Runtime[];warnings:string[]};
const sameRoot=(a:string,b?:string)=>!!b&&a.replaceAll('\\','/').toLowerCase()===b.replaceAll('\\','/').toLowerCase();
export function RuntimeSettings(){
  const selection=useOwner<Selection>('runtime-selection','/devices/runtime/selection');
  const inventory=useOwner<Inventory>('runtime','/devices/runtime');
  const action=useOwnerMutation('runtime');
  const [version,setVersion]=useState('latest');
  const [notice,setNotice]=useState('');
  if(!ownerPage())return null;
  const selected=selection.data?.selected;
  const disabled=!ownerReady()||action.pending||!selection.data?.supported||!inventory.data||selection.isError||inventory.isError;
  async function install(){
    if(!window.confirm('Установить и выбрать общий Pi runtime для Lyra?'))return;
    const result=await action.perform<{runtime?:Runtime}>('/devices/runtime/install',{version:version.trim(),confirmed:true});
    if(result.ok)setNotice(result.data?.runtime?.version?'Pi '+result.data.runtime.version+' установлен и выбран.':'Установка завершена.');
  }
  const refresh=<button type="button" className="terminal-mode runtime-refresh" aria-label="Обновить список установленных версий" title="Обновить список установленных версий" disabled={!ownerReady()||action.pending||selection.isFetching||inventory.isFetching} onClick={()=>void Promise.all([selection.refetch(),inventory.refetch()])}><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M20 11a8 8 0 1 0-2 6M20 4v7h-7"/></svg></button>;
  return <CollapsiblePanel name="pi-runtime" title="Pi Runtime" className="runtime-panel" bodyClass="runtime-panel-body" actions={refresh}>
    <div className="runtime-current"><span className="runtime-current-icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="3"/><path d="m7 9 3 3-3 3m6 0h4"/></svg></span><div className="runtime-current-info"><span className="secondary">Выбранная версия</span><strong>{selected?'Pi '+selected.version:selection.data?.supported?'Не установлен':'—'}</strong><p className="secondary">{selected?'Защищённый Pi Runtime':selection.isError?'Не удалось получить данные':'Выбери версию для установки.'}</p></div><span className="runtime-state" role="status" data-state={action.pending?'waiting':selected?'ready':'waiting'}>{action.pending?'Операция…':selected?'Готов':'Ожидание'}</span></div>
    <QueryState data={selection.data} pending={selection.isPending} error={selection.error}>
      {selection.data&&!selection.data.supported?<p className="secondary">Управляемая установка доступна на Windows.</p>:selection.data&&<>
        <form className="runtime-install-form" onSubmit={e=>{e.preventDefault();if(!disabled&&validVersion(version.trim()))void install();}}><label htmlFor="compute-pi-version">Установить версию</label><div className="runtime-install-controls"><input id="compute-pi-version" type="text" aria-label="Версия Pi" spellCheck={false} autoComplete="off" maxLength={32} value={version} disabled={disabled} onChange={e=>setVersion(e.target.value)}/><button type="submit" disabled={disabled||!validVersion(version.trim())}>Установить</button></div><p className="secondary">Укажи latest или точную версию (например, 1.2.3). После установки версия станет выбранной.</p></form>
        <div className="runtime-inventory"><div className="runtime-inventory-heading"><h3>Установленные версии</h3><span className="secondary">{inventory.data?.runtimes.length??'—'}</span></div>
        <QueryState data={inventory.data} pending={inventory.isPending} error={inventory.error}>
          <ul className="runtime-list" aria-label="Установленные версии Pi">{[...(inventory.data?.runtimes??[])].sort((a,b)=>Number(sameRoot(b.root,selected?.root))-Number(sameRoot(a.root,selected?.root))).map(runtime=>{const current=sameRoot(runtime.root,selected?.root);const id=runtime.root.split(/[\\/]/).pop()!;return <li key={runtime.root} className="runtime-version-row"><div className="runtime-version-info"><strong>Pi {runtime.version}</strong><span className="secondary">{id}</span></div>{current?<span className="runtime-state" data-state="ready">Выбрана</span>:<button className="unload" disabled={disabled} onClick={()=>{if(window.confirm('Удалить Pi '+runtime.version+'?'))void action.perform('/devices/runtime/remove',{id,confirmed:true});}}>Удалить</button>}</li>;})}</ul>
          {inventory.data&&!inventory.data.runtimes.length&&<p className="secondary">Нет установленных версий.</p>}{inventory.data?.warnings.map(warning=><p className="secondary" key={warning}>{warning}</p>)}
        </QueryState></div></>}
    </QueryState>
    {action.pending&&<p className="runtime-feedback secondary" role="status">Операция Pi Runtime выполняется…</p>}{notice&&<p className="secondary">{notice}</p>}{action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    <p className="secondary runtime-footnote">Одна установка для локальных и клиентских задач. Выбранная версия защищена от удаления. Для активных удалённых сессий новая версия применяется при следующем подключении.</p>
  </CollapsiblePanel>;
}
export function LauncherSettings(){
  const query=useOwner<Launcher>('launcher','/local/launcher',2000);
  const action=useOwnerMutation('launcher');
  const [accepted,setAccepted]=useState<string>();
  const [notice,setNotice]=useState('');
  const data=query.data;
  useEffect(()=>{if(accepted&&data&&!data.pending){setNotice(data.result?.id===accepted?'Запрос обработан в Windows.':'Запрос больше не ожидает подтверждения. Проверь состояние приложения.');setAccepted(undefined);}},[data,accepted]);
  if(!ownerPage()||!data?.settings)return null;
  return <CollapsiblePanel name="launcher" title="Приложение" bodyClass="launcher-body">
    <div className="launcher-identity"><span className="launcher-mark" aria-hidden="true">L<svg width="14" height="14" viewBox="32 11 23 23"><path d="M43.5 11C44.8 18.9 47 21.2 54.4 22.5C47 23.8 44.8 26.1 43.5 34C42.2 26.1 40 23.8 32.6 22.5C40 21.2 42.2 18.9 43.5 11Z" fill="currentColor"/></svg></span><div><strong>Lyra</strong><p className="secondary">Управление приложением на этом ПК</p></div></div>
    <div className="launcher-rows">{([['update','Проверить','Обновления','Проверить новую версию. При наличии обновления Lyra может перезапуститься.','M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4'],['restart','Перезапустить','Перезапуск','Перезапустить приложение и его рабочий сервер.','M20 11a8 8 0 1 0-2 6M20 4v7h-7'],['logs','Открыть','Журналы','Открыть папку логов в проводнике Windows.','M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10H3z'],['quit','Выйти','Завершение работы','Остановить Lyra. Активные задачи могут прерваться.','M12 3v9M6 6a9 9 0 1 0 12 0']] as const).map(([name,label,title,description,path])=><div key={name} className={'launcher-row'+(name==='quit'?' launcher-danger':'')}><span className="launcher-row-icon"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={path}/></svg></span><div className="launcher-row-copy"><strong>{title}</strong><p className="secondary">{description}</p></div><button className="unload" disabled={!ownerReady()||query.isError||action.pending||data.pending||!!accepted} onClick={async()=>{const result=await action.perform<{id:string}>('/local/launcher',{action:name});if(result.ok){setAccepted(result.data.id);setNotice('Подтверди действие в локальном окне Windows.');await query.refetch();}}}>{label}</button></div>)}</div>
    {(data.pending||accepted)&&<p className="secondary">Подтверди действие в локальном окне Windows.</p>}{notice&&<p className="secondary">{notice}</p>}{action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
  </CollapsiblePanel>;
}
