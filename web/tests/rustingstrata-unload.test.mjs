import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
const js = readFileSync(new URL('../js/models.js', import.meta.url), 'utf8');
test('explicit RustingStrata unload warns about restarting the whole engine', () => {
  assert.match(html, /id="unload-model"[^>]*disabled/);
  assert.match(js, /Перезапустит весь движок RustingStrata и выгрузит все его модели из памяти\./);
  assert.match(js, /unloadModel\.disabled = Boolean\(blocked \|\| !installed \|\| engineBlocked \|\| !loaded \|\| \(strata\(\) && !resident\?\.supports_unload\)\)/);
  assert.match(js, /unloadModel\.addEventListener\('click', \(\) => \{ if \(!unloadModel\.disabled\) changeModel\('unload'/);
});
