import {useEffect,useRef,useState,type CSSProperties} from 'react';
import {useUi} from '../state/ui';
import {SystemHardware} from './System';
import {HostConnection,RuntimeSettings,LauncherSettings} from './OwnerSettings';
import {Models} from './Models';
import {Journal} from './Journal';
import {Skills} from './Skills';
import {McpServers} from './McpServers';
import {CommandSettings} from './CommandApproval';
const storage='lyra.layout.model-workspace.width',defaultWidth=60;
export function Overview(){
 const [width,setWidth]=useState(()=>{try{const n=Number(localStorage.getItem(storage));return n>=35&&n<=75?n:defaultWidth;}catch{return defaultWidth;}});
 const revision=useUi(state=>state.layoutRevision),seen=useRef(revision),grid=useRef<HTMLDivElement>(null);
 useEffect(()=>{if(seen.current!==revision){seen.current=revision;setWidth(defaultWidth);}},[revision]);
 function resize(value:number){const next=Math.max(35,Math.min(75,value));setWidth(next);try{localStorage.setItem(storage,String(next));}catch{}}
 return <div className="compute-overview-grid" ref={grid} style={{'--overview-share':width+'%'} as CSSProperties}>
 <div className="compute-overview-left"><SystemHardware/><RuntimeSettings/></div>
 <div className="compute-overview-activity"><HostConnection/><LauncherSettings/><Journal/><McpServers/><Skills/><CommandSettings/></div>
 <div className="compute-overview-resizer" role="separator" aria-label="Ширина области моделей" aria-orientation="vertical" aria-valuemin={35} aria-valuemax={75} aria-valuenow={Math.round(width)} tabIndex={0}
 onPointerDown={e=>{if(e.button!==0||!e.isPrimary)return;e.preventDefault();e.currentTarget.focus({preventScroll:true});e.currentTarget.setPointerCapture(e.pointerId);}}
 onPointerMove={e=>{if(!e.currentTarget.hasPointerCapture(e.pointerId))return;const bounds=grid.current?.getBoundingClientRect();if(bounds)resize((bounds.right-e.clientX)/bounds.width*100);}}
 onKeyDown={e=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(e.key)){e.preventDefault();resize(e.key==='Home'?35:e.key==='End'?75:width+(e.key==='ArrowLeft'?2:-2));}}} onDoubleClick={()=>resize(defaultWidth)}/>
 <div className="compute-overview-models"><Models/></div>
 </div>;
}
