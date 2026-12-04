import type {Message} from '../api/types';
export type HistoryBlock={kind:'message';key:string;message:Message}|{kind:'activity';key:string;entries:Message[]};
export function groupHistory(entries:Message[],stableActivity=false):HistoryBlock[]{
  const blocks:HistoryBlock[]=[];
  let activity:Extract<HistoryBlock,{kind:'message'}>[]=[];
  const flush=()=>{const tool=activity.find(item=>item.message.tool)?.message.tool;
    if((activity.length>1&&tool)||(stableActivity&&activity.length))blocks.push({kind:'activity',key:'activity:'+(stableActivity?activity[0].key:tool!.id),entries:activity.map(item=>item.message)});
    else blocks.push(...activity);
    activity=[];
  };
  entries.forEach((message,index)=>{
    const key=message.tool?'tool:'+message.tool.id:message.request_id?'request:'+message.request_id:'message:'+message.role+':'+(message.timestamp??'unknown')+':'+index;
    const block={kind:'message' as const,key,message};
    if(message.tool||(message.role==='assistant'&&!message.text?.trim()&&message.thinking))activity.push(block);
    else{flush();blocks.push(block);}
  });
  flush();return blocks;
}
export function activityOpen(active:boolean,manual:boolean|undefined){return manual??active;}
