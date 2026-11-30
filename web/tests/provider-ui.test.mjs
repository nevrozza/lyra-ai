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
test('unsupported RustingStrata options do not masquerade as working Auto or cold measurement', () => {
  assert.match(context, /Контекст сервера\. Auto по памяти пока недоступен/);
  assert.match(models, /scenarioRun.disabled=strata\(\)\|\|/);
  assert.match(read('../js/benchmark-results.js'), /Замер не изолирован; Auto по памяти пока недоступен/);
});
