import type { Snapshot } from '../api/types';

export function changedHistory(previous: Snapshot, next: Snapshot): number[] {
  const changed = new Set<number>();
  for (const [id, current] of Object.entries(next.delegations)) {
    const before = previous.delegations[id];
    if (current.project_session_id != null &&
        (!before || current.history_revision !== before.history_revision)) changed.add(current.project_session_id);
  }
  for (const [id, before] of Object.entries(previous.delegations)) {
    if (before.project_session_id != null && !next.delegations[id]) changed.add(before.project_session_id);
  }
  return [...changed];
}

export function matchesHistorySession(key:readonly unknown[],prefix:readonly unknown[],chat:number){
  // [...scope, 'history', project_id, session_id]
  return key.length===prefix.length+2&&prefix.every((part,index)=>key[index]===part)&&key[prefix.length+1]===chat;
}
