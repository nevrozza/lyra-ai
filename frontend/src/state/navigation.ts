import { validDevice } from '../api/scope.ts';
export const views = ['projects', 'models', 'system', 'tools', 'overview'] as const;
export type View = typeof views[number];
export function isView(value: unknown): value is View {
  return typeof value === 'string' && (views as readonly string[]).includes(value);
}
export function dashboardLocation(view: View, device: string | null): string {
  const params = new URLSearchParams({ view });
  if (device) params.set('client', device);
  return '/?' + params.toString();
}

export const unresolvedClient = 'unresolved-client';
export function initialDevice(path: string, params: URLSearchParams): string | null {
  const explicit = params.get('device') ?? params.get('client');
  if (validDevice(explicit)) return explicit;
  // A malformed/stale client deep link must never silently open local projects.
  return path === '/client-dashboard' || explicit !== null ? unresolvedClient : null;
}
