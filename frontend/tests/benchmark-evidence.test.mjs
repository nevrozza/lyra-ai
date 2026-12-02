import test from 'node:test';
import assert from 'node:assert/strict';
import {comparableCodeMode,countEvidence,relativeChange,totalTokens} from '../src/state/benchmark-evidence.ts';
test('only successful verified comparable modes produce deltas',()=>{
 const off={passed:true,observed_context_tokens:4096,usage:{code_mode_calls:0,input_tokens:100,output_tokens:10}};
 const on={passed:true,observed_context_tokens:4096,usage:{code_mode_calls:1,nested_calls:2,input_tokens:50,output_tokens:10}};
 const report={context_tokens:4096,off,on};
 assert.equal(comparableCodeMode(report),true);
 assert.equal(comparableCodeMode({...report,on:{...on,passed:false}}),false);
 assert.equal(comparableCodeMode({...report,on:{...on,usage:{code_mode_calls:0}}}),false);
 assert.equal(comparableCodeMode({...report,stopped_reason:'stopped'}),false);
 assert.equal(totalTokens(off),110);
 assert.equal(relativeChange(100,50),-50);
 assert.equal(relativeChange(0,50),undefined);
 assert.deepEqual(countEvidence([on,{...on,observed_context_tokens:2048}],4096,true),{attempted:2,passed:2,verified:1,verifiedPassed:1});
});
