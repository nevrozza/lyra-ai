import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
const js = readFileSync(new URL('../js/rustingstrata.js', import.meta.url), 'utf8');
test('explicit RustingStrata unload warns about restarting the whole engine', () => {
  assert.match(html, /id="strata-model-unload"[^>]*title="Перезапустит весь движок RustingStrata и выгрузит все его модели из памяти\."/);
  assert.match(js, /unload\.disabled = Boolean\(blocked \|\| !loaded \|\| !resident\?\.supports_unload\)/);
  assert.match(js, /unload\.addEventListener\('click', \(\) => \{ if \(!unload\.disabled\) changeResidency\('unload'\); \}\)/);
});
