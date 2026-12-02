import type { Snapshot,Delegation } from '../api/types';
type Fields='closed'|'model_action'|'operation_model'|'benchmark_running'|'benchmark_profile_running'|'benchmark_stop_requested'|'benchmark_stage'|'benchmark_trial'|'benchmark_batch'|'delegated_model'|'model_error';
export type ModelActivity=Pick<Snapshot,Fields>&{delegations:Record<string,Pick<Delegation,'model'|'phase'>>};
export function projectActivity(snapshot:Snapshot):ModelActivity{
  const {closed,model_action,operation_model,benchmark_running,benchmark_profile_running,benchmark_stop_requested,benchmark_stage,benchmark_trial,benchmark_batch,delegated_model,model_error}=snapshot;
  return {closed,model_action,operation_model,benchmark_running,benchmark_profile_running,benchmark_stop_requested,benchmark_stage,benchmark_trial,benchmark_batch,delegated_model,model_error,
    delegations:Object.fromEntries(Object.entries(snapshot.delegations).map(([id,{model,phase}])=>[id,{model,phase}]))};
}
