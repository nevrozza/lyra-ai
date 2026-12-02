import { useEffect,useRef,useState } from 'react';
import { useConnection,usePairing } from '../state/connections';
interface Toast {id:number;connected:boolean;name:string}
export function ConnectionNotifications(){
  const online=useConnection(state=>state.online);
  const closed=useConnection(state=>state.local?.closed===true);
  const pairing=usePairing();
  const [lost,setLost]=useState(false);
  const [toasts,setToasts]=useState<Toast[]>([]);
  const dialog=useRef<HTMLDialogElement>(null);
  const device=useRef<{id:string|null;name:string}|undefined>(undefined);
  const next=useRef(0);
  useEffect(()=>{
    if(online){setLost(false);return;}
    if(closed){setLost(true);return;}
    const timer=setTimeout(()=>setLost(true),1500);
    return()=>clearTimeout(timer);
  },[online,closed]);
  useEffect(()=>{
    const node=dialog.current;if(!node)return;
    if(lost&&!node.open)node.showModal();
    else if(!lost&&node.open)node.close();
  },[lost]);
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
    <div className="device-notifications react-toasts" aria-live="polite">{toasts.map(toast=><DeviceToast key={toast.id} toast={toast} close={()=>setToasts(old=>old.filter(item=>item.id!==toast.id))}/>)}</div>
    <dialog ref={dialog} className="react-editor" onCancel={event=>event.preventDefault()}>
      <h2>{closed?'Lyra остановлена':'Соединение с Lyra потеряно'}</h2>
      <p className="secondary">Проверь, что Lyra запущена. Дашборд подключится автоматически, не сбрасывая открытый чат.</p>
      <button onClick={()=>window.dispatchEvent(new Event('lyra-reconnect'))}>Повторить подключение</button>
    </dialog>
  </>;
}
function DeviceToast({toast,close}:{toast:Toast;close():void}){
  const callback=useRef(close);callback.current=close;
  useEffect(()=>{const timer=setTimeout(()=>callback.current(),5000);return()=>clearTimeout(timer);},[]);
  return <div className="device-toast" data-state={toast.connected?'connected':'disconnected'}>
    <div className="device-toast-copy"><strong>{toast.connected?'Устройство подключено':'Устройство отключено'}</strong><p>{toast.name} · {toast.connected?'готово к работе':'не в сети'}</p></div>
    <button className="device-toast-close unload" aria-label="Закрыть уведомление" onClick={close}>×</button>
  </div>;
}
