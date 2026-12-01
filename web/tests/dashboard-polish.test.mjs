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
  for (const tab of ['quick', 'full', 'runtime']) {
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
  const models=read('js/resource-settings.js');
  assert.match(models,/fetch\('\/model\/resources'/);
  assert.match(models,/\/model\/runtime-profiles/);
});

test('benchmark exports stay separate and resource settings live in System',()=>{
  const system=html.slice(html.indexOf('class="panel system-panel'),html.indexOf('id="model-workspace"'));
  assert.match(system,/id="resource-settings"/);
  assert.equal((system.match(/role="switch"/g)??[]).length,3);
  assert.match(html,/id="benchmark-export-ollama"/);
  assert.match(html,/id="benchmark-export-rs"/);
  assert.doesNotMatch(read('js/models.js'),/lyra-benchmarks-both\.json|benchmark\/both\/export/);
  for(const tab of ['performance','context','pi','code','scenarios','long']){
    assert.match(html,new RegExp('data-benchmark-subtab="'+tab+'"'));
    assert.match(html,new RegExp('data-benchmark-subpane="'+tab+'"'));
  }
});
test('benchmark summary separates speed approval from fit and full from quick',()=>{
  const {benchmarkSummary}=load('js/benchmark-results.js');
  const p={sample:{context_tokens:8192},speed_probe:{context_tokens:8192,output_tokens:64,generation_tokens_per_second:40},verified_gpu_bytes:null};
  const s=benchmarkSummary({provider_profile:{points:[p]},pi_check:true,fixed_comparison:{protocol:'benchmark_v5_fixed_4k',status:'complete',measured_at_unix:1},code_mode_benchmark:{measured_at_unix:2,expected_pairs:2,trials:[{off:{passed:true}}]}});
  assert.equal(s.maxContext,8192);
  assert.equal(s.quickState,'Замеры сохранены');
  assert.equal(s.fullState,'Неполный замер');
  assert.equal(s.fixed.measured_at_unix,1);
  assert.equal(s.report.measured_at_unix,2);
});

test('delegation quality belongs to runtime statistics and has distinct sources',()=>{
  const runtime=html.slice(html.indexOf('data-benchmark-pane="runtime"'),html.indexOf('data-benchmark-pane="quick"'));
  for(const id of ['delegation-quality-panel','quality-summary','quality-categories','quality-recent'])assert.match(runtime,new RegExp('id="'+id+'"'));
  const models=read('js/resource-settings.js');
  assert.match(models,/first_review_accepted,s\.reviewed/);
  assert.match(models,/orchestrator_accepted,s\.orchestrator_rated/);
  assert.match(models,/user_accepted,s\.user_rated/);
  assert.match(models,/\/model\/delegation-quality\/feedback/);
  assert.match(models,/runtime_profiles:profiles,delegation_quality:/);
});


test('advanced dashboard controls stay accessible without occupying the default view', () => {
  assert.match(html, /<details id="model-roles" class="model-roles">/);
  assert.match(html, /id="model-roles-summary"/);
  assert.match(html, /id="resource-settings-summary"/);
  assert.match(html, /<details class="settings-secondary-actions"><summary>Статистика всех моделей/);
  assert.match(html, /<details class="model-setting-help"><summary>Как работает Code Mode/);
  for (const id of ['runtime-results', 'quality-categories', 'runtime-forecast']) {
    assert.match(html, new RegExp('<details class="runtime-disclosure">(?:(?!</details>)[\\s\\S])*id="' + id + '"'));
  }
  assert.equal((html.match(/<details\b/g) ?? []).length, (html.match(/<\/details>/g) ?? []).length);
  assert.match(read('app.css'), /\.benchmark-overview-inline:empty \{ display: none; \}/);
});
