import test from 'node:test';
import assert from 'node:assert/strict';
import { localScope, scopeKey, scopedRead } from '../src/api/scope.ts';
import { dashboardLocation } from '../src/state/navigation.ts';
import { changedHistory, matchesHistorySession, obsoleteClientKey } from '../src/state/revisions.ts';

const device = 'a'.repeat(64);
const remote = { kind: 'client', device, epoch: 'epoch-1' };
test('identical project IDs in separate scopes never share a query identity', () => {
  assert.notDeepEqual(scopeKey(localScope), scopeKey(remote));
  assert.notDeepEqual(scopeKey(remote), scopeKey({ ...remote, epoch: 'epoch-2' }));
  assert.notDeepEqual(scopeKey(remote), scopeKey({ ...remote, device: 'b'.repeat(64) }));
});
test('client reads use only their explicit epoch or enrollment', () => {
  assert.deepEqual(scopedRead(remote, '/projects/1/sessions/2'), {
    path: '/client-api/projects/1/sessions/2', headers: { 'X-Lyra-Dashboard-Epoch': 'epoch-1' },
  });
  assert.deepEqual(scopedRead({ ...remote, epoch: null }, '/projects'), {
    path: '/local/client-history/projects', headers: { 'X-Lyra-Dashboard-Device': device },
  });
  assert.throws(() => scopedRead({ ...remote, epoch: null }, '/dashboard/snapshot'));
  assert.throws(() => scopedRead(remote, '/metrics'));
  assert.throws(() => scopedRead(remote, '/projects/../local/status'));
});
test('navigation preserves the selected client across every tab', () => {
  assert.equal(dashboardLocation('models', device), '/?view=models&client=' + device);
  assert.equal(dashboardLocation('projects', device), '/?view=projects&client=' + device);
});
test('history invalidation is scoped to changed and completed chats', () => {
  const d = (id, revision) => ({ project_session_id: id, history_revision: revision });
  const before = { delegations: { 1: d(4, 1), 2: d(5, 1), 3: d(6, 1) } };
  const after = { delegations: { 1: d(4, 2), 3: d(6, 1) } };
  assert.deepEqual(changedHistory(before, after), [4, 5]);
});

test('history cache invalidates session ID rather than project ID',()=>{
 const prefix=[...scopeKey(remote),'history'];
 assert.equal(matchesHistorySession([...prefix,10,20],prefix,20),true);
 assert.equal(matchesHistorySession([...prefix,20,10],prefix,20),false);
 assert.equal(matchesHistorySession([...scopeKey(localScope),'history',10,20],prefix,20),false);
 assert.equal(matchesHistorySession([...scopeKey({...remote,epoch:'epoch-2'}),'history',10,20],prefix,20),false);
});

test('old online epochs are purged without discarding local or current offline data',()=>{
 assert.equal(obsoleteClientKey([...scopeKey(remote),'history',1,2],device,'epoch-2'),true);
 assert.equal(obsoleteClientKey([...scopeKey(remote),'history',1,2],device,'epoch-1'),false);
 assert.equal(obsoleteClientKey([...scopeKey({...remote,epoch:null}),'history',1,2],device,'epoch-2'),false);
 assert.equal(obsoleteClientKey([...scopeKey({...remote,epoch:null}),'history',1,2],null,null),true);
 assert.equal(obsoleteClientKey(['local','history',1,2],null,null),false);
});
