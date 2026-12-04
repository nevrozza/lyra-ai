import test from 'node:test';
import assert from 'node:assert/strict';
import {workTimeline} from '../src/client/work-timeline.ts';
import {groupHistory} from '../src/state/history-layout.ts';
test('Work timeline preserves all tools and their interleaved thinking, live and saved',()=>{
 const rows=Array.from({length:12},(_,i)=>[
  {kind:'thinking',id:'think'+i,phase:'returned',body:'thinking '+i},
  {kind:'tool',id:'tool'+i,phase:i===11?'executing':'returned',name:'edit',target:i+'.rs',status:i===11?'pending':'ok',argument_bytes:0}
 ]).flat();
 const {entries,liveTools}=workTimeline(rows,'model','message',true);
 assert.equal(entries.length,24);
 assert.equal(entries[0].thinking,'thinking 0');
 assert.equal(entries[1].tool.target,'0.rs');
 assert.equal(entries[22].thinking,'thinking 11');
 assert.equal(entries[23].tool.target,'11.rs');
 assert.deepEqual(Object.keys(liveTools),['message:tool11']);
 const blocks=groupHistory(entries);
 assert.equal(blocks.length,1);
 assert.equal(blocks[0].entries.length,24);
 assert.equal(Object.keys(workTimeline(rows,'model','message',false).liveTools).length,0);
});
test('Intermediate assistant text splits activity blocks without reordering tools',()=>{
 const rows=[{kind:'thinking',id:'a',phase:'returned',body:'plan'},{kind:'tool',id:'b',phase:'returned',name:'read',target:'a',status:'ok',argument_bytes:0},{kind:'text',id:'c',phase:'returned',body:'intermediate'},{kind:'thinking',id:'d',phase:'returned',body:'next'},{kind:'tool',id:'e',phase:'returned',name:'write',target:'b',status:'ok',argument_bytes:0}];
 const blocks=groupHistory(workTimeline(rows,'model','message',false).entries);
 assert.deepEqual(blocks.map(b=>b.kind),['activity','message','activity']);
 assert.equal(blocks[1].message.text,'intermediate');
});

test('tool argument and execution durations survive live-to-saved conversion',()=>{
 const rows=[{kind:'tool',id:'w',phase:'returned',name:'write',target:'a.rs',status:'ok',argument_bytes:100,generation_ms:3200,execution_ms:12}];
 for(const live of [true,false]){
  const {entries,liveTools}=workTimeline(rows,'model','message',live);
  assert.equal(entries[0].tool.generation_ms,3200);
  assert.equal(entries[0].tool.execution_ms,12);
  assert.deepEqual(Object.keys(liveTools),[]);
 }
 const pending=workTimeline([{...rows[0],phase:'generating',execution_ms:undefined}],'model','message',true);
 assert.equal(pending.liveTools['message:w'].generation_ms,3200);
 assert.equal(pending.liveTools['message:w'].execution_ms,undefined);
});

test('provider wire diagnostics survive live and saved tool projection',()=>{
 const wire_stream={first_model_ms:100,first_argument_ms:300,last_argument_ms:900,first_fragment_bytes:10,fragments:4,argument_bytes:120};
 const row={kind:'tool',id:'w',phase:'generating',name:'write',target:'a.rs',status:'pending',argument_bytes:120,wire_stream};
 const live=workTimeline([row],'model','msg',true);
 assert.deepEqual(live.liveTools['msg:w'].wire_stream,wire_stream);
 const saved=workTimeline([{...row,phase:'returned',status:'ok'}],'model','msg',false);
 assert.deepEqual(saved.entries[0].tool.wire_stream,wire_stream);
});
