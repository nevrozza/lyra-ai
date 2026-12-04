import test from 'node:test';
import assert from 'node:assert/strict';
import {computeConnectionChanges} from '../src/client/connection-changes.ts';
const status=(online,busy=false)=>({compute_nodes:[{node_id:'pc:a',online,pairing_busy:busy,compute_endpoint:'192.168.1.2:8789'}],execution_nodes:[{id:'pc:a',name:'Desktop'}]});
test('notify once per observed loss and reconnect, not first observation',()=>{
 const first=computeConnectionChanges(undefined,status(true));
 assert.deepEqual(first.changes,[]);
 const lost=computeConnectionChanges(first.current,status(false));
 assert.deepEqual(lost.changes,[{connected:false,name:'Desktop'}]);
 assert.deepEqual(computeConnectionChanges(lost.current,status(false)).changes,[]);
 assert.deepEqual(computeConnectionChanges(lost.current,status(true)).changes,[{connected:true,name:'Desktop'}]);
});
test('forget and pairing busy do not manufacture a loss',()=>{
 const first=computeConnectionChanges(undefined,status(true));
 const busy=computeConnectionChanges(first.current,status(false,true));
 assert.deepEqual(busy.changes,[]);
 assert.deepEqual(computeConnectionChanges(busy.current,{compute_nodes:[]}).changes,[]);
 assert.deepEqual(computeConnectionChanges(busy.current,status(true)).changes,[]);
});
