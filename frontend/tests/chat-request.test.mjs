import test from 'node:test';
import assert from 'node:assert/strict';
import { scopedWrite, chatKey, localScope } from '../src/api/scope.ts';
import { requestFor, outcomeUnknown } from '../src/state/chat-request.ts';

const device = 'a'.repeat(64);
const remote = { kind: 'client', device, epoch: 'epoch-1' };
test('project writes preserve original authorization domain', () => {
  const body = { project_id: 1, project_session_id: 2 };
  assert.deepEqual(scopedWrite(remote, '/projects/run', body), {
    path: '/client-api/projects/run', headers: { 'X-Lyra-Dashboard-Epoch': 'epoch-1' },
  });
  assert.throws(() => scopedWrite({ ...remote, epoch: null }, '/projects/run', body));
  assert.throws(() => scopedWrite(remote, '/projects', body));
  assert.throws(() => scopedWrite(remote, '/projects/archive', { project_id: 1, archived: true }));
  assert.throws(() => scopedWrite(remote, '/local/engine-startup', {}));
  assert.deepEqual(scopedWrite(localScope, '/projects/run', body), { path: '/projects/run', headers: {} });
});
test('draft identity survives epoch changes but never crosses enrollment', () => {
  assert.equal(chatKey(remote, 1, 2), chatKey({ ...remote, epoch: null }, 1, 2));
  assert.notEqual(chatKey(remote, 1, 2), chatKey(localScope, 1, 2));
  assert.notEqual(chatKey(remote, 1, 2), chatKey({ ...remote, device: 'b'.repeat(64) }, 1, 2));
});
test('ambiguous identical retry uses the original receipt ID', () => {
  const body = { project_id: 1, project_session_id: 2, prompt: 'write file', model: 'qwen', mode: 'work' };
  const first = requestFor(undefined, body, () => 'first');
  assert.equal(requestFor(first, body, () => 'second'), first);
  assert.equal(requestFor(first, { ...body, prompt: 'other' }, () => 'second').request_id, 'second');
  assert.equal(requestFor(first, { ...body, model: 'other' }, () => 'second').request_id, 'second');
  assert.equal(requestFor(first, { ...body, mode: 'chat' }, () => 'second').request_id, 'second');
  for (const status of [undefined, 409, 500, 503]) assert.equal(outcomeUnknown(status), true);
  for (const status of [400, 403, 404]) assert.equal(outcomeUnknown(status), false);
});
