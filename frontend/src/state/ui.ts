import { create } from 'zustand';
import { validDevice } from '../api/scope';
import { dashboardLocation, isView, initialDevice, type View } from './navigation';

type Selection = { project: number; chat: number };
function initial() {
  const params = new URLSearchParams(window.location.search);
  const device = initialDevice(window.location.pathname, params);
  let view: unknown = params.get('view');
  if (!isView(view)) {
    try { view = localStorage.getItem('lyra.dashboard.view'); } catch { /* optional storage */ }
  }
  return { view: isView(view) ? view : 'projects' as const, device };
}
interface UiState {
  view: View;
  layoutRevision:number;
  resetLayout():void;
  device: string | null;
  selections: Record<string, Selection | undefined>;
  archived: Record<string, boolean | undefined>;
  collapsedProjects: Record<string, number[] | undefined>;
  collapsedGroups: Record<string,string[]|undefined>;
  toggleGroup(scope:string,group:string):void;
  inspectedModels: Partial<Record<'both' | 'ollama' | 'rustingstrata', string>>;
  navigate(view: View): void;
  chooseDevice(device: string | null): void;
  restoreLocation(): void;
  select(scope: string, selection: Selection): void;
  showArchived(scope: string, archived: boolean): void;
  toggleProject(scope:string, project:number):void;
  selectModel(mode: 'both' | 'ollama' | 'rustingstrata', model: string): void;
}
export const useUi = create<UiState>((set, get) => ({
  ...initial(),
  layoutRevision:0,
  resetLayout(){
    try{for(const key of Object.keys(localStorage))if(key.startsWith('lyra.panel.')||key.startsWith('lyra.layout.')||key==='lyra.compute.benchmark.width'||key==='lyra.compute.benchmark.collapsed')localStorage.removeItem(key);}catch{}
    set(state=>({layoutRevision:state.layoutRevision+1,collapsedProjects:{},collapsedGroups:{}}));
  },
  selections: {}, archived: {}, collapsedProjects:{}, collapsedGroups:{}, inspectedModels: {},
  navigate(view) {
    if (view === get().view) return;
    set({ view });
    try { localStorage.setItem('lyra.dashboard.view', view); } catch { /* optional storage */ }
    window.history.pushState(null, '', dashboardLocation(view, get().device));
  },
  chooseDevice(device) {
    if (device !== null && !validDevice(device)) return;
    set({ device });
    window.history.replaceState(null, '', dashboardLocation(get().view, device));
  },
  restoreLocation() { set(initial()); },
  select(scope, selection) { set(state => ({ selections: { ...state.selections, [scope]: selection } })); },
  showArchived(scope, archived) { set(state => ({ archived: { ...state.archived, [scope]: archived } })); },
  toggleProject(scope, project) { set(state=>{ const previous=state.collapsedProjects[scope]??[]; return {collapsedProjects:{...state.collapsedProjects,[scope]:previous.includes(project)?previous.filter(id=>id!==project):[...previous,project]}}; }); },
  toggleGroup(scope,group){set(state=>{const before=state.collapsedGroups[scope]??[];return {collapsedGroups:{...state.collapsedGroups,[scope]:before.includes(group)?before.filter(id=>id!==group):[...before,group]}};});},
  selectModel(mode, model) { set(state => ({ inspectedModels: { ...state.inspectedModels, [mode]: model } })); },
}));
