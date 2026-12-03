export type OverviewWidths = [number,number,number];
export const defaultOverviewWidths:OverviewWidths=[1,1,1];

export function parseOverviewWidths(saved:string|null):OverviewWidths {
  try {
    const value:unknown=JSON.parse(saved??'null');
    if(Array.isArray(value)&&value.length===3&&value.every(n=>typeof n==='number'&&Number.isFinite(n)&&n>0)){
      const sum=value.reduce((a,b)=>a+b,0);
      if(Number.isFinite(sum)&&sum>0)return value.map(n=>n/sum*3) as OverviewWidths;
    }
  }catch{}
  return defaultOverviewWidths;
}

// Redistribute only the two columns adjacent to the dragged divider.
// On the two-column layout, the hidden third share is preserved.
export function resizeOverviewWidths(start:OverviewWidths,index:0|1,delta:number,available:number,columns:2|3):OverviewWidths{
  if(available<=0||!Number.isFinite(delta)||index>=columns-1)return start;
  const total=start.slice(0,columns).reduce((a,b)=>a+b,0);
  const pair=start[index]+start[index+1];
  const pairPixels=pair/total*available;
  const minPixels=Math.min(220,pairPixels/2);
  const minShare=pair*minPixels/pairPixels;
  const first=Math.max(minShare,Math.min(pair-minShare,start[index]+delta/available*total));
  const result:OverviewWidths=[...start];
  result[index]=first;
  result[index+1]=pair-first;
  return result;
}
