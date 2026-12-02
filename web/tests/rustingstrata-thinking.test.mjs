import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';

const source = readFileSync(new URL('../../crates/lyra-agent/src/server/commands/provider-request.ts', import.meta.url), 'utf8');
function prepare(env, payload) {
  const context = vm.createContext({ process: { env }, payload });
  vm.runInContext(source, context);
  return JSON.parse(JSON.stringify(vm.runInContext('prepareProviderRequest(payload)', context)));
}
test('RustingStrata Thinking uses the explicit template option, not conflicting effort', () => {
  const payload = { reasoning_effort: 'high', reasoning: { effort: 'high' }, chat_template_kwargs: { preserve_thinking: true }, max_tokens: 4096 };
  const off = prepare({ LYRA_PI_TOKEN_LIMIT: 'omit', LYRA_STRATA_THINKING: '0' }, payload);
  assert.deepEqual(off, { chat_template_kwargs: { preserve_thinking: true, enable_thinking: false } });
  const on = prepare({ LYRA_STRATA_THINKING: '1' }, {});
  assert.equal(on.chat_template_kwargs.enable_thinking, true);
});
test('Ollama thinking and output limit remain unchanged', () => {
  const result = prepare({ LYRA_PI_TOKEN_LIMIT: 'minus-one', LYRA_THINKING_EFFORT: 'medium' }, { max_tokens: 128 });
  assert.deepEqual(result, { max_tokens: -1, reasoning_effort: 'medium' });
});
