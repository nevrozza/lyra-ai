export type WatchdogTiming={deadline_ms:number;budget_seconds:number};
// The server owns the deadline. The UI only hides normal inter-token gaps.
export function visibleInactivity(timing:WatchdogTiming|null|undefined,now:number):number|null{
  if(!timing||!Number.isFinite(timing.deadline_ms)||!Number.isFinite(timing.budget_seconds)||timing.budget_seconds<=0)return null;
  const elapsed=Math.max(0,Math.min(timing.budget_seconds,Math.floor(timing.budget_seconds-(timing.deadline_ms-now)/1000)));
  return elapsed>=5?elapsed:null;
}
