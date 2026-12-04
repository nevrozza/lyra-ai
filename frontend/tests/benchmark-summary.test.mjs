import test from 'node:test';
import assert from 'node:assert/strict';
import {benchmarkSummary} from '../src/state/benchmark-summary.ts';
test('quick status requires V5 and context measurements, not Pi',()=>{
 assert.equal(benchmarkSummary({},0).quickState,'Нет замера');
 const fixed_comparison={protocol:'benchmark_v5_fixed_4k',status:'complete'};
 assert.equal(benchmarkSummary({fixed_comparison},1).quickState,'Замеры сохранены');
 assert.equal(benchmarkSummary({fixed_comparison,pi_check:false},1).quickState,'Замеры сохранены');
});
test('full summary counts real attempts and only verified long-context results',()=>{
 const summary=benchmarkSummary({code_mode_benchmark:{expected_pairs:2,trials:[{off:{passed:true},on:{passed:false}}],recommendation:'on',review_samples:[{passed:true}],long_context_profile:[{passed:true,fill_verified:true,target_percent:75},{passed:true,fill_verified:false,target_percent:95}]}},0);
 assert.equal(summary.fullState,'Старый агентный замер');assert.equal(summary.passed,1);assert.equal(summary.expected,4);assert.equal(summary.longPercent,75);assert.equal(summary.recommendation,undefined);
});
test('native timestamps do not turn into V5 measurements',()=>{
 const summary=benchmarkSummary({provider_profile:{points:[{sample:{measured_at_unix:1700000000}}]}},1);
 assert.equal(summary.contextDate,1700000000);assert.equal(summary.quickState,'Неполные / старые данные');
});

test('native long context stays separate from agent evidence',()=>{
 const report={long_context_profile:[{passed:true,fill_verified:true,target_percent:90}]};
 const native_long_context={points:[{passed:true,fill_verified:true,target_percent:25},{passed:true,fill_verified:false,target_percent:50}]};
 const summary=benchmarkSummary({code_mode_benchmark:report,native_long_context},1);
 assert.equal(summary.longPercent,25);assert.equal(summary.fullState,'Неполный замер');
});
