import type {AgentReport,Trial} from './model-data';
export const scenarios=['file_filter','implement','bug_fix','refactor','mcp_filter','review','long_context'] as const;
export const scenarioTitles:Record<string,string>={file_filter:'Файлы',implement:'Реализация',bug_fix:'Исправление бага',refactor:'Рефакторинг',mcp_filter:'MCP',review:'Ревью',long_context:'Длинный контекст'};
export function verifiedMode(sample:Trial|undefined,context:number|undefined,on:boolean){
  return !!sample&&!!context&&context>0&&sample.observed_context_tokens===context&&!!sample.usage&&
    (on?(sample.usage.code_mode_calls??0)>0&&(sample.usage.nested_calls??0)>0:sample.usage.code_mode_calls===0);
}
export function comparableCodeMode(report:AgentReport){
  return !report.stopped_reason&&!!report.off?.passed&&!!report.on?.passed&&verifiedMode(report.off,report.context_tokens,false)&&verifiedMode(report.on,report.context_tokens,true);
}
export function totalTokens(sample?:Trial){
  const u=sample?.usage;return u?.input_tokens==null||u.output_tokens==null?undefined:u.input_tokens+u.output_tokens;
}
export function relativeChange(off?:number,on?:number){
  return off!=null&&on!=null&&Number.isFinite(off)&&Number.isFinite(on)&&off>0&&on>=0?(on-off)/off*100:undefined;
}
export function countEvidence(samples:Trial[],context:number|undefined,on:boolean){
  const verified=samples.filter(sample=>verifiedMode(sample,context,on));
  return {attempted:samples.length,passed:samples.filter(s=>s.passed).length,verified:verified.length,verifiedPassed:verified.filter(s=>s.passed).length};
}
