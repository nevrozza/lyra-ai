import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('../js/models.js', import.meta.url), 'utf8');
const ctx = vm.createContext({});
vm.runInContext(source.replace(/^import .*;\s*$/gm, '').replace(/export /g, ''), ctx);
const { isModelLoading } = ctx;

test('cold model loading follows provider-specific execution phases', () => {
  const phase = phase => [{ phase }];
  assert.equal(isModelLoading({ name: 'qwen', delegations: phase('starting_pi') }), false);
  assert.equal(isModelLoading({ name: 'qwen', delegations: phase('awaiting_provider') }), false);
  assert.equal(isModelLoading({ name: 'qwen', delegations: phase('awaiting_first_token') }), true);
  assert.equal(isModelLoading({ name: 'qwen', loaded: {}, delegations: phase('awaiting_first_token') }), false);
  assert.equal(isModelLoading({ name: 'qwen', delegations: phase('generating') }), false);
  assert.equal(isModelLoading({ name: 'rustingstrata::qwen', delegations: phase('preparing_provider') }), true);
});
test('manual load and confirmed RS loading are visible', () => {
  assert.equal(isModelLoading({ name: 'qwen', action: 'load' }), true);
  assert.equal(isModelLoading({ name: 'rustingstrata::qwen', loaded: {}, resident: { model: 'rustingstrata::qwen', loading: true } }), true);
  assert.equal(isModelLoading({ name: 'rustingstrata::other', resident: { model: 'rustingstrata::qwen', loading: true } }), false);
});
