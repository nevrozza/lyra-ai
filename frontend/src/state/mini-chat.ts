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

export interface MiniChatSize { width:number; height:number }
export const defaultMiniChatSize:MiniChatSize={width:480,height:660};
const minSize:MiniChatSize={width:320,height:340};

export function parseMiniChatSize(saved:string|null):MiniChatSize {
  try {
    const value=JSON.parse(saved??'null') as MiniChatSize|null;
    if(value&&Number.isFinite(value.width)&&Number.isFinite(value.height)&&value.width>=minSize.width&&value.height>=minSize.height)
      return {width:Math.round(value.width),height:Math.round(value.height)};
  }catch{}
  return defaultMiniChatSize;
}

// The window is anchored at the lower right; moving the upper-left grip
// left/up increases its dimensions. CSS caps the effective size when the
// viewport is smaller than the preferred minimum.
export function resizeMiniChat(start:MiniChatSize,dx:number,dy:number,available:MiniChatSize):MiniChatSize {
  const clamp=(value:number,min:number,max:number)=>Math.round(Math.max(min,Math.min(value,Math.max(min,max))));
  return {width:clamp(start.width-dx,minSize.width,available.width),height:clamp(start.height-dy,minSize.height,available.height)};
}
