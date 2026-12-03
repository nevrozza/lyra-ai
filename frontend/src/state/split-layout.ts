export const defaultSplitWidth=100/1.9;
export function clampSplitWidth(value:number):number{
  return Number.isFinite(value)?Math.min(70,Math.max(30,value)):defaultSplitWidth;
}
export function readSplitWidth(saved:string|null):number{
  if(saved===null||saved.trim()==='')return defaultSplitWidth;
  const n=Number(saved);
  return Number.isFinite(n)&&n>=30&&n<=70?n:defaultSplitWidth;
}
export function splitWidthAt(pointer:number,left:number,width:number,divider=16):number{
  const available=width-divider;
  return available>0?clampSplitWidth((pointer-left-divider/2)/available*100):defaultSplitWidth;
}
