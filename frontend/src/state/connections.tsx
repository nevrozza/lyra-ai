import { useEffect } from 'react';
import { useQuery, replaceEqualDeep } from '@tanstack/react-query';
import { create } from 'zustand';
import { readGlobal } from '../api/read';
import { localScope, type Scope, validDevice } from '../api/scope';
import type { PairStatus, Snapshot } from '../api/types';
import { keys, queries, queueInvalidation } from './query';
import { useUi } from './ui';

interface ConnectionState {
  online: boolean;
  uiChanged?: boolean;
  local?: Snapshot;
  client?: { device: string; epoch: string; snapshot: Snapshot };
}
export const useConnection = create<ConnectionState>(() => ({ online: false }));

function invalidate(previous: Snapshot | undefined, next: Snapshot) {
    if (!previous || previous.metrics_revision !== next.metrics_revision ||
        previous.benchmark_revision !== next.benchmark_revision)
      queueInvalidation(keys.metrics, { queryKey: keys.metrics });
    if (!previous || previous.benchmark_revision !== next.benchmark_revision) {
      const evidence = ['global','model-evidence'];
      queueInvalidation(evidence, {queryKey:evidence});
      const prefix = ['global', 'model-record'];
      queueInvalidation(prefix, { queryKey: prefix });
      const analysis = ['global', 'benchmark-analysis'];
      queueInvalidation(analysis, { queryKey: analysis });
      const thinking = ['global','thinking'];
      queueInvalidation(thinking, { queryKey: thinking });
      const estimate = ['global', 'context-estimate'];
      queueInvalidation(estimate, { queryKey: estimate });
    }
    if (!previous) {
      queueInvalidation(['global', 'settings'], { queryKey: ['global', 'settings'] });
      queueInvalidation(['global', 'roles'], { queryKey: ['global', 'roles'] });
    }
}

function LocalEvents() {
  useEffect(() => {
    let source: EventSource;
    let previous: Snapshot | undefined;
    function connect() {
      source?.close();
      previous = undefined;
      useConnection.setState({ online: false, local: undefined, client: undefined });
      source = new EventSource('/events');
    source.onmessage = event => {
      let next: Snapshot;
      try { next = JSON.parse(event.data) as Snapshot; } catch { return; }
      if (next.closed) {
        useConnection.setState({ online: false, local: next });
        previous = undefined;
        return;
      }
      const revision = document.querySelector<HTMLMetaElement>('meta[name="lyra-ui-revision"]')?.content;
      const uiChanged = !import.meta.env.DEV && !!revision && !!next.ui_revision && revision !== next.ui_revision;
      next = replaceEqualDeep(previous, next) as Snapshot;
      useConnection.setState({ online: true, local: next, uiChanged });
      invalidate(previous, next);
      previous = next;
    };
    source.onerror = () => {
      previous = undefined;
      useConnection.setState({ online: false, client: undefined });
    };
    }
    connect();
    window.addEventListener('lyra-reconnect', connect);
    return () => { source.close(); window.removeEventListener('lyra-reconnect', connect); };
  }, []);
  return null;
}

export function usePairing(poll = false) {
  return useQuery({
    queryKey: keys.pairing,
    // Retain only public-to-owner identity/epoch metadata, never pairing codes.
    queryFn: async ({ signal }) => {
      const status = await readGlobal<PairStatus & { pairing_code?: { code: string; expires_seconds: number } }>('/local/status', AbortSignal.any([signal, AbortSignal.timeout(6000)]));
      return {
        devices: (status.devices??[]).filter(device=>validDevice(device.device_id)),
        capacity: status.capacity??8,
        device_id: validDevice(status.device_id) ? status.device_id : null,
        device_name: status.device_name ?? null,
        dashboard_epoch: status.dashboard_epoch ?? null,
        client_ready: typeof status.client_ready === 'boolean' ? status.client_ready : undefined,
        enabled: status.enabled, endpoint: status.endpoint, paired: status.paired,
        blocked: status.blocked, engine_control: status.engine_control,
        transport: status.transport, error: status.error,
        has_pairing_code: Boolean(status.pairing_code?.code && status.pairing_code.expires_seconds > 0),
      };
    },
    staleTime: 2_000, enabled: poll, refetchInterval: poll ? 2_000 : false, refetchOnMount: false,
  });
}

export function useProjectScope(): Scope | undefined {
  // Retired client deep links remain blocked, never fall back to a
  // same-numbered local project. The owner can explicitly choose Local.
  const device = useUi(state => state.device);
  return device ? undefined : localScope;
}

function PairingStatus() {
  usePairing(true);
  return null;
}

export function Connections() {
  return <><LocalEvents /><PairingStatus /></>;
}

export function snapshotFor(state: ConnectionState, scope: Scope): Snapshot | undefined {
  return scope.kind === 'local' && state.online ? state.local : undefined;
}
export function useScopedSnapshot(scope: Scope) {
  return useConnection(state => snapshotFor(state, scope));
}
export function useWritable(scope: Scope) {
  const available = useConnection(state => Boolean(snapshotFor(state, scope)));
  return available && canWrite(scope);
}
export function canWrite(scope: Scope) {
  if (import.meta.env.DEV) return false; // Vite is a read-only preview; Rust owns Origin validation.
  return scope.kind === 'local' && useUi.getState().device === null
    && Boolean(snapshotFor(useConnection.getState(), scope));
}
