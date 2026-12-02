import test from 'node:test';
import assert from 'node:assert/strict';
import {maxKnown,runtimeTotals,feedbackInput} from '../src/state/runtime-evidence.ts';
test('unknown memory is not treated as zero',()=>{
 assert.equal(maxKnown([null,undefined,NaN]),undefined);
 assert.equal(maxKnown([null,0,42]),42);
});
test('only matching solo runner observations count as attributable',()=>{
 const base={runs:2,successful:1,oom:1,key:{context_tokens:4096,concurrent:false},observations:[{runner_gpu_bytes:10,observed_context_tokens:4096},{runner_gpu_bytes:10,observed_context_tokens:2048}]};
 assert.equal(runtimeTotals([base,{...base,key:{...base.key,concurrent:true}}]).attributable,1);
});
test('ratings require completed tasks and actual evidence for reported checks',()=>{
 const row={project_id:1,root_id:2,status:'completed'};
 assert.throws(()=>feedbackInput(row,'accepted','passed',''));
 assert.throws(()=>feedbackInput(row,'accepted','passed','я'.repeat(251)));
 assert.throws(()=>feedbackInput({...row,status:'failed'},'accepted','',''));
 assert.deepEqual(feedbackInput(row,'accepted','not_run','unused'),{project_id:1,root_id:2,verdict:'accepted',checks:'not_run',check_evidence:null});
});
