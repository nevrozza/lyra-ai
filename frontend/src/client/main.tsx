import {useEffect,useState} from 'react';
import {Viewer} from './Viewer';
import {createRoot} from 'react-dom/client';
import {QueryClientProvider} from '@tanstack/react-query';
import {initializeOwner,authorizeBrowser,clientOwnerWritable} from './api';
import {clientQueries,useStatus} from './state';
import {uiRevisionChanged} from './ui-revision';
import {ClientApp} from './ClientApp';
import {ClientConnectionNotifications} from './ConnectionNotifications';
import '../../../web/app.css';
import '../../../web/client.css';
import '../dashboard.css';
import '../chat-surface.css';
function Access({onAuthorized}:{onAuthorized:()=>void}){
  const [code,setCode]=useState('');
  const [error,setError]=useState('');
  const [pending,setPending]=useState(false);
  return <main className="panel" style={{maxWidth:480,margin:'12vh auto',padding:24}}><h1>Lyra Client</h1><p>Чтобы открыть локальные проекты, выбери «Copy browser access code» в трее Lyra Client и вставь одноразовый код.</p><form onSubmit={async e=>{e.preventDefault();setPending(true);setError('');try{await authorizeBrowser(code);setCode('');onAuthorized();}catch(e){setError(e instanceof Error?e.message:String(e));}finally{setPending(false);}}}><input aria-label="Код доступа" type="password" autoComplete="off" value={code} onChange={e=>setCode(e.target.value)}/><button disabled={pending||!code}>Войти</button></form>{error&&<p role="alert">{error}</p>}</main>;
}
function Shell(){
  const [authorized,setAuthorized]=useState(()=>import.meta.env.DEV||clientOwnerWritable());
  // A single status poll covers the main dashboard, compact sidebar and
  // viewer. Never reload because of a transient disconnect or 401.
  const status=useStatus(authorized&&!import.meta.env.DEV);
  useEffect(()=>{
    if(import.meta.env.DEV||!authorized||!status.isSuccess)return;
    const loaded=document.querySelector<HTMLMetaElement>('meta[name="lyra-ui-revision"]')?.content;
    if(uiRevisionChanged(loaded,status.data.ui_revision))location.reload();
  },[authorized,status.isSuccess,status.data?.ui_revision,status.dataUpdatedAt]);
  useEffect(()=>{const expire=()=>{clientQueries.clear();setAuthorized(false);};window.addEventListener('lyra-owner-expired',expire);return()=>window.removeEventListener('lyra-owner-expired',expire);},[]);
  const [viewer,setViewer]=useState(()=>location.pathname==='/viewer');
  useEffect(()=>{const update=()=>setViewer(location.pathname==='/viewer');window.addEventListener('popstate',update);return()=>window.removeEventListener('popstate',update);},[]);
  function navigate(next:boolean,nodeId?:string){history.pushState(null,'',next?'/viewer'+(nodeId?'?node='+encodeURIComponent(nodeId):''):'/');setViewer(next);}
  const nodeId=new URLSearchParams(location.search).get('node')??undefined;
  if(!authorized)return <Access onAuthorized={()=>setAuthorized(true)}/>;
  return <>{viewer?<Viewer back={()=>navigate(false)} nodeId={nodeId}/>:<ClientApp openViewer={id=>navigate(true,id)}/>}<ClientConnectionNotifications status={status.isSuccess?status.data:undefined} failed={status.isError} retry={()=>void status.refetch()}/></>;
}
void initializeOwner().then(()=>createRoot(document.getElementById('root')!).render(<QueryClientProvider client={clientQueries}><Shell/></QueryClientProvider>));
