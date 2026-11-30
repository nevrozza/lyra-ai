import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const html = read('../index.html'), css = read('../app.css'), models = read('../js/models.js'), strata = read('../js/rustingstrata.js');
test('analysis opens the AGENTS-style markdown editor, with preview and provider-scoped state', () => {
  assert.match(html, /id="benchmark-analysis-dialog" class="project-dialog agents-dialog"/);
  assert.match(html, /id="benchmark-analysis-preview" class="agents-preview"/);
  assert.match(models, /analysisDialog\.showModal\(\)/);
  assert.match(models, /renderMarkdown\(analysisText\.value/);
  assert.match(models, /const analysisStates = new Map\(\)/);
  assert.doesNotMatch(models, /get\('benchmark-analysis'\)\.open/);
});
test('model panel has explicit spacing, wrapping selector and compact engine link', () => {
  assert.match(css, /#model-list-message:not\(\[hidden\]\) \+ #model-list:not\(\[hidden\]\) \{ margin-top: 10px/);
  assert.match(css, /\.model-code-mode-setting \{[^}]*margin-top: 14px/);
  assert.match(css, /\.benchmark-analysis-card \{ margin: 0 0 16px/);
  assert.match(css, /#models-panel > \.panel-header \{ flex-wrap: wrap/);
  assert.match(html, /id="strata-engine-open" class="unload strata-open-link"/);
  assert.match(strata, /const settings = get\('strata-models'\)/);
});
