import {useEffect,useRef,useState,type CSSProperties,type ReactNode} from 'react';
import {useUi} from '../state/ui';
import {clampSplitWidth,defaultSplitWidth,readSplitWidth,splitWidthAt} from '../state/split-layout';

export function ResizableColumns({name,className,label,left,right}:{name:'system'|'tools';className:string;label:string;left:ReactNode;right:ReactNode}){
  const key='lyra.layout.'+name+'-width';
  const [width,setWidth]=useState(()=>{try{return readSplitWidth(localStorage.getItem(key));}catch{return defaultSplitWidth;}});
  const grid=useRef<HTMLDivElement>(null);
  const revision=useUi(state=>state.layoutRevision),seen=useRef(revision);
  useEffect(()=>{if(seen.current!==revision){seen.current=revision;setWidth(defaultSplitWidth);}},[revision]);
  function change(value:number){
    const next=clampSplitWidth(value);
    setWidth(next);
    try{localStorage.setItem(key,String(next));}catch{}
  }
  return <div ref={grid} className={className} style={{'--split-left':width+'fr','--split-right':(100-width)+'fr'} as CSSProperties}>
    <div className="react-model-side">{left}</div>
    <div className="lyra-layout-divider lyra-split-divider" role="separator" aria-label={label} aria-orientation="vertical" aria-valuemin={30} aria-valuemax={70} aria-valuenow={Math.round(width)} tabIndex={0} title="Перетащить для изменения ширины; двойной щелчок — сброс"
      onPointerDown={event=>{if(event.button!==0||!event.isPrimary)return;event.preventDefault();event.currentTarget.setPointerCapture(event.pointerId);}}
      onPointerMove={event=>{if(!event.currentTarget.hasPointerCapture(event.pointerId))return;const bounds=grid.current?.getBoundingClientRect();if(bounds&&bounds.width>16)change(splitWidthAt(event.clientX,bounds.left,bounds.width));}}
      onKeyDown={event=>{if(!['ArrowLeft','ArrowRight','Home','End'].includes(event.key))return;event.preventDefault();change(event.key==='Home'?30:event.key==='End'?70:width+(event.key==='ArrowLeft'?-1:1)*(event.shiftKey?5:1));}}
      onDoubleClick={()=>change(defaultSplitWidth)}/>
    <div className="react-model-side">{right}</div>
  </div>;
}
