import { useEffect,useRef,useState } from 'react';
import {useDialogBackdrop} from './Dialog';
import { useConnection,usePairing } from '../state/connections';
export interface Toast {id:number;connected:boolean;name:string}
export function ConnectionNotifications(){
  const online=useConnection(state=>state.online);
  const closed=useConnection(state=>state.local?.closed===true);
  const pairing=usePairing();
  const [lost,setLost]=useState(false);
  const [toasts,setToasts]=useState<Toast[]>([]);
  const device=useRef<{id:string|null;name:string}|undefined>(undefined);
  const next=useRef(0);
  useEffect(()=>{
    if(online){setLost(false);return;}
    if(closed){setLost(true);return;}
    const timer=setTimeout(()=>setLost(true),1500);
    return()=>clearTimeout(timer);
  },[online,closed]);
  useEffect(()=>{
    // Failed status reads are not disconnection evidence.
    const status=pairing.data;
    if(!pairing.isSuccess||!status||typeof status.client_ready!=='boolean'||(status.client_ready&&!status.device_id))return;
    const current={id:status.client_ready?status.device_id??null:null,name:status.device_name||'Lyra Client'};
    const previous=device.current;device.current=current;
    if(!previous||previous.id===current.id)return;
    const events:Toast[]=[];
    if(previous.id)events.push({id:++next.current,connected:false,name:previous.name});
    if(current.id)events.push({id:++next.current,connected:true,name:current.name});
    setToasts(old=>[...old,...events].slice(-2));
  },[pairing.isSuccess,pairing.data]);
  return <>
    <div className="device-notifications" aria-live="polite">{toasts.map(toast=><DeviceToast key={toast.id} toast={toast} close={()=>setToasts(old=>old.filter(item=>item.id!==toast.id))}/>)}</div>
    <DisconnectDialog lost={lost} title={closed?'Lyra остановлена':'Соединение с Lyra потеряно'} retry={()=>window.dispatchEvent(new Event('lyra-reconnect'))}/>
  </>;
}
export function DisconnectDialog({lost,title,retry}:{lost:boolean;title:string;retry():void}){
  const dialog=useRef<HTMLDialogElement>(null);
  const backdrop=useDialogBackdrop(()=>dialog.current?.close());
  useEffect(()=>{
    const node=dialog.current;if(!node)return;
    // Only react to outage transitions. Dismissing the native dialog leaves
    // lost=true until a successful reconnect, so retries do not reopen it.
    if(lost&&!node.open)node.showModal();
    else if(!lost&&node.open)node.close();
  },[lost]);
  return <dialog ref={dialog} {...backdrop} className="lyra-disconnected-dialog" aria-labelledby="lyra-disconnected-title" aria-describedby="lyra-disconnected-detail">
      <div className="lyra-disconnected-body"><button type="button" className="device-toast-close lyra-disconnected-close unload" aria-label="Закрыть диалог" title="Закрыть" onClick={()=>dialog.current?.close()}>×</button><span className="lyra-disconnected-icon" aria-hidden="true"><svg width="30" height="30" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round"><path d="M2 2l20 20M5 8a12 12 0 0 1 17 2M2 10l1-1m4 5a8 8 0 0 1 7-2m3 2 1 1m-8 3a3 3 0 0 1 4 0M12 21h.01"/></svg></span>
      <h2 id="lyra-disconnected-title">{title}</h2>
      <p id="lyra-disconnected-detail" className="secondary">Проверь, что приложение запущено. Открытый чат сохранится.</p>
      <div className="lyra-reconnecting"><span className="lyra-reconnecting-dot" aria-hidden="true"/><span>Автоматическое переподключение…</span></div>
      <button id="lyra-disconnected-retry" type="button" className="unload" autoFocus onClick={retry}>Повторить подключение</button></div>
    </dialog>;
}
export function DeviceToast({toast,close}:{toast:Toast;close():void}){
  const callback=useRef(close);callback.current=close;
  useEffect(()=>{const timer=setTimeout(()=>callback.current(),5000);return()=>clearTimeout(timer);},[]);
  return <div className="device-toast" data-state={toast.connected?'connected':'disconnected'}>
    <span className="device-toast-icon" aria-hidden="true"><svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round"><path d={toast.connected?'M3 5h18v12H3zM2 21h20M8 11l3 3 5-6':'M3 5h18v12H3zM2 21h20M9 9l6 5m0-5-6 5'}/></svg></span><div className="device-toast-copy"><strong>{toast.connected?'Устройство подключено':'Устройство отключено'}</strong><p>{toast.name} · {toast.connected?'готово к работе':'не в сети'}</p></div>
    <button className="device-toast-close unload" aria-label="Закрыть уведомление" onClick={close}>×</button>
  </div>;
}
