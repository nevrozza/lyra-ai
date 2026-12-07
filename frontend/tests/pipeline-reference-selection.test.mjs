import test from 'node:test';
import assert from 'node:assert/strict';
import {appendReferencePins,appendReferenceSources,moveReference} from '../src/client/pipelineReferenceSelection.ts';

const pin=(name,id=name,root='primary')=>({asset_id:id,source:{root_id:root,path:name+'.png',format:{media_type:'image/png',extension:'png'}}});
test('repeated file and folder picks append without replacing or reordering existing files',()=>{
 const a=pin('a'),b=pin('b'),c=pin('c');
 const first=appendReferencePins([], [a], 3);
 const second=appendReferencePins(first,[a,b],3);
 const third=appendReferencePins(second,[c,b],3);
 assert.deepEqual(third,[a,b,c]);
 assert.deepEqual(first,[a]);
 assert.deepEqual(second,[a,b]);
});
test('duplicate contents and paths do not consume additional slots',()=>{
 const a=pin('a'),copy=pin('copy','a'),b=pin('b');
 assert.deepEqual(appendReferencePins([a],[copy,b],2),[a,b]);
 assert.throws(()=>appendReferencePins([a],[pin('a','changed')],2),/изменился/);
});
test('overflow rejects the entire addition without modifying previous selection',()=>{
 const a=pin('a'),b=pin('b'),c=pin('c'),current=[a];
 assert.throws(()=>appendReferencePins(current,[b,c],2),/3 файлов/);
 assert.deepEqual(current,[a]);
});
test('project folder selection appends unique paths across roots',()=>{
 const a=pin('a').source,b=pin('b').source,other=pin('a','other','extra').source;
 assert.deepEqual(appendReferenceSources([a],[b,a,other]),[a,b,other]);
});
test('reordering is explicit and non-mutating',()=>{
 const items=[pin('a'),pin('b'),pin('c')];
 assert.deepEqual(moveReference(items,1,-1),[items[1],items[0],items[2]]);
 assert.deepEqual(moveReference(items,1,1),[items[0],items[2],items[1]]);
 assert.equal(moveReference(items,0,-1),items);
});
