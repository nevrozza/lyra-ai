import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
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
  assert.match(models, /const selections = new Map\(\)/);
  assert.match(models, /request !== benchmarkRead \|\| displayedModel\(\) !== model/);
  assert.match(models, /strataPost\('preferences', \{ model, description: text \}\)/);
  assert.match(context, /postStrata\('preferences', model, \{ code_mode: enabled \}\)/);
  assert.match(models, /\/model\/rustingstrata\/benchmark\/batch/);
  assert.match(models, /isStrataModel\(model\)\s*\? await strataPost\(batch \? 'benchmark\/batch\/stop'/);
});
test('RustingStrata Auto uses measured context profiles; unsupported scenario remains disabled', () => {
  assert.match(context, /\/model\/context\/estimate\?model=/);
  assert.match(models, /scenarioRun.disabled=strata\(\)\|\|/);
  assert.match(read('../js/benchmark-results.js'), /Auto выбирает наибольшее измеренное окно/);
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
