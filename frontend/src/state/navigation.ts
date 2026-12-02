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
