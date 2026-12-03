import { useId,useRef,useState,useEffect,type CSSProperties } from 'react';
import {useQuery} from '@tanstack/react-query';
import {readGlobal} from '../api/read';
import type {Memory} from '../api/types';
import {useConnection} from '../state/connections';
import {QueryState} from '../components/QueryState';
type RamBreakdown={physical:Memory|null;applications:{name:string;bytes:number}[]|null;windows_bytes?:number|null;other_process_bytes?:number|null;unattributed_bytes?:number|null};
const amount=(bytes:number)=> (bytes/2**30).toLocaleString('ru-RU',{maximumFractionDigits:2})+' GiB';
export function RamDetails({value,limit}:{value:Memory|null;limit?:number}){
  const [open,setOpen]=useState(false);
  const online=useConnection(state=>state.online&&!state.local?.closed);
  const query=useQuery({queryKey:['global','ram-details'],enabled:online&&open,queryFn:({signal})=>readGlobal<RamBreakdown>('/ram',signal),staleTime:0,gcTime:0,refetchInterval:5000,refetchIntervalInBackground:false,retry:false});
  const ref=useRef<HTMLDialogElement>(null),id=useId();
  useEffect(()=>{if(open&&!online)setOpen(false);},[online,open]);
  useEffect(()=>{const dialog=ref.current;if(open&&dialog&&!dialog.open)dialog.showModal();return()=>{if(dialog?.open)dialog.close();};},[open]);
  const details=open&&!query.isError?query.data:undefined;
  const ram=details?.physical??value;
  const percent=ram&&ram.total>0?Math.max(0,Math.min(100,ram.used/ram.total*100)):null;
  return <><button className="metric ram-trigger" type="button" aria-haspopup="dialog" aria-controls={id} disabled={!online} onClick={()=>setOpen(true)}><span>RAM</span><span className="ram-total"><output>{ram?amount(ram.used)+' / '+amount(ram.total):'—'}</output><span className="chevron" aria-hidden="true"/></span>
    {percent!==null&&<span className="lyra-ram-meter"><meter min={0} max={100} value={percent} aria-label="Загрузка RAM" data-motion-meter="" style={{'--meter-fill':percent+'%'} as CSSProperties}/>{limit!=null&&<span className="lyra-limit-marker" aria-hidden="true" style={{left:Math.max(0,Math.min(100,limit))+'%'}}/>}</span>}</button>
    {open&&<dialog id={id} ref={ref} className="ram-dialog" aria-label="Использование RAM" onCancel={e=>{e.preventDefault();setOpen(false);}} onClick={e=>{if(e.target===e.currentTarget){const r=e.currentTarget.getBoundingClientRect();if(e.clientX<r.left||e.clientX>r.right||e.clientY<r.top||e.clientY>r.bottom)setOpen(false);}}}>
      <header className="panel-header"><h2>Использование RAM</h2><button className="unload" type="button" onClick={()=>setOpen(false)}>Закрыть</button></header>
      <div className="ram-breakdown"><QueryState data={details} pending={query.isPending} error={query.error}>
        {details&&<>{details.windows_bytes!=null&&<div className="ram-windows"><span>Windows · ядро и драйверы</span><output>{amount(details.windows_bytes)}</output></div>}
          {!details.applications?.length&&<p className="secondary">{details.applications===null?'Данные по приложениям недоступны.':'Нет приложений от 300 МБ.'}</p>}
          <ul className="compute-ram-list" aria-label="Приложения по использованию RAM">{details.applications?.map((app,i)=><li key={app.name+':'+i}><span>{app.name}</span><output>{amount(app.bytes)}</output></li>)}</ul>
          <dl className="ram-remainder">{!!details.other_process_bytes&&<div><dt title="Измеренные процессы ниже порога или за пределами топ-7">Другие процессы</dt><dd>{amount(details.other_process_bytes)}</dd></div>}{details.unattributed_bytes!=null&&<div><dt title="Общая, сжатая память и системные выделения">Прочая память</dt><dd>{amount(details.unattributed_bytes)}</dd></div>}</dl></>}
      </QueryState></div>
    </dialog>}
  </>;
}
