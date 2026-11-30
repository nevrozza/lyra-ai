import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';

const context = vm.createContext({});
const source = readFileSync(new URL('../js/benchmark-results.js', import.meta.url), 'utf8');
vm.runInContext(source.replace(/^import .*;\s*$/gm, '').replace(/export function /g, 'function ').replace(/export const /g, 'const '), context);

test('comparison disclosure is presentation-only and the full benchmark sends selected models', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  const models = readFileSync(new URL('../js/models.js', import.meta.url), 'utf8');
  assert.match(html, /<details id="benchmark-code-mode" class="code-mode-comparison">/);
  assert.doesNotMatch(html, /id="benchmark-code-mode-run"/);
  assert.match(models, /changeModel\('benchmark-profile', '\/model\/benchmark\/ordered', \{ models: batchPicker.selected\(\), quick: false \}\)/);
  assert.doesNotMatch(models, /include_code_mode|benchmarkProfilePath/);
  assert.doesNotMatch(models, /codeModeComparison\.addEventListener/);
});

test('deltas are only meaningful for successful comparable runs', () => {
  const report = { context_tokens: 4096,
    off: { passed: true, observed_context_tokens: 4096, usage: { code_mode_calls: 0 } },
    on: { passed: true, observed_context_tokens: 4096, usage: { code_mode_calls: 1, nested_calls: 4 } } };
  assert.equal(context.comparableCodeMode(report), true);
  assert.equal(context.relativeChange(100, 75), -25);
  assert.equal(context.relativeChange(100, 150), 50);
  assert.equal(context.relativeChange(0, 1), null);
  assert.equal(context.relativeChange(null, 1), null);
  report.on.passed = false;
  assert.equal(context.comparableCodeMode(report), false);
  report.on.passed = true;
  report.on.observed_context_tokens = 8192;
  assert.equal(context.comparableCodeMode(report), false);
  report.on.observed_context_tokens = 4096;
  report.on.usage.nested_calls = 0;
  assert.equal(context.comparableCodeMode(report), false);
});

test('suite shows individual trials and does not highlight stopped results', () => {
  const nodes = new Map();
  const element = (tag, text) => ({ tag, textContent: text, hidden: false, dataset: {}, children: [],
    append(...items) { this.children.push(...items); }, replaceChildren(...items) { this.children = items; } });
  context.get = id => {
    if (!nodes.has(id)) nodes.set(id, element('div', ''));
    return nodes.get(id);
  };
  context.element = element;
  context.whole = new Intl.NumberFormat('ru-RU');
  context.oneDecimal = new Intl.NumberFormat('ru-RU', { maximumFractionDigits: 1 });
  context.memoryAmount = String;
  const sample = (time, calls) => ({ passed: true, elapsed_ms: time, checks_passed: 50, checks_total: 50,
    observed_context_tokens: 4096, usage: { input_tokens: time, output_tokens: 20, code_mode_calls: calls, nested_calls: calls ? 4 : 0 } });
  const off = sample(100, 0), on = sample(80, 1);
  const report = { expected_pairs: 1, context_tokens: 4096, off, on, trials: [{ scenario: 'implement', repeat: 1, off, on }] };
  context.renderCodeMode(report);
  assert.equal(nodes.get('benchmark-agent-trial-results').children.length, 1);
  assert.equal(nodes.get('benchmark-code-mode-time-delta').textContent, '−20%');
  context.renderCodeMode({ ...report, stopped_reason: 'Stopped', on: null });
  assert.equal(nodes.get('benchmark-code-mode-highlights').hidden, true);
  context.renderCodeMode({ context_tokens: 4096, off, on });
  assert.equal(nodes.get('benchmark-agent-trials').hidden, true);
});

test('batch selection follows current by default, otherwise preserves user selection order and empty choice', () => {
  const source = readFileSync(new URL('../js/models.js', import.meta.url), 'utf8');
  const picker = source.match(/export function selectedBenchmarkModels\([^]*?\n\}/)[0].replace('export ', '');
  vm.runInContext(picker, context);
  const names = ['a', 'b', 'c'];
  assert.deepEqual(Array.from(context.selectedBenchmarkModels(names, 'b', null)), ['b']);
  assert.deepEqual(Array.from(context.selectedBenchmarkModels(names, 'b', new Set(['c', 'a']))), ['c','a']);
  assert.deepEqual(Array.from(context.selectedBenchmarkModels(names, 'b', new Set())), []);
  assert.deepEqual(Array.from(context.selectedBenchmarkModels(names, 'b', new Set(['missing','c']))), ['c']);
});

test('v3 long-context result is separate and reports observed input', () => {
  const nodes = new Map();
  context.get = id => { if (!nodes.has(id)) nodes.set(id, { hidden: false, textContent: '', replaceChildren() {} }); return nodes.get(id); };
  context.renderLongContext({ scenario: 'agent_suite_v2' });
  assert.equal(nodes.get('benchmark-long-context').hidden, true);
  context.renderLongContext({ scenario:'agent_suite_v3', long_context_skip_reason:'No fit' });
  assert.equal(nodes.get('benchmark-long-context').hidden,false);
  assert.equal(nodes.get('benchmark-long-context-note').textContent,'No fit');
  context.renderLongContext({ scenario:'agent_suite_v3', long_context: {passed:true,checks_passed:4,checks_total:4,observed_context_tokens:32768,usage:{first_input_tokens:15000},elapsed_ms:100} });
  assert.match(nodes.get('benchmark-long-context-note').textContent,/Пройден.*4\/4.*вход:/);
});

