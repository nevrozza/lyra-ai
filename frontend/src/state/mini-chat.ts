import type { View } from './navigation';

export interface MiniChatState {
  view: View;
  mode: 'auto' | 'open' | 'minimized' | 'closed';
}

// Keep the window open through completion. Closing it suppresses automatic
// reopening until the user returns to Projects. Overview can host its own
// docked chat; do not interrupt a conversation started directly there.
export function nextMiniChat(state: MiniChatState, view: View, active: boolean): MiniChatState {
  const mode = view === 'projects' ? 'auto' :
    state.mode === 'auto' && active && (view !== 'overview' || state.view === 'projects') ? 'open' : state.mode;
  return state.view === view && state.mode === mode ? state : {view,mode};
}
