import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const html = read('../index.html');
const models = read('../js/models.js');
const context = read('../js/context-settings.js');
const app = read('../app.js');
test('engine selection shares one model editor and one benchmark panel', () => {
  for (const id of ['model-list','selected-model','model-description','context-size','model-code-mode','pin-model','load-model','unload-model','benchmark-analysis','benchmark-model-choices','benchmark-profile-run','benchmark-profile-results','benchmark-code-mode']) {
    assert.equal(html.split('id="' + id + '"').length, 2, id);
  }
  assert.doesNotMatch(html, /id="(?:strata-benchmarks|strata-preferences|strata-model-context|strata-model-pin)"/);
  assert.match(html, /id="model-catalog-switch" class="project-filters project-mode"/);
  assert.doesNotMatch(app, /createStrataBenchmarks/);
});
test('requests are scoped to the selected provider and stale benchmark reads are ignored', () => {
  assert.match(models, /const inspectedModels = new Map\(\)/);
  assert.match(models, /const analysisStates = new Map\(\)/);
  assert.match(models, /lyra\.benchmark-selection\.v5/);
  assert.match(models, /request !== benchmarkRead \|\| displayedModel\(\) !== model/);
  assert.match(models, /strataPost\('preferences', \{ model, description: text \}\)/);
  assert.match(context, /postStrata\('preferences', model, \{ code_mode: enabled \}\)/);
  assert.match(models, /\/model\/benchmark\/ordered/);
  assert.match(models, /batch \? await postModel\('\/model\/benchmark\/ordered\/stop'/);
});
test('RustingStrata Auto uses measured context profiles; scenario reruns share the same eligibility', () => {
  assert.match(context, /\/model\/context\/estimate\?model=/);
  assert.match(models, /scenarioRun.disabled=benchmarkBlocked\|\|/);
  assert.match(read('../js/benchmark-results.js'), /Auto отдельно проверяет RAM и VRAM/);
});

test('routing profile controls three catalog modes without replacing the selected-model panel', () => {
  for (const mode of ['both', 'ollama', 'rustingstrata']) {
    assert.match(html, new RegExp('data-provider="' + mode + '"'));
    assert.match(html, new RegExp('option value="' + mode + '"'));
  }
  assert.match(models, /function listSections\(\)/);
  assert.match(models, /function selectModel\(model\)[\s\S]*?inspectedModels\.set\(catalogSelector\.value, model\)/);
  assert.match(models, /\/model\/intelligence\?mode=/);
  assert.match(models, /\/model\/benchmark\/both/);
  assert.match(models, /\/model\/routing/);
  assert.match(read('../js/model-list.js'), /model-list-section/);
});

test('chat model choices are grouped by provider without merging matching model names', () => {
  const projects = read('../js/projects.js');
  const source = projects.match(/export function groupChatModels\(models\) \{[\s\S]*?\n\}/)?.[0];
  assert.ok(source);
  const group = vm.runInNewContext('(' + source.replace('export ', '') + ')');
  const plain = value => JSON.parse(JSON.stringify(value));
  assert.deepEqual(plain(group(['rustingstrata::qwen', 'qwen', 'gemma', 'rustingstrata::gemma'])), [
    { title: 'Ollama', models: ['qwen', 'gemma'] },
    { title: 'RustingStrata', models: ['rustingstrata::qwen', 'rustingstrata::gemma'] },
  ]);
  assert.deepEqual(plain(group(['rustingstrata::qwen'])), [
    { title: 'RustingStrata', models: ['rustingstrata::qwen'] },
  ]);
  assert.deepEqual(plain(group(['qwen'])), [{ title: 'Ollama', models: ['qwen'] }]);
  assert.deepEqual(plain(group([])), []);
  assert.match(projects, /groupChatModels\(models\)\.map\(section =>/);
  assert.match(projects, /chatModels\.set\(chatId, model\)/);
});

test('model list no longer shows robot badge but preserves action information', () => {
  const list = read('../js/model-list.js');
  assert.doesNotMatch(html, /model-ai-icon/);
  assert.doesNotMatch(list, /model-ai-icon|robotTitle/);
  assert.doesNotMatch(read('../app.css'), /\.list-model-ai\s*\{/);
  assert.match(list, /button\.title = \[labelFor\(name\), roleLabel, view\.label, view\.detail, aiLabel\]/);
});
