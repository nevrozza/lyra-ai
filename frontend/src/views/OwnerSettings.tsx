import { CollapsiblePanel } from '../components/PanelCollapse';
import {useEffect,useState,type ReactNode} from 'react';
import {useMutation,useIsMutating,useQuery} from '@tanstack/react-query';
import {ownerPage,ownerReady,ownerRequest} from '../api/owner';
import {useConnection,usePairing} from '../state/connections';
import {keys,queries,queueInvalidation} from '../state/query';
import {defaultPort,endpoint,privateIPv4,validHost,validPort} from '../state/endpoint';
import {useUi} from '../state/ui';
import {Switch} from '../components/Switch';
import {QueryState} from '../components/QueryState';
import {ApiGraphImport} from './ApiGraphImport';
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
      else {const prefix=key(channel);queueInvalidation(prefix,{queryKey:prefix});}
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
  const devices=status?.devices??[];
  const capacity=status?.capacity??8;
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
  useEffect(()=>{if(!status?.enabled||status.blocked||!status.has_pairing_code||pairing.isError)setOffer(undefined);},[status?.enabled,status?.blocked,status?.has_pairing_code,pairing.isError]);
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
    if(!next&&status?.client_ready&&!window.confirm('Отключить все подключения? Активная работа клиентов будет остановлена.'))return;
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
  return <CollapsiblePanel name="devices" title="Устройства" bodyClass="paired-devices-body" actions={<span className="secondary">{status?.client_ready?devices.filter(d=>d.client_ready).length+' в сети':enabled?'Доступ включён':'Локальный режим'}</span>}><section className="device-card"><DeviceHeading kind="pc" title="Этот компьютер" subtitle="Lyra · вычислительный узел" status={enabled?'Доступ включён':'Локально'} online={enabled}/>
      <Switch label="Удалённые подключения" checked={enabled} disabled={!ready||!target} onChange={value=>void toggle(value)}/>
      <div className="device-fields device-endpoint"><label htmlFor="compute-remote-address">Адрес подключения</label><div className="device-address-row"><input id="compute-remote-address" type="text" readOnly value={target} placeholder="Адрес не выбран" spellCheck={false}/><button type="button" className="unload" aria-label="Копировать адрес" title="Копировать адрес" disabled={!target} onClick={()=>void navigator.clipboard.writeText(target).catch(()=>{})}><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></svg></button></div>
      <details className="device-certificate device-address-settings"><summary><span>Настройки подключения</span><span className="secondary">{p.mode==='auto'?'Авто':'Вручную'}</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
        <div className="react-editor-body"><select value={p.mode} disabled={!ready||enabled} onChange={e=>update({mode:e.target.value==='manual'?'manual':'auto',host:p.host||recommended})}><option value="auto">Авто</option><option value="manual">Вручную</option></select>
        {p.mode==='manual'&&<><select aria-label="Интерфейс" disabled={!ready||enabled} value={addresses.some(a=>a.address===p.host)||p.host==='127.0.0.1'?p.host:'custom'} onChange={e=>update({host:e.target.value==='custom'?'':e.target.value})}><option value="custom">Ввести IPv4 вручную</option><option value="127.0.0.1">Только этот компьютер</option>{addresses.map(a=><option key={a.address} value={a.address}>{a.name} · {a.address}</option>)}</select>
        <label>IPv4<input type="text" value={p.host} disabled={!ready||enabled} onChange={e=>update({host:e.target.value})}/></label>
        <label>Порт<input type="number" min={1} max={65535} value={p.port} disabled={!ready||enabled} onChange={e=>update({port:e.target.value})}/></label></>}
        </div></details>
      {!target&&!enabled&&<p className="secondary">Выбери приватный IPv4 и порт вручную, если автоопределение недоступно.</p>}</div></section>
      <section className="device-card"><DeviceHeading kind="client" title="Lyra Client" subtitle="Сопряжённые устройства" status={devices.length+' / '+capacity} online={!!status?.client_ready}/>
      <div className="device-actions">
        {!status?.blocked&&devices.length<capacity&&<button disabled={!ready||!enabled} onClick={()=>void pair()}>{status?.has_pairing_code?(offer?'Обновить код':'Показать код'):'Добавить клиент'}</button>}
        {status?.has_pairing_code&&<button className="unload" disabled={!ready} onClick={()=>{setOffer(undefined);void action.perform('/local/pair/cancel',{});}}>Отозвать код</button>}
        {status?.blocked&&<button className="unload" disabled={!ready} onClick={()=>{if(window.confirm('Сбросить все сопряжения?'))void action.perform('/local/revoke',{});}}>Сбросить сопряжения</button>}
      </div>
      {offer&&remaining>0&&<div className="device-fields device-offer"><div className="device-offer-heading"><strong>Одноразовый код</strong><span className="device-status" data-state="waiting">{remaining} с</span></div><p className="secondary">На клиенте проверь IP и порт этого ПК, затем введи код.</p><input className="device-short-code" aria-label="Одноразовый код сопряжения" type="text" readOnly value={offer.code}/><p className="secondary">Попыток: {offer.attempts}</p><div className="react-composer-actions"><button className="unload" onClick={()=>void navigator.clipboard.writeText(offer.code).catch(()=>{})}>Копировать</button><button className="unload" onClick={()=>setOffer(undefined)}>Скрыть</button></div></div>}
      </section>
      {devices.map(device=><section className="device-card" key={device.device_id}><DeviceHeading kind="client" title={device.device_name||'Lyra Client'} subtitle={device.device_id.slice(0,12)} status={device.client_ready?'Подключён':'Не в сети'} online={device.client_ready}/>
      <div className="device-actions"><button className="unload" disabled={!device.client_ready} onClick={()=>{useUi.getState().chooseDevice(device.device_id);useUi.getState().navigate('projects');}}>Проекты клиента</button>
      <button className="unload" disabled={!ready||status?.blocked} onClick={()=>{if(window.confirm('Отозвать доступ этого клиента? Его активная работа будет остановлена.'))void action.perform('/local/revoke',{device_id:device.device_id});}}>Отозвать доступ</button></div>
      <Switch label="Управление движками" checked={device.engine_control} disabled={!ready||status?.blocked} onChange={value=>void action.perform('/local/engine-control',{device_id:device.device_id,enabled:value})}/>
      </section>)}<NetworkDashboard/>
      {(status?.error||action.error||error||pairing.error)&&<p className="settings-feedback" data-error="true">{error||action.error||status?.error||pairing.error?.message}</p>}
    </CollapsiblePanel>;
}
function NetworkDashboard(){
  const query=useOwner<Network>('network','/local/network-dashboard',2000);
  const action=useOwnerMutation('network');
  const state=query.data;
  return <section className="device-card"><DeviceHeading kind="web" title="Сетевой дашборд" subtitle="Через Lyra Client · только просмотр" status={state?.enabled?'Включён':'Выключен'} online={!!state?.enabled}/><Switch label="Доступ из браузера" checked={Boolean(state?.enabled)} disabled={!ownerReady()||!state?.available||query.isError||action.pending} onChange={value=>void action.perform('/local/network-dashboard',{enabled:value})}/><p className="secondary">Через все сопряжённые клиенты, без локальных настроек и терминала.</p>{(query.error||action.error)&&<p className="settings-feedback" data-error="true">{action.error||query.error?.message}</p>}</section>;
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

type ReferenceLimits={max_count:number;max_file_mib:number;max_total_mib:number};
type ComfySettings={python:string|null;directory:string|null;generation_directory?:string|null;allow_paired_generation:boolean;allow_installed_node_graphs?:boolean;reference_limits:ReferenceLimits;output_limits:Omit<ReferenceLimits,'max_count'>};
type ComfyView={settings:ComfySettings;settings_error:string|null;status:'stopped'|'starting'|'running'|'unavailable'|'recovery_required';error:string|null;log:string;devices?:{name:string;kind:string}[];inventory_cpu?:boolean};
type ComfyLogTail={text:string;truncated:boolean;exists:boolean};
function ComfyLog({path}:{path:string}){
  const online=useConnection(state=>state.online);
  const query=useQuery({queryKey:key('comfyui-log'),enabled:ownerPage()&&online,retry:false,gcTime:0,
    refetchInterval:2000,queryFn:({signal})=>ownerRequest<ComfyLogTail>('/local/comfyui/log',undefined,signal)});
  return <div className="react-editor-body">
    <p className="secondary">Последние 64 КиБ вывода ComfyUI, запущенного Lyra. Обновляется, пока журнал открыт.</p>
    <p className="secondary" style={{overflowWrap:'anywhere'}}>{path}</p>
    <div className="model-actions"><button type="button" className="unload" disabled={!online||query.isFetching} onClick={()=>void query.refetch()}>Обновить журнал</button></div>
    {!online&&<p className="secondary">Compute недоступен.</p>}
    {online&&query.isPending&&<p className="secondary">Читаю журнал…</p>}
    {query.isError&&<p className="settings-feedback" data-error="true">{query.error.message}</p>}
    {query.data?.truncated&&<p className="secondary">Начало журнала не показано.</p>}
    {query.data&&(!query.data.exists
      ? <p className="secondary">Журнала пока нет.</p>
      : query.data.text
        ? <pre aria-label="Вывод ComfyUI" tabIndex={0} style={{margin:0,maxHeight:'24rem',overflow:'auto',whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{query.data.text}</pre>
        : <p className="secondary">Журнал пока пуст.</p>)}
  </div>;
}
export function ComfyUiSettings(){
  const query=useOwner<ComfyView>('comfyui','/local/comfyui',3000);
  const action=useOwnerMutation('comfyui');
  const [draft,setDraft]=useState<Partial<ComfySettings>>({});
  const [logOpen,setLogOpen]=useState(false);
  if(!ownerPage())return null;
  const view=query.data;
  const current=view&&{...view.settings,...draft};
  const dirty=!!(current&&view&&(current.python!==view.settings.python||current.directory!==view.settings.directory||current.generation_directory!==view.settings.generation_directory||current.allow_paired_generation!==view.settings.allow_paired_generation||current.allow_installed_node_graphs!==view.settings.allow_installed_node_graphs||JSON.stringify(current.reference_limits)!==JSON.stringify(view.settings.reference_limits)||JSON.stringify(current.output_limits)!==JSON.stringify(view.settings.output_limits)));
  const active=!!view&&view.status!=='stopped';
  const disabled=!ownerReady()||query.isError||action.pending;
  const status=view?({stopped:'Остановлен',starting:'Запускается…',running:'API доступен',unavailable:'API недоступен',recovery_required:'Требуется остановка'}[view.status]):'—';
  async function send(command:unknown){const result=await action.perform('/local/comfyui',command);if(result.ok)await query.refetch();return result.ok;}
  return <CollapsiblePanel name="comfyui-engine" title="Генерация · ComfyUI" bodyClass="strata-management-body" actions={<span className="secondary" role="status">{status}</span>}>
    <QueryState data={view} pending={query.isPending} error={query.error}>
      {view&&current&&<>
        <div className="strata-engine-controls"><div className="strata-service-identity"><strong>Локальный движок</strong><span className="secondary">{status}</span></div>
          <button type="button" className="unload" disabled={disabled||(!active&&(dirty||!view.settings.python||!view.settings.directory||!!view.settings_error))} onClick={()=>void send({action:active?'stop':'start'})}>{active?'Остановить':'Запустить'}</button>
          <button type="button" className="unload" disabled={query.isFetching} onClick={()=>void query.refetch()}>Обновить</button>
        </div>
        {view.status==='running'&&<div className="react-editor-body">
          <p className="secondary">Устройство ComfyUI: {view.devices?.length?view.devices.map(device=>device.name).join(', '):'Не определено'}</p>
          {view.inventory_cpu?<p className="secondary">Временное обнаружение нод на CPU: видеокарта намеренно скрыта, чтобы не выгружать текстовую модель. Обычная генерация использует отдельный запуск.</p>:!!view.devices?.length&&view.devices.every(device=>device.kind.toLowerCase()==='cpu')&&<p className="settings-feedback" data-error="true">ComfyUI работает на CPU. Проверь выбранный Python, CUDA-версию PyTorch и доступность видеокарты. CUDA-ноды могут не загрузиться.</p>}
        </div>}
        <details className="strata-disclosure"><summary><span>Конфигурация</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
          <form className="react-editor-body" onSubmit={async e=>{e.preventDefault();if(await send({action:'save',settings:current}))setDraft({});}}>
            <label htmlFor="comfyui-python">Python</label>
            <input id="comfyui-python" value={current.python??''} spellCheck={false} placeholder="Абсолютный путь к python.exe / python" disabled={disabled||active} onChange={e=>setDraft(old=>({...old,python:e.target.value||null}))}/>
            <label htmlFor="comfyui-directory">Папка ComfyUI</label>
            <input id="comfyui-directory" value={current.directory??''} spellCheck={false} placeholder="Папка с main.py" disabled={disabled||active} onChange={e=>setDraft(old=>({...old,directory:e.target.value||null}))}/>
            <label htmlFor="comfyui-generation-directory">Папка данных генерации</label>
            <input id="comfyui-generation-directory" value={current.generation_directory??''} spellCheck={false} placeholder="D:\AI\Lyra\Generation" disabled={disabled||active} onChange={e=>setDraft(old=>({...old,generation_directory:e.target.value||null}))}/>
            <p className="secondary">Результаты, входные файлы, staging, временные файлы, журнал ComfyUI и стандартные кэши будут размещаться в этой папке. Явно настроенные кэши моделей сохраняют свои пути. Папка ComfyUI и пути к моделям не меняются. Пустое поле оставляет прежнее расположение.</p>
            <label><input type="checkbox" checked={current.allow_paired_generation??false} disabled={disabled||active} onChange={e=>setDraft(old=>({...old,allow_paired_generation:e.target.checked}))}/> Разрешить генерацию подключённым Client</label>
            <label><input type="checkbox" checked={current.allow_installed_node_graphs??false} disabled={disabled||active||!current.allow_paired_generation} onChange={e=>{const enabled=e.target.checked;if(enabled&&!window.confirm('Разрешить доверенным Client самостоятельно составлять графы из всех установленных нод? Custom nodes исполняют Python с правами процесса ComfyUI. Это не песочница: разрешай только на доверенном Compute с проверенными нодами.'))return;setDraft(old=>({...old,allow_installed_node_graphs:enabled}));}}/> Автономная генерация (установленные custom nodes)</label>
            <p className="secondary">Один раз разреши оркестратору использовать установленные модели и ноды. Он сам соберёт и проверит граф; регистрировать каждый workflow не нужно. Ноды внешних API отключены в этом режиме. Установленный Python-код и его доступ к системе остаются доверенными.</p>
            <p className="secondary">Подключённые устройства смогут запускать зарегистрированные workflow и проверенные пользовательские графы. Выключено по умолчанию.</p>
            {current.reference_limits&&<details className="strata-disclosure"><summary><span>Лимиты входных файлов</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
              <div className="react-editor-body">
                {([['max_count','Файлов на запуск'],['max_file_mib','Один файл, МиБ'],['max_total_mib','Всего на запуск, МиБ']] as const).map(([field,label])=><label key={field}>{label}<input type="number" min={1} step={1} value={current.reference_limits[field]} disabled={disabled||active} onChange={e=>{const value=e.target.valueAsNumber;if(Number.isSafeInteger(value))setDraft(old=>({...old,reference_limits:{...current.reference_limits,[field]:value}}));}}/></label>)}
                <p className="secondary">Compute сообщает действующие лимиты Client. Входные файлы временно сохраняются на диск. PNG для предпросмотра и старые inline-запросы имеют отдельные ограничения.</p>
              </div>
            </details>}
            {current.output_limits&&<details className="strata-disclosure"><summary><span>Лимиты выходных файлов</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
              <div className="react-editor-body">
                {([['max_file_mib','Один файл, МиБ'],['max_total_mib','Всего на запуск, МиБ']] as const).map(([field,label])=><label key={field}>{label}<input type="number" min={1} step={1} value={current.output_limits[field]} disabled={disabled||active} onChange={e=>{const value=e.target.valueAsNumber;if(Number.isSafeInteger(value))setDraft(old=>({...old,output_limits:{...current.output_limits,[field]:value}}));}}/></label>)}
                <p className="secondary">Для крупных результатов обнови обе стороны Lyra. Лимиты хранилища Client действуют независимо.</p>
              </div>
            </details>}
            <p className="secondary">Используется установленный ComfyUI с его зависимостями. Lyra запускает его только локально, без открытия браузера. Установленные custom nodes выполняются с правами владельца.</p>
            <div className="model-actions"><button type="button" className="unload" disabled={disabled||active||!dirty} onClick={()=>setDraft({})}>Отмена</button><button type="submit" className="unload" disabled={disabled||active||(!dirty&&!view.settings_error)}>Сохранить</button></div>
          </form>
        </details>
        {view.settings_error&&<p className="settings-feedback" data-error="true">{view.settings_error}</p>}
        {view.error&&<p className="settings-feedback" data-error="true">{view.error}</p>}
        <details className="strata-disclosure" onToggle={event=>setLogOpen(event.currentTarget.open)}>
          <summary><span>Журнал ComfyUI</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
          {logOpen&&<ComfyLog path={view.log}/>}
        </details>
        <GenerationWorkflows running={view.status==='running'}/>
        <p className="secondary">Входные файлы передаются в приватную временную папку Compute.</p>
      </>}
      {action.error&&<p className="settings-feedback" data-error="true">{action.error}</p>}
    </QueryState>
  </CollapsiblePanel>;
}

type GenerationOperation={id:string;revision:string;label:string;description?:string};
type GenerationCatalog={schema_version:number;tabs:{id:string;label:string;operations:GenerationOperation[]}[]};
function GenerationWorkflows({running}:{running:boolean}){
  const query=useOwner<GenerationCatalog>('generation-workflows','/local/generation-workflows');
  const action=useOwnerMutation('generation-workflows');
  const inventory=useOwner<{inventory_status:string;client_graph_policy?:string;installed_nodes?:Record<string,unknown>|null;inventory?:{nodes:{class_type:string}[];models:{loader:string;input:string;name:string;client_workflow_supported:boolean}[]}}>('generation-capabilities','/local/generation-capabilities');
  const [draft,setDraft]=useState('');
  const [error,setError]=useState('');
  const disabled=!ownerReady()||query.isError||query.isPending||action.pending;
  const operations=query.data?.tabs.flatMap(tab=>tab.operations)??[];
  async function register(){
    setError('');
    let workflow:unknown;
    try{workflow=JSON.parse(draft);}catch{setError('Некорректный JSON.');return;}
    const id=(workflow as {operation?:{id?:unknown}}|null)?.operation?.id;
    if(typeof id!=='string'){setError('Укажи operation.id в описании workflow.');return;}
    const existing=operations.find(op=>op.id===id);
    if(!window.confirm((existing?'Заменить зарегистрированный workflow? ':'Зарегистрировать workflow? ')+'Граф и его custom nodes должны быть проверены владельцем.'))return;
    type Output={node?:unknown;history_key?:unknown;extension?:unknown;media_type?:unknown};
    const definition=workflow as {output?:Output;outputs?:Output[];bindings?:Record<string,{node?:unknown;input?:unknown;owner_reviewed?:boolean;asset_list_json?:boolean}>};
    const reviewed=Object.entries(definition.bindings??{}).filter(([,b])=>b?.owner_reviewed===true);
    const outputs=Array.isArray(definition.outputs)?definition.outputs:definition.output?[definition.output]:[];
    const needsReview=outputs.length>0||reviewed.length>0;
    if(needsReview){
      const summary=reviewed.map(([id,b])=>id+' → '+String(b.node)+'.'+String(b.input)+(b.asset_list_json?' · JSON-массив файлов':'')).join('\n');
      const outputSummary=outputs.map(o=>'Выход: '+String(o?.node)+' / '+String(o?.history_key)+' · '+String(o?.extension??'legacy')+' · '+String(o?.media_type??'catalog')).join('\n');
      if(!window.confirm('Расширенные привязки workflow:\n'+(outputSummary?outputSummary+'\n':'')+summary+'\n\nCustom nodes исполняются на Compute. Убедись, что каждый изменяемый параметр безопасен для любых разрешённых значений и не позволяет выполнять команды, обращаться к произвольным файлам или сети. Подтвердить именно эти привязки?'))return;
    }
    const result=await action.perform('/local/generation-workflows',{action:'register',workflow,expected_revision:existing?.revision??null,confirm_owner_review:needsReview});
    if(result.ok){setDraft('');await Promise.all([query.refetch(),inventory.refetch()]);}
  }
  async function remove(op:GenerationOperation){
    if(!window.confirm('Удалить workflow «'+op.label+'» из каталога?'))return;
    setError('');
    if((await action.perform('/local/generation-workflows',{action:'remove',id:op.id,revision:op.revision})).ok)await query.refetch();
  }
  return <details className="strata-disclosure"><summary><span>Workflow генерации</span><span className="secondary">{operations.length}</span><span className="disclosure-chevron" aria-hidden="true"/></summary>
    <div className="react-editor-body">
      <QueryState data={query.data} pending={query.isPending} error={query.error}>
        {query.data?.tabs.map(tab=><section key={tab.id}><strong>{tab.label}</strong>{tab.operations.map(op=><div key={op.id} className="launcher-row"><div className="launcher-row-copy"><strong>{op.label}</strong><p className="secondary">{op.id} · {op.revision.slice(0,8)}</p>{op.description&&<p className="secondary">{op.description}</p>}</div><button type="button" className="unload" disabled={disabled} onClick={()=>void remove(op)}>Удалить</button></div>)}</section>)}
        {query.data&&operations.length===0&&<p className="secondary">Нет зарегистрированных workflow. В автономном режиме регистрация не требуется.</p>}
      </QueryState>
      <div className="strata-engine-controls"><strong>Инвентарь моделей</strong><button type="button" className="unload" disabled={disabled||!running} onClick={async()=>{if((await action.perform('/local/generation-workflows',{action:'refresh_inventory'})).ok)await inventory.refetch();}}>Обновить</button></div>
      <QueryState data={inventory.data} pending={inventory.isPending} error={inventory.error}>
        {inventory.data?.inventory?<><p className="secondary">Последняя проверка · {inventory.data.client_graph_policy==='installed_nodes_v1'?`${Object.keys(inventory.data.installed_nodes??{}).length} установленных классов для автономных графов`:`${inventory.data.inventory.nodes.length} нод ограниченного режима`}</p>
        <details><summary>Модели и компоненты ({inventory.data.inventory.models.length})</summary>{inventory.data.inventory.models.map(m=><div key={m.loader+':'+m.input+':'+m.name} className="secondary">{m.name} · {m.loader}{inventory.data?.client_graph_policy==='installed_nodes_v1'?'':m.client_workflow_supported?' · Ограниченный граф':' · Через доверенный workflow'}</div>)}</details></>:<p className="secondary">Запусти ComfyUI и обнови инвентарь.</p>}
      </QueryState>
      <ApiGraphImport disabled={disabled} onBuild={json=>{setDraft(json);setError('');}}/>
      <label htmlFor="generation-workflow-json">Описание workflow (JSON)</label>
      <textarea id="generation-workflow-json" rows={6} value={draft} maxLength={1024*1024} spellCheck={false} onChange={e=>setDraft(e.target.value)} placeholder="JSON: tab_id, tab_label, operation, graph, bindings, output или outputs (опционально)"/>
      <p className="secondary">Для нескольких выходов укажи outputs: список node, history_key, extension (без точки), media_type. Старое поле output также поддерживается. Для проверенных входов — owner_reviewed: true в bindings; asset_list_json: true передаёт список имён файлов строкой JSON.</p>
      <p className="secondary">{running?'Доступные ноды и параметры будут проверены по API ComfyUI.':'Запусти ComfyUI для проверки нод и моделей перед регистрацией.'}</p>
      <button type="button" className="unload" disabled={disabled||!running||!draft.trim()} onClick={()=>void register()}>Зарегистрировать</button>
      {(error||action.error)&&<p className="settings-feedback" data-error="true">{error||action.error}</p>}
    </div>
  </details>;
}