test('V3 shows the actual solo context source without a fixed cap', () => {
  const nodes = new Map();
  const element = (tag, text) => ({ tag, textContent:text, hidden:false, dataset:{}, children:[],
    append(...items){this.children.push(...items)}, replaceChildren(...items){this.children=items} });
  context.get = id => { if(!nodes.has(id))nodes.set(id,element('div',''));return nodes.get(id); };
  context.element=element;
  context.whole=new Intl.NumberFormat('en-US');
  context.oneDecimal=new Intl.NumberFormat('en-US');
  context.memoryAmount=String;
  const report={scenario:'agent_suite_v3',context_tokens:212992,context_source:'auto_solo',expected_pairs:10,trials:[]};
  context.renderCodeMode(report);
  assert.match(nodes.get('benchmark-code-mode-note').textContent,/212,992.*Auto Solo/);
  context.renderCodeMode({...report,context_tokens:65536,context_source:'manual'});
  assert.match(nodes.get('benchmark-code-mode-note').textContent,/65,536.*Ручной/);
});

test('long-context profile shows actual fill, failed calibration and four levels independently of A/B',()=>{
  const nodes=new Map();
  const element=(tag,text)=>({tag,textContent:text,hidden:false,dataset:{},children:[],append(...items){this.children.push(...items)},replaceChildren(...items){this.children=items}});
  context.get=id=>{if(!nodes.has(id))nodes.set(id,element('div',''));return nodes.get(id)};
  context.element=element;context.whole=new Intl.NumberFormat('en-US');context.oneDecimal=new Intl.NumberFormat('en-US');context.memoryAmount=String;
  const points=[25,50,75,90].map(percent=>({target_percent:percent,actual_percent:percent===90?85:percent,input_tokens:percent*1024,fill_verified:percent!==90,checks_passed:4,checks_total:4,passed:percent!==90,attempts:2}));
  context.renderLongContext({scenario:'agent_suite_v3',context_tokens:102400,long_context_profile:points});
  const rows=nodes.get('benchmark-long-context-results').children;
  assert.equal(rows.length,4);
  assert.equal(rows[3].children[1].textContent,'85%');
  assert.equal(rows[3].children[2].dataset.result,'failed');
  assert.equal(nodes.get('benchmark-long-context-table').hidden,false);
});

test('V4 includes global analysis, scenario rerun and separate review',()=>{
  const html=readFileSync(new URL('../index.html',import.meta.url),'utf8');
  assert.match(html,/id="benchmark-analysis-text"/);
  assert.match(html,/id="benchmark-scenario-run"/);
  assert.match(html,/id="benchmark-review"/);
});

test('mixed engine selection and inline moves preserve explicit order', () => {
  const source = readFileSync(new URL('../js/models.js', import.meta.url), 'utf8');
  const move = source.match(/export function moveBenchmarkModel\([^]*?\n\}/)[0].replace('export ', '');
  vm.runInContext(move, context);
  const names = ['local:a', 'local:b', 'rustingstrata::a'];
  const order = ['local:a', 'rustingstrata::a', 'local:b'];
  assert.deepEqual(Array.from(context.selectedBenchmarkModels(names, 'local:a', order)), order);
  assert.deepEqual(Array.from(context.moveBenchmarkModel(order, 'local:b', -1)), ['local:a','local:b','rustingstrata::a']);
  assert.deepEqual(Array.from(context.moveBenchmarkModel(order, 'local:a', -1)), order);
  assert.match(source, /benchmark-choice-number/);
  assert.match(source, /localStorage.setItem\(storageKey/);
});

test('fixed V5 comparison never substitutes native legacy startup metrics', () => {
  const nodes = new Map();
  context.get = id => { if (!nodes.has(id)) nodes.set(id, { textContent:'', hidden:false, children:[], replaceChildren(...items){this.children=items;}, append(...items){this.children.push(...items);} }); return nodes.get(id); };
  context.element = (tag,text) => ({tag,textContent:text,children:[],append(...items){this.children.push(...items);}});
  context.oneDecimal = new Intl.NumberFormat('en-US');
  context.memoryAmount = String;
  context.renderFixedComparison({memory_profile:{points:[]}});
  assert.match(nodes.get('benchmark-fixed-status').textContent,/несопоставимы/);
  context.renderFixedComparison({fixed_comparison:{protocol:'benchmark_v5_fixed_4k',status:'complete',expected_repeats:3,
    samples:[{},{},{}],summary:{load_ready_ms:{mean:2000,median:1800,min:1000,max:3200,samples:3}}}});
  assert.ok(!nodes.has('benchmark-launch-label'));
  assert.ok(!nodes.has('benchmark-launch-time'));
  assert.equal(nodes.get('benchmark-fixed-results').children.length,8);
});

test('capability counts distinguish attempts from verified mode use',()=>{
  const sample=(passed,mode,ctx=4096)=>({passed,observed_context_tokens:ctx,usage:{code_mode_calls:mode?1:0,nested_calls:mode?1:0}});
  const rows=context.capabilityRows({context_tokens:4096,trials:[{scenario:'implement',off:sample(true,false),on:sample(true,false)},{scenario:'implement',off:sample(false,false),on:sample(true,true,8192)}]});
  const row=rows.find(r=>r.id==='implement');
  assert.equal(row.off.attempted,2);assert.equal(row.off.verifiedPassed,1);assert.equal(row.on.passed,2);assert.equal(row.on.verifiedPassed,0);
  assert.equal(rows.find(r=>r.id==='bug_fix').off.attempted,0);
});
