import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';

const context = vm.createContext({});
const source = readFileSync(new URL('../js/benchmark-results.js', import.meta.url), 'utf8');
vm.runInContext(source.replace(/^import .*;\s*$/gm, '').replace(/export function /g, 'function ').replace(/export const /g, 'const '), context);

test('A/B is only requested by an expanded disclosure at dispatch', () => {
  assert.equal(context.benchmarkProfilePath(false), '/model/benchmark/profile?include_code_mode=false');
  assert.equal(context.benchmarkProfilePath(), '/model/benchmark/profile?include_code_mode=false');
  assert.equal(context.benchmarkProfilePath(true), '/model/benchmark/profile?include_code_mode=true');
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  assert.match(html, /<details id="benchmark-code-mode" class="code-mode-comparison">/);
  assert.doesNotMatch(html, /id="benchmark-code-mode-run"/);
});

test('deltas are only meaningful for successful comparable runs', () => {
  const report = { context_tokens: 4096,
    off: { passed: true, observed_context_tokens: 4096, usage: { code_mode_calls: 0 } },
    on: { passed: true, observed_context_tokens: 4096, usage: { code_mode_calls: 1, nested_calls: 4 } } };
  assert.equal(context.comparableCodeMode(report), true);
  assert.equal(context.relativeChange(100, 75), -25);
  assert.equal(context.relativeChange(100, 150), 50);
  assert.equal(context.relativeChange(0, 1), null);
  assert.equal(context.relativeChange(null, 1), null);
  report.on.passed = false;
  assert.equal(context.comparableCodeMode(report), false);
  report.on.passed = true;
  report.on.observed_context_tokens = 8192;
  assert.equal(context.comparableCodeMode(report), false);
  report.on.observed_context_tokens = 4096;
  report.on.usage.nested_calls = 0;
  assert.equal(context.comparableCodeMode(report), false);
});
