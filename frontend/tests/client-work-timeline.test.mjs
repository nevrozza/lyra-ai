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

test('repeated reads are one stable action across thinking, preserving ranges and errors',()=>{
 const read=(id,offset,status='ok',phase='returned',target='a.rs')=>({kind:'tool',id,phase,name:'read',target,status,argument_bytes:0,preview:JSON.stringify({path:target,offset,limit:100}),result:status==='error'?'failed':'page '+offset});
 const rows=[read('a',1),{id:'think',kind:'thinking',phase:'returned',body:'continue'},read('b',101,'error'),read('c',101,'pending','executing')];
 const live=workTimeline(rows,'model','msg',true);
 assert.equal(live.entries.length,2);
 assert.equal(live.entries[0].tool.id,'msg:a');
 assert.equal(live.entries[0].tool.status,'error');
 assert.equal(live.entries[1].thinking,'continue');
 assert.deepEqual(live.entries[0].tool.read_requests.map(r=>JSON.parse(r.arguments).offset),[1,101,101]);
 assert.deepEqual(Object.keys(live.liveTools),['msg:a']);
 assert.equal(live.liveTools['msg:a'].read_requests.length,3);
 const saved=workTimeline([...rows.slice(0,3),read('c',101),read('d',1,'ok','returned','b.rs'),read('e',201)],'model','msg',false);
 assert.equal(saved.entries.length,4);
 assert.equal(saved.entries[0].tool.read_requests.length,3);
 assert.equal(saved.entries[0].tool.read_requests[1].result,'failed');
 assert.equal(saved.entries[2].tool.target,'b.rs');
 assert.equal(saved.entries[3].tool.target,'a.rs');
 assert.deepEqual(Object.keys(saved.liveTools),[]);
});
test('read groups do not cross edits or visible assistant messages',()=>{
 const read=(id)=>({kind:'tool',id,phase:'returned',name:'read',target:'a.rs',status:'ok',argument_bytes:0});
 const rows=[read('a'),{...read('edit'),name:'edit'},read('b'),{id:'text',kind:'text',phase:'returned',body:'report'},read('c')];
 assert.equal(workTimeline(rows,'model','msg',false).entries.length,5);
});

test('provider wire diagnostics survive live and saved tool projection',()=>{
 const wire_stream={first_model_ms:100,first_argument_ms:300,last_argument_ms:900,first_fragment_bytes:10,fragments:4,argument_bytes:120};
 const row={kind:'tool',id:'w',phase:'generating',name:'write',target:'a.rs',status:'pending',argument_bytes:120,wire_stream};
 const live=workTimeline([row],'model','msg',true);
 assert.deepEqual(live.liveTools['msg:w'].wire_stream,wire_stream);
 const saved=workTimeline([{...row,phase:'returned',status:'ok'}],'model','msg',false);
 assert.deepEqual(saved.entries[0].tool.wire_stream,wire_stream);
});

test('skill name remains visible in live and saved Work actions without raw arguments',()=>{
 const row={kind:'tool',id:'skill',phase:'executing',name:'load_skill',target:'godot-expert',status:'pending',argument_bytes:0};
 const active=workTimeline([row],'model','msg',true);
 assert.equal(active.liveTools['msg:skill'].target,'godot-expert');
 const saved=workTimeline([{...row,phase:'returned',status:'ok'}],'model','msg',false);
 assert.equal(saved.entries[0].tool.target,'godot-expert');
 assert.equal(saved.entries[0].tool.arguments,undefined);
 assert.equal(saved.entries[0].tool.status,'ok');
});

test('images survive history projection and grouped reads without copying bytes',()=>{
 const asset={id:'a'.repeat(64),mime_type:'image/png',byte_size:123};
 const second={...asset,id:'b'.repeat(64)};
 const scope={project_id:'p',task_id:'t'};
 const row={kind:'tool',id:'a',phase:'returned',name:'read',target:'frame.png',status:'ok',argument_bytes:0,image_assets:[asset]};
 for(const live of [true,false]){
  const result=workTimeline([row,{...row,id:'b',image_assets:[second],image_assets_omitted:true,image_model_omitted:1}], 'model','msg',live,undefined,scope);
  assert.equal(result.entries.length,1);
  assert.deepEqual(result.entries[0].tool.image_assets,[asset,second]);
  assert.deepEqual(result.entries[0].tool.image_scope,scope);
  assert.equal(result.entries[0].tool.image_assets_omitted,true);
  assert.equal(result.entries[0].tool.image_model_omitted,1);
 }
 const mcp=workTimeline([{...row,name:'call_mcp_tool'}],'model','msg',false,undefined,scope);
 assert.deepEqual(mcp.entries[0].tool.image_assets,[asset]);
});

test('MCP names survive both live and saved Work actions without raw payloads',()=>{
 const row={kind:'tool',id:'mcp',phase:'executing',name:'call_mcp_tool',target:'godot · get_scene_tree',status:'pending',argument_bytes:0};
 const active=workTimeline([row],'model','msg',true);
 assert.equal(active.liveTools['msg:mcp'].target,row.target);
 const saved=workTimeline([{...row,phase:'returned',status:'ok'}],'model','msg',false);
 assert.equal(saved.entries[0].tool.target,row.target);
 assert.equal(saved.entries[0].tool.arguments,undefined);
});


test('performance recovery is a system message between actual actions, not a tool or assistant response',()=>{
 const recovery={kind:'recovery',id:'recovery-round-2',round:2,phase:'returned',status:'recovering'};
 const rows=[{kind:'tool',id:'a',phase:'returned',name:'read',target:'a.rs',status:'ok',argument_bytes:0},recovery,{kind:'text',id:'b',phase:'returned',body:'Done'}];
 const live=workTimeline(rows,'model','msg',true);
 assert.equal(live.entries.length,3);
 assert.equal(live.entries[1].role,'system');
 assert.equal(live.entries[1].request_id,'msg:recovery-round-2');
 assert.match(live.entries[1].text,/перезагружаем/);
 assert.equal(live.entries[1].tool,undefined);
 assert.equal(live.entries[2].text,'Done');
 assert.deepEqual(groupHistory(live.entries,true).map(b=>b.kind),['activity','message','message']);
 const saved=workTimeline([rows[0],{...recovery,status:'reloaded'},rows[2]],'model','msg',false);
 assert.equal(saved.entries[1].request_id,live.entries[1].request_id);
 assert.match(saved.entries[1].text,/перезагружена/);
 assert.equal(saved.entries[2].text,'Done');
 assert.match(workTimeline([recovery],'model','msg',false).entries[0].text,/не подтверждена/);
});
