export const isRs = (name: string) => name.startsWith('rustingstrata::');
export const modelPrefix = (name: string) => isRs(name) ? '/model/rustingstrata' : '/model';
export const benchmarkPath = (name: string) => modelPrefix(name) + '/benchmark';
export const sameModel = (left: string, right: string) => left === right || left === right + ':latest' || left + ':latest' === right;
export type RoutingMode = 'both' | 'ollama' | 'rustingstrata';
export const analysisPath = (mode: RoutingMode) => mode === 'both' ? '/model/benchmark/both/analysis' :
  (mode === 'ollama' ? '/model/benchmark/analysis' : '/model/rustingstrata/benchmark/analysis');

const writes = new Set([
  '/model/load', '/model/unload', '/model/pin', '/model/select', '/model/display-name',
  '/model/description', '/model/thinking', '/model/context', '/model/code-mode', '/model/routing', '/model/intelligence',
  '/model/benchmark/ordered', '/model/benchmark/ordered/stop', '/model/benchmark/stop', '/model/benchmark/scenarios',
  '/model/benchmark/analysis', '/model/benchmark/both/analysis',
  '/model/rustingstrata/action', '/model/rustingstrata/preferences', '/model/rustingstrata/context',
  '/model/rustingstrata/benchmark/stop', '/model/rustingstrata/benchmark/analysis',
  '/model/rustingstrata/start', '/model/rustingstrata/stop', '/model/rustingstrata/settings',
  '/model/rustingstrata/pick-executable', '/model/rustingstrata/connect', '/model/rustingstrata/disconnect',
  '/model/ollama/start', '/model/ollama/stop', '/local/engine-startup', '/projects/pick-folder',
  '/model/resources', '/model/runtime-profiles/reset', '/model/delegation-quality/feedback',
]);
export function globalWritePath(path: string) {
  const [base, query] = path.split('?');
  if (!writes.has(base) || (query !== undefined && !(base === '/model/intelligence' &&
      /^(mode=(both|ollama|rustingstrata))$/.test(query))) || path.includes('#') || path.split('?').length > 2)
    throw new Error('Unsupported global mutation');
  return path;
}
export function actionRequest(name: string, action: 'load' | 'unload' | 'pin' | 'unpin') {
  if (isRs(name)) return { path: '/model/rustingstrata/action', body: { model: name, action } };
  return { path: '/model/' + (action === 'unpin' ? 'pin' : action),
    body: action === 'pin' || action === 'unpin' ? { pinned: action === 'pin' } : undefined };
}
