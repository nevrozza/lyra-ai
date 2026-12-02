import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const context = vm.createContext({});
const source = readFileSync(new URL('../js/connection-notifications.js', import.meta.url), 'utf8');
vm.runInContext(source.replace(/^import .*;\s*$/gm, '').replace(/export /g, ''), context);

function fixture() {
  const events = [], jobs = new Map();
  let next = 0;
  const monitor = context.createConnectionMonitor({
    showLoss: stopped => events.push(stopped ? 'stopped' : 'lost'),
    hideLoss: () => events.push('restored'),
    showDevice: online => events.push(online ? 'connected' : 'disconnected'),
    schedule: fn => { jobs.set(++next, fn); return next; },
    cancel: id => jobs.delete(id),
  });
  const flush = () => { for (const [id, fn] of [...jobs]) { jobs.delete(id); fn(); } };
  return { monitor, events, jobs, flush };
}
const online = { client_ready: true, device_id: 'a' };
const offline = { client_ready: false, device_id: 'a' };

test('only authoritative device changes notify, never initial or unknown status', () => {
  const { monitor, events } = fixture();
  monitor.observeDevice(offline);
  monitor.observeDevice(online);
  monitor.observeDevice(online);
  monitor.observeDevice(undefined);
  monitor.observeDevice({ client_ready: true });
  assert.deepEqual(events, ['connected']);
  monitor.observeDevice(offline);
  monitor.observeDevice(offline);
  assert.deepEqual(events, ['connected', 'disconnected']);
});

test('host errors alone never disconnect a device and recovery cancels a transient modal', () => {
  const { monitor, events, jobs, flush } = fixture();
  monitor.observeDevice(online);
  monitor.hostUnavailable();
  monitor.hostUnavailable();
  assert.equal(jobs.size, 1);
  monitor.hostAvailable();
  flush();
  assert.deepEqual(events, []);
  monitor.hostUnavailable();
  flush();
  assert.deepEqual(events, ['lost']);
  monitor.hostUnavailable();
  monitor.hostUnavailable();
  assert.deepEqual(events, ['lost']);
  monitor.hostAvailable();
  monitor.observeDevice(online);
  assert.deepEqual(events, ['lost', 'restored']);
});

test('explicit stop opens immediately and successful connection closes it', () => {
  const { monitor, events, jobs } = fixture();
  monitor.hostUnavailable();
  monitor.hostUnavailable(true);
  assert.equal(jobs.size, 0);
  assert.deepEqual(events, ['stopped']);
  monitor.hostAvailable();
  assert.deepEqual(events, ['stopped', 'restored']);
});

test('replacement enrollment reports departure and arrival without repeated notifications', () => {
  const { monitor, events } = fixture();
  monitor.observeDevice(online);
  const replacement = { client_ready: true, device_id: 'b' };
  monitor.observeDevice(replacement);
  monitor.observeDevice(replacement);
  assert.deepEqual(events, ['disconnected', 'connected']);
});

test('a later explicit shutdown updates an already visible lost dialog exactly once', () => {
  const { monitor, events, flush } = fixture();
  monitor.hostUnavailable();
  flush();
  monitor.hostUnavailable(true);
  monitor.hostUnavailable(true);
  monitor.hostUnavailable();
  assert.deepEqual(events, ['lost', 'stopped']);
  monitor.hostAvailable();
  assert.deepEqual(events, ['lost', 'stopped', 'restored']);
});
