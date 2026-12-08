import test from 'node:test';
import assert from 'node:assert/strict';
import {workDiagnostics} from '../src/client/work-diagnostics.ts';
import {workTimeline} from '../src/client/work-timeline.ts';
test('Work export keeps numeric timing and cache zero, excludes private text and IDs',()=>{
 const rows=[{id:'secret-id',kind:'inference',phase:'returned',round:1,diagnostic:{provider:'rustingstrata',first_model_ms:500,usage:{prompt_tokens:100,cached_tokens:0,secret:'secret'},request:{message_count:3,body:'secret'},raw:'secret'}},
 {id:'secret-id2',kind:'tool',phase:'returned',round:1,name:'read',status:'ok',argument_bytes:20,execution_ms:10,target:'secret',preview:'secret',result:'secret'},
 {id:'secret-id3',kind:'text',phase:'returned',body:'secret'}];
 const report=workDiagnostics([{mode:'work',model:'qwen',node_id:'pc:secret',status:'completed',prompt:'secret',text:'secret',error:'secret',ui_tools:rows},{mode:'chat',model:'secret',node_id:'api:secret',status:'completed'}]);
 assert.equal(report.turns.length,1);
 assert.equal(report.turns[0].rounds[0].usage.cached_tokens,0);
 assert.equal(report.turns[0].rounds[0].usage.reasoning_tokens,undefined);
 assert.equal(report.turns[0].rounds[0].first_model_ms,500);
 assert.equal(report.turns[0].tools[0].execution_ms,10);
 assert.ok(!JSON.stringify(report).includes('secret'));
 assert.equal(workTimeline(rows,'qwen','turn',false).entries.length,2);
});
