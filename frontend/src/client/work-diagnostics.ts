// Explicit field allowlist. Never serialize a whole chat, raw provider
// response, prompt, path, tool argument, tool result or error message.
type Row=Record<string,unknown>;
type Input={mode:string;model:string;node_id:string;status:string;thinking_mode?:string|null;duration_ms?:number|null;ui_tools?:unknown[];progress?:{ui_tools?:unknown[]};history_error?:string|null;usage?:Record<string,number>|null};
const obj=(v:unknown):Row=>v!==null&&typeof v==='object'&&!Array.isArray(v)?v as Row:{};
function numbers(v:unknown,keys:string[]):Row{
 const source=obj(v),out:Row={};
 for(const k of keys){const n=source[k];if(typeof n==='number'&&Number.isFinite(n)&&n>=0)out[k]=n;}
 return out;
}
const oneOf=(v:unknown,values:string[])=>typeof v==='string'&&values.includes(v)?v:undefined;
const usageKeys=['prompt_tokens','completion_tokens','total_tokens','cached_tokens','cache_miss_tokens','reasoning_tokens'];
function inference(row:Row){
 const d=obj(row.diagnostic);
 return {...numbers(row,['round']),provider:oneOf(d.provider,['rustingstrata','ollama','lyra-responses','lyra-compatible']),
  ...numbers(d,['transport_ms','first_model_ms','last_model_ms','model_events','wire_bytes','tool_reply_gap_ms']),
  request:numbers(d.request,['message_count','advertised_tools','context_limit']),
  usage:numbers(d.usage,usageKeys),
  stopped:typeof d.stopped==='boolean'?d.stopped:undefined,
  transport_ok:typeof d.transport_ok==='boolean'?d.transport_ok:undefined};
}
function tool(row:Row){
 return {...numbers(row,['round','argument_bytes','generation_ms','execution_ms','drain_ms']),
  name:typeof row.name==='string'&&/^[a-zA-Z0-9_-]{1,80}$/.test(row.name)?row.name:'other',
  phase:oneOf(row.phase,['generating','queued','executing','returned']),
  status:oneOf(row.status,['ok','error','unknown','pending','cancelled']),
  wire:numbers(row.wire_stream,['first_model_ms','first_argument_ms','first_fragment_bytes','fragments','argument_bytes','last_argument_ms'])};
}
export function workDiagnostics(turns:Input[]){
 return {schema:1,kind:'lyra_work_performance',created_at:new Date().toISOString(),
  notes:['Times are observed on Client, not server compute timings. First model event includes transport/queue/prefill. Missing counters were not reported; zero is meaningful.','Only project Work turns are included. Historical or interrupted turns may lack round metrics.'],
  turns:turns.filter(t=>t.mode==='work').map(t=>{
   const rows=(t.progress?.ui_tools??t.ui_tools??[]).map(obj);
   return {model:t.model,node_kind:t.node_id.startsWith('pc:')?'compute':t.node_id.startsWith('api:')?'api':'other',
    status:oneOf(t.status,['queued','running','completed','unknown','attention','failed','cancelled','blocked','stopping','incomplete','interrupted']),
    thinking_mode:oneOf(t.thinking_mode,['none','off','on','minimal','low','medium','high','xhigh']),
    ...numbers(t,['duration_ms']),history_unavailable:!!t.history_error,
    aggregate_usage:numbers(t.usage,usageKeys),
    rounds:rows.filter(r=>r.kind==='inference').map(inference),
    performance_recovery:rows.filter(r=>r.kind==='recovery').map(r=>({...numbers(r,['round']),status:oneOf(r.status,['recovering','reloaded','failed','skipped'])})),
    tools:rows.filter(r=>typeof r.name==='string').map(tool)};
  })};
}
export function downloadWorkDiagnostics(turns:Input[]){
 const blob=new Blob([JSON.stringify(workDiagnostics(turns),null,2)],{type:'application/json'});
 const url=URL.createObjectURL(blob),link=document.createElement('a');
 link.href=url;link.download='lyra-work-diagnostics-'+new Date().toISOString().replace(/[:.]/g,'-')+'.json';
 link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
}
