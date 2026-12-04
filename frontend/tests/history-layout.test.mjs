import test from 'node:test';
import assert from 'node:assert/strict';
import {groupHistory,activityOpen} from '../src/state/history-layout.ts';
import {toolFields,toolSuccess,codeLanguage} from '../src/state/tool-preview.ts';
const thinking={role:'assistant',text:'',thinking:'plan'};
const tool=(id,status='ok')=>({role:'tool',text:'',tool:{id,name:'write',status}});
test('activity groups preserve visible messages and skill notices as boundaries',()=>{
 const entries=[{role:'user',text:'go'},thinking,tool('a'),tool('b'),{role:'system',text:'skill'},thinking,{role:'assistant',text:'done'}];
 const blocks=groupHistory(entries);
 assert.deepEqual(blocks.map(b=>b.kind),['message','activity','message','message','message']);
 assert.deepEqual(blocks[1].entries,entries.slice(1,4));
 assert.equal(blocks[1].key,'activity:a');
});
test('single tool or reasoning is not an activity batch',()=>{
 assert.deepEqual(groupHistory([thinking,thinking]).map(b=>b.kind),['message','message']);
 assert.equal(groupHistory([tool('a')])[0].kind,'message');
 assert.equal(groupHistory([thinking,tool('a')])[0].kind,'activity');
 assert.equal(activityOpen(true,false),false);
 assert.equal(activityOpen(false,true),true);
 assert.equal(activityOpen(true,undefined),true);
});
test('tool display uses saved evidence and never infers success from errors',()=>{
 assert.deepEqual(toolFields({name:'read'},{offset:4,limit:3}),[['Запрошено','Строки 4–6']]);
 assert.equal(toolSuccess({name:'write',status:'ok'},'Updated index.html'),'Файл записан');
 assert.equal(toolSuccess({name:'write',status:'error'},'Updated index.html'),undefined);
 assert.equal(toolSuccess({name:'write',status:'ok'},'Updated a\nother'),undefined);
 assert.equal(codeLanguage('C:\\project\\main.rs'),'Rust');
 assert.equal(codeLanguage('Dockerfile'),'Dockerfile');
});

test('live Client activity keeps its identity as tools arrive and complete',()=>{
 const thought={...thinking,request_id:'turn:reasoning'};
 const before=groupHistory([thought],true);
 const during=groupHistory([thought,tool('a','pending')],true);
 const after=groupHistory([thought,tool('a'),tool('b'),{role:'assistant',request_id:'turn:answer',text:'done'}],true);
 assert.equal(before[0].kind,'activity');
 assert.equal(before[0].key,during[0].key);
 assert.equal(before[0].key,after[0].key);
 assert.equal(after[0].entries.length,3);
 assert.equal(after[1].key,'request:turn:answer');
});

test('completed action groups remain visible unless manually collapsed',()=>{assert.equal(activityOpen(false,undefined),true);assert.equal(activityOpen(false,false),false);});
