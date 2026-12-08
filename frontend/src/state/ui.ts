import { create } from 'zustand';
import { validDevice } from '../api/scope';
import {readTreePreferences, toggleTreeItem, type TreePreferences} from './disclosure-preferences';
import {pipelineViewPreference,type PipelineView} from '../client/pipelineBlueprint';
import { dashboardLocation, isView, initialDevice, type View } from './navigation';

type Selection = { project: number; chat: number };
const projectsKey='lyra.layout.collapsed-projects',groupsKey='lyra.layout.collapsed-groups';
function storedTree<T extends string|number>(key:string,kind:'string'|'number'):TreePreferences<T>{
  try{return readTreePreferences<T>(localStorage.getItem(key),kind);}catch{return {};}
}
function storePreference(key:string,value:unknown){try{localStorage.setItem(key,JSON.stringify(value));}catch{}}
function storedPanels():Record<string,boolean>{
  const values:Record<string,boolean>={};
  try{
    for(const key of Object.keys(localStorage))if(key.startsWith('lyra.panel.')){
      const value=localStorage.getItem(key);
      if(value==='true'||value==='false')values[key.slice('lyra.panel.'.length)]=value==='true';
    }
    const legacy=localStorage.getItem('lyra.compute.benchmark.collapsed');
    if(values.benchmark===undefined&&(legacy==='true'||legacy==='false'))values.benchmark=legacy==='true';
  }catch{}
  return values;
}
function initial() {
  const params = new URLSearchParams(window.location.search);
  const device = initialDevice(window.location.pathname, params);
  let view: unknown = params.get('view');
  if (!isView(view)) {
    try { view = localStorage.getItem('lyra.dashboard.view'); } catch { /* optional storage */ }
  }
  return { view: isView(view) ? view : 'projects' as const, device };
}
const pipelineViewKey='lyra.layout.pipeline-view';
function storedPipelineView():PipelineView{try{return pipelineViewPreference(JSON.parse(localStorage.getItem(pipelineViewKey)??'null'));}catch{return 'cards';}}
interface UiState {
  pipelineView:PipelineView;
  setPipelineView(view:PipelineView):void;
  view: View;
  layoutRevision:number;
  panelStates:Record<string,boolean>;
  setPanelState(name:string,collapsed:boolean):void;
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
  pipelineView:storedPipelineView(),
  setPipelineView(view){storePreference(pipelineViewKey,view);set({pipelineView:view});},
  panelStates:storedPanels(),
  setPanelState(name,collapsed){if(get().panelStates[name]===collapsed)return;storePreference('lyra.panel.'+name,collapsed);set(state=>({panelStates:{...state.panelStates,[name]:collapsed}}));},
  resetLayout(){
    try{for(const key of Object.keys(localStorage))if(key.startsWith('lyra.panel.')||key.startsWith('lyra.layout.')||key==='lyra.compute.benchmark.width'||key==='lyra.compute.benchmark.collapsed')localStorage.removeItem(key);}catch{}
    set(state=>({layoutRevision:state.layoutRevision+1,pipelineView:'cards',panelStates:{},collapsedProjects:{},collapsedGroups:{}}));
  },
  selections: {}, archived: {}, collapsedProjects:storedTree<number>(projectsKey,'number'), collapsedGroups:storedTree<string>(groupsKey,'string'), inspectedModels: {},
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
  toggleProject(scope, project) { const next=toggleTreeItem(get().collapsedProjects,scope,project);storePreference(projectsKey,next);set({collapsedProjects:next}); },
  toggleGroup(scope,group){const next=toggleTreeItem(get().collapsedGroups,scope,group);storePreference(groupsKey,next);set({collapsedGroups:next});},
  selectModel(mode, model) { set(state => ({ inspectedModels: { ...state.inspectedModels, [mode]: model } })); },
}));
