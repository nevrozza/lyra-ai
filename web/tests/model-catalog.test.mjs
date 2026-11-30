import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';

const context = vm.createContext({});
const source = readFileSync(new URL('../js/ui.js', import.meta.url), 'utf8');
vm.runInContext(source.replace(/export /g, ''), context);
const { modelCatalogNames, providerModelLabel } = context;

test('the last known catalog is used only when a live catalog is absent', () => {
  const cached = ['old'];
  const live = ['new'];
  assert.equal(modelCatalogNames(null, cached), cached);
  assert.equal(modelCatalogNames(undefined, cached), cached);
  assert.equal(modelCatalogNames(live, cached), live);
  const empty = [];
  assert.equal(modelCatalogNames(empty, cached), empty);
});

test('identical model names keep their provider identities in the intelligence selector', () => {
  assert.equal(providerModelLabel('qwen:9b'), 'qwen:9b (Ollama)');
  assert.equal(providerModelLabel('rustingstrata::qwen-9b', {
    'rustingstrata::qwen-9b': 'qwen:9b',
  }), 'qwen:9b (RustingStrata)');
});

test('display aliases apply to both providers without changing model ids', () => {
  const aliases = { 'qwen:9b': 'Qwen fast', 'rustingstrata::qwen-9b': 'Qwen RS' };
  assert.equal(providerModelLabel('qwen:9b', aliases), 'Qwen fast (Ollama)');
  assert.equal(providerModelLabel('rustingstrata::qwen-9b', aliases), 'Qwen RS (RustingStrata)');
  assert.equal(providerModelLabel('constructor', {}), 'constructor (Ollama)');
});

test('saved benchmark selectors are removed; batch selection remains', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  assert.doesNotMatch(html, /id="(?:ollama-benchmark-model|strata-benchmark-model|ollama-benchmark-history)"/);
  assert.match(html, /id="benchmark-model-choices"/);
  assert.ok(html.indexOf('id="model-list-message"') < html.indexOf('id="model-list"'));
});
