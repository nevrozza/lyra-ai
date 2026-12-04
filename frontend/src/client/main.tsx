import {useEffect,useState} from 'react';
import {Viewer} from './Viewer';
import {createRoot} from 'react-dom/client';
import {QueryClientProvider} from '@tanstack/react-query';
import {initializeOwner} from './api';
import {clientQueries} from './state';
import {ClientApp} from './ClientApp';
import '../../../web/app.css';
import '../../../web/client.css';
import '../dashboard.css';
function Shell(){
  const [viewer,setViewer]=useState(()=>location.pathname==='/viewer');
  useEffect(()=>{const update=()=>setViewer(location.pathname==='/viewer');window.addEventListener('popstate',update);return()=>window.removeEventListener('popstate',update);},[]);
  function navigate(next:boolean,nodeId?:string){history.pushState(null,'',next?'/viewer'+(nodeId?'?node='+encodeURIComponent(nodeId):''):'/');setViewer(next);}
  const nodeId=new URLSearchParams(location.search).get('node')??undefined;
  return viewer?<Viewer back={()=>navigate(false)} nodeId={nodeId}/>:<ClientApp openViewer={id=>navigate(true,id)}/>;
}
void initializeOwner().then(()=>createRoot(document.getElementById('root')!).render(<QueryClientProvider client={clientQueries}><Shell/></QueryClientProvider>));
