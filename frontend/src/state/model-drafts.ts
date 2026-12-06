import {create} from 'zustand';
import type {StrataLoadOptions} from './model-data';
import type {RoutingMode} from '../api/model-paths';

type Role='low'|'medium'|'high';
export type RoleDraft=Partial<Record<Role|'single',string|null>>&{strategy?:'single'|'tiers';keep_resident?:boolean;warm_on_start?:boolean};
export interface ModelDraft {
 context?:number|null;
 strataOptions?:StrataLoadOptions;
 contextOpen?:boolean;
 alias?:string;
 editingName?:boolean;
}
interface Drafts {
 models:Record<string,ModelDraft|undefined>;
 roles:Partial<Record<RoutingMode,RoleDraft>>;
 patchModel(name:string,patch:Partial<ModelDraft>):void;
 setRoles(mode:RoutingMode,draft:RoleDraft):void;
}
const emptyModel:ModelDraft={};
const emptyRoles:RoleDraft={};
// In-memory drafts only; do not persist configuration edits to browser storage.
export const useModelDrafts=create<Drafts>(set=>({
 models:{},roles:{},
 patchModel(name,patch){set(state=>{
  const updated={...(Object.hasOwn(state.models,name)?state.models[name]:undefined),...patch};
  const entries=Object.entries(state.models).filter(([key])=>key!==name);
  if(Object.values(updated).some(value=>value!==undefined&&value!==false))entries.push([name,updated]);
  return {models:Object.fromEntries(entries.slice(-32))};
 });},
 setRoles(mode,draft){set(state=>({roles:{...state.roles,[mode]:draft}}));},
}));
export function useModelDraft(name:string){
 const draft=useModelDrafts(state=>Object.hasOwn(state.models,name)?state.models[name]??emptyModel:emptyModel);
 const patch=(value:Partial<ModelDraft>)=>useModelDrafts.getState().patchModel(name,value);
 return {draft,patch};
}
export function useRoleDraft(mode:RoutingMode){
 const draft=useModelDrafts(state=>state.roles[mode]??emptyRoles);
 function setDraft(next:RoleDraft|((old:RoleDraft)=>RoleDraft)){
  const state=useModelDrafts.getState();
  state.setRoles(mode,typeof next==='function'?next(state.roles[mode]??emptyRoles):next);
 }
 return [draft,setDraft] as const;
}
