import { create } from 'zustand';
import { validDevice } from '../api/scope';
import { dashboardLocation, isView, type View } from './navigation';

type Selection = { project: number; chat: number };
function initial() {
  const params = new URLSearchParams(window.location.search);
  const device = params.get('device') ?? params.get('client');
  let view: unknown = params.get('view');
  if (!isView(view)) {
    try { view = localStorage.getItem('lyra.dashboard.view'); } catch { /* optional storage */ }
  }
  return { view: isView(view) ? view : 'projects' as const, device: validDevice(device) ? device : null };
}
interface UiState {
  view: View;
  device: string | null;
  selections: Record<string, Selection | undefined>;
  archived: Record<string, boolean | undefined>;
  inspectedModels: Partial<Record<'both' | 'ollama' | 'rustingstrata', string>>;
  navigate(view: View): void;
  chooseDevice(device: string | null): void;
  restoreLocation(): void;
  select(scope: string, selection: Selection): void;
  showArchived(scope: string, archived: boolean): void;
  selectModel(mode: 'both' | 'ollama' | 'rustingstrata', model: string): void;
}
export const useUi = create<UiState>((set, get) => ({
  ...initial(),
  selections: {}, archived: {}, inspectedModels: {},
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
  selectModel(mode, model) { set(state => ({ inspectedModels: { ...state.inspectedModels, [mode]: model } })); },
}));
