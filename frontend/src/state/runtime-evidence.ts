export interface Observation {
  at:number;elapsed_ms:number;status:string;samples:number;runner_gpu_bytes?:number|null;runner_ram_bytes?:number|null;
  system_gpu_peak_bytes?:number|null;system_ram_peak_bytes?:number|null;start_gpu_budget?:number|null;start_ram_budget?:number|null;
  output_tokens?:number|null;peak_input_tokens?:number|null;observed_context_tokens?:number|null;effective_output_tokens_per_second?:number|null;
}
export interface Profile {
  key:{model:string;identity?:string|null;context_tokens:number;thinking?:unknown;code_mode:boolean;concurrent:boolean;daemon_slots:number};
  runs:number;successful:number;oom:number;last_seen:number;observations:Observation[];
}
export function maxKnown(values:(number|null|undefined)[]){
  const known=values.filter((value):value is number=>typeof value==='number'&&Number.isFinite(value));
  return known.length?Math.max(...known):undefined;
}
export function runtimeTotals(profiles:Profile[]){
  return profiles.reduce((sum,p)=>({runs:sum.runs+p.runs,successful:sum.successful+p.successful,oom:sum.oom+p.oom,
    attributable:sum.attributable+p.observations.filter(o=>o.runner_gpu_bytes!=null&&o.observed_context_tokens===p.key.context_tokens&&!p.key.concurrent).length}),
    {runs:0,successful:0,oom:0,attributable:0});
}
export type Verdict='accepted'|'needs_changes'|'rejected'|'not_comparable';
export type Check='passed'|'failed'|'not_run';
export interface Feedback {verdict:Verdict;checks?:Check|null;check_evidence?:string|null}
export interface QualitySummary {
  tasks:number;completed_process:number;technical_or_unconfirmed:number;reviewed:number;first_review_accepted:number;
  first_review_needs_changes:number;accepted_without_root_retry:number;root_retried:number;accepted_after_changes:number;review_changes_unresolved:number;
  correction_steps:number;correction_completed:number;changed_executor:number;accepted_time_samples:number;accepted_time_total_ms:number;
  orchestrator_rated:number;orchestrator_accepted:number;user_rated:number;user_accepted:number;excluded_from_review_quality:number;
  orchestrator_checks_passed:number;orchestrator_checks_failed:number;user_checks_passed:number;user_checks_failed:number;
  root_attempt_outcomes?:Record<string,number>;root_outcomes?:Record<string,number>;review_runs_without_verdict:number;
}
export interface QualityRow {
  project_id:number;root_id:number;model:string;classification:{category:string;complexity:string};status:string;root_attempts:number;
  first_review?:Verdict|null;latest_review?:Verdict|null;correction_steps:number;fix_models:string[];reviewers:string[];
  orchestrator?:Feedback|null;user?:Feedback|null;started_at_ms:number;
}
export interface Quality {
  models:Record<string,QualitySummary>;by_category:{model:string;category:string;complexity:string;summary:QualitySummary}[];recent:QualityRow[];
}
export function feedbackInput(row:QualityRow,verdict:Verdict,checks:Check|'',evidence:string){
  if(row.status!=='completed')throw new Error('Можно оценить только завершённую задачу.');
  const required=checks==='passed'||checks==='failed';
  const text=required?evidence.trim():null;
  if(required&&(!text||new TextEncoder().encode(text).length>500))throw new Error('Укажи реально выполненную проверку и результат (до 500 байт).');
  return {project_id:row.project_id,root_id:row.root_id,verdict,checks:checks||null,check_evidence:text};
}
