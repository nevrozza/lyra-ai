import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const html = read('index.html');
const load = file => {
  const context = vm.createContext({});
  vm.runInContext(read(file).replace(/^import .*;\s*$/gm, '').replace(/export (function|const) /g, '$1 '), context);
  return context;
};

test('model controls stay below composer; benchmark results keep unique ids', () => {
  assert.ok(html.indexOf('id="project-prompt-form"') < html.indexOf('id="project-model-controls"'));
  const ids = [...html.matchAll(/\bid="([^"]+)"/g)].map(match => match[1]);
  assert.equal(new Set(ids).size, ids.length);
  for (const tab of ['overview', 'context', 'code', 'scenarios', 'runtime']) {
    assert.match(html, new RegExp('data-benchmark-tab="' + tab + '"'));
    assert.match(html, new RegExp('data-benchmark-pane="' + tab + '"'));
  }
  assert.doesNotMatch(html, /requestFullscreen|type="search"/);
});

test('provider overview does not count a slowed or short context as confirmed', () => {
  const { providerContextVerified } = load('js/benchmark-results.js');
  const point = (context_tokens, generation_tokens_per_second, output_tokens = 64) => ({
    verified_gpu_bytes: 100, sample: { context_tokens, generation_tokens_per_second: 2, output_tokens },
    speed_probe: { context_tokens, generation_tokens_per_second, output_tokens }
  });
  const points = [point(4096, 50), point(8192, 25), point(16384, 50, 10)];
  assert.equal(providerContextVerified(points[0], points), true);
  assert.equal(providerContextVerified(points[1], points), false);
  assert.equal(providerContextVerified(points[2], points), false);
  assert.equal(providerContextVerified({...points[0], speed_probe: null}, points), false);
  assert.equal(providerContextVerified({...points[0], verified_gpu_bytes:null}, points), true);
});

test('VRAM breakdown does not attribute Ollama usage across multiple GPUs or inconsistent samples', () => {
  const { vramSegments } = load('js/telemetry.js');
  const memory = { used: 80, total: 100 };
  const model = [{ size_vram: 60 }];
  assert.equal(JSON.stringify(vramSegments(memory, model, 1).map(s => [s.kind, s.bytes])), JSON.stringify([['ollama',60],['used',20],['free',20]]));
  assert.equal(JSON.stringify(vramSegments(memory, model, 2).map(s => [s.kind, s.bytes])), JSON.stringify([['used',80],['free',20]]));
  assert.equal(vramSegments(memory, [{ size_vram: 90 }], 1).length, 2);
  assert.equal(vramSegments(null, model, 1).length, 0);
});

test('resource controls and passive statistics are shared across engines', () => {
  for (const id of ['resource-vram','resource-ram','resource-hybrid','resource-collect','resource-apply','runtime-results','runtime-forecast','runtime-reset']) {
    assert.match(html,new RegExp('id="'+id+'"'));
  }
  const models=read('js/models.js');
  assert.match(models,/fetch\('\/model\/resources'/);
  assert.match(models,/\/model\/runtime-profiles/);
});
